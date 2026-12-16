use anyhow::{Context, Result, ensure};
use chrono::Utc;
use rusqlite::{Connection, OpenFlags, backup::Backup};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

const KEEP_BACKUPS: usize = 3;
const USAGE_COLUMNS: &[&str] = &[
    "id",
    "request_id",
    "attempt_index",
    "at",
    "model",
    "provider",
    "provider_id",
    "account_name",
    "upstream_model",
    "outcome",
    "http_status",
    "failure_kind",
    "input_tokens",
    "output_tokens",
    "input_tokens_reported",
    "output_tokens_reported",
    "cached_input_tokens",
    "cache_creation_input_tokens",
    "reasoning_output_tokens",
    "duration_ms",
];
const MODEL_PRICE_COLUMNS: &[&str] = &["model", "input_usd_per_million", "output_usd_per_million"];
const QUOTA_SNAPSHOT_COLUMNS: &[&str] = &["scope", "provider_id", "account_id", "snapshot_json"];
const USAGE_INDEXES: &[&str] = &[
    "usage_events_request_id_idx",
    "usage_events_at_idx",
    "usage_events_model_idx",
    "usage_events_provider_idx",
];

/// Make a SQLite-consistent snapshot only when an existing D-router database
/// needs a schema change. A failed snapshot aborts startup before migrations run.
pub(crate) fn backup_if_schema_migration_pending(
    connection: &Connection,
    database_path: &Path,
) -> Result<Option<PathBuf>> {
    if database_path == Path::new(":memory:") || !has_user_tables(connection)? {
        return Ok(None);
    }
    if schema_is_current(connection)? {
        return Ok(None);
    }
    let backup = write_pre_migration_backup(connection, database_path)?;
    Ok(Some(backup))
}

/// Restore a checksum-verified, integrity-checked D-router SQLite backup.
/// The caller must stop the running gateway before invoking this operation.
pub fn restore_usage_database(backup_path: &Path, database_path: &Path) -> Result<()> {
    ensure!(
        backup_path != database_path,
        "The backup path and destination database path must be different"
    );
    ensure!(
        database_path != Path::new(":memory:"),
        "Restore requires a file-backed SQLite database"
    );
    ensure_regular_non_symlink(backup_path, "backup")?;
    let backup_checksum_path = checksum_path(backup_path);
    ensure_regular_non_symlink(&backup_checksum_path, "backup checksum")?;

    if database_path.exists() {
        ensure_regular_non_symlink(database_path, "destination database")?;
        if let (Ok(source), Ok(destination)) =
            (backup_path.canonicalize(), database_path.canonicalize())
        {
            ensure!(
                source != destination,
                "The backup path and destination database path resolve to the same file"
            );
        }
    }
    ensure_no_sqlite_journal_files(database_path)?;

    let expected_checksum = fs::read_to_string(&backup_checksum_path)
        .with_context(|| format!("Could not read checksum {}", backup_checksum_path.display()))?
        .trim()
        .to_ascii_lowercase();
    ensure!(
        expected_checksum.len() == 64
            && expected_checksum
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit()),
        "Backup checksum must be a 64-character SHA-256 digest"
    );
    let actual_checksum = sha256_file(backup_path)?;
    ensure!(
        actual_checksum == expected_checksum,
        "Backup checksum mismatch; destination database was not changed"
    );

    let source = Connection::open_with_flags(backup_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("Could not open backup {}", backup_path.display()))?;
    verify_integrity(&source).context("Backup failed SQLite integrity_check")?;
    ensure!(
        has_d_router_tables(&source)?,
        "Backup does not contain a recognized D-router usage or pricing table"
    );

    let parent = parent_or_current(database_path);
    fs::create_dir_all(parent).with_context(|| {
        format!(
            "Could not create destination directory {}",
            parent.display()
        )
    })?;
    let temporary_path = parent.join(format!(
        ".{}.restore-{}.tmp",
        database_file_name(database_path),
        Uuid::new_v4().simple()
    ));
    let mut temporary_file = create_private_file(&temporary_path)?;
    temporary_file.flush()?;
    drop(temporary_file);

    let restore_result = (|| -> Result<()> {
        copy_database(&source, &temporary_path).context("Could not prepare restored database")?;
        drop(source);
        set_private_permissions(&temporary_path)?;
        sync_file(&temporary_path)?;
        {
            let restored =
                Connection::open_with_flags(&temporary_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
                    .context("Could not verify the prepared restored database")?;
            verify_integrity(&restored).context("Restored database failed integrity_check")?;
            ensure!(
                has_d_router_tables(&restored)?,
                "Restored database does not contain a recognized D-router table"
            );
        }
        install_restored_database(&temporary_path, database_path)?;
        sync_directory(parent)?;
        Ok(())
    })();

    if restore_result.is_err() {
        let _ = fs::remove_file(&temporary_path);
    }
    restore_result
}

fn write_pre_migration_backup(connection: &Connection, database_path: &Path) -> Result<PathBuf> {
    let parent = parent_or_current(database_path);
    fs::create_dir_all(parent)
        .with_context(|| format!("Could not create backup directory {}", parent.display()))?;
    let timestamp = Utc::now().format("%Y%m%dT%H%M%S%.9fZ");
    let final_name = format!(
        "{}.pre-migration-{timestamp}-{}.sqlite",
        database_file_name(database_path),
        Uuid::new_v4().simple()
    );
    let backup_path = parent.join(&final_name);
    let temporary_path = parent.join(format!(".{final_name}.tmp"));
    let temporary_checksum_path = checksum_path(&temporary_path);
    let backup_checksum_path = checksum_path(&backup_path);

    let result = (|| -> Result<()> {
        let mut temporary_file = create_private_file(&temporary_path)?;
        temporary_file.flush()?;
        drop(temporary_file);

        copy_database(connection, &temporary_path)
            .context("Could not create SQLite pre-migration snapshot")?;
        set_private_permissions(&temporary_path)?;
        sync_file(&temporary_path)?;
        {
            let snapshot =
                Connection::open_with_flags(&temporary_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
                    .context("Could not reopen SQLite pre-migration snapshot")?;
            verify_integrity(&snapshot).context("Pre-migration snapshot failed integrity_check")?;
        }
        let digest = sha256_file(&temporary_path)?;
        let mut checksum_file = create_private_file(&temporary_checksum_path)?;
        writeln!(checksum_file, "{digest}")?;
        checksum_file.sync_all()?;

        fs::rename(&temporary_path, &backup_path).with_context(|| {
            format!(
                "Could not finalize pre-migration backup {}",
                backup_path.display()
            )
        })?;
        if let Err(error) = fs::rename(&temporary_checksum_path, &backup_checksum_path) {
            let _ = fs::remove_file(&backup_path);
            return Err(error).with_context(|| {
                format!(
                    "Could not finalize backup checksum {}",
                    backup_checksum_path.display()
                )
            });
        }
        sync_directory(parent)?;
        Ok(())
    })();

    if let Err(error) = result {
        let _ = fs::remove_file(&temporary_path);
        let _ = fs::remove_file(&temporary_checksum_path);
        let _ = fs::remove_file(&backup_path);
        let _ = fs::remove_file(&backup_checksum_path);
        return Err(error);
    }

    if let Err(error) = prune_old_backups(database_path) {
        tracing::warn!(%error, "could not prune old SQLite migration backups");
    }
    Ok(backup_path)
}

fn copy_database(source: &Connection, destination_path: &Path) -> Result<()> {
    let mut destination = Connection::open(destination_path).with_context(|| {
        format!(
            "Could not open SQLite snapshot target {}",
            destination_path.display()
        )
    })?;
    destination.busy_timeout(Duration::from_secs(5))?;
    let backup = Backup::new(source, &mut destination)
        .context("Could not initialize SQLite online backup")?;
    backup
        .run_to_completion(32, Duration::from_millis(50), None)
        .context("SQLite online backup did not complete")?;
    Ok(())
}

fn schema_is_current(connection: &Connection) -> Result<bool> {
    if !table_exists(connection, "usage_events")?
        || !table_exists(connection, "model_prices")?
        || !table_exists(connection, "quota_snapshots")?
    {
        return Ok(false);
    }
    let usage_columns = table_columns(connection, "usage_events")?;
    let price_columns = table_columns(connection, "model_prices")?;
    let quota_columns = table_columns(connection, "quota_snapshots")?;
    if !USAGE_COLUMNS
        .iter()
        .all(|column| usage_columns.iter().any(|item| item == column))
        || !MODEL_PRICE_COLUMNS
            .iter()
            .all(|column| price_columns.iter().any(|item| item == column))
        || !QUOTA_SNAPSHOT_COLUMNS
            .iter()
            .all(|column| quota_columns.iter().any(|item| item == column))
    {
        return Ok(false);
    }
    for index in USAGE_INDEXES {
        let exists: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name=?1)",
            [index],
            |row| row.get(0),
        )?;
        if !exists {
            return Ok(false);
        }
    }
    Ok(true)
}

fn table_exists(connection: &Connection, table: &str) -> Result<bool> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        [table],
        |row| row.get(0),
    )?)
}

fn table_columns(connection: &Connection, table: &str) -> Result<Vec<String>> {
    let sql = match table {
        "usage_events" => "PRAGMA table_info(usage_events)",
        "model_prices" => "PRAGMA table_info(model_prices)",
        "quota_snapshots" => "PRAGMA table_info(quota_snapshots)",
        _ => anyhow::bail!("Unknown D-router table '{table}'"),
    };
    let mut statement = connection.prepare(sql)?;
    Ok(statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

fn has_user_tables(connection: &Connection) -> Result<bool> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%')",
        [],
        |row| row.get(0),
    )?)
}

fn has_d_router_tables(connection: &Connection) -> Result<bool> {
    Ok(table_exists(connection, "usage_events")?
        || table_exists(connection, "model_prices")?
        || table_exists(connection, "quota_snapshots")?)
}

fn verify_integrity(connection: &Connection) -> Result<()> {
    let result: String = connection.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    ensure!(result == "ok", "SQLite integrity_check returned '{result}'");
    Ok(())
}

fn prune_old_backups(database_path: &Path) -> Result<()> {
    let mut backups = list_pre_migration_backups(database_path)?;
    backups.sort_by(|left, right| {
        right
            .file_name()
            .unwrap_or_default()
            .cmp(left.file_name().unwrap_or_default())
    });
    for old_backup in backups.into_iter().skip(KEEP_BACKUPS) {
        fs::remove_file(&old_backup)
            .with_context(|| format!("Could not remove old backup {}", old_backup.display()))?;
        let checksum = checksum_path(&old_backup);
        if checksum.exists() {
            fs::remove_file(&checksum)
                .with_context(|| format!("Could not remove old checksum {}", checksum.display()))?;
        }
    }
    Ok(())
}

pub(crate) fn list_pre_migration_backups(database_path: &Path) -> Result<Vec<PathBuf>> {
    let parent = parent_or_current(database_path);
    let prefix = format!("{}.pre-migration-", database_file_name(database_path));
    let mut backups = Vec::new();
    if !parent.exists() {
        return Ok(backups);
    }
    for entry in fs::read_dir(parent)
        .with_context(|| format!("Could not inspect backup directory {}", parent.display()))?
    {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(&prefix) && name.ends_with(".sqlite") {
            backups.push(entry.path());
        }
    }
    Ok(backups)
}

pub(crate) fn checksum_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".sha256");
    PathBuf::from(name)
}

fn sha256_file(path: &Path) -> Result<String> {
    let mut file =
        File::open(path).with_context(|| format!("Could not read {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn create_private_file(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(path)
        .with_context(|| format!("Could not create {}", path.display()))
}

fn set_private_permissions(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn sync_file(path: &Path) -> Result<()> {
    OpenOptions::new().write(true).open(path)?.sync_all()?;
    Ok(())
}

fn sync_directory(path: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn ensure_regular_non_symlink(path: &Path, label: &str) -> Result<()> {
    let metadata = fs::symlink_metadata(path)
        .with_context(|| format!("Could not inspect {label} {}", path.display()))?;
    ensure!(
        metadata.file_type().is_file(),
        "The {label} must be a regular file, not a symlink or directory"
    );
    Ok(())
}

fn ensure_no_sqlite_journal_files(database_path: &Path) -> Result<()> {
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut name = database_path.as_os_str().to_os_string();
        name.push(suffix);
        let companion = PathBuf::from(name);
        ensure!(
            !companion.exists(),
            "Cannot restore while SQLite journal file {} exists; stop D-router and resolve the journal first",
            companion.display()
        );
    }
    Ok(())
}

fn install_restored_database(temporary_path: &Path, database_path: &Path) -> Result<()> {
    #[cfg(not(windows))]
    {
        fs::rename(temporary_path, database_path).with_context(|| {
            format!(
                "Could not atomically replace database {}",
                database_path.display()
            )
        })?;
    }
    #[cfg(windows)]
    {
        if database_path.exists() {
            let rollback_path = database_path.with_file_name(format!(
                ".{}.restore-{}.rollback",
                database_file_name(database_path),
                Uuid::new_v4().simple()
            ));
            fs::rename(database_path, &rollback_path).with_context(|| {
                format!(
                    "Could not preserve existing database {}",
                    database_path.display()
                )
            })?;
            if let Err(error) = fs::rename(temporary_path, database_path) {
                let restore_old = fs::rename(&rollback_path, database_path);
                if let Err(restore_error) = restore_old {
                    return Err(error).context(format!(
                        "Could not install restored database, and rollback failed: {restore_error}"
                    ));
                }
                return Err(error).with_context(|| {
                    format!(
                        "Could not install restored database {}",
                        database_path.display()
                    )
                });
            }
            fs::remove_file(&rollback_path).with_context(|| {
                format!(
                    "Could not remove replaced database {}",
                    rollback_path.display()
                )
            })?;
        } else {
            fs::rename(temporary_path, database_path).with_context(|| {
                format!(
                    "Could not install restored database {}",
                    database_path.display()
                )
            })?;
        }
    }
    Ok(())
}

fn parent_or_current(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn database_file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "usage.sqlite".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_path(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!("d-router-{label}-{}.sqlite", Uuid::new_v4()))
    }

    fn create_legacy_database(path: &Path) -> Connection {
        let connection = Connection::open(path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE usage_events (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    request_id TEXT NOT NULL,
                    at TEXT NOT NULL,
                    model TEXT NOT NULL,
                    provider TEXT NOT NULL,
                    outcome TEXT NOT NULL,
                    http_status INTEGER,
                    input_tokens INTEGER NOT NULL DEFAULT 0,
                    output_tokens INTEGER NOT NULL DEFAULT 0,
                    duration_ms INTEGER NOT NULL DEFAULT 0
                 );
                 INSERT INTO usage_events
                    (request_id, at, model, provider, outcome, input_tokens, output_tokens)
                    VALUES ('before-migration', '2026-12-01T00:00:00Z', 'legacy-model', 'legacy-provider', 'success', 17, 9);",
            )
            .unwrap();
        connection
    }

    fn cleanup_database_and_backups(path: &Path) {
        let _ = fs::remove_file(path);
        for suffix in ["-wal", "-shm", "-journal"] {
            let mut name = path.as_os_str().to_os_string();
            name.push(suffix);
            let _ = fs::remove_file(PathBuf::from(name));
        }
        if let Ok(backups) = list_pre_migration_backups(path) {
            for backup in backups {
                let _ = fs::remove_file(checksum_path(&backup));
                let _ = fs::remove_file(backup);
            }
        }
    }

    #[test]
    fn pre_migration_backup_preserves_legacy_schema_and_data_with_verified_checksum() {
        let path = test_path("backup-migration");
        let legacy = create_legacy_database(&path);
        let backup = backup_if_schema_migration_pending(&legacy, &path)
            .unwrap()
            .expect("legacy schema should trigger a backup");
        drop(legacy);

        assert!(backup.is_file());
        let expected = fs::read_to_string(checksum_path(&backup)).unwrap();
        assert_eq!(expected.trim(), sha256_file(&backup).unwrap());
        let snapshot = Connection::open(&backup).unwrap();
        verify_integrity(&snapshot).unwrap();
        let count: i64 = snapshot
            .query_row("SELECT COUNT(*) FROM usage_events", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
        let columns = table_columns(&snapshot, "usage_events").unwrap();
        assert!(!columns.iter().any(|column| column == "attempt_index"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(checksum_path(&backup))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        cleanup_database_and_backups(&path);
    }

    #[test]
    fn restore_accepts_older_valid_schema_and_replaces_target_only_after_verification() {
        let source_path = test_path("restore-source");
        let target_path = test_path("restore-target");
        let legacy = create_legacy_database(&source_path);
        let backup = backup_if_schema_migration_pending(&legacy, &source_path)
            .unwrap()
            .unwrap();
        drop(legacy);
        {
            let existing = Connection::open(&target_path).unwrap();
            existing
                .execute_batch(
                    "CREATE TABLE keep_me (value TEXT); INSERT INTO keep_me VALUES ('old');",
                )
                .unwrap();
        }

        restore_usage_database(&backup, &target_path).unwrap();
        let restored =
            Connection::open_with_flags(&target_path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        verify_integrity(&restored).unwrap();
        let count: i64 = restored
            .query_row("SELECT COUNT(*) FROM usage_events", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
        assert!(!table_exists(&restored, "keep_me").unwrap());
        assert!(
            !table_columns(&restored, "usage_events")
                .unwrap()
                .iter()
                .any(|column| column == "attempt_index")
        );

        cleanup_database_and_backups(&source_path);
        cleanup_database_and_backups(&target_path);
    }

    #[test]
    fn checksum_mismatch_leaves_existing_database_untouched() {
        let source_path = test_path("restore-checksum-source");
        let target_path = test_path("restore-checksum-target");
        let legacy = create_legacy_database(&source_path);
        let backup = backup_if_schema_migration_pending(&legacy, &source_path)
            .unwrap()
            .unwrap();
        drop(legacy);
        fs::write(checksum_path(&backup), format!("{}\n", "0".repeat(64))).unwrap();
        {
            let target = Connection::open(&target_path).unwrap();
            target
                .execute_batch(
                    "CREATE TABLE keep_me (value TEXT); INSERT INTO keep_me VALUES ('safe');",
                )
                .unwrap();
        }

        assert!(restore_usage_database(&backup, &target_path).is_err());
        let target = Connection::open(&target_path).unwrap();
        let value: String = target
            .query_row("SELECT value FROM keep_me", [], |row| row.get(0))
            .unwrap();
        assert_eq!(value, "safe");

        cleanup_database_and_backups(&source_path);
        cleanup_database_and_backups(&target_path);
    }

    #[test]
    fn malformed_backup_with_matching_checksum_is_rejected_without_replacing_target() {
        let backup_path = test_path("restore-invalid-backup");
        let target_path = test_path("restore-invalid-target");
        fs::write(&backup_path, b"not a sqlite database").unwrap();
        fs::write(
            checksum_path(&backup_path),
            format!("{}\n", sha256_file(&backup_path).unwrap()),
        )
        .unwrap();
        {
            let target = Connection::open(&target_path).unwrap();
            target
                .execute_batch(
                    "CREATE TABLE keep_me (value TEXT); INSERT INTO keep_me VALUES ('safe');",
                )
                .unwrap();
        }

        assert!(restore_usage_database(&backup_path, &target_path).is_err());
        let target = Connection::open(&target_path).unwrap();
        let value: String = target
            .query_row("SELECT value FROM keep_me", [], |row| row.get(0))
            .unwrap();
        assert_eq!(value, "safe");

        let _ = fs::remove_file(checksum_path(&backup_path));
        let _ = fs::remove_file(&backup_path);
        cleanup_database_and_backups(&target_path);
    }

    #[test]
    fn migration_backup_retention_keeps_the_three_newest_generations() {
        let path = test_path("backup-retention");
        let legacy = create_legacy_database(&path);
        for _ in 0..5 {
            backup_if_schema_migration_pending(&legacy, &path)
                .unwrap()
                .expect("legacy schema should keep requiring migration");
            std::thread::sleep(Duration::from_millis(2));
        }
        drop(legacy);
        assert_eq!(
            list_pre_migration_backups(&path).unwrap().len(),
            KEEP_BACKUPS
        );
        cleanup_database_and_backups(&path);
    }
}
