#!/usr/bin/env python3
"""Package a prebuilt D-router executable for one supported release target."""

from __future__ import annotations

import argparse
import hashlib
import shutil
import tarfile
import tempfile
import tomllib
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TARGETS = {
    "x86_64-unknown-linux-gnu": ("linux", "x86_64", "tar.gz"),
    "aarch64-unknown-linux-gnu": ("linux", "aarch64", "tar.gz"),
    "aarch64-linux-android": ("termux", "aarch64", "tar.gz"),
    "x86_64-pc-windows-msvc": ("windows", "x86_64", "zip"),
    "aarch64-pc-windows-msvc": ("windows", "aarch64", "zip"),
    "x86_64-apple-darwin": ("macos", "x86_64", "tar.gz"),
    "aarch64-apple-darwin": ("macos", "aarch64", "tar.gz"),
}

RUN_SH = """#!/usr/bin/env sh
set -eu
cd "$(dirname "$0")"
exec ./d-router "$@"
"""
RUN_BAT = """@echo off
cd /d "%~dp0"
"%~dp0d-router.exe" %*
"""


def readme(version: str, platform: str, arch: str) -> str:
    title = {
        "termux": "Termux (Android)",
        "linux": "Linux",
        "windows": "Windows",
        "macos": "macOS",
    }[platform]
    launch = "run.bat" if platform == "windows" else "./run.sh"
    notes = []
    if platform == "windows":
        data_defaults = (
            "- Config: ~/.config/d-router/config.json under HOME when HOME is set; "
            "otherwise d-router-config.json beside run.bat.\n"
            "- Usage database: ~/.config/d-router/usage.sqlite under HOME when HOME "
            "is set; otherwise d-router-usage.sqlite beside run.bat."
        )
    else:
        data_defaults = (
            "- Config: ~/.config/d-router/config.json (under the device's home directory).\n"
            "- Usage database: ~/.config/d-router/usage.sqlite."
        )
    if platform == "termux":
        notes.append("This build targets 64-bit ARM Termux (aarch64). Install it inside Termux; do not use the Android app installer.")
    if platform == "macos":
        notes.append("This binary is not signed or notarized. If macOS blocks it, use Privacy & Security to review and allow this specific app only if you trust its source.")
    if platform == "windows":
        notes.append("Windows SmartScreen may show an unknown-publisher warning because this binary is not code-signed. Verify the download checksum and source before choosing whether to run it.")

    extra = "\n".join(notes)
    return f"""D-router {version} — {title} {arch}

Quick start
1. Extract this archive.
2. Run {launch} from the extracted folder.
3. Open http://127.0.0.1:20128 on the same device.
4. Add a provider, model mapping, and credentials in the dashboard.

No Rust, Cargo, compiler, or build step is needed on the device. The dashboard
assets are embedded in the executable. D-router starts with no provider set up,
so AI requests work after you configure a provider in the dashboard.

Defaults and data
- Binds only to 127.0.0.1; port 20128.
{data_defaults}
- Set environment variables before launching to override defaults. See env.example.

Safety
Do not bind to a non-loopback address unless you configure an active API key and
D_ROUTER_ADMIN_TOKEN. Use TLS/reverse proxy for network exposure; D-router does
not provide TLS itself. Protect the local config because provider credentials
are stored there.
{extra}

The archive contains no provider credentials. See LICENSE for licensing.
""".replace("\n\n\n", "\n\n")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", required=True, choices=sorted(TARGETS))
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--output-dir", required=True, type=Path)
    args = parser.parse_args()

    if not args.binary.is_file():
        parser.error(f"binary does not exist: {args.binary}")

    platform, arch, archive_type = TARGETS[args.target]
    version = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
    name = f"d-router-v{version}-{platform}-{arch}"
    output_dir = args.output_dir.resolve()
    output_dir.mkdir(parents=True, exist_ok=True)
    archive = output_dir / f"{name}.{archive_type}"
    binary_name = "d-router.exe" if platform == "windows" else "d-router"

    with tempfile.TemporaryDirectory(prefix="d-router-package-") as temp_dir:
        package_dir = Path(temp_dir) / name
        package_dir.mkdir()
        shutil.copy2(args.binary, package_dir / binary_name)
        shutil.copy2(ROOT / ".env.example", package_dir / "env.example")
        shutil.copy2(ROOT / "LICENSE", package_dir / "LICENSE")
        (package_dir / "README.txt").write_text(readme(version, platform, arch), encoding="utf-8")

        if platform == "windows":
            (package_dir / "run.bat").write_text(RUN_BAT, encoding="utf-8", newline="\r\n")
            with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED) as output:
                for path in sorted(package_dir.iterdir()):
                    output.write(path, f"{name}/{path.name}")
        else:
            run_script = package_dir / "run.sh"
            run_script.write_text(RUN_SH, encoding="utf-8")
            run_script.chmod(0o755)
            with tarfile.open(archive, "w:gz") as output:
                output.add(package_dir, arcname=name)

    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    (output_dir / f"{archive.name}.sha256").write_text(f"{digest}  {archive.name}\n", encoding="ascii")
    print(f"Created {archive}")
    print(f"SHA-256 {digest}")


if __name__ == "__main__":
    main()
