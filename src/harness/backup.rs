use super::*;
use fs2::FileExt;
use rusqlite::{Connection, OpenFlags};
use std::{
    fs::{self, File, OpenOptions},
    os::unix::fs::OpenOptionsExt,
};

pub const APPLICATION_ID: u32 = 0x4d454f57;
pub const SCHEMA_VERSION: u32 = 19;

pub fn create(home: &Path, out: &Path) -> Result<Value> {
    let source = home.join("gateway.sqlite3");
    ensure!(
        source.symlink_metadata()?.is_file(),
        "no gateway database to back up"
    );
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
