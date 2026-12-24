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
    Doctor {
        /// Emit structured JSON instead of plain text.
        #[arg(long)]
        json: bool,
    },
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

fn find_executable(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn doctor(as_json: bool) -> Result<()> {
    let mut out = io::stdout().lock();
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch("CREATE VIRTUAL TABLE probe USING fts5(body)")?;
    let read = |path: &str| {
        fs::read_to_string(path)
            .unwrap_or_default()
            .trim()
            .to_owned()
    };
    let kernel = read("/proc/sys/kernel/osrelease");
    let meminfo = read("/proc/meminfo");
    let mem_value = |prefix: &str| -> Option<u64> {
        meminfo
            .lines()
            .find(|line| line.starts_with(prefix))
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|value| value.parse().ok())
    };
    let mem_total_kib = mem_value("MemTotal:");
    let mem_available_kib = mem_value("MemAvailable:");
    let max_user_ns: Option<i64> = read("/proc/sys/user/max_user_namespaces").parse().ok();
    let cpus = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .ok();
    let stat = rustix::fs::statvfs(".").ok();
    #[allow(clippy::unnecessary_cast)]
    let (disk_total_bytes, disk_avail_bytes) = match stat {
        Some(s) => (
            Some((s.f_blocks as u64).saturating_mul(s.f_frsize as u64)),
            Some((s.f_bavail as u64).saturating_mul(s.f_frsize as u64)),
        ),
        None => (None, None),
    };
    let low_disk = disk_avail_bytes.is_some_and(|avail| avail < 512 * 1024 * 1024);
    let bwrap = find_executable("bwrap").is_some();
    let git = find_executable("git").is_some();
    let node = find_executable("node").is_some();
    let chromium = find_executable("chromium").is_some()
        || find_executable("chromium-browser").is_some()
        || find_executable("google-chrome").is_some();
    let tailscale = find_executable("tailscale").is_some();
    let arduino_router = PathBuf::from("/var/run/arduino-router.sock").exists();

    if as_json {
        writeln!(
            out,
            "{}",
            serde_json::json!({
                "version": env!("CARGO_PKG_VERSION"),
                "arch": std::env::consts::ARCH,
                "os": std::env::consts::OS,
                "kernel": kernel,
                "cpus": cpus,
                "sqlite": rusqlite::version(),
                "fts5": true,
                "mem_total_kib": mem_total_kib,
                "mem_available_kib": mem_available_kib,
                "max_user_namespaces": max_user_ns,
                "disk_total_bytes": disk_total_bytes,
                "disk_available_bytes": disk_avail_bytes,
                "low_disk": low_disk,
                "tools": {
                    "bwrap": bwrap,
                    "git": git,
                    "node": node,
                    "chromium": chromium,
                    "tailscale": tailscale,
                },
                "arduino_router_socket": arduino_router,
            })
        )?;
        return Ok(());
    }

    writeln!(
        out,
        "Meowfik {} · {} {} {} · {} CPUs",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::ARCH,
        std::env::consts::OS,
        kernel,
        cpus.map_or_else(|| "?".into(), |n| n.to_string())
    )?;
    writeln!(out, "SQLite {} · FTS5 available", rusqlite::version())?;
    if let (Some(total), Some(avail)) = (mem_total_kib, mem_available_kib) {
        writeln!(
            out,
            "Memory: {} MiB available / {} MiB total",
            avail / 1024,
            total / 1024
        )?;
    }
    if let Some(limit) = max_user_ns {
        writeln!(out, "User namespace limit (kernel setting only): {limit}")?;
    }
    if let (Some(total), Some(avail)) = (disk_total_bytes, disk_avail_bytes) {
        writeln!(
            out,
            "Disk (.): {} MiB free / {} MiB total{}",
            avail / (1024 * 1024),
            total / (1024 * 1024),
            if low_disk { " [LOW DISK]" } else { "" }
        )?;
    }
    writeln!(
        out,
        "Tools: bwrap={} git={} node={} chromium={} tailscale={} arduino_router={}",
        yes_no(bwrap),
        yes_no(git),
        yes_no(node),
        yes_no(chromium),
        yes_no(tailscale),
        yes_no(arduino_router)
    )?;
    Ok(())
}

fn yes_no(present: bool) -> &'static str {
    if present { "yes" } else { "no" }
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
    if let Action::Doctor { json } = action {
        return doctor(json);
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
        Action::Doctor { .. } | Action::Harness(_) => unreachable!(),
    }
    Ok(())
}
