use super::*;
use client::{InboxAction, NotifyAction, ScheduleAction};
use store::schedules::{Notice, Review, Schedule};

pub(super) enum Command {
    Schedule(ScheduleAction),
    Inbox(InboxAction),
    Notify(NotifyAction),
    Sensors,
    Attachments(String),
}

pub(super) fn parse(text: &str, thread: &str) -> Option<Result<Command>> {
    let mut words = text.split_whitespace();
    match words.next()? {
        "/schedule" => {
            let args = words.collect::<Vec<_>>();
            if args
                .first()
                .is_some_and(|verb| matches!(*verb, "check" | "ci"))
            {
                return None;
            }
            Some(schedule(&args, thread).map(Command::Schedule))
        }
        "/inbox" => Some(inbox(words.collect::<Vec<_>>().as_slice()).map(Command::Inbox)),
        "/notify" => {
            let args = words.collect::<Vec<_>>();
            if args.first() == Some(&"subscribe") {
                return None;
            }
            Some(notify(&args).map(Command::Notify))
        }
        "/sensors" => Some(Ok(Command::Sensors)),
        "/attachments" => Some(Ok(Command::Attachments(thread.into()))),
        _ => None,
    }
}

fn schedule(words: &[&str], thread: &str) -> Result<ScheduleAction> {
    Ok(match words {
        [] | ["list"] => ScheduleAction::List,
        ["add", name, minutes] | ["add", name, minutes, _] => ScheduleAction::Add {
            name: (*name).into(),
            thread: thread.into(),
            every_minutes: minutes.parse().context("use an interval in minutes")?,
            starts_at: words
                .get(3)
                .map(|at| at.parse())
                .transpose()
                .context("use UTC Unix seconds for the first review")?,
        },
        ["pause", name] => ScheduleAction::Pause {
            name: (*name).into(),
        },
        ["resume", name] => ScheduleAction::Resume {
            name: (*name).into(),
        },
        ["cancel", name] => ScheduleAction::Cancel {
            name: (*name).into(),
        },
        ["reviews", name] | ["reviews", name, _] => ScheduleAction::Reviews {
            name: (*name).into(),
            before: words
                .get(2)
                .map(|at| at.parse())
                .transpose()
                .context("use an occurrence timestamp")?,
        },
        _ => bail!(
            "Use /schedule add NAME MINUTES [START_AT], list, pause NAME, resume NAME, cancel NAME, or reviews NAME"
        ),
    })
}

fn inbox(words: &[&str]) -> Result<InboxAction> {
    Ok(match words {
        [] | ["list"] => InboxAction::recent(),
        ["unread"] => InboxAction::List {
            after: None,
            before: None,
            unread: true,
        },
        ["before", id] => InboxAction::List {
            after: None,
            before: Some(id.parse().context("use an inbox item ID")?),
            unread: false,
        },
        ["read", id] => InboxAction::Read {
            id: id.parse().context("use an inbox item ID")?,
        },
        _ => bail!("Use /inbox, /inbox unread, /inbox before ID, or /inbox read ID"),
    })
}

fn notify(words: &[&str]) -> Result<NotifyAction> {
    Ok(match words {
        [] | ["list"] | ["subscriptions"] => NotifyAction::Subscriptions,
        ["destinations"] => NotifyAction::Destinations,
        ["pause", name] => NotifyAction::Pause {
            name: (*name).into(),
        },
        ["resume", name] => NotifyAction::Resume {
            name: (*name).into(),
        },
        ["cancel", name] => NotifyAction::Cancel {
            name: (*name).into(),
        },
        ["deliveries"] => NotifyAction::Deliveries {
            after: None,
            before: None,
            state: None,
        },
        ["deliveries", state] => NotifyAction::Deliveries {
            after: None,
            before: None,
            state: Some((*state).into()),
        },
        ["retry", id] => NotifyAction::Retry {
            id: id.parse().context("use a delivery ID")?,
        },
        _ => bail!(
            "Use /notify destinations, list, subscribe NAME DEST [SCHEDULE], pause NAME, resume NAME, cancel NAME, deliveries [STATE], or retry ID"
        ),
    })
}

impl Command {
    pub(super) async fn execute(self, client: &Client) -> Result<String> {
        match self {
            Self::Schedule(action) => {
                let list = matches!(action, ScheduleAction::List);
                let reviews = matches!(action, ScheduleAction::Reviews { .. });
                let result = client.schedule(action).await?;
                if list {
                    let schedules: Vec<Schedule> = serde_json::from_value(result)?;
                    let title = if schedules
                        .iter()
                        .any(|item| item.check_worker.is_some() || item.ci.is_some())
                    {
                        "Schedules"
                    } else {
                        "Goal schedules"
                    };
                    Ok(render(title, schedules.iter().map(schedule_line)))
                } else if reviews {
                    let reviews: Vec<Review> = serde_json::from_value(result)?;
                    Ok(render("Schedule reviews", reviews.iter().map(review_line)))
                } else {
                    let saved: Schedule = serde_json::from_value(result)?;
                    Ok(schedule_line(&saved))
                }
            }
            Self::Inbox(action) => {
                let read = matches!(action, InboxAction::Read { .. });
                let result = client.inbox(action).await?;
                if read {
                    Ok(format!("Marked inbox item #{} read", result["id"]))
                } else {
                    let notices: Vec<Notice> = serde_json::from_value(result)?;
                    Ok(render(
                        "Private inbox",
                        notices.iter().map(|n| {
                            let item = format!(
                                "#{} · {} · {}",
                                n.id,
                                if n.read_at.is_none() {
                                    "Unread"
                                } else {
                                    "Read"
                                },
                                n.thread,
                            );
                            if let Some(report) = &n.ci_message {
                                format!("{item} · CI watch {}\n{}", n.schedule, clean(report))
                            } else if let (Some(goal), Some(revision)) = (n.goal, n.revision) {
                                format!(
                                    "{item} goal #{goal} revision {revision}\n{}",
                                    n.checkpoint.as_deref().unwrap_or("Earlier goal revision")
                                )
                            } else {
                                item
                            }
                        }),
                    ))
                }
            }
            Self::Notify(action) => {
                let kind = match &action {
                    NotifyAction::Destinations => "destinations",
                    NotifyAction::Subscriptions => "subscriptions",
                    NotifyAction::Deliveries { .. } => "deliveries",
                    NotifyAction::Retry { .. } => "retry",
                    NotifyAction::Pause { .. }
                    | NotifyAction::Resume { .. }
                    | NotifyAction::Cancel { .. } => "subscription",
                };
                let result = client.notify(action).await?;
                match kind {
                    "destinations" => {
                        let items: Vec<notifications::DestinationSummary> =
                            serde_json::from_value(result)?;
                        Ok(render(
                            "Notification destinations",
                            items.iter().map(|d| {
                                format!(
                                    "{} · {} · {}",
                                    d.name,
                                    d.endpoint,
                                    if d.signed { "signed" } else { "unsigned" }
                                )
                            }),
                        ))
                    }
                    "subscriptions" => {
                        let items: Vec<store::notifications::Subscription> =
                            serde_json::from_value(result)?;
                        Ok(render(
                            "Notification subscriptions",
                            items.iter().map(|s| {
                                format!(
                                    "{} · {} · {} · {}",
                                    s.name,
                                    s.destination,
                                    s.state,
                                    s.schedule_filter.as_deref().unwrap_or("all inbox notices")
                                )
                            }),
                        ))
                    }
                    "deliveries" => {
                        let items: Vec<store::notifications::Delivery> =
                            serde_json::from_value(result)?;
                        Ok(render(
                            "Notification deliveries",
                            items.iter().map(|d| {
                                let base = format!(
                                    "#{} · {} · {} → {} · notice #{} · attempts {}",
                                    d.id,
                                    d.state,
                                    d.subscription,
                                    d.destination,
                                    d.notice_id,
                                    d.attempts
                                );
                                match &d.output {
                                    Some(out) => format!("{base}\n{}", clean(out)),
                                    None => base,
                                }
                            }),
                        ))
                    }
                    "retry" => {
                        let item: store::notifications::Delivery = serde_json::from_value(result)?;
                        Ok(format!("Queued delivery #{} for retry", item.id))
                    }
                    _ => {
                        let item: store::notifications::Subscription =
                            serde_json::from_value(result)?;
                        Ok(format!(
                            "{} · {} · {}",
                            item.name, item.destination, item.state
                        ))
                    }
                }
            }
            Self::Sensors => {
                let result = client.request("sensors", None).await?;
                let items: Vec<sensors::SensorSummary> = serde_json::from_value(result)?;
                Ok(render(
                    "Gateway sensors",
                    items.iter().map(|s| {
                        format!(
                            "{} · {:?}{} · min {}s",
                            s.name,
                            s.kind,
                            s.unit
                                .as_deref()
                                .map_or_else(String::new, |u| format!(" ({u})")),
                            s.min_interval_secs
                        )
                    }),
                ))
            }
            Self::Attachments(thread) => {
                let result = client
                    .request(&format!("threads/{thread}/attachments"), None)
                    .await?;
                let items: Vec<store::attachments::AttachmentMeta> =
                    serde_json::from_value(result)?;
                Ok(render(
                    "Thread attachments",
                    items.iter().map(|a| {
                        format!(
                            "{} · {} · {} bytes · {}",
                            a.id,
                            clean(&a.name),
                            a.size_bytes,
                            clean(&a.media_type)
                        )
                    }),
                ))
            }
        }
    }
}

fn schedule_line(s: &Schedule) -> String {
    let kind = if s.ci.is_some() {
        "observation"
    } else if s.check_worker.is_some() {
        "check"
    } else {
        "review"
    };
    let mut base = format!(
        "{} · {} · {} · every {} min",
        s.name, s.thread, s.state, s.every_minutes
    );
    if let Some(name) = &s.check_name {
        base.push_str(&format!(" · check {}", clean(name)));
    }
    if let Some(target) = &s.ci {
        base.push_str(&format!(
            " · GitHub CI {} {}",
            target.repository, target.reference
        ));
    }
    if s.state == "active" {
        format!(
            "{base} · next {kind} in {} min",
            s.next_at.saturating_sub(crate::now()).div_ceil(60)
        )
    } else {
        base
    }
}

fn review_line(review: &Review) -> String {
    if let Some(ci) = &review.ci {
        let title = format!(
            "{} UTC seconds · CI {} · {} notifications · {} missed ticks coalesced",
            review.occurrence, ci.state, review.notifications, review.coalesced
        );
        return match &ci.output {
            Some(output) => format!("{title}\n{}", clean(output)),
            None => title,
        };
    }
    if let Some(check) = &review.check {
        let title = format!(
            "{} UTC seconds · Check {} · {} missed ticks coalesced",
            review.occurrence, check.state, review.coalesced
        );
        return match &check.output {
            Some(output) => format!("{title}\n{}", clean(output)),
            None => title,
        };
    }
    format!(
        "{} UTC seconds · {} notifications · {} missed ticks coalesced",
        review.occurrence, review.notifications, review.coalesced
    )
}

fn render(title: &str, lines: impl Iterator<Item = String>) -> String {
    let mut lines = lines.peekable();
    if lines.peek().is_none() {
        return format!("{title}\nNo items");
    }
    std::iter::once(title.to_owned())
        .chain(lines)
        .collect::<Vec<_>>()
        .join("\n")
}
