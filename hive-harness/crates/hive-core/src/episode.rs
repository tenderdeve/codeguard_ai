//! Runs a playbook: opens the seats, plays each phase in order, and writes
//! the run directory.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use futures::FutureExt;
use futures::stream::{self, StreamExt};
use hive_acp::{AcpError, PermissionPolicy, Seat, SeatConfig, SessionOptions, TurnResult};
use hive_room::{Room, RoomServer};
use serde::Serialize;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::accounting;
use crate::checkpoint::{
    self, CHECKPOINT_SCHEMA, Checkpoint, PlaybookStamp, SavedLedger, SavedReport, SavedSeat,
};
use crate::history;
use crate::jsonscan;
use crate::ledger::{self, CheckSpec, LedgerSpec};
use crate::playbook::{
    CardMode, Permission, PhaseSpec, Playbook, ResolvedSeat, Select, deep_merge,
};
use crate::telemetry::{GIT_REV, RUN_SCHEMA, Telemetry, rfc3339};
use crate::template::Context;
use crate::verify::Verifiers;

const REPLY_PREVIEW: usize = 160;
/// The name every seat's room MCP server is registered under.
const ROOM_SERVER: &str = "room";
const DEFAULT_INSTRUCTION: &str = "respond to what is new in the room";

#[derive(Debug, Clone)]
pub struct RunOptions {
    /// Working directory every seat's session starts in.
    pub workspace: PathBuf,
    /// Where the run's files go; created if missing.
    pub run_dir: PathBuf,
    /// Replaces the playbook's `brief` when set.
    pub brief: Option<String>,
    /// Added to (and overriding) the playbook's `[vars]`.
    pub vars: BTreeMap<String, Value>,
    /// Values redacted from every run file and from the run's error, wherever
    /// they appear, besides the run-time values rendered into `mcp`/`env`.
    pub secrets: Vec<String>,
    /// Echo each event to stderr.
    pub echo: bool,
    /// Once cancelled, seats still closing are killed at once instead of
    /// getting `kill_grace` to exit.
    pub force: CancellationToken,
}

/// How [`resume`] and [`replay`] run: the workspace and brief come from the
/// checkpoint.
#[derive(Debug, Clone, Default)]
pub struct ResumeOptions {
    /// Added to (and overriding) the playbook's `[vars]`.
    pub vars: BTreeMap<String, Value>,
    /// Values redacted from every run file, as in [`RunOptions::secrets`].
    pub secrets: Vec<String>,
    pub echo: bool,
    pub force: CancellationToken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StopReason {
    Running,
    Completed,
    Interrupted,
    Error,
}

#[derive(Debug, Clone)]
pub struct RunSummary {
    pub run_dir: PathBuf,
    pub stop_reason: StopReason,
    pub error: Option<String>,
    pub report: Option<PathBuf>,
}

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("run directory {path} is not empty; pick another")]
    NotEmpty { path: PathBuf },
    #[error("cannot set up run directory {path}: {source}")]
    Setup {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("run directory {path} is in use by another run, resume or replay")]
    Locked { path: PathBuf },
    #[error("cannot resume {path}: {reason}")]
    Resume { path: PathBuf, reason: String },
    #[error("cannot replay {path}: {reason}")]
    Replay { path: PathBuf, reason: String },
}

#[derive(Debug, Clone, Default, Serialize)]
struct SeatStats {
    role: String,
    agent: String,
    model: Option<String>,
    pid: Option<i32>,
    turns: u32,
    timeouts: u32,
    wrap_ups: u32,
    errors: u32,
    refusal_retries: u32,
    cost_usd: f64,
    alive: bool,
    /// Cost from sessions before a resume.
    #[serde(skip)]
    cost_base: f64,
}

struct Slot {
    seat: ResolvedSeat,
    token: String,
    conn: tokio::sync::Mutex<Option<Seat>>,
    /// A card still to be prepended to the seat's next prompt.
    card: Mutex<Option<String>>,
    cursor: AtomicU64,
    stats: Mutex<SeatStats>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn panic_text(panic: &Box<dyn std::any::Any + Send>) -> String {
    panic
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_else(|| "unknown".into())
}

/// Seconds as a duration; never panics. Negative and NaN become zero,
/// anything past a week (including infinity) becomes a week.
fn secs(value: f64) -> Duration {
    let cap = Duration::from_secs_f64(crate::validate::MAX_SECONDS);
    if value.is_nan() || value <= 0.0 {
        return Duration::ZERO;
    }
    Duration::try_from_secs_f64(value).map_or(cap, |d| d.min(cap))
}

fn preview(text: &str) -> String {
    text.chars().take(REPLY_PREVIEW).collect()
}

/// True when the seat cannot take another turn.
fn fatal(err: &AcpError) -> bool {
    matches!(
        err,
        AcpError::Exited { .. }
            | AcpError::Timeout {
                cancelled: false,
                ..
            }
    )
}

#[derive(Debug, Default)]
struct Turn {
    text: String,
    /// The turn timed out or the seat died.
    lost: bool,
}

/// What became of a template seat's row.
#[derive(Debug, Default)]
struct ItemState {
    lost: bool,
    reruns: u32,
}

/// The current ledger: its spec, its entries and the file it is kept in.
#[derive(Debug, Clone)]
struct LedgerState {
    spec: LedgerSpec,
    entries: Vec<Value>,
    file: String,
    /// Index of the ledger phase that made it.
    phase: usize,
}

enum Mode {
    Resume,
    Replay {
        source: PathBuf,
        from: String,
        copies: Vec<Checkpoint>,
        warnings: Vec<String>,
    },
}

/// Where a resumed or replayed run picks up.
struct Restore {
    cp: Checkpoint,
    mode: Mode,
}

struct Episode<'a> {
    pb: &'a Playbook,
    verifiers: Verifiers,
    opts: RunOptions,
    dir: PathBuf,
    room: Arc<Room>,
    room_url: String,
    slots: BTreeMap<String, Slot>,
    tel: Telemetry,
    vars: Mutex<BTreeMap<String, Value>>,
    ledger: Mutex<Option<LedgerState>>,
    report: Mutex<Option<(String, PathBuf, String)>>,
    /// Template seats by name.
    items: Mutex<BTreeMap<String, ItemState>>,
    /// Variables whose values are secrets once rendered into `mcp`/`env`.
    secret_roots: BTreeSet<String>,
    /// The variables before any phase ran; checkpoints keep what differs.
    initial: BTreeMap<String, Value>,
    salt: String,
    var_hashes: BTreeMap<String, String>,
    /// Index of the first phase to play.
    start_at: usize,
    /// Set when the run continues an earlier one: seats get their stored
    /// session back or a catch-up prompt.
    restored: bool,
    sessions: BTreeMap<String, String>,
    resumes: u32,
    replayed_from: Option<Value>,
}

/// The vars a run gets at run time (bound into the playbook or passed in
/// `opts`), by name.
fn runtime_vars(pb: &Playbook, extra: &BTreeMap<String, Value>) -> BTreeMap<String, Value> {
    pb.bound
        .iter()
        .chain(extra.keys())
        .filter_map(|k| {
            extra
                .get(k)
                .or_else(|| pb.vars.get(k))
                .map(|v| (k.clone(), v.clone()))
        })
        .collect()
}

/// A plain file name for a run file named in a checkpoint.
fn plain_name(name: &str) -> Result<&str, String> {
    let ok = !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\']);
    ok.then_some(name)
        .ok_or_else(|| format!("checkpoint names a file outside the run directory: {name:?}"))
}

/// Continues the run in `run_dir` from its last checkpoint: the phase that
/// was running when it stopped starts again from scratch. The playbook must
/// be the one the run started with and every run-time var must be supplied
/// again with the same value.
pub async fn resume(
    pb: &Playbook,
    run_dir: &Path,
    opts: ResumeOptions,
    stop: CancellationToken,
) -> Result<RunSummary, RunError> {
    let cp = resumable(pb, run_dir, &opts.vars)?;
    let options = RunOptions {
        workspace: cp.workspace.clone(),
        run_dir: run_dir.to_path_buf(),
        brief: Some(cp.brief.clone()),
        vars: opts.vars,
        secrets: opts.secrets,
        echo: opts.echo,
        force: opts.force,
    };
    let restore = Restore {
        cp,
        mode: Mode::Resume,
    };
    start(pb, options, stop, Some(restore)).await
}

/// The checkpoint [`resume`] would continue `run_dir` from with `pb` and
/// `vars` (on top of the vars bound into `pb`), or why it refuses.
pub fn resumable(
    pb: &Playbook,
    run_dir: &Path,
    vars: &BTreeMap<String, Value>,
) -> Result<Checkpoint, RunError> {
    let refuse = |reason: String| RunError::Resume {
        path: run_dir.to_path_buf(),
        reason,
    };
    let cp = checkpoint::latest(run_dir).ok_or_else(|| {
        refuse("no checkpoint under state/ (the run never started a phase)".into())
    })?;
    if cp.playbook.sha256 != pb.sha256 {
        return Err(refuse(format!(
            "the playbook changed since the run started (sha256 {} then, {} now)",
            short(&cp.playbook.sha256),
            short(&pb.sha256)
        )));
    }
    if cp.done >= pb.phases.len() {
        return Err(refuse("every phase has already finished".into()));
    }
    let problems = checkpoint::var_problems(&cp, &runtime_vars(pb, vars), false);
    if !problems.is_empty() {
        return Err(refuse(problems.join("; ")));
    }
    Ok(cp)
}

/// Starts a new run in `run_dir` that reuses everything `source` did before
/// phase `from` and plays the rest with `pb`. The phases before `from` must
/// match the source run's by id and kind.
pub async fn replay(
    pb: &Playbook,
    source: &Path,
    from: &str,
    run_dir: PathBuf,
    opts: ResumeOptions,
    stop: CancellationToken,
) -> Result<RunSummary, RunError> {
    let ReplayPlan {
        cp,
        copies,
        warnings,
    } = replay_plan(pb, source, from, &opts.vars)?;
    let options = RunOptions {
        workspace: cp.workspace.clone(),
        run_dir,
        brief: Some(cp.brief.clone()),
        vars: opts.vars,
        secrets: opts.secrets,
        echo: opts.echo,
        force: opts.force,
    };
    let restore = Restore {
        cp,
        mode: Mode::Replay {
            source: source.to_path_buf(),
            from: from.to_string(),
            copies,
            warnings,
        },
    };
    start(pb, options, stop, Some(restore)).await
}

/// Why [`replay`] would refuse, or its warnings: earlier phases whose
/// settings or prompts changed.
pub fn replayable(
    pb: &Playbook,
    source: &Path,
    from: &str,
    vars: &BTreeMap<String, Value>,
) -> Result<Vec<String>, RunError> {
    replay_plan(pb, source, from, vars).map(|plan| plan.warnings)
}

struct ReplayPlan {
    cp: Checkpoint,
    copies: Vec<Checkpoint>,
    warnings: Vec<String>,
}

fn replay_plan(
    pb: &Playbook,
    source: &Path,
    from: &str,
    vars: &BTreeMap<String, Value>,
) -> Result<ReplayPlan, RunError> {
    let refuse = |reason: String| RunError::Replay {
        path: source.to_path_buf(),
        reason,
    };
    let index = (0..pb.phases.len())
        .find(|&i| pb.phase_id(i) == from)
        .ok_or_else(|| refuse(format!("the new playbook has no phase {from:?}")))?;
    let all = checkpoint::all(source);
    let cp = all.get(&index).cloned().ok_or_else(|| {
        refuse(format!(
            "the run has no checkpoint before phase {from:?}: it did not finish the phases before it"
        ))
    })?;
    let (mut problems, warnings) = checkpoint::replay_check(&cp.playbook, pb, index);
    problems.extend(checkpoint::var_problems(&cp, &runtime_vars(pb, vars), true));
    if !problems.is_empty() {
        return Err(refuse(problems.join("; ")));
    }
    let copies = all.range(..=index).map(|(_, c)| c.clone()).collect();
    Ok(ReplayPlan {
        cp,
        copies,
        warnings,
    })
}

fn short(hash: &str) -> &str {
    hash.get(..12).unwrap_or(hash)
}

/// Runs `playbook` to completion, until `stop` is cancelled, or until a
/// phase fails. Seats are always closed and `run.json` always written.
pub async fn run(
    pb: &Playbook,
    opts: RunOptions,
    stop: CancellationToken,
) -> Result<RunSummary, RunError> {
    start(pb, opts, stop, None).await
}

async fn start(
    pb: &Playbook,
    opts: RunOptions,
    stop: CancellationToken,
    restore: Option<Restore>,
) -> Result<RunSummary, RunError> {
    let dir = opts.run_dir.clone();
    let setup = |source| RunError::Setup {
        path: dir.clone(),
        source,
    };
    let resuming = matches!(
        &restore,
        Some(Restore {
            mode: Mode::Resume,
            ..
        })
    );
    let used = std::fs::read_dir(&dir).is_ok_and(|mut entries| entries.next().is_some());
    if used && !resuming {
        return Err(RunError::NotEmpty { path: dir });
    }
    let saved = restore.as_ref().map(|r| &r.cp);
    let ledger = match saved.and_then(|cp| cp.ledger.as_ref()) {
        Some(l) => {
            let bad = |reason: String| RunError::Resume {
                path: dir.clone(),
                reason,
            };
            let spec = pb
                .phases
                .get(l.phase)
                .filter(|p| p.kind == "ledger")
                .ok_or_else(|| bad(format!("phase {} is not a ledger phase", l.phase + 1)))?;
            plain_name(&l.file).map_err(bad)?;
            Some(LedgerState {
                spec: LedgerSpec::from_phase(spec),
                entries: l.entries.clone(),
                file: l.file.clone(),
                phase: l.phase,
            })
        }
        None => None,
    };
    if let Some(r) = saved.and_then(|cp| cp.report.as_ref()) {
        plain_name(&r.file).map_err(|reason| RunError::Resume {
            path: dir.clone(),
            reason,
        })?;
    }
    create_private_dir(&dir).map_err(setup)?;
    let Some(_run_lock) = checkpoint::lock_run(&dir).map_err(setup)? else {
        return Err(RunError::Locked { path: dir });
    };
    let room = match saved {
        None => Room::new(dir.join("room.jsonl")),
        Some(cp) => {
            let log = dir.join("room.jsonl");
            if resuming && log.exists() {
                let kept = (1..)
                    .map(|n| dir.join(format!("room.pre-resume-{n}.jsonl")))
                    .find(|p| !p.exists())
                    .unwrap_or_default();
                std::fs::rename(&log, kept).map_err(setup)?;
            }
            Room::restore(log, cp.room.clone())
        }
    };
    let room = Arc::new(room.map_err(setup)?);
    let server = RoomServer::bind(room.clone(), 0).await.map_err(setup)?;
    let tel = Telemetry::open(&dir, opts.echo).map_err(setup)?;
    if let Some(cp) = saved {
        tel.restore_timeline(cp.timeline.clone());
    }
    room.set_redactor(Arc::new(tel.json_redactor()));
    let verifiers = pb.rules.verifiers(Some(&opts.workspace));
    let check = verifiers.clone();
    room.set_rules(hive_room::Rules {
        pile_on: pb.rules.pile_on,
        max_objections_per_target: pb.rules.max_objections_per_target,
        check: Some(Arc::new(move |body: &str| check.check(body))),
        require_target: pb.rules.concession_needs_evidence,
    });
    let mut slots = BTreeMap::new();
    for spec in &pb.seats {
        let Some(seat) = pb.resolve_seat(&spec.name) else {
            continue;
        };
        let before = saved.and_then(|cp| cp.seats.get(&spec.name));
        let stats = SeatStats {
            role: seat.role.clone(),
            agent: seat.launch.label(),
            model: seat.model.clone(),
            turns: before.map_or(0, |b| b.turns),
            timeouts: before.map_or(0, |b| b.timeouts),
            wrap_ups: before.map_or(0, |b| b.wrap_ups),
            errors: before.map_or(0, |b| b.errors),
            refusal_retries: before.map_or(0, |b| b.refusal_retries),
            cost_usd: before.map_or(0.0, |b| b.cost_usd),
            cost_base: before.map_or(0.0, |b| b.cost_usd),
            ..Default::default()
        };
        slots.insert(
            spec.name.clone(),
            Slot {
                token: room.add_seat(&spec.name),
                seat,
                conn: tokio::sync::Mutex::new(None),
                card: Mutex::new(None),
                cursor: AtomicU64::new(before.map_or(0, |b| b.cursor)),
                stats: Mutex::new(stats),
            },
        );
    }
    let brief = opts.brief.clone().unwrap_or_else(|| pb.brief.clone());
    let mut vars: BTreeMap<String, Value> = pb
        .vars
        .iter()
        .chain(&opts.vars)
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    vars.insert("brief".into(), Value::String(brief.clone()));
    vars.insert(
        "workspace".into(),
        Value::String(opts.workspace.display().to_string()),
    );
    vars.insert("playbook".into(), Value::String(pb.name.clone()));
    vars.insert("roster".into(), pb.roster());
    let secret_roots: BTreeSet<String> = pb.bound.iter().chain(opts.vars.keys()).cloned().collect();
    tel.add_secrets(&pb.launch_secrets_with(&vars, &secret_roots));
    tel.add_secrets(&opts.secrets);
    let initial = vars.clone();
    let salt = saved.map_or_else(checkpoint::new_salt, |cp| cp.salt.clone());
    let var_hashes = checkpoint::hash_vars(&salt, &runtime_vars(pb, &opts.vars));
    let mut report = None;
    if let Some(cp) = saved {
        vars.extend(cp.outputs.clone());
        if let Some(state) = &ledger {
            let text = serde_json::to_string_pretty(&state.entries).unwrap_or_default();
            std::fs::write(dir.join(&state.file), text).map_err(setup)?;
        }
        if let Some(r) = &cp.report {
            let path = dir.join(&r.file);
            std::fs::write(&path, &r.text).map_err(setup)?;
            report = Some((r.seat.clone(), path, r.text.clone()));
        }
    }
    let (resumes, replayed_from) = match &restore {
        Some(Restore {
            cp,
            mode: Mode::Resume,
        }) => (cp.resumes + 1, cp.replayed_from.clone()),
        Some(Restore {
            mode: Mode::Replay { source, from, .. },
            ..
        }) => (0, Some(json!({"run": source, "phase": from}))),
        None => (0, None),
    };
    let sessions = match &restore {
        Some(Restore {
            cp,
            mode: Mode::Resume,
        }) => cp
            .seats
            .iter()
            .filter_map(|(name, s)| s.session_id.clone().map(|id| (name.clone(), id)))
            .collect(),
        _ => BTreeMap::new(),
    };
    let episode = Episode {
        pb,
        verifiers,
        dir: dir.clone(),
        room_url: server.url(),
        room,
        slots,
        tel,
        vars: Mutex::new(vars),
        ledger: Mutex::new(ledger),
        report: Mutex::new(report),
        items: Mutex::new(BTreeMap::new()),
        secret_roots,
        initial,
        salt,
        var_hashes,
        start_at: saved.map_or(0, |cp| cp.done),
        restored: saved.is_some(),
        sessions,
        resumes,
        replayed_from,
        opts,
    };
    episode.write_run_json(StopReason::Running, None, None);
    episode.tel.event(
        "",
        None,
        "run_start",
        json!({"playbook": pb.name, "dir": dir}),
    );
    match &restore {
        None => {
            if !brief.trim().is_empty() {
                let _ = episode.room.append("conductor", "brief", &brief, &[], &[]);
            }
        }
        Some(Restore {
            cp,
            mode: Mode::Resume,
        }) => episode.tel.event(
            "",
            None,
            "resumed",
            json!({"done": cp.done, "next": pb.phase_id(cp.done), "resumes": episode.resumes}),
        ),
        Some(Restore {
            mode:
                Mode::Replay {
                    source,
                    from,
                    copies,
                    warnings,
                },
            ..
        }) => {
            for copy in copies {
                let mut copy = copy.clone();
                copy.playbook = PlaybookStamp::of(pb);
                copy.vars = episode.var_hashes.clone();
                copy.replayed_from = episode.replayed_from.clone();
                episode.save_checkpoint(&copy);
            }
            episode.tel.event(
                "",
                None,
                "replayed",
                json!({"source": source, "from": from, "copied": copies.len()}),
            );
            for warning in warnings {
                episode
                    .tel
                    .event("", None, "warning", json!({"reason": warning}));
            }
            if let Some(state) = lock(&episode.ledger).as_ref() {
                episode.tel.event(
                    "",
                    None,
                    "ledger",
                    json!({"entries": state.entries.len(), "file": state.file, "restored": true}),
                );
            }
        }
    }

    let outcome = tokio::select! {
        biased;
        _ = stop.cancelled() => Err((StopReason::Interrupted, None)),
        result = AssertUnwindSafe(episode.play()).catch_unwind() => match result {
            Ok(result) => result.map_err(|e| (StopReason::Error, Some(e))),
            Err(panic) => Err((StopReason::Error, Some(format!("panic: {}", panic_text(&panic))))),
        },
    };
    let (reason, error) = match outcome {
        Ok(()) => (StopReason::Completed, None),
        Err((reason, error)) => (reason, error.map(|e| episode.tel.redact(&e))),
    };
    if reason == StopReason::Interrupted {
        episode.tel.event("", None, "interrupted", Value::Null);
        episode.tel.close_open("interrupted");
    } else {
        episode.tel.close_open("error");
    }
    episode.close_all().await;
    server.shutdown().await;
    let ended = SystemTime::now();
    episode.write_run_json(reason, error.clone(), Some(ended));
    episode.tel.event(
        "",
        None,
        "run_end",
        json!({"stop_reason": reason, "error": error}),
    );
    let report = lock(&episode.report)
        .as_ref()
        .map(|(_, path, _)| path.clone());
    Ok(RunSummary {
        run_dir: dir,
        stop_reason: reason,
        error,
        report,
    })
}

impl Episode<'_> {
    async fn play(&self) -> Result<(), String> {
        if !self.restored {
            self.checkpoint(0).await;
        }
        self.open_all().await?;
        for i in self.start_at..self.pb.phases.len() {
            let phase = &self.pb.phases[i];
            let id = self.pb.phase_id(i);
            lock(&self.vars).insert("phase".into(), Value::String(id.clone()));
            self.room.set_phase(Some(&id));
            self.tel.phase_start(&id, &phase.kind);
            self.write_run_json(StopReason::Running, None, None);
            let outcome = match phase.kind.as_str() {
                "prompt" => self.prompt_phase(&id, phase).await,
                "blind" => self.blind_phase(&id, phase).await,
                "round" => self.round_phase(&id, phase).await,
                "discuss" => self.discuss_phase(&id, phase).await,
                "ledger" => self.ledger_phase(&id, phase).await,
                "report" => self.report_phase(&id, phase).await,
                "check" => self.check_phase(&id, phase).await,
                "appeal" => self.appeal_phase(&id, phase).await,
                "falsify" => self.falsify_phase(&id, phase).await,
                "judge" => self.judge_phase(&id, phase).await,
                other => Err(format!("unknown phase kind {other:?}")),
            };
            match outcome {
                Ok(note) => {
                    self.tel.phase_end(&id, note);
                    self.checkpoint(i + 1).await;
                }
                Err(err) => {
                    self.tel.phase_end(&id, "error");
                    return Err(format!("phase {id}: {err}"));
                }
            }
        }
        Ok(())
    }

    // ---- seats ----

    async fn open_all(&self) -> Result<(), String> {
        let results =
            futures::future::join_all(self.slots.values().map(|slot| self.open(slot, true))).await;
        let failed: Vec<String> = results.into_iter().filter_map(Result::err).collect();
        if failed.is_empty() {
            Ok(())
        } else {
            Err(failed.join("; "))
        }
    }

    /// Starts the seat's agent and session; with `load`, a resumed run's
    /// stored session is loaded when the agent can.
    async fn open(&self, slot: &Slot, load: bool) -> Result<(), String> {
        let mut launch = slot.seat.clone();
        let roots = launch.launch_roots(&self.secret_roots);
        let secrets = launch.render_launch(&self.seat_ctx(&launch.name, &[], None), &roots);
        self.tel.add_secrets(&secrets);
        let s = &launch;
        let run = &self.pb.defaults.run;
        let mut config = SeatConfig::new(&s.name, s.launch.argv(), &self.dir);
        config.env = s.env.clone();
        config.secrets = self.tel.secret_values();
        config.cancel_grace = secs(run.cancel_grace.unwrap_or(30.0));
        config.kill_grace = secs(run.kill_grace.unwrap_or(10.0));
        config.startup_timeout = secs(run.startup_timeout.unwrap_or(120.0));
        config.permission = match s.permission {
            Permission::Allow => PermissionPolicy::AllowOnce,
            Permission::Reject => PermissionPolicy::Reject,
            Permission::Workspace => PermissionPolicy::Workspace {
                root: self.opts.workspace.clone(),
                allowed_tools: hive_room::tools()
                    .iter()
                    .map(|t| format!("mcp__{ROOM_SERVER}__{}", t.name))
                    .collect(),
            },
        };
        let mut mcp = vec![json!({
            "type": "http",
            "name": ROOM_SERVER,
            "url": self.room_url,
            "headers": [{"name": "Authorization", "value": format!("Bearer {}", slot.token)}],
        })];
        mcp.extend(s.mcp.iter().cloned());
        let mut meta = match &s.meta {
            Some(Value::Object(m)) => m.clone(),
            _ => Map::new(),
        };
        let mut prompt_card = None;
        if let Some(text) = s.card_text() {
            let text = text.map_err(|e| format!("{}: cannot read card: {e}", s.name))?;
            match s.card_mode {
                CardMode::Prompt => prompt_card = Some(text),
                CardMode::System => {
                    let existing = meta
                        .get("systemPrompt")
                        .and_then(|p| p.get("append"))
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    let append = match existing {
                        Some(before) => format!("{before}\n\n{text}"),
                        None => text,
                    };
                    let mut card_meta = Map::new();
                    card_meta.insert("systemPrompt".into(), json!({"append": append}));
                    deep_merge(&mut meta, card_meta);
                }
            }
        }
        let options = SessionOptions {
            cwd: self.opts.workspace.clone(),
            mcp_servers: mcp,
            model_hint: None,
            meta: (!meta.is_empty()).then_some(Value::Object(meta)),
        };
        let mut seat = Seat::spawn(config).await.map_err(|e| e.to_string())?;
        let mut loaded = false;
        if let Some(id) = self.sessions.get(&s.name).filter(|_| load)
            && seat.can_load_session()
        {
            match seat.load_session(id, options.clone()).await {
                Ok(()) => loaded = true,
                Err(err) => self.tel.event(
                    "",
                    Some(&s.name),
                    "session_load_failed",
                    json!({"error": err.to_string()}),
                ),
            }
        }
        if loaded {
            prompt_card = None;
        } else {
            seat.new_session(options).await.map_err(|e| e.to_string())?;
        }
        if self.restored {
            let catch_up = self.catch_up(loaded);
            self.tel.event(
                "",
                Some(&s.name),
                "catch_up",
                json!({"chars": catch_up.chars().count(), "session": if loaded { "loaded" } else { "new" }}),
            );
            prompt_card = Some(match prompt_card {
                Some(card) => format!("{card}\n\n---\n\n{catch_up}"),
                None => catch_up,
            });
        }
        *lock(&slot.card) = prompt_card;
        if let Some(model) = &s.model
            && let Err(err) = seat.switch_model(model).await
        {
            let mut fields = json!({"wanted": model, "error": err.to_string()});
            if let Some(fallback) = &s.fallback_model {
                let result = seat.switch_model(fallback).await;
                fields["fallback"] = json!(fallback);
                fields["fallback_ok"] = json!(result.is_ok());
                if let Err(err) = result {
                    fields["fallback_error"] = json!(err.to_string());
                }
            }
            self.tel
                .event("", Some(&s.name), "model_switch_failed", fields);
        }
        {
            let mut stats = lock(&slot.stats);
            stats.pid = Some(seat.pid());
            stats.alive = true;
            if let Some(model) = seat.model() {
                stats.model = Some(model.to_string());
            }
        }
        let mut fields = json!({"role": s.role, "agent": s.launch.label(), "model": seat.model(), "pid": seat.pid()});
        if self.restored {
            fields["session"] = json!(if loaded { "loaded" } else { "new" });
        }
        self.tel.event("", Some(&s.name), "seat_open", fields);
        *slot.conn.lock().await = Some(seat);
        Ok(())
    }

    async fn close_all(&self) {
        let closing = self.slots.iter().map(|(name, slot)| async move {
            let seat = slot.conn.lock().await.take();
            if let Some(seat) = seat {
                {
                    let mut stats = lock(&slot.stats);
                    stats.cost_usd = stats.cost_base + seat.cost();
                }
                seat.cancel().await;
                seat.close().await;
                lock(&slot.stats).alive = false;
                self.tel.event("", Some(name), "seat_closed", Value::Null);
            }
        });
        tokio::select! {
            _ = futures::future::join_all(closing) => {}
            _ = self.opts.force.cancelled() => {
                self.tel.event("", None, "forced", Value::Null);
            }
        }
        for slot in self.slots.values() {
            if let Ok(mut conn) = slot.conn.try_lock() {
                conn.take();
            }
            lock(&slot.stats).alive = false;
        }
    }

    // ---- turns ----

    fn slot(&self, name: &str) -> &Slot {
        &self.slots[name]
    }

    /// False once a seat has been lost or closed.
    fn alive(&self, name: &str) -> bool {
        lock(&self.slot(name).stats).alive
    }

    /// One turn for `name`. Never fails: a timeout gets one wrap-up prompt,
    /// errors are recorded, and a dead seat answers with empty text.
    async fn turn(&self, phase: &str, name: &str, text: &str) -> Turn {
        let slot = self.slot(name);
        let mut guard = slot.conn.lock().await;
        let Some(seat) = guard.as_mut() else {
            self.tel.event(
                phase,
                Some(name),
                "turn_skipped",
                json!({"reason": "seat is not running"}),
            );
            return Turn::default();
        };
        let mut text = text.to_string();
        if let Some(card) = lock(&slot.card).take() {
            text = format!("{card}\n\n---\n\n{text}");
        }
        let started = Instant::now();
        let before = self.room.len();
        let timeout = secs(slot.seat.turn_timeout);
        let mut result = seat.prompt(&text, timeout).await;

        if let (Ok(r), Some(fallback)) = (&result, &slot.seat.fallback_model)
            && r.stop_reason == "refusal"
            && !seat
                .model()
                .is_some_and(|m| m.to_lowercase().contains(&fallback.to_lowercase()))
        {
            self.tel.event(
                phase,
                Some(name),
                "refusal",
                json!({"model": seat.model(), "retry": fallback}),
            );
            match seat.switch_model(fallback).await {
                Ok(()) => {
                    lock(&slot.stats).refusal_retries += 1;
                    lock(&slot.stats).model = seat.model().map(str::to_string);
                    result = seat.prompt(&text, timeout).await;
                }
                Err(err) => self.tel.event(
                    phase,
                    Some(name),
                    "model_switch_failed",
                    json!({"wanted": fallback, "error": err.to_string()}),
                ),
            }
        }

        let mut dead = false;
        let mut timed_out = false;
        let outcome: Option<TurnResult> = match result {
            Ok(r) => Some(r),
            Err(AcpError::Timeout {
                cancelled, partial, ..
            }) => {
                timed_out = true;
                lock(&slot.stats).timeouts += 1;
                self.tel.event(
                    phase,
                    Some(name),
                    "turn_timeout",
                    json!({"seconds": timeout.as_secs_f64(), "cancelled": cancelled, "partial": preview(&partial.text)}),
                );
                if cancelled {
                    let wrap = self.pb.wrap_up().render(&self.seat_ctx(name, &[], None));
                    match seat.prompt(&wrap, secs(slot.seat.wrap_up_timeout)).await {
                        Ok(r) => {
                            lock(&slot.stats).wrap_ups += 1;
                            self.tel.event(
                                phase,
                                Some(name),
                                "wrap_up",
                                json!({"stop": r.stop_reason, "reply": preview(&r.text)}),
                            );
                            let text = if r.text.is_empty() {
                                partial.text
                            } else {
                                r.text
                            };
                            Some(TurnResult { text, ..r })
                        }
                        Err(err) => {
                            dead = fatal(&err);
                            self.tel.event(
                                phase,
                                Some(name),
                                "wrap_up_failed",
                                json!({"error": err.to_string(), "seat_lost": dead}),
                            );
                            Some(partial)
                        }
                    }
                } else {
                    dead = true;
                    self.tel.event(
                        phase,
                        Some(name),
                        "seat_lost",
                        json!({"reason": "ignored session/cancel; process group killed"}),
                    );
                    Some(partial)
                }
            }
            Err(err) => {
                lock(&slot.stats).errors += 1;
                dead = fatal(&err);
                self.tel.event(
                    phase,
                    Some(name),
                    "turn_error",
                    json!({"error": err.to_string(), "seat_lost": dead}),
                );
                None
            }
        };

        for decision in seat.take_permission_decisions() {
            let mut fields = json!({
                "tool": decision.tool,
                "paths": decision.paths,
                "decision": decision.decision,
            });
            if let Some(reason) = decision.reason {
                fields["reason"] = json!(reason);
            }
            self.tel.event(phase, Some(name), "permission", fields);
        }

        let posts: Vec<String> = self
            .room
            .events()
            .into_iter()
            .skip(before)
            .filter(|e| e.seat == name)
            .map(|e| {
                let to = if e.to.is_empty() {
                    "*".to_string()
                } else {
                    e.to.join(",")
                };
                format!("{}->{to}", e.kind)
            })
            .collect();
        let cost = seat.cost();
        {
            let mut stats = lock(&slot.stats);
            stats.turns += 1;
            stats.cost_usd = stats.cost_base + cost;
        }
        let (reply, stop, tools) = match &outcome {
            Some(r) => (r.text.clone(), r.stop_reason.clone(), r.tool_calls.len()),
            None => (String::new(), "error".to_string(), 0),
        };
        self.tel.event(
            phase,
            Some(name),
            "turn",
            json!({
                "seconds": (started.elapsed().as_secs_f64() * 10.0).round() / 10.0,
                "stop": stop,
                "tools": tools,
                "cost_usd": cost,
                "posts": posts,
                "reply": preview(&reply),
            }),
        );
        self.write_run_json(StopReason::Running, None, None);
        if dead {
            if let Some(seat) = guard.take() {
                seat.close().await;
            }
            lock(&slot.stats).alive = false;
            if slot.seat.item.is_some() {
                lock(&self.items).entry(name.to_string()).or_default().lost = true;
            }
        }
        // Where the room stood when the turn began: posts other seats made
        // while it ran stay unread.
        slot.cursor.store(before as u64, Ordering::SeqCst);
        Turn {
            text: reply,
            lost: dead || timed_out,
        }
    }

    /// `count` turns for `name` in a row, turn `i` sending `text(i)`. A
    /// template seat that times out or dies gets a fresh session and the
    /// same turns once more; lost again, its item is marked lost. Returns
    /// the replies of the last attempt.
    async fn seat_turns(
        &self,
        phase: &str,
        name: &str,
        count: usize,
        text: impl Fn(usize) -> String,
    ) -> Vec<String> {
        let item = self.slot(name).seat.item.is_some();
        loop {
            let mut replies = Vec::with_capacity(count);
            let mut lost = false;
            for i in 0..count {
                let turn = self.turn(phase, name, &text(i)).await;
                lost |= turn.lost;
                replies.push(turn.text);
                if item && lost {
                    break;
                }
            }
            if !(item && lost) {
                return replies;
            }
            let rerun_before = lock(&self.items).get(name).is_some_and(|s| s.reruns > 0);
            if rerun_before || !self.rerun(phase, name).await {
                self.item_lost(phase, name).await;
                return replies;
            }
        }
    }

    /// Replaces `name`'s agent with a fresh one; false when it cannot start.
    async fn rerun(&self, phase: &str, name: &str) -> bool {
        let slot = self.slot(name);
        if let Some(seat) = slot.conn.lock().await.take() {
            seat.cancel().await;
            seat.close().await;
        }
        {
            let mut stats = lock(&slot.stats);
            stats.cost_base = stats.cost_usd;
            stats.alive = false;
        }
        {
            let mut items = lock(&self.items);
            let state = items.entry(name.to_string()).or_default();
            state.lost = false;
            state.reruns += 1;
        }
        self.tel
            .event(phase, Some(name), "seat_rerun", self.item_fields(name));
        match self.open(slot, false).await {
            Ok(()) => true,
            Err(error) => {
                self.tel.event(
                    phase,
                    Some(name),
                    "seat_open_failed",
                    json!({"error": error}),
                );
                false
            }
        }
    }

    /// Marks `name`'s item lost and closes its seat, so later turns skip it.
    async fn item_lost(&self, phase: &str, name: &str) {
        let slot = self.slot(name);
        if let Some(seat) = slot.conn.lock().await.take() {
            seat.cancel().await;
            seat.close().await;
        }
        lock(&slot.stats).alive = false;
        lock(&self.items).entry(name.to_string()).or_default().lost = true;
        self.tel
            .event(phase, Some(name), "item_lost", self.item_fields(name));
        self.write_run_json(StopReason::Running, None, None);
    }

    fn item_fields(&self, name: &str) -> Value {
        match &self.slot(name).seat.item {
            Some(item) => json!({"from": item.from, "index": item.index, "key": item.key}),
            None => Value::Null,
        }
    }

    // ---- templates ----

    /// Globals, then the seat's built-ins and own variables, then `extra`.
    fn seat_ctx(&self, name: &str, peers: &[String], extra: Option<Map<String, Value>>) -> Context {
        let slot = self.slot(name);
        let mut seat_vars = slot.seat.var_layer();
        let model = lock(&slot.stats)
            .model
            .clone()
            .or_else(|| slot.seat.model.clone())
            .unwrap_or_default();
        let others: Vec<&str> = peers
            .iter()
            .filter(|p| *p != name)
            .map(String::as_str)
            .collect();
        let seats: Vec<String> = peers
            .iter()
            .map(|p| format!("{p} ({})", self.slot(p).seat.role))
            .collect();
        for (key, value) in [
            ("name", json!(name)),
            ("role", json!(slot.seat.role)),
            ("model", json!(model)),
            ("since", json!(slot.cursor.load(Ordering::SeqCst))),
            ("others", json!(others.join(", "))),
            ("seats", json!(seats.join(", "))),
        ] {
            seat_vars.insert(key.into(), value);
        }
        Context::new()
            .layer(lock(&self.vars).clone())
            .layer(seat_vars)
            .layer(extra.unwrap_or_default().into_iter().collect())
            .for_seat(name)
    }

    fn render(&self, prompt: &str, ctx: &Context) -> String {
        self.pb
            .template(prompt)
            .map(|t| t.render(ctx))
            .unwrap_or_default()
    }

    /// Runs `turns`, at most `width` at a time. Takes the futures already
    /// built so no closure is held across the await, which keeps the run
    /// future `Send`.
    async fn each<Fut>(&self, turns: Vec<Fut>, width: Option<usize>)
    where
        Fut: Future<Output = ()>,
    {
        let width = width.unwrap_or(turns.len()).max(1);
        stream::iter(turns)
            .buffer_unordered(width)
            .collect::<Vec<()>>()
            .await;
    }

    // ---- phases ----

    async fn prompt_phase(&self, id: &str, phase: &PhaseSpec) -> Result<&'static str, String> {
        let seats = &self.pb.select(phase);
        let prompt = phase.prompt.as_deref().unwrap_or_default();
        let turns = seats.iter().map(|name| async move {
            let reply = self
                .seat_turns(id, name, 1, |_| {
                    self.render(prompt, &self.seat_ctx(name, seats, None))
                })
                .await
                .pop()
                .unwrap_or_default();
            if let Some(kind) = &phase.post
                && !reply.trim().is_empty()
            {
                let _ = self.room.append(name, kind, &reply, &[], &[]);
            }
            if let Some(var) = &phase.capture {
                let value = match jsonscan::largest_object(&reply) {
                    Some(obj) => Value::Object(obj),
                    None => Value::String(reply.clone()),
                };
                self.tel.event(
                    id,
                    Some(name),
                    "capture",
                    json!({"var": var, "json": value.is_object()}),
                );
                lock(&self.vars).insert(var.clone(), value);
            }
        });
        self.each(turns.collect(), phase.width).await;
        Ok("ok")
    }

    async fn blind_phase(&self, id: &str, phase: &PhaseSpec) -> Result<&'static str, String> {
        let seats = self.pb.select(phase);
        let auto = match phase.reveal.as_deref() {
            Some(mode) => mode == "auto",
            None => phase.followups.is_empty(),
        };
        let blind: BTreeSet<String> = seats.iter().cloned().collect();
        self.room
            .start_blind(&blind, auto)
            .map_err(|e| format!("room: {e}"))?;
        let prompt = phase.prompt.as_deref().unwrap_or_default();
        let peers = &seats;
        let turns = peers.iter().map(|name| async move {
            let prompts: Vec<&str> = std::iter::once(prompt)
                .chain(phase.followups.iter().map(String::as_str))
                .collect();
            self.seat_turns(id, name, prompts.len(), |i| {
                self.render(prompts[i], &self.seat_ctx(name, peers, None))
            })
            .await;
        });
        self.each(turns.collect(), phase.width).await;
        self.room.reveal().map_err(|e| format!("room: {e}"))?;
        let posted = self.room.posted_seats();
        let silent: Vec<&String> = seats.iter().filter(|s| !posted.contains(*s)).collect();
        self.tel.event(
            id,
            None,
            "blind_done",
            json!({"posted": seats.iter().filter(|s| posted.contains(*s)).collect::<Vec<_>>(), "silent": silent}),
        );
        Ok("ok")
    }

    async fn round_phase(&self, id: &str, phase: &PhaseSpec) -> Result<&'static str, String> {
        let seats = self.pb.select(phase);
        if seats.len() < phase.min_seats.unwrap_or(1) {
            self.tel.event(
                id,
                None,
                "skipped",
                json!({"seats": seats.len(), "min_seats": phase.min_seats}),
            );
            return Ok("skipped");
        }
        let peers = &seats;
        let turns = peers.iter().map(|name| async move {
            let role = &self.slot(name).seat.role;
            let prompt = phase
                .role_prompts
                .get(role)
                .or(phase.prompt.as_ref())
                .map(String::as_str)
                .unwrap_or_default();
            self.seat_turns(id, name, 1, |_| {
                self.render(prompt, &self.seat_ctx(name, peers, None))
            })
            .await;
        });
        self.each(turns.collect(), phase.width).await;
        self.tel.event(
            id,
            None,
            "round_done",
            json!({"interaction": self.room.interaction(), "pending": self.room.pending_objections()}),
        );
        Ok("ok")
    }

    async fn discuss_phase(&self, id: &str, phase: &PhaseSpec) -> Result<&'static str, String> {
        let speakers = self.pb.select(phase);
        let host = phase.host.clone().unwrap_or_default();
        let max_ticks = phase.max_ticks.unwrap_or(8);
        let width = phase.width.unwrap_or(2);
        let force = phase.force_objections.unwrap_or(true);
        let host_prompt = phase.host_prompt.as_deref().unwrap_or_default();
        let mut strikes = 0;
        let mut next_fallback = 0usize;
        for tick in 1..=max_ticks {
            let pending: BTreeMap<String, Vec<u64>> = if force {
                self.room
                    .pending_objections()
                    .into_iter()
                    .filter(|(s, _)| speakers.contains(s) && self.alive(s))
                    .collect()
            } else {
                BTreeMap::new()
            };
            let mut extra = Map::new();
            extra.insert("tick".into(), json!(tick));
            extra.insert("max_ticks".into(), json!(max_ticks));
            extra.insert("width".into(), json!(width));
            let pending_text = if pending.is_empty() {
                "none".to_string()
            } else {
                json!(pending).to_string()
            };
            extra.insert("pending".into(), json!(pending_text));
            let mut peers = speakers.clone();
            peers.retain(|s| *s != host);
            let mut ctx = self.seat_ctx(&host, &peers, Some(extra));
            ctx = ctx.set(
                "seats",
                speakers
                    .iter()
                    .map(|p| format!("{p} ({})", self.slot(p).seat.role))
                    .collect::<Vec<_>>()
                    .join(", "),
            );
            let reply = self
                .turn(id, &host, &self.render(host_prompt, &ctx))
                .await
                .text;
            let decision = jsonscan::largest_object(&reply);
            let mut chosen: Vec<String> = match decision.as_ref().and_then(|d| d.get("next")) {
                Some(Value::Array(items)) => items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect(),
                Some(Value::String(one)) => vec![one.clone()],
                _ => Vec::new(),
            };
            chosen.retain(|n| speakers.contains(n));
            chosen.dedup();
            chosen.truncate(width);
            let mut wants_stop = decision
                .as_ref()
                .and_then(|d| d.get("stop"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut instructions: BTreeMap<String, String> = decision
                .as_ref()
                .and_then(|d| d.get("instructions"))
                .and_then(Value::as_object)
                .map(|m| {
                    m.iter()
                        .map(|(k, v)| {
                            let text = v.as_str().map_or_else(|| v.to_string(), str::to_string);
                            (k.clone(), text)
                        })
                        .collect()
                })
                .unwrap_or_default();
            let mut reason = decision
                .as_ref()
                .and_then(|d| d.get("reason"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if decision.is_none() || (chosen.is_empty() && !wants_stop && pending.is_empty()) {
                strikes += 1;
                self.tel.event(
                    id,
                    Some(&host),
                    "host_invalid",
                    json!({"tick": tick, "strikes": strikes, "reply": preview(&reply)}),
                );
                if strikes < 2 {
                    continue;
                }
                chosen = vec![speakers[next_fallback % speakers.len()].clone()];
                next_fallback += 1;
                instructions.clear();
                wants_stop = false;
                reason = "fallback: round robin".into();
            }
            strikes = 0;
            if wants_stop && !pending.is_empty() {
                self.tel.event(
                    id,
                    Some(&host),
                    "stop_refused",
                    json!({"tick": tick, "pending": pending}),
                );
                wants_stop = false;
            }
            self.tel.event(
                id,
                Some(&host),
                "host_decision",
                json!({"tick": tick, "next": chosen, "forced": pending.keys().collect::<Vec<_>>(), "stop": wants_stop, "reason": reason}),
            );
            if wants_stop {
                return Ok("stopped");
            }
            let mut turn_seats: Vec<String> = pending.keys().cloned().collect();
            for name in chosen {
                if !turn_seats.contains(&name) {
                    turn_seats.push(name);
                }
            }
            let (pending, instructions) = (&pending, &instructions);
            let speakers = &speakers;
            futures::future::join_all(turn_seats.iter().map(|name| async move {
                let text = self.discuss_turn_text(phase, name, speakers, instructions, pending);
                self.turn(id, name, &text).await;
            }))
            .await;
        }
        self.tel.event(
            id,
            None,
            "tick_cap",
            json!({"pending": self.room.pending_objections()}),
        );
        Ok("tick_cap")
    }

    fn discuss_turn_text(
        &self,
        phase: &PhaseSpec,
        name: &str,
        speakers: &[String],
        instructions: &BTreeMap<String, String>,
        pending: &BTreeMap<String, Vec<u64>>,
    ) -> String {
        let due = pending.get(name).filter(|d| !d.is_empty());
        let due_text = due.map(|d| json!(d).to_string()).unwrap_or_default();
        let mut extra = Map::new();
        extra.insert("pending".into(), json!(due_text));
        let note = match (&phase.pending_prompt, due) {
            (Some(p), Some(_)) => {
                self.render(p, &self.seat_ctx(name, speakers, Some(extra.clone())))
            }
            _ => String::new(),
        };
        extra.insert("pending_note".into(), json!(note));
        extra.insert(
            "instruction".into(),
            json!(
                instructions
                    .get(name)
                    .map_or(DEFAULT_INSTRUCTION, String::as_str)
            ),
        );
        let ctx = self.seat_ctx(name, speakers, Some(extra));
        let mut text = self.render(phase.turn_prompt.as_deref().unwrap_or_default(), &ctx);
        if let Some(prompt) = phase.role_extra.get(&self.slot(name).seat.role) {
            text.push_str("\n\n");
            text.push_str(&self.render(prompt, &ctx));
        }
        text
    }

    async fn ledger_phase(&self, id: &str, phase: &PhaseSpec) -> Result<&'static str, String> {
        let seat = self.pb.select(phase).into_iter().next().unwrap_or_default();
        let spec = LedgerSpec::from_phase(phase);
        let ctx = self.seat_ctx(&seat, &[], None);
        let mut reply = self
            .turn(
                id,
                &seat,
                &self.render(phase.prompt.as_deref().unwrap_or_default(), &ctx),
            )
            .await
            .text;
        let mut parsed = ledger::parse(&reply, &spec);
        let unusable = |p: &Option<ledger::Parsed>| {
            p.as_ref()
                .is_none_or(|p| p.entries.is_empty() && !p.dropped.is_empty())
        };
        if unusable(&parsed) {
            let repair = match &phase.repair_prompt {
                Some(name) => self.render(name, &self.seat_ctx(&seat, &[], None)),
                None => crate::playbook::DEFAULT_REPAIR.to_string(),
            };
            self.tel.event(
                id,
                Some(&seat),
                "ledger_unparsed",
                json!({"reply": preview(&reply), "retry": true}),
            );
            reply = self.turn(id, &seat, &repair).await.text;
            parsed = ledger::parse(&reply, &spec);
        }
        let mut outcome = if unusable(&parsed) { "unparsed" } else { "ok" };
        let mut parsed = parsed.unwrap_or_default();
        let events = self.room.events();
        let account = phase.account_room == Some(true);
        let claims = if account {
            accounting::claims(&events)
        } else {
            Vec::new()
        };
        if account && outcome == "ok" {
            outcome = self
                .account_room(
                    id,
                    phase,
                    &seat,
                    &spec,
                    &events,
                    &claims,
                    &mut parsed,
                    &reply,
                )
                .await;
        }
        for entry in &mut parsed.entries {
            let named = entry
                .get(&spec.author_field)
                .and_then(Value::as_str)
                .and_then(|a| {
                    self.slots
                        .keys()
                        .find(|s| s.eq_ignore_ascii_case(a.trim()))
                        .cloned()
                });
            if let (Some(seat), Some(map)) = (named, entry.as_object_mut()) {
                map.insert(spec.author_field.clone(), json!(seat));
            }
        }
        history::build(
            &mut parsed.entries,
            &spec,
            &events,
            &seat,
            id,
            &self.pb.rules,
        );
        let merged = if account {
            accounting::mark_merged(&mut parsed.entries, &claims, &spec, &events)
        } else {
            Vec::new()
        };
        let restored: Vec<String> = parsed
            .entries
            .iter()
            .filter(|e| history::steps(e).iter().any(|s| s["event"] == "restored"))
            .filter_map(|e| ledger::id_of(e, &spec))
            .collect();
        let output = phase.output.as_deref().unwrap_or("ledger.json");
        self.tel.event(
            id,
            Some(&seat),
            "ledger",
            json!({"entries": parsed.entries.len(), "dropped": parsed.dropped, "file": output}),
        );
        if !restored.is_empty() {
            self.tel.event(
                id,
                None,
                "rank_restored",
                json!({"ids": restored, "reason": history::CONCEDED_WITHOUT_EVIDENCE}),
            );
        }
        if !merged.is_empty() {
            self.tel.event(
                id,
                None,
                "merged",
                json!({"ids": merged, "reason": "sources span more than one room claim"}),
            );
        }
        *lock(&self.ledger) = Some(LedgerState {
            spec,
            entries: parsed.entries,
            file: output.to_string(),
            phase: self
                .pb
                .phases
                .iter()
                .position(|p| std::ptr::eq(p, phase))
                .unwrap_or_default(),
        });
        self.save_ledger()?;
        Ok(outcome)
    }

    /// Checks that every room claim is a source of an entry or dropped with
    /// evidence; on gaps the ledger seat gets `fix_prompt` once, and the
    /// entries and drops it replies with are merged in.
    #[allow(clippy::too_many_arguments)]
    async fn account_room(
        &self,
        id: &str,
        phase: &PhaseSpec,
        seat: &str,
        spec: &LedgerSpec,
        events: &[hive_room::Event],
        claims: &[accounting::Claim],
        parsed: &mut ledger::Parsed,
        reply: &str,
    ) -> &'static str {
        let mut dropped = jsonscan::keyed_list(reply, accounting::DROPPED_KEY).unwrap_or_default();
        let first = accounting::account(
            claims,
            &parsed.entries,
            &dropped,
            spec,
            events,
            &self.verifiers,
        );
        self.tel.event(
            id,
            Some(seat),
            "account",
            json!({"claims": claims.len(), "dropped": first.dropped, "gaps": first.gaps}),
        );
        if first.gaps.is_empty() {
            return "ok";
        }
        let Some(prompt) = phase.fix_prompt.as_deref().filter(|_| self.alive(seat)) else {
            self.tel.event(
                id,
                Some(seat),
                "warning",
                json!({"reason": format!("seat {seat} is not running; room claims left unaccounted")}),
            );
            return "gaps_left";
        };
        let mut extra = Map::new();
        extra.insert("gaps".into(), json!(first.gaps.join("; ")));
        let ctx = self.seat_ctx(seat, &[], Some(extra));
        let fix = self.turn(id, seat, &self.render(prompt, &ctx)).await.text;
        if let Some(more) = ledger::parse(&fix, spec) {
            ledger::merge(&mut parsed.entries, more.entries, spec);
            parsed.dropped.extend(more.dropped);
        }
        dropped.extend(jsonscan::keyed_list(&fix, accounting::DROPPED_KEY).unwrap_or_default());
        let left = accounting::account(
            claims,
            &parsed.entries,
            &dropped,
            spec,
            events,
            &self.verifiers,
        );
        self.tel.event(
            id,
            Some(seat),
            "reaccount",
            json!({"dropped": left.dropped, "gaps": left.gaps}),
        );
        if left.gaps.is_empty() {
            "fixed"
        } else {
            "gaps_left"
        }
    }

    /// Writes the ledger file with every entry's `final` step and refreshes
    /// `{ledger}` and `{ledger_count}`.
    fn save_ledger(&self) -> Result<(), String> {
        let mut guard = lock(&self.ledger);
        let Some(state) = guard.as_mut() else {
            return Ok(());
        };
        history::finalize(&mut state.entries, &state.spec);
        let mut saved = Value::Array(state.entries.clone());
        self.tel.redact_json(&mut saved);
        let text = serde_json::to_string_pretty(&saved).unwrap_or_default();
        std::fs::write(self.dir.join(&state.file), &text)
            .map_err(|e| format!("{}: {e}", state.file))?;
        let mut vars = lock(&self.vars);
        let shown = if self.pb.rules.is_default() && state.spec.source_field.is_none() {
            history::bare(&state.entries)
        } else {
            history::view(&state.entries, &state.spec)
        };
        vars.insert("ledger".into(), shown);
        vars.insert("ledger_count".into(), json!(state.entries.len()));
        Ok(())
    }

    /// One turn whose reply should hold a JSON list under `key`; one
    /// repair turn when it does not. `None` when neither parses.
    async fn list_turn(
        &self,
        phase: &str,
        seat: &str,
        text: &str,
        key: &str,
        repair: Option<&String>,
        extra: Option<Map<String, Value>>,
    ) -> Option<Vec<Value>> {
        let reply = self.turn(phase, seat, text).await.text;
        if let Some(items) = jsonscan::list_under(&reply, key) {
            return Some(items);
        }
        self.tel.event(
            phase,
            Some(seat),
            "reply_unparsed",
            json!({"key": key, "reply": preview(&reply), "retry": true}),
        );
        let repair = match repair {
            Some(name) => self.render(name, &self.seat_ctx(seat, &[], extra)),
            None => crate::playbook::DEFAULT_REPAIR.to_string(),
        };
        let again = self.turn(phase, seat, &repair).await.text;
        let items = jsonscan::list_under(&again, key);
        if items.is_none() {
            self.tel.event(
                phase,
                Some(seat),
                "reply_unparsed",
                json!({"key": key, "reply": preview(&again), "retry": false}),
            );
        }
        items
    }

    /// The ledger, or an error naming the phase kind that needs it.
    fn ledger_state(&self, kind: &str) -> Result<LedgerState, String> {
        lock(&self.ledger)
            .clone()
            .ok_or_else(|| format!("{kind} needs a ledger"))
    }

    fn picked(state: &LedgerState, select: &Select) -> Vec<Value> {
        state
            .entries
            .iter()
            .filter(|e| history::matches(e, &state.spec, select))
            .cloned()
            .collect()
    }

    /// Replaces the ledger's entries and saves it.
    fn store_ledger(&self, entries: Vec<Value>) -> Result<(), String> {
        if let Some(state) = lock(&self.ledger).as_mut() {
            state.entries = entries;
        }
        self.save_ledger()
    }

    async fn appeal_phase(&self, id: &str, phase: &PhaseSpec) -> Result<&'static str, String> {
        let state = self.ledger_state("appeal")?;
        let spec = &state.spec;
        let select = phase.select.clone().unwrap_or(Select {
            lowered: true,
            rejected: true,
            ..Select::default()
        });
        let named = self.pb.select(phase);
        let mut by_seat: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        let mut skipped = Vec::new();
        for entry in Self::picked(&state, &select) {
            let author = entry.get(&spec.author_field).and_then(Value::as_str);
            let seat = match author {
                Some(a)
                    if self.slots.contains_key(a)
                        && (named.is_empty() || named.iter().any(|n| n == a)) =>
                {
                    Some(a.to_string())
                }
                _ => named.first().cloned(),
            };
            match seat {
                Some(seat) if self.alive(&seat) => by_seat.entry(seat).or_default().push(entry),
                _ => skipped.extend(ledger::id_of(&entry, spec)),
            }
        }
        if !skipped.is_empty() {
            self.tel.event(
                id,
                None,
                "appeal_skipped",
                json!({"ids": skipped, "reason": "no running seat to appeal for these entries"}),
            );
        }
        if by_seat.is_empty() {
            self.tel
                .event(id, None, "appeal", json!({"appealed": [], "rulings": []}));
            lock(&self.vars).insert("appeals".into(), json!([]));
            return Ok("none");
        }
        let prompt = phase.prompt.as_deref().unwrap_or_default();
        let filed: Mutex<Vec<(String, Value)>> = Mutex::new(Vec::new());
        let (filed_ref, spec_ref) = (&filed, spec);
        let turns = by_seat.iter().map(|(seat, entries)| async move {
            let mut extra = Map::new();
            extra.insert("entries".into(), history::view(entries, spec_ref));
            let text = self.render(prompt, &self.seat_ctx(seat, &[], Some(extra.clone())));
            let items = self
                .list_turn(
                    id,
                    seat,
                    &text,
                    "appeals",
                    phase.repair_prompt.as_ref(),
                    Some(extra),
                )
                .await
                .unwrap_or_default();
            let mine: Vec<String> = entries
                .iter()
                .filter_map(|e| ledger::id_of(e, spec_ref))
                .collect();
            for item in items {
                let Some(entry_id) = ledger::id_of(&item, spec_ref) else {
                    continue;
                };
                if mine.contains(&entry_id) {
                    lock(filed_ref).push((seat.clone(), item));
                }
            }
        });
        self.each(turns.collect(), phase.width).await;
        let mut filed = filed.into_inner().unwrap_or_else(|e| e.into_inner());
        let order: Vec<Option<String>> = state
            .entries
            .iter()
            .map(|e| ledger::id_of(e, spec))
            .collect();
        filed.sort_by_key(|(_, item)| {
            let at = ledger::id_of(item, spec);
            order.iter().position(|o| *o == at)
        });

        let judge = phase.judge.clone().unwrap_or_default();
        let mut seen = BTreeSet::new();
        filed.retain(|(_, item)| seen.insert(ledger::id_of(item, spec)));
        let mut entries = state.entries.clone();
        let mut appeals = Vec::new();
        let mut recused = Vec::new();
        let mut backing: BTreeMap<String, bool> = BTreeMap::new();
        for (seat, item) in &filed {
            let entry_id = ledger::id_of(item, spec).unwrap_or_default();
            if entries.iter().any(|e| {
                ledger::id_of(e, spec).as_deref() == Some(&entry_id) && authored_by(e, spec, &judge)
            }) {
                recused.push(entry_id);
                continue;
            }
            let Some(entry) = entries
                .iter_mut()
                .find(|e| ledger::id_of(e, spec).as_deref() == Some(&entry_id))
            else {
                continue;
            };
            let evidence = text_field(item, "evidence");
            let verdict = self.verifiers.check(&evidence);
            let from = spec
                .rank_field
                .as_ref()
                .and_then(|f| entry.get(f))
                .cloned()
                .unwrap_or(Value::Null);
            let wanted = item
                .get("rank")
                .filter(|r| !r.is_null())
                .cloned()
                .unwrap_or_else(|| history::initial_value(entry));
            history::push(
                entry,
                json!({"event": "appeal", "by": seat, "phase": id, "from": from, "to": wanted,
                       "evidence": evidence.chars().take(240).collect::<String>(),
                       "evidence_ok": verdict.ok, "notes": verdict.notes}),
            );
            *backing.entry(entry_id.clone()).or_default() |= verdict.ok;
            appeals.push(json!({
                "id": entry_id, "by": seat, "requested": wanted, "evidence": evidence,
                "evidence_ok": verdict.ok, "notes": verdict.notes,
                "entry": history::view(std::slice::from_ref(entry), spec)[0],
            }));
        }
        if appeals.is_empty() {
            self.tel.event(
                id,
                None,
                "appeal",
                json!({"appealed": [], "rulings": [], "recused": recused}),
            );
            lock(&self.vars).insert("appeals".into(), json!([]));
            self.store_ledger(entries)?;
            return Ok("no_appeals");
        }
        let mut extra = Map::new();
        extra.insert("appeals".into(), Value::Array(appeals.clone()));
        let text = self.render(
            phase.judge_prompt.as_deref().unwrap_or_default(),
            &self.seat_ctx(&judge, &[], Some(extra.clone())),
        );
        let rulings = self
            .list_turn(
                id,
                &judge,
                &text,
                "rulings",
                phase.repair_prompt.as_ref(),
                Some(extra),
            )
            .await
            .unwrap_or_default();
        let mut outcome = Vec::new();
        for appeal in &appeals {
            let entry_id = appeal["id"].as_str().unwrap_or_default();
            let ruling = rulings
                .iter()
                .find(|r| ledger::id_of(r, spec).as_deref() == Some(entry_id));
            let Some(entry) = entries
                .iter_mut()
                .find(|e| ledger::id_of(e, spec).as_deref() == Some(entry_id))
            else {
                continue;
            };
            let record = match ruling {
                Some(r) => {
                    let done = history::apply_ruling(
                        entry,
                        spec,
                        r,
                        &judge,
                        id,
                        &self.verifiers,
                        backing.get(entry_id).copied().unwrap_or(false),
                        true,
                    );
                    let mut step = done.step;
                    step["id"] = json!(entry_id);
                    step
                }
                None => json!({"id": entry_id, "decision": null, "applied": false,
                               "problem": "no ruling"}),
            };
            outcome.push(record);
        }
        let summary: Vec<Value> = outcome
            .iter()
            .map(|r| {
                json!({"id": r["id"], "decision": r["decision"], "applied": r["applied"],
                            "to": r["to"], "problem": r["problem"]})
            })
            .collect();
        self.tel.event(
            id,
            Some(&judge),
            "appeal",
            json!({"appealed": appeals.iter().map(|a| a["id"].clone()).collect::<Vec<_>>(),
                   "rulings": summary, "recused": recused}),
        );
        lock(&self.vars).insert("appeals".into(), Value::Array(outcome));
        self.store_ledger(entries)?;
        Ok("ok")
    }

    async fn falsify_phase(&self, id: &str, phase: &PhaseSpec) -> Result<&'static str, String> {
        let state = self.ledger_state("falsify")?;
        let spec = &state.spec;
        let picked = Self::picked(&state, &phase.select.clone().unwrap_or_default());
        let ids: Vec<String> = picked
            .iter()
            .filter_map(|e| ledger::id_of(e, spec))
            .collect();
        let prompt = phase.prompt.as_deref().unwrap_or_default();
        let falsifiers = self.pb.select(phase);
        let tries: Mutex<Vec<(String, Value)>> = Mutex::new(Vec::new());
        let (tries_ref, picked_ref) = (&tries, &picked);
        let turns = falsifiers.iter().map(|seat| async move {
            let own = |e: &&Value| authored_by(e, spec, seat);
            let mine: Vec<Value> = picked_ref.iter().filter(|e| !own(e)).cloned().collect();
            if mine.is_empty() {
                return;
            }
            let mut extra = Map::new();
            extra.insert("entries".into(), history::view(&mine, spec));
            let text = self.render(prompt, &self.seat_ctx(seat, &[], Some(extra.clone())));
            let items = self
                .list_turn(
                    id,
                    seat,
                    &text,
                    "results",
                    phase.repair_prompt.as_ref(),
                    Some(extra),
                )
                .await
                .unwrap_or_default();
            let allowed: Vec<String> = mine.iter().filter_map(|e| ledger::id_of(e, spec)).collect();
            for item in items {
                if ledger::id_of(&item, spec).is_some_and(|i| allowed.contains(&i)) {
                    lock(tries_ref).push((seat.clone(), item));
                }
            }
        });
        self.each(turns.collect(), phase.width).await;
        let mut tries = tries.into_inner().unwrap_or_else(|e| e.into_inner());
        tries.sort_by(|a, b| a.0.cmp(&b.0));

        let mut entries = state.entries.clone();
        let on_broken = phase.on_broken.as_deref().unwrap_or("flag");
        let mut outcome: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
        for entry_id in &ids {
            let attempts: Vec<history::Attempt> = tries
                .iter()
                .filter(|(_, item)| ledger::id_of(item, spec).as_deref() == Some(entry_id))
                .map(|(seat, item)| {
                    let evidence = text_field(item, "evidence");
                    history::Attempt {
                        by: seat.clone(),
                        outcome: text_field(item, "outcome"),
                        verdict: self.verifiers.check(&evidence),
                        evidence,
                    }
                })
                .collect();
            let Some(entry) = entries
                .iter_mut()
                .find(|e| ledger::id_of(e, spec).as_deref() == Some(entry_id))
            else {
                continue;
            };
            let result = if attempts.is_empty() {
                "untested"
            } else {
                history::apply_falsify(
                    entry,
                    spec,
                    &attempts,
                    id,
                    on_broken,
                    &history::Broken {
                        rank: phase.broken_rank.clone(),
                        status: phase.broken_status.clone(),
                    },
                    self.verifiers.has("quote_required"),
                )
            };
            outcome.entry(result).or_default().push(entry_id.clone());
        }
        self.tel.event(id, None, "falsify", json!(outcome));
        self.store_ledger(entries)?;
        Ok(if ids.is_empty() { "none" } else { "ok" })
    }

    async fn judge_phase(&self, id: &str, phase: &PhaseSpec) -> Result<&'static str, String> {
        let state = self.ledger_state("judge")?;
        let spec = &state.spec;
        let seat = self.pb.select(phase).into_iter().next().unwrap_or_default();
        let select = phase.select.clone().unwrap_or(Select {
            disputed: true,
            ..Select::default()
        });
        let (picked, recused): (Vec<Value>, Vec<Value>) = Self::picked(&state, &select)
            .into_iter()
            .partition(|e| !authored_by(e, spec, &seat));
        let recused: Vec<String> = recused
            .iter()
            .filter_map(|e| ledger::id_of(e, spec))
            .collect();
        if picked.is_empty() {
            lock(&self.vars).insert("rulings".into(), json!([]));
            self.tel.event(
                id,
                Some(&seat),
                "judge",
                json!({"ruled": [], "unruled": [], "recused": recused}),
            );
            return Ok("none");
        }
        let mut extra = Map::new();
        extra.insert("entries".into(), history::view(&picked, spec));
        let text = self.render(
            phase.prompt.as_deref().unwrap_or_default(),
            &self.seat_ctx(&seat, &[], Some(extra.clone())),
        );
        let rulings = self
            .list_turn(
                id,
                &seat,
                &text,
                "rulings",
                phase.repair_prompt.as_ref(),
                Some(extra),
            )
            .await
            .unwrap_or_default();
        let mut entries = state.entries.clone();
        let mut records = Vec::new();
        let mut unruled = Vec::new();
        for entry_id in picked.iter().filter_map(|e| ledger::id_of(e, spec)) {
            let ruling = rulings
                .iter()
                .find(|r| ledger::id_of(r, spec).as_deref() == Some(&entry_id));
            let entry = entries
                .iter_mut()
                .find(|e| ledger::id_of(e, spec).as_deref() == Some(&entry_id));
            match (ruling, entry) {
                (Some(r), Some(entry)) => {
                    let done = history::apply_ruling(
                        entry,
                        spec,
                        r,
                        &seat,
                        id,
                        &self.verifiers,
                        false,
                        phase.apply.unwrap_or(true),
                    );
                    let mut record = done.step;
                    record["id"] = json!(entry_id);
                    if let Some(map) = record.as_object_mut() {
                        map.remove("event");
                        map.remove("by");
                        map.remove("phase");
                    }
                    records.push(record);
                }
                _ => unruled.push(entry_id),
            }
        }
        let ruled: Vec<Value> = records
            .iter()
            .map(|r| {
                json!({"id": r["id"], "decision": r["decision"], "applied": r["applied"],
                            "to": r["to"], "problem": r["problem"]})
            })
            .collect();
        self.tel.event(
            id,
            Some(&seat),
            "judge",
            json!({"ruled": ruled, "unruled": unruled, "recused": recused}),
        );
        lock(&self.vars).insert("rulings".into(), Value::Array(records));
        self.store_ledger(entries)?;
        if !self.alive(&seat) {
            self.tel.event(
                id,
                Some(&seat),
                "warning",
                json!({"reason": format!("seat {seat} is not running; disputed entries left unruled")}),
            );
            return Ok("unruled");
        }
        Ok(if unruled.is_empty() { "ok" } else { "unruled" })
    }

    async fn report_phase(&self, id: &str, phase: &PhaseSpec) -> Result<&'static str, String> {
        let seat = self.pb.select(phase).into_iter().next().unwrap_or_default();
        let ctx = self.seat_ctx(&seat, &[], None);
        let mut prompt = self.render(phase.prompt.as_deref().unwrap_or_default(), &ctx);
        let has_ledger = lock(&self.ledger)
            .as_ref()
            .is_some_and(|l| !l.entries.is_empty());
        if let (true, Some(extra)) = (has_ledger, &phase.ledger_prompt) {
            prompt.push_str(&self.render(extra, &ctx));
        }
        let text = self.turn(id, &seat, &prompt).await.text;
        let output = phase.output.as_deref().unwrap_or("report.md");
        let path = self.dir.join(output);
        std::fs::write(&path, self.tel.redact(&text)).map_err(|e| format!("{output}: {e}"))?;
        self.tel.event(
            id,
            Some(&seat),
            "report",
            json!({"file": output, "chars": text.chars().count()}),
        );
        let outcome = if text.trim().is_empty() {
            let reason = if self.alive(&seat) {
                format!("seat {seat} replied with nothing; the report is empty")
            } else {
                format!("seat {seat} is not running; the report is empty")
            };
            self.tel
                .event(id, Some(&seat), "warning", json!({"reason": reason}));
            "empty"
        } else {
            "ok"
        };
        lock(&self.vars).insert("report".into(), Value::String(text.clone()));
        *lock(&self.report) = Some((seat, path, text));
        Ok(outcome)
    }

    async fn check_phase(&self, id: &str, phase: &PhaseSpec) -> Result<&'static str, String> {
        let Some(LedgerState { spec, entries, .. }) = lock(&self.ledger).clone() else {
            return Err("no ledger to check".into());
        };
        let Some((report_seat, path, text)) = lock(&self.report).clone() else {
            return Err("no report to check".into());
        };
        let seat = self
            .pb
            .select(phase)
            .into_iter()
            .next()
            .unwrap_or(report_seat);
        let check = CheckSpec {
            verifiers: self.verifiers.clone(),
            floor: self.pb.rules.rank_floor,
            ..CheckSpec::from_phase(phase)
        };
        let gaps = ledger::gaps(&entries, &text, &spec, &check);
        self.tel
            .event(id, Some(&seat), "check", json!({"gaps": gaps}));
        if gaps.is_empty() {
            return Ok("ok");
        }
        if !self.alive(&seat) {
            self.tel.event(
                id,
                Some(&seat),
                "warning",
                json!({"reason": format!("seat {seat} is not running; gaps left unfixed")}),
            );
            return Ok("gaps_left");
        }
        let mut extra = Map::new();
        extra.insert("gaps".into(), json!(gaps.join("; ")));
        let ctx = self.seat_ctx(&seat, &[], Some(extra));
        let prompt = self.render(phase.fix_prompt.as_deref().unwrap_or_default(), &ctx);
        let fix = self.turn(id, &seat, &prompt).await.text;
        let full = format!("{text}\n\n{fix}");
        std::fs::write(&path, self.tel.redact(&full))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let left = ledger::gaps(&entries, &fix, &spec, &check);
        self.tel
            .event(id, Some(&seat), "recheck", json!({"gaps": left}));
        lock(&self.vars).insert("report".into(), Value::String(full.clone()));
        if let Some(report) = lock(&self.report).as_mut() {
            report.2 = full;
        }
        Ok(if left.is_empty() {
            "fixed"
        } else {
            "gaps_left"
        })
    }

    // ---- checkpoints ----

    /// What a seat of a resumed or replayed run is told before its first
    /// prompt: the phase that starts over, where the room was rewound to,
    /// and, for a fresh session, what it has to catch up on.
    fn catch_up(&self, loaded: bool) -> String {
        let done: Vec<String> = (0..self.start_at).map(|i| self.pb.phase_id(i)).collect();
        let done = if done.is_empty() {
            "none".to_string()
        } else {
            done.join(", ")
        };
        let next = self
            .pb
            .phase_id(self.start_at.min(self.pb.phases.len().saturating_sub(1)));
        let seq = self.room.len();
        let rewind = format!(
            "This run continues an earlier one. Phases already finished: {done}. Phase \
             {next} starts over from scratch: the room was rewound to seq {seq}, so posts after \
             it, yours included, are gone."
        );
        if loaded {
            return format!("{rewind} Re-read the room since seq {seq} before you continue.");
        }
        let ledger = match lock(&self.vars).get("ledger") {
            Some(Value::String(text)) => text.clone(),
            Some(value) => value.to_string(),
            None => "none yet".to_string(),
        };
        format!(
            "{rewind} You are in a new session and do not remember your earlier turns. Read \
             the room from seq 0 to catch up before you continue.\n\nLedger so far: {ledger}"
        )
    }

    /// Writes `state/<NN>-<phase>.json` for `done` finished phases. A
    /// failure is a warning; the run goes on.
    async fn checkpoint(&self, done: usize) {
        let mut seats = BTreeMap::new();
        for (name, slot) in &self.slots {
            let session_id = slot
                .conn
                .lock()
                .await
                .as_ref()
                .and_then(|seat| seat.session_id().map(str::to_string));
            let stats = lock(&slot.stats).clone();
            seats.insert(
                name.clone(),
                SavedSeat {
                    session_id,
                    cursor: slot.cursor.load(Ordering::SeqCst),
                    turns: stats.turns,
                    timeouts: stats.timeouts,
                    wrap_ups: stats.wrap_ups,
                    errors: stats.errors,
                    refusal_retries: stats.refusal_retries,
                    cost_usd: stats.cost_usd,
                },
            );
        }
        let vars = lock(&self.vars).clone();
        let outputs: Map<String, Value> = vars
            .iter()
            .filter(|(k, v)| *k != "phase" && self.initial.get(*k) != Some(*v))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let cp = Checkpoint {
            schema: CHECKPOINT_SCHEMA.into(),
            done,
            playbook: PlaybookStamp::of(self.pb),
            workspace: self.opts.workspace.clone(),
            brief: vars
                .get("brief")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            salt: self.salt.clone(),
            vars: self.var_hashes.clone(),
            outputs,
            ledger: lock(&self.ledger).as_ref().map(|l| SavedLedger {
                phase: l.phase,
                file: l.file.clone(),
                entries: l.entries.clone(),
            }),
            report: lock(&self.report)
                .as_ref()
                .map(|(seat, path, text)| SavedReport {
                    seat: seat.clone(),
                    file: path
                        .file_name()
                        .map(|f| f.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    text: text.clone(),
                }),
            room: self.room.events(),
            seats,
            timeline: self.tel.timeline(),
            resumes: self.resumes,
            replayed_from: self.replayed_from.clone(),
        };
        self.save_checkpoint(&cp);
    }

    fn save_checkpoint(&self, cp: &Checkpoint) {
        let result = serde_json::to_value(cp)
            .map_err(std::io::Error::other)
            .and_then(|mut doc| {
                self.tel.redact_json(&mut doc);
                checkpoint::write(&self.dir, &cp.file_name(), &doc)
            });
        if let Err(err) = result {
            self.tel.event(
                "",
                None,
                "warning",
                json!({"reason": format!("cannot write checkpoint {}: {err}", cp.file_name())}),
            );
        }
    }

    // ---- run.json ----

    /// Each template seat's row and status: `covered` once it posted to the
    /// room, `empty` when it took turns without posting, `lost` when it was
    /// lost after its rerun, `pending` before its first turn.
    fn item_report(&self, seats: &BTreeMap<&String, SeatStats>) -> Map<String, Value> {
        let posted: BTreeSet<String> = self.room.events().into_iter().map(|e| e.seat).collect();
        let items = lock(&self.items);
        let mut out = Map::new();
        for (name, slot) in &self.slots {
            let Some(item) = &slot.seat.item else {
                continue;
            };
            let state = items.get(name);
            let status = if state.is_some_and(|s| s.lost) {
                "lost"
            } else if posted.contains(name) {
                "covered"
            } else if seats.get(name).is_none_or(|s| s.turns == 0) {
                "pending"
            } else {
                "empty"
            };
            out.insert(
                name.clone(),
                json!({
                    "from": item.from,
                    "index": item.index,
                    "key": item.key,
                    "status": status,
                    "reruns": state.map_or(0, |s| s.reruns),
                }),
            );
        }
        out
    }

    fn write_run_json(&self, reason: StopReason, error: Option<String>, ended: Option<SystemTime>) {
        let seats: BTreeMap<&String, SeatStats> = self
            .slots
            .iter()
            .map(|(name, slot)| (name, lock(&slot.stats).clone()))
            .collect();
        let total: f64 = seats.values().map(|s| s.cost_usd).sum();
        let report = lock(&self.report)
            .as_ref()
            .and_then(|(_, p, _)| p.file_name().map(|f| f.to_string_lossy().into_owned()));
        let started = self.tel.started_at;
        let items = self.item_report(&seats);
        let doc = json!({
            "schema": RUN_SCHEMA,
            "stop_reason": reason,
            "error": error,
            "playbook": {
                "name": self.pb.name,
                "path": self.pb.path,
                "sha256": self.pb.sha256,
                "schema": self.pb.schema,
            },
            "harness": {"version": env!("CARGO_PKG_VERSION"), "git_rev": GIT_REV},
            "workspace": self.opts.workspace,
            "brief": lock(&self.vars).get("brief"),
            "started_at": rfc3339(started),
            "ended_at": ended.map(rfc3339),
            "duration_secs": ended.map(|e| {
                let d = e.duration_since(started).unwrap_or_default().as_secs_f64();
                (d * 10.0).round() / 10.0
            }),
            "phases": self.tel.timeline(),
            "seats": seats,
            "total_cost_usd": total,
            "report_chars": lock(&self.report).as_ref().map(|(_, _, text)| text.chars().count()),
            "room": {"events": self.room.len(), "interaction": self.room.interaction()},
            "resumes": self.resumes,
            "replayed_from": self.replayed_from,
            "files": {
                "room": "room.jsonl",
                "events": "events.jsonl",
                "timeline": "timeline.json",
                "report": report,
            },
        });
        let mut doc = doc;
        if !items.is_empty() {
            doc["items"] = Value::Object(items);
        }
        self.tel.redact_json(&mut doc);
        let text = serde_json::to_string_pretty(&doc).unwrap_or_default();
        static WRITES: AtomicU64 = AtomicU64::new(0);
        let n = WRITES.fetch_add(1, Ordering::Relaxed);
        let tmp = self.dir.join(format!(".run.json.{n}.tmp"));
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, self.dir.join("run.json"));
        }
    }
}

/// True when `seat` raised `entry`.
fn authored_by(entry: &Value, spec: &LedgerSpec, seat: &str) -> bool {
    entry
        .get(&spec.author_field)
        .and_then(Value::as_str)
        .is_some_and(|a| a.trim().eq_ignore_ascii_case(seat))
}

/// A field as text: strings as they are, anything else as JSON.
fn text_field(item: &Value, key: &str) -> String {
    match item.get(key) {
        Some(Value::String(s)) => s.clone(),
        None | Some(Value::Null) => String::new(),
        Some(other) => other.to_string(),
    }
}

/// Creates `dir` (and any missing parents); on unix `dir` itself ends up
/// mode 0700 even when it already existed.
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        match std::fs::DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && dir.is_dir() => {}
            Err(e) => return Err(e),
        }
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

/// `<root>/<UTC stamp>-<playbook name>-<6 hex>`; the suffix keeps two runs
/// started in the same second apart.
pub fn run_dir(root: &Path, playbook: &Playbook) -> PathBuf {
    let name: String = playbook
        .name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now();
    let nanos = now
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::from(d.subsec_nanos()));
    let n = COUNT.fetch_add(1, Ordering::Relaxed);
    let salt =
        (nanos ^ (u64::from(std::process::id()) << 20) ^ n.wrapping_mul(0x9E37_79B9)) & 0xff_ffff;
    root.join(format!(
        "{}-{name}-{salt:06x}",
        crate::telemetry::stamp(now)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secs_never_panics() {
        let week = Duration::from_secs(7 * 24 * 3600);
        assert_eq!(secs(f64::INFINITY), week);
        assert_eq!(secs(1e300), week);
        assert_eq!(secs(f64::NAN), Duration::ZERO);
        assert_eq!(secs(-3.0), Duration::ZERO);
        assert_eq!(secs(1.5), Duration::from_millis(1500));
    }
}
