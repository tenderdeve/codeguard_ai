//! Real Claude Code and Codex seats over ACP. Opt-in: `cargo test --test live -- --ignored`.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use hive_acp::{AcpError, Seat, SeatConfig, SessionOptions, claude_command, codex_command};
use hive_room::{Room, RoomServer};
use serde_json::json;

const TURN: Duration = Duration::from_secs(300);

fn locked(dir: &Path, mcp: Vec<serde_json::Value>) -> SessionOptions {
    SessionOptions {
        cwd: dir.to_path_buf(),
        mcp_servers: mcp,
        model_hint: Some("haiku".into()),
        meta: Some(json!({"claudeCode": {"options": {
            "tools": [],
            "settingSources": [],
            "extraArgs": {"strict-mcp-config": null},
        }}})),
    }
}

#[tokio::test]
#[ignore = "spawns real Claude Code seats"]
async fn claude_seats_post_and_read_through_blind_round() {
    let dir = tempfile::tempdir().unwrap();
    let room = Arc::new(Room::new(dir.path().join("room.jsonl")).unwrap());
    let server = RoomServer::bind(room.clone(), 0).await.unwrap();
    let mut seats = Vec::new();
    let mut tokens = Vec::new();
    for name in ["r1", "r2"] {
        let token = room.add_seat(name);
        tokens.push(token.clone());
        let cfg = SeatConfig::new(name, claude_command(), dir.path());
        let opts = locked(dir.path(), vec![server.mcp_server(&token)]);
        seats.push(Seat::start(cfg, opts).await.unwrap());
    }
    room.append(
        "lead",
        "brief",
        "Each seat: name one prime number.",
        &[],
        &[],
    )
    .unwrap();
    room.start_blind(&["r1".to_string(), "r2".to_string()].into(), true)
        .unwrap();

    for seat in seats.iter_mut() {
        let turn = seat
            .prompt(
                "Call room_read with since=0, then call room_post with kind \"post\" and a body \
                 that answers the brief in one line. Then reply \"done\".",
                TURN,
            )
            .await
            .unwrap();
        eprintln!("{} said: {}", seat.name(), turn.text.trim());
    }
    let posters = room.posted_seats();
    assert!(
        posters.contains("r1") && posters.contains("r2"),
        "{posters:?}"
    );

    let turn = seats[0]
        .prompt(
            "Call room_read with since=0 and reply with the exact body r2 posted, nothing else.",
            TURN,
        )
        .await
        .unwrap();
    let r2_body = room
        .events()
        .into_iter()
        .find(|e| e.seat == "r2" && e.kind == "post")
        .unwrap()
        .body;
    eprintln!("r1 read r2 as: {} (actual: {r2_body})", turn.text.trim());
    let digits: String = r2_body.chars().filter(char::is_ascii_digit).collect();
    assert!(turn.text.contains(&digits), "r1 should see r2 after reveal");

    for seat in seats {
        let log = std::fs::read_to_string(seat.log_path()).unwrap();
        for token in &tokens {
            assert!(
                !log.contains(token.as_str()),
                "token leaked in {}",
                seat.name()
            );
        }
        assert!(log.contains(hive_acp::REDACTED));
        seat.close().await;
    }
    server.shutdown().await;
}

#[tokio::test]
#[ignore = "spawns a real Claude Code seat"]
async fn claude_seat_survives_timeout_and_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = SeatConfig::new("slow", claude_command(), dir.path());
    cfg.cancel_grace = Duration::from_secs(30);
    let mut seat = Seat::start(cfg, locked(dir.path(), vec![])).await.unwrap();
    let pid = seat.pid();

    let err = seat
        .prompt(
            "Write the numbers from 1 to 3000 in words, one per line.",
            Duration::from_secs(4),
        )
        .await
        .unwrap_err();
    eprintln!("timeout result: {err:?}");
    assert!(
        matches!(
            err,
            AcpError::Timeout {
                cancelled: true,
                ..
            }
        ),
        "{err:?}"
    );

    let turn = seat
        .prompt("Reply with the single word: ok", TURN)
        .await
        .unwrap();
    assert!(turn.text.to_lowercase().contains("ok"), "{}", turn.text);
    seat.close().await;
    // SAFETY: signal 0 only checks that the process exists.
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(
        unsafe { libc::kill(pid, 0) } != 0,
        "seat process left behind"
    );
}

/// One Codex seat on the user's own `~/.codex` login: the model hint picks
/// gpt-6-astra, a prompt round-trips, and close leaves no process behind.
#[tokio::test]
#[ignore = "spawns a real Codex seat"]
async fn codex_seat_round_trips_a_prompt_and_closes() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = SeatConfig::new("codex", codex_command(), dir.path());
    cfg.startup_timeout = Duration::from_secs(180);
    let options = SessionOptions {
        cwd: dir.path().to_path_buf(),
        mcp_servers: vec![],
        model_hint: Some("6-astra".into()),
        meta: None,
    };
    let mut seat = Seat::start(cfg, options).await.unwrap();
    let pid = seat.pid();
    eprintln!("codex model: {:?}", seat.model());
    assert!(
        seat.model().is_some_and(|m| m.contains("6-astra")),
        "{:?}",
        seat.model()
    );
    let turn = seat
        .prompt("Reply with the single word: ok", TURN)
        .await
        .unwrap();
    eprintln!("codex said: {:?} (stop: {})", turn.text, turn.stop_reason);
    assert!(turn.text.to_lowercase().contains("ok"), "{}", turn.text);
    seat.close().await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    // SAFETY: signal 0 only checks that the process or its group exists.
    let (proc_alive, group_alive) = unsafe { (libc::kill(pid, 0) == 0, libc::kill(-pid, 0) == 0) };
    assert!(!proc_alive && !group_alive, "codex seat left behind");
}
