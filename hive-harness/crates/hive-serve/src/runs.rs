//! The run registry: runs started by this server and runs found on disk.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use std::future::Future;

use hive_core::{Playbook, ResumeOptions, RunError, RunOptions, RunSummary, Secrets, StopReason};
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::playbooks::{self, has_traversal};

/// Default page size for `run_events`, in characters.
pub const EVENTS_PAGE_CHARS: usize = 40_000;
/// Default page size for `run_room`, in characters.
pub const ROOM_PAGE_CHARS: usize = 40_000;
/// Default cap on the report text `run_result` returns, in characters.
pub const REPORT_CHARS: usize = 60_000;
/// Bounds for a caller's `max_chars`.
pub const MIN_CHARS: usize = 1_000;
pub const MAX_CHARS: usize = 400_000;

#[derive(Debug, Clone)]
pub struct ServeConfig {
    /// Directories searched for playbooks; run_start only runs files under them.
    pub playbooks: Vec<PathBuf>,
    /// Run directories go here; existing ones are indexed at startup.
    pub out: PathBuf,
    /// When set, every workspace must be inside it.
    pub workspace_root: Option<PathBuf>,
    pub max_concurrent: usize,
    /// Operator var files (TOML or JSON, owner-only), read once at startup;
    /// later files win. Their vars are bound into every run, override the
    /// playbook's `[vars]`, can never be set by a client, and their values
    /// are run secrets.
    pub var_files: Vec<PathBuf>,
}

struct Live {
    stop: CancellationToken,
    force: CancellationToken,
    started: Instant,
    cancels: u32,
}

struct Entry {
    dir: PathBuf,
    /// Run-time values this server put into the run's `mcp`/`env`.
    secrets: Secrets,
    live: Option<Live>,
    /// Set when this server ran the run to its end.
    summary: Option<RunSummary>,
}

pub struct Runs {
    config: ServeConfig,
    /// Vars from `var_files`.
    server_vars: BTreeMap<String, Value>,
    /// The secret values among `server_vars`.
    server_secrets: Vec<String>,
    entries: Mutex<BTreeMap<String, Entry>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    /// Parent of every run's stop token; cancelled on shutdown.
    stop_all: CancellationToken,
    /// Parent of every run's force token.
    force_all: CancellationToken,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// True for a regular file that is not a symlink.
fn plain_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file())
}

/// The contents of a regular file; `None` for a symlink or anything else.
fn read_plain(path: &Path) -> Option<String> {
    plain_file(path)
        .then(|| std::fs::read_to_string(path).ok())
        .flatten()
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&read_plain(path)?).ok()
}

fn cap(text: &str, max: usize) -> (String, bool) {
    match text.char_indices().nth(max) {
        Some((at, _)) => (text[..at].to_string(), true),
        None => (text.to_string(), false),
    }
}

/// A plain file name inside the run directory, or `None`.
fn run_file(dir: &Path, name: &str) -> Option<PathBuf> {
    let plain = !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\']);
    plain.then(|| dir.join(name)).filter(|p| plain_file(p))
}

/// Shortest string value a server var file may hold.
const MIN_SECRET_CHARS: usize = 8;

/// The run secrets for a server var file's string values: each value plus
/// its unpadded base64 (standard and URL-safe; padded forms contain them),
/// lowercase hex, percent-encoded and JSON-escaped forms. Empty values are skipped; one
/// shorter than [`MIN_SECRET_CHARS`] is refused by name.
fn secret_values(strings: &[(String, String)]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for (key, value) in strings {
        if value.is_empty() {
            continue;
        }
        if value.chars().count() < MIN_SECRET_CHARS {
            return Err(format!(
                "server var {key} is shorter than {MIN_SECRET_CHARS} characters; every \
                 string in a server var file is a secret redacted wherever it appears, \
                 so put plain settings in the playbook's [vars] instead"
            ));
        }
        for form in encodings(value) {
            if !out.contains(&form) {
                out.push(form);
            }
        }
    }
    Ok(out)
}

fn encodings(value: &str) -> Vec<String> {
    const STD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    const URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let bytes = value.as_bytes();
    let std = base64(bytes, STD);
    let url = base64(bytes, URL);
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let percent: String = bytes
        .iter()
        .map(|&b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    let json = serde_json::to_string(value).unwrap_or_default();
    let json = json
        .strip_prefix('"')
        .and_then(|j| j.strip_suffix('"'))
        .unwrap_or(value)
        .to_string();
    vec![
        value.to_string(),
        std.trim_end_matches('=').to_string(),
        url.trim_end_matches('=').to_string(),
        hex,
        percent,
        json,
    ]
}

fn base64(bytes: &[u8], alphabet: &[u8; 64]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |acc, (i, &b)| acc | (u32::from(b) << (16 - 8 * i)));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(alphabet[((n >> (18 - 6 * i)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn bounded(chars: Option<usize>, default: usize) -> usize {
    chars.unwrap_or(default).clamp(MIN_CHARS, MAX_CHARS)
}

impl Runs {
    /// Canonicalises the configured directories and indexes run directories
    /// already under `out` as finished runs.
    pub fn open(mut config: ServeConfig) -> std::io::Result<Self> {
        let invalid = |e: String| std::io::Error::new(std::io::ErrorKind::InvalidInput, e);
        let mut server_vars = BTreeMap::new();
        let mut server_strings = Vec::new();
        for file in &config.var_files {
            let loaded = hive_core::read_var_file(file).map_err(invalid)?;
            server_vars.extend(loaded.vars);
            server_strings.extend(loaded.strings);
        }
        let server_secrets = secret_values(&server_strings).map_err(invalid)?;
        let mut roots = Vec::new();
        for root in &config.playbooks {
            let real = root.canonicalize().map_err(|e| {
                std::io::Error::new(e.kind(), format!("playbook root {}: {e}", root.display()))
            })?;
            roots.push(real);
        }
        config.playbooks = roots;
        std::fs::create_dir_all(&config.out)?;
        config.out = config.out.canonicalize()?;
        if let Some(root) = &config.workspace_root {
            let real = root.canonicalize().map_err(|e| {
                std::io::Error::new(e.kind(), format!("workspace root {}: {e}", root.display()))
            })?;
            config.workspace_root = Some(real);
        }
        config.max_concurrent = config.max_concurrent.max(1);
        let mut entries = BTreeMap::new();
        if let Ok(dirs) = std::fs::read_dir(&config.out) {
            for dir in dirs.filter_map(|d| d.ok().map(|d| d.path())) {
                if plain_file(&dir.join("run.json"))
                    && let Some(id) = dir.file_name().map(|n| n.to_string_lossy().into_owned())
                {
                    entries.insert(
                        id,
                        Entry {
                            dir,
                            secrets: Secrets::new(server_secrets.clone()),
                            live: None,
                            summary: None,
                        },
                    );
                }
            }
        }
        Ok(Self {
            config,
            server_vars,
            server_secrets,
            entries: Mutex::new(entries),
            tasks: Mutex::new(Vec::new()),
            stop_all: CancellationToken::new(),
            force_all: CancellationToken::new(),
        })
    }

    pub fn config(&self) -> &ServeConfig {
        &self.config
    }

    pub fn run_ids(&self) -> Vec<String> {
        lock(&self.entries).keys().cloned().collect()
    }

    pub fn running(&self) -> usize {
        lock(&self.entries)
            .values()
            .filter(|e| e.live.is_some())
            .count()
    }

    // ---- playbooks ----

    fn roots(&self) -> Result<&[PathBuf], String> {
        if self.config.playbooks.is_empty() {
            Err("no playbook roots configured (--playbooks)".into())
        } else {
            Ok(&self.config.playbooks)
        }
    }

    pub fn playbook_list(&self) -> Result<Value, String> {
        let found = playbooks::discover(self.roots()?, &self.server_vars);
        let mut list = Value::Array(found.iter().map(|f| f.describe()).collect());
        self.server_redactor().redact_json(&mut list);
        Ok(list)
    }

    pub fn playbook_validate(
        &self,
        wanted: &str,
        vars: BTreeMap<String, Value>,
    ) -> Result<Value, String> {
        let path = playbooks::resolve(self.roots()?, wanted)?;
        Ok(match Playbook::load(&path) {
            Ok(pb) => {
                let (vars, refused) = self.client_vars(&pb, vars);
                let pb = pb.bind(vars);
                let mut report = hive_core::validate(&pb);
                report.errors.extend(refused);
                let mut doc = json!({
                    "name": pb.name,
                    "path": path,
                    "seats": pb.seats.len(),
                    "items": pb.seats.iter().filter(|s| s.item.is_some()).count(),
                    "ok": report.is_ok(),
                    "errors": report.errors,
                    "warnings": report.warnings,
                });
                self.server_redactor().redact_json(&mut doc);
                doc
            }
            Err(e) => json!({
                "path": path,
                "ok": false,
                "errors": [e.to_string()],
                "warnings": [],
            }),
        })
    }

    fn server_redactor(&self) -> Secrets {
        Secrets::new(self.server_secrets.clone())
    }

    /// The server vars with a client's `vars` over them, and why any client
    /// key is refused: server vars are never the client's, and the playbook
    /// guards the rest (see [`Playbook::client_var_errors`]).
    fn client_vars(
        &self,
        pb: &Playbook,
        vars: BTreeMap<String, Value>,
    ) -> (BTreeMap<String, Value>, Vec<String>) {
        let mut refused: Vec<String> = vars
            .keys()
            .filter(|k| self.server_vars.contains_key(*k))
            .map(|k| format!("var {k:?} is set by the server; a client may not set it"))
            .collect();
        refused.extend(
            pb.client_var_errors(
                vars.keys()
                    .filter(|k| !self.server_vars.contains_key(*k))
                    .map(String::as_str),
            ),
        );
        refused.extend(pb.client_item_errors(&vars));
        let mut bound = self.server_vars.clone();
        bound.extend(vars);
        (bound, refused)
    }

    // ---- runs ----

    fn workspace(&self, wanted: &str) -> Result<PathBuf, String> {
        let raw = Path::new(wanted.trim());
        if wanted.trim().is_empty() {
            return Err("workspace is empty".into());
        }
        if has_traversal(raw) {
            return Err(format!("workspace {wanted:?} contains '..'"));
        }
        let joined = match (&self.config.workspace_root, raw.is_absolute()) {
            (_, true) => raw.to_path_buf(),
            (Some(root), false) => root.join(raw),
            (None, false) => {
                return Err(format!(
                    "workspace {wanted:?} must be absolute (no --workspace-root is set)"
                ));
            }
        };
        let real = joined
            .canonicalize()
            .ok()
            .filter(|p| p.is_dir())
            .ok_or_else(|| format!("workspace {wanted:?} is not a directory"))?;
        for taken in self.config.playbooks.iter().chain([&self.config.out]) {
            if real.starts_with(taken) || taken.starts_with(&real) {
                return Err(format!(
                    "workspace {wanted:?} overlaps {}, which the server keeps to itself",
                    taken.display()
                ));
            }
        }
        if let Some(root) = &self.config.workspace_root
            && !real.starts_with(root)
        {
            return Err(format!(
                "workspace {wanted:?} is outside the workspace root {}",
                root.display()
            ));
        }
        Ok(real)
    }

    /// Validates and starts a run in the background; returns its id.
    pub fn start(
        self: &Arc<Self>,
        playbook: &str,
        workspace: &str,
        brief: Option<String>,
        vars: BTreeMap<String, Value>,
    ) -> Result<Value, String> {
        let path = playbooks::resolve(self.roots()?, playbook)?;
        let workspace = self.workspace(workspace)?;
        let pb = self.bound_playbook(&path, vars)?;
        let secrets = self.run_secrets(&pb);
        let namer = pb.clone();
        let out = self.config.out.clone();
        let server_secrets = self.server_secrets.clone();
        self.launch(
            None,
            move || hive_core::run_dir(&out, &namer),
            secrets,
            move |run_dir, stop, force| async move {
                let options = RunOptions {
                    workspace,
                    run_dir,
                    brief,
                    vars: BTreeMap::new(),
                    secrets: server_secrets,
                    echo: false,
                    force,
                };
                hive_core::run(&pb, options, stop).await
            },
        )
    }

    /// The playbook at `path` (already resolved under the roots) with the
    /// server vars and the client's allowed `vars` bound, validated.
    fn bound_playbook(
        &self,
        path: &Path,
        vars: BTreeMap<String, Value>,
    ) -> Result<Playbook, String> {
        let pb = Playbook::load(path).map_err(|e| e.to_string())?;
        let (vars, refused) = self.client_vars(&pb, vars);
        if !refused.is_empty() {
            return Err(refused.join("\n"));
        }
        let pb = pb.bind(vars);
        let report = hive_core::validate(&pb);
        if !report.is_ok() {
            return Err(self.server_redactor().redact_text(&format!(
                "playbook {} is not valid:\n{}",
                path.display(),
                report.errors.join("\n")
            )));
        }
        Ok(pb)
    }

    /// Continues a stopped run from its last checkpoint under the same id.
    /// The client re-supplies its `vars`; the workspace must still pass the
    /// server's workspace checks.
    pub fn resume(
        self: &Arc<Self>,
        id: &str,
        vars: BTreeMap<String, Value>,
    ) -> Result<Value, String> {
        let dir = self.dir_of(id)?;
        let saved = hive_core::checkpoint::latest(&dir)
            .ok_or_else(|| format!("run {id:?} has no checkpoint to resume from"))?;
        self.same_workspace(&saved.workspace)?;
        let path = playbooks::resolve(self.roots()?, &saved.playbook.path.display().to_string())?;
        let pb = self.bound_playbook(&path, vars)?;
        hive_core::resumable(&pb, &dir, &BTreeMap::new()).map_err(|e| e.to_string())?;
        let secrets = self.run_secrets(&pb);
        let server_secrets = self.server_secrets.clone();
        let run_dir = dir.clone();
        self.launch(
            Some(id.to_string()),
            move || dir.clone(),
            secrets,
            move |_, stop, force| async move {
                let options = ResumeOptions {
                    vars: BTreeMap::new(),
                    secrets: server_secrets,
                    echo: false,
                    force,
                };
                hive_core::resume(&pb, &run_dir, options, stop).await
            },
        )
    }

    /// Starts a new run that reuses run `id`'s work before phase `from` and
    /// plays the rest with `playbook`.
    pub fn replay(
        self: &Arc<Self>,
        id: &str,
        from: &str,
        playbook: &str,
        vars: BTreeMap<String, Value>,
    ) -> Result<Value, String> {
        let source = self.dir_of(id)?;
        let saved = hive_core::checkpoint::latest(&source)
            .ok_or_else(|| format!("run {id:?} has no checkpoints to replay"))?;
        self.same_workspace(&saved.workspace)?;
        let pb = self.bound_playbook(&playbooks::resolve(self.roots()?, playbook)?, vars)?;
        hive_core::replayable(&pb, &source, from, &BTreeMap::new()).map_err(|e| e.to_string())?;
        let secrets = self.run_secrets(&pb);
        let namer = pb.clone();
        let out = self.config.out.clone();
        let server_secrets = self.server_secrets.clone();
        let from = from.to_string();
        self.launch(
            None,
            move || hive_core::run_dir(&out, &namer),
            secrets,
            move |run_dir, stop, force| async move {
                let options = ResumeOptions {
                    vars: BTreeMap::new(),
                    secrets: server_secrets,
                    echo: false,
                    force,
                };
                hive_core::replay(&pb, &source, &from, run_dir, options, stop).await
            },
        )
    }

    /// Refuses a recorded workspace the server would no longer accept.
    fn same_workspace(&self, recorded: &Path) -> Result<(), String> {
        let text = recorded.display().to_string();
        let real = self.workspace(&text)?;
        if real != recorded {
            return Err(format!(
                "workspace {text:?} now resolves to {}",
                real.display()
            ));
        }
        Ok(())
    }

    fn run_secrets(&self, pb: &Playbook) -> Secrets {
        Secrets::new(
            pb.launch_secrets()
                .into_iter()
                .chain(self.server_secrets.iter().cloned()),
        )
    }

    /// Registers a live run (a new one in a directory from `new_dir`, or the
    /// stopped run `existing`) and plays `run` in the background, within
    /// `max_concurrent`.
    fn launch<F, Fut>(
        self: &Arc<Self>,
        existing: Option<String>,
        new_dir: impl Fn() -> PathBuf,
        secrets: Secrets,
        run: F,
    ) -> Result<Value, String>
    where
        F: FnOnce(PathBuf, CancellationToken, CancellationToken) -> Fut,
        Fut: Future<Output = Result<RunSummary, RunError>> + Send + 'static,
    {
        let stop = self.stop_all.child_token();
        let force = self.force_all.child_token();
        let mut tasks = lock(&self.tasks);
        if self.stop_all.is_cancelled() {
            return Err("the server is shutting down".into());
        }
        let (id, run_dir) = {
            let mut entries = lock(&self.entries);
            let (id, run_dir) = match existing {
                Some(id) => {
                    let entry = entries.get(&id).ok_or_else(|| format!("no run {id:?}"))?;
                    if entry.live.is_some() {
                        return Err(format!("run {id:?} is still running"));
                    }
                    let dir = entry.dir.clone();
                    (id, dir)
                }
                None => {
                    let run_dir = unique_run_dir(&new_dir, |id| entries.contains_key(id))
                        .ok_or("cannot find an unused run directory name")?;
                    let id = run_dir
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .ok_or("cannot name the run directory")?;
                    (id, run_dir)
                }
            };
            let running = entries.values().filter(|e| e.live.is_some()).count();
            if running >= self.config.max_concurrent {
                return Err(format!(
                    "{running} run(s) already running (max {}); wait or cancel one",
                    self.config.max_concurrent
                ));
            }
            entries.insert(
                id.clone(),
                Entry {
                    dir: run_dir.clone(),
                    secrets,
                    live: Some(Live {
                        stop: stop.clone(),
                        force: force.clone(),
                        started: Instant::now(),
                        cancels: 0,
                    }),
                    summary: None,
                },
            );
            (id, run_dir)
        };
        let future = run(run_dir.clone(), stop, force);
        let runs = Arc::clone(self);
        let run_id = id.clone();
        let guard = LiveGuard::new(Arc::clone(self), id.clone());
        let task = tokio::spawn(async move {
            let _guard = guard;
            let summary = match future.await {
                Ok(summary) => summary,
                Err(err) => RunSummary {
                    run_dir: run_dir.clone(),
                    stop_reason: StopReason::Error,
                    error: Some(err.to_string()),
                    report: None,
                },
            };
            if let Some(entry) = lock(&runs.entries).get_mut(&run_id) {
                entry.live = None;
                entry.summary = Some(summary);
            }
        });
        tasks.retain(|t| !t.is_finished());
        tasks.push(task);
        drop(tasks);
        Ok(json!({"run_id": id, "run_dir": self.config.out.join(&id)}))
    }

    fn secrets_of(&self, id: &str) -> Secrets {
        lock(&self.entries)
            .get(id)
            .map(|e| e.secrets.clone())
            .unwrap_or_default()
    }

    fn dir_of(&self, id: &str) -> Result<PathBuf, String> {
        lock(&self.entries)
            .get(id)
            .map(|e| e.dir.clone())
            .ok_or_else(|| format!("no run {id:?}"))
    }

    pub fn status(&self, id: &str) -> Result<Value, String> {
        let (dir, live, summary) = {
            let entries = lock(&self.entries);
            let entry = entries.get(id).ok_or_else(|| format!("no run {id:?}"))?;
            (
                entry.dir.clone(),
                entry
                    .live
                    .as_ref()
                    .map(|l| (l.started.elapsed().as_secs_f64(), l.cancels)),
                entry.summary.clone(),
            )
        };
        let run = read_json(&dir.join("run.json")).unwrap_or(Value::Null);
        let phases = run["phases"].as_array().cloned().unwrap_or_default();
        let current = phases.iter().rev().find(|p| p["ended_at"].is_null()).map(
            |p| json!({"phase": p["phase"], "kind": p["kind"], "started_at": p["started_at"]}),
        );
        let seats: serde_json::Map<String, Value> = run["seats"]
            .as_object()
            .map(|seats| {
                seats
                    .iter()
                    .map(|(name, s)| {
                        (
                            name.clone(),
                            json!({
                                "role": s["role"],
                                "model": s["model"],
                                "turns": s["turns"],
                                "timeouts": s["timeouts"],
                                "errors": s["errors"],
                                "cost_usd": s["cost_usd"],
                                "alive": s["alive"],
                            }),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let on_disk = run["stop_reason"].as_str().unwrap_or("unknown");
        let (running, stop_reason, error) = match (&live, &summary) {
            (Some(_), _) => (true, "running".to_string(), Value::Null),
            (None, Some(s)) => (
                false,
                serde_json::to_value(s.stop_reason)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default(),
                json!(s.error),
            ),
            (None, None) => (false, on_disk.to_string(), run["error"].clone()),
        };
        let mut doc = json!({
            "run_id": id,
            "run_dir": dir,
            "running": running,
            "stop_reason": stop_reason,
            "error": error,
            "playbook": run["playbook"]["name"],
            "workspace": run["workspace"],
            "started_at": run["started_at"],
            "ended_at": run["ended_at"],
            "elapsed_secs": match live {
                Some((secs, _)) => json!((secs * 10.0).round() / 10.0),
                None => run["duration_secs"].clone(),
            },
            "current_phase": current,
            "phases_done": phases.iter().filter(|p| !p["ended_at"].is_null()).count(),
            "seats": seats,
            "total_cost_usd": run["total_cost_usd"],
        });
        if let Some((_, cancels)) = live
            && cancels > 0
        {
            doc["cancel"] = json!(if cancels == 1 { "requested" } else { "forced" });
        }
        self.secrets_of(id).redact_json(&mut doc);
        if !running && stop_reason == "running" {
            doc["stale"] = json!(true);
            doc["note"] =
                json!("run.json was never finished: the process that ran it stopped mid-run");
        }
        Ok(doc)
    }

    /// `events.jsonl` rows after row `since` (0 = from the start), paged by
    /// characters like `room_read`.
    pub fn events(&self, id: &str, since: u64, max_chars: Option<usize>) -> Result<String, String> {
        let dir = self.dir_of(id)?;
        let running = lock(&self.entries)
            .get(id)
            .is_some_and(|e| e.live.is_some());
        let text = read_plain(&dir.join("events.jsonl")).unwrap_or_default();
        let complete = match text.rfind('\n') {
            Some(end) => &text[..=end],
            None => "",
        };
        let rows: Vec<&str> = complete.lines().collect();
        let start = usize::try_from(since).unwrap_or(usize::MAX).min(rows.len());
        let limit = bounded(max_chars, EVENTS_PAGE_CHARS);
        let mut size = 0;
        let mut page: Vec<&str> = Vec::new();
        for row in &rows[start..] {
            let cost = row.chars().count() + 1;
            if !page.is_empty() && size + cost > limit {
                break;
            }
            page.push(row);
            size += cost;
        }
        let next = start + page.len();
        let mut out = if page.is_empty() {
            "(no new events)".to_string()
        } else {
            page.join("\n")
        };
        if next < rows.len() {
            out.push_str(&format!(
                "\n\nMORE: {} more rows. Call run_events with since={next} to continue.",
                rows.len() - next
            ));
        } else if running {
            out.push_str(&format!(
                "\n\nEND of events so far; the run is still going. Call run_events with since={next} later."
            ));
        } else {
            out.push_str("\n\nEND of events.");
        }
        Ok(out)
    }

    /// `room.jsonl` rows with a seq after `since`, redacted, paged by
    /// characters like `room_read`.
    pub fn room(&self, id: &str, since: u64, max_chars: Option<usize>) -> Result<String, String> {
        let dir = self.dir_of(id)?;
        let running = lock(&self.entries)
            .get(id)
            .is_some_and(|e| e.live.is_some());
        let text = read_plain(&dir.join("room.jsonl")).unwrap_or_default();
        let secrets = self.secrets_of(id);
        let rows: Vec<(u64, String)> = text
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter_map(|mut row| {
                let seq = row["seq"].as_u64()?;
                secrets.redact_json(&mut row);
                (seq > since).then(|| (seq, row.to_string()))
            })
            .collect();
        let limit = bounded(max_chars, ROOM_PAGE_CHARS);
        let mut size = 0;
        let mut taken = 0;
        for (_, row) in &rows {
            let cost = row.chars().count() + 1;
            if taken > 0 && size + cost > limit {
                break;
            }
            size += cost;
            taken += 1;
        }
        let last = rows[..taken].last().map_or(since, |(seq, _)| *seq);
        let mut out = if taken == 0 {
            "(no new room events)".to_string()
        } else {
            rows[..taken]
                .iter()
                .map(|(_, row)| row.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        };
        if taken < rows.len() {
            out.push_str(&format!(
                "\n\nMORE: {} more events. Call run_room with since={last} to continue.",
                rows.len() - taken
            ));
        } else if running {
            out.push_str(&format!(
                "\n\nEND of room so far; the run is still going. Call run_room with since={last} later."
            ));
        } else {
            out.push_str("\n\nEND of room.");
        }
        Ok(out)
    }

    pub fn result(&self, id: &str, max_chars: Option<usize>) -> Result<Value, String> {
        let status = self.status(id)?;
        let dir = self.dir_of(id)?;
        let run = read_json(&dir.join("run.json")).unwrap_or(Value::Null);
        let limit = bounded(max_chars, REPORT_CHARS);
        let report = run["files"]["report"]
            .as_str()
            .and_then(|name| run_file(&dir, name).map(|p| (name.to_string(), p)))
            .and_then(|(name, path)| {
                let text = read_plain(&path)?;
                let chars = text.chars().count();
                let (text, truncated) = cap(&text, limit);
                Some(json!({"file": name, "chars": chars, "truncated": truncated, "text": text}))
            });
        let ledger_file = std::fs::read_to_string(dir.join("events.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter(|e| e["event"] == "ledger")
            .filter_map(|e| e["fields"]["file"].as_str().map(str::to_string))
            .next_back();
        let ledger = ledger_file
            .as_deref()
            .and_then(|name| run_file(&dir, name).map(|p| (name.to_string(), p)))
            .and_then(|(name, path)| {
                let text = read_plain(&path)?;
                if text.chars().count() > limit {
                    let (head, _) = cap(&text, limit);
                    return Some(json!({"file": name, "truncated": true, "text": head}));
                }
                let entries: Value = serde_json::from_str(&text).ok()?;
                Some(json!({"file": name, "truncated": false, "entries": entries}))
            });
        let mut doc = json!({
            "run_id": id,
            "running": status["running"],
            "stop_reason": status["stop_reason"],
            "error": status["error"],
            "report": report,
            "ledger": ledger,
            "run": run,
        });
        self.secrets_of(id).redact_json(&mut doc);
        Ok(doc)
    }

    /// The first call stops the run cleanly; a second kills its seats.
    pub fn cancel(&self, id: &str) -> Result<Value, String> {
        let mut entries = lock(&self.entries);
        let entry = entries
            .get_mut(id)
            .ok_or_else(|| format!("no run {id:?}"))?;
        let Some(live) = entry.live.as_mut() else {
            return Ok(json!({"run_id": id, "cancel": "not running"}));
        };
        live.cancels += 1;
        if live.cancels == 1 {
            live.stop.cancel();
            Ok(json!({"run_id": id, "cancel": "requested",
                      "note": "seats are closing; call run_cancel again to kill them now"}))
        } else {
            live.stop.cancel();
            live.force.cancel();
            Ok(json!({"run_id": id, "cancel": "forced"}))
        }
    }

    /// Stops every live run and refuses new ones; `force` kills seats still
    /// closing once cancelled. Returns when every run task has ended.
    pub async fn shutdown(&self, force: CancellationToken) {
        let tasks: Vec<JoinHandle<()>> = {
            let mut tasks = lock(&self.tasks);
            self.stop_all.cancel();
            tasks.drain(..).collect()
        };
        let all = futures_join(tasks);
        tokio::pin!(all);
        tokio::select! {
            _ = &mut all => return,
            _ = force.cancelled() => self.force_all.cancel(),
        }
        all.await;
    }
}

/// Clears a run's live state if its task ends without recording a summary
/// (a panic outside the run's own catch_unwind, or an abort).
struct LiveGuard {
    runs: Arc<Runs>,
    id: String,
}

impl LiveGuard {
    fn new(runs: Arc<Runs>, id: String) -> Self {
        Self { runs, id }
    }
}

impl Drop for LiveGuard {
    fn drop(&mut self) {
        let mut entries = lock(&self.runs.entries);
        if let Some(entry) = entries.get_mut(&self.id)
            && entry.live.take().is_some()
        {
            entry.summary = Some(RunSummary {
                run_dir: entry.dir.clone(),
                stop_reason: StopReason::Error,
                error: Some("the run task ended without a result".into()),
                report: None,
            });
        }
    }
}

/// The first directory from `make` that neither exists nor is `taken` (by
/// run id); gives up after 16 tries.
fn unique_run_dir(
    mut make: impl FnMut() -> PathBuf,
    taken: impl Fn(&str) -> bool,
) -> Option<PathBuf> {
    (0..16).map(|_| make()).find(|dir| {
        let id = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        !id.is_empty() && !taken(&id) && !dir.exists()
    })
}

async fn futures_join(tasks: Vec<JoinHandle<()>>) {
    for task in tasks {
        let _ = task.await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runs(dir: &Path) -> Arc<Runs> {
        Arc::new(
            Runs::open(ServeConfig {
                playbooks: vec![],
                out: dir.join("runs"),
                workspace_root: None,
                max_concurrent: 1,
                var_files: Vec::new(),
            })
            .unwrap(),
        )
    }

    fn live_entry(runs: &Runs, id: &str) {
        lock(&runs.entries).insert(
            id.into(),
            Entry {
                dir: PathBuf::from("/nowhere"),
                secrets: Secrets::default(),
                live: Some(Live {
                    stop: CancellationToken::new(),
                    force: CancellationToken::new(),
                    started: Instant::now(),
                    cancels: 0,
                }),
                summary: None,
            },
        );
    }

    #[test]
    fn a_task_that_ends_without_a_summary_does_not_stay_live() {
        let dir = tempfile::tempdir().unwrap();
        let runs = runs(dir.path());
        live_entry(&runs, "r1");
        let guard = LiveGuard::new(runs.clone(), "r1".into());
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _guard = guard;
            panic!("outside catch_unwind");
        }));
        assert!(panicked.is_err());
        assert_eq!(runs.running(), 0);
        let entries = lock(&runs.entries);
        let summary = entries["r1"].summary.as_ref().unwrap();
        assert_eq!(summary.stop_reason, StopReason::Error);
        assert!(
            summary
                .error
                .as_deref()
                .unwrap()
                .contains("without a result")
        );
    }

    fn strings(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn server_secrets_include_their_encoded_forms() {
        let raw = r#"srv/k+y?"é"~>>?"#;
        let found = secret_values(&strings(&[("token", raw)])).unwrap();
        for form in [
            raw,
            "c3J2L2sreT8iw6kifj4+Pw",
            "c3J2L2sreT8iw6kifj4-Pw",
            "7372762f6b2b793f22c3a9227e3e3e3f",
            "srv%2Fk%2By%3F%22%C3%A9%22~%3E%3E%3F",
            r#"srv/k+y?\"é\"~>>?"#,
        ] {
            assert!(found.iter().any(|f| f == form), "{form} missing: {found:?}");
        }
        let unique: std::collections::BTreeSet<&String> = found.iter().collect();
        assert_eq!(unique.len(), found.len(), "{found:?}");
    }

    #[test]
    fn numeric_looking_strings_are_secrets_and_empty_ones_are_skipped() {
        let found = secret_values(&strings(&[("key", "12345678901"), ("blank", "")])).unwrap();
        assert!(found.contains(&"12345678901".to_string()), "{found:?}");
        assert!(!found.contains(&String::new()));
    }

    #[test]
    fn short_server_secrets_are_refused_by_name_without_their_value() {
        for (key, value) in [("region", "result"), ("seat.a", "NaN"), ("flag", "true")] {
            let err = secret_values(&strings(&[(key, value)])).unwrap_err();
            assert!(err.contains(key), "{err}");
            assert!(err.contains("[vars]"), "{err}");
            assert!(!err.contains(value), "{err}");
        }
    }

    #[test]
    fn run_ids_are_regenerated_until_unused() {
        let dir = tempfile::tempdir().unwrap();
        let taken = dir.path().join("taken");
        std::fs::create_dir_all(&taken).unwrap();
        let mut candidates = vec![
            dir.path().join("fresh"),
            dir.path().join("in-memory"),
            taken.clone(),
        ];
        let entries: BTreeMap<String, ()> = [("in-memory".to_string(), ())].into();
        let picked = unique_run_dir(|| candidates.pop().unwrap(), |id| entries.contains_key(id));
        assert_eq!(picked.unwrap(), dir.path().join("fresh"));
        let picked = unique_run_dir(|| taken.clone(), |_| false);
        assert!(picked.is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn no_run_starts_after_shutdown_begins() {
        let dir = tempfile::tempdir().unwrap();
        let books = dir.path().join("books");
        let work = dir.path().join("work");
        std::fs::create_dir_all(&books).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(
            books.join("quick.toml"),
            "schema = \"hive.playbook/1\"\nname = \"quick\"\n[defaults]\ncommand = [\"/usr/bin/false\"]\n\
             [[seats]]\nname = \"a\"\nrole = \"r\"\n[prompts]\np = \"hi\"\n\
             [[phases]]\nkind = \"prompt\"\nseat = \"a\"\nprompt = \"p\"\n",
        )
        .unwrap();
        let runs = Arc::new(
            Runs::open(ServeConfig {
                playbooks: vec![books],
                out: dir.path().join("runs"),
                workspace_root: None,
                max_concurrent: 10_000,
                var_files: Vec::new(),
            })
            .unwrap(),
        );
        let racer = runs.clone();
        let workspace = work.canonicalize().unwrap().display().to_string();
        let spawner = tokio::task::spawn_blocking(move || {
            let mut started = 0;
            for _ in 0..400 {
                if racer
                    .start("quick", &workspace, None, BTreeMap::new())
                    .is_ok()
                {
                    started += 1;
                }
            }
            started
        });
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        runs.shutdown(CancellationToken::new()).await;
        let started = spawner.await.unwrap();
        assert!(started < 400, "shutdown refused later starts");
        assert!(
            lock(&runs.tasks).is_empty(),
            "a run was registered after shutdown drained"
        );
        assert_eq!(runs.running(), 0);
    }
}
