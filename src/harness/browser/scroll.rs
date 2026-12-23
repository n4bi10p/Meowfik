use super::*;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Up,
    Down,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScrollRequest {
    pub thread: String,
    pub session: String,
    pub epoch: u32,
    pub sequence: u32,
    pub direction: Direction,
}

impl ScrollRequest {
    pub fn check(&self) -> Result<()> {
        ensure!(
            valid(&self.thread)
                && uuid::Uuid::parse_str(&self.session).is_ok()
                && self.epoch > 0
                && self.sequence > 0,
            "invalid scroll thread, session, epoch or frame sequence"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Moved,
    Unchanged,
    Stale,
    Unverified,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Movement {
    outcome: Outcome,
    before: Option<u32>,
    after: Option<u32>,
}

impl Movement {
    pub(super) fn changes_epoch(&self) -> bool {
        self.outcome != Outcome::Unchanged
    }

    pub fn display(&self) -> String {
        match (self.outcome, self.before, self.after) {
            (Outcome::Moved, Some(before), Some(after)) => {
                format!("Scrolled from {before} to {after} px")
            }
            (Outcome::Unchanged, _, _) => "Page stayed at the same position".into(),
            (Outcome::Stale, _, _) => "Scroll input was withheld. Review a fresh viewport.".into(),
            _ => "Scroll outcome unverified. Inspect a fresh viewport.".into(),
        }
    }

    pub(super) fn check(&self, direction: Direction) -> Result<()> {
        let valid = match (self.outcome, self.before, self.after) {
            (Outcome::Moved, Some(before), Some(after)) => match direction {
                Direction::Up => after < before,
                Direction::Down => after > before,
            },
            (Outcome::Unchanged, Some(before), Some(after)) => before == after,
            (Outcome::Moved | Outcome::Unchanged, _, _) => false,
            (Outcome::Stale, _, after) => after.is_none(),
            (Outcome::Unverified, _, _) => true,
        };
        ensure!(valid, "invalid browser scroll outcome");
        Ok(())
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScrollReply {
    pub session: String,
    pub epoch: u32,
    pub sequence: u32,
    pub movement: Movement,
    pub viewport: Option<Viewport>,
}

impl ScrollReply {
    pub fn check(&self, request: &ScrollRequest) -> Result<()> {
        let epoch = request
            .epoch
            .checked_add(u32::from(self.movement.changes_epoch()));
        ensure!(
            self.session == request.session
                && Some(self.epoch) == epoch
                && self.sequence == request.sequence,
            "browser scroll receipt does not match the request"
        );
        self.movement.check(request.direction)?;
        if let Some(frame) = &self.viewport {
            frame.check(&request.session)?;
            ensure!(
                frame.epoch == self.epoch
                    && frame.controller == "operator"
                    && request.sequence.checked_add(1) == Some(frame.sequence),
                "browser scroll returned the wrong viewport"
            );
        }
        Ok(())
    }
}
