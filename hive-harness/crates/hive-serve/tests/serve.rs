use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use hive_serve::{HiveServer, ListenConfig, ServeConfig, ServeError};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

const TOKEN: &str = "test-token-0123456789";

/// `target/<profile>/hive-fake-agent`, built on first use if missing.
fn fake_agent() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        let exe = std::env::current_exe().expect("test exe");
        let profile_dir = exe
            .parent()
            .and_then(Path::parent)
            .expect("target/<profile>/deps");
        let path = profile_dir.join("hive-fake-agent");
        if !path.exists() {
            let cargo = option_env!("CARGO").unwrap_or("cargo");
            let status = Command::new(cargo)
                .args(["build", "-p", "hive-fake-agent"])
                .status()
                .expect("run cargo build");
            assert!(status.success(), "cannot build hive-fake-agent");
        }
        path
    })
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

async fn eventually<T>(limit: Duration, mut probe: impl AsyncFnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if let Some(value) = probe().await {
            return Some(value);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    None
}

/// A temp tree: `playbooks/`, `work/` (the workspace root, with `ws/`) and `runs/`.
struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for sub in ["playbooks", "work/ws", "runs", "elsewhere"] {
            std::fs::create_dir_all(dir.path().join(sub)).unwrap();
        }
        Self { dir }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }

    fn config(&self, max_concurrent: usize) -> ServeConfig {
        ServeConfig {
            playbooks: vec![self.path("playbooks")],
            out: self.path("runs"),
            workspace_root: Some(self.path("work")),
            max_concurrent,
            var_files: Vec::new(),
        }
    }

    /// Writes a playbook whose seats all run the fake agent with `rules`.
    fn playbook(&self, file: &str, name: &str, rules: Value, body: &str) -> PathBuf {
        let rules_path = self.path(&format!("playbooks/{name}.rules.json"));
        std::fs::write(&rules_path, rules.to_string()).unwrap();
        let path = self.path(&format!("playbooks/{file}"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            format!(
                r#"schema = "hive.playbook/1"
name = "{name}"
description = "fake seats: {name}"
[defaults]
command = [{fake:?}]
env = {{ HIVE_FAKE_SCRIPT = {rules:?} }}
cancel_grace = 0.5
kill_grace = 1
startup_timeout = 10
{body}"#,
                fake = fake_agent().display().to_string(),
                rules = rules_path.display().to_string(),
            ),
        )
        .unwrap();
        path
    }

    /// `flow`: two workers answer, a keeper writes a ledger, a writer reports.
    fn flow(&self) -> PathBuf {
        let ledger =
            r#"{"items": [{"id": "A1", "title": "first"}, {"id": "A2", "title": "second"}]}"#;
        self.playbook(
            "flow.toml",
            "flow",
            json!([
                {"match": "Answer", "script": {"op": "echo", "text": "answer ".repeat(400)}},
                {"match": "List", "script": {"op": "echo", "text": ledger}},
                {"match": "Report", "script": {"op": "echo", "text": "# Report\nA1 and A2 hold."}},
            ]),
            r#"
[serve]
client_vars = ["topic"]
[vars]
topic = "none"
[[seats]]
name = "w1"
role = "worker"
[[seats]]
name = "w2"
role = "worker"
[[seats]]
name = "lead"
role = "lead"
[prompts]
answer = "Answer: {brief} ({topic})"
list = "List the items."
report = "Report on {ledger_count} items."
[[phases]]
kind = "round"
roles = ["worker"]
prompt = "answer"
[[phases]]
kind = "ledger"
seat = "lead"
prompt = "list"
required = ["title"]
[[phases]]
kind = "report"
seat = "lead"
prompt = "report"
output = "result.md"
"#,
        )
    }

    /// `stall`: one turn that answers, then one that never ends.
    fn stall(&self, op: &str) -> PathBuf {
        self.playbook(
            "stall.toml",
            "stall",
            json!([
                {"match": "first", "script": {"op": "echo", "text": "ok"}},
                {"match": "second", "script": {"op": op}},
            ]),
            r#"
[[seats]]
name = "w"
role = "worker"
[prompts]
first = "first"
second = "second"
[[phases]]
kind = "prompt"
id = "one"
seat = "w"
prompt = "first"
[[phases]]
kind = "prompt"
id = "two"
seat = "w"
prompt = "second"
"#,
        )
    }

    async fn serve(&self, max_concurrent: usize) -> HiveServer {
        HiveServer::bind(self.config(max_concurrent), listen())
            .await
            .unwrap()
    }
}

fn listen() -> ListenConfig {
    ListenConfig {
        port: 0,
        token: TOKEN.into(),
        ..Default::default()
    }
}

struct Client {
    http: reqwest::Client,
    url: String,
    id: u64,
}

impl Client {
    fn new(server: &HiveServer) -> Self {
        Self {
            http: reqwest::Client::new(),
            url: server.url(),
            id: 0,
        }
    }

    async fn raw(&mut self, token: Option<&str>, host: Option<&str>, body: Value) -> (u16, Value) {
        let mut request = self
            .http
            .post(&self.url)
            .header("Accept", "application/json, text/event-stream")
            .json(&body);
        if let Some(token) = token {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        if let Some(host) = host {
            request = request.header("Host", host);
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let text = response.text().await.unwrap();
        (
            status,
            serde_json::from_str(&text).unwrap_or(Value::String(text)),
        )
    }

    async fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let body = json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params});
        let (status, reply) = self.raw(Some(TOKEN), None, body).await;
        assert_eq!(status, 200, "{reply}");
        reply
    }

    /// Calls a tool; returns (is_error, text).
    async fn call(&mut self, name: &str, args: Value) -> (bool, String) {
        let reply = self
            .rpc("tools/call", json!({"name": name, "arguments": args}))
            .await;
        let result = &reply["result"];
        let text = result["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("{reply}"))
            .to_string();
        (result["isError"] == true, text)
    }

    async fn ok(&mut self, name: &str, args: Value) -> String {
        let (error, text) = self.call(name, args).await;
        assert!(!error, "{name} failed: {text}");
        text
    }

    async fn json(&mut self, name: &str, args: Value) -> Value {
        serde_json::from_str(&self.ok(name, args).await).unwrap()
    }

    async fn err(&mut self, name: &str, args: Value) -> String {
        let (error, text) = self.call(name, args).await;
        assert!(error, "{name} should fail: {text}");
        text
    }

    async fn start(&mut self, playbook: &str) -> String {
        let started = self
            .json(
                "run_start",
                json!({"playbook": playbook, "workspace": "ws"}),
            )
            .await;
        started["run_id"].as_str().unwrap().to_string()
    }

    async fn status(&mut self, id: &str) -> Value {
        self.json("run_status", json!({"run_id": id})).await
    }

    async fn wait_done(&mut self, id: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let status = self.status(id).await;
            if status["running"] == false {
                return status;
            }
            assert!(Instant::now() < deadline, "run did not finish: {status}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Waits until the seat `w` has had one turn and phase `two` is open.
    async fn wait_stalled(&mut self, id: &str) -> Value {
        let mut client = Self {
            http: self.http.clone(),
            url: self.url.clone(),
            id: 1000,
        };
        eventually(Duration::from_secs(20), async || {
            let status = client.status(id).await;
            (status["seats"]["w"]["turns"] == 1 && status["current_phase"]["phase"] == "two")
                .then_some(status)
        })
        .await
        .expect("run reached its stalled turn")
    }
}

fn seat_pids(run_dir: &Path) -> Vec<i32> {
    std::fs::read_to_string(run_dir.join("events.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|e| e["event"] == "seat_open")
        .map(|e| e["fields"]["pid"].as_i64().unwrap() as i32)
        .collect()
}

fn grandchild(run_dir: &Path, seat: &str) -> Option<i32> {
    let log = std::fs::read_to_string(run_dir.join(format!("acp-{seat}.jsonl"))).ok()?;
    let tail = log.split("pid=").nth(1)?;
    tail.chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .ok()
}

async fn all_dead(pids: &[i32]) -> bool {
    eventually(Duration::from_secs(5), async || {
        pids.iter().all(|p| !alive(*p)).then_some(())
    })
    .await
    .is_some()
}

#[tokio::test]
async fn a_server_needs_a_long_enough_token() {
    let fx = Fixture::new();
    for (token, short) in [("", false), ("   ", false), ("short", true)] {
        let listen = ListenConfig {
            port: 0,
            token: token.into(),
            ..Default::default()
        };
        match HiveServer::bind(fx.config(1), listen).await {
            Err(ServeError::NoToken) => assert!(!short),
            Err(ServeError::ShortToken) => assert!(short),
            Err(other) => panic!("{other}"),
            Ok(_) => panic!("started with token {token:?}"),
        }
    }
}

#[tokio::test]
async fn requests_need_the_bearer_token_and_a_loopback_host() {
    let fx = Fixture::new();
    let server = fx.serve(1).await;
    assert!(server.addr().ip().is_loopback());
    let mut client = Client::new(&server);
    let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
    for token in [None, Some("wrong-token-0123456789"), Some("")] {
        let (status, _) = client.raw(token, None, list.clone()).await;
        assert_eq!(status, 401, "token {token:?}");
    }
    let (status, _) = client
        .raw(Some(TOKEN), Some("evil.example"), list.clone())
        .await;
    assert_eq!(status, 403);

    let init = client
        .rpc(
            "initialize",
            json!({"protocolVersion": "2025-03-26", "capabilities": {},
                   "clientInfo": {"name": "t", "version": "0"}}),
        )
        .await;
    assert_eq!(init.pointer("/result/serverInfo/name").unwrap(), "hive");
    let tools = client.rpc("tools/list", json!({})).await;
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "playbook_list",
            "playbook_validate",
            "run_start",
            "run_status",
            "run_events",
            "run_room",
            "run_result",
            "run_resume",
            "run_replay",
            "run_cancel"
        ]
    );
    server.shutdown(CancellationToken::new()).await;
}

#[tokio::test]
async fn playbooks_are_listed_and_validated_by_name_or_path() {
    let fx = Fixture::new();
    fx.flow();
    fx.playbook(
        "nested/broken.toml",
        "broken",
        json!([]),
        "[[phases]]\nkind = \"vote\"\n",
    );
    std::fs::write(
        fx.path("playbooks/other.toml"),
        "title = \"not a playbook\"",
    )
    .unwrap();
    std::fs::write(
        fx.path("elsewhere/outside.toml"),
        "schema = \"hive.playbook/1\"\nname = \"outside\"",
    )
    .unwrap();
    let server = fx.serve(1).await;
    let mut client = Client::new(&server);

    let list = client.json("playbook_list", json!({})).await;
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 2, "{list:?}");
    let flow = list.iter().find(|p| p["name"] == "flow").unwrap();
    assert_eq!(flow["seats"], 3);
    assert_eq!(flow["phases"], 3);
    assert_eq!(flow["valid"], true);
    assert_eq!(flow["description"], "fake seats: flow");
    let broken = list.iter().find(|p| p["name"] == "broken").unwrap();
    assert_eq!(broken["valid"], false);

    let ok = client
        .json("playbook_validate", json!({"playbook": "flow"}))
        .await;
    assert_eq!(ok["ok"], true, "{ok}");
    let bad = client
        .json(
            "playbook_validate",
            json!({"playbook": "nested/broken.toml"}),
        )
        .await;
    assert_eq!(bad["ok"], false);
    let errors = bad["errors"].as_array().unwrap();
    assert!(
        errors
            .iter()
            .any(|e| e.as_str().unwrap().contains("unknown phase kind")),
        "{bad}"
    );

    for wanted in [
        "../elsewhere/outside.toml",
        fx.path("elsewhere/outside.toml").to_str().unwrap(),
        "nested/../flow.toml",
    ] {
        let err = client
            .err("playbook_validate", json!({"playbook": wanted}))
            .await;
        assert!(
            err.contains("'..'") || err.contains("not a file under the playbook roots"),
            "{wanted}: {err}"
        );
    }
    let err = client
        .err("playbook_validate", json!({"playbook": "nope"}))
        .await;
    assert!(err.contains("no playbook named"), "{err}");
    server.shutdown(CancellationToken::new()).await;
}

#[tokio::test]
async fn a_run_started_over_mcp_completes_with_paged_events_and_a_result() {
    let fx = Fixture::new();
    fx.flow();
    let server = fx.serve(1).await;
    let mut client = Client::new(&server);
    let started = client
        .json(
            "run_start",
            json!({"playbook": "flow", "workspace": "ws", "brief": "check the docs",
                   "vars": {"topic": "glossary"}}),
        )
        .await;
    let id = started["run_id"].as_str().unwrap().to_string();
    assert!(id.contains("-flow-"), "{id}");
    let run_dir = PathBuf::from(started["run_dir"].as_str().unwrap());
    assert!(run_dir.starts_with(fx.path("runs").canonicalize().unwrap()));

    let status = client.wait_done(&id).await;
    assert_eq!(status["stop_reason"], "completed", "{status}");
    assert_eq!(status["seats"]["w1"]["turns"], 1);
    assert_eq!(status["seats"]["lead"]["turns"], 2);
    assert!(status["seats"]["lead"]["cost_usd"].as_f64().unwrap() > 0.0);
    assert_eq!(status["phases_done"], 3);
    assert!(status["current_phase"].is_null());
    assert!(status["elapsed_secs"].is_number());

    let rows = std::fs::read_to_string(run_dir.join("events.jsonl"))
        .unwrap()
        .lines()
        .count();
    let mut since = 0;
    let mut seen = 0;
    let mut pages = 0;
    loop {
        let page = client
            .ok(
                "run_events",
                json!({"run_id": id, "since": since, "max_chars": 1000}),
            )
            .await;
        pages += 1;
        let got: Vec<Value> = page
            .lines()
            .filter(|l| l.starts_with('{'))
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert!(!got.is_empty());
        if seen == 0 {
            assert_eq!(got[0]["event"], "run_start");
        }
        seen += got.len();
        if page.ends_with("END of events.") {
            break;
        }
        let next = page.rsplit("since=").next().unwrap();
        since = next
            .chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse()
            .unwrap();
        assert_eq!(since, seen);
    }
    assert_eq!(seen, rows);
    assert!(pages > 2, "a 1000-char page splits {rows} rows");
    let tail = client
        .ok("run_events", json!({"run_id": id, "since": rows}))
        .await;
    assert_eq!(tail, "(no new events)\n\nEND of events.");

    let result = client.json("run_result", json!({"run_id": id})).await;
    assert_eq!(result["stop_reason"], "completed");
    assert_eq!(result["report"]["file"], "result.md");
    assert_eq!(result["report"]["text"], "# Report\nA1 and A2 hold.");
    assert_eq!(result["ledger"]["entries"][1]["id"], "A2");
    assert_eq!(result["run"]["brief"], "check the docs");
    let capped = client
        .json("run_result", json!({"run_id": id, "max_chars": 1000}))
        .await;
    assert_eq!(capped["report"]["truncated"], false);

    let answer = std::fs::read_to_string(run_dir.join("acp-w1.jsonl")).unwrap();
    assert!(answer.contains("Answer: check the docs (glossary)"));
    server.shutdown(CancellationToken::new()).await;
}

#[tokio::test]
async fn status_shows_a_running_run_and_cancel_leaves_no_processes() {
    let fx = Fixture::new();
    fx.stall("grandchild");
    let server = fx.serve(1).await;
    let mut client = Client::new(&server);
    let id = client.start("stall").await;
    let live = client.wait_stalled(&id).await;
    assert_eq!(live["running"], true);
    assert_eq!(live["stop_reason"], "running");
    assert_eq!(live["current_phase"]["kind"], "prompt");
    assert_eq!(live["seats"]["w"]["alive"], true);
    let page = client.ok("run_events", json!({"run_id": id})).await;
    assert!(page.contains("the run is still going"), "{page}");

    let run_dir = PathBuf::from(live["run_dir"].as_str().unwrap());
    let child = eventually(Duration::from_secs(10), async || grandchild(&run_dir, "w"))
        .await
        .expect("grandchild started");
    let mut pids = seat_pids(&run_dir);
    pids.push(child);
    assert!(pids.iter().all(|p| alive(*p)));

    let cancel = client.json("run_cancel", json!({"run_id": id})).await;
    assert_eq!(cancel["cancel"], "requested");
    let done = client.wait_done(&id).await;
    assert_eq!(done["stop_reason"], "interrupted");
    assert!(all_dead(&pids).await, "left running: {pids:?}");
    let again = client.json("run_cancel", json!({"run_id": id})).await;
    assert_eq!(again["cancel"], "not running");
    let run: Value =
        serde_json::from_str(&std::fs::read_to_string(run_dir.join("run.json")).unwrap()).unwrap();
    assert_eq!(run["stop_reason"], "interrupted");
    server.shutdown(CancellationToken::new()).await;
}

#[tokio::test]
async fn a_second_cancel_kills_a_seat_that_ignores_sigterm() {
    let fx = Fixture::new();
    let rules = fx.path("playbooks/deaf.rules.json");
    std::fs::write(
        &rules,
        json!([{"match": "work", "script": {"op": "hang"}}]).to_string(),
    )
    .unwrap();
    let deaf = format!("trap '' TERM; {}; sleep 600", fake_agent().display());
    std::fs::write(
        fx.path("playbooks/deaf.toml"),
        format!(
            r#"schema = "hive.playbook/1"
name = "deaf"
[defaults]
command = ["sh", "-c", {deaf:?}]
env = {{ HIVE_FAKE_SCRIPT = {rules:?} }}
cancel_grace = 0.5
kill_grace = 60
[[seats]]
name = "deaf"
role = "worker"
[prompts]
work = "work"
[[phases]]
kind = "prompt"
seat = "deaf"
prompt = "work"
"#,
            rules = rules.display().to_string(),
        ),
    )
    .unwrap();
    let server = fx.serve(1).await;
    let mut client = Client::new(&server);
    let id = client.start("deaf").await;
    let run_dir = fx.path("runs").canonicalize().unwrap().join(&id);
    let pid = eventually(Duration::from_secs(20), async || {
        let prompted = std::fs::read_to_string(run_dir.join("acp-deaf.jsonl"))
            .ok()?
            .contains("session/prompt");
        prompted
            .then(|| seat_pids(&run_dir))
            .and_then(|p| p.first().copied())
    })
    .await
    .expect("seat prompted");

    client.json("run_cancel", json!({"run_id": id})).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let status = client.status(&id).await;
    assert_eq!(status["running"], true, "closing waits for kill_grace");
    assert_eq!(status["cancel"], "requested");
    let forced = client.json("run_cancel", json!({"run_id": id})).await;
    assert_eq!(forced["cancel"], "forced");
    let done = client.wait_done(&id).await;
    assert_eq!(done["stop_reason"], "interrupted");
    assert!(all_dead(&[pid]).await);
    server.shutdown(CancellationToken::new()).await;
}

#[tokio::test]
async fn max_concurrent_refuses_extra_runs_until_one_ends() {
    let fx = Fixture::new();
    fx.stall("hang");
    let server = fx.serve(1).await;
    let mut client = Client::new(&server);
    let first = client.start("stall").await;
    let err = client
        .err("run_start", json!({"playbook": "stall", "workspace": "ws"}))
        .await;
    assert!(err.contains("already running (max 1)"), "{err}");
    client.json("run_cancel", json!({"run_id": first})).await;
    client.wait_done(&first).await;
    let second = client.start("stall").await;
    assert_ne!(first, second);
    server.shutdown(CancellationToken::new()).await;
    let status = Client::status_on_disk(&fx, &second);
    assert_eq!(status["stop_reason"], "interrupted");
}

impl Client {
    fn status_on_disk(fx: &Fixture, id: &str) -> Value {
        let path = fx.path("runs").join(id).join("run.json");
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }
}

#[cfg(unix)]
#[tokio::test]
async fn workspaces_outside_the_root_or_with_traversal_are_refused() {
    let fx = Fixture::new();
    fx.flow();
    std::fs::write(fx.path("work/file.txt"), "x").unwrap();
    let server = fx.serve(4).await;
    let mut client = Client::new(&server);
    let outside = fx.path("elsewhere");
    let cases = [
        ("../elsewhere", "'..'"),
        ("ws/../../elsewhere", "'..'"),
        (outside.to_str().unwrap(), "outside the workspace root"),
        ("missing", "not a directory"),
        ("file.txt", "not a directory"),
        ("", "empty"),
    ];
    for (workspace, expected) in cases {
        let err = client
            .err(
                "run_start",
                json!({"playbook": "flow", "workspace": workspace}),
            )
            .await;
        assert!(err.contains(expected), "{workspace:?}: {err}");
    }
    let err = client
        .err(
            "run_start",
            json!({"playbook": "../flow.toml", "workspace": "ws"}),
        )
        .await;
    assert!(err.contains("'..'"), "{err}");
    std::os::unix::fs::symlink(&outside, fx.path("work/link")).unwrap();
    let err = client
        .err(
            "run_start",
            json!({"playbook": "flow", "workspace": "link"}),
        )
        .await;
    assert!(err.contains("outside the workspace root"), "{err}");
    let absolute = fx.path("work/ws");
    let ok = client
        .json(
            "run_start",
            json!({"playbook": "flow", "workspace": absolute.to_str().unwrap()}),
        )
        .await;
    let id = ok["run_id"].as_str().unwrap().to_string();
    client.wait_done(&id).await;
    assert!(server.runs().run_ids() == [id]);
    server.shutdown(CancellationToken::new()).await;
}

#[tokio::test]
async fn without_a_workspace_root_a_workspace_must_be_absolute() {
    let fx = Fixture::new();
    fx.flow();
    let mut config = fx.config(1);
    config.workspace_root = None;
    let server = HiveServer::bind(config, listen()).await.unwrap();
    let mut client = Client::new(&server);
    let err = client
        .err("run_start", json!({"playbook": "flow", "workspace": "ws"}))
        .await;
    assert!(err.contains("must be absolute"), "{err}");
    let ok = client
        .json(
            "run_start",
            json!({"playbook": "flow", "workspace": fx.path("elsewhere").to_str().unwrap()}),
        )
        .await;
    client.wait_done(ok["run_id"].as_str().unwrap()).await;
    server.shutdown(CancellationToken::new()).await;
}

#[tokio::test]
async fn a_restarted_server_indexes_earlier_runs() {
    let fx = Fixture::new();
    fx.flow();
    fx.stall("hang");
    let server = fx.serve(2).await;
    let mut client = Client::new(&server);
    let done = client.start("flow").await;
    client.wait_done(&done).await;
    let stalled = client.start("stall").await;
    client.wait_stalled(&stalled).await;
    let stalled_dir = fx.path("runs").canonicalize().unwrap().join(&stalled);
    let pids = seat_pids(&stalled_dir);
    server.shutdown(CancellationToken::new()).await;
    assert!(
        all_dead(&pids).await,
        "shutdown closed the live run's seats"
    );
    std::fs::create_dir_all(fx.path("runs/not-a-run")).unwrap();

    let server = fx.serve(1).await;
    let mut ids = server.runs().run_ids();
    ids.sort();
    let mut expected = vec![done.clone(), stalled.clone()];
    expected.sort();
    assert_eq!(ids, expected);
    let mut client = Client::new(&server);
    let status = client.status(&done).await;
    assert_eq!(status["running"], false);
    assert_eq!(status["stop_reason"], "completed");
    assert_eq!(status["seats"]["lead"]["turns"], 2);
    assert!(status["elapsed_secs"].is_number());
    let status = client.status(&stalled).await;
    assert_eq!(status["stop_reason"], "interrupted");
    let result = client.json("run_result", json!({"run_id": done})).await;
    assert_eq!(result["report"]["text"], "# Report\nA1 and A2 hold.");
    let page = client.ok("run_events", json!({"run_id": done})).await;
    assert!(page.ends_with("END of events."));
    let cancel = client.json("run_cancel", json!({"run_id": done})).await;
    assert_eq!(cancel["cancel"], "not running");
    let err = client.err("run_status", json!({"run_id": "nope"})).await;
    assert!(err.contains("no run"), "{err}");
    server.shutdown(CancellationToken::new()).await;
}

#[tokio::test]
async fn a_run_json_left_running_is_reported_as_stale() {
    let fx = Fixture::new();
    let dir = fx.path("runs/20260101T000000Z-crashed-abcdef");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("run.json"),
        json!({"stop_reason": "running", "phases": [{"phase": "p", "kind": "prompt",
               "started_at": "x", "ended_at": null}], "seats": {}})
        .to_string(),
    )
    .unwrap();
    let server = fx.serve(1).await;
    let mut client = Client::new(&server);
    let status = client.status("20260101T000000Z-crashed-abcdef").await;
    assert_eq!(status["running"], false);
    assert_eq!(status["stale"], true);
    assert_eq!(status["current_phase"]["phase"], "p");
    server.shutdown(CancellationToken::new()).await;
}

#[tokio::test]
async fn run_start_vars_carry_tables_and_flags() {
    let fx = Fixture::new();
    fx.playbook(
        "opt.toml",
        "opt",
        json!([{"match": "Look", "script": {"op": "echo", "text": "seen"}}]),
        r#"
[serve]
client_vars = ["extra"]
[vars]
extra = "false"
[[seats]]
name = "w"
role = "worker"
[[seats]]
name = "x"
role = "extra"
when = "extra"
[prompts]
look = "Look at {facet.$seat}."
[[phases]]
kind = "round"
roles = ["worker"]
prompt = "look"
[[phases]]
kind = "round"
roles = ["extra"]
prompt = "look"
when = "extra"
"#,
    );
    let server = fx.serve(1).await;
    let mut client = Client::new(&server);
    let err = client
        .err("run_start", json!({"playbook": "opt", "workspace": "ws"}))
        .await;
    assert!(err.contains("{facet.$seat}"), "{err}");
    for (flag, seats) in [(false, 1), (true, 2)] {
        let started = client
            .json(
                "run_start",
                json!({"playbook": "opt", "workspace": "ws",
                       "vars": {"extra": flag, "facet": {"w": "the parser", "x": "the cache"}}}),
            )
            .await;
        let id = started["run_id"].as_str().unwrap().to_string();
        let done = client.wait_done(&id).await;
        assert_eq!(done["stop_reason"], "completed", "{done}");
        assert_eq!(done["seats"].as_object().unwrap().len(), seats);
        let run_dir = PathBuf::from(started["run_dir"].as_str().unwrap());
        let log = std::fs::read_to_string(run_dir.join("acp-w.jsonl")).unwrap();
        assert!(log.contains("Look at the parser."));
        if flag {
            let log = std::fs::read_to_string(run_dir.join("acp-x.jsonl")).unwrap();
            assert!(log.contains("Look at the cache."));
        }
    }
    server.shutdown(CancellationToken::new()).await;
}

#[tokio::test]
async fn client_vars_cannot_reach_launch_templates_or_playbook_vars_unless_allowed() {
    let fx = Fixture::new();
    let dump = fx.path("dump.json");
    let rules = fx.path("playbooks/inj.rules.json");
    std::fs::write(
        &rules,
        json!([{"match": "Hi", "script": {"op": "echo", "text": "ok"}}]).to_string(),
    )
    .unwrap();
    std::fs::write(
        fx.path("playbooks/inj.toml"),
        format!(
            r#"schema = "hive.playbook/1"
name = "inj"
[defaults]
command = [{fake:?}]
startup_timeout = 10
mcp = [{{ name = "tool", command = "sh", args = ["-c", "exec mytool --dir {{dir}}"], env = [] }}]
[defaults.env]
HIVE_FAKE_SCRIPT = {rules:?}
TOOL_DIR = "{{dir}}"
DESK = "{{desk_key}}"
HIVE_FAKE_DUMP = {dump:?}
HIVE_FAKE_DUMP_ENV = "TOOL_DIR,DESK"
[serve]
client_vars = ["desk_key", "extra"]
[vars]
dir = "/opt/tools"
topic = "default topic"
extra = "false"
desk_key = ""
[[seats]]
name = "a"
role = "w"
[[seats]]
name = "x"
role = "x"
when = "extra"
[prompts]
p = "Hi {{topic}}"
[[phases]]
kind = "prompt"
seat = "a"
prompt = "p"
[[phases]]
kind = "prompt"
seat = "x"
prompt = "p"
when = "extra"
"#,
            fake = fake_agent().display().to_string(),
            rules = rules.display().to_string(),
            dump = dump.display().to_string(),
        ),
    )
    .unwrap();
    let server = fx.serve(1).await;
    let mut client = Client::new(&server);
    for (vars, named) in [
        (json!({"dir": "/tmp; rm -rf ~"}), "dir"),
        (json!({"topic": "other"}), "topic"),
    ] {
        let err = client
            .err(
                "run_start",
                json!({"playbook": "inj", "workspace": "ws", "vars": vars}),
            )
            .await;
        assert!(err.contains(&format!("{named:?}")), "{err}");
        assert!(err.contains("client_vars"), "{err}");
    }
    let started = client
        .json(
            "run_start",
            json!({"playbook": "inj", "workspace": "ws",
                   "vars": {"desk_key": "k-123", "extra": "true", "note": "free"}}),
        )
        .await;
    let id = started["run_id"].as_str().unwrap().to_string();
    let done = client.wait_done(&id).await;
    assert_eq!(done["stop_reason"], "completed", "{done}");
    assert_eq!(done["seats"].as_object().unwrap().len(), 2);
    let dump: Value = serde_json::from_str(&std::fs::read_to_string(&dump).unwrap()).unwrap();
    assert_eq!(
        dump["env"],
        json!({"TOOL_DIR": "/opt/tools", "DESK": "k-123"})
    );
    server.shutdown(CancellationToken::new()).await;
}

#[tokio::test]
async fn run_result_redacts_the_runs_secrets_from_report_and_ledger() {
    let fx = Fixture::new();
    let ledger = r#"{"items": [{"id": "A1", "title": "leaked k-secret-1"}]}"#;
    fx.playbook(
        "leak.toml",
        "leak",
        json!([
            {"match": "List", "script": {"op": "echo", "text": ledger}},
            {"match": "Report", "script": {"op": "echo", "text": "A1: the key k-secret-1 leaked"}},
        ]),
        r#"
[serve]
client_vars = ["desk_key"]
[vars]
desk_key = ""
[[seats]]
name = "lead"
role = "lead"
env = { DESK = "{desk_key}" }
[prompts]
list = "List the items."
report = "Report."
[[phases]]
kind = "ledger"
seat = "lead"
prompt = "list"
[[phases]]
kind = "report"
seat = "lead"
prompt = "report"
"#,
    );
    let server = fx.serve(1).await;
    let mut client = Client::new(&server);
    let started = client
        .json(
            "run_start",
            json!({"playbook": "leak", "workspace": "ws", "vars": {"desk_key": "k-secret-1"}}),
        )
        .await;
    let id = started["run_id"].as_str().unwrap().to_string();
    client.wait_done(&id).await;
    let result = client.ok("run_result", json!({"run_id": id})).await;
    assert!(!result.contains("k-secret-1"), "{result}");
    let result: Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["report"]["text"], "A1: the key [REDACTED] leaked");
    assert_eq!(result["ledger"]["entries"][0]["title"], "leaked [REDACTED]");
    server.shutdown(CancellationToken::new()).await;
}

#[tokio::test]
async fn a_browser_origin_is_refused_and_no_origin_is_fine() {
    let fx = Fixture::new();
    let server = fx.serve(1).await;
    let http = reqwest::Client::new();
    let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
    let send = |origin: Option<&'static str>| {
        let mut request = http
            .post(server.url())
            .header("Accept", "application/json, text/event-stream")
            .header("Authorization", format!("Bearer {TOKEN}"))
            .json(&list);
        if let Some(origin) = origin {
            request = request.header("Origin", origin);
        }
        request.send()
    };
    for origin in ["http://evil.example", "http://localhost:3000", "null"] {
        let status = send(Some(origin)).await.unwrap().status().as_u16();
        assert_eq!(status, 403, "{origin}");
    }
    assert_eq!(send(None).await.unwrap().status().as_u16(), 200);
    server.shutdown(CancellationToken::new()).await;
}

#[cfg(unix)]
#[tokio::test]
async fn workspaces_may_not_overlap_playbook_roots_or_the_run_directory() {
    let fx = Fixture::new();
    fx.flow();
    let mut config = fx.config(1);
    config.workspace_root = None;
    let server = HiveServer::bind(config, listen()).await.unwrap();
    let mut client = Client::new(&server);
    std::fs::create_dir_all(fx.path("runs/inside")).unwrap();
    std::fs::create_dir_all(fx.path("playbooks/inside")).unwrap();
    for ws in ["playbooks", "playbooks/inside", "runs", "runs/inside", ""] {
        let path = fx.path(ws);
        let err = client
            .err(
                "run_start",
                json!({"playbook": "flow", "workspace": path.to_str().unwrap()}),
            )
            .await;
        assert!(err.contains("overlaps"), "{ws:?}: {err}");
    }
    server.shutdown(CancellationToken::new()).await;

    let mut config = fx.config(1);
    config.workspace_root = None;
    let open = ListenConfig {
        bind: "0.0.0.0".parse().unwrap(),
        ..listen()
    };
    match HiveServer::bind(config, open).await {
        Err(err) => assert!(err.to_string().contains("--workspace-root"), "{err}"),
        Ok(_) => panic!("a non-loopback bind needs a workspace root"),
    }
}

#[cfg(unix)]
#[tokio::test]
async fn run_files_are_not_read_through_symlinks() {
    let fx = Fixture::new();
    fx.flow();
    std::fs::write(fx.path("elsewhere/secret.txt"), "OUTSIDE-DATA").unwrap();
    let server = fx.serve(1).await;
    let mut client = Client::new(&server);
    let id = client.start("flow").await;
    client.wait_done(&id).await;
    let run_dir = fx.path("runs").canonicalize().unwrap().join(&id);
    for file in ["result.md", "ledger.json", "events.jsonl"] {
        std::fs::remove_file(run_dir.join(file)).unwrap();
        std::os::unix::fs::symlink(fx.path("elsewhere/secret.txt"), run_dir.join(file)).unwrap();
    }
    let result = client.ok("run_result", json!({"run_id": id})).await;
    assert!(!result.contains("OUTSIDE-DATA"), "{result}");
    let events = client.ok("run_events", json!({"run_id": id})).await;
    assert!(!events.contains("OUTSIDE-DATA"), "{events}");
    server.shutdown(CancellationToken::new()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_run_starts_respect_max_concurrent() {
    let fx = Fixture::new();
    fx.stall("hang");
    let server = fx.serve(2).await;
    let url = server.url();
    let starts = (0..8).map(|i| {
        let url = url.clone();
        tokio::spawn(async move {
            let mut client = Client {
                http: reqwest::Client::new(),
                url,
                id: i * 100,
            };
            client
                .call("run_start", json!({"playbook": "stall", "workspace": "ws"}))
                .await
        })
    });
    let mut accepted = 0;
    for start in starts.collect::<Vec<_>>() {
        let (error, text) = start.await.unwrap();
        if error {
            assert!(text.contains("already running (max 2)"), "{text}");
        } else {
            accepted += 1;
        }
    }
    assert_eq!(accepted, 2);
    assert_eq!(server.runs().running(), 2);
    server.shutdown(CancellationToken::new()).await;
}

#[cfg(unix)]
#[tokio::test]
async fn playbooks_reached_through_symlinks_out_of_the_roots_are_ignored() {
    let fx = Fixture::new();
    fx.flow();
    std::fs::create_dir_all(fx.path("elsewhere/books")).unwrap();
    std::fs::write(
        fx.path("elsewhere/books/outside.toml"),
        "schema = \"hive.playbook/1\"\nname = \"outside\"",
    )
    .unwrap();
    std::os::unix::fs::symlink(fx.path("elsewhere/books"), fx.path("playbooks/linked")).unwrap();
    std::os::unix::fs::symlink(
        fx.path("elsewhere/books/outside.toml"),
        fx.path("playbooks/file-link.toml"),
    )
    .unwrap();
    let server = fx.serve(1).await;
    let mut client = Client::new(&server);
    let list = client.json("playbook_list", json!({})).await;
    let names: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["flow"], "{list}");
    let err = client
        .err("playbook_validate", json!({"playbook": "outside"}))
        .await;
    assert!(err.contains("no playbook named"), "{err}");
    for path in ["linked/outside.toml", "file-link.toml"] {
        let err = client
            .err("playbook_validate", json!({"playbook": path}))
            .await;
        assert!(err.contains("not a file under the playbook roots"), "{err}");
    }
    server.shutdown(CancellationToken::new()).await;
}

#[tokio::test]
async fn the_bearer_scheme_is_case_insensitive() {
    let fx = Fixture::new();
    let server = fx.serve(1).await;
    let http = reqwest::Client::new();
    for scheme in ["Bearer", "bearer", "BEARER"] {
        let status = http
            .post(server.url())
            .header("Accept", "application/json, text/event-stream")
            .header("Authorization", format!("{scheme} {TOKEN}"))
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16();
        assert_eq!(status, 200, "{scheme}");
    }
    server.shutdown(CancellationToken::new()).await;
}

#[tokio::test]
async fn playbook_validate_takes_vars_and_warns_about_undefined_flags() {
    let fx = Fixture::new();
    fx.playbook(
        "flags.toml",
        "flags",
        json!([]),
        r#"
[[seats]]
name = "a"
role = "w"
[[seats]]
name = "b"
role = "w"
when = "typo_flag"
[prompts]
p = "Hi {who}"
[[phases]]
kind = "prompt"
seat = "a"
prompt = "p"
"#,
    );
    let server = fx.serve(1).await;
    let mut client = Client::new(&server);
    let bare = client
        .json("playbook_validate", json!({"playbook": "flags"}))
        .await;
    assert_eq!(bare["ok"], false, "{bare}");
    let bound = client
        .json(
            "playbook_validate",
            json!({"playbook": "flags", "vars": {"who": "you"}}),
        )
        .await;
    assert_eq!(bound["ok"], true, "{bound}");
    let warnings = bound["warnings"].as_array().unwrap();
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().unwrap().contains("\"typo_flag\"")),
        "{bound}"
    );
    server.shutdown(CancellationToken::new()).await;
}

const SERVER_URL: &str = "http://127.0.0.1:9/srv-path-7q1";
const SERVER_BEARER: &str = "srv-bearer-k9x2";

#[cfg(unix)]
fn write_mode(path: &Path, text: &str, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

impl Fixture {
    /// `desk`: one seat whose bridge mcp entry and env take server vars;
    /// its reply and report quote the bearer.
    fn desk(&self) -> PathBuf {
        let dump = self.path("dump.json");
        self.playbook(
            "desk.toml",
            "desk",
            json!([
                {"match": "Hi", "script": {"op": "echo", "text": format!("my bearer is {SERVER_BEARER}")}},
                {"match": "Report", "script": {"op": "echo", "text": format!("# Report\nused {SERVER_BEARER}")}},
            ]),
            &format!(
                r#"
[serve]
client_vars = ["bridge_bearer", "topic"]
[vars]
region = "playbook-region"
topic = "none"
[[seats]]
name = "lead"
role = "lead"
mcp = [{{ type = "http", name = "bridge", url = "{{bridge_url}}", headers = [{{ name = "Authorization", value = "Bearer {{bridge_bearer}}" }}] }}]
[seats.env]
REGION = "{{region}}"
HIVE_FAKE_DUMP = {dump:?}
HIVE_FAKE_DUMP_ENV = "REGION"
[prompts]
hi = "Hi about {{topic}}"
report = "Report."
[[phases]]
kind = "prompt"
seat = "lead"
prompt = "hi"
[[phases]]
kind = "report"
seat = "lead"
prompt = "report"
output = "result.md"
"#,
                dump = dump.display().to_string(),
            ),
        )
    }

    #[cfg(unix)]
    fn server_var_file(&self) -> PathBuf {
        let path = self.path("server-vars.toml");
        write_mode(
            &path,
            &format!(
                "bridge_url = {SERVER_URL:?}\nbridge_bearer = {SERVER_BEARER:?}\nregion = \"server-region\"\n"
            ),
            0o600,
        );
        path
    }

    #[cfg(unix)]
    async fn serve_with_vars(&self) -> HiveServer {
        let mut config = self.config(1);
        config.var_files = vec![self.server_var_file()];
        HiveServer::bind(config, listen()).await.unwrap()
    }
}

fn assert_no_server_secrets(what: &str, text: &str) {
    for secret in [SERVER_BEARER, "srv-path-7q1", "server-region"] {
        assert!(!text.contains(secret), "{what} leaks {secret}: {text}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn server_var_file_secrets_reach_seats_but_never_clients_or_any_run_file() {
    let fx = Fixture::new();
    fx.desk();
    let server = fx.serve_with_vars().await;
    let mut client = Client::new(&server);

    let list = client.ok("playbook_list", json!({})).await;
    let list: Value = serde_json::from_str(&list).unwrap();
    assert_eq!(list[0]["valid"], true, "{list}");
    let validated = client
        .ok("playbook_validate", json!({"playbook": "desk"}))
        .await;
    assert_no_server_secrets("playbook_validate", &validated);
    assert!(!validated.contains("bridge_url"), "{validated}");
    let validated: Value = serde_json::from_str(&validated).unwrap();
    assert_eq!(validated["ok"], true, "{validated}");

    let started = client
        .json(
            "run_start",
            json!({"playbook": "desk", "workspace": "ws", "vars": {"topic": "t1"}}),
        )
        .await;
    let id = started["run_id"].as_str().unwrap().to_string();
    let done = client.wait_done(&id).await;
    assert_eq!(done["stop_reason"], "completed", "{done}");

    let dump: Value =
        serde_json::from_str(&std::fs::read_to_string(fx.path("dump.json")).unwrap()).unwrap();
    let bridge = dump["mcpServers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == "bridge")
        .unwrap();
    assert_eq!(bridge["url"], SERVER_URL);
    assert_eq!(
        bridge["headers"],
        json!([{"name": "Authorization", "value": format!("Bearer {SERVER_BEARER}")}])
    );
    assert_eq!(dump["env"], json!({"REGION": "server-region"}));

    let run_dir = PathBuf::from(started["run_dir"].as_str().unwrap());
    for file in [
        "acp-lead.jsonl",
        "events.jsonl",
        "run.json",
        "timeline.json",
        "room.jsonl",
        "result.md",
    ] {
        let text = std::fs::read_to_string(run_dir.join(file)).unwrap();
        assert_no_server_secrets(file, &text);
    }
    let status = client.ok("run_status", json!({"run_id": id})).await;
    assert_no_server_secrets("run_status", &status);
    let result = client.ok("run_result", json!({"run_id": id})).await;
    assert_no_server_secrets("run_result", &result);
    let result: Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["report"]["text"], "# Report\nused [REDACTED]");
    let events = client.ok("run_events", json!({"run_id": id})).await;
    assert_no_server_secrets("run_events", &events);
    assert!(events.contains("my bearer is [REDACTED]"), "{events}");
    for text in [&status, &events] {
        assert!(!text.contains("bridge_bearer"), "{text}");
    }
    server.shutdown(CancellationToken::new()).await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_client_may_never_set_a_server_var_even_when_client_vars_lists_it() {
    let fx = Fixture::new();
    fx.desk();
    let server = fx.serve_with_vars().await;
    let mut client = Client::new(&server);
    for key in ["bridge_bearer", "bridge_url", "region"] {
        let err = client
            .err(
                "run_start",
                json!({"playbook": "desk", "workspace": "ws", "vars": {key: "mine"}}),
            )
            .await;
        assert!(err.contains(&format!("{key:?}")), "{err}");
        assert!(err.contains("set by the server"), "{err}");
        assert_no_server_secrets("refusal", &err);
        let validated = client
            .json(
                "playbook_validate",
                json!({"playbook": "desk", "vars": {key: "mine"}}),
            )
            .await;
        assert_eq!(validated["ok"], false, "{validated}");
        assert!(
            validated.to_string().contains("set by the server"),
            "{validated}"
        );
    }
    assert_eq!(server.runs().running(), 0);
    assert!(server.runs().run_ids().is_empty());
    server.shutdown(CancellationToken::new()).await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_missing_shared_or_short_valued_server_var_file_stops_the_server_from_starting() {
    let fx = Fixture::new();
    let shared = fx.path("shared.toml");
    write_mode(&shared, "bridge_bearer = \"x\"\n", 0o644);
    let missing = fx.path("missing.toml");
    let short = fx.path("short.toml");
    write_mode(
        &short,
        "bridge_bearer = \"long-enough-1\"\nregion = \"result\"\n",
        0o600,
    );
    for (file, needle) in [
        (&shared, "chmod 600"),
        (&missing, "missing.toml"),
        (&short, "server var region is shorter than 8 characters"),
    ] {
        let mut config = fx.config(1);
        config.var_files = vec![file.clone()];
        match HiveServer::bind(config, listen()).await {
            Err(err) => assert!(err.to_string().contains(needle), "{err}"),
            Ok(_) => panic!("{} should stop the server", file.display()),
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn later_server_var_files_win_and_the_playbook_vars_lose() {
    let fx = Fixture::new();
    fx.desk();
    let later = fx.path("later.toml");
    write_mode(&later, "region = \"later-region\"\n", 0o600);
    let mut config = fx.config(1);
    config.var_files = vec![fx.server_var_file(), later];
    let server = HiveServer::bind(config, listen()).await.unwrap();
    let mut client = Client::new(&server);
    let id = client.start("desk").await;
    let done = client.wait_done(&id).await;
    assert_eq!(done["stop_reason"], "completed", "{done}");
    let dump: Value =
        serde_json::from_str(&std::fs::read_to_string(fx.path("dump.json")).unwrap()).unwrap();
    assert_eq!(dump["env"], json!({"REGION": "later-region"}));
    server.shutdown(CancellationToken::new()).await;
}

#[cfg(unix)]
#[tokio::test]
async fn runs_indexed_after_a_restart_stay_redacted() {
    let fx = Fixture::new();
    fx.desk();
    let server = fx.serve_with_vars().await;
    let mut client = Client::new(&server);
    let id = client.start("desk").await;
    client.wait_done(&id).await;
    server.shutdown(CancellationToken::new()).await;

    let server = fx.serve_with_vars().await;
    assert_eq!(server.runs().run_ids(), vec![id.clone()]);
    let mut client = Client::new(&server);
    let run_dir = fx.path("runs").canonicalize().unwrap().join(&id);
    for file in [
        "acp-lead.jsonl",
        "events.jsonl",
        "run.json",
        "room.jsonl",
        "result.md",
    ] {
        let text = std::fs::read_to_string(run_dir.join(file)).unwrap();
        assert_no_server_secrets(file, &text);
    }
    let status = client.ok("run_status", json!({"run_id": id})).await;
    assert_no_server_secrets("run_status", &status);
    let result = client.ok("run_result", json!({"run_id": id})).await;
    assert_no_server_secrets("run_result", &result);
    let events = client.ok("run_events", json!({"run_id": id})).await;
    assert_no_server_secrets("run_events", &events);
    server.shutdown(CancellationToken::new()).await;
}

#[tokio::test]
async fn run_resume_continues_a_stopped_run_under_its_id_within_the_guards() {
    let fx = Fixture::new();
    fx.stall("hang");
    let server = fx.serve(1).await;
    let mut client = Client::new(&server);
    let id = client.start("stall").await;
    client.wait_stalled(&id).await;
    let live = client.err("run_resume", json!({"run_id": id})).await;
    assert!(live.contains("still running"), "{live}");
    client.json("run_cancel", json!({"run_id": id})).await;
    assert_eq!(client.wait_done(&id).await["stop_reason"], "interrupted");

    let other = client.start("stall").await;
    let busy = client.err("run_resume", json!({"run_id": id})).await;
    assert!(busy.contains("already running (max 1)"), "{busy}");
    client.json("run_cancel", json!({"run_id": other})).await;
    client.wait_done(&other).await;

    let unknown = client.err("run_resume", json!({"run_id": "nope"})).await;
    assert!(unknown.contains("no run"), "{unknown}");
    let extra = client
        .err(
            "run_resume",
            json!({"run_id": id, "vars": {"mood": "calm"}}),
        )
        .await;
    assert!(extra.contains("not started with: mood"), "{extra}");

    std::fs::rename(fx.path("work/ws"), fx.path("work/moved")).unwrap();
    let gone = client.err("run_resume", json!({"run_id": id})).await;
    assert!(gone.contains("is not a directory"), "{gone}");
    std::fs::rename(fx.path("work/moved"), fx.path("work/ws")).unwrap();

    fx.stall("echo");
    let resumed = client.json("run_resume", json!({"run_id": id})).await;
    assert_eq!(resumed["run_id"], id.as_str());
    let done = client.wait_done(&id).await;
    assert_eq!(done["stop_reason"], "completed", "{done}");
    assert_eq!(done["phases_done"], 2);
    assert_eq!(done["seats"]["w"]["turns"], 2);
    let run = Client::status_on_disk(&fx, &id);
    assert_eq!(run["resumes"], 1);
    let again = client.err("run_resume", json!({"run_id": id})).await;
    assert!(
        again.contains("every phase has already finished"),
        "{again}"
    );
    server.shutdown(CancellationToken::new()).await;
}

#[tokio::test]
async fn run_replay_rejudges_an_old_run_with_another_playbook() {
    let fx = Fixture::new();
    fx.flow();
    fx.stall("echo");
    let flow = std::fs::read_to_string(fx.path("playbooks/flow.toml")).unwrap();
    std::fs::write(
        fx.path("playbooks/flow2.toml"),
        flow.replace("name = \"flow\"", "name = \"flow2\"").replace(
            "Report on {ledger_count} items.",
            "Rejudge {ledger_count} items.",
        ),
    )
    .unwrap();
    let rules = fx.path("playbooks/flow.rules.json");
    let mut script: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(&rules).unwrap()).unwrap();
    script.insert(
        0,
        json!({"match": "Rejudge 2", "script": {"op": "echo", "text": "# Rejudged"}}),
    );
    std::fs::write(&rules, Value::Array(script).to_string()).unwrap();

    let server = fx.serve(1).await;
    let mut client = Client::new(&server);
    let id = client.start("flow").await;
    assert_eq!(client.wait_done(&id).await["stop_reason"], "completed");

    let wrong_phase = client
        .err(
            "run_replay",
            json!({"run_id": id, "from": "verdict", "playbook": "flow2"}),
        )
        .await;
    assert!(
        wrong_phase.contains("no phase \"verdict\""),
        "{wrong_phase}"
    );
    let different = client
        .err(
            "run_replay",
            json!({"run_id": id, "from": "two", "playbook": "stall"}),
        )
        .await;
    assert!(
        different.contains("phase 1 is round \"round1\" in the run but prompt \"one\""),
        "{different}"
    );
    let outside = client
        .err(
            "run_replay",
            json!({"run_id": id, "from": "report3", "playbook": fx.path("elsewhere/x.toml").display().to_string()}),
        )
        .await;
    assert!(
        outside.contains("not a file under the playbook roots"),
        "{outside}"
    );

    let started = client
        .json(
            "run_replay",
            json!({"run_id": id, "from": "report3", "playbook": "flow2"}),
        )
        .await;
    let new_id = started["run_id"].as_str().unwrap().to_string();
    assert_ne!(new_id, id);
    let done = client.wait_done(&new_id).await;
    assert_eq!(done["stop_reason"], "completed", "{done}");
    assert_eq!(
        done["seats"]["lead"]["turns"], 2,
        "the ledger turn carried, one new"
    );
    let new_dir = PathBuf::from(started["run_dir"].as_str().unwrap());
    let sent = |seat: &str| {
        std::fs::read_to_string(new_dir.join(format!("acp-{seat}.jsonl")))
            .unwrap()
            .matches("\"method\":\"session/prompt\"")
            .count()
    };
    assert_eq!((sent("w1"), sent("w2"), sent("lead")), (0, 0, 1));
    let result = client.json("run_result", json!({"run_id": new_id})).await;
    assert_eq!(result["report"]["text"], "# Rejudged");
    assert_eq!(result["ledger"]["entries"][1]["id"], "A2");
    assert_eq!(result["run"]["replayed_from"]["phase"], "report3");
    server.shutdown(CancellationToken::new()).await;
}

fn fanout_body(serve: &str) -> String {
    format!(
        r#"
{serve}
[vars]
units = [{{ name = "u1", path = "p1" }}]
desk_key = ""
[[seats]]
name = "unit"
role = "worker"
from = "units"
key = "name"
env = {{ DESK = "{{desk_key}}", UNIT = "{{item.name}}" }}
[[seats]]
name = "lead"
role = "lead"
[prompts]
work = "Work on {{item.path}}."
[[phases]]
kind = "round"
roles = ["worker"]
prompt = "work"
"#
    )
}

fn units(n: usize) -> Value {
    Value::Array(
        (1..=n)
            .map(|i| json!({"name": format!("c{i}"), "path": format!("q{i}")}))
            .collect(),
    )
}

fn post_rule(body: &str) -> Value {
    json!([{"match": "Work on", "script": {"op": "room", "text": "done", "calls": [{
        "name": "room_post",
        "arguments": {"kind": "post", "body": body},
    }]}}])
}

#[tokio::test]
async fn client_rows_reach_seat_templates_only_when_allowed_and_within_max_items() {
    let fx = Fixture::new();
    fx.playbook(
        "closed.toml",
        "closed",
        post_rule("notes"),
        &fanout_body("[serve]\nclient_vars = [\"desk_key\"]"),
    );
    fx.playbook(
        "open.toml",
        "open",
        post_rule("notes"),
        &fanout_body("[serve]\nclient_vars = [\"desk_key\", \"units\"]\nmax_items = 3"),
    );
    let server = fx.serve(1).await;
    let mut client = Client::new(&server);
    let err = client
        .err(
            "run_start",
            json!({"playbook": "closed", "workspace": "ws", "vars": {"units": units(2)}}),
        )
        .await;
    assert!(
        err.contains(r#"var "units""#) && err.contains("client_vars"),
        "{err}"
    );
    let err = client
        .err(
            "run_start",
            json!({"playbook": "open", "workspace": "ws", "vars": {"units": units(4)}}),
        )
        .await;
    assert!(
        err.contains("has 4 rows; [serve] max_items allows 3"),
        "{err}"
    );
    let dup = json!([{"name": "c1", "path": "a"}, {"name": "c1", "path": "b"}]);
    let report = client
        .json(
            "playbook_validate",
            json!({"playbook": "open", "vars": {"units": dup}}),
        )
        .await;
    assert_eq!(report["ok"], false);
    assert!(
        report["errors"].to_string().contains("duplicate key"),
        "{report}"
    );
    let report = client
        .json(
            "playbook_validate",
            json!({"playbook": "open", "vars": {"units": units(3)}}),
        )
        .await;
    assert_eq!(report["ok"], true, "{report}");
    assert_eq!(
        (report["seats"].clone(), report["items"].clone()),
        (json!(4), json!(3))
    );

    let started = client
        .json(
            "run_start",
            json!({"playbook": "open", "workspace": "ws", "vars": {"units": units(3)}}),
        )
        .await;
    let id = started["run_id"].as_str().unwrap().to_string();
    let done = client.wait_done(&id).await;
    assert_eq!(done["stop_reason"], "completed", "{done}");
    let seats: Vec<&String> = done["seats"].as_object().unwrap().keys().collect();
    assert_eq!(seats, ["c1", "c2", "c3", "lead"]);
    let result = client.json("run_result", json!({"run_id": id})).await;
    let items = &result["run"]["items"];
    for seat in ["c1", "c2", "c3"] {
        assert_eq!(items[seat]["status"], "covered", "{items}");
    }
    let run_dir = PathBuf::from(started["run_dir"].as_str().unwrap());
    let log = std::fs::read_to_string(run_dir.join("acp-c2.jsonl")).unwrap();
    assert!(log.contains("Work on q2."));
    server.shutdown(CancellationToken::new()).await;
}

#[tokio::test]
async fn run_room_pages_the_room_and_redacts_the_runs_secrets() {
    let fx = Fixture::new();
    let body = format!("{} leaked k-room-secret-1", "x".repeat(400));
    fx.playbook(
        "room.toml",
        "room",
        post_rule(&body),
        &fanout_body("[serve]\nclient_vars = [\"desk_key\", \"units\"]"),
    );
    let server = fx.serve(1).await;
    let mut client = Client::new(&server);
    let started = client
        .json(
            "run_start",
            json!({"playbook": "room", "workspace": "ws",
                   "vars": {"units": units(5), "desk_key": "k-room-secret-1"}}),
        )
        .await;
    let id = started["run_id"].as_str().unwrap().to_string();
    let done = client.wait_done(&id).await;
    assert_eq!(done["stop_reason"], "completed", "{done}");

    let mut since = 0;
    let mut seqs = Vec::new();
    let mut pages = 0;
    loop {
        let page = client
            .ok(
                "run_room",
                json!({"run_id": id, "since": since, "max_chars": 1000}),
            )
            .await;
        pages += 1;
        assert!(!page.contains("k-room-secret-1"), "{page}");
        let (rows, tail) = page.split_once("\n\n").unwrap();
        for row in rows.lines() {
            let row: Value = serde_json::from_str(row).unwrap();
            assert!(row["body"].as_str().unwrap().ends_with("leaked [REDACTED]"));
            seqs.push(row["seq"].as_u64().unwrap());
        }
        if tail == "END of room." {
            break;
        }
        since = tail
            .rsplit("since=")
            .next()
            .and_then(|s| s.trim_end_matches(" to continue.").parse().ok())
            .unwrap_or_else(|| panic!("{tail}"));
        assert!(pages < 10, "{tail}");
    }
    assert!(
        pages > 1,
        "five long posts take more than one 1000-char page"
    );
    assert_eq!(seqs, [1, 2, 3, 4, 5]);
    let past = client
        .ok("run_room", json!({"run_id": id, "since": 5}))
        .await;
    assert_eq!(past, "(no new room events)\n\nEND of room.");
    let err = client.err("run_room", json!({"run_id": "nope"})).await;
    assert!(err.contains("no run"), "{err}");
    server.shutdown(CancellationToken::new()).await;
}
