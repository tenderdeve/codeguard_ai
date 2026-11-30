//! A scripted ACP agent for tests. Each `session/prompt` text is a JSON
//! script, e.g. `{"op": "echo", "text": "hi"}`; plain text is echoed back.
//!
//! Ops:
//! - `echo {text}`: streams `text` in two chunks, a tool_call and a usage_update.
//! - `hang {on_cancel?}`: never ends the turn; with `on_cancel: true` it ends
//!   with `cancelled` when `session/cancel` arrives, otherwise ignores it.
//! - `grandchild`: spawns `sleep 600`, reports `pid=<n>`, then hangs.
//! - `permission {toolCall?}`: asks the client for permission (with `toolCall`
//!   merged over a default "Write file" call), replies with the outcome.
//! - `room {calls: [{name, arguments}]}`: calls tools on the session's first
//!   HTTP MCP server, replies with the tool texts joined by `\n---\n`.
//! - `model`: replies with the selected model.
//! - `env {keys}`: replies with the subset of `keys` set in its environment.
//! - `stderr {text}`: writes `text` to stderr and echoes it.
//! - `garbage`: writes a non-UTF-8 line to stdout and to stderr, then echoes `ok`.
//! - `deaf`: ends the turn, then never reads stdin again.
//! - `flood {count}`: sends `count` permission requests without reading stdin
//!   until all are written, then replies with how many were answered.
//! - `session`: replies `<session id> loaded=<true|false>`.
//!
//! With `HIVE_FAKE_LOAD_SESSION` set it advertises `loadSession`, names new
//! sessions `fake-session-<pid>`, and answers `session/load` by adopting the
//! given id after replaying one old message chunk.
//!
//! With `HIVE_FAKE_IGNORE=<method>` in its environment the agent never answers
//! that method.
//!
//! With `HIVE_FAKE_DUMP=<file>` it writes `{"mcpServers", "env"}` to that file
//! on `session/new`, `env` holding the variables named in the comma-separated
//! `HIVE_FAKE_DUMP_ENV`. With `HIVE_FAKE_NEW_ERROR` set, `session/new` fails
//! with a message naming the last MCP server's URL.
//!
//! With `HIVE_FAKE_SCRIPT=<file>` a prompt that is not itself a JSON script is
//! matched against the rules in that file, a JSON array of
//! `{"match": <substring>, "times": <n>?, "marker": <file>?, "script": <op>}`.
//! The first rule whose `match` occurs in the prompt and has uses left supplies
//! the script; no match echoes the prompt. A rule with `marker` is used only
//! while that file is missing and creates it, so it fires once across agent
//! processes. A `room` op with a `text` field replies with that text
//! instead of the tool results.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

#[derive(Default)]
struct State {
    session_id: String,
    mcp_servers: Vec<Value>,
    model: String,
    next_id: u64,
    pending: HashMap<u64, oneshot::Sender<Value>>,
    cancel_waiters: Vec<oneshot::Sender<()>>,
    flood: Vec<oneshot::Receiver<Value>>,
    pause: Option<oneshot::Receiver<()>>,
    deaf: bool,
    loaded: bool,
    rules: Vec<Rule>,
}

struct Rule {
    needle: String,
    left: Option<u64>,
    marker: Option<std::path::PathBuf>,
    script: Value,
}

fn load_rules() -> Vec<Rule> {
    let Some(path) = std::env::var_os("HIVE_FAKE_SCRIPT") else {
        return Vec::new();
    };
    let text = std::fs::read_to_string(&path).expect("read HIVE_FAKE_SCRIPT");
    let rules: Vec<Value> = serde_json::from_str(&text).expect("HIVE_FAKE_SCRIPT is a JSON array");
    rules
        .into_iter()
        .map(|rule| Rule {
            needle: rule
                .get("match")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            left: rule.get("times").and_then(Value::as_u64),
            marker: rule
                .get("marker")
                .and_then(Value::as_str)
                .map(std::path::PathBuf::from),
            script: rule.get("script").cloned().unwrap_or(Value::Null),
        })
        .collect()
}

fn scripted(state: &Shared, text: &str) -> Option<Value> {
    let mut s = state.borrow_mut();
    let rule = s.rules.iter_mut().find(|r| {
        text.contains(&r.needle)
            && r.left != Some(0)
            && r.marker.as_ref().is_none_or(|m| !m.exists())
    })?;
    if let Some(left) = rule.left.as_mut() {
        *left -= 1;
    }
    if let Some(marker) = &rule.marker {
        let _ = std::fs::write(marker, "");
    }
    Some(rule.script.clone())
}

enum Outgoing {
    Frame(Value),
    Raw(Vec<u8>),
    Barrier(oneshot::Sender<()>),
}

type Shared = Rc<RefCell<State>>;

#[derive(Clone)]
struct Out(mpsc::UnboundedSender<Outgoing>);

impl Out {
    fn send(&self, message: Value) {
        let _ = self.0.send(Outgoing::Frame(message));
    }

    fn raw(&self, bytes: &[u8]) {
        let _ = self.0.send(Outgoing::Raw(bytes.to_vec()));
    }

    fn barrier(&self) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        let _ = self.0.send(Outgoing::Barrier(tx));
        rx
    }

    fn request(&self, state: &Shared, method: &str, params: Value) -> oneshot::Receiver<Value> {
        let (tx, rx) = oneshot::channel();
        let id = {
            let mut s = state.borrow_mut();
            s.next_id += 1;
            let id = s.next_id;
            s.pending.insert(id, tx);
            id
        };
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        rx
    }

    fn reply(&self, id: &Value, result: Value) {
        self.send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }

    fn update(&self, session_id: &str, update: Value) {
        self.send(json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {"sessionId": session_id, "update": update},
        }));
    }

    fn text(&self, session_id: &str, text: &str) {
        self.update(
            session_id,
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}),
        );
    }
}

fn session_response(session_id: &str) -> Value {
    json!({
        "sessionId": session_id,
        "models": {
            "currentModelId": "fake-sonnet-4",
            "availableModels": [{"modelId": "fake-sonnet-4"}, {"modelId": "fake-opus-4"}],
        },
        "configOptions": [{
            "id": "model",
            "options": [
                {"value": "fake-default"},
                {"group": "small", "options": [{"value": "fake-haiku-4"}]},
            ],
        }],
    })
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let (tx, mut rx) = mpsc::unbounded_channel::<Outgoing>();
    let out = Out(tx);
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(item) = rx.recv().await {
            let bytes = match item {
                Outgoing::Frame(message) => {
                    let mut line = message.to_string();
                    line.push('\n');
                    line.into_bytes()
                }
                Outgoing::Raw(bytes) => bytes,
                Outgoing::Barrier(done) => {
                    let _ = done.send(());
                    continue;
                }
            };
            if stdout.write_all(&bytes).await.is_err() {
                break;
            }
            let _ = stdout.flush().await;
        }
    });
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async move {
            let state: Shared = Rc::new(RefCell::new(State {
                model: "fake-sonnet-4".into(),
                rules: load_rules(),
                ..Default::default()
            }));
            let mut lines = BufReader::new(tokio::io::stdin()).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(message) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                handle(&state, &out, message);
                let pause = state.borrow_mut().pause.take();
                if let Some(pause) = pause {
                    let _ = pause.await;
                }
                if state.borrow().deaf {
                    std::future::pending::<()>().await;
                }
            }
        })
        .await;
    writer.abort();
}

fn load_sessions() -> bool {
    std::env::var_os("HIVE_FAKE_LOAD_SESSION").is_some()
}

fn handle(state: &Shared, out: &Out, message: Value) {
    let id = message.get("id").cloned();
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        let pending = id
            .as_ref()
            .and_then(Value::as_u64)
            .and_then(|id| state.borrow_mut().pending.remove(&id));
        if let Some(tx) = pending {
            let _ = tx.send(message.get("result").cloned().unwrap_or(Value::Null));
        }
        return;
    };
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    if std::env::var("HIVE_FAKE_IGNORE").is_ok_and(|m| m == method) {
        return;
    }
    match (method, id) {
        ("initialize", Some(id)) => {
            let capabilities = if load_sessions() {
                json!({"loadSession": true})
            } else {
                json!({})
            };
            out.reply(
                &id,
                json!({"protocolVersion": 1, "agentCapabilities": capabilities, "authMethods": []}),
            );
        }
        ("session/load", Some(id)) if load_sessions() => {
            let session_id = params
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            {
                let mut s = state.borrow_mut();
                s.session_id = session_id.clone();
                s.loaded = true;
                s.mcp_servers = params
                    .get("mcpServers")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
            }
            out.text(&session_id, "replayed from an earlier session");
            out.reply(&id, session_response(&session_id));
        }
        ("session/new", Some(id)) => {
            let session_id = if load_sessions() {
                format!("fake-session-{}", std::process::id())
            } else {
                "fake-session-1".to_string()
            };
            {
                let mut s = state.borrow_mut();
                s.session_id = session_id.clone();
                s.mcp_servers = params
                    .get("mcpServers")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
            }
            if let Ok(path) = std::env::var("HIVE_FAKE_DUMP") {
                let env: serde_json::Map<String, Value> = std::env::var("HIVE_FAKE_DUMP_ENV")
                    .unwrap_or_default()
                    .split(',')
                    .filter_map(|k| std::env::var(k).ok().map(|v| (k.to_string(), json!(v))))
                    .collect();
                let dump = json!({"mcpServers": params.get("mcpServers"), "env": env});
                let _ = std::fs::write(path, dump.to_string());
            }
            if std::env::var_os("HIVE_FAKE_NEW_ERROR").is_some() {
                let url = params
                    .get("mcpServers")
                    .and_then(Value::as_array)
                    .and_then(|servers| servers.last())
                    .and_then(|server| server.get("url"))
                    .and_then(Value::as_str)
                    .unwrap_or("none");
                out.send(json!({"jsonrpc": "2.0", "id": id,
                    "error": {"code": -32000, "message": format!("cannot reach {url}")}}));
                return;
            }
            let mut response = session_response(&session_id);
            response["echoMeta"] = params.get("_meta").cloned().unwrap_or(Value::Null);
            out.reply(&id, response);
        }
        ("session/set_config_option", Some(id)) => {
            if let Some(value) = params.get("value").and_then(Value::as_str) {
                state.borrow_mut().model = value.to_string();
            }
            out.reply(&id, json!({"configOptions": []}));
        }
        ("session/cancel", None) => {
            for waiter in state.borrow_mut().cancel_waiters.drain(..) {
                let _ = waiter.send(());
            }
        }
        ("session/prompt", Some(id)) => {
            let text = params
                .pointer("/prompt/0/text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let script = serde_json::from_str::<Value>(&text)
                .ok()
                .filter(Value::is_object)
                .or_else(|| scripted(state, &text))
                .unwrap_or_else(|| json!({"op": "echo", "text": text}));
            match script.get("op").and_then(Value::as_str) {
                Some("deaf") => state.borrow_mut().deaf = true,
                Some("flood") => {
                    let count = script.get("count").and_then(Value::as_u64).unwrap_or(1);
                    let session_id = state.borrow().session_id.clone();
                    let options =
                        json!([{"optionId": "once", "name": "Once", "kind": "allow_once"}]);
                    let waits: Vec<_> = (0..count)
                        .map(|_| {
                            out.request(
                                state,
                                "session/request_permission",
                                json!({"sessionId": session_id, "toolCall": {"toolCallId": "t1"}, "options": options}),
                            )
                        })
                        .collect();
                    let mut s = state.borrow_mut();
                    s.flood = waits;
                    s.pause = Some(out.barrier());
                }
                _ => {}
            }
            tokio::task::spawn_local(run_prompt(state.clone(), out.clone(), id, script));
        }
        (_, Some(id)) => out.send(json!({
            "jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": method},
        })),
        _ => {}
    }
}

async fn run_prompt(state: Shared, out: Out, id: Value, script: Value) {
    let session_id = state.borrow().session_id.clone();
    let op = script.get("op").and_then(Value::as_str).unwrap_or("echo");
    let field = |k: &str| {
        script
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let stop = match op {
        "echo" => {
            let text = field("text");
            let mid = text
                .char_indices()
                .nth(text.chars().count() / 2)
                .map_or(0, |(i, _)| i);
            out.update(
                &session_id,
                json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Read file"}),
            );
            out.text(&session_id, &text[..mid]);
            out.text(&session_id, &text[mid..]);
            out.update(
                &session_id,
                json!({"sessionUpdate": "usage_update", "cost": {"amount": 0.25, "currency": "USD"}}),
            );
            "end_turn"
        }
        "hang" => {
            if script.get("on_cancel").and_then(Value::as_bool) != Some(true) {
                std::future::pending::<()>().await;
            }
            let (tx, rx) = oneshot::channel();
            state.borrow_mut().cancel_waiters.push(tx);
            let _ = rx.await;
            "cancelled"
        }
        "grandchild" => {
            #[expect(
                clippy::zombie_processes,
                reason = "left running on purpose: only the client's process-group kill may end it"
            )]
            let child = std::process::Command::new("sleep")
                .arg("600")
                .spawn()
                .expect("spawn sleep");
            out.text(&session_id, &format!("pid={}", child.id()));
            std::future::pending::<()>().await;
            "end_turn"
        }
        "permission" => {
            let mut tool_call = json!({"toolCallId": "t1", "title": "Write file"});
            if let (Some(call), Some(extra)) = (
                tool_call.as_object_mut(),
                script.get("toolCall").and_then(Value::as_object),
            ) {
                call.extend(extra.clone());
            }
            let rx = out.request(
                &state,
                "session/request_permission",
                json!({
                    "sessionId": session_id,
                    "toolCall": tool_call,
                    "options": [
                        {"optionId": "always", "name": "Always", "kind": "allow_always"},
                        {"optionId": "once", "name": "Once", "kind": "allow_once"},
                        {"optionId": "no", "name": "No", "kind": "reject_once"},
                    ],
                }),
            );
            let outcome = rx.await.unwrap_or(Value::Null);
            out.text(&session_id, &outcome.to_string());
            "end_turn"
        }
        "room" => {
            let server = state
                .borrow()
                .mcp_servers
                .first()
                .cloned()
                .unwrap_or(Value::Null);
            let calls = script
                .get("calls")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut texts = Vec::new();
            for call in calls {
                texts.push(match call_mcp_tool(&server, &call).await {
                    Ok(text) => text,
                    Err(err) => format!("ERROR {err}"),
                });
            }
            match script.get("text").and_then(Value::as_str) {
                Some(text) => out.text(&session_id, text),
                None => out.text(&session_id, &texts.join("\n---\n")),
            }
            "end_turn"
        }
        "model" => {
            let model = state.borrow().model.clone();
            out.text(&session_id, &model);
            "end_turn"
        }
        "env" => {
            let keys = script
                .get("keys")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let present: Vec<&str> = keys
                .iter()
                .filter_map(Value::as_str)
                .filter(|k| std::env::var_os(k).is_some())
                .collect();
            out.text(&session_id, &json!(present).to_string());
            "end_turn"
        }
        "stderr" => {
            let text = field("text");
            eprintln!("{text}");
            out.text(&session_id, &text);
            "end_turn"
        }
        "garbage" => {
            out.raw(b"\xff\xfe not utf-8\n");
            {
                use std::io::Write;
                let mut stderr = std::io::stderr();
                let _ = stderr.write_all(b"\xff\xfe stderr not utf-8\n");
                let _ = stderr.flush();
            }
            out.text(&session_id, "ok");
            "end_turn"
        }
        "deaf" => "end_turn",
        "session" => {
            let line = {
                let s = state.borrow();
                format!("{} loaded={}", s.session_id, s.loaded)
            };
            out.text(&session_id, &line);
            "end_turn"
        }
        "flood" => {
            let waits = std::mem::take(&mut state.borrow_mut().flood);
            let mut answered = 0;
            for wait in waits {
                if wait.await.is_ok_and(|v| v.get("outcome").is_some()) {
                    answered += 1;
                }
            }
            out.text(&session_id, &answered.to_string());
            "end_turn"
        }
        other => {
            out.text(&session_id, &format!("unknown op {other}"));
            "refusal"
        }
    };
    out.reply(&id, json!({"stopReason": stop}));
}

async fn call_mcp_tool(server: &Value, call: &Value) -> Result<String, String> {
    let url = server
        .get("url")
        .and_then(Value::as_str)
        .ok_or("no MCP server url")?;
    let mut headers = reqwest::header::HeaderMap::new();
    for header in server
        .get("headers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let (Some(name), Some(value)) = (
            header.get("name").and_then(Value::as_str),
            header.get("value").and_then(Value::as_str),
        ) else {
            continue;
        };
        let name =
            reqwest::header::HeaderName::from_bytes(name.as_bytes()).map_err(|e| e.to_string())?;
        let value = reqwest::header::HeaderValue::from_str(value).map_err(|e| e.to_string())?;
        headers.insert(name, value);
    }
    let client = reqwest::Client::new();
    let post = |body: Value| {
        client
            .post(url)
            .headers(headers.clone())
            .header("Accept", "application/json, text/event-stream")
            .json(&body)
            .send()
    };
    let init = post(json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": "2025-03-26", "capabilities": {},
                   "clientInfo": {"name": "hive-fake-agent", "version": "0"}},
    }))
    .await
    .map_err(|e| e.to_string())?;
    if !init.status().is_success() {
        return Err(format!("initialize: HTTP {}", init.status()));
    }
    let response = post(json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": {"name": call.get("name"), "arguments": call.get("arguments").cloned().unwrap_or(json!({}))},
    }))
    .await
    .map_err(|e| e.to_string())?;
    let status = response.status();
    let body = response.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("HTTP {status}: {body}"));
    }
    let message = parse_body(&body).ok_or_else(|| format!("unparseable reply: {body}"))?;
    if let Some(error) = message.get("error") {
        return Err(error.to_string());
    }
    let text = message
        .pointer("/result/content/0/text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if message.pointer("/result/isError").and_then(Value::as_bool) == Some(true) {
        return Err(text);
    }
    Ok(text)
}

/// A JSON reply, or the last `data:` frame of an SSE reply.
fn parse_body(body: &str) -> Option<Value> {
    serde_json::from_str(body).ok().or_else(|| {
        body.lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .filter_map(|d| serde_json::from_str::<Value>(d.trim()).ok())
            .rfind(|v| v.get("id").is_some())
    })
}
