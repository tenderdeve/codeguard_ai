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
}

impl FrameLog {
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(Self {
            path,
            file: Mutex::new(file),
        })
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
        let mut line = row.to_string();
        line.push('\n');
        let mut file = self.file.lock().unwrap_or_else(|e| e.into_inner());
        // A full disk must not take the seat down with it.
        let _ = file.write_all(line.as_bytes());
    }
}
