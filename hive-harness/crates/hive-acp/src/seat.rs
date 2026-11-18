use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::env::plan_env;
use crate::log::FrameLog;
use crate::permission::{PermissionDecision, check_workspace, tool_label, tool_paths};
use crate::redact::{redact_argv, redacted};

/// How a seat answers `session/request_permission`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum PermissionPolicy {
    /// Prefer `allow_once`, else any `allow*` option, else cancel.
    #[default]
    AllowOnce,
    /// Prefer `reject_once`, else any `reject*` option, else cancel.
    Reject,
    /// Always answer `cancelled`.
    Cancel,
    /// `AllowOnce` when every path the request names resolves inside this
    /// directory (see [`check_workspace`]), otherwise `Reject`.
    Workspace(PathBuf),
}

impl PermissionPolicy {
    /// Answers a request about `tool_call`, recording what was decided.
    pub fn decide(&self, tool_call: &Value, options: &[Value]) -> (Value, PermissionDecision) {
        let (answer, reason) = match self {
            Self::Workspace(dir) => {
                let checked = dir
                    .canonicalize()
                    .map_err(|e| format!("workspace {}: {e}", dir.display()))
                    .and_then(|real| check_workspace(&real, tool_call));
                match checked {
                    Ok(()) => (Self::AllowOnce, None),
                    Err(why) => (Self::Reject, Some(why)),
                }
            }
            other => (other.clone(), None),
        };
        let outcome = answer.outcome(options);
        let decision = match (&answer, outcome["outcome"].as_str()) {
            (_, Some("cancelled")) => "cancel",
            (Self::AllowOnce, _) => "allow",
            _ => "reject",
        };
        let record = PermissionDecision {
            tool: tool_label(tool_call),
            paths: tool_paths(tool_call),
            decision: decision.to_string(),
            reason,
        };
        (outcome, record)
    }

    pub fn outcome(&self, options: &[Value]) -> Value {
        let kind = |o: &&Value| {
            o.get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let pick = |exact: &str, prefix: &str| {
            options
                .iter()
                .find(|o| kind(o) == exact)
                .or_else(|| options.iter().find(|o| kind(o).starts_with(prefix)))
        };
        let chosen = match self {
            Self::AllowOnce => pick("allow_once", "allow"),
            Self::Reject => pick("reject_once", "reject"),
            Self::Cancel | Self::Workspace(_) => None,
        };
        match chosen.and_then(|o| o.get("optionId")) {
            Some(id) => json!({"outcome": "selected", "optionId": id}),
            None => json!({"outcome": "cancelled"}),
        }
    }
}

/// A `session/update` notification, tagged with the seat it came from.
#[derive(Debug, Clone)]
pub struct SeatUpdate {
    pub seat: String,
    pub update: Value,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnResult {
    pub text: String,
    pub stop_reason: String,
    pub tool_calls: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct SeatConfig {
    pub name: String,
    pub command: Vec<String>,
    /// Extra environment on top of the scrubbed parent environment.
    pub env: BTreeMap<String, String>,
    /// `acp-<name>.jsonl` is written here.
    pub log_dir: PathBuf,
    pub permission: PermissionPolicy,
    /// After a prompt times out and `session/cancel` is sent, how long the
    /// agent gets to end the turn before its process group is killed.
    pub cancel_grace: Duration,
    /// Between SIGTERM and SIGKILL when closing.
    pub kill_grace: Duration,
    /// Bound on each startup request: `initialize`, `session/new` and the
    /// model switch.
    pub startup_timeout: Duration,
    pub updates: Option<mpsc::UnboundedSender<SeatUpdate>>,
    /// Literal values replaced with `[REDACTED]` in the frame log.
    pub secrets: Vec<String>,
}

impl SeatConfig {
    pub fn new(name: impl Into<String>, command: Vec<String>, log_dir: impl Into<PathBuf>) -> Self {
        Self {
            name: name.into(),
            command,
            env: BTreeMap::new(),
            log_dir: log_dir.into(),
            permission: PermissionPolicy::default(),
            cancel_grace: Duration::from_secs(30),
            kill_grace: Duration::from_secs(10),
            startup_timeout: Duration::from_secs(120),
            updates: None,
            secrets: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SessionOptions {
    pub cwd: PathBuf,
    /// Passed through verbatim as `session/new.mcpServers`.
    pub mcp_servers: Vec<Value>,
    pub model_hint: Option<String>,
    /// Passed through verbatim as `session/new._meta`.
    pub meta: Option<Value>,
}

#[derive(Debug, thiserror::Error)]
pub enum AcpError {
    #[error("{seat}: cannot spawn {:?}: {source}", redact_argv(.command))]
    Spawn {
        seat: String,
        command: Vec<String>,
        source: std::io::Error,
    },
    #[error("{seat}: {method} failed: {}", redacted(.error))]
    Rpc {
        seat: String,
        method: String,
        error: Value,
    },
    #[error("{seat}: agent process exited")]
    Exited { seat: String },
    #[error(
        "{seat}: turn timed out after {after:?}; {}",
        if *.cancelled { "agent acknowledged session/cancel" } else { "agent ignored session/cancel, process group killed" }
    )]
    Timeout {
        seat: String,
        after: Duration,
        /// True when the agent ended the turn after `session/cancel` and the
        /// seat is still usable; false when the seat had to be killed.
        cancelled: bool,
        partial: TurnResult,
    },
    #[error("{seat}: {method} got no reply within {after:?}")]
    StartupTimeout {
        seat: String,
        method: String,
        after: Duration,
    },
    #[error("{seat}: no model matching {hint:?} in {available:?}")]
    NoModel {
        seat: String,
        hint: String,
        available: Vec<String>,
    },
    #[error("{seat}: {message}")]
    Protocol { seat: String, message: String },
}

type Reply = Result<Value, Value>;

enum Outbound {
    /// A serialised frame; `id` is the request it carries, if any.
    Frame { line: String, id: Option<u64> },
    /// Close stdin so the agent sees EOF.
    Close,
}

#[derive(Default)]
struct TurnState {
    chunks: Vec<String>,
    tools: Vec<String>,
}

struct Shared {
    name: String,
    log: FrameLog,
    outbound: mpsc::UnboundedSender<Outbound>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Reply>>>,
    turn: Mutex<TurnState>,
    cost: Mutex<f64>,
    permission: PermissionPolicy,
    decisions: Mutex<Vec<PermissionDecision>>,
    updates: Option<mpsc::UnboundedSender<SeatUpdate>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    /// Queues a frame for the writer task. Never blocks; false once the
    /// writer is gone.
    fn write(&self, message: &Value, id: Option<u64>) -> bool {
        self.log.frame("out", message);
        let mut line = message.to_string();
        line.push('\n');
        self.outbound.send(Outbound::Frame { line, id }).is_ok()
    }

    fn close_stdin(&self) {
        let _ = self.outbound.send(Outbound::Close);
    }

    /// The only task that touches stdin. A request whose frame cannot be
    /// written is failed so its caller sees the seat as exited.
    async fn write_loop(
        self: Arc<Self>,
        stdin: ChildStdin,
        mut rx: mpsc::UnboundedReceiver<Outbound>,
    ) {
        let mut stdin = Some(stdin);
        while let Some(item) = rx.recv().await {
            match item {
                Outbound::Close => stdin = None,
                Outbound::Frame { line, id } => {
                    let written = match stdin.as_mut() {
                        Some(pipe) => {
                            pipe.write_all(line.as_bytes()).await.is_ok()
                                && pipe.flush().await.is_ok()
                        }
                        None => false,
                    };
                    if !written {
                        stdin = None;
                        if let Some(id) = id {
                            lock(&self.pending).remove(&id);
                        }
                    }
                }
            }
        }
    }

    async fn read_loop(self: Arc<Self>, stdout: ChildStdout) {
        let mut reader = BufReader::new(stdout);
        while let Some(line) = next_line(&mut reader).await {
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                self.log.line("stdout", &line);
                continue;
            };
            self.log.frame("in", &message);
            let method = message.get("method").and_then(Value::as_str);
            match (method, message.get("id")) {
                (Some(method), Some(id)) => self.answer(method, id, &message),
                (Some(_), None) => self.notify(&message),
                (None, Some(id)) => {
                    let sender = id.as_u64().and_then(|id| lock(&self.pending).remove(&id));
                    if let Some(sender) = sender {
                        let reply = match message.get("error") {
                            Some(error) => Err(error.clone()),
                            None => Ok(message.get("result").cloned().unwrap_or(json!({}))),
                        };
                        let _ = sender.send(reply);
                    }
                }
                (None, None) => {}
            }
        }
        lock(&self.pending).clear();
    }

    fn notify(&self, message: &Value) {
        if message.get("method").and_then(Value::as_str) != Some("session/update") {
            return;
        }
        let update = message
            .pointer("/params/update")
            .cloned()
            .unwrap_or(Value::Null);
        match update.get("sessionUpdate").and_then(Value::as_str) {
            Some("agent_message_chunk") => {
                if update.pointer("/content/type").and_then(Value::as_str) == Some("text") {
                    let text = update.pointer("/content/text").and_then(Value::as_str);
                    lock(&self.turn).chunks.push(text.unwrap_or("").to_string());
                }
            }
            Some("usage_update") => {
                if let Some(amount) = update.pointer("/cost/amount").and_then(Value::as_f64) {
                    let mut cost = lock(&self.cost);
                    *cost = cost.max(amount);
                }
            }
            Some("tool_call") => {
                let title = ["title", "kind"]
                    .iter()
                    .find_map(|k| {
                        update
                            .get(*k)
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                    })
                    .unwrap_or("tool");
                lock(&self.turn).tools.push(title.to_string());
            }
            _ => {}
        }
        if let Some(tx) = &self.updates {
            let _ = tx.send(SeatUpdate {
                seat: self.name.clone(),
                update,
            });
        }
    }

    fn answer(&self, method: &str, id: &Value, message: &Value) {
        let reply = if method == "session/request_permission" {
            let options = message
                .pointer("/params/options")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let tool_call = message.pointer("/params/toolCall").unwrap_or(&Value::Null);
            let (outcome, decision) = self.permission.decide(tool_call, options);
            lock(&self.decisions).push(decision);
            json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": outcome}})
        } else {
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": method}})
        };
        self.write(&reply, None);
    }

    fn take_turn(&self, stop_reason: String) -> TurnResult {
        let turn = std::mem::take(&mut *lock(&self.turn));
        TurnResult {
            text: turn.chunks.concat().trim().to_string(),
            stop_reason,
            tool_calls: turn.tools,
        }
    }
}

/// One agent process speaking ACP over stdio. The process is the leader of
/// its own process group so closing, a timed-out turn, or dropping the seat
/// takes down everything it spawned (npx -> node -> tool subprocesses).
pub struct Seat {
    shared: Arc<Shared>,
    child: Child,
    pgid: i32,
    /// Set once the group has been SIGKILLed and its leader reaped; the pgid
    /// may then be reused by an unrelated process group.
    group_gone: bool,
    next_id: AtomicU64,
    session_id: Option<String>,
    session: Value,
    model: Option<String>,
    cancel_grace: Duration,
    kill_grace: Duration,
    startup_timeout: Duration,
    tasks: Vec<JoinHandle<()>>,
}

impl Seat {
    /// Spawns the agent and runs `initialize`.
    pub async fn spawn(config: SeatConfig) -> Result<Self, AcpError> {
        let name = config.name.clone();
        let spawn_err = |source| AcpError::Spawn {
            seat: name.clone(),
            command: config.command.clone(),
            source,
        };
        let (program, args) = config
            .command
            .split_first()
            .ok_or_else(|| spawn_err(std::io::Error::other("empty command")))?;
        std::fs::create_dir_all(&config.log_dir).map_err(spawn_err)?;
        let log = FrameLog::open(config.log_dir.join(format!("acp-{name}.jsonl")))
            .map_err(spawn_err)?
            .with_secrets(config.secrets.clone());
        let mut child = Command::new(program)
            .args(args)
            .env_clear()
            .envs(plan_env(std::env::vars(), &config.env))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .map_err(spawn_err)?;
        let pgid = child
            .id()
            .map(|pid| pid as i32)
            .ok_or_else(|| AcpError::Exited { seat: name.clone() })?;
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        let stdin = child.stdin.take().expect("stdin is piped");
        let (outbound, outbound_rx) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            name: name.clone(),
            log,
            outbound,
            pending: Mutex::new(HashMap::new()),
            turn: Mutex::new(TurnState::default()),
            cost: Mutex::new(0.0),
            permission: config.permission,
            decisions: Mutex::new(Vec::new()),
            updates: config.updates,
        });
        let reader = tokio::spawn(shared.clone().read_loop(stdout));
        let writer = tokio::spawn(shared.clone().write_loop(stdin, outbound_rx));
        let errlog = shared.clone();
        let stderr_task = tokio::spawn(async move {
            let mut reader = BufReader::new(stderr);
            while let Some(line) = next_line(&mut reader).await {
                errlog.log.line("stderr", &line);
            }
        });
        let seat = Self {
            shared,
            child,
            pgid,
            group_gone: false,
            next_id: AtomicU64::new(0),
            session_id: None,
            session: Value::Null,
            model: None,
            cancel_grace: config.cancel_grace,
            kill_grace: config.kill_grace,
            startup_timeout: config.startup_timeout,
            tasks: vec![reader, writer, stderr_task],
        };
        seat.startup_request(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false},
            }),
        )
        .await?;
        Ok(seat)
    }

    /// [`Seat::spawn`], then [`Seat::new_session`].
    pub async fn start(config: SeatConfig, options: SessionOptions) -> Result<Self, AcpError> {
        let mut seat = Self::spawn(config).await?;
        seat.new_session(options).await?;
        Ok(seat)
    }

    pub async fn new_session(&mut self, options: SessionOptions) -> Result<(), AcpError> {
        let mut params = json!({"cwd": options.cwd, "mcpServers": options.mcp_servers});
        if let Some(meta) = options.meta {
            params["_meta"] = meta;
        }
        let session = self.startup_request("session/new", params).await?;
        let session_id = session
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| self.protocol("session/new returned no sessionId"))?;
        self.session_id = Some(session_id.to_string());
        self.session = session;
        if let Some(hint) = options.model_hint {
            self.switch_model(&hint).await?;
        }
        Ok(())
    }

    pub fn name(&self) -> &str {
        &self.shared.name
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    /// The `session/new` response, including `models` and `configOptions`.
    pub fn session(&self) -> &Value {
        &self.session
    }

    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    /// Highest cumulative cost the agent has reported via `usage_update`.
    pub fn cost(&self) -> f64 {
        *lock(&self.shared.cost)
    }

    pub fn pid(&self) -> i32 {
        self.pgid
    }

    /// Permission requests answered since the last call, oldest first.
    pub fn take_permission_decisions(&self) -> Vec<PermissionDecision> {
        std::mem::take(&mut *lock(&self.shared.decisions))
    }

    pub fn log_path(&self) -> &std::path::Path {
        self.shared.log.path()
    }

    /// Model ids the session advertised: `configOptions[id=model]` values
    /// (flat or grouped), then `models.availableModels[].modelId`.
    pub fn available_models(&self) -> Vec<String> {
        let mut values = Vec::new();
        let options = self.session.get("configOptions").and_then(Value::as_array);
        for option in options.into_iter().flatten() {
            if option.get("id").and_then(Value::as_str) != Some("model") {
                continue;
            }
            for opt in option
                .get("options")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let items = match opt.get("options").and_then(Value::as_array) {
                    Some(group) => group.iter().collect::<Vec<_>>(),
                    None => vec![opt],
                };
                values.extend(
                    items
                        .into_iter()
                        .filter_map(|item| item.get("value").and_then(Value::as_str))
                        .filter(|v| !v.is_empty())
                        .map(str::to_string),
                );
            }
        }
        let models = self
            .session
            .pointer("/models/availableModels")
            .and_then(Value::as_array);
        values.extend(
            models
                .into_iter()
                .flatten()
                .filter_map(|m| m.get("modelId").and_then(Value::as_str))
                .filter(|v| !v.is_empty())
                .map(str::to_string),
        );
        values
    }

    /// Picks the first advertised model whose id contains `hint`
    /// (case-insensitive) and selects it with `session/set_config_option`.
    pub async fn switch_model(&mut self, hint: &str) -> Result<(), AcpError> {
        let available = self.available_models();
        let needle = hint.to_lowercase();
        let Some(choice) = available
            .iter()
            .find(|v| v.to_lowercase().contains(&needle))
            .cloned()
        else {
            return Err(AcpError::NoModel {
                seat: self.name().to_string(),
                hint: hint.to_string(),
                available,
            });
        };
        let session_id = self.require_session()?;
        self.startup_request(
            "session/set_config_option",
            json!({"sessionId": session_id, "configId": "model", "value": choice}),
        )
        .await?;
        self.model = Some(choice);
        Ok(())
    }

    /// Runs one turn. On timeout the seat sends `session/cancel` and waits
    /// `cancel_grace` for the agent to end the turn; if it does not, the
    /// whole process group is killed and the seat is dead.
    pub async fn prompt(&mut self, text: &str, timeout: Duration) -> Result<TurnResult, AcpError> {
        let session_id = self.require_session()?;
        *lock(&self.shared.turn) = TurnState::default();
        let (_, mut reply) = self.send_request(
            "session/prompt",
            json!({"sessionId": session_id, "prompt": [{"type": "text", "text": text}]}),
        )?;
        let outcome = match tokio::time::timeout(timeout, &mut reply).await {
            Ok(outcome) => outcome,
            Err(_) => {
                self.cancel().await;
                let acknowledged = matches!(
                    tokio::time::timeout(self.cancel_grace, &mut reply).await,
                    Ok(Ok(Ok(_)))
                );
                if !acknowledged {
                    self.kill().await;
                }
                return Err(AcpError::Timeout {
                    seat: self.name().to_string(),
                    after: timeout,
                    cancelled: acknowledged,
                    partial: self.shared.take_turn("timeout".into()),
                });
            }
        };
        let result = self.settle("session/prompt", outcome)?;
        let stop = result
            .get("stopReason")
            .and_then(Value::as_str)
            .unwrap_or("?");
        Ok(self.shared.take_turn(stop.to_string()))
    }

    /// Asks the agent to stop the running turn (`session/cancel` notification).
    pub async fn cancel(&self) {
        if let Some(session_id) = &self.session_id {
            self.shared.write(
                &json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": session_id}}),
                None,
            );
        }
    }

    /// Sends a request and waits for its reply, with no timeout.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, AcpError> {
        let (_, reply) = self.send_request(method, params)?;
        self.settle(method, reply.await)
    }

    async fn startup_request(&self, method: &str, params: Value) -> Result<Value, AcpError> {
        let (id, reply) = self.send_request(method, params)?;
        match tokio::time::timeout(self.startup_timeout, reply).await {
            Ok(outcome) => self.settle(method, outcome),
            Err(_) => {
                lock(&self.shared.pending).remove(&id);
                Err(AcpError::StartupTimeout {
                    seat: self.name().to_string(),
                    method: method.to_string(),
                    after: self.startup_timeout,
                })
            }
        }
    }

    fn send_request(
        &self,
        method: &str,
        params: Value,
    ) -> Result<(u64, oneshot::Receiver<Reply>), AcpError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = oneshot::channel();
        lock(&self.shared.pending).insert(id, tx);
        let sent = self.shared.write(
            &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
            Some(id),
        );
        if !sent {
            lock(&self.shared.pending).remove(&id);
            return Err(self.exited());
        }
        Ok((id, rx))
    }

    fn settle(
        &self,
        method: &str,
        outcome: Result<Reply, oneshot::error::RecvError>,
    ) -> Result<Value, AcpError> {
        match outcome {
            Ok(Ok(result)) => Ok(result),
            Ok(Err(error)) => Err(AcpError::Rpc {
                seat: self.name().to_string(),
                method: method.to_string(),
                error,
            }),
            Err(_) => Err(self.exited()),
        }
    }

    /// SIGTERM to the process group, up to `kill_grace` for the agent to exit,
    /// then SIGKILL to the group so stragglers that ignored SIGTERM die too.
    pub async fn close(mut self) {
        self.shared.close_stdin();
        if self.child.try_wait().ok().flatten().is_none() {
            self.signal(libc::SIGTERM);
            let _ = tokio::time::timeout(self.kill_grace, self.child.wait()).await;
        }
        self.kill().await;
    }

    async fn kill(&mut self) {
        self.signal(libc::SIGKILL);
        let _ = self.child.wait().await;
        self.group_gone = true;
        self.shared.close_stdin();
        lock(&self.shared.pending).clear();
    }

    /// Signals the seat's process group; false when it was not signalled.
    fn signal(&self, signal: i32) -> bool {
        if self.group_gone {
            return false;
        }
        signal_group(self.pgid, signal);
        true
    }

    fn require_session(&self) -> Result<String, AcpError> {
        self.session_id
            .clone()
            .ok_or_else(|| self.protocol("no session; call new_session first"))
    }

    fn protocol(&self, message: &str) -> AcpError {
        AcpError::Protocol {
            seat: self.name().to_string(),
            message: message.to_string(),
        }
    }

    fn exited(&self) -> AcpError {
        AcpError::Exited {
            seat: self.name().to_string(),
        }
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        self.signal(libc::SIGKILL);
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// The next line, invalid UTF-8 replaced; `None` only at EOF or on an IO error.
async fn next_line<R: AsyncBufRead + Unpin>(reader: &mut R) -> Option<String> {
    let mut buf = Vec::new();
    match reader.read_until(b'\n', &mut buf).await {
        Ok(0) | Err(_) => None,
        Ok(_) => {
            if buf.last() == Some(&b'\n') {
                buf.pop();
            }
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            Some(String::from_utf8_lossy(&buf).into_owned())
        }
    }
}

fn signal_group(pgid: i32, signal: i32) {
    if pgid > 1 {
        // SAFETY: killpg only sends a signal; pgid is the group this seat
        // created with process_group(0), never our own group.
        unsafe {
            libc::killpg(pgid, signal);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh_agent(dir: &std::path::Path) -> SeatConfig {
        let script = r#"read l; echo '{"jsonrpc":"2.0","id":1,"result":{}}'; cat >/dev/null"#;
        SeatConfig::new("sh", vec!["sh".into(), "-c".into(), script.into()], dir)
    }

    #[test]
    fn error_display_redacts_secrets() {
        let rpc = AcpError::Rpc {
            seat: "s".into(),
            method: "session/new".into(),
            error: json!({"code": -1, "message": "bad", "data": {"apiKey": "k-rpc", "detail": "Bearer k-bear"}}),
        };
        let spawn = AcpError::Spawn {
            seat: "s".into(),
            command: vec!["agent".into(), "--token".into(), "k-argv".into()],
            source: std::io::Error::other("nope"),
        };
        for err in [rpc, spawn] {
            let text = err.to_string();
            assert!(!text.contains("k-"), "{text}");
            assert!(text.contains("[REDACTED]"), "{text}");
        }
    }

    #[tokio::test]
    async fn a_reaped_group_is_never_signalled_again() {
        let dir = std::env::temp_dir().join(format!("hive-acp-pgid-{}", std::process::id()));
        let mut seat = Seat::spawn(sh_agent(&dir)).await.unwrap();
        assert!(seat.signal(0), "live group can be signalled");
        seat.kill().await;
        assert!(
            !seat.signal(libc::SIGKILL),
            "pgid may already belong to someone else"
        );
        drop(seat);
        let _ = std::fs::remove_dir_all(dir);
    }
}
