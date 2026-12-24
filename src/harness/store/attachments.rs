use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::Path,
};

pub const MAX_ATTACHMENT_BYTES: usize = 1024 * 1024;
const MAX_ATTACHMENTS_PER_OWNER: u32 = 64;
const ATTACHMENT_HEADROOM_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UploadRequest {
    pub name: String,
    pub media_type: String,
    pub content_base64: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AttachmentMeta {
    pub id: String,
    pub thread: String,
    pub name: String,
    pub media_type: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub created_at: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AttachmentBundle {
    #[serde(flatten)]
    pub meta: AttachmentMeta,
    pub content_base64: String,
}

fn valid_media_type(value: &str) -> bool {
    let Some((kind, sub)) = value.split_once('/') else {
        return false;
    };
    !kind.is_empty()
        && !sub.is_empty()
        && !sub.contains('/')
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-.+_".contains(&b) || b == b'/')
}

fn blobs_dir(home: &Path) -> Result<PathBuf> {
    let dir = home.join("attachments");
    match fs::symlink_metadata(&dir) {
        Ok(meta) => ensure!(meta.is_dir(), "attachments path must be a directory"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            DirBuilder::new().mode(0o700).create(&dir)?;
        }
        Err(error) => return Err(error.into()),
    }
    Ok(dir)
}

impl Db {
    pub fn save_attachment(
        &self,
        home: &Path,
        owner: &str,
        thread: &str,
        request: &UploadRequest,
        now: u64,
    ) -> Result<AttachmentMeta> {
        ensure!(valid(thread), "invalid thread");
        ensure!(valid(&request.name), "invalid attachment file name");
        ensure!(
            valid_media_type(&request.media_type),
            "invalid attachment media type"
        );
        let bytes = STANDARD
            .decode(request.content_base64.trim())
            .context("attachment content must be valid base64")?;
        ensure!(
            !bytes.is_empty() && bytes.len() <= MAX_ATTACHMENT_BYTES,
            "attachment size must be between 1 byte and 1 MiB"
        );
        let dir = blobs_dir(home)?;
        backup::require_space(
            &dir,
            (bytes.len() as u64).saturating_add(ATTACHMENT_HEADROOM_BYTES),
            "attachment upload",
        )?;
        let sha256 = format!("{:x}", Sha256::digest(&bytes));
        let id = uuid();
        let meta = AttachmentMeta {
            id: id.clone(),
            thread: thread.to_owned(),
            name: request.name.clone(),
            media_type: request.media_type.clone(),
            size_bytes: bytes.len() as u64,
            sha256: sha256.clone(),
            created_at: now,
        };
        let destination = dir.join(&id);
        let mut temp = tempfile::NamedTempFile::new_in(&dir)?;
        temp.as_file_mut().write_all(&bytes)?;
        temp.as_file().sync_all()?;
        temp.persist_noclobber(&destination)?;
        File::open(&dir)?.sync_all()?;

        let inserted = self.write(|db| {
            ensure!(operator_active(db, owner)?, "operator grant is unavailable");
            let count: u32 = db.query_row(
                "SELECT count(*) FROM attachments WHERE owner=?1",
                [owner],
                |row| row.get(0),
            )?;
            ensure!(
                count < MAX_ATTACHMENTS_PER_OWNER,
                "attachment limit reached for this device"
            );
            db.execute(
                "INSERT INTO attachments(id,owner,thread,name,media_type,size_bytes,sha256,created_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    meta.id,
                    owner,
                    meta.thread,
                    meta.name,
                    meta.media_type,
                    meta.size_bytes,
                    meta.sha256,
                    meta.created_at
                ],
            )?;
            Ok(())
        });
        if let Err(error) = inserted {
            let _ = fs::remove_file(&destination);
            return Err(error);
        }
        Ok(meta)
    }

    pub fn list_attachments(&self, owner: &str, thread: &str) -> Result<Vec<AttachmentMeta>> {
        ensure!(valid(thread), "invalid thread");
        self.with(|db| {
            ensure!(operator_active(db, owner)?, "operator grant is unavailable");
            let mut stmt = db.prepare_cached(
                "SELECT id,thread,name,media_type,size_bytes,sha256,created_at
                 FROM attachments WHERE owner=?1 AND thread=?2
                 ORDER BY created_at DESC, rowid DESC LIMIT 64",
            )?;
            Ok(stmt
                .query_map(params![owner, thread], |row| {
                    Ok(AttachmentMeta {
                        id: row.get(0)?,
                        thread: row.get(1)?,
                        name: row.get(2)?,
                        media_type: row.get(3)?,
                        size_bytes: row.get(4)?,
                        sha256: row.get(5)?,
                        created_at: row.get(6)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn read_attachment(&self, home: &Path, owner: &str, id: &str) -> Result<AttachmentBundle> {
        ensure!(valid(id), "invalid attachment id");
        let meta = self.with(|db| {
            ensure!(operator_active(db, owner)?, "operator grant is unavailable");
            db.query_row(
                "SELECT id,thread,name,media_type,size_bytes,sha256,created_at
                 FROM attachments WHERE owner=?1 AND id=?2",
                params![owner, id],
                |row| {
                    Ok(AttachmentMeta {
                        id: row.get(0)?,
                        thread: row.get(1)?,
                        name: row.get(2)?,
                        media_type: row.get(3)?,
                        size_bytes: row.get(4)?,
                        sha256: row.get(5)?,
                        created_at: row.get(6)?,
                    })
                },
            )
            .optional()?
            .context("no attachment with that ID for this device")
        })?;
        let path = blobs_dir(home)?.join(&meta.id);
        let file_meta = path.symlink_metadata().context("attachment file missing")?;
        ensure!(
            file_meta.is_file(),
            "attachment source must be a regular file"
        );
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(
                (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
            )
            .open(&path)
            .context("open attachment file")?;
        let mut bytes = Vec::new();
        file.take((MAX_ATTACHMENT_BYTES as u64) + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 == meta.size_bytes
                && format!("{:x}", Sha256::digest(&bytes)) == meta.sha256,
            "attachment integrity check failed"
        );
        Ok(AttachmentBundle {
            meta,
            content_base64: STANDARD.encode(&bytes),
        })
    }

    pub fn delete_attachment(&self, home: &Path, owner: &str, id: &str) -> Result<Value> {
        ensure!(valid(id), "invalid attachment id");
        let path = blobs_dir(home)?.join(id);
        self.write(|db| {
            ensure!(operator_active(db, owner)?, "operator grant is unavailable");
            let exists: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM attachments WHERE owner=?1 AND id=?2)",
                params![owner, id],
                |row| row.get(0),
            )?;
            ensure!(exists, "no attachment with that ID for this device");
            // Retain metadata if unlink fails so the owner can retry cleanup.
            // A crash after unlink is recoverable because missing blobs are accepted.
            match fs::remove_file(&path) {
                Ok(()) => File::open(path.parent().context("attachment directory missing")?)?
                    .sync_all()?,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                Err(error) => return Err(error.into()),
            }
            let removed = db.execute(
                "DELETE FROM attachments WHERE owner=?1 AND id=?2",
                params![owner, id],
            )?;
            ensure!(removed == 1, "no attachment with that ID for this device");
            Ok(())
        })?;
        Ok(json!({"deleted": id}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn attachments_enforce_ownership_integrity_and_cleanup() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let db = Db::open(&home)?;
        let owner_dev = db.pair("operator", &home.join("owner.token"))?;
        let peer_dev = db.pair("operator", &home.join("peer.token"))?;
        let owner = owner_dev["device"].as_str().unwrap();
        let peer = peer_dev["device"].as_str().unwrap();

        let saved = db.save_attachment(
            &home,
            owner,
            "notes",
            &UploadRequest {
                name: "diagram.txt".into(),
                media_type: "text/plain".into(),
                content_base64: STANDARD.encode(b"hello uno q"),
            },
            1000,
        )?;
        let blob_path = home.join("attachments").join(&saved.id);
        assert_eq!(
            fs::metadata(&blob_path)?.permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(db.list_attachments(owner, "notes")?.len(), 1);
        assert!(db.list_attachments(peer, "notes")?.is_empty());
        assert!(db.read_attachment(&home, peer, &saved.id).is_err());

        let bundle = db.read_attachment(&home, owner, &saved.id)?;
        assert_eq!(STANDARD.decode(bundle.content_base64)?, b"hello uno q");

        // Tampering with the blob on disk fails SHA-256 verification.
        fs::write(&blob_path, b"corrupted!!")?;
        assert!(db.read_attachment(&home, owner, &saved.id).is_err());

        // Invalid filename or media type rejected.
        assert!(
            db.save_attachment(
                &home,
                owner,
                "notes",
                &UploadRequest {
                    name: "../secret".into(),
                    media_type: "text/plain".into(),
                    content_base64: STANDARD.encode(b"x"),
                },
                1001,
            )
            .is_err()
        );
        assert!(
            db.save_attachment(
                &home,
                owner,
                "notes",
                &UploadRequest {
                    name: "ok.txt".into(),
                    media_type: "text/plain; charset=utf-8".into(),
                    content_base64: STANDARD.encode(b"x"),
                },
                1001,
            )
            .is_err()
        );

        db.delete_attachment(&home, owner, &saved.id)?;
        assert!(!blob_path.exists());
        assert!(db.list_attachments(owner, "notes")?.is_empty());
        Ok(())
    }

    #[test]
    fn failed_unlink_preserves_metadata_for_retry_and_missing_blob_can_be_deleted() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let db = Db::open(&home)?;
        let paired = db.pair("operator", &home.join("owner.token"))?;
        let owner = paired["device"].as_str().unwrap();
        let saved = db.save_attachment(
            &home,
            owner,
            "files",
            &UploadRequest {
                name: "note.txt".into(),
                media_type: "text/plain".into(),
                content_base64: STANDARD.encode(b"saved"),
            },
            100,
        )?;
        let path = home.join("attachments").join(&saved.id);
        fs::remove_file(&path)?;
        fs::create_dir(&path)?;
        assert!(db.delete_attachment(&home, owner, &saved.id).is_err());
        assert_eq!(db.list_attachments(owner, "files")?.len(), 1);
        fs::remove_dir(path)?;
        db.delete_attachment(&home, owner, &saved.id)?;
        assert!(db.list_attachments(owner, "files")?.is_empty());
        Ok(())
    }
}
