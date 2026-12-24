use super::*;
use gateway::Worker;
use std::collections::HashSet;
use store::{Claim, EditIntent, edit_operation};

pub(super) const MAX_FILES: usize = 4;
const MAX_DIFF_BYTES: usize = 96 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Replacement {
    pub path: String,
    pub old: String,
    pub new: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NewFile {
    pub path: String,
    pub contents: String,
}

pub async fn create(db: &Db, run: &str, worker: &Worker, file: NewFile) -> Result<String> {
    ensure!(
        worker.file_create,
        "update and enroll an editable worker to create files"
    );
    ensure!(
        file.contents.len() <= workspace::LIMIT
            && !file.contents.contains('\0')
            && clean(&file.contents) == file.contents
            && clean(&file.path) == file.path
            && !file.path.contains(['\n', '\t']),
        "new file requires bounded reviewable text"
    );
    ensure!(
        worker
            .call(Op::CreateProbe {
                path: file.path.clone()
            })
            .await?
            == "absent",
        "destination is unavailable"
    );
    let diff = similar::TextDiff::from_lines("", &file.contents)
        .unified_diff()
        .header("/dev/null", &format!("after/{}", file.path))
        .to_string();
    let prepared = Prepared {
        path: file.path,
        expected: "absent".into(),
        sha256: hash(&file.contents),
        diff: format!("Create new file\n\n{diff}"),
        contents: file.contents,
        three_way: false,
    };
    review(db, run, worker, vec![prepared], None).await
}

struct Prepared {
    path: String,
    expected: String,
    sha256: String,
    diff: String,
    contents: String,
    three_way: bool,
}

impl Prepared {
    fn new(path: String, before: String, contents: String) -> Result<Self> {
        ensure!(
            contents != before && contents.len() <= workspace::LIMIT && !contents.contains('\0'),
            "invalid or oversized result"
        );
        ensure!(
            clean(&before) == before
                && clean(&contents) == contents
                && clean(&path) == path
                && !path.contains(['\n', '\t']),
            "control characters prevent safe review"
        );
        let diff = similar::TextDiff::configure()
            .timeout(Duration::from_millis(100))
            .diff_lines(&before, &contents)
            .unified_diff()
            .header(&format!("before/{path}"), &format!("after/{path}"))
            .to_string();
        Ok(Self {
            path,
            expected: hash(&before),
            sha256: hash(&contents),
            diff,
            contents,
            three_way: false,
        })
    }
}

pub async fn replace(
    db: &Db,
    run: &str,
    worker: &Worker,
    replacements: Vec<Replacement>,
) -> Result<String> {
    ensure!(worker.edits, "worker is read-only");
    ensure!(
        (1..=MAX_FILES).contains(&replacements.len()),
        "a patch needs one to four distinct files"
    );
    let mut paths = HashSet::new();
    let mut prepared = Vec::with_capacity(replacements.len());
    for Replacement { path, old, new } in replacements {
        ensure!(
            paths.insert(path.clone()),
            "multiple replacements of the same file in one patch"
        );
        let before = worker.call(Op::Read { path: path.clone() }).await?;
        ensure!(
            !old.is_empty()
                && old != new
                && before.find(&old).is_some()
                && before.find(&old) == before.rfind(&old),
            "expected one distinct, non-empty match in {path}"
        );
        let contents = before.replacen(&old, &new, 1);
        prepared.push(Prepared::new(path, before, contents)?);
    }
    review(db, run, worker, prepared, None).await
}

pub(super) async fn integrate(
    db: &Db,
    run: &str,
    primary: &Worker,
    source: &Worker,
    child: &str,
    launch_commit: &str,
    files: Vec<(store::ChildEdit, String)>,
) -> Result<String> {
    let mut prepared = Vec::with_capacity(files.len());
    let mut conflicts = Vec::new();
    for (edit, contents) in files {
        if edit.base == "absent" {
            ensure!(
                primary.file_create,
                "primary worker needs file creation support"
            );
            if let Ok(current) = primary
                .call(Op::Read {
                    path: edit.path.clone(),
                })
                .await
            {
                if hash(&current) == edit.target {
                    continue;
                }
                conflicts.push(format!(
                    "{} · destination already exists",
                    clean(&edit.path)
                ));
                continue;
            }
            ensure!(
                primary
                    .call(Op::CreateProbe {
                        path: edit.path.clone()
                    })
                    .await?
                    == "absent",
                "new file destination unavailable"
            );
            ensure!(
                clean(&contents) == contents
                    && contents.len() <= workspace::LIMIT
                    && clean(&edit.path) == edit.path
                    && !edit.path.contains(['\n', '\t']),
                "invalid child file contents or path"
            );
            let diff = similar::TextDiff::from_lines("", &contents)
                .unified_diff()
                .header("/dev/null", &format!("after/{}", edit.path))
                .to_string();
            prepared.push(Prepared {
                path: edit.path,
                expected: "absent".into(),
                sha256: edit.target,
                diff,
                contents,
                three_way: false,
            });
            continue;
        }
        let current = primary
            .call(Op::Read {
                path: edit.path.clone(),
            })
            .await
            .with_context(|| format!("could not verify primary file {}", clean(&edit.path)))?;
        let digest = hash(&current);
        if digest == edit.target {
            continue;
        }
        let three_way = digest != edit.base;
        let merged = if !three_way {
            contents
        } else {
            if !primary.worktree_merge {
                conflicts.push(format!(
                    "{} · primary worker needs a version with merge previews",
                    clean(&edit.path)
                ));
                continue;
            }
            let checkpoint = child_checkpoint(source, &edit).await?;
            let raw = primary
                .call(Op::WorktreeMerge {
                    input: worktree::MergeInput {
                        path: edit.path.clone(),
                        commit: launch_commit.into(),
                        base_sha256: edit.base,
                        primary_sha256: digest,
                        contents,
                        checkpoint,
                    },
                })
                .await
                .with_context(|| format!("could not prepare merge for {}", clean(&edit.path)))?;
            match serde_json::from_str(&raw).context("invalid worker merge result")? {
                worktree::MergeResult::Merged { contents } => contents,
                worktree::MergeResult::Conflict => {
                    conflicts.push(format!("{} · overlapping edits", clean(&edit.path)));
                    continue;
                }
                worktree::MergeResult::BaseUnavailable => {
                    conflicts.push(format!(
                        "{} · approved base content is unavailable",
                        clean(&edit.path)
                    ));
                    continue;
                }
            }
        };
        if current != merged {
            let mut edit = Prepared::new(edit.path, current, merged)?;
            edit.three_way = three_way;
            prepared.push(edit);
        }
    }
    ensure!(
        conflicts.is_empty(),
        "Integration stopped before review. Reconcile these files first:\n{}",
        conflicts.join("\n")
    );
    if prepared.is_empty() {
        return Ok("The primary already contains the confirmed child edits.".into());
    }
    review(db, run, primary, prepared, Some(child)).await
}

async fn child_checkpoint(source: &Worker, edit: &store::ChildEdit) -> Result<Option<String>> {
    if !source.checkpoints {
        return Ok(None);
    }
    let Ok(raw) = source
        .call(Op::Checkpoint {
            operation: edit.first_operation.clone(),
        })
        .await
    else {
        return Ok(None);
    };
    let snapshot: receipts::Checkpoint =
        serde_json::from_str(&raw).context("invalid child checkpoint")?;
    ensure!(
        snapshot.path == edit.path
            && snapshot.after_sha256 == edit.first_target
            && snapshot.before.len() <= workspace::LIMIT
            && hash(&snapshot.before) == edit.base,
        "checkpoint does not match the approved child base for {}",
        clean(&edit.path)
    );
    Ok(Some(snapshot.before))
}

async fn review(
    db: &Db,
    run: &str,
    worker: &Worker,
    prepared: Vec<Prepared>,
    child: Option<&str>,
) -> Result<String> {
    let first = prepared.first().context("empty patch")?;
    let mut diff = prepared
        .iter()
        .map(|edit| edit.diff.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let merged: Vec<_> = prepared
        .iter()
        .filter(|edit| edit.three_way)
        .map(|edit| edit.path.as_str())
        .collect();
    if let Some(child) = child {
        let merges = if merged.is_empty() {
            String::new()
        } else {
            format!("\nThree-way merge · {}", merged.join(", "))
        };
        diff = format!("Apply confirmed edits from child {child}{merges}\n\n{diff}");
    }
    ensure!(
        diff.len() <= MAX_DIFF_BYTES,
        "patch is too large to review together"
    );
    let count = prepared.len();
    let path = if count == 1 {
        first.path.clone()
    } else {
        format!("{count} files")
    };
    let files = prepared
        .iter()
        .map(|edit| json!({"path":edit.path,"base":edit.expected,"target":edit.sha256}))
        .collect::<Vec<_>>();
    let mut request = json!({
        "worker":worker.device,"path":path,"diff":diff,"files":files,"base":first.expected,"target":first.sha256,
    });
    if let Some(child) = child {
        request["child_run"] = json!(child);
        request["three_way_files"] = json!(merged);
    }
    db.request(run, request)?;

    let intents = prepared
        .iter()
        .map(|edit| EditIntent {
            path: &edit.path,
            sha256: &edit.sha256,
        })
        .collect::<Vec<_>>();
    while !db.approval_ready(run)? {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // Recheck every base before the first write. Each worker write also checks
    // its own base again, so changes racing the patch cannot be overwritten.
    if count > 1 || child.is_some() || first.expected == "absent" {
        for edit in &prepared {
            if edit.expected == "absent" {
                ensure!(
                    worker
                        .call(Op::CreateProbe {
                            path: edit.path.clone()
                        })
                        .await?
                        == "absent",
                    "destination changed since review"
                );
                continue;
            }
            let latest = worker
                .call(Op::Read {
                    path: edit.path.clone(),
                })
                .await?;
            ensure!(
                hash(&latest) == edit.expected,
                "{} changed since review; patch stopped before writing",
                edit.path
            );
        }
    }
    let approval = db
        .claim(
            run,
            Claim::Edits {
                worker: &worker.device,
                edits: &intents,
            },
        )?
        .context("approval was no longer ready")?;
    let mut completed = Vec::with_capacity(count);
    for (index, edit) in prepared.into_iter().enumerate() {
        let operation = edit_operation(&approval, index);
        let created = edit.expected == "absent";
        let op = if created {
            Op::Create {
                path: edit.path.clone(),
                contents: edit.contents,
            }
        } else {
            Op::Apply {
                path: edit.path.clone(),
                expected: edit.expected,
                contents: edit.contents,
            }
        };
        let result = worker
            .call_named(operation.clone(), op)
            .await
            .with_context(|| {
                format!(
                    "patch stopped at {} after {index}/{count} confirmed writes",
                    edit.path
                )
            })?;
        ensure!(
            result == edit.sha256,
            "mismatched file receipt for {} after {index}/{count} confirmed writes",
            edit.path
        );
        db.edit_applied(
            run,
            &operation,
            index + 1 == count,
            json!({
                "operation":operation,"worker":worker.device,"path":edit.path,"sha256":edit.sha256
            }),
        )?;
        completed.push(format!(
            "{} {} ({})",
            if created { "Created" } else { "Updated" },
            edit.path,
            edit.sha256
        ));
    }
    Ok(completed.join("\n"))
}

pub async fn undo(
    db: &Db,
    run: &str,
    thread: &str,
    operation: &str,
    worker: &Worker,
) -> Result<String> {
    ensure!(valid(operation), "expected /undo OPERATION_ID");
    ensure!(
        worker.checkpoints && worker.edits,
        "worker needs --allow-edits and --checkpoints"
    );
    let effect = db.confirmed_effect(thread, operation)?;
    ensure!(
        effect.worker == worker.device,
        "select the worker that applied the edit"
    );
    let snapshot: receipts::Checkpoint = serde_json::from_str(
        &worker
            .call(Op::Checkpoint {
                operation: operation.to_owned(),
            })
            .await?,
    )?;
    ensure!(
        snapshot.path == effect.path && snapshot.after_sha256 == effect.sha256,
        "checkpoint does not match the file receipt"
    );
    let current = worker
        .call(Op::Read {
            path: effect.path.clone(),
        })
        .await?;
    ensure!(
        hash(&current) == effect.sha256,
        "file has changed since the original edit; undo requires the original result"
    );
    review(
        db,
        run,
        worker,
        vec![Prepared::new(effect.path, current, snapshot.before)?],
        None,
    )
    .await
}
