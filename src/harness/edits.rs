use super::*;
use gateway::Worker;
use std::collections::HashSet;
use store::{Claim, EditIntent, edit_operation};

const MAX_FILES: usize = 4;
const MAX_DIFF_BYTES: usize = 96 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Replacement {
    pub path: String,
    pub old: String,
    pub new: String,
}

struct Prepared {
    path: String,
    expected: String,
    sha256: String,
    diff: String,
    contents: String,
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
    review(db, run, worker, prepared).await
}

async fn review(db: &Db, run: &str, worker: &Worker, prepared: Vec<Prepared>) -> Result<String> {
    let first = prepared.first().context("empty patch")?;
    let diff = prepared
        .iter()
        .map(|edit| edit.diff.as_str())
        .collect::<Vec<_>>()
        .join("\n");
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
    db.request(run,json!({
        "worker":worker.device,"path":path,"diff":diff,"files":files,"base":first.expected,"target":first.sha256,
    }))?;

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
    if count > 1 {
        for edit in &prepared {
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
        let result = worker
            .call_named(
                operation.clone(),
                Op::Apply {
                    path: edit.path.clone(),
                    expected: edit.expected,
                    contents: edit.contents,
                },
            )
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
        completed.push(format!("Updated {} ({})", edit.path, edit.sha256));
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
    )
    .await
}
