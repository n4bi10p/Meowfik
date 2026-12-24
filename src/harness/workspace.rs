mod search;

use super::*;
use fs2::FileExt;
use rustix::fs::{AtFlags, Dir, Mode, OFlags, openat, renameat, unlinkat};
use std::{
    fs::File,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
};
pub const LIMIT: usize = 32768;

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
pub enum Op {
    List {
        path: String,
    },
    Read {
        path: String,
    },
    Search {
        path: String,
        query: String,
    },
    Instructions,
    Preview,
    PreviewClick {
        action: browser::Click,
    },
    Navigate {
        url: String,
    },
    NavigateInspect {
        url: String,
    },
    BrowserOpen {
        url: String,
        thread: String,
    },
    BrowserSession {
        session: String,
        thread: String,
        device: String,
        command: browser::SessionCommand,
    },
    GitStatus,
    GitDiff {
        path: String,
        staged: bool,
    },
    WorktreeList,
    WorktreePreview {
        name: String,
        base: String,
    },
    WorktreeCreate {
        plan: worktree::Provision,
    },
    WorktreeResolve {
        scope: String,
        checkout: String,
    },
    WorktreeCandidates {
        scopes: std::collections::BTreeSet<String>,
    },
    WorktreeMerge {
        input: worktree::MergeInput,
    },
    WorktreeBranchPreview {
        request: worktree::integration::Request,
    },
    WorktreeBranchApply {
        plan: worktree::integration::Plan,
    },
    CheckInfo,
    CheckCatalog,
    CheckDescribe {
        name: String,
    },
    CheckRun {
        fingerprint: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    Receipt {
        operation: String,
    },
    Checkpoint {
        operation: String,
    },
    Apply {
        path: String,
        expected: String,
        contents: String,
    },
    CreateProbe {
        path: String,
    },
    Create {
        path: String,
        contents: String,
    },
}

pub struct Root {
    dir: File,
    edits: bool,
}

fn allowed(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('.')
        && s.len() <= 255
        && !s.chars().any(|c| c.is_control() || matches!(c, '/' | '\\'))
        && !["pem", "key", "p12", "pfx", "sqlite3"]
            .contains(&s.rsplit('.').next().unwrap().to_ascii_lowercase().as_str())
}
fn directory(dir: &File, path: &str) -> Result<File> {
    let mut parent = dir.try_clone()?;
    if path == "." {
        return Ok(parent);
    }
    for name in path.split('/') {
        ensure!(allowed(name), "invalid workspace path");
        parent = File::from(openat(
            &parent,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
    }
    Ok(parent)
}
fn read(dir: &File, name: &str) -> Result<(String, u32)> {
    let file = File::from(openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    )?);
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.nlink() == 1 && meta.len() <= LIMIT as u64,
        "expected a small, unlinked regular file"
    );
    let mut data = String::new();
    file.take(LIMIT as u64 + 1).read_to_string(&mut data)?;
    ensure!(
        data.len() <= LIMIT && !data.contains('\0'),
        "not bounded text"
    );
    Ok((data, meta.mode() & 0o777))
}

impl Root {
    pub fn open(path: &Path, edits: bool, home: &Path) -> Result<Self> {
        let path = path.canonicalize()?;
        ensure!(
            path.is_dir() && path.components().count() >= 3,
            "select a dedicated workspace directory"
        );
        for danger in [
            "/etc", "/proc", "/dev", "/sys", "/root", "/boot", "/usr", "/run", "/var/lib",
        ] {
            ensure!(!path.starts_with(danger), "system root denied")
        }
        for private in [
            home.to_path_buf(),
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default(),
        ] {
            if let Ok(p) = private.canonicalize() {
                ensure!(
                    !p.starts_with(&path),
                    "workspace includes private state or home"
                )
            }
        }
        ensure!(
            !path.starts_with(home.canonicalize().unwrap_or_else(|_| home.to_path_buf())),
            "private state denied"
        );
        ensure!(
            !path
                .components()
                .any(|c| c.as_os_str().to_string_lossy().starts_with('.')),
            "hidden root denied"
        );
        Ok(Self {
            dir: File::open(path)?,
            edits,
        })
    }
    pub fn descriptor_path(&self) -> PathBuf {
        use std::os::fd::AsRawFd;
        PathBuf::from(format!("/proc/self/fd/{}", self.dir.as_raw_fd()))
    }

    pub fn reject_inside(&self, path: &Path) -> Result<()> {
        ensure!(
            !path.starts_with(self.descriptor_path().canonicalize()?),
            "check configuration must be outside the workspace"
        );
        Ok(())
    }

    pub fn git_directory(&self) -> Result<File> {
        Ok(openat(
            &self.dir,
            ".git",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .context("select a primary checkout or register the linked Git metadata explicitly")?
        .into())
    }

    pub fn git_link(&self) -> Result<String> {
        read(&self.dir, ".git").map(|(text, _)| text)
    }

    pub fn lock_worker(&self) -> Result<()> {
        FileExt::try_lock_shared(&self.dir).context("workspace is being removed")
    }

    pub fn lock_cleanup(&self) -> Result<()> {
        self.dir
            .try_lock_exclusive()
            .context("stop workers in this checkout before removing it")
    }

    pub fn instructions(&self) -> Result<String> {
        match read(&self.dir, "AGENTS.md") {
            Ok((text, _)) => {
                ensure!(text.len() <= 8192, "workspace AGENTS.md exceeds 8 KiB");
                Ok(text)
            }
            Err(error)
                if error.downcast_ref::<rustix::io::Errno>() == Some(&rustix::io::Errno::NOENT) =>
            {
                Ok(String::new())
            }
            Err(error) => Err(error.context("read workspace AGENTS.md")),
        }
    }

    pub fn inspect_path(&self, path: &str) -> Result<()> {
        self.handle(Op::Read {
            path: path.to_owned(),
        })
        .map(|_| ())
    }

    pub fn identity(&self) -> Result<String> {
        let meta = self.dir.metadata()?;
        Ok(format!("{}:{}", meta.dev(), meta.ino()))
    }

    pub fn handle(&self, op: Op) -> Result<String> {
        let path = match &op {
            Op::List { path }
            | Op::Read { path }
            | Op::Apply { path, .. }
            | Op::CreateProbe { path }
            | Op::Create { path, .. } => path,
            _ => bail!("operation is outside the workspace file API"),
        };
        ensure!(path.len() <= 1024 && !path.starts_with('/'), "invalid path");
        if matches!(op, Op::List { .. }) {
            let dir = directory(&self.dir, path)?;
            let mut names = vec![];
            for entry in Dir::read_from(dir)? {
                let entry = entry?;
                if let Ok(name) = entry.file_name().to_str()
                    && allowed(name)
                {
                    names.push(name.to_owned())
                }
                ensure!(names.len() <= 100, "list limited to 100 entries");
            }
            names.sort();
            return Ok(serde_json::to_string(&names)?);
        }
        let (base, name) = path.rsplit_once('/').unwrap_or((".", path.as_str()));
        ensure!(allowed(name), "invalid path");
        let dir = directory(&self.dir, base)?;
        if matches!(op, Op::CreateProbe { .. } | Op::Create { .. }) {
            ensure!(self.edits, "worker is read-only");
            match rustix::fs::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW) {
                Err(rustix::io::Errno::NOENT) => (),
                Err(error) => return Err(error.into()),
                Ok(_) => bail!("destination already exists"),
            }
            let Op::Create { contents, .. } = &op else {
                return Ok("absent".into());
            };
            ensure!(
                contents.len() <= LIMIT && !contents.contains('\0'),
                "invalid new file contents"
            );
            let tmp = format!(".meowfik-{}", uuid());
            let mut file = File::from(openat(
                &dir,
                &tmp,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )?);
            let result = (|| -> Result<String> {
                file.write_all(contents.as_bytes())?;
                file.sync_all()?;
                rustix::fs::renameat_with(
                    &dir,
                    &tmp,
                    &dir,
                    name,
                    rustix::fs::RenameFlags::NOREPLACE,
                )?;
                dir.sync_all()
                    .context("file created, durability uncertain")?;
                Ok(hash(contents))
            })();
            if result.is_err() {
                let _ = unlinkat(&dir, &tmp, AtFlags::empty());
            }
            return result;
        }
        let (before, mode) = read(&dir, name)?;
        let Op::Apply {
            ref expected,
            ref contents,
            ..
        } = op
        else {
            return Ok(before);
        };
        ensure!(self.edits, "worker is read-only");
        ensure!(
            contents.len() <= LIMIT && !contents.contains('\0'),
            "invalid replacement"
        );
        ensure!(hash(&before) == *expected, "file changed since review");
        let tmp = format!(".meowfik-{}", uuid());
        let mut file = File::from(openat(
            &dir,
            &tmp,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?);
        let result = (|| -> Result<String> {
            file.write_all(contents.as_bytes())?;
            rustix::fs::fchmod(&file, Mode::from_raw_mode(mode))?;
            file.sync_all()?;
            ensure!(
                read(&dir, name)? == (before, mode),
                "file changed since review"
            );
            renameat(&dir, &tmp, &dir, name)?;
            dir.sync_all()
                .context("rename completed, durability uncertain")?;
            Ok(hash(contents))
        })();
        if result.is_err() {
            let _ = unlinkat(&dir, &tmp, AtFlags::empty());
        }
        result
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn creation_never_replaces_existing_entries_or_follows_parent_links() -> Result<()> {
        let home = tempfile::tempdir()?;
        let project = tempfile::Builder::new()
            .prefix("create-fixture-")
            .tempdir()?;
        let root = Root::open(project.path(), true, home.path())?;
        let create = || Op::Create {
            path: "new.txt".into(),
            contents: "new contents".into(),
        };
        assert_eq!(
            root.handle(Op::CreateProbe {
                path: "new.txt".into()
            })?,
            "absent"
        );
        std::fs::write(project.path().join("new.txt"), "racing contents")?;
        assert!(root.handle(create()).is_err());
        assert_eq!(
            std::fs::read_to_string(project.path().join("new.txt"))?,
            "racing contents"
        );
        std::fs::remove_file(project.path().join("new.txt"))?;
        std::os::unix::fs::symlink(home.path().join("missing"), project.path().join("new.txt"))?;
        assert!(root.handle(create()).is_err());
        std::os::unix::fs::symlink(home.path(), project.path().join("outside"))?;
        assert!(
            root.handle(Op::Create {
                path: "outside/file".into(),
                contents: "no".into()
            })
            .is_err()
        );
        assert!(!home.path().join("file").exists());
        std::fs::remove_file(project.path().join("new.txt"))?;
        assert_eq!(root.handle(create())?, hash("new contents"));
        Ok(())
    }
    #[test]
    fn boundaries() -> Result<()> {
        let root = tempfile::Builder::new().prefix("safe-test").tempdir()?;
        let dir = Root::open(root.path(), false, Path::new("/nonexistent"))?;
        std::os::unix::fs::symlink("/etc", root.path().join("link"))?;
        std::fs::write(root.path().join("doc"), "ok")?;
        for path in [
            "/etc/passwd",
            "../doc",
            "link/passwd",
            ".env",
            "a/../../x",
            "secret.pem",
        ] {
            assert!(dir.handle(Op::Read { path: path.into() }).is_err())
        }
        assert!(
            dir.handle(Op::Apply {
                path: "doc".into(),
                expected: hash("ok"),
                contents: "changed".into()
            })
            .is_err()
        );
        assert_eq!(dir.handle(Op::Read { path: "doc".into() })?, "ok");
        Ok(())
    }
}
