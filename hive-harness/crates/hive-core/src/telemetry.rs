//! Run telemetry: `events.jsonl` (v1), `timeline.json` and `run.json`.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub const EVENTS_VERSION: u32 = 1;
pub const RUN_SCHEMA: &str = "hive.run/1";
pub const GIT_REV: &str = env!("HIVE_GIT_REV");

/// RFC 3339 UTC timestamp with milliseconds.
pub fn rfc3339(at: SystemTime) -> String {
    let d = at.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs() as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        d.subsec_millis()
    )
}

/// `20261119T081500Z`, for run directory names.
pub fn stamp(at: SystemTime) -> String {
    let full = rfc3339(at);
    let (date, time) = full.split_once('T').unwrap_or((&full, ""));
    format!("{}T{}Z", date.replace('-', ""), time[..8].replace(':', ""))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhaseSpan {
    pub phase: String,
    pub kind: String,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub seconds: Option<f64>,
    pub outcome: Option<String>,
}

struct Inner {
    events: File,
    timeline: Vec<PhaseSpan>,
    opened: Vec<Instant>,
}

pub struct Telemetry {
    dir: PathBuf,
    started: Instant,
    pub started_at: SystemTime,
    echo: bool,
    inner: Mutex<Inner>,
    secrets: Arc<Mutex<hive_acp::Secrets>>,
}

impl Telemetry {
    pub fn open(dir: &Path, echo: bool) -> std::io::Result<Self> {
        let events = OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("events.jsonl"))?;
        Ok(Self {
            dir: dir.to_path_buf(),
            started: Instant::now(),
            started_at: SystemTime::now(),
            echo,
            inner: Mutex::new(Inner {
                events,
                timeline: Vec::new(),
                opened: Vec::new(),
            }),
            secrets: Arc::new(Mutex::new(hive_acp::Secrets::default())),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn elapsed(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    /// Appends `{v, ts, t, phase, seat, event, fields}` to events.jsonl.
    pub fn event(&self, phase: &str, seat: Option<&str>, event: &str, fields: Value) {
        let fields = match fields {
            Value::Object(map) => map,
            Value::Null => Map::new(),
            other => Map::from_iter([("value".to_string(), other)]),
        };
        let mut row = json!({
            "v": EVENTS_VERSION,
            "ts": rfc3339(SystemTime::now()),
            "t": (self.elapsed() * 10.0).round() / 10.0,
            "phase": phase,
            "seat": seat,
            "event": event,
            "fields": fields,
        });
        self.redact_json(&mut row);
        let mut line = row.to_string();
        if self.echo {
            let short: String = line.chars().take(300).collect();
            eprintln!("{short}");
        }
        line.push('\n');
        let _ = self.lock().events.write_all(line.as_bytes());
    }

    fn secrets(&self) -> hive_acp::Secrets {
        self.secrets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Every registered secret, longest first.
    pub fn secret_values(&self) -> Vec<String> {
        self.secrets().values().to_vec()
    }

    /// `text` with every registered secret replaced.
    pub fn redact(&self, text: &str) -> String {
        self.secrets().redact_text(text)
    }

    /// Redacts registered secrets inside the string values of `value`.
    pub fn redact_json(&self, value: &mut Value) {
        self.secrets().redact_json(value);
    }

    /// Redacts the secrets registered at call time, including ones added
    /// after this is made, inside the string values of a JSON value.
    pub fn json_redactor(&self) -> impl Fn(&mut Value) + Send + Sync + 'static {
        let secrets = Arc::clone(&self.secrets);
        move |value: &mut Value| {
            let current = secrets.lock().unwrap_or_else(|e| e.into_inner()).clone();
            current.redact_json(value);
        }
    }

    /// Values to redact from every later event row.
    pub fn add_secrets(&self, values: &[String]) {
        let mut secrets = self.secrets.lock().unwrap_or_else(|e| e.into_inner());
        let all = secrets
            .values()
            .iter()
            .cloned()
            .chain(values.iter().cloned());
        *secrets = hive_acp::Secrets::new(all.collect::<Vec<_>>());
    }

    pub fn phase_start(&self, phase: &str, kind: &str) {
        let mut inner = self.lock();
        inner.timeline.push(PhaseSpan {
            phase: phase.to_string(),
            kind: kind.to_string(),
            started_at: rfc3339(SystemTime::now()),
            ended_at: None,
            seconds: None,
            outcome: None,
        });
        inner.opened.push(Instant::now());
        drop(inner);
        self.write_timeline();
        self.event(phase, None, "phase_start", json!({"kind": kind}));
    }

    pub fn phase_end(&self, phase: &str, outcome: &str) {
        let mut inner = self.lock();
        let index = inner.timeline.iter().rposition(|p| p.phase == phase);
        if let Some(i) = index {
            let seconds = inner.opened[i].elapsed().as_secs_f64();
            let span = &mut inner.timeline[i];
            span.ended_at = Some(rfc3339(SystemTime::now()));
            span.seconds = Some((seconds * 10.0).round() / 10.0);
            span.outcome = Some(outcome.to_string());
        }
        drop(inner);
        self.write_timeline();
        self.event(phase, None, "phase_end", json!({"outcome": outcome}));
    }

    /// Ends every phase still open with `outcome` (an interrupted or failed run).
    pub fn close_open(&self, outcome: &str) {
        let open: Vec<String> = self
            .lock()
            .timeline
            .iter()
            .filter(|p| p.ended_at.is_none())
            .map(|p| p.phase.clone())
            .collect();
        for phase in open {
            self.phase_end(&phase, outcome);
        }
    }

    /// Starts the timeline with the spans of an earlier, resumed session.
    pub fn restore_timeline(&self, spans: Vec<PhaseSpan>) {
        let mut inner = self.lock();
        inner.opened = spans.iter().map(|_| Instant::now()).collect();
        inner.timeline = spans;
        drop(inner);
        self.write_timeline();
    }

    pub fn timeline(&self) -> Vec<PhaseSpan> {
        self.lock().timeline.clone()
    }

    fn write_timeline(&self) {
        let timeline = self.timeline();
        if let Ok(text) = serde_json::to_string_pretty(&timeline) {
            let _ = std::fs::write(self.dir.join("timeline.json"), text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_rows_stay_valid_json_with_numeric_and_key_like_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let tel = Telemetry::open(dir.path(), false).unwrap();
        tel.add_secrets(&[
            "200000".into(),
            "fields".into(),
            "abcdef".into(),
            "abcdefgh".into(),
        ]);
        tel.event(
            "p",
            Some("s"),
            "turn",
            json!({"tokens": 200000, "reply": "abcdefgh 200000"}),
        );
        let text = std::fs::read_to_string(dir.path().join("events.jsonl")).unwrap();
        let row: Value =
            serde_json::from_str(text.trim()).unwrap_or_else(|e| panic!("{e}: {text}"));
        assert_eq!(row["fields"]["tokens"], 200000);
        assert_eq!(row["fields"]["reply"], "[REDACTED] [REDACTED]");
        let mut doc = json!({"workspace": "/w", "n": 200000, "e": "x abcdef"});
        tel.redact_json(&mut doc);
        assert_eq!(
            doc,
            json!({"workspace": "/w", "n": 200000, "e": "x [REDACTED]"})
        );
    }
}
