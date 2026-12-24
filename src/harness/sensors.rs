use super::*;
use std::{
    collections::{BTreeMap, HashMap},
    fs::OpenOptions,
    io::Read,
    os::unix::fs::OpenOptionsExt,
    sync::{Arc, Mutex},
    time::Instant,
};

const MAX_SENSORS: usize = 16;
const MAX_READ_BYTES: usize = 4096;
const MAX_TEXT_BYTES: usize = 256;

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SensorKind {
    SysfsMilli,
    Text,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigFile {
    sensors: Vec<SensorSpec>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SensorSpec {
    name: String,
    kind: SensorKind,
    path: PathBuf,
    #[serde(default)]
    unit: Option<String>,
    #[serde(default)]
    min: Option<f64>,
    #[serde(default)]
    max: Option<f64>,
    #[serde(default = "default_interval")]
    min_interval_secs: u64,
}

fn default_interval() -> u64 {
    1
}

#[derive(Clone, Serialize, Deserialize)]
pub struct SensorSummary {
    pub name: String,
    pub kind: SensorKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    pub min_interval_secs: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Reading {
    pub name: String,
    pub kind: SensorKind,
    pub value: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    pub observed_at: u64,
}

struct Registered {
    summary: SensorSummary,
    path: PathBuf,
}

pub(super) struct Broker {
    sensors: BTreeMap<String, Registered>,
    last_read: Mutex<HashMap<String, Instant>>,
}

impl Broker {
    pub fn load(config_path: &Path) -> Result<Arc<Self>> {
        let mut raw = String::new();
        let meta = config_path
            .symlink_metadata()
            .context("sensor config unavailable")?;
        ensure!(meta.is_file(), "sensor config must be a regular file");
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(
                (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
            )
            .open(config_path)
            .context("open sensor config")?;
        file.take(64 * 1024).read_to_string(&mut raw)?;
        let parsed: ConfigFile =
            serde_json::from_str(&raw).context("invalid sensor config JSON")?;
        ensure!(
            parsed.sensors.len() <= MAX_SENSORS,
            "configure up to 16 sensors"
        );
        let mut sensors = BTreeMap::new();
        for spec in parsed.sensors {
            ensure!(valid(&spec.name), "invalid sensor name");
            ensure!(
                !sensors.contains_key(&spec.name),
                "duplicate sensor name {}",
                spec.name
            );
            ensure!(
                spec.path.is_absolute(),
                "sensor path for {} must be absolute",
                spec.name
            );
            ensure!(
                spec.min_interval_secs <= 3600,
                "sensor min_interval_secs must be at most 3600"
            );
            if let Some(unit) = &spec.unit {
                ensure!(
                    unit.len() <= 24 && !unit.chars().any(char::is_control),
                    "invalid unit for sensor {}",
                    spec.name
                );
            }
            if let (Some(lo), Some(hi)) = (spec.min, spec.max) {
                ensure!(
                    lo.is_finite() && hi.is_finite() && lo <= hi,
                    "invalid numeric bounds for sensor {}",
                    spec.name
                );
            } else {
                ensure!(
                    spec.min.is_none_or(f64::is_finite) && spec.max.is_none_or(f64::is_finite),
                    "invalid numeric bounds for sensor {}",
                    spec.name
                );
            }
            let summary = SensorSummary {
                name: spec.name.clone(),
                kind: spec.kind,
                unit: spec.unit,
                min: spec.min,
                max: spec.max,
                min_interval_secs: spec.min_interval_secs,
            };
            sensors.insert(
                spec.name,
                Registered {
                    summary,
                    path: spec.path,
                },
            );
        }
        Ok(Arc::new(Self {
            sensors,
            last_read: Mutex::new(HashMap::new()),
        }))
    }

    pub fn summaries(&self) -> Vec<SensorSummary> {
        self.sensors.values().map(|s| s.summary.clone()).collect()
    }

    pub fn read(&self, name: &str, now_unix: u64) -> Result<Reading> {
        self.read_at(name, Instant::now(), now_unix)
    }

    fn read_at(&self, name: &str, now_inst: Instant, now_unix: u64) -> Result<Reading> {
        ensure!(valid(name), "invalid sensor name");
        let sensor = self
            .sensors
            .get(name)
            .with_context(|| format!("unknown sensor {name}"))?;
        {
            let mut last = self.last_read.lock().unwrap();
            if sensor.summary.min_interval_secs > 0
                && let Some(prev) = last.get(name)
                && now_inst.duration_since(*prev).as_secs() < sensor.summary.min_interval_secs
            {
                bail!(
                    "sensor {name} is rate limited (min interval {}s)",
                    sensor.summary.min_interval_secs
                );
            }
            last.insert(name.to_owned(), now_inst);
        }
        let meta = sensor
            .path
            .symlink_metadata()
            .with_context(|| format!("sensor {name} unavailable"))?;
        ensure!(
            meta.is_file(),
            "sensor {name} source must be a regular file"
        );
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(
                (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
            )
            .open(&sensor.path)
            .with_context(|| format!("open sensor {name}"))?;
        let mut buf = Vec::new();
        file.take(MAX_READ_BYTES as u64).read_to_end(&mut buf)?;
        let raw = String::from_utf8_lossy(&buf);
        let trimmed = raw.trim();
        let value = match sensor.summary.kind {
            SensorKind::SysfsMilli => {
                let milli: i64 = trimmed
                    .parse()
                    .with_context(|| format!("sensor {name} did not return an integer"))?;
                let scaled = (milli as f64) / 1000.0;
                ensure!(
                    scaled.is_finite()
                        && sensor.summary.min.is_none_or(|lo| scaled >= lo)
                        && sensor.summary.max.is_none_or(|hi| scaled <= hi),
                    "sensor {name} reading {scaled} is outside configured bounds"
                );
                json!(scaled)
            }
            SensorKind::Text => {
                let sanitized = clean(trimmed);
                let bounded = &sanitized
                    [..sanitized.floor_char_boundary(sanitized.len().min(MAX_TEXT_BYTES))];
                json!(bounded)
            }
        };
        Ok(Reading {
            name: sensor.summary.name.clone(),
            kind: sensor.summary.kind,
            value,
            unit: sensor.summary.unit.clone(),
            observed_at: now_unix,
        })
    }
}

pub(super) async fn review_read(server: &gateway::Server, run: &str, name: &str) -> Result<String> {
    let broker = server
        .sensors
        .as_ref()
        .context("start the gateway with --sensor-config to read hardware sensors")?;
    ensure!(valid(name), "invalid sensor name");
    let summary = broker
        .summaries()
        .into_iter()
        .find(|s| s.name == name)
        .with_context(|| format!("unknown sensor {name}"))?;
    server.db.request(
        run,
        json!({
            "path": name,
            "worker": "gateway sensor broker",
            "diff": format!(
                "Read gateway sensor {name} ({:?}{})\nRead-only bounded access; rate limit {}s.\nWorks even when the laptop worker is offline.",
                summary.kind,
                summary.unit.as_deref().map_or_else(String::new, |u| format!(", {u}")),
                summary.min_interval_secs
            ),
        }),
    )?;
    while !server.db.approval_ready(run)? {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let reading = broker.read(name, crate::now())?;
    let detail = serde_json::to_string(&reading)?;
    server.db.applied(
        run,
        json!({"tool": "sensor_read", "path": name, "result_sha256": hash(&detail)}),
    )?;
    Ok(match reading.unit {
        Some(unit) => format!("Sensor {name}: {} {unit}", reading.value),
        None => format!("Sensor {name}: {}", reading.value),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn broker_reads_sysfs_milli_enforces_bounds_and_rate_limits() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let temp_file = temp.path().join("temp");
        std::fs::write(&temp_file, "42500\n")?;
        let text_file = temp.path().join("status");
        std::fs::write(&text_file, "ok\x07\n")?;
        let cfg = temp.path().join("sensors.json");
        let mut f = std::fs::File::create(&cfg)?;
        write!(
            f,
            "{}",
            json!({
                "sensors": [
                    {
                        "name": "cpu_temp",
                        "kind": "sysfs_milli",
                        "path": temp_file,
                        "unit": "C",
                        "min": 0.0,
                        "max": 100.0,
                        "min_interval_secs": 5
                    },
                    {
                        "name": "status",
                        "kind": "text",
                        "path": text_file,
                        "min_interval_secs": 0
                    }
                ]
            })
        )?;
        let broker = Broker::load(&cfg)?;
        let t0 = Instant::now();
        let reading = broker.read_at("cpu_temp", t0, 1000)?;
        assert_eq!(reading.value, json!(42.5));
        assert_eq!(reading.unit.as_deref(), Some("C"));
        // Rate limit rejects immediate second read.
        assert!(broker.read_at("cpu_temp", t0, 1001).is_err());
        // Out-of-bounds reading is rejected after interval passes.
        std::fs::write(&temp_file, "250000\n")?;
        assert!(
            broker
                .read_at("cpu_temp", t0 + Duration::from_secs(6), 1006)
                .is_err()
        );
        // Text reading replaces control characters.
        let status = broker.read_at("status", t0, 1000)?;
        assert_eq!(status.value, json!("ok\u{fffd}"));
        Ok(())
    }

    #[test]
    fn broker_rejects_symlinks_for_sensor_source() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let real = temp.path().join("real");
        std::fs::write(&real, "1234\n")?;
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&real, &link)?;
        let cfg = temp.path().join("sensors.json");
        std::fs::write(
            &cfg,
            json!({
                "sensors": [
                    { "name": "linked", "kind": "text", "path": link, "min_interval_secs": 0 }
                ]
            })
            .to_string(),
        )?;
        let broker = Broker::load(&cfg)?;
        assert!(broker.read("linked", 1000).is_err());
        Ok(())
    }
}
