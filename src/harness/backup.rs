use super::*;
use fs2::FileExt;
use rusqlite::{Connection, OpenFlags};
use std::{
    fs::{self, File, OpenOptions},
    os::unix::fs::OpenOptionsExt,
};

pub const APPLICATION_ID: u32 = 0x4d454f57;
pub const SCHEMA_VERSION: u32 = 20;
const BACKUP_HEADROOM_BYTES: u64 = 64 * 1024 * 1024;
const MIGRATION_HEADROOM_BYTES: u64 = 16 * 1024 * 1024;

pub fn available_bytes(path: &Path) -> Result<u64> {
    let stat = rustix::fs::statvfs(path).context("read filesystem free space")?;
    #[allow(clippy::unnecessary_cast)]
    Ok((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
}

pub fn require_space(path: &Path, needed: u64, label: &str) -> Result<()> {
    let free = available_bytes(path)?;
    ensure!(
        free >= needed,
        "insufficient disk space for {label}: {} MiB free, need at least {} MiB",
        free / (1024 * 1024),
        needed.div_ceil(1024 * 1024)
    );
    Ok(())
}

pub(super) fn snapshot_before_migration(
    home: &Path,
    db: &Connection,
    from_version: u32,
) -> Result<Option<std::path::PathBuf>> {
    if from_version == 0 || from_version >= SCHEMA_VERSION {
        return Ok(None);
    }
    let destination = home.join(format!("gateway.sqlite3.pre-v{from_version}"));
    match destination.symlink_metadata() {
        Ok(meta) => {
            ensure!(
                meta.is_file(),
                "pre-migration snapshot must be a regular file"
            );
            ensure!(
                verify_snapshot(&destination)? == from_version,
                "pre-migration snapshot has the wrong schema version"
            );
            return Ok(Some(destination));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
        Err(error) => return Err(error.into()),
    }
    let source = home.join("gateway.sqlite3");
    let source_len = source.symlink_metadata().map(|m| m.len()).unwrap_or(0);
    require_space(
        home,
        source_len.saturating_add(MIGRATION_HEADROOM_BYTES),
        "pre-migration snapshot",
    )?;
    let temp = tempfile::NamedTempFile::new_in(home)?;
    let path = temp
        .path()
        .to_str()
        .context("pre-migration snapshot path must be UTF-8")?;
    db.execute("VACUUM INTO ?1", [path])?;
    temp.as_file().sync_all()?;
    verify_snapshot(temp.path())?;
    temp.persist_noclobber(&destination)?;
    File::open(home)?.sync_all()?;
    Ok(Some(destination))
}

pub fn create(home: &Path, out: &Path) -> Result<Value> {
    let source = home.join("gateway.sqlite3");
    let meta = source.symlink_metadata()?;
    ensure!(meta.is_file(), "no gateway database to back up");
    let directory = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = directory.canonicalize()?;
    let name = out
        .file_name()
        .context("backup output requires a file name")?;
    let destination = parent.join(name);
    ensure!(!destination.exists(), "backup destination already exists");
    require_space(
        &parent,
        meta.len().saturating_add(BACKUP_HEADROOM_BYTES),
        "database backup",
    )?;
    let temp = tempfile::NamedTempFile::new_in(&parent)?;
    // Open the live database normally so SQLite includes committed WAL frames.
    // Db::open stamps and migrates snapshots from gateway versions before backup.
    let db = Db::open(home)?;
    db.vacuum_into(temp.path())?;
    temp.as_file().sync_all()?;
    verify_snapshot(temp.path())?;
    temp.persist_noclobber(&destination)?;
    File::open(&parent)?.sync_all()?;
    Ok(json!({"backup":destination}))
}

pub fn restore(home: &Path, source: &Path) -> Result<Value> {
    store::private_state(home)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(home.join("serve.lock"))?;
    lock.try_lock_exclusive()
        .context("stop the gateway before restoring")?;
    for name in [
        "gateway.sqlite3",
        "gateway.sqlite3-wal",
        "gateway.sqlite3-shm",
        "operator.token",
    ] {
        match fs::symlink_metadata(home.join(name)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Ok(_) => bail!("restore requires an unused gateway state directory"),
            Err(error) => return Err(error.into()),
        }
    }
    let mut input = OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(source)
        .context("open gateway backup")?;
    ensure!(input.metadata()?.is_file(), "backup must be a regular file");
    require_space(
        home,
        input
            .metadata()?
            .len()
            .saturating_add(BACKUP_HEADROOM_BYTES),
        "database restore",
    )?;
    let mut temp = tempfile::NamedTempFile::new_in(home)?;
    std::io::copy(&mut input, temp.as_file_mut())?;
    let version = verify_snapshot(temp.path())?;
    if version >= 9 {
        // Work in a snapshot may already have run on the source gateway.
        let mut db = Connection::open_with_flags(
            temp.path(),
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        let tx = db.transaction()?;
        store::retire_restored(&tx)?;
        if version >= 12 {
            store::schedules::pause_restored(&tx)?;
        }
        if version >= 19 {
            store::notifications::pause_restored(&tx)?;
        }
        tx.commit()?;
    }
    temp.as_file().sync_all()?;
    let destination = home.join("gateway.sqlite3");
    temp.persist_noclobber(&destination)?;
    File::open(home)?.sync_all()?;
    Ok(
        json!({"restored":destination,"note":"Use the original device token or pair a new operator before serving."}),
    )
}

fn verify_snapshot(path: &Path) -> Result<u32> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    let application = db.query_row("PRAGMA application_id", [], |r| r.get::<_, u32>(0))?;
    let version = db.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))?;
    ensure!(
        application == APPLICATION_ID && (1..=SCHEMA_VERSION).contains(&version),
        "file is not a supported Meowfik gateway backup"
    );
    let mode = db.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))?;
    ensure!(
        mode == "delete",
        "restore requires a standalone snapshot without a WAL"
    );
    let state = db.query_row("PRAGMA quick_check(1)", [], |r| r.get::<_, String>(0))?;
    ensure!(
        state == "ok",
        "gateway backup failed SQLite integrity check"
    );
    Ok(version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn require_space_refuses_when_below_threshold() {
        let err = require_space(Path::new("."), u64::MAX, "test snapshot").unwrap_err();
        assert!(err.to_string().contains("insufficient disk space"));
    }

    #[test]
    fn migration_creates_private_pre_migration_rollback_snapshot() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let db = Db::open(&home)?;
        drop(db);
        {
            let conn = Connection::open(home.join("gateway.sqlite3"))?;
            conn.execute_batch(
                "DROP TABLE attachments;
                 DROP TABLE notification_deliveries;
                 DROP TABLE notification_subscriptions;
                 PRAGMA user_version=18;",
            )?;
        }

        let migrated = Db::open(&home)?;
        drop(migrated);
        let conn = Connection::open(home.join("gateway.sqlite3"))?;
        let version: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        assert_eq!(version, SCHEMA_VERSION);
        drop(conn);

        let rollback = home.join("gateway.sqlite3.pre-v18");
        assert!(rollback.is_file());
        let mode = fs::metadata(&rollback)?.permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(verify_snapshot(&rollback)?, 18);
        Ok(())
    }

    #[test]
    fn invalid_existing_rollback_snapshot_stops_migration() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        drop(Db::open(&home)?);
        let db = Connection::open(home.join("gateway.sqlite3"))?;
        db.execute_batch("DROP TABLE attachments; PRAGMA user_version=19;")?;
        let rollback = home.join("gateway.sqlite3.pre-v19");
        fs::write(&rollback, b"invalid snapshot")?;
        assert!(Db::open(&home).is_err());
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |row| row.get::<_, u32>(0))?,
            19
        );
        fs::remove_file(&rollback)?;
        std::os::unix::fs::symlink(home.join("gateway.sqlite3"), &rollback)?;
        assert!(Db::open(&home).is_err());
        fs::remove_file(&rollback)?;
        drop(db);
        drop(Db::open(&home)?);
        assert_eq!(verify_snapshot(&rollback)?, 19);
        Ok(())
    }
}
