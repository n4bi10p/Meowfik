use super::*;
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct ToolLoop {
    actions: HashSet<String>,
    observations: Vec<Observation>,
    checks: HashSet<String>,
}

#[derive(PartialEq, Eq)]
struct Observation {
    call: String,
    result: String,
}

pub(super) enum Call {
    Observe(String),
    Check(String),
    Edit,
    Action,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Stop {
    UnchangedRead,
    AlternatingReads,
    CheckAlreadyRan,
    DuplicateAction,
}

impl Stop {
    pub(super) fn message(&self) -> &'static str {
        match self {
            Self::UnchangedRead => {
                "Two consecutive reads returned the same result. Give a different target or query to continue."
            }
            Self::AlternatingReads => {
                "The last two passes over these targets returned the same results. Give a different target or query to continue."
            }
            Self::CheckAlreadyRan => {
                "The check already ran since the last confirmed edit. Use /check for a fresh review."
            }
            Self::DuplicateAction => {
                "This call was already dispatched in this turn. Review the recorded result before requesting it again."
            }
        }
    }
}

impl ToolLoop {
    pub(super) fn admit(&mut self, name: &str, args: &Value) -> std::result::Result<Call, Stop> {
        // Check arguments here carry the worker's reviewed command fingerprint.
        let key = hash(&format!("{name}\0{args}"));
        if name == "check" {
            return if self.checks.contains(&key) {
                Err(Stop::CheckAlreadyRan)
            } else {
                Ok(Call::Check(key))
            };
        }

        // Names and parsed arguments identify a call independently of the provider's call ID.
        if matches!(
            name,
            "list"
                | "read"
                | "search"
                | "git_status"
                | "git_diff"
                | "git_staged"
                | "check_list"
                | "browser_snapshot"
        ) {
            match self.observations.as_slice() {
                [.., a, b, c, d] if a.call == key && a.call != b.call && a == c && b == d => {
                    Err(Stop::AlternatingReads)
                }
                [.., a, b] if a.call == key && a == b => Err(Stop::UnchangedRead),
                _ => Ok(Call::Observe(key)),
            }
        } else if self.actions.insert(key) {
            Ok(if matches!(name, "replace" | "patch" | "create") {
                Call::Edit
            } else {
                Call::Action
            })
        } else {
            Err(Stop::DuplicateAction)
        }
    }

    pub(super) fn record(&mut self, call: Call, result: &str) {
        match call {
            Call::Observe(call) => {
                self.observations.push(Observation {
                    call,
                    result: hash(result),
                });
                return;
            }
            Call::Check(key) => {
                self.checks.insert(key);
            }
            Call::Edit => self.checks.clear(),
            Call::Action => {}
        }
        self.observations.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observe(guard: &mut ToolLoop, tool: &str, args: &Value, result: &str) {
        let call = guard.admit(tool, args).unwrap();
        guard.record(call, result);
    }

    #[test]
    fn changed_snapshots_can_be_read_again_until_they_stall() {
        let mut guard = ToolLoop::default();
        let args = json!({"session":"session1"});
        for result in ["before", "after", "after"] {
            observe(&mut guard, "browser_snapshot", &args, result);
        }
        assert!(matches!(
            guard.admit("browser_snapshot", &args),
            Err(Stop::UnchangedRead)
        ));
        observe(
            &mut guard,
            "browser_click",
            &json!({"session":"session1"}),
            "verified",
        );
        observe(&mut guard, "browser_snapshot", &args, "new heading");
    }

    #[test]
    fn alternating_reads_require_stable_results_for_both_targets() {
        let mut guard = ToolLoop::default();
        let a = json!({"path":"a"});
        let b = json!({"path":"b"});
        for (args, result) in [(&a, "first"), (&b, "static"), (&a, "newer"), (&b, "static")] {
            observe(&mut guard, "read", args, result);
        }
        observe(&mut guard, "read", &a, "newer");
        assert!(matches!(
            guard.admit("read", &b),
            Err(Stop::AlternatingReads)
        ));
    }

    #[test]
    fn confirmed_edits_allow_new_checks_without_rearming_previous_actions() {
        let mut guard = ToolLoop::default();
        let args = json!({});
        let change = json!({"path":"test","old":"failing","new":"passing"});
        observe(&mut guard, "check", &args, "exit status: 1");
        assert!(matches!(
            guard.admit("check", &args),
            Err(Stop::CheckAlreadyRan)
        ));
        observe(&mut guard, "replace", &change, "confirmed edit");
        observe(&mut guard, "check", &args, "exit status: 0");
        assert!(matches!(
            guard.admit("replace", &change),
            Err(Stop::DuplicateAction)
        ));
        assert!(matches!(
            guard.admit("check", &args),
            Err(Stop::CheckAlreadyRan)
        ));
    }
}
