use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hive_acp::{AcpError, PermissionPolicy, Seat, SeatConfig, SessionOptions};
use hive_room::{Room, RoomServer};
use serde_json::{Value, json};
use tokio::sync::mpsc;

const FAKE: &str = env!("CARGO_BIN_EXE_hive-fake-agent");
const LONG: Duration = Duration::from_secs(20);

fn config(name: &str, dir: &Path) -> SeatConfig {
    let mut config = SeatConfig::new(name, vec![FAKE.to_string()], dir);
    config.cancel_grace = Duration::from_millis(500);
    config.kill_grace = Duration::from_secs(2);
    config
}

fn options(dir: &Path) -> SessionOptions {
    SessionOptions {
        cwd: dir.to_path_buf(),
        ..Default::default()
    }
}

fn script(value: Value) -> String {
    value.to_string()
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

async fn wait_dead(pid: i32) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if !alive(pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

#[tokio::test]
async fn prompt_round_trip_collects_chunks_tools_and_cost() {
    let dir = tempfile::tempdir().unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut cfg = config("alpha", dir.path());
    cfg.updates = Some(tx);
    let mut seat = Seat::start(cfg, options(dir.path())).await.unwrap();
    assert_eq!(seat.session_id(), Some("fake-session-1"));

    let turn = seat
        .prompt(
            &script(json!({"op": "echo", "text": "  hello room  "})),
            LONG,
        )
        .await
        .unwrap();
    assert_eq!(turn.text, "hello room");
    assert_eq!(turn.stop_reason, "end_turn");
    assert_eq!(turn.tool_calls, ["Read file"]);
    assert_eq!(seat.cost(), 0.25);

    let mut kinds = Vec::new();
    while let Ok(update) = rx.try_recv() {
        assert_eq!(update.seat, "alpha");
        kinds.push(update.update["sessionUpdate"].as_str().unwrap().to_string());
    }
    assert_eq!(
        kinds,
        [
            "tool_call",
            "agent_message_chunk",
            "agent_message_chunk",
            "usage_update"
        ]
    );

    let second = seat.prompt("plain text", LONG).await.unwrap();
    assert_eq!(second.text, "plain text");
    assert_eq!(
        second.tool_calls.len(),
        1,
        "turn state resets between prompts"
    );
    seat.close().await;
}

#[tokio::test]
async fn model_hint_and_meta_pass_through() {
    let dir = tempfile::tempdir().unwrap();
    let mut opts = options(dir.path());
    opts.model_hint = Some("OPUS".into());
    opts.meta = Some(json!({"claudeCode": {"options": {"systemPrompt": "card"}}}));
    let mut seat = Seat::start(config("m", dir.path()), opts).await.unwrap();
    assert_eq!(seat.model(), Some("fake-opus-4"));
    assert_eq!(
        seat.session()["echoMeta"]["claudeCode"]["options"]["systemPrompt"],
        "card"
    );
    assert_eq!(
        seat.available_models(),
        [
            "fake-default",
            "fake-haiku-4",
            "fake-sonnet-4",
            "fake-opus-4"
        ]
    );
    let turn = seat
        .prompt(&script(json!({"op": "model"})), LONG)
        .await
        .unwrap();
    assert_eq!(turn.text, "fake-opus-4");

    seat.switch_model("haiku").await.unwrap();
    let turn = seat
        .prompt(&script(json!({"op": "model"})), LONG)
        .await
        .unwrap();
    assert_eq!(turn.text, "fake-haiku-4");

    match seat.switch_model("gpt").await {
        Err(AcpError::NoModel { available, .. }) => assert_eq!(available.len(), 4),
        other => panic!("expected NoModel, got {other:?}"),
    }
    seat.close().await;
}

#[tokio::test]
async fn permission_requests_follow_the_policy() {
    let dir = tempfile::tempdir().unwrap();
    for (policy, expected) in [
        (
            PermissionPolicy::AllowOnce,
            json!({"outcome": "selected", "optionId": "once"}),
        ),
        (
            PermissionPolicy::Reject,
            json!({"outcome": "selected", "optionId": "no"}),
        ),
        (PermissionPolicy::Cancel, json!({"outcome": "cancelled"})),
    ] {
        let mut cfg = config("p", dir.path());
        cfg.permission = policy.clone();
        let mut seat = Seat::start(cfg, options(dir.path())).await.unwrap();
        let turn = seat
            .prompt(&script(json!({"op": "permission"})), LONG)
            .await
            .unwrap();
        let got: Value = serde_json::from_str(&turn.text).unwrap();
        assert_eq!(got["outcome"], expected, "{policy:?}");
        seat.close().await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_workspace_policy_allows_only_paths_inside_and_records_each_decision() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("in.txt"), "").unwrap();
    std::fs::write(dir.path().join("out.txt"), "").unwrap();
    std::os::unix::fs::symlink(dir.path().join("out.txt"), ws.join("link.txt")).unwrap();
    let mut cfg = config("w", dir.path());
    cfg.permission = PermissionPolicy::Workspace(ws.clone());
    let mut seat = Seat::start(cfg, options(&ws)).await.unwrap();
    let cases = [
        (ws.join("in.txt"), "once"),
        (dir.path().join("out.txt"), "no"),
        (ws.join("link.txt"), "no"),
    ];
    for (path, option) in &cases {
        let ask = json!({"op": "permission", "toolCall": {"title": "Read", "kind": "read",
                         "rawInput": {"file_path": path}}});
        let turn = seat.prompt(&script(ask), LONG).await.unwrap();
        let got: Value = serde_json::from_str(&turn.text).unwrap();
        assert_eq!(
            got["outcome"],
            json!({"outcome": "selected", "optionId": option}),
            "{}",
            path.display()
        );
    }
    let decisions = seat.take_permission_decisions();
    let shown: Vec<(&str, &str)> = decisions
        .iter()
        .map(|d| (d.tool.as_str(), d.decision.as_str()))
        .collect();
    assert_eq!(
        shown,
        [("Read", "allow"), ("Read", "reject"), ("Read", "reject")]
    );
    assert_eq!(
        decisions[1].paths,
        [dir.path().join("out.txt").display().to_string()]
    );
    assert!(decisions[2].reason.as_deref().unwrap().contains("outside"));
    assert!(seat.take_permission_decisions().is_empty());
    seat.close().await;
}

#[tokio::test]
async fn timeout_with_cooperative_agent_cancels_and_keeps_the_seat() {
    let dir = tempfile::tempdir().unwrap();
    let mut seat = Seat::start(config("coop", dir.path()), options(dir.path()))
        .await
        .unwrap();
    let pid = seat.pid();
    let err = seat
        .prompt(
            &script(json!({"op": "hang", "on_cancel": true})),
            Duration::from_millis(300),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            AcpError::Timeout {
                cancelled: true,
                ..
            }
        ),
        "{err}"
    );
    assert!(alive(pid));
    let turn = seat.prompt("wrap up", LONG).await.unwrap();
    assert_eq!(turn.text, "wrap up");

    let log = std::fs::read_to_string(seat.log_path()).unwrap();
    assert!(log.contains("\"method\":\"session/cancel\""));
    assert!(log.contains("\"stopReason\":\"cancelled\""));
    seat.close().await;
    assert!(wait_dead(pid).await);
}

#[tokio::test]
async fn timeout_with_stuck_agent_kills_the_whole_process_tree() {
    let dir = tempfile::tempdir().unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut cfg = config("stuck", dir.path());
    cfg.updates = Some(tx);
    let mut seat = Seat::start(cfg, options(dir.path())).await.unwrap();
    let agent = seat.pid();

    let started = Instant::now();
    let err = seat
        .prompt(
            &script(json!({"op": "grandchild"})),
            Duration::from_millis(500),
        )
        .await
        .unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(5));
    let AcpError::Timeout {
        cancelled, partial, ..
    } = err
    else {
        panic!("expected Timeout, got {err}");
    };
    assert!(!cancelled);
    let grandchild: i32 = partial.text.strip_prefix("pid=").unwrap().parse().unwrap();
    assert!(rx.try_recv().is_ok());

    assert!(wait_dead(agent).await, "agent {agent} survived");
    assert!(
        wait_dead(grandchild).await,
        "grandchild {grandchild} survived"
    );
    assert!(matches!(
        seat.prompt("again", LONG).await,
        Err(AcpError::Exited { .. })
    ));
}

#[tokio::test]
async fn dropping_a_seat_kills_its_process_tree() {
    let dir = tempfile::tempdir().unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut cfg = config("dropped", dir.path());
    cfg.updates = Some(tx);
    let mut seat = Seat::start(cfg, options(dir.path())).await.unwrap();
    let agent = seat.pid();
    let turn = tokio::spawn(async move {
        let _ = seat
            .prompt(&script(json!({"op": "grandchild"})), LONG)
            .await;
    });
    let update = tokio::time::timeout(LONG, rx.recv())
        .await
        .unwrap()
        .unwrap();
    let text = update.update["content"]["text"].as_str().unwrap();
    let grandchild: i32 = text.strip_prefix("pid=").unwrap().parse().unwrap();
    assert!(alive(grandchild));
    turn.abort();
    let _ = turn.await;
    assert!(wait_dead(agent).await, "agent survived drop");
    assert!(wait_dead(grandchild).await, "grandchild survived drop");
}

#[tokio::test]
async fn frame_log_redacts_bearer_tokens() {
    let dir = tempfile::tempdir().unwrap();
    let token = "tok-SECRET-9f8e7d";
    let mut opts = options(dir.path());
    opts.mcp_servers = vec![json!({
        "type": "http", "name": "room", "url": "http://127.0.0.1:9/mcp",
        "headers": [{"name": "Authorization", "value": format!("Bearer {token}")}],
    })];
    let mut seat = Seat::start(config("r", dir.path()), opts).await.unwrap();
    let leak = format!("curl -H 'Authorization: Bearer {token}' x");
    let turn = seat
        .prompt(&script(json!({"op": "stderr", "text": leak})), LONG)
        .await
        .unwrap();
    assert!(turn.text.contains(token), "the turn itself is not redacted");
    let path = seat.log_path().to_path_buf();
    seat.close().await;

    let log = std::fs::read_to_string(path).unwrap();
    assert!(!log.contains(token), "token leaked into log:\n{log}");
    assert!(log.contains("[REDACTED]"));
    let dirs: Vec<String> = log
        .lines()
        .map(|l| {
            serde_json::from_str::<Value>(l).unwrap()["dir"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    for dir in ["out", "in", "stderr"] {
        assert!(dirs.iter().any(|d| d == dir), "no {dir} frames");
    }
    let session_new = log.lines().find(|l| l.contains("session/new")).unwrap();
    assert!(session_new.contains("\"Authorization\""));
}

#[tokio::test]
async fn api_keys_are_scrubbed_from_the_agent_env() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config("env", dir.path());
    cfg.env.insert("OPENAI_API_KEY".into(), "sk-x".into());
    cfg.env.insert("HIVE_SEAT_EXTRA".into(), "1".into());
    let mut seat = Seat::start(cfg, options(dir.path())).await.unwrap();
    let keys = [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "OPENAI_API_KEY",
        "CLAUDECODE",
        "HIVE_SEAT_EXTRA",
        "PATH",
    ];
    let turn = seat
        .prompt(&script(json!({"op": "env", "keys": keys})), LONG)
        .await
        .unwrap();
    let present: Vec<String> = serde_json::from_str(&turn.text).unwrap();
    assert_eq!(present, ["HIVE_SEAT_EXTRA", "PATH"]);
    seat.close().await;
}

#[tokio::test]
async fn seats_use_the_room_over_http_as_themselves() {
    let dir = tempfile::tempdir().unwrap();
    let room = Arc::new(Room::new(dir.path().join("room.jsonl")).unwrap());
    let server = RoomServer::bind(room.clone(), 0).await.unwrap();
    let mut seats = Vec::new();
    for name in ["r1", "r2"] {
        let token = room.add_seat(name);
        let mut opts = options(dir.path());
        opts.mcp_servers = vec![server.mcp_server(&token)];
        seats.push(Seat::start(config(name, dir.path()), opts).await.unwrap());
    }
    room.append("lead", "brief", "Find the bug.", &[], &[])
        .unwrap();
    room.start_blind(&["r1".to_string(), "r2".to_string()].into(), true)
        .unwrap();

    let turn = seats[0]
        .prompt(
            &script(json!({"op": "room", "calls": [
                {"name": "room_post", "arguments": {"body": "r1: overflow in deposit"}},
                {"name": "room_read", "arguments": {"since": 0}},
            ]})),
            LONG,
        )
        .await
        .unwrap();
    assert!(turn.text.starts_with("posted as seq 3"), "{}", turn.text);
    assert!(turn.text.contains("Find the bug."));

    let turn = seats[1]
        .prompt(
            &script(json!({"op": "room", "calls": [
                {"name": "room_read", "arguments": {}},
                {"name": "room_post", "arguments": {"body": "r2: reentrancy"}},
                {"name": "room_post", "arguments": {"body": "disagree", "kind": "object", "to": ["r1"]}},
                {"name": "room_index", "arguments": {}},
            ]})),
            LONG,
        )
        .await
        .unwrap();
    let parts: Vec<&str> = turn.text.split("\n---\n").collect();
    assert!(
        parts[0].contains("Find the bug.") && !parts[0].contains("overflow"),
        "{}",
        parts[0]
    );
    assert!(
        parts[3].contains("seq 3 r1/post"),
        "room opened after both posted: {}",
        parts[3]
    );
    assert_eq!(room.pending_objections()["r1"], [6]);

    let authors: Vec<String> = room.events().iter().map(|e| e.seat.clone()).collect();
    assert_eq!(authors, ["lead", "system", "r1", "r2", "system", "r2"]);
    for seat in seats {
        seat.close().await;
    }
    server.shutdown().await;
}

#[tokio::test]
async fn non_utf8_output_does_not_kill_the_seat() {
    let dir = tempfile::tempdir().unwrap();
    let mut seat = Seat::start(config("bytes", dir.path()), options(dir.path()))
        .await
        .unwrap();
    let turn = seat
        .prompt(&script(json!({"op": "garbage"})), LONG)
        .await
        .unwrap();
    assert_eq!(turn.text, "ok");
    let turn = seat
        .prompt(&script(json!({"op": "stderr", "text": "still here"})), LONG)
        .await
        .unwrap();
    assert_eq!(turn.text, "still here");
    let path = seat.log_path().to_path_buf();
    seat.close().await;

    let log = std::fs::read_to_string(path).unwrap();
    let rows: Vec<Value> = log
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let line = |dir: &str, needle: &str| {
        rows.iter()
            .any(|r| r["dir"] == dir && r["line"].as_str().unwrap_or("").contains(needle))
    };
    assert!(line("stdout", "\u{fffd}\u{fffd} not utf-8"), "{log}");
    assert!(line("stderr", "\u{fffd}\u{fffd} stderr not utf-8"), "{log}");
    assert!(line("stderr", "still here"), "stderr drain survived: {log}");
}

#[tokio::test]
async fn reader_keeps_draining_while_the_agent_is_not_reading_stdin() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config("flood", dir.path());
    cfg.cancel_grace = Duration::from_millis(100);
    let mut seat = Seat::start(cfg, options(dir.path())).await.unwrap();
    let turn = tokio::time::timeout(
        LONG,
        seat.prompt(
            &script(json!({"op": "flood", "count": 3000})),
            Duration::from_secs(10),
        ),
    )
    .await
    .expect("seat deadlocked")
    .unwrap();
    assert_eq!(turn.text, "3000");
    seat.close().await;
}

#[tokio::test]
async fn prompt_timeout_covers_a_write_the_agent_never_reads() {
    let dir = tempfile::tempdir().unwrap();
    let mut seat = Seat::start(config("deaf", dir.path()), options(dir.path()))
        .await
        .unwrap();
    let agent = seat.pid();
    seat.prompt(&script(json!({"op": "deaf"})), LONG)
        .await
        .unwrap();
    let huge = "x".repeat(4 << 20);
    let started = Instant::now();
    let err = tokio::time::timeout(LONG, seat.prompt(&huge, Duration::from_millis(300)))
        .await
        .expect("prompt blocked past its timeout")
        .unwrap_err();
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    assert!(
        matches!(
            err,
            AcpError::Timeout {
                cancelled: false,
                ..
            }
        ),
        "{err}"
    );
    assert!(wait_dead(agent).await, "agent survived");
}

#[tokio::test]
async fn startup_requests_time_out() {
    let dir = tempfile::tempdir().unwrap();
    for method in ["initialize", "session/new", "session/set_config_option"] {
        let mut cfg = config("slow", dir.path());
        cfg.startup_timeout = Duration::from_millis(300);
        cfg.env.insert("HIVE_FAKE_IGNORE".into(), method.into());
        let mut opts = options(dir.path());
        opts.model_hint = Some("opus".into());
        let started = Instant::now();
        let err = tokio::time::timeout(LONG, Seat::start(cfg, opts))
            .await
            .unwrap_or_else(|_| panic!("{method} hung past the startup timeout"))
            .err()
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(5));
        match err {
            AcpError::StartupTimeout { method: m, .. } => assert_eq!(m, method),
            other => panic!("{method}: expected StartupTimeout, got {other}"),
        }
    }
}

#[tokio::test]
async fn script_file_rules_answer_plain_prompts_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let rules = dir.path().join("rules.json");
    std::fs::write(
        &rules,
        json!([
            {"match": "plan", "times": 1, "script": {"op": "echo", "text": "first plan"}},
            {"match": "plan", "script": {"op": "echo", "text": "later plan"}},
        ])
        .to_string(),
    )
    .unwrap();
    let mut cfg = config("rules", dir.path());
    cfg.env
        .insert("HIVE_FAKE_SCRIPT".into(), rules.display().to_string());
    let mut seat = Seat::start(cfg, options(dir.path())).await.unwrap();
    let mut said = Vec::new();
    for text in ["make a plan", "plan again", "something else"] {
        said.push(seat.prompt(text, LONG).await.unwrap().text);
    }
    assert_eq!(said, ["first plan", "later plan", "something else"]);
    seat.close().await;
}
