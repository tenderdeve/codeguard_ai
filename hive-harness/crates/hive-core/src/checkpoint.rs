//! Phase checkpoints: `state/<NN>-<phase>.json` in the run directory, one
//! after each finished phase, enough to resume a run or replay it from a
//! later phase.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::playbook::{Playbook, phase_prompt_refs, sha256_hex};
use crate::telemetry::PhaseSpan;

pub const CHECKPOINT_SCHEMA: &str = "hive.checkpoint/1";
pub const STATE_DIR: &str = "state";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhaseStamp {
    pub id: String,
    pub kind: String,
    /// sha256 of the phase's settings and the prompts it names.
    pub spec: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaybookStamp {
    pub name: String,
    pub path: PathBuf,
    pub sha256: String,
    pub phases: Vec<PhaseStamp>,
}

impl PlaybookStamp {
    pub fn of(pb: &Playbook) -> Self {
        Self {
            name: pb.name.clone(),
            path: pb.path.clone(),
            sha256: pb.sha256.clone(),
            phases: (0..pb.phases.len())
                .map(|i| {
                    let phase = &pb.phases[i];
                    let mut spec = format!("{phase:?}");
                    for (_, name) in phase_prompt_refs(phase) {
                        spec.push_str(&format!("\0{name}\0{:?}", pb.prompts.get(&name)));
                    }
                    PhaseStamp {
                        id: pb.phase_id(i),
                        kind: phase.kind.clone(),
                        spec: sha256_hex(spec.as_bytes()),
                    }
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedLedger {
    /// Index of the ledger phase whose spec the entries follow.
    pub phase: usize,
    pub file: String,
    pub entries: Vec<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedReport {
    pub seat: String,
    pub file: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SavedSeat {
    pub session_id: Option<String>,
    pub cursor: u64,
    pub turns: u32,
    pub timeouts: u32,
    pub wrap_ups: u32,
    pub errors: u32,
    pub refusal_retries: u32,
    pub cost_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Checkpoint {
    pub schema: String,
    /// Phases finished; the next phase to run has this index.
    pub done: usize,
    pub playbook: PlaybookStamp,
    pub workspace: PathBuf,
    pub brief: String,
    pub salt: String,
    /// Salted hashes of the run-time vars, by name; never their values.
    pub vars: BTreeMap<String, String>,
    /// Variables the phases set (captures, ledger, report, appeals, rulings).
    pub outputs: Map<String, Value>,
    pub ledger: Option<SavedLedger>,
    pub report: Option<SavedReport>,
    pub room: Vec<hive_room::Event>,
    pub seats: BTreeMap<String, SavedSeat>,
    pub timeline: Vec<PhaseSpan>,
    pub resumes: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replayed_from: Option<Value>,
}

impl Checkpoint {
    /// `<NN>-<phase>.json`, `00-start.json` before any phase.
    pub fn file_name(&self) -> String {
        let label = match self.done {
            0 => "start".to_string(),
            n => self
                .playbook
                .phases
                .get(n - 1)
                .map_or_else(|| format!("phase{n}"), |p| safe(&p.id)),
        };
        format!("{:02}-{label}.json", self.done)
    }
}

fn safe(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

/// A fresh random salt, hex.
pub fn new_salt() -> String {
    let bytes: [u8; 16] = rand::random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn hash_var(salt: &str, key: &str, value: &Value) -> String {
    sha256_hex(format!("{salt}\0{key}\0{value}").as_bytes())
}

pub fn hash_vars<'a>(
    salt: &str,
    vars: impl IntoIterator<Item = (&'a String, &'a Value)>,
) -> BTreeMap<String, String> {
    vars.into_iter()
        .map(|(k, v)| (k.clone(), hash_var(salt, k, v)))
        .collect()
}

/// Why `supplied` (run-time vars by name) does not match the vars a
/// checkpoint was taken with. Names only, never values. `extra_ok` allows
/// vars the original run did not have.
pub fn var_problems(
    cp: &Checkpoint,
    supplied: &BTreeMap<String, Value>,
    extra_ok: bool,
) -> Vec<String> {
    let mut problems = Vec::new();
    let missing: Vec<&str> = cp
        .vars
        .keys()
        .filter(|k| !supplied.contains_key(*k))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        problems.push(format!(
            "vars the run was started with are missing: {}; supply them again (--var-file or --var)",
            missing.join(", ")
        ));
    }
    let changed: Vec<&str> = supplied
        .iter()
        .filter(|(k, v)| {
            cp.vars
                .get(*k)
                .is_some_and(|h| *h != hash_var(&cp.salt, k, v))
        })
        .map(|(k, _)| k.as_str())
        .collect();
    if !changed.is_empty() {
        problems.push(format!(
            "vars differ from the ones the run was started with: {}",
            changed.join(", ")
        ));
    }
    let extra: Vec<&str> = supplied
        .keys()
        .filter(|k| !cp.vars.contains_key(*k))
        .map(String::as_str)
        .collect();
    if !extra_ok && !extra.is_empty() {
        problems.push(format!(
            "vars the run was not started with: {}",
            extra.join(", ")
        ));
    }
    problems
}

/// Why `pb` cannot replay from phase `from` of a run checkpointed with
/// `old` (every earlier phase must match by id and kind), and, as
/// warnings, the earlier phases whose settings or prompts changed: their
/// results are reused as they are.
pub fn replay_check(old: &PlaybookStamp, pb: &Playbook, from: usize) -> (Vec<String>, Vec<String>) {
    let new = PlaybookStamp::of(pb);
    let mut problems = Vec::new();
    let mut warnings = Vec::new();
    for i in 0..from {
        match (old.phases.get(i), new.phases.get(i)) {
            (Some(a), Some(b)) if (&a.id, &a.kind) != (&b.id, &b.kind) => problems.push(format!(
                "phase {} is {} {:?} in the run but {} {:?} in the new playbook",
                i + 1,
                a.kind,
                a.id,
                b.kind,
                b.id
            )),
            (Some(a), Some(b)) if a.spec != b.spec => warnings.push(format!(
                "phase {:?} differs from the run's (settings or prompts); its results are reused as they are",
                a.id
            )),
            (Some(_), Some(_)) => {}
            (None, _) => problems.push(format!("the run has no phase {}", i + 1)),
            (_, None) => problems.push(format!("the new playbook has no phase {}", i + 1)),
        }
    }
    (problems, warnings)
}

fn state_dir(run_dir: &Path) -> PathBuf {
    run_dir.join(STATE_DIR)
}

/// Every readable checkpoint in `run_dir`, by `done`. Symlinks are skipped.
pub fn all(run_dir: &Path) -> BTreeMap<usize, Checkpoint> {
    let mut out = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(state_dir(run_dir)) else {
        return out;
    };
    for path in entries.filter_map(|e| e.ok().map(|e| e.path())) {
        let plain = std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_file());
        if !plain || path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let parsed = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str::<Checkpoint>(&t).ok())
            .filter(|cp| cp.schema == CHECKPOINT_SCHEMA);
        if let Some(cp) = parsed {
            out.insert(cp.done, cp);
        }
    }
    out
}

/// The checkpoint with the most phases done.
pub fn latest(run_dir: &Path) -> Option<Checkpoint> {
    all(run_dir).into_values().next_back()
}

/// Writes `doc` (an already redacted checkpoint) atomically, mode 0600.
pub fn write(run_dir: &Path, name: &str, doc: &Value) -> std::io::Result<()> {
    let dir = state_dir(run_dir);
    std::fs::create_dir_all(&dir)?;
    let text = serde_json::to_string_pretty(doc).map_err(std::io::Error::other)?;
    let tmp = dir.join(format!(".{name}.tmp"));
    write_private(&tmp, text.as_bytes())?;
    std::fs::rename(&tmp, dir.join(name))
}

/// Takes the run directory's lock (`state/.lock`) for as long as the
/// returned file stays open; `None` while another process or run holds it.
/// The lock goes away with the process that held it.
pub fn lock_run(run_dir: &Path) -> std::io::Result<Option<std::fs::File>> {
    let dir = state_dir(run_dir);
    std::fs::create_dir_all(&dir)?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(".lock"))?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: flock on a descriptor this function owns.
        let taken = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
        if !taken {
            let err = std::io::Error::last_os_error();
            return match err.raw_os_error() {
                Some(libc::EWOULDBLOCK) => Ok(None),
                _ => Err(err),
            };
        }
    }
    Ok(Some(file))
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn checkpoint(vars: &[(&str, Value)]) -> Checkpoint {
        let salt = new_salt();
        let vars: BTreeMap<String, Value> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect();
        Checkpoint {
            schema: CHECKPOINT_SCHEMA.into(),
            done: 0,
            playbook: PlaybookStamp {
                name: "p".into(),
                path: PathBuf::new(),
                sha256: String::new(),
                phases: Vec::new(),
            },
            workspace: PathBuf::new(),
            brief: String::new(),
            vars: hash_vars(&salt, &vars),
            salt,
            outputs: Map::new(),
            ledger: None,
            report: None,
            room: Vec::new(),
            seats: BTreeMap::new(),
            timeline: Vec::new(),
            resumes: 0,
            replayed_from: None,
        }
    }

    #[test]
    fn var_problems_name_keys_and_never_values() {
        let cp = checkpoint(&[("token", json!("s3cret-value")), ("mode", json!("fast"))]);
        let same = BTreeMap::from([
            ("token".to_string(), json!("s3cret-value")),
            ("mode".to_string(), json!("fast")),
        ]);
        assert!(var_problems(&cp, &same, false).is_empty());
        assert!(!cp.vars.values().any(|h| h.contains("s3cret")));

        let wrong = BTreeMap::from([
            ("token".to_string(), json!("other-value")),
            ("extra".to_string(), json!("x")),
        ]);
        let problems = var_problems(&cp, &wrong, false).join("\n");
        assert!(problems.contains("missing: mode"), "{problems}");
        assert!(problems.contains("differ from the ones the run was started with: token"));
        assert!(problems.contains("not started with: extra"), "{problems}");
        assert!(!problems.contains("other-value") && !problems.contains("s3cret"));
        assert_eq!(var_problems(&cp, &wrong, true).len(), 2);
    }

    #[test]
    fn a_run_lock_is_exclusive_until_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let held = lock_run(dir.path()).unwrap().expect("first lock");
        assert!(lock_run(dir.path()).unwrap().is_none());
        drop(held);
        assert!(lock_run(dir.path()).unwrap().is_some());
    }

    #[test]
    fn the_same_value_hashes_differently_under_another_salt() {
        let v = json!("value");
        assert_ne!(hash_var("a", "k", &v), hash_var("b", "k", &v));
        assert_eq!(hash_var("a", "k", &v), hash_var("a", "k", &v));
    }
}
