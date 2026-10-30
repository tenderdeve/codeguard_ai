use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Map, Value};

use crate::redact::{redact_bearer, redact_value};

/// Append-only JSONL record of every ACP frame a seat sends or receives, plus
/// the agent's stderr. Secrets are redacted before anything touches disk.
pub struct FrameLog {
    path: PathBuf,
    file: Mutex<File>,
    secrets: Vec<String>,
}

impl FrameLog {
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(Self {
            path,
            file: Mutex::new(file),
            secrets: Vec::new(),
        })
    }

    /// Also replaces each of `secrets` (non-empty literals) wherever it
    /// appears in a logged row.
    pub fn with_secrets(mut self, secrets: Vec<String>) -> Self {
        self.secrets = secrets.into_iter().filter(|s| !s.is_empty()).collect();
        self
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Logs a JSON-RPC frame as `{"dir": <dir>, ...frame}`.
    pub fn frame(&self, dir: &str, message: &Value) {
        let mut message = message.clone();
        redact_value(&mut message);
        let mut row = Map::new();
        row.insert("dir".into(), Value::String(dir.into()));
        match message {
            Value::Object(fields) => row.extend(fields),
            other => {
                row.insert("raw".into(), other);
            }
        }
        self.write(&Value::Object(row));
    }

    /// Logs a non-JSON line (stderr, or garbage on stdout).
    pub fn line(&self, dir: &str, text: &str) {
        let text = redact_bearer(text).unwrap_or_else(|| text.to_string());
        let mut row = Map::new();
        row.insert("dir".into(), Value::String(dir.into()));
        row.insert("line".into(), Value::String(text));
        self.write(&Value::Object(row));
    }

    fn write(&self, row: &Value) {
        let mut line = redact_literals(&row.to_string(), &self.secrets);
        line.push('\n');
        let mut file = self.file.lock().unwrap_or_else(|e| e.into_inner());
        // A full disk must not take the seat down with it.
        let _ = file.write_all(line.as_bytes());
    }
}

/// `text` with every JSON-escaped occurrence of each secret replaced.
pub fn redact_literals(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_string();
    for secret in secrets {
        let escaped = serde_json::to_string(secret).unwrap_or_default();
        let inner = &escaped[1..escaped.len().saturating_sub(1).max(1)];
        for needle in [secret.as_str(), inner] {
            if !needle.is_empty() && out.contains(needle) {
                out = out.replace(needle, crate::REDACTED);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_secrets_are_redacted_in_rows_and_lines() {
        let dir = tempfile::tempdir().unwrap();
        let log = FrameLog::open(dir.path().join("log.jsonl"))
            .unwrap()
            .with_secrets(vec!["s3cr\"et-value".into(), String::new()]);
        log.frame(
            "out",
            &serde_json::json!({"params": {"url": "http://h/?k=s3cr\"et-value", "x": 1}}),
        );
        log.line("err", "leaked s3cr\"et-value here");
        let text = std::fs::read_to_string(dir.path().join("log.jsonl")).unwrap();
        assert!(!text.contains("s3cr"), "{text}");
        assert_eq!(text.matches(crate::REDACTED).count(), 2, "{text}");
    }

    #[test]
    fn secrets_are_redacted_inside_strings_only_longest_first() {
        let dir = tempfile::tempdir().unwrap();
        let log = FrameLog::open(dir.path().join("log.jsonl"))
            .unwrap()
            .with_secrets(vec![
                "200000".into(),
                "abcdef".into(),
                "abcdefgh".into(),
                "params".into(),
            ]);
        log.frame(
            "in",
            &serde_json::json!({"params": {"tokens": 200000, "s": "x abcdefgh y",
                                           "n": "200000", "t": "abcdef!"}}),
        );
        log.line("err", "stderr abcdefgh");
        let text = std::fs::read_to_string(dir.path().join("log.jsonl")).unwrap();
        let rows: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}")))
            .collect();
        let p = &rows[0]["params"];
        assert_eq!(p["tokens"], 200000);
        assert_eq!(p["s"], "x [REDACTED] y");
        assert_eq!(p["n"], "[REDACTED]");
        assert_eq!(p["t"], "[REDACTED]!");
        assert_eq!(rows[1]["line"], "stderr [REDACTED]");
        assert!(!text.contains("gh"), "{text}");
    }
}
