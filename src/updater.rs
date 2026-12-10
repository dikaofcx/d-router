use anyhow::{Context, Result, ensure};
use flate2::read::GzDecoder;
use reqwest::Url;
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    env, fs,
    fs::OpenOptions,
    io::{Cursor, Read, Write},
    path::Path,
    process,
    time::{SystemTime, UNIX_EPOCH},
};

#[cfg(not(windows))]
use std::fs::File;
#[cfg(windows)]
use std::process::{Command, Stdio};

const RELEASE_API_URL: &str = "https://api.github.com/repos/dikaofcx/d-router/releases/latest";
const MAX_ARCHIVE_BYTES: usize = 256 * 1024 * 1024;
const MAX_UNPACKED_BYTES: u64 = 128 * 1024 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArchiveFormat {
    TarGz,
    Zip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Target {
    platform: &'static str,
    arch: &'static str,
    binary: &'static str,
    launcher: &'static str,
    format: ArchiveFormat,
}

impl Target {
    fn archive_name(self, tag: &str) -> String {
        let extension = match self.format {
            ArchiveFormat::TarGz => "tar.gz",
            ArchiveFormat::Zip => "zip",
        };
        format!(
            "d-router-{tag}-{}-{}.{}",
            self.platform, self.arch, extension
        )
    }

    fn package_root(self, tag: &str) -> String {
        format!("d-router-{tag}-{}-{}", self.platform, self.arch)
    }
}

fn target_for(os: &str, arch: &str) -> Option<Target> {
    let (platform, target_arch, binary, launcher, format) = match (os, arch) {
        ("android", "aarch64") => (
            "termux",
            "aarch64",
            "d-router",
            "run.sh",
            ArchiveFormat::TarGz,
        ),
        ("linux", "x86_64") => (
            "linux",
            "x86_64",
            "d-router",
            "run.sh",
            ArchiveFormat::TarGz,
        ),
        ("linux", "aarch64") => (
            "linux",
            "aarch64",
            "d-router",
            "run.sh",
            ArchiveFormat::TarGz,
        ),
        ("windows", "x86_64") => (
            "windows",
            "x86_64",
            "d-router.exe",
            "run.bat",
            ArchiveFormat::Zip,
        ),
        ("windows", "aarch64") => (
            "windows",
            "aarch64",
            "d-router.exe",
            "run.bat",
            ArchiveFormat::Zip,
        ),
        ("macos", "x86_64") => (
            "macos",
            "x86_64",
            "d-router",
            "run.sh",
            ArchiveFormat::TarGz,
        ),
        ("macos", "aarch64") => (
            "macos",
            "aarch64",
            "d-router",
            "run.sh",
            ArchiveFormat::TarGz,
        ),
        _ => return None,
    };
    Some(Target {
        platform,
        arch: target_arch,
        binary,
        launcher,
        format,
    })
}

fn current_target() -> Result<Target> {
    target_for(env::consts::OS, env::consts::ARCH).with_context(|| {
        format!(
            "Automatic updates are not available for {}-{}",
            env::consts::OS,
            env::consts::ARCH
        )
    })
}

#[derive(Debug, Deserialize)]
struct ReleaseInfo {
    tag_name: String,
    html_url: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Deserialize)]
struct ReleaseAsset {
    name: String,
    browser_download_url: String,
}

#[derive(Debug)]
struct UpdateCandidate {
    version: Version,
    binary: Vec<u8>,
}

async fn update_with<F>(
    client: &reqwest::Client,
    release_api_url: &str,
    current_version: &Version,
    target: Target,
    executable: &Path,
    allow_local_test_urls: bool,
    install: F,
) -> Result<Option<Version>>
where
    F: Fn(&Path, &[u8]) -> Result<()>,
{
    let Some(candidate) = fetch_candidate(
        client,
        release_api_url,
        current_version,
        target,
        allow_local_test_urls,
    )
    .await?
    else {
        return Ok(None);
    };

    install(executable, &candidate.binary)?;
    Ok(Some(candidate.version))
}

async fn fetch_candidate(
    client: &reqwest::Client,
    release_api_url: &str,
    current_version: &Version,
    target: Target,
    allow_local_test_urls: bool,
) -> Result<Option<UpdateCandidate>> {
    let response = client
        .get(release_api_url)
        .send()
        .await
        .context("Could not fetch the latest D-router release from GitHub")?;
    ensure!(
        response.status().is_success(),
        "GitHub release lookup returned HTTP {}",
        response.status()
    );
    if !allow_local_test_urls {
        ensure!(
            response.url().scheme() == "https"
                && response.url().host_str() == Some("api.github.com"),
            "GitHub release lookup redirected outside api.github.com"
        );
    }
    let release: ReleaseInfo = response
        .json()
        .await
        .context("GitHub returned invalid release metadata")?;
    ensure!(!release.draft, "Refusing to update from a draft release");
    ensure!(!release.prerelease, "Refusing to update from a prerelease");

    let version_text = release
        .tag_name
        .strip_prefix('v')
        .context("Latest release tag must start with 'v'")?;
    let version = Version::parse(version_text).context("Latest release tag is not valid semver")?;
    ensure!(version.pre.is_empty(), "Refusing a prerelease version tag");
    ensure!(
        release.html_url
            == format!(
                "https://github.com/dikaofcx/d-router/releases/tag/{}",
                release.tag_name
            ),
        "Latest release does not belong to the official D-router repository"
    );
    if version <= *current_version {
        return Ok(None);
    }

    let archive_name = target.archive_name(&release.tag_name);
    let checksum_name = format!("{archive_name}.sha256");
    let archive_asset = unique_asset(&release.assets, &archive_name)?;
    let checksum_asset = unique_asset(&release.assets, &checksum_name)?;
    let archive_url = validate_asset_url(
        &archive_asset.browser_download_url,
        &release.tag_name,
        &archive_name,
        allow_local_test_urls,
    )?;
    let checksum_url = validate_asset_url(
        &checksum_asset.browser_download_url,
        &release.tag_name,
        &checksum_name,
        allow_local_test_urls,
    )?;

    let archive = download_asset(
        client,
        &archive_url,
        MAX_ARCHIVE_BYTES,
        allow_local_test_urls,
    )
    .await?;
    let checksum_bytes = download_asset(client, &checksum_url, 4096, allow_local_test_urls).await?;
    let checksum = std::str::from_utf8(&checksum_bytes).context("Release checksum is not UTF-8")?;
    let binary =
        extract_verified_binary(target, &release.tag_name, &archive_name, &archive, checksum)?;
    validate_binary(target, &binary)?;

    Ok(Some(UpdateCandidate { version, binary }))
}

fn unique_asset<'a>(assets: &'a [ReleaseAsset], name: &str) -> Result<&'a ReleaseAsset> {
    let mut matches = assets.iter().filter(|asset| asset.name == name);
    let asset = matches
        .next()
        .with_context(|| format!("Release is missing required asset {name}"))?;
    ensure!(
        matches.next().is_none(),
        "Release contains duplicate asset {name}"
    );
    Ok(asset)
}

fn validate_asset_url(
    raw_url: &str,
    tag: &str,
    name: &str,
    allow_local_test_urls: bool,
) -> Result<Url> {
    let url = Url::parse(raw_url).context("Release asset has an invalid URL")?;
    if allow_local_test_urls {
        ensure!(
            url.scheme() == "http"
                && url.host_str() == Some("127.0.0.1")
                && url.path() == format!("/assets/{name}"),
            "Test asset URL is outside the local fixture server"
        );
    } else {
        let expected =
            format!("https://github.com/dikaofcx/d-router/releases/download/{tag}/{name}");
        ensure!(
            url.as_str() == expected,
            "Release asset URL is outside the official repository"
        );
    }
    Ok(url)
}

async fn download_asset(
    client: &reqwest::Client,
    url: &Url,
    max_bytes: usize,
    allow_local_test_urls: bool,
) -> Result<Vec<u8>> {
    let response = client
        .get(url.clone())
        .send()
        .await
        .context("Could not download a D-router release asset")?;
    ensure!(
        response.status().is_success(),
        "Release asset download returned HTTP {}",
        response.status()
    );
    let final_url = response.url();
    if allow_local_test_urls {
        ensure!(
            final_url.scheme() == "http" && final_url.host_str() == Some("127.0.0.1"),
            "Test asset download redirected outside the local fixture server"
        );
    } else {
        let host = final_url.host_str().unwrap_or_default();
        ensure!(
            final_url.scheme() == "https"
                && (host == "github.com"
                    || host == "githubusercontent.com"
                    || host.ends_with(".githubusercontent.com")),
            "Release asset download redirected outside GitHub's HTTPS domains"
        );
    }
    if let Some(length) = response.content_length() {
        ensure!(
            length <= max_bytes as u64,
            "Release asset exceeds the size limit"
        );
    }
    let bytes = response
        .bytes()
        .await
        .context("Release asset download was incomplete")?;
    ensure!(
        bytes.len() <= max_bytes,
        "Release asset exceeds the size limit"
    );
    Ok(bytes.to_vec())
}

fn extract_verified_binary(
    target: Target,
    tag: &str,
    archive_name: &str,
    archive: &[u8],
    checksum: &str,
) -> Result<Vec<u8>> {
    verify_sha256(archive_name, archive, checksum)?;
    let root = target.package_root(tag);
    match target.format {
        ArchiveFormat::TarGz => extract_tar_gz(target, &root, archive),
        ArchiveFormat::Zip => extract_zip(target, &root, archive),
    }
}

fn verify_sha256(archive_name: &str, archive: &[u8], checksum: &str) -> Result<()> {
    let line = checksum
        .lines()
        .find(|line| !line.trim().is_empty())
        .context("Release checksum file is empty")?;
    let mut fields = line.split_whitespace();
    let expected = fields.next().context("Release checksum is malformed")?;
    ensure!(
        expected.len() == 64 && expected.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "Release checksum is malformed"
    );
    if let Some(filename) = fields.next() {
        ensure!(
            filename.trim_start_matches('*') == archive_name,
            "Release checksum names a different archive"
        );
    }
    ensure!(
        fields.next().is_none(),
        "Release checksum has unexpected fields"
    );
    let actual = sha256_hex(archive);
    ensure!(
        actual.eq_ignore_ascii_case(expected),
        "Release archive SHA-256 does not match its checksum"
    );
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut output = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(output, "{byte:02x}");
    }
    output
}

fn safe_member(name: &str, root: &str, target: Target) -> Result<Option<String>> {
    ensure!(
        !name.starts_with('/')
            && !name.starts_with('\\')
            && !name.contains('\\')
            && !name.contains(':')
            && !name.contains("//"),
        "Release archive contains an absolute or ambiguous path"
    );
    let normalized = name.strip_suffix('/').unwrap_or(name);
    ensure!(
        !normalized.is_empty(),
        "Release archive contains an empty path"
    );
    let parts: Vec<_> = normalized.split('/').collect();
    ensure!(
        parts
            .iter()
            .all(|part| !part.is_empty() && *part != "." && *part != ".."),
        "Release archive contains a traversal path"
    );
    ensure!(
        parts[0] == root,
        "Release archive has an unexpected top-level directory"
    );
    if parts.len() == 1 {
        return Ok(None);
    }
    ensure!(
        parts.len() == 2,
        "Release archive contains an unexpected nested path"
    );
    let member = parts[1];
    ensure!(
        member == target.binary
            || member == target.launcher
            || member == "env.example"
            || member == "LICENSE"
            || member == "README.txt",
        "Release archive contains an unexpected file"
    );
    Ok(Some(member.to_owned()))
}

fn extract_tar_gz(target: Target, root: &str, archive_bytes: &[u8]) -> Result<Vec<u8>> {
    let decoder = GzDecoder::new(Cursor::new(archive_bytes));
    let mut archive = tar::Archive::new(decoder);
    let entries = archive
        .entries()
        .context("Release is not a valid tar.gz archive")?;
    let mut seen = HashSet::new();
    let mut binary = None;
    let mut total_size = 0_u64;

    for entry in entries {
        let mut entry = entry.context("Release tar.gz contains an invalid entry")?;
        ensure!(
            seen.len() < MAX_ARCHIVE_ENTRIES,
            "Release archive has too many entries"
        );
        let name = entry
            .path()
            .context("Release tar.gz contains an invalid path")?
            .to_str()
            .context("Release tar.gz contains a non-UTF-8 path")?
            .to_owned();
        let member = safe_member(&name, root, target)?;
        let normalized = name.strip_suffix('/').unwrap_or(&name).to_owned();
        ensure!(
            seen.insert(normalized),
            "Release archive contains a duplicate path"
        );
        let size = entry
            .header()
            .size()
            .context("Release tar.gz has an invalid size")?;
        total_size = total_size.saturating_add(size);
        ensure!(
            total_size <= MAX_UNPACKED_BYTES,
            "Release archive exceeds the unpacked size limit"
        );

        if member.is_none() {
            ensure!(
                entry.header().entry_type().is_dir(),
                "Release tar.gz has a non-directory package root"
            );
            continue;
        }
        ensure!(
            entry.header().entry_type().is_file(),
            "Release tar.gz contains a link or special file"
        );
        if member.as_deref() == Some(target.binary) {
            ensure!(
                size <= MAX_UNPACKED_BYTES,
                "Release binary exceeds the size limit"
            );
            let mut bytes = Vec::with_capacity(size as usize);
            entry
                .read_to_end(&mut bytes)
                .context("Could not read the binary from the release archive")?;
            ensure!(
                bytes.len() as u64 == size,
                "Release binary was truncated in the archive"
            );
            ensure!(
                binary.replace(bytes).is_none(),
                "Release archive contains duplicate binaries"
            );
        }
    }
    binary.context("Release archive does not contain the expected D-router binary")
}

fn extract_zip(target: Target, root: &str, archive_bytes: &[u8]) -> Result<Vec<u8>> {
    let mut archive = zip::ZipArchive::new(Cursor::new(archive_bytes))
        .context("Release is not a valid ZIP archive")?;
    ensure!(
        archive.len() <= MAX_ARCHIVE_ENTRIES,
        "Release archive has too many entries"
    );
    let mut seen = HashSet::new();
    let mut binary = None;
    let mut total_size = 0_u64;

    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .context("Release ZIP contains an invalid entry")?;
        let name = entry.name().to_owned();
        let member = safe_member(&name, root, target)?;
        let enclosed = entry
            .enclosed_name()
            .context("Release ZIP contains an unsafe path")?;
        ensure!(
            enclosed.is_relative(),
            "Release ZIP contains an absolute path"
        );
        let normalized = name.strip_suffix('/').unwrap_or(&name).to_owned();
        ensure!(
            seen.insert(normalized),
            "Release archive contains a duplicate path"
        );
        let size = entry.size();
        total_size = total_size.saturating_add(size);
        ensure!(
            total_size <= MAX_UNPACKED_BYTES,
            "Release archive exceeds the unpacked size limit"
        );

        if member.is_none() {
            ensure!(
                entry.is_dir(),
                "Release ZIP has a non-directory package root"
            );
            continue;
        }
        ensure!(
            !entry.is_dir(),
            "Release ZIP contains a directory where a file is expected"
        );
        if let Some(mode) = entry.unix_mode() {
            let kind = mode & 0o170000;
            ensure!(
                kind == 0 || kind == 0o100000,
                "Release ZIP contains a symlink or special file"
            );
        }
        if member.as_deref() == Some(target.binary) {
            ensure!(
                size <= MAX_UNPACKED_BYTES,
                "Release binary exceeds the size limit"
            );
            let mut bytes = Vec::with_capacity(size as usize);
            entry
                .read_to_end(&mut bytes)
                .context("Could not read the binary from the release archive")?;
            ensure!(
                bytes.len() as u64 == size,
                "Release binary was truncated in the archive"
            );
            ensure!(
                binary.replace(bytes).is_none(),
                "Release archive contains duplicate binaries"
            );
        }
    }
    binary.context("Release archive does not contain the expected D-router binary")
}

fn validate_binary(target: Target, binary: &[u8]) -> Result<()> {
    ensure!(!binary.is_empty(), "Downloaded D-router binary is empty");
    ensure!(
        binary.len() as u64 <= MAX_UNPACKED_BYTES,
        "Downloaded D-router binary exceeds the size limit"
    );
    let valid_header = match target.platform {
        "windows" => binary.starts_with(b"MZ"),
        "linux" | "termux" => binary.starts_with(b"\x7fELF"),
        "macos" => {
            binary.starts_with(&[0xcf, 0xfa, 0xed, 0xfe])
                || binary.starts_with(&[0xfe, 0xed, 0xfa, 0xcf])
        }
        _ => false,
    };
    ensure!(
        valid_header,
        "Downloaded file is not a binary for the selected platform"
    );
    Ok(())
}

fn install_binary(executable: &Path, binary: &[u8]) -> Result<()> {
    ensure!(!binary.is_empty(), "Refusing to install an empty binary");
    let parent = executable
        .parent()
        .context("Could not find the executable directory")?;
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let staged = parent.join(format!(
        ".d-router-update-{}-{timestamp}.tmp",
        process::id()
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&staged)
        .with_context(|| format!("Could not stage update beside {}", executable.display()))?;
    let stage_result = (|| -> Result<()> {
        file.write_all(binary)
            .context("Could not write staged update")?;
        file.sync_all().context("Could not sync staged update")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(executable)
                .context("Could not inspect current executable permissions")?
                .permissions()
                .mode()
                & 0o777;
            file.set_permissions(fs::Permissions::from_mode(mode))
                .context("Could not preserve executable permissions")?;
        }
        Ok(())
    })();
    drop(file);
    if let Err(error) = stage_result {
        let _ = fs::remove_file(&staged);
        return Err(error);
    }

    #[cfg(windows)]
    {
        if let Err(error) = schedule_windows_replace(executable, &staged, binary.len()) {
            let _ = fs::remove_file(&staged);
            return Err(error);
        }
    }
    #[cfg(not(windows))]
    {
        if let Err(error) = fs::rename(&staged, executable) {
            let _ = fs::remove_file(&staged);
            return Err(error).context("Could not atomically replace the D-router executable");
        }
        if let Ok(directory) = File::open(parent) {
            let _ = directory.sync_all();
        }
    }
    Ok(())
}

#[cfg(windows)]
fn schedule_windows_replace(executable: &Path, staged: &Path, size: usize) -> Result<()> {
    use std::os::windows::process::CommandExt;

    const CREATE_NO_WINDOW: u32 = 0x08000000;
    let script = r#"
$ErrorActionPreference = 'Stop'
$source = $env:D_ROUTER_UPDATE_SOURCE
$target = $env:D_ROUTER_UPDATE_TARGET
$size = [long]$env:D_ROUTER_UPDATE_SIZE
$id = $env:D_ROUTER_UPDATE_ID
$backup = "$target.d-router-backup-$id"
$deadline = (Get-Date).AddMinutes(2)
while ((Get-Date) -lt $deadline) {
  try {
    if ([System.IO.File]::Exists($target)) {
      [System.IO.File]::Replace($source, $target, $backup, $true)
    } else {
      [System.IO.File]::Move($source, $target)
    }
    if (-not [System.IO.File]::Exists($target) -or (Get-Item -LiteralPath $target).Length -ne $size) {
      throw 'Installed binary size did not match the verified download'
    }
    if ([System.IO.File]::Exists($backup)) { [System.IO.File]::Delete($backup) }
    exit 0
  } catch {
    if ([System.IO.File]::Exists($backup)) {
      try {
        if ([System.IO.File]::Exists($target)) { [System.IO.File]::Delete($target) }
        [System.IO.File]::Move($backup, $target)
      } catch {}
      exit 1
    }
    Start-Sleep -Milliseconds 250
  }
}
exit 1
"#;
    Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            script,
        ])
        .env("D_ROUTER_UPDATE_SOURCE", staged)
        .env("D_ROUTER_UPDATE_TARGET", executable)
        .env("D_ROUTER_UPDATE_SIZE", size.to_string())
        .env(
            "D_ROUTER_UPDATE_ID",
            format!(
                "{}-{}",
                process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            ),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .context("Could not start the Windows updater helper")?;
    Ok(())
}

pub async fn run() -> Result<()> {
    let target = current_target()?;
    let current_version = Version::parse(env!("CARGO_PKG_VERSION"))?;
    let executable = fs::canonicalize(env::current_exe()?)
        .context("Could not resolve the current D-router executable path")?;
    let client = reqwest::Client::builder()
        .user_agent(concat!("d-router-updater/", env!("CARGO_PKG_VERSION")))
        .build()
        .context("Could not initialize the GitHub updater client")?;
    let result = update_with(
        &client,
        RELEASE_API_URL,
        &current_version,
        target,
        &executable,
        false,
        install_binary,
    )
    .await?;

    if let Some(version) = result {
        #[cfg(windows)]
        println!(
            "Verified D-router {version}; Windows will replace the executable after this command exits. Start D-router again to use it."
        );
        #[cfg(not(windows))]
        println!(
            "Verified and installed D-router {version}. Restart D-router to use the updated executable."
        );
    } else {
        println!("No newer stable GitHub release is available than D-router {current_version}.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use std::{
        collections::HashMap,
        net::TcpListener,
        sync::atomic::{AtomicBool, AtomicU64, Ordering},
        thread,
        time::Duration,
    };
    use zip::{CompressionMethod, write::SimpleFileOptions};

    static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new() -> Self {
            let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
            let path = env::temp_dir().join(format!("d-router-update-test-{}-{id}", process::id()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct MockServer {
        base_url: String,
        thread: Option<thread::JoinHandle<()>>,
    }

    impl MockServer {
        fn new<F>(expected_requests: usize, build_routes: F) -> Self
        where
            F: FnOnce(&str) -> HashMap<String, Vec<u8>>,
        {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let base_url = format!("http://{address}");
            let routes = build_routes(&base_url);
            let thread = thread::spawn(move || {
                for _ in 0..expected_requests {
                    let (mut stream, _) = listener.accept().unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    let mut request = Vec::new();
                    let mut buffer = [0_u8; 1024];
                    loop {
                        let count = stream.read(&mut buffer).unwrap();
                        if count == 0 {
                            break;
                        }
                        request.extend_from_slice(&buffer[..count]);
                        if request.windows(4).any(|part| part == b"\r\n\r\n") {
                            break;
                        }
                        assert!(request.len() < 8192, "mock HTTP headers are too large");
                    }
                    let first_line = String::from_utf8_lossy(&request);
                    let path = first_line
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/")
                        .to_owned();
                    let (status, body) = routes
                        .get(&path)
                        .map(|body| ("200 OK", body.as_slice()))
                        .unwrap_or(("404 Not Found", b"not found".as_slice()));
                    let header = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\nContent-Type: application/octet-stream\r\n\r\n",
                        body.len()
                    );
                    stream.write_all(header.as_bytes()).unwrap();
                    stream.write_all(body).unwrap();
                }
            });
            Self {
                base_url,
                thread: Some(thread),
            }
        }

        fn url(&self, path: &str) -> String {
            format!("{}{}", self.base_url, path)
        }

        fn finish(mut self) {
            self.thread.take().unwrap().join().unwrap();
        }
    }

    fn fake_binary(target: Target) -> Vec<u8> {
        let mut bytes = match target.platform {
            "windows" => b"MZ".to_vec(),
            "linux" | "termux" => b"\x7fELF".to_vec(),
            "macos" => vec![0xcf, 0xfa, 0xed, 0xfe],
            _ => unreachable!(),
        };
        bytes.extend_from_slice(b" test binary fixture");
        bytes
    }

    fn make_tar_gz(root: &str, binary_name: &str, contents: &[u8]) -> Vec<u8> {
        let encoder = GzEncoder::new(Vec::new(), Compression::default());
        let mut archive = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(contents.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        archive
            .append_data(&mut header, format!("{root}/{binary_name}"), contents)
            .unwrap();
        archive.into_inner().unwrap().finish().unwrap()
    }

    fn make_zip(path: &str, contents: &[u8]) -> Vec<u8> {
        let cursor = Cursor::new(Vec::new());
        let mut archive = zip::ZipWriter::new(cursor);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        archive.start_file(path, options).unwrap();
        archive.write_all(contents).unwrap();
        archive.finish().unwrap().into_inner()
    }

    fn checksum_text(name: &str, bytes: &[u8]) -> String {
        format!("{}  {name}\n", sha256_hex(bytes))
    }

    fn mock_release(
        tag: &str,
        target: Target,
        archive: Vec<u8>,
        checksum: String,
        draft: bool,
        prerelease: bool,
    ) -> MockServer {
        let expected_requests = if draft || prerelease { 1 } else { 3 };
        MockServer::new(expected_requests, |base_url| {
            let archive_name = target.archive_name(tag);
            let checksum_name = format!("{archive_name}.sha256");
            let metadata = serde_json::json!({
                "tag_name": tag,
                "html_url": format!("https://github.com/dikaofcx/d-router/releases/tag/{tag}"),
                "draft": draft,
                "prerelease": prerelease,
                "assets": [
                    { "name": archive_name, "browser_download_url": format!("{base_url}/assets/{archive_name}") },
                    { "name": checksum_name, "browser_download_url": format!("{base_url}/assets/{checksum_name}") }
                ]
            });
            let mut routes = HashMap::new();
            routes.insert("/release".to_owned(), metadata.to_string().into_bytes());
            routes.insert(format!("/assets/{archive_name}"), archive);
            routes.insert(format!("/assets/{checksum_name}"), checksum.into_bytes());
            routes
        })
    }

    fn test_client() -> reqwest::Client {
        reqwest::Client::builder()
            .user_agent("d-router-updater-test")
            .build()
            .unwrap()
    }

    #[test]
    fn maps_all_seven_release_targets_and_rejects_unsupported_platforms() {
        let cases = [
            ("linux", "x86_64", "linux", "x86_64", ArchiveFormat::TarGz),
            ("linux", "aarch64", "linux", "aarch64", ArchiveFormat::TarGz),
            (
                "android",
                "aarch64",
                "termux",
                "aarch64",
                ArchiveFormat::TarGz,
            ),
            ("windows", "x86_64", "windows", "x86_64", ArchiveFormat::Zip),
            (
                "windows",
                "aarch64",
                "windows",
                "aarch64",
                ArchiveFormat::Zip,
            ),
            ("macos", "x86_64", "macos", "x86_64", ArchiveFormat::TarGz),
            ("macos", "aarch64", "macos", "aarch64", ArchiveFormat::TarGz),
        ];
        for (os, arch, platform, target_arch, format) in cases {
            let target = target_for(os, arch).unwrap();
            assert_eq!(target.platform, platform);
            assert_eq!(target.arch, target_arch);
            assert_eq!(target.format, format);
        }
        assert!(target_for("freebsd", "x86_64").is_none());
        assert!(target_for("android", "x86_64").is_none());
    }

    #[test]
    fn checksum_accepts_matching_digest_and_rejects_mismatch_malformed_or_wrong_name() {
        let archive = b"release archive bytes";
        verify_sha256(
            "package.tar.gz",
            archive,
            &checksum_text("package.tar.gz", archive),
        )
        .unwrap();
        assert!(
            verify_sha256(
                "package.tar.gz",
                archive,
                &format!("{}  package.tar.gz", "0".repeat(64))
            )
            .is_err()
        );
        assert!(verify_sha256("package.tar.gz", archive, "not-a-digest  package.tar.gz").is_err());
        assert!(
            verify_sha256(
                "package.tar.gz",
                archive,
                &checksum_text("other.tar.gz", archive)
            )
            .is_err()
        );
    }

    #[test]
    fn extracts_only_expected_binary_from_tar_gz_and_zip() {
        let linux = target_for("linux", "x86_64").unwrap();
        let linux_binary = fake_binary(linux);
        let linux_archive = make_tar_gz(&linux.package_root("v0.1.1"), linux.binary, &linux_binary);
        let linux_name = linux.archive_name("v0.1.1");
        let linux_checksum = checksum_text(&linux_name, &linux_archive);
        assert_eq!(
            extract_verified_binary(
                linux,
                "v0.1.1",
                &linux_name,
                &linux_archive,
                &linux_checksum
            )
            .unwrap(),
            linux_binary
        );

        let windows = target_for("windows", "x86_64").unwrap();
        let windows_binary = fake_binary(windows);
        let windows_name = windows.archive_name("v0.1.1");
        let windows_archive = make_zip(
            &format!("{}/{}", windows.package_root("v0.1.1"), windows.binary),
            &windows_binary,
        );
        let windows_checksum = checksum_text(&windows_name, &windows_archive);
        assert_eq!(
            extract_verified_binary(
                windows,
                "v0.1.1",
                &windows_name,
                &windows_archive,
                &windows_checksum
            )
            .unwrap(),
            windows_binary
        );
    }

    #[test]
    fn rejects_zip_traversal_paths_even_with_a_valid_checksum() {
        let target = target_for("windows", "x86_64").unwrap();
        let name = target.archive_name("v0.1.1");
        let archive = make_zip(
            &format!("{}/../{}", target.package_root("v0.1.1"), target.binary),
            &fake_binary(target),
        );
        let checksum = checksum_text(&name, &archive);
        assert!(extract_verified_binary(target, "v0.1.1", &name, &archive, &checksum).is_err());
    }

    #[tokio::test]
    async fn fetches_latest_release_and_calls_installer_only_after_checksum_passes() {
        let target = target_for("linux", "x86_64").unwrap();
        let tag = "v0.1.1";
        let name = target.archive_name(tag);
        let binary = fake_binary(target);
        let archive = make_tar_gz(&target.package_root(tag), target.binary, &binary);
        let checksum = checksum_text(&name, &archive);
        let server = mock_release(tag, target, archive, checksum, false, false);
        let dir = TempDir::new();
        let executable = dir.path().join("d-router");
        fs::write(&executable, b"old executable").unwrap();
        let current = Version::parse("0.1.0").unwrap();
        let installed = AtomicBool::new(false);
        let result = update_with(
            &test_client(),
            &server.url("/release"),
            &current,
            target,
            &executable,
            true,
            |path, bytes| {
                installed.store(true, Ordering::SeqCst);
                fs::write(path, bytes).context("test installer could not write candidate")
            },
        )
        .await
        .unwrap();
        assert_eq!(result, Some(Version::parse("0.1.1").unwrap()));
        assert!(installed.load(Ordering::SeqCst));
        assert_eq!(fs::read(&executable).unwrap(), binary);
        server.finish();
    }

    #[tokio::test]
    async fn checksum_failure_never_calls_installer_or_changes_existing_binary() {
        let target = target_for("linux", "x86_64").unwrap();
        let tag = "v0.1.1";
        let name = target.archive_name(tag);
        let binary = fake_binary(target);
        let archive = make_tar_gz(&target.package_root(tag), target.binary, &binary);
        let checksum = format!("{}  {name}\n", "0".repeat(64));
        let server = mock_release(tag, target, archive, checksum, false, false);
        let dir = TempDir::new();
        let executable = dir.path().join("d-router");
        let original = b"old executable";
        fs::write(&executable, original).unwrap();
        let current = Version::parse("0.1.0").unwrap();
        let installed = AtomicBool::new(false);
        let result = update_with(
            &test_client(),
            &server.url("/release"),
            &current,
            target,
            &executable,
            true,
            |path, bytes| {
                installed.store(true, Ordering::SeqCst);
                fs::write(path, bytes).context("test installer could not write candidate")
            },
        )
        .await;
        assert!(result.is_err());
        assert!(!installed.load(Ordering::SeqCst));
        assert_eq!(fs::read(&executable).unwrap(), original);
        server.finish();
    }

    #[tokio::test]
    async fn does_not_downgrade_when_latest_release_is_v0_1_0() {
        let target = target_for("linux", "x86_64").unwrap();
        let server = MockServer::new(1, |_| {
            let metadata = serde_json::json!({
                "tag_name": "v0.1.0",
                "html_url": "https://github.com/dikaofcx/d-router/releases/tag/v0.1.0",
                "draft": false,
                "prerelease": false,
                "assets": []
            });
            HashMap::from([("/release".to_owned(), metadata.to_string().into_bytes())])
        });
        let dir = TempDir::new();
        let executable = dir.path().join("d-router");
        let original = b"existing v0.1.1 executable";
        fs::write(&executable, original).unwrap();
        let installed = AtomicBool::new(false);
        let result = update_with(
            &test_client(),
            &server.url("/release"),
            &Version::parse("0.1.1").unwrap(),
            target,
            &executable,
            true,
            |path, bytes| {
                installed.store(true, Ordering::SeqCst);
                fs::write(path, bytes).context("test installer could not write candidate")
            },
        )
        .await
        .unwrap();
        assert_eq!(result, None);
        assert!(!installed.load(Ordering::SeqCst));
        assert_eq!(fs::read(&executable).unwrap(), original);
        server.finish();
    }

    #[tokio::test]
    async fn refuses_draft_and_prerelease_metadata_before_downloading_assets() {
        let target = target_for("linux", "x86_64").unwrap();
        for (draft, prerelease) in [(true, false), (false, true)] {
            let server = mock_release(
                "v0.1.2",
                target,
                Vec::new(),
                String::new(),
                draft,
                prerelease,
            );
            let result = fetch_candidate(
                &test_client(),
                &server.url("/release"),
                &Version::parse("0.1.0").unwrap(),
                target,
                true,
            )
            .await;
            assert!(result.is_err());
            server.finish();
        }
    }

    #[test]
    fn installs_verified_binary_atomically_on_non_windows_and_stages_windows_replacement() {
        let target = target_for(env::consts::OS, env::consts::ARCH).unwrap();
        let dir = TempDir::new();
        let executable = dir.path().join(target.binary);
        fs::write(&executable, b"old executable").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let binary = fake_binary(target);
        install_binary(&executable, &binary).unwrap();
        #[cfg(windows)]
        {
            // Match the helper's two-minute retry window in the assertion.
            let deadline = std::time::Instant::now() + Duration::from_secs(120);
            while std::time::Instant::now() < deadline {
                if fs::read(&executable).ok().as_deref() == Some(binary.as_slice()) {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
        assert_eq!(fs::read(&executable).unwrap(), binary);
    }
}
