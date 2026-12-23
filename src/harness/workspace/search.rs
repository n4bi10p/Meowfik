use super::*;
use rustix::fs::FileType;

const MAX_DIR_DEPTH: usize = 8;
const MAX_ENTRIES: usize = 4096;
const MAX_FILES: usize = 512;
const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_MATCHES: usize = 32;

#[derive(Serialize)]
struct Hit {
    path: String,
    line: usize,
    text: String,
}

struct Search<'a> {
    needle: &'a str,
    hits: Vec<Hit>,
    entries: usize,
    files: usize,
    bytes: usize,
    deadline: std::time::Instant,
    truncated: bool,
}

impl Search<'_> {
    fn at_limit(&self) -> bool {
        self.entries >= MAX_ENTRIES
            || self.files >= MAX_FILES
            || self.bytes > MAX_BYTES - LIMIT
            || self.hits.len() >= MAX_MATCHES
            || std::time::Instant::now() >= self.deadline
    }

    fn walk(&mut self, dir: &File, prefix: &str, depth: usize) -> Result<()> {
        for entry in Dir::read_from(dir)? {
            if self.at_limit() {
                self.truncated = true;
                break;
            }
            self.entries += 1;
            let entry = entry?;
            let Ok(name) = entry.file_name().to_str() else {
                continue;
            };
            if !allowed(name) {
                continue;
            }
            let path = format!("{prefix}{name}");
            match entry.file_type() {
                FileType::Directory
                    if !matches!(
                        name,
                        "node_modules" | "target" | "dist" | "build" | "vendor"
                    ) =>
                {
                    if depth >= MAX_DIR_DEPTH {
                        self.truncated = true;
                        continue;
                    }
                    if let Ok(child) = directory(dir, name) {
                        self.walk(&child, &format!("{path}/"), depth + 1)?;
                    }
                }
                FileType::RegularFile => {
                    self.files += 1;
                    // Charge the read cap even if the entry turns out to be binary or inaccessible.
                    self.bytes += LIMIT;
                    let Ok((text, _)) = read(dir, name) else {
                        continue;
                    };
                    self.bytes -= LIMIT - text.len();
                    for (index, line) in text.lines().enumerate() {
                        let Some(offset) = line.find(self.needle) else {
                            continue;
                        };
                        if self.hits.len() >= MAX_MATCHES {
                            self.truncated = true;
                            break;
                        }
                        let start = line.floor_char_boundary(offset.saturating_sub(70));
                        let end = line.ceil_char_boundary((offset + 180).min(line.len()));
                        let preview = clean(&line[start..end]).replace('\t', " ");
                        self.hits.push(Hit {
                            path: path.clone(),
                            line: index + 1,
                            text: format!(
                                "{}{preview}{}",
                                if start > 0 { "…" } else { "" },
                                if end < line.len() { "…" } else { "" }
                            ),
                        });
                    }
                }
                _ => (),
            }
        }
        Ok(())
    }
}

impl Root {
    pub fn search(&self, path: &str, needle: &str) -> Result<String> {
        ensure!(
            !needle.trim().is_empty()
                && needle.len() <= 128
                && !needle.chars().any(char::is_control),
            "search needs a literal query of up to 128 bytes"
        );
        ensure!(
            path.len() <= 1024 && !path.starts_with('/'),
            "invalid search path"
        );
        let dir = directory(&self.dir, path)?;
        let prefix = if path == "." {
            String::new()
        } else {
            format!("{path}/")
        };
        let mut search = Search {
            needle,
            hits: Vec::new(),
            entries: 0,
            files: 0,
            bytes: 0,
            deadline: std::time::Instant::now() + Duration::from_secs(2),
            truncated: false,
        };
        search.walk(&dir, &prefix, 0)?;
        search
            .hits
            .sort_by(|a, b| a.path.cmp(&b.path).then(a.line.cmp(&b.line)));
        Ok(json!({"matches":search.hits,"truncated":search.truncated}).to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_search_uses_the_registered_root_and_skips_hidden_paths() -> Result<()> {
        let outside = tempfile::tempdir()?;
        let dir = tempfile::Builder::new()
            .prefix("workspace-search-")
            .tempdir()?;
        let root = Root::open(dir.path(), false, outside.path())?;
        std::fs::create_dir(dir.path().join("docs"))?;
        std::fs::write(dir.path().join("docs/readme"), "heading\nfind this 山")?;
        std::fs::write(dir.path().join(".env"), "find this hidden")?;
        std::fs::write(outside.path().join("secret"), "find this external")?;
        std::os::unix::fs::symlink(outside.path(), dir.path().join("link"))?;
        let result: Value = serde_json::from_str(&root.search(".", "find this")?)?;
        assert_eq!(result["matches"].as_array().unwrap().len(), 1);
        assert_eq!(result["matches"][0]["path"], "docs/readme");
        assert_eq!(result["matches"][0]["line"], 2);
        assert_eq!(result["matches"][0]["text"], "find this 山");
        assert!(!result["truncated"].as_bool().unwrap());
        assert!(root.search("link", "find this").is_err());
        Ok(())
    }
}
