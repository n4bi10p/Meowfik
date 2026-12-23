mod harness;
mod tui;

use anyhow::{Result, ensure};
use clap::{Parser, Subcommand};
use meowfik::{Attach, Command, Store};
use std::{
    fs,
    io::{self, IsTerminal, Write},
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

#[derive(Parser)]
#[command(version, about = "Meowfik · terminal agent and private gateway")]
struct Cli {
    /// Use the same database from two terminals to follow one thread.
    #[arg(long, default_value = ".meowfik/demo.sqlite3", global = true)]
    db: PathBuf,
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    #[command(flatten)]
    Harness(harness::Action),
    /// Open the interactive review, resuming the most recent proposal.
    Demo,
    /// Inspect host and embedded SQLite capabilities.
    Doctor,
    /// Read the latest scripted run as JSON.
    Status,
    /// Replay the local thread after a sequence number.
    Events {
        #[arg(long, default_value_t = 0)]
        after: u64,
    },
    /// Submit a local command as JSON, with an ID for safe retries.
    Send {
        #[arg(long)]
        id: String,
        #[arg(long, default_value = "cli")]
        client: String,
        command: String,
    },
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time before Unix epoch")
        .as_secs()
}

fn doctor() -> Result<()> {
    let mut out = io::stdout().lock();
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch("CREATE VIRTUAL TABLE probe USING fts5(body)")?;
    let read = |path: &str| {
        fs::read_to_string(path)
            .unwrap_or_default()
            .trim()
            .to_owned()
    };
    writeln!(
        out,
        "Meowfik {} · {} {} {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::ARCH,
        std::env::consts::OS,
        read("/proc/sys/kernel/osrelease")
    )?;
    writeln!(out, "SQLite {} · FTS5 available", rusqlite::version())?;
    for field in read("/proc/meminfo")
        .lines()
        .filter(|line| line.starts_with("MemTotal:") || line.starts_with("MemAvailable:"))
    {
        writeln!(out, "{field}")?;
    }
    writeln!(
        out,
        "User namespace limit (kernel setting only) {}",
        read("/proc/sys/user/max_user_namespaces")
    )?;
    if let Ok(disk) = std::process::Command::new("/usr/bin/df")
        .args(["-h", "."])
        .output()
        && disk.status.success()
    {
        out.write_all(&disk.stdout)?;
    }
    Ok(())
}

fn main() -> Result<()> {
    match cli() {
        Err(e)
            if e.downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe) =>
        {
            Ok(())
        }
        result => result,
    }
}

fn json(value: impl serde::Serialize) -> Result<()> {
    writeln!(io::stdout().lock(), "{}", serde_json::to_string(&value)?)?;
    Ok(())
}

fn cli() -> Result<()> {
    let cli = Cli::parse();
    let action = cli
        .action
        .unwrap_or_else(|| Action::Harness(harness::Action::default()));
    if let Action::Harness(cmd) = action {
        return harness::run(cmd);
    }
    if matches!(action, Action::Doctor) {
        return doctor();
    }
    if matches!(action, Action::Demo) {
        ensure!(
            io::stdin().is_terminal() && io::stdout().is_terminal(),
            "demo requires a terminal. Try meowfik --help"
        );
    }
    if let Some(parent) = cli.db.parent().filter(|p| !p.as_os_str().is_empty()) {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.recursive(true).create(parent)?;
    }
    let mut store = Store::open(cli.db)?;
    match action {
        Action::Demo => tui::open(&mut store, &Uuid::new_v4().to_string())?,
        Action::Status => json(store.current()?)?,
        Action::Events { after } => json(store.attach(Attach { after })?)?,
        Action::Send {
            id,
            client,
            command,
        } => {
            let command: Command = serde_json::from_str(&command)?;
            let receipt = store.send(&client, &id, command, now())?;
            store.recover(now())?;
            json(receipt)?;
        }
        Action::Doctor | Action::Harness(_) => unreachable!(),
    }
    Ok(())
}
