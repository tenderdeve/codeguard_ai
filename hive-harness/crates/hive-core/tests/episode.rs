mod common;

use std::collections::BTreeMap;
use std::path::Path;

use common::*;
use hive_core::{Playbook, StopReason};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

fn post(kind: &str, to: &[&str], body: &str) -> Value {
    json!({"op": "room", "text": "done", "calls": [{
        "name": "room_post",
        "arguments": {"kind": kind, "to": to, "body": body},
    }]})
}

/// A room_post with any arguments (target, rank, concede, re).
fn post_args(args: Value) -> Value {
    json!({"op": "room", "text": "done", "calls": [{"name": "room_post", "arguments": args}]})
}

fn once(needle: &str, script: Value) -> Value {
    json!({"match": needle, "times": 1, "script": script})
}

#[tokio::test]
async fn review_example_runs_end_to_end_with_fake_seats() {
    let dir = tempfile::tempdir().unwrap();
    let mut pb = Playbook::load(examples_dir().join("review.toml")).unwrap();
    let blind = "This is the independent round";
    let cross = "The independent round is over";
    let turn = "The host gives you this turn";
    let ledger = r#"Here is the list:
```json
{"points": [
  {"id": "P2", "title": "glossary missing", "author": "ben", "weight": "could"},
  {"id": "P1", "title": "retry section contradicts the timeout table", "author": "ada",
   "weight": "must", "backed_by": ["ben", "cy"]}
]}
```
Let me know {if} you need more."#;
    let scripts = BTreeMap::from([
        (
            "ada",
            json!([
                rule(
                    blind,
                    post(
                        "post",
                        &[],
                        "ADA-1: the retry section contradicts the timeout table"
                    )
                ),
                rule(
                    cross,
                    post(
                        "object",
                        &["ben"],
                        "BEN-1 does not hold: the glossary is in section 1"
                    )
                ),
                rule(turn, post("pass", &[], "nothing new")),
            ]),
        ),
        (
            "ben",
            json!([
                rule(blind, post("post", &[], "BEN-1: there is no glossary")),
                rule(cross, post("support", &["ada"], "ADA-1 holds: 30s vs 10s")),
                rule(
                    turn,
                    post("answer", &["ada"], "Conceded: BEN-1 is withdrawn.")
                ),
            ]),
        ),
        (
            "cy",
            json!([
                rule(
                    blind,
                    post("post", &[], "CY-1: nothing decided about rollout")
                ),
                rule(cross, post("support", &["ada"], "ADA-1 holds")),
                rule(
                    turn,
                    post("support", &["ada"], "ADA-1 confirmed on re-read")
                ),
            ]),
        ),
        (
            "host",
            json!([
                rule(
                    "Turn 1 of",
                    echo(r#"{"next": [], "stop": true, "reason": "looks settled"}"#)
                ),
                rule("Turn 2 of", echo("I think everyone agrees now.")),
                rule(
                    "Turn 3 of",
                    echo(
                        r#"{"next": ["cy", "nobody"], "instructions": {"cy": "re-check ADA-1"}, "stop": false, "reason": "confirm"}"#
                    )
                ),
                rule(
                    "Turn 4 of",
                    echo(r#"{"next": [], "stop": true, "reason": "done"}"#)
                ),
                rule("list every distinct point", echo(ledger)),
            ]),
        ),
        (
            "judge",
            json!([
                rule(
                    "write the review",
                    echo("# Result\n\nP1: retry vs timeouts.\n\nACCOUNTING\nP1 -> kept must")
                ),
                rule(
                    "does not account for",
                    echo("ACCOUNTING\nP1 -> kept must\nP2 -> dropped: `BEN-1 withdrawn at seq 9`")
                ),
            ]),
        ),
    ]);
    fake_seats(&mut pb, dir.path(), &scripts);
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();

    let summary = hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        summary.stop_reason,
        StopReason::Completed,
        "{:?}",
        summary.error
    );
    assert_eq!(summary.report, Some(run_dir.join("result.md")));

    let events = events(&run_dir);
    assert!(events.iter().all(|e| e["v"] == 1 && e["ts"].is_string()));
    let blind_done = find(&events, "blind_done");
    assert_eq!(blind_done[0]["fields"]["silent"], json!([]));
    let refused = find(&events, "stop_refused");
    let pending = refused[0]["fields"]["pending"].as_object().unwrap();
    assert_eq!(pending.keys().collect::<Vec<_>>(), ["ben"]);
    assert_eq!(find(&events, "host_invalid").len(), 1);
    let decisions: Vec<&Value> = find(&events, "host_decision");
    assert_eq!(decisions[0]["fields"]["forced"], json!(["ben"]));
    assert_eq!(decisions[1]["fields"]["next"], json!(["cy"]));
    assert_eq!(decisions[2]["fields"]["stop"], json!(true));
    assert!(find(&events, "tick_cap").is_empty());
    assert_eq!(find(&events, "ledger")[0]["fields"]["entries"], 2);
    assert_eq!(
        find(&events, "check")[0]["fields"]["gaps"],
        json!(["P2 (missing)"])
    );
    assert_eq!(find(&events, "recheck")[0]["fields"]["gaps"], json!([]));

    let ledger: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(run_dir.join("ledger.json")).unwrap())
            .unwrap();
    assert_eq!(
        ledger.iter().map(|e| e["id"].clone()).collect::<Vec<_>>(),
        [json!("P1"), json!("P2")]
    );
    let result = std::fs::read_to_string(run_dir.join("result.md")).unwrap();
    assert!(
        result.starts_with("# Result") && result.contains("P2 -> dropped"),
        "{result}"
    );

    let room = std::fs::read_to_string(run_dir.join("room.jsonl")).unwrap();
    assert!(room.contains("every blind seat has posted"));
    assert!(room.contains(r#""seat":"ben","kind":"answer""#));

    let run: Value =
        serde_json::from_str(&std::fs::read_to_string(run_dir.join("run.json")).unwrap()).unwrap();
    assert_eq!(run["schema"], "hive.run/1");
    assert_eq!(run["stop_reason"], "completed");
    assert_eq!(run["playbook"]["sha256"], json!(pb.sha256));
    assert_eq!(run["playbook"]["sha256"].as_str().unwrap().len(), 64);
    assert!(
        run["harness"]["git_rev"]
            .as_str()
            .is_some_and(|r| !r.is_empty())
    );
    assert_eq!(run["phases"].as_array().unwrap().len(), 6);
    assert!(
        run["phases"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["ended_at"].is_string())
    );
    for seat in ["ada", "ben", "cy", "host", "judge"] {
        assert!(run["seats"][seat]["turns"].as_u64().unwrap() > 0, "{seat}");
        assert!(run_dir.join(format!("acp-{seat}.jsonl")).exists());
    }
    assert_eq!(run["seats"]["host"]["cost_usd"], json!(0.25));
    let acp_judge = std::fs::read_to_string(run_dir.join("acp-judge.jsonl")).unwrap();
    let with_ledger = acp_judge
        .lines()
        .find(|l| l.contains("session/prompt") && l.contains("Points listed from the room"))
        .unwrap();
    assert!(
        !with_ledger.contains("history") && !with_ledger.contains("marks"),
        "without [rules] or a source_field, {{ledger}} looks as it did: {with_ledger}"
    );
    assert!(all_dead(&seat_pids(&events)), "seat processes left behind");
}

#[tokio::test]
async fn timeouts_get_one_wrap_up_and_never_stop_the_episode() {
    let dir = tempfile::tempdir().unwrap();
    let mut pb = inline(
        r#"
schema = "hive.playbook/1"
name = "timeouts"
[defaults]
turn_timeout = 0.5
wrap_up_timeout = 0.5
wrap_up = "Time is up, {name}."
[[seats]]
name = "slow"
role = "worker"
wrap_up_timeout = 10
[[seats]]
name = "slower"
role = "worker"
[[seats]]
name = "stuck"
role = "worker"
[prompts]
work = "work, {name}"
again = "again, {name}"
[[phases]]
kind = "round"
roles = ["worker"]
prompt = "work"
[[phases]]
kind = "round"
id = "after"
roles = ["worker"]
prompt = "again"
"#,
        dir.path(),
    );
    let hang = json!({"op": "hang", "on_cancel": true});
    let scripts = BTreeMap::from([
        (
            "slow",
            json!([
                rule("work", hang.clone()),
                rule("Time is up", echo("wrapped up"))
            ]),
        ),
        (
            "slower",
            json!([rule("work", hang.clone()), rule("Time is up", hang.clone())]),
        ),
        ("stuck", json!([rule("work", json!({"op": "hang"}))])),
    ]);
    fake_seats(&mut pb, dir.path(), &scripts);
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();

    let summary = hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        summary.stop_reason,
        StopReason::Completed,
        "{:?}",
        summary.error
    );

    let events = events(&run_dir);
    let by = |event: &str, seat: &str| -> Vec<Value> {
        find(&events, event)
            .into_iter()
            .filter(|e| e["seat"] == seat)
            .cloned()
            .collect()
    };
    assert_eq!(by("turn_timeout", "slow")[0]["fields"]["cancelled"], true);
    assert_eq!(by("wrap_up", "slow")[0]["fields"]["reply"], "wrapped up");
    assert_eq!(
        by("wrap_up_failed", "slower")[0]["fields"]["seat_lost"],
        false
    );
    assert_eq!(by("turn_timeout", "stuck")[0]["fields"]["cancelled"], false);
    assert_eq!(by("seat_lost", "stuck").len(), 1);
    let after: Vec<Value> = find(&events, "turn")
        .into_iter()
        .filter(|e| e["phase"] == "after")
        .cloned()
        .collect();
    let replies: BTreeMap<String, String> = after
        .iter()
        .map(|e| {
            (
                e["seat"].as_str().unwrap().to_string(),
                e["fields"]["reply"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(replies.get("slow").map(String::as_str), Some("again, slow"));
    assert_eq!(
        replies.get("slower").map(String::as_str),
        Some("again, slower")
    );
    assert_eq!(by("turn_skipped", "stuck")[0]["phase"], "after");

    let run: Value =
        serde_json::from_str(&std::fs::read_to_string(run_dir.join("run.json")).unwrap()).unwrap();
    assert_eq!(run["seats"]["slow"]["timeouts"], 1);
    assert_eq!(run["seats"]["slow"]["wrap_ups"], 1);
    assert_eq!(run["seats"]["slower"]["wrap_ups"], 0);
    assert_eq!(run["seats"]["stuck"]["alive"], false);
    assert!(all_dead(&seat_pids(&events)));
}

#[tokio::test]
async fn malformed_ledger_is_repaired_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut pb = inline(
        r#"
schema = "hive.playbook/1"
name = "ledger"
[[seats]]
name = "keeper"
role = "keeper"
[prompts]
list = "List the items."
[[phases]]
kind = "ledger"
seat = "keeper"
prompt = "list"
required = ["title"]
"#,
        dir.path(),
    );
    let fixed = r#"Sorry. {"items": [{"id": "A", "title": "one"}, {"id": "B"}, {"id": "C", "title": "three"}]} {and} more"#;
    let scripts = BTreeMap::from([(
        "keeper",
        json!([
            rule(
                "List the items",
                echo(r#"{"items": [{"id": "A", "title": "one"},"#)
            ),
            rule("could not be read as JSON", echo(fixed)),
        ]),
    )]);
    fake_seats(&mut pb, dir.path(), &scripts);
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();

    let summary = hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(summary.stop_reason, StopReason::Completed);
    let events = events(&run_dir);
    assert_eq!(find(&events, "ledger_unparsed").len(), 1);
    let ledger = find(&events, "ledger")[0];
    assert_eq!(ledger["fields"]["entries"], 2);
    assert_eq!(ledger["fields"]["dropped"], json!(["B: missing title"]));
    let saved: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(run_dir.join("ledger.json")).unwrap())
            .unwrap();
    assert_eq!(saved.len(), 2);
}

#[tokio::test]
async fn model_fallback_covers_a_missing_model_and_a_refusal() {
    let dir = tempfile::tempdir().unwrap();
    let mut pb = inline(
        r#"
schema = "hive.playbook/1"
name = "fallback"
[[seats]]
name = "picky"
role = "worker"
model = "no-such-model"
fallback_model = "opus"
[[seats]]
name = "shy"
role = "worker"
model = "sonnet"
fallback_model = "haiku"
[prompts]
ask = "please refuse me, {name} on {model}"
[[phases]]
kind = "round"
roles = ["worker"]
prompt = "ask"
"#,
        dir.path(),
    );
    let scripts = BTreeMap::from([("shy", json!([once("refuse me", json!({"op": "nope"}))]))]);
    fake_seats(&mut pb, dir.path(), &scripts);
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();

    hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    let events = events(&run_dir);
    let failed = find(&events, "model_switch_failed");
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0]["seat"], "picky");
    assert_eq!(failed[0]["fields"]["fallback_ok"], true);
    let refusal = find(&events, "refusal");
    assert_eq!(refusal[0]["seat"], "shy");
    assert_eq!(refusal[0]["fields"]["retry"], "haiku");
    let replies: BTreeMap<String, String> = find(&events, "turn")
        .iter()
        .map(|e| {
            (
                e["seat"].as_str().unwrap().to_string(),
                e["fields"]["reply"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(replies["picky"], "please refuse me, picky on fake-opus-4");
    assert_eq!(replies["shy"], "please refuse me, shy on fake-sonnet-4");
    let run: Value =
        serde_json::from_str(&std::fs::read_to_string(run_dir.join("run.json")).unwrap()).unwrap();
    assert_eq!(run["seats"]["shy"]["model"], "fake-haiku-4");
    assert_eq!(run["seats"]["shy"]["refusal_retries"], 1);
}

#[tokio::test]
async fn cancelling_the_token_closes_every_seat() {
    let dir = tempfile::tempdir().unwrap();
    let mut pb = inline(
        r#"
schema = "hive.playbook/1"
name = "cancel"
[[seats]]
name = "busy"
role = "worker"
[[seats]]
name = "idle"
role = "worker"
[prompts]
work = "work"
[[phases]]
kind = "round"
roles = ["worker"]
prompt = "work"
"#,
        dir.path(),
    );
    let scripts = BTreeMap::from([
        ("busy", json!([rule("work", json!({"op": "grandchild"}))])),
        ("idle", json!([rule("work", json!({"op": "hang"}))])),
    ]);
    fake_seats(&mut pb, dir.path(), &scripts);
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    let stop = CancellationToken::new();
    let log = run_dir.join("acp-busy.jsonl");
    let trigger = stop.clone();
    let watcher = tokio::spawn(async move {
        loop {
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            if let Some(pid) = text.split("pid=").nth(1) {
                let pid: String = pid.chars().take_while(char::is_ascii_digit).collect();
                trigger.cancel();
                return pid.parse::<i32>().unwrap();
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    });

    let summary = hive_core::run(&pb, opts, stop).await.unwrap();
    let grandchild = watcher.await.unwrap();
    assert_eq!(summary.stop_reason, StopReason::Interrupted);
    let events = events(&run_dir);
    let mut pids = seat_pids(&events);
    pids.push(grandchild);
    assert!(all_dead(&pids), "left running: {pids:?}");
    assert_eq!(find(&events, "seat_closed").len(), 2);
    let run: Value =
        serde_json::from_str(&std::fs::read_to_string(run_dir.join("run.json")).unwrap()).unwrap();
    assert_eq!(run["stop_reason"], "interrupted");
    assert!(run["ended_at"].is_string());
    let phase = &run["phases"][0];
    assert!(phase["ended_at"].is_string(), "{phase}");
    assert_eq!(phase["outcome"], "interrupted");
}

#[tokio::test]
async fn a_run_never_reuses_a_non_empty_directory() {
    let dir = tempfile::tempdir().unwrap();
    let pb = inline(
        r#"
schema = "hive.playbook/1"
name = "reuse"
[[seats]]
name = "a"
role = "r"
[prompts]
p = "hi"
[[phases]]
kind = "prompt"
seat = "a"
prompt = "p"
"#,
        dir.path(),
    );
    let first = hive_core::run_dir(dir.path(), &pb);
    let second = hive_core::run_dir(dir.path(), &pb);
    assert_ne!(first, second);
    let opts = options(dir.path());
    std::fs::create_dir_all(&opts.run_dir).unwrap();
    std::fs::write(opts.run_dir.join("run.json"), "{}").unwrap();
    let err = hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("is not empty"), "{err}");
}

#[tokio::test]
async fn unvalidated_infinite_timeouts_do_not_panic() {
    let dir = tempfile::tempdir().unwrap();
    let mut pb = inline(
        r#"
schema = "hive.playbook/1"
name = "inf"
[[seats]]
name = "a"
role = "r"
[prompts]
p = "hello {name}"
[[phases]]
kind = "prompt"
seat = "a"
prompt = "p"
"#,
        dir.path(),
    );
    pb.defaults.seat.turn_timeout = Some(f64::INFINITY);
    pb.defaults.seat.wrap_up_timeout = Some(1e300);
    pb.defaults.run.startup_timeout = Some(f64::NAN);
    fake_seats(&mut pb, dir.path(), &BTreeMap::new());
    pb.defaults.run.startup_timeout = Some(f64::INFINITY);
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    let summary = hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        summary.stop_reason,
        StopReason::Completed,
        "{:?}",
        summary.error
    );
    assert_eq!(
        find(&events(&run_dir), "turn")[0]["fields"]["reply"],
        "hello a"
    );
}

#[tokio::test]
async fn a_panic_inside_a_phase_is_recorded_as_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let mut pb = inline(
        r#"
schema = "hive.playbook/1"
name = "panic"
[[seats]]
name = "a"
role = "r"
[[seats]]
name = "h"
role = "host"
[prompts]
p = "hello"
[[phases]]
kind = "discuss"
host = "h"
roles = ["r"]
host_prompt = "p"
turn_prompt = "p"
"#,
        dir.path(),
    );
    pb.phases[0].host = Some("ghost".into());
    fake_seats(&mut pb, dir.path(), &BTreeMap::new());
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    let summary = hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(summary.stop_reason, StopReason::Error);
    assert!(
        summary.error.as_deref().unwrap().starts_with("panic: "),
        "{:?}",
        summary.error
    );
    let run: Value =
        serde_json::from_str(&std::fs::read_to_string(run_dir.join("run.json")).unwrap()).unwrap();
    assert_eq!(run["stop_reason"], "error");
    assert!(all_dead(&seat_pids(&events(&run_dir))));
}

#[tokio::test]
async fn round_robin_fallback_reaches_every_speaker() {
    let dir = tempfile::tempdir().unwrap();
    let mut pb = inline(
        r#"
schema = "hive.playbook/1"
name = "rr"
[[seats]]
name = "a"
role = "r"
[[seats]]
name = "b"
role = "r"
[[seats]]
name = "h"
role = "host"
[prompts]
host = "pick, tick {tick}"
turn = "speak, {name}"
[[phases]]
kind = "discuss"
host = "h"
roles = ["r"]
host_prompt = "host"
turn_prompt = "turn"
max_ticks = 4
"#,
        dir.path(),
    );
    let scripts = BTreeMap::from([("h", json!([rule("pick", echo("no idea, sorry"))]))]);
    fake_seats(&mut pb, dir.path(), &scripts);
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    let events = events(&run_dir);
    let picked: Vec<Value> = find(&events, "host_decision")
        .iter()
        .map(|e| e["fields"]["next"].clone())
        .collect();
    assert_eq!(picked, [json!(["a"]), json!(["b"])]);
}

#[tokio::test]
async fn objections_against_a_lost_seat_do_not_block_stopping() {
    let dir = tempfile::tempdir().unwrap();
    let mut pb = inline(
        r#"
schema = "hive.playbook/1"
name = "lost"
[defaults]
turn_timeout = 0.5
[[seats]]
name = "a"
role = "r"
[[seats]]
name = "b"
role = "r"
[[seats]]
name = "h"
role = "host"
[prompts]
cross = "cross"
host = "pick"
turn = "speak"
[[phases]]
kind = "round"
roles = ["r"]
prompt = "cross"
[[phases]]
kind = "discuss"
host = "h"
roles = ["r"]
host_prompt = "host"
turn_prompt = "turn"
max_ticks = 3
"#,
        dir.path(),
    );
    let scripts = BTreeMap::from([
        (
            "a",
            json!([rule("cross", post("object", &["b"], "b is wrong"))]),
        ),
        ("b", json!([rule("cross", json!({"op": "hang"}))])),
        (
            "h",
            json!([rule("pick", echo(r#"{"next": [], "stop": true}"#))]),
        ),
    ]);
    fake_seats(&mut pb, dir.path(), &scripts);
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    let events = events(&run_dir);
    assert_eq!(find(&events, "seat_lost").len(), 1);
    assert!(find(&events, "stop_refused").is_empty());
    let decisions = find(&events, "host_decision");
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0]["fields"]["stop"], true);
}

#[tokio::test]
async fn since_does_not_skip_posts_made_during_the_turn() {
    let dir = tempfile::tempdir().unwrap();
    let mut pb = inline(
        r#"
schema = "hive.playbook/1"
name = "since"
[[seats]]
name = "fast"
role = "r"
[[seats]]
name = "slow"
role = "r"
turn_timeout = 0.5
[prompts]
work = "work"
next = "next since={since}"
[[phases]]
kind = "round"
roles = ["r"]
prompt = "work"
[[phases]]
kind = "round"
id = "after"
roles = ["r"]
prompt = "next"
"#,
        dir.path(),
    );
    let scripts = BTreeMap::from([
        (
            "fast",
            json!([rule("work", post("post", &[], "early news"))]),
        ),
        (
            "slow",
            json!([
                rule("Time is up", echo("wrapped")),
                rule("work", json!({"op": "hang", "on_cancel": true})),
            ]),
        ),
    ]);
    fake_seats(&mut pb, dir.path(), &scripts);
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    let events = events(&run_dir);
    let slow: Vec<&Value> = find(&events, "turn")
        .into_iter()
        .filter(|e| e["phase"] == "after" && e["seat"] == "slow")
        .collect();
    assert_eq!(slow[0]["fields"]["reply"], "next since=0");
}

#[tokio::test]
async fn secrets_in_agent_commands_and_meta_stay_out_of_records() {
    let dir = tempfile::tempdir().unwrap();
    let mut pb = inline(
        r#"
schema = "hive.playbook/1"
name = "secrets"
[defaults]
meta = { opts = { apiKey = "s3cret-meta" } }
[[seats]]
name = "good"
role = "r"
[[seats]]
name = "bad"
role = "r"
[prompts]
p = "hi"
[[phases]]
kind = "prompt"
seat = "good"
prompt = "p"
"#,
        dir.path(),
    );
    fake_seats(&mut pb, dir.path(), &BTreeMap::new());
    let fake = fake_agent().display().to_string();
    pb.seats[0].settings.command = Some(vec![fake, "--token".into(), "s3cret-good".into()]);
    pb.seats[1].settings.command = Some(vec![
        "/nonexistent/agent".into(),
        "--api-key=s3cret-bad".into(),
    ]);
    let dry = hive_core::dry_run(
        &pb,
        &hive_core::DryRunOptions {
            workspace: None,
            brief: None,
            vars: &BTreeMap::new(),
        },
    );
    assert!(!dry.contains("s3cret"), "{dry}");
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    let summary = hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(summary.stop_reason, StopReason::Error);
    for file in ["run.json", "events.jsonl"] {
        let text = std::fs::read_to_string(run_dir.join(file)).unwrap();
        assert!(!text.contains("s3cret"), "{file}: {text}");
        assert!(text.contains("[REDACTED]"), "{file}");
    }
    assert!(!summary.error.unwrap().contains("s3cret"));
}

#[tokio::test]
async fn a_ledger_whose_entries_are_all_dropped_gets_the_repair_turn() {
    let dir = tempfile::tempdir().unwrap();
    let mut pb = inline(
        r#"
schema = "hive.playbook/1"
name = "ledger2"
[[seats]]
name = "keeper"
role = "keeper"
[prompts]
list = "List the items."
[[phases]]
kind = "ledger"
seat = "keeper"
prompt = "list"
required = ["title"]
"#,
        dir.path(),
    );
    let scripts = BTreeMap::from([(
        "keeper",
        json!([
            rule(
                "List the items",
                echo(r#"{"items": [{"id": "A"}, {"id": "B"}]}"#)
            ),
            rule(
                "could not be read as JSON",
                echo(r#"{"items": [{"id": "A", "title": "one"}]}"#)
            ),
        ]),
    )]);
    fake_seats(&mut pb, dir.path(), &scripts);
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    let events = events(&run_dir);
    assert_eq!(find(&events, "ledger_unparsed").len(), 1);
    assert_eq!(find(&events, "ledger")[0]["fields"]["entries"], 1);
}

#[tokio::test]
async fn a_lost_report_seat_is_flagged_not_reported_as_ok() {
    let dir = tempfile::tempdir().unwrap();
    let mut pb = inline(
        r#"
schema = "hive.playbook/1"
name = "lost-report"
[[seats]]
name = "keeper"
role = "keeper"
[[seats]]
name = "judge"
role = "judge"
turn_timeout = 0.5
[prompts]
warm = "warm up"
list = "List the items."
write = "Write it."
fix = "Fix {gaps}"
[[phases]]
kind = "prompt"
seat = "judge"
prompt = "warm"
[[phases]]
kind = "ledger"
seat = "keeper"
prompt = "list"
[[phases]]
kind = "report"
seat = "judge"
prompt = "write"
[[phases]]
kind = "check"
fix_prompt = "fix"
"#,
        dir.path(),
    );
    let scripts = BTreeMap::from([
        (
            "keeper",
            json!([rule("List", echo(r#"{"items": [{"id": "A"}]}"#))]),
        ),
        ("judge", json!([rule("warm", json!({"op": "hang"}))])),
    ]);
    fake_seats(&mut pb, dir.path(), &scripts);
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    let events = events(&run_dir);
    let warnings: Vec<(&str, &str)> = find(&events, "warning")
        .iter()
        .map(|e| {
            (
                e["phase"].as_str().unwrap(),
                e["fields"]["reason"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        warnings,
        [
            ("report3", "seat judge is not running; the report is empty"),
            ("check4", "seat judge is not running; gaps left unfixed"),
        ]
    );
    let run: Value =
        serde_json::from_str(&std::fs::read_to_string(run_dir.join("run.json")).unwrap()).unwrap();
    let outcomes: Vec<&str> = run["phases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["outcome"].as_str().unwrap())
        .collect();
    assert_eq!(outcomes, ["ok", "ok", "empty", "gaps_left"]);
    assert_eq!(run["report_chars"], 0);
}

#[tokio::test]
async fn width_bounds_how_many_turns_run_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut pb = inline(
        r#"
schema = "hive.playbook/1"
name = "width"
[defaults]
turn_timeout = 0.4
[[seats]]
name = "a"
role = "r"
[[seats]]
name = "b"
role = "r"
[[seats]]
name = "c"
role = "r"
[prompts]
work = "work"
[[phases]]
kind = "round"
id = "one"
roles = ["r"]
prompt = "work"
width = 1
[[phases]]
kind = "prompt"
id = "two"
roles = ["r"]
prompt = "work"
width = 2
[[phases]]
kind = "round"
id = "all"
roles = ["r"]
prompt = "work"
"#,
        dir.path(),
    );
    let slow = json!([
        rule("Time is up", echo("wrapped")),
        rule("work", json!({"op": "hang", "on_cancel": true})),
    ]);
    let scripts = BTreeMap::from([("a", slow.clone()), ("b", slow.clone()), ("c", slow)]);
    fake_seats(&mut pb, dir.path(), &scripts);
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    let timeline: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(run_dir.join("timeline.json")).unwrap())
            .unwrap();
    let secs: BTreeMap<String, f64> = timeline
        .iter()
        .map(|p| {
            (
                p["phase"].as_str().unwrap().to_string(),
                p["seconds"].as_f64().unwrap(),
            )
        })
        .collect();
    assert!(secs["one"] >= 1.15, "{secs:?}");
    assert!(secs["two"] >= 0.75 && secs["two"] < 1.15, "{secs:?}");
    assert!(secs["all"] < 0.75, "{secs:?}");
}

#[tokio::test]
async fn capture_feeds_later_prompts_as_json_or_text() {
    let dir = tempfile::tempdir().unwrap();
    let mut pb = inline(
        r#"
schema = "hive.playbook/1"
name = "capture"
[[seats]]
name = "lead"
role = "lead"
[[seats]]
name = "a"
role = "r"
[[seats]]
name = "b"
role = "r"
[prompts]
plan = "make a plan"
mood = "how is it going"
work = "part={plan.assignments.$seat|nothing} goal={plan.goal} mood={mood}"
[[phases]]
kind = "prompt"
seat = "lead"
prompt = "plan"
capture = "plan"
post = "brief"
[[phases]]
kind = "prompt"
seat = "lead"
prompt = "mood"
capture = "mood"
[[phases]]
kind = "round"
roles = ["r"]
prompt = "work"
"#,
        dir.path(),
    );
    let scripts = BTreeMap::from([(
        "lead",
        json!([
            rule(
                "make a plan",
                echo(r#"Plan: {"goal": "ship", "assignments": {"a": "docs"}} ok"#)
            ),
            rule("how is it", echo("fine {really}")),
        ]),
    )]);
    fake_seats(&mut pb, dir.path(), &scripts);
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    let events = events(&run_dir);
    let replies: BTreeMap<String, String> = find(&events, "turn")
        .iter()
        .filter(|e| e["seat"] != "lead")
        .map(|e| {
            (
                e["seat"].as_str().unwrap().to_string(),
                e["fields"]["reply"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(replies["a"], "part=docs goal=ship mood=fine {really}");
    assert_eq!(replies["b"], "part=nothing goal=ship mood=fine {really}");
    let captures: Vec<Value> = find(&events, "capture")
        .iter()
        .map(|e| e["fields"].clone())
        .collect();
    assert_eq!(
        captures,
        [
            json!({"var": "plan", "json": true}),
            json!({"var": "mood", "json": false})
        ]
    );
    let room = std::fs::read_to_string(run_dir.join("room.jsonl")).unwrap();
    assert!(room.contains(r#""seat":"lead","kind":"brief""#));
}

#[tokio::test]
async fn run_json_tracks_turns_and_the_open_phase_while_running() {
    let dir = tempfile::tempdir().unwrap();
    let mut pb = inline(
        r#"
schema = "hive.playbook/1"
name = "progress"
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
        dir.path(),
    );
    let scripts = BTreeMap::from([(
        "w",
        json!([
            rule("first", echo("ok")),
            rule("second", json!({"op": "hang"}))
        ]),
    )]);
    fake_seats(&mut pb, dir.path(), &scripts);
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    let stop = CancellationToken::new();
    let trigger = stop.clone();
    let file = run_dir.join("run.json");
    let watcher = tokio::spawn(async move {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while std::time::Instant::now() < deadline {
            let run: Option<Value> = std::fs::read_to_string(&file)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok());
            if let Some(run) = run
                && run["seats"]["w"]["turns"] == 1
                && run["phases"][1]["phase"] == "two"
            {
                trigger.cancel();
                return Some(run);
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        trigger.cancel();
        None
    });
    let summary = hive_core::run(&pb, opts, stop).await.unwrap();
    let live = watcher
        .await
        .unwrap()
        .expect("run.json showed the first turn");
    assert_eq!(summary.stop_reason, StopReason::Interrupted);
    assert_eq!(live["stop_reason"], "running");
    assert!(live["phases"][1]["ended_at"].is_null());
    assert_eq!(live["phases"][0]["outcome"], "ok");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_can_be_spawned_on_a_multi_threaded_runtime() {
    let pb = Playbook::parse(
        "schema = \"hive.playbook/1\"\nname = \"x\"",
        std::path::PathBuf::from("."),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let opts = options(dir.path());
    let summary = tokio::spawn(async move {
        hive_core::run(&pb, opts, CancellationToken::new())
            .await
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(summary.stop_reason, StopReason::Completed);
}

#[tokio::test]
async fn bound_vars_render_into_mcp_env_cards_and_prompts_and_secrets_stay_out_of_records() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("base.md"),
        "<!-- for maintainers only -->\nBase card.\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("extra.md"), "Extra card.").unwrap();
    let pb = Playbook::parse(
        r#"
schema = "hive.playbook/1"
name = "bound"
[vars]
skeptic = "false"
[defaults]
card_mode = "prompt"
card_files = ["base.md", "extra.md"]
mcp = [{ type = "http", name = "bridge", url = "http://127.0.0.1:9/{bridge_path}/{name}",
         headers = [{ name = "Authorization", value = "Bearer {bridge_token}" },
                    { name = "X-Desk", value = "{desk_key}" },
                    { name = "X-Seat", value = "{seatkey.$seat}" }] }]
env = { DESK_KEY = "{desk_key}", SEAT_ROLE = "{role}" }
[[seats]]
name = "ada"
role = "worker"
[[seats]]
name = "ben"
role = "worker"
[[seats]]
name = "sk"
role = "skeptic"
when = "skeptic"
[prompts]
look = "Look at {facet.$seat}."
doubt = "Doubt it."
[[phases]]
kind = "round"
roles = ["worker"]
prompt = "look"
[[phases]]
kind = "prompt"
seat = "ada"
prompt = "doubt"
[[phases]]
kind = "prompt"
roles = ["skeptic"]
prompt = "doubt"
when = "skeptic"
"#,
        dir.path().to_path_buf(),
    )
    .unwrap()
    .bind(BTreeMap::from([
        ("bridge_path".to_string(), json!("pathseg")),
        ("bridge_token".to_string(), json!("tok-abcdef-123")),
        ("desk_key".to_string(), json!("q7z")),
        (
            "seatkey".to_string(),
            json!({"ada": "ada-only-secret", "ben": "ben-only-secret"}),
        ),
        (
            "facet".to_string(),
            json!({"ada": "the parser", "ben": "the cache"}),
        ),
    ]));
    let report = hive_core::validate(&pb);
    assert!(report.is_ok(), "{:?}", report.errors);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(pb.seats.len(), 2);
    assert_eq!(pb.phases.len(), 2);
    let mut pb = pb;
    let read = json!({"op": "room", "calls": [{"name": "room_read", "arguments": {"since": 0}}]});
    let scripts = BTreeMap::from([
        (
            "ada",
            json!([rule("Look", echo("seen")), rule("Doubt", read)]),
        ),
        (
            "ben",
            json!([rule("Look", post("post", &[], "my key is ben-only-secret"))]),
        ),
    ]);
    fake_seats(&mut pb, dir.path(), &scripts);
    for seat in &mut pb.seats {
        let dump = dir.path().join(format!("dump-{}.json", seat.name));
        let env = &mut seat.settings.env;
        env.insert("HIVE_FAKE_DUMP".into(), dump.display().to_string());
        env.insert("HIVE_FAKE_DUMP_ENV".into(), "DESK_KEY,SEAT_ROLE".into());
    }
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    let summary = hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(summary.stop_reason, StopReason::Completed);

    let dump: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join("dump-ada.json")).unwrap())
            .unwrap();
    let bridge = dump["mcpServers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == "bridge")
        .unwrap();
    assert_eq!(bridge["url"], "http://127.0.0.1:9/pathseg/ada");
    assert_eq!(
        bridge["headers"],
        json!([{"name": "Authorization", "value": "Bearer tok-abcdef-123"},
               {"name": "X-Desk", "value": "q7z"},
               {"name": "X-Seat", "value": "ada-only-secret"}])
    );
    assert_eq!(
        dump["env"],
        json!({"DESK_KEY": "q7z", "SEAT_ROLE": "worker"})
    );

    let ada = std::fs::read_to_string(run_dir.join("acp-ada.jsonl")).unwrap();
    let new = ada.lines().find(|l| l.contains("session/new")).unwrap();
    assert!(new.contains("http://127.0.0.1:9/[REDACTED]/ada"), "{new}");
    assert!(ada.contains("my key is [REDACTED]"), "ada read ben's post");
    assert!(ada.contains("Base card.\\n\\nExtra card.\\n\\n---\\n\\nLook at the parser."));
    assert!(!ada.contains("maintainers"));
    let ben = std::fs::read_to_string(run_dir.join("acp-ben.jsonl")).unwrap();
    assert!(ben.contains("Look at the cache."));
    for file in ["acp-ada.jsonl", "acp-ben.jsonl", "events.jsonl", "run.json"] {
        let text = std::fs::read_to_string(run_dir.join(file)).unwrap();
        for secret in [
            "tok-abcdef-123",
            "q7z",
            "ada-only-secret",
            "ben-only-secret",
            "pathseg",
        ] {
            assert!(!text.contains(secret), "{file} leaks {secret}");
        }
        for line in text.lines().filter(|_| file.ends_with(".jsonl")) {
            serde_json::from_str::<Value>(line).unwrap();
        }
    }
    assert!(!run_dir.join("acp-sk.jsonl").exists());
}

#[tokio::test]
async fn a_run_error_naming_a_secret_is_redacted_in_the_summary_and_run_json() {
    let dir = tempfile::tempdir().unwrap();
    let mut pb = Playbook::parse(
        r#"
schema = "hive.playbook/1"
name = "err"
[defaults]
mcp = [{ type = "http", name = "bridge", url = "http://h/{bridge_token}" }]
[[seats]]
name = "a"
role = "worker"
[prompts]
p = "hi"
[[phases]]
kind = "prompt"
seat = "a"
prompt = "p"
"#,
        dir.path().to_path_buf(),
    )
    .unwrap()
    .bind(BTreeMap::from([(
        "bridge_token".to_string(),
        json!("tok-in-error-789"),
    )]));
    fake_seats(&mut pb, dir.path(), &BTreeMap::new());
    pb.seats[0]
        .settings
        .env
        .insert("HIVE_FAKE_NEW_ERROR".into(), "1".into());
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    let summary = hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(summary.stop_reason, StopReason::Error);
    let error = summary.error.unwrap();
    assert!(error.contains("cannot reach"), "{error}");
    assert!(!error.contains("tok-in-error-789"), "{error}");
    for file in ["run.json", "events.jsonl", "acp-a.jsonl"] {
        let text = std::fs::read_to_string(run_dir.join(file)).unwrap();
        assert!(!text.contains("tok-in-error-789"), "{file}: {text}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn the_run_directory_is_private_to_its_owner() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let mut pb = inline(
        r#"
schema = "hive.playbook/1"
name = "private"
[[seats]]
name = "a"
role = "worker"
[prompts]
p = "hi"
[[phases]]
kind = "prompt"
seat = "a"
prompt = "p"
"#,
        dir.path(),
    );
    fake_seats(
        &mut pb,
        dir.path(),
        &BTreeMap::from([("a", json!([rule("hi", echo("ok"))]))]),
    );
    let mut opts = options(dir.path());
    opts.run_dir = dir.path().join("out/nested/run");
    let run_dir = opts.run_dir.clone();
    hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    let mode = std::fs::metadata(&run_dir).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700, "{mode:o}");
}

#[tokio::test]
async fn no_run_file_on_disk_holds_a_secret() {
    let dir = tempfile::tempdir().unwrap();
    let mut pb = inline(
        r#"
schema = "hive.playbook/1"
name = "disk"
[[seats]]
name = "a"
role = "worker"
[[seats]]
name = "b"
role = "worker"
[prompts]
talk = "Talk."
read = "Read."
list = "List the items."
report = "Report."
[[phases]]
kind = "prompt"
seat = "a"
prompt = "talk"
[[phases]]
kind = "prompt"
seat = "b"
prompt = "read"
[[phases]]
kind = "ledger"
seat = "a"
prompt = "list"
required = ["title"]
[[phases]]
kind = "report"
seat = "a"
prompt = "report"
output = "result.md"
"#,
        dir.path(),
    );
    let ledger = r#"{"items": [{"id": "A1", "title": "key disk-secret-77 leaked"}]}"#;
    let read = json!({"op": "room", "calls": [{"name": "room_read", "arguments": {"since": 0}}]});
    let scripts = BTreeMap::from([
        (
            "a",
            json!([
                rule("Talk", post("post", &[], "my key is disk-secret-77")),
                rule("List", echo(ledger)),
                rule("Report", echo("A1: disk-secret-77 in the report")),
            ]),
        ),
        ("b", json!([rule("Read", read)])),
    ]);
    fake_seats(&mut pb, dir.path(), &scripts);
    let mut opts = options(dir.path());
    opts.secrets = vec!["disk-secret-77".into()];
    let run_dir = opts.run_dir.clone();
    let summary = hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(summary.stop_reason, StopReason::Completed);
    let mut seen = 0;
    let files = std::fs::read_dir(&run_dir)
        .unwrap()
        .chain(std::fs::read_dir(run_dir.join("state")).unwrap());
    for entry in files {
        let path = entry.unwrap().path();
        if path.is_dir() {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains("disk-secret-77"),
            "{}: {text}",
            path.display()
        );
        if path.extension().is_some_and(|e| e == "json") && !text.trim().is_empty() {
            serde_json::from_str::<Value>(&text).unwrap();
        }
        seen += 1;
    }
    assert!(seen >= 11, "{seen} files");
    let report = std::fs::read_to_string(run_dir.join("result.md")).unwrap();
    assert_eq!(report, "A1: [REDACTED] in the report");
    let room = std::fs::read_to_string(run_dir.join("room.jsonl")).unwrap();
    assert!(room.contains("my key is [REDACTED]"), "{room}");
    for line in room.lines() {
        serde_json::from_str::<Value>(line).unwrap();
    }
    let b = std::fs::read_to_string(run_dir.join("acp-b.jsonl")).unwrap();
    assert!(b.contains("my key is [REDACTED]"), "{b}");
}

#[tokio::test]
async fn extra_run_secrets_are_redacted_outside_launch_templates_too() {
    let dir = tempfile::tempdir().unwrap();
    let mut pb = Playbook::parse(
        r#"
schema = "hive.playbook/1"
name = "extra"
[[seats]]
name = "a"
role = "worker"
[prompts]
p = "Use {note} now"
[[phases]]
kind = "prompt"
seat = "a"
prompt = "p"
"#,
        dir.path().to_path_buf(),
    )
    .unwrap()
    .bind(BTreeMap::from([(
        "note".to_string(),
        json!("note-secret-42"),
    )]));
    let scripts = BTreeMap::from([("a", json!([rule("Use", echo("I saw note-secret-42"))]))]);
    fake_seats(&mut pb, dir.path(), &scripts);
    let mut opts = options(dir.path());
    opts.secrets = vec!["note-secret-42".into()];
    let run_dir = opts.run_dir.clone();
    let summary = hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(summary.stop_reason, StopReason::Completed);
    let acp = std::fs::read_to_string(run_dir.join("acp-a.jsonl")).unwrap();
    assert!(acp.contains("Use [REDACTED] now"), "{acp}");
    for file in ["acp-a.jsonl", "events.jsonl", "run.json"] {
        let text = std::fs::read_to_string(run_dir.join(file)).unwrap();
        assert!(!text.contains("note-secret-42"), "{file}: {text}");
    }
}

const CLAIM_ROUNDS: &str = r#"
schema = "hive.playbook/1"
name = "claims"
[rules]
pile_on = true
concession_needs_evidence = true
[[seats]]
name = "a"
role = "worker"
[[seats]]
name = "b"
role = "critic"
[[seats]]
name = "c"
role = "critic"
[[seats]]
name = "h"
role = "host"
[prompts]
claim = "CLAIM {name}"
object = "OBJECT {name}"
reply = "REPLY {name}"
list = "LIST"
[[phases]]
kind = "round"
id = "claim"
seat = "a"
prompt = "claim"
[[phases]]
kind = "round"
id = "object"
roles = ["critic"]
prompt = "object"
width = 1
[[phases]]
kind = "round"
id = "reply"
seat = "a"
prompt = "reply"
[[phases]]
kind = "ledger"
id = "list"
seat = "h"
prompt = "list"
rank_field = "rank"
rank_order = ["high", "medium", "low"]
source_field = "source"
"#;

fn claim_scripts(evidence: &str) -> BTreeMap<&'static str, Value> {
    BTreeMap::from([
        (
            "a",
            json!([
                rule(
                    "CLAIM",
                    post_args(
                        json!({"body": "A-1: the cap is wrong", "target": "A-1", "rank": "high"})
                    )
                ),
                rule(
                    "REPLY",
                    post_args(
                        json!({"body": "ok, lowering it", "kind": "answer", "to": ["b", "c"], "concede": true})
                    )
                ),
            ]),
        ),
        (
            "b",
            json!([rule(
                "OBJECT",
                post_args(
                    json!({"body": format!("not that bad {evidence}"), "kind": "object", "to": ["a"], "target": "#1", "rank": "low"})
                )
            )]),
        ),
        (
            "c",
            json!([rule(
                "OBJECT",
                post_args(
                    json!({"body": "agree with b", "kind": "object", "to": ["a"], "target": "A-1", "rank": "low"})
                )
            )]),
        ),
        (
            "h",
            json!([rule(
                "LIST",
                echo(
                    r#"{"items": [{"id": "P1", "author": "a", "rank": "low", "source": ["A-1"]}]}"#
                )
            )]),
        ),
    ])
}

#[tokio::test]
async fn a_concession_to_piled_on_unevidenced_objections_keeps_the_rank() {
    let dir = tempfile::tempdir().unwrap();
    let mut pb = inline(CLAIM_ROUNDS, dir.path());
    fake_seats(&mut pb, dir.path(), &claim_scripts(""));
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    let summary = hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        summary.stop_reason,
        StopReason::Completed,
        "{:?}",
        summary.error
    );

    let room: Vec<Value> = std::fs::read_to_string(run_dir.join("room.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let objections: Vec<&Value> = room.iter().filter(|e| e["kind"] == "object").collect();
    assert_eq!(objections[0]["seat"], "b");
    assert_eq!(
        objections[0]["target"], "A-1",
        "#1 resolves to the claim's target"
    );
    assert!(objections[0]["pile_on"].is_null());
    assert_eq!(objections[0]["phase"], "object");
    assert!(
        objections[1]["pile_on"]
            .as_str()
            .unwrap()
            .starts_with("no verified evidence")
    );
    let answer = room.iter().find(|e| e["kind"] == "answer").unwrap();
    assert_eq!(answer["concession"]["evidenced"], false);

    let ledger: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(run_dir.join("ledger.json")).unwrap())
            .unwrap();
    assert_eq!(ledger[0]["rank"], "high", "the original rank stands");
    assert_eq!(ledger[0]["marks"], json!(["conceded_without_evidence"]));
    let steps: Vec<&str> = ledger[0]["history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["event"].as_str().unwrap())
        .collect();
    assert_eq!(
        steps,
        [
            "initial",
            "objection",
            "objection",
            "concession",
            "ledger",
            "restored",
            "final"
        ]
    );
    assert_eq!(ledger[0]["history"][0]["phase"], "claim");
    assert!(ledger[0]["history"][2]["pile_on"].is_string());
    let events = events(&run_dir);
    assert_eq!(
        find(&events, "rank_restored")[0]["fields"]["ids"],
        json!(["P1"])
    );
    assert!(all_dead(&seat_pids(&events)));
}

#[tokio::test]
async fn a_concession_to_an_evidenced_objection_lowers_the_rank() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("workspace")).unwrap();
    std::fs::write(dir.path().join("workspace/cap.md"), "x\nthe cap is 30s\n").unwrap();
    let toml = CLAIM_ROUNDS.replace(
        "pile_on = true",
        "pile_on = true\nverifiers = [\"form\", \"quote_exists\"]",
    );
    let mut pb = inline(&toml, dir.path());
    fake_seats(
        &mut pb,
        dir.path(),
        &claim_scripts("cap.md:2 `the cap is 30s`"),
    );
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    let summary = hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        summary.stop_reason,
        StopReason::Completed,
        "{:?}",
        summary.error
    );
    let ledger: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(run_dir.join("ledger.json")).unwrap())
            .unwrap();
    assert_eq!(ledger[0]["rank"], "low");
    assert_eq!(ledger[0]["marks"], json!([]));
    assert_eq!(ledger[0]["history"][1]["evidence_ok"], true);
    assert_eq!(ledger[0]["history"][3]["evidenced"], true);
}

#[tokio::test]
async fn under_quote_required_a_bare_line_does_not_carry_a_concession() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("workspace")).unwrap();
    std::fs::write(dir.path().join("workspace/cap.md"), "x\nthe cap is 30s\n").unwrap();
    let toml = CLAIM_ROUNDS.replace(
        "pile_on = true",
        "pile_on = true\nverifiers = [\"form\", \"quote_exists\", \"quote_required\"]",
    );
    let mut pb = inline(&toml, dir.path());
    fake_seats(
        &mut pb,
        dir.path(),
        &claim_scripts("cap.md:2 shows it is fine"),
    );
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    let summary = hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        summary.stop_reason,
        StopReason::Completed,
        "{:?}",
        summary.error
    );
    let ledger: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(run_dir.join("ledger.json")).unwrap())
            .unwrap();
    assert_eq!(ledger[0]["rank"], "high");
    assert_eq!(ledger[0]["marks"], json!(["conceded_without_evidence"]));
    assert_eq!(ledger[0]["history"][1]["evidence_ok"], false);
    assert_eq!(
        ledger[0]["history"][1]["notes"],
        json!(["quote_required: no checked quote"])
    );
}

#[tokio::test]
async fn the_rank_floor_turns_an_unverified_demotion_into_a_gap_and_a_fix() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("workspace")).unwrap();
    std::fs::write(dir.path().join("workspace/spec.md"), "a\nlimits are soft\n").unwrap();
    let mut pb = inline(
        r#"
schema = "hive.playbook/1"
name = "floor"
[rules]
verifiers = ["form", "quote_exists"]
rank_floor = true
[[seats]]
name = "h"
role = "host"
[[seats]]
name = "j"
role = "judge"
[prompts]
list = "LIST"
write = "WRITE"
fix = "FIX {gaps}"
[[phases]]
kind = "ledger"
seat = "h"
prompt = "list"
rank_field = "rank"
rank_order = ["high", "low"]
[[phases]]
kind = "report"
seat = "j"
prompt = "write"
[[phases]]
kind = "check"
fix_prompt = "fix"
section = "ACCOUNTING"
"#,
        dir.path(),
    );
    let scripts = BTreeMap::from([
        (
            "h",
            json!([rule(
                "LIST",
                echo(r#"{"items": [{"id": "P1", "rank": "high"}]}"#)
            )]),
        ),
        (
            "j",
            json!([
                rule(
                    "WRITE",
                    echo("ACCOUNTING\nP1 -> low: spec.md:2 `limits are hard`")
                ),
                rule(
                    "FIX",
                    echo("ACCOUNTING\nP1 -> low: spec.md:2 `limits are soft`")
                ),
            ]),
        ),
    ]);
    fake_seats(&mut pb, dir.path(), &scripts);
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    let summary = hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        summary.stop_reason,
        StopReason::Completed,
        "{:?}",
        summary.error
    );
    let events = events(&run_dir);
    let gaps = find(&events, "check")[0]["fields"]["gaps"][0]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        gaps.starts_with("P1 (ranked below the ledger's high floor without evidence that checks out: quote_exists"),
        "{gaps}"
    );
    assert_eq!(find(&events, "recheck")[0]["fields"]["gaps"], json!([]));
    let timeline: Value =
        serde_json::from_str(&std::fs::read_to_string(run_dir.join("run.json")).unwrap()).unwrap();
    assert_eq!(timeline["phases"][2]["outcome"], "fixed");
}

const APPEAL: &str = r#"
schema = "hive.playbook/1"
name = "appeals"
[rules]
verifiers = ["form", "quote_exists"]
[[seats]]
name = "a"
role = "worker"
[[seats]]
name = "b"
role = "worker"
[[seats]]
name = "h"
role = "host"
[[seats]]
name = "j"
role = "judge"
[prompts]
claim = "CLAIM {name}"
list = "LIST"
appeal = "APPEAL {name}: {entries}"
rule = "RULE: {appeals}"
after = "AFTER: {appeals}"
[[phases]]
kind = "round"
id = "claim"
seat = "a"
prompt = "claim"
[[phases]]
kind = "ledger"
id = "list"
seat = "h"
prompt = "list"
rank_field = "rank"
rank_order = ["high", "medium", "low"]
source_field = "source"
status_field = "status"
reject_values = ["dropped"]
[[phases]]
kind = "appeal"
id = "appeal"
prompt = "appeal"
judge = "j"
judge_prompt = "rule"
[[phases]]
kind = "prompt"
id = "after"
seat = "j"
prompt = "after"
"#;

fn appeal_scripts(rulings: &str) -> BTreeMap<&'static str, Value> {
    BTreeMap::from([
        (
            "a",
            json!([
                rule(
                    "CLAIM",
                    post_args(json!({"body": "A-1 holds", "target": "A-1", "rank": "high"}))
                ),
                rule(
                    "APPEAL a",
                    echo(
                        r#"{"appeals": [{"id": "P1", "rank": "high", "evidence": "spec.md:2 `limits are soft`"}]}"#
                    )
                ),
            ]),
        ),
        (
            "b",
            json!([rule(
                "APPEAL b",
                echo(r#"{"appeals": [{"id": "P2", "evidence": "spec.md:2 `limits are hard`"}]}"#)
            )]),
        ),
        (
            "h",
            json!([rule(
                "LIST",
                echo(
                    r#"{"items": [
                {"id": "P1", "author": "a", "rank": "low", "source": "A-1"},
                {"id": "P2", "author": "b", "rank": "high", "status": "dropped"},
                {"id": "P3", "author": "a", "rank": "high"}]}"#
                )
            )]),
        ),
        (
            "j",
            json!([rule("RULE", echo(rulings)), rule("AFTER", echo("ok"))]),
        ),
    ])
}

async fn run_appeal(rulings: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("workspace")).unwrap();
    std::fs::write(dir.path().join("workspace/spec.md"), "a\nlimits are soft\n").unwrap();
    let mut pb = inline(APPEAL, dir.path());
    fake_seats(&mut pb, dir.path(), &appeal_scripts(rulings));
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    let summary = hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        summary.stop_reason,
        StopReason::Completed,
        "{:?}",
        summary.error
    );
    (dir, run_dir)
}

fn ledger_of(run_dir: &Path) -> Vec<Value> {
    serde_json::from_str(&std::fs::read_to_string(run_dir.join("ledger.json")).unwrap()).unwrap()
}

fn step_kinds(entry: &Value) -> Vec<String> {
    entry["history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["event"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn an_appeal_with_verified_evidence_restores_the_rank() {
    let (_dir, run_dir) = run_appeal(
        r#"{"rulings": [{"id": "P1", "decision": "restore"},
                        {"id": "P2", "decision": "restore", "evidence": "they say so"}]}"#,
    )
    .await;
    let ledger = ledger_of(&run_dir);
    let p1 = ledger.iter().find(|e| e["id"] == "P1").unwrap();
    assert_eq!(p1["rank"], "high", "restored to the author's claim");
    assert_eq!(
        step_kinds(p1),
        ["initial", "ledger", "appeal", "ruling", "final"]
    );
    let appeal = &p1["history"][2];
    assert_eq!(
        (appeal["by"].as_str(), appeal["evidence_ok"].as_bool()),
        (Some("a"), Some(true))
    );
    assert_eq!(p1["history"][3]["applied"], true);
    let p2 = ledger.iter().find(|e| e["id"] == "P2").unwrap();
    assert_eq!(
        p2["status"], "dropped",
        "neither the appeal nor the ruling had real evidence"
    );
    assert_eq!(p2["history"][2]["evidence_ok"], false);
    assert_eq!(p2["history"][3]["applied"], false);
    assert_eq!(
        p2["history"][3]["problem"],
        "restore needs evidence that passes the verifiers"
    );
    let p3 = ledger.iter().find(|e| e["id"] == "P3").unwrap();
    assert_eq!(step_kinds(p3), ["initial", "final"]);

    let acp_a = std::fs::read_to_string(run_dir.join("acp-a.jsonl")).unwrap();
    assert!(acp_a.contains("APPEAL a") && acp_a.contains("P1") && !acp_a.contains("P3"));
    let acp_j = std::fs::read_to_string(run_dir.join("acp-j.jsonl")).unwrap();
    assert!(
        acp_j.contains("AFTER: [") && acp_j.contains("restore"),
        "{{appeals}} reaches later prompts"
    );
    let events = events(&run_dir);
    let appeal = &find(&events, "appeal")[0]["fields"];
    assert_eq!(appeal["appealed"], json!(["P2", "P1"]), "ledger order");
    assert_eq!(appeal["rulings"][0]["applied"], false);
    assert_eq!(appeal["rulings"][1]["applied"], true);
}

#[tokio::test]
async fn a_keep_ruling_leaves_the_lowered_rank() {
    let (_dir, run_dir) = run_appeal(
        r#"{"rulings": [{"id": "P1", "decision": "keep", "evidence": "the ledger was right"}]}"#,
    )
    .await;
    let ledger = ledger_of(&run_dir);
    let p1 = ledger.iter().find(|e| e["id"] == "P1").unwrap();
    assert_eq!(p1["rank"], "low");
    assert_eq!(p1["history"][3]["decision"], "keep");
    assert_eq!(p1["history"][3]["applied"], true);
    let events = events(&run_dir);
    assert_eq!(
        find(&events, "appeal")[0]["fields"]["rulings"][0]["problem"],
        "no ruling"
    );
}

#[tokio::test]
async fn falsify_breaks_only_with_verified_evidence_and_marks_what_held() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("workspace")).unwrap();
    std::fs::write(
        dir.path().join("workspace/notes.md"),
        "one\ntimeouts are retried\n",
    )
    .unwrap();
    let mut pb = inline(
        r#"
schema = "hive.playbook/1"
name = "falsify"
[rules]
verifiers = ["form", "quote_exists"]
[[seats]]
name = "b"
role = "critic"
[[seats]]
name = "c"
role = "critic"
[[seats]]
name = "d"
role = "critic"
[[seats]]
name = "h"
role = "host"
[prompts]
list = "LIST"
break = "FALSIFY {name}: {entries}"
[[phases]]
kind = "ledger"
seat = "h"
prompt = "list"
rank_field = "rank"
rank_order = ["high", "medium", "low"]
[[phases]]
kind = "falsify"
id = "try"
roles = ["critic"]
prompt = "break"
select = { ranks = ["high"], field = "state", values = ["clear"] }
on_broken = "lower"
"#,
        dir.path(),
    );
    let scripts = BTreeMap::from([
        (
            "h",
            json!([rule(
                "LIST",
                echo(
                    r#"{"items": [
                {"id": "P1", "author": "a", "rank": "medium", "state": "clear"},
                {"id": "P2", "author": "b", "rank": "high"},
                {"id": "P3", "author": "a", "rank": "low"}]}"#
                )
            )]),
        ),
        (
            "b",
            json!([rule(
                "FALSIFY b",
                echo(
                    r#"{"results": [{"id": "P1", "outcome": "held"}, {"id": "P2", "outcome": "broken", "evidence": "notes.md:2 `timeouts are retried`"}]}"#
                )
            )]),
        ),
        (
            "c",
            json!([rule(
                "FALSIFY c",
                echo(
                    r#"{"results": [
                {"id": "P1", "outcome": "broken", "evidence": "notes.md:2 `timeouts are retried`"},
                {"id": "P2", "outcome": "held", "evidence": "checked notes.md:2 `timeouts are retried`"}]}"#
                )
            )]),
        ),
        (
            "d",
            json!([
                once("FALSIFY d", echo("I tried hard.")),
                rule(
                    "ONLY the JSON",
                    echo(
                        r#"{"results": [{"id": "P2", "outcome": "broken", "evidence": "notes.md:2 `timeouts are never retried`"}]}"#
                    )
                ),
            ]),
        ),
    ]);
    fake_seats(&mut pb, dir.path(), &scripts);
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    let summary = hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        summary.stop_reason,
        StopReason::Completed,
        "{:?}",
        summary.error
    );
    let ledger = ledger_of(&run_dir);
    let get = |id: &str| ledger.iter().find(|e| e["id"] == id).unwrap().clone();
    let p1 = get("P1");
    assert_eq!(
        p1["rank"], "low",
        "broken with verified evidence: one rank lower"
    );
    assert_eq!(p1["marks"], json!(["broken"]));
    let p2 = get("P2");
    assert_eq!(p2["rank"], "high");
    assert_eq!(p2["marks"], json!(["survived_falsification"]));
    let tries: Vec<(String, String)> = p2["history"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["event"] == "falsify")
        .map(|s| {
            (
                s["by"].as_str().unwrap().into(),
                s["counted"].as_str().unwrap().into(),
            )
        })
        .collect();
    assert_eq!(
        tries,
        [
            ("c".to_string(), "held".to_string()),
            ("d".into(), "unclear".into())
        ],
        "b wrote P2, so b never sees it; d's quote is not in the file"
    );
    assert_eq!(step_kinds(&get("P3")), ["initial", "final"]);
    let acp_b = std::fs::read_to_string(run_dir.join("acp-b.jsonl")).unwrap();
    let prompt = acp_b
        .lines()
        .find(|l| l.contains("session/prompt") && l.contains("FALSIFY b"))
        .unwrap();
    assert!(prompt.contains("P1") && !prompt.contains("P2"), "{prompt}");
    let events = events(&run_dir);
    assert_eq!(
        find(&events, "falsify")[0]["fields"],
        json!({"broken": ["P1"], "held": ["P2"]})
    );
    assert_eq!(
        find(&events, "reply_unparsed").len(),
        1,
        "d got one repair turn"
    );
}

#[tokio::test]
async fn judge_rules_on_disputed_entries_and_the_report_sees_the_rulings() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("workspace")).unwrap();
    std::fs::write(dir.path().join("workspace/plan.md"), "x\ny\nretries: 3\n").unwrap();
    let mut pb = inline(
        r#"
schema = "hive.playbook/1"
name = "judged"
[rules]
verifiers = ["form", "quote_exists"]
[[seats]]
name = "a"
role = "worker"
[[seats]]
name = "b"
role = "worker"
[[seats]]
name = "h"
role = "host"
[[seats]]
name = "j"
role = "judge"
[[seats]]
name = "r"
role = "writer"
[prompts]
claim = "CLAIM {name}"
object = "OBJECT {name}"
list = "LIST"
judge = "JUDGE: {entries}"
write = "WRITE: {rulings}"
[[phases]]
kind = "round"
seat = "a"
prompt = "claim"
[[phases]]
kind = "round"
seat = "b"
prompt = "object"
[[phases]]
kind = "ledger"
seat = "h"
prompt = "list"
rank_field = "rank"
rank_order = ["high", "medium", "low"]
source_field = "source"
[[phases]]
kind = "judge"
id = "rule"
seat = "j"
prompt = "judge"
[[phases]]
kind = "report"
seat = "r"
prompt = "write"
"#,
        dir.path(),
    );
    let scripts = BTreeMap::from([
        (
            "a",
            json!([rule(
                "CLAIM",
                post_args(json!({"body": "A-1", "target": "A-1", "rank": "high"}))
            )]),
        ),
        (
            "b",
            json!([rule(
                "OBJECT",
                post_args(
                    json!({"body": "plan.md:3 `retries: 3`", "kind": "object", "to": ["a"], "target": "A-1", "rank": "low"})
                )
            )]),
        ),
        (
            "h",
            json!([rule(
                "LIST",
                echo(
                    r#"{"items": [
                {"id": "P1", "author": "a", "rank": "high", "source": "A-1"},
                {"id": "P2", "author": "b", "rank": "medium"}]}"#
                )
            )]),
        ),
        (
            "j",
            json!([rule(
                "JUDGE",
                echo(
                    r#"{"rulings": [{"id": "P1", "decision": "other", "rank": "medium", "evidence": "plan.md:3 `retries: 3`"}, {"id": "P2", "decision": "other", "rank": "low", "evidence": "plan.md:3 `retries: 3`"}]}"#
                )
            )]),
        ),
        ("r", json!([rule("WRITE", echo("# Result"))])),
    ]);
    fake_seats(&mut pb, dir.path(), &scripts);
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    let summary = hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        summary.stop_reason,
        StopReason::Completed,
        "{:?}",
        summary.error
    );
    let ledger = ledger_of(&run_dir);
    assert_eq!(ledger[0]["id"], "P1");
    assert_eq!(ledger[0]["rank"], "medium");
    assert_eq!(
        step_kinds(&ledger[0]),
        ["initial", "objection", "ruling", "final"]
    );
    assert_eq!(
        ledger[1]["rank"], "medium",
        "P2 was not disputed, so its ruling is ignored"
    );
    let acp_j = std::fs::read_to_string(run_dir.join("acp-j.jsonl")).unwrap();
    let judge_prompt = acp_j
        .lines()
        .find(|l| l.contains("session/prompt"))
        .unwrap();
    assert!(judge_prompt.contains("P1") && !judge_prompt.contains("P2"));
    let acp_r = std::fs::read_to_string(run_dir.join("acp-r.jsonl")).unwrap();
    let write = acp_r.lines().find(|l| l.contains("WRITE:")).unwrap();
    assert!(
        write.contains(r#"\"decision\": \"other\""#) && write.contains(r#"\"applied\": true"#),
        "{write}"
    );
    let events = events(&run_dir);
    let judged = &find(&events, "judge")[0]["fields"];
    assert_eq!(judged["ruled"][0]["to"], "medium");
    assert_eq!(judged["unruled"], json!([]));
}

fn posts(calls: &[Value]) -> Value {
    let calls: Vec<Value> = calls
        .iter()
        .map(|a| json!({"name": "room_post", "arguments": a}))
        .collect();
    json!({"op": "room", "text": "done", "calls": calls})
}

#[tokio::test]
async fn review_judged_example_runs_end_to_end_with_fake_seats() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("workspace")).unwrap();
    std::fs::write(
        dir.path().join("workspace/design.md"),
        "# Design\nRetries: 3 attempts.\nTimeout: 10s per call.\n\
         The retry section says timeouts are 30s.\nNo glossary is given.\n",
    )
    .unwrap();
    let mut pb = Playbook::load(examples_dir().join("review-judged.toml")).unwrap();
    let blind = "This is the independent round";
    let cross = "The independent round is over";
    let turn = "The host gives you this turn";
    let ledger = r#"{"items": [
  {"id": "I1", "title": "timeout contradiction", "author": "ada", "source": ["ADA-1"],
   "weight": "could", "status": "open", "backed_by": [], "objected_by": ["ben", "cy"]},
  {"id": "I2", "title": "no glossary", "author": "ben", "source": ["BEN-1"],
   "weight": "should", "status": "dropped", "objected_by": ["ada"]},
  {"id": "I3", "title": "retries are defined", "author": "ben", "source": ["BEN-2"],
   "weight": "should", "status": "clear"},
  {"id": "I4", "title": "rollout undecided", "author": "cy", "source": ["CY-1"],
   "weight": "could", "status": "open"}]}"#;
    let scripts = BTreeMap::from([
        (
            "ada",
            json!([
                rule(
                    blind,
                    posts(&[
                        json!({"body": "ADA-1: design.md:4 `The retry section says timeouts are 30s.` contradicts design.md:3",
                                           "target": "ADA-1", "rank": "must"})
                    ])
                ),
                rule(
                    cross,
                    posts(&[json!({"body": "BEN-1 is overstated", "kind": "object",
                                           "to": ["ben"], "target": "BEN-1", "rank": "could"})])
                ),
                rule(
                    turn,
                    posts(&[json!({"body": "Fine, it is minor.", "kind": "answer",
                                          "to": ["ben", "cy"], "concede": true})])
                ),
                rule(
                    "Try to break each",
                    echo(
                        r#"{"results": [{"id": "I3", "outcome": "held", "evidence": "read it"}]}"#
                    )
                ),
            ]),
        ),
        (
            "ben",
            json!([
                rule(
                    blind,
                    posts(&[
                        json!({"body": "BEN-1: design.md:5 `No glossary is given.`", "target": "BEN-1", "rank": "should"}),
                        json!({"body": "CLEAR: design.md:2 `Retries: 3 attempts.`", "target": "BEN-2"}),
                    ])
                ),
                rule(
                    cross,
                    posts(&[json!({"body": "ADA-1 is minor", "kind": "object",
                                           "to": ["ada"], "target": "ADA-1", "rank": "could"})])
                ),
                rule(
                    turn,
                    posts(&[
                        json!({"body": "It is not overstated: design.md:5", "kind": "answer", "to": ["ada"]})
                    ])
                ),
                rule(
                    "These items you raised",
                    echo(
                        r#"{"appeals": [{"id": "I2", "rank": "should", "evidence": "design.md:5 `No glossary is given.`"}]}"#
                    )
                ),
                rule(
                    "Try to break each",
                    echo(
                        r#"{"results": [{"id": "I1", "outcome": "broken", "evidence": "design.md:4 `timeouts are 10s`"}]}"#
                    )
                ),
            ]),
        ),
        (
            "cy",
            json!([
                rule(
                    blind,
                    posts(&[
                        json!({"body": "CY-1: rollout is not decided", "target": "CY-1", "rank": "could"})
                    ])
                ),
                rule(
                    cross,
                    posts(
                        &[json!({"body": "agree with ben on ADA-1", "kind": "object",
                                           "to": ["ada"], "target": "ADA-1", "rank": "could"})]
                    )
                ),
                rule(
                    "Try to break each",
                    echo(
                        r#"{"results": [
                    {"id": "I1", "outcome": "held", "evidence": "design.md:4 `The retry section says timeouts are 30s.` still contradicts design.md:3"},
                    {"id": "I3", "outcome": "broken", "evidence": "design.md:3 `Timeout: 10s per call.` is not a retry rule"}]}"#
                    )
                ),
            ]),
        ),
        (
            "host",
            json!([
                rule(
                    "Turn 1 of",
                    echo(r#"{"next": [], "stop": true, "reason": "settled"}"#)
                ),
                rule(
                    "Turn 2 of",
                    echo(r#"{"next": [], "stop": true, "reason": "done"}"#)
                ),
                rule("list every distinct item", echo(ledger)),
            ]),
        ),
        (
            "arbiter",
            json!([
                rule(
                    "You rule on appeals",
                    echo(r#"{"rulings": [{"id": "I2", "decision": "restore"}]}"#)
                ),
                rule(
                    "You rule on every disputed item",
                    echo(
                        r#"{"rulings": [
                    {"id": "I1", "decision": "keep"},
                    {"id": "I2", "decision": "keep"},
                    {"id": "I3", "decision": "other", "rank": "could", "evidence": "design.md:3 `Timeout: 10s per call.`"},
                    {"id": "I4", "decision": "other", "rank": "must", "evidence": "design.md:5 `No glossary is given.`"}]}"#
                    )
                ),
            ]),
        ),
        (
            "writer",
            json!([
                rule(
                    "write the review",
                    echo(
                        "# Result\n\nACCOUNTING\nI1 -> kept should\nI2 -> kept should\nI3 -> kept could"
                    )
                ),
                rule(
                    "does not account for",
                    echo(
                        "ACCOUNTING\nI1 -> kept must\nI2 -> kept should\nI3 -> kept could\nI4 -> dropped: design.md:5 `No glossary is given.`"
                    )
                ),
            ]),
        ),
    ]);
    fake_seats(&mut pb, dir.path(), &scripts);
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    let summary = hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        summary.stop_reason,
        StopReason::Completed,
        "{:?}",
        summary.error
    );

    let room: Vec<Value> = std::fs::read_to_string(run_dir.join("room.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let piled: Vec<&Value> = room.iter().filter(|e| e["pile_on"].is_string()).collect();
    assert_eq!(
        piled.len(),
        1,
        "the later of two unevidenced objections piles on"
    );
    assert_eq!(piled[0]["target"], "ADA-1");
    assert!(
        ["ben", "cy"].contains(&piled[0]["seat"].as_str().unwrap()),
        "whichever arrived second: {}",
        piled[0]
    );
    let concession = room.iter().find(|e| e["concede"] == true).unwrap();
    assert_eq!(concession["concession"]["evidenced"], false);

    let ledger = ledger_of(&run_dir);
    let get = |id: &str| ledger.iter().find(|e| e["id"] == id).unwrap().clone();
    let i1 = get("I1");
    assert_eq!(
        i1["weight"], "must",
        "conceded to a pile-on without evidence: the rank stands"
    );
    assert_eq!(
        i1["marks"],
        json!(["conceded_without_evidence", "survived_falsification"])
    );
    assert_eq!(
        step_kinds(&i1),
        [
            "initial",
            "objection",
            "objection",
            "concession",
            "ledger",
            "restored",
            "falsify",
            "falsify",
            "falsified",
            "ruling",
            "final"
        ]
    );
    assert_eq!(i1["history"][0]["phase"], "independent");
    assert_eq!(i1["history"][1]["phase"], "challenge");
    assert_eq!(i1["history"][3]["phase"], "discussion");
    let i2 = get("I2");
    assert_eq!(i2["weight"], "should");
    assert_eq!(
        i2["status"], "restored",
        "the appeal lifted the rejection: {i2}"
    );
    let appeal = i2["history"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["event"] == "appeal")
        .unwrap();
    assert_eq!(
        (appeal["by"].as_str(), appeal["evidence_ok"].as_bool()),
        (Some("ben"), Some(true))
    );
    let i3 = get("I3");
    assert_eq!(i3["weight"], "could");
    assert_eq!(i3["marks"], json!(["broken"]));
    let i4 = get("I4");
    assert_eq!(
        i4["weight"], "could",
        "I4 was not disputed, so the arbiter could not move it"
    );
    assert_eq!(step_kinds(&i4), ["initial", "final"]);

    let events = events(&run_dir);
    assert_eq!(
        find(&events, "rank_restored")[0]["fields"]["ids"],
        json!(["I1"])
    );
    assert_eq!(
        find(&events, "falsify")[0]["fields"],
        json!({"broken": ["I3"], "held": ["I1"]})
    );
    assert_eq!(find(&events, "judge")[0]["fields"]["unruled"], json!([]));
    assert_eq!(
        find(&events, "check")[0]["fields"]["gaps"],
        json!([
            "I1 (ranked below the ledger's must floor without a quote, file:line or room seq)",
            "I4 (missing)"
        ])
    );
    assert_eq!(find(&events, "recheck")[0]["fields"]["gaps"], json!([]));
    let result = std::fs::read_to_string(run_dir.join("result.md")).unwrap();
    assert!(result.contains("I4 -> dropped: design.md:5"), "{result}");
    let acp_writer = std::fs::read_to_string(run_dir.join("acp-writer.jsonl")).unwrap();
    let report_prompt = acp_writer
        .lines()
        .find(|l| l.contains("session/prompt") && l.contains("write the review"))
        .unwrap();
    assert!(
        report_prompt.contains(r#"\"event\": \"restored\""#)
            && report_prompt.contains("conceded_without_evidence")
            && !report_prompt.contains(r#"\"event\": \"final\""#),
        "{{ledger}} shows disputed entries' history: {report_prompt}"
    );
    let run: Value =
        serde_json::from_str(&std::fs::read_to_string(run_dir.join("run.json")).unwrap()).unwrap();
    assert_eq!(run["phases"].as_array().unwrap().len(), 9);
    assert!(all_dead(&seat_pids(&events)), "seat processes left behind");
}

#[tokio::test]
async fn appeals_reach_authors_named_in_any_case_and_count_once_per_entry() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("workspace")).unwrap();
    std::fs::write(dir.path().join("workspace/spec.md"), "a\nlimits are soft\n").unwrap();
    let mut pb = inline(APPEAL, dir.path());
    let mut scripts = appeal_scripts(r#"{"rulings": [{"id": "P1", "decision": "restore"}]}"#);
    scripts.insert(
        "h",
        json!([rule(
            "LIST",
            echo(r#"{"items": [{"id": "P1", "author": "A", "rank": "low", "source": "A-1"}]}"#)
        )]),
    );
    scripts.insert(
        "a",
        json!([
            rule(
                "CLAIM",
                post_args(json!({"body": "A-1 holds", "target": "A-1", "rank": "high"}))
            ),
            rule(
                "APPEAL a",
                echo(
                    r#"{"appeals": [
                {"id": "P1", "rank": "high", "evidence": "spec.md:2 `limits are soft`"},
                {"id": "P1", "rank": "high", "evidence": "spec.md:2 `limits are hard as stone`"}]}"#
                )
            ),
        ]),
    );
    fake_seats(&mut pb, dir.path(), &scripts);
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    let summary = hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        summary.stop_reason,
        StopReason::Completed,
        "{:?}",
        summary.error
    );
    let ledger = ledger_of(&run_dir);
    assert_eq!(
        ledger[0]["author"], "a",
        "the author is normalised to the seat name"
    );
    assert_eq!(ledger[0]["history"][0]["source"], "room");
    assert_eq!(ledger[0]["rank"], "high");
    let appeals = ledger[0]["history"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["event"] == "appeal")
        .count();
    assert_eq!(appeals, 1, "the duplicate appeal is dropped");
}

#[tokio::test]
async fn an_advisory_judge_moves_nothing_recuses_its_own_entries_and_repairs_in_scope() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("workspace")).unwrap();
    std::fs::write(
        dir.path().join("workspace/plan.md"),
        "x\ny\nretries are capped at 3\n",
    )
    .unwrap();
    let mut pb = inline(
        r#"
schema = "hive.playbook/1"
name = "advisory"
[rules]
verifiers = ["form", "quote_exists"]
[[seats]]
name = "a"
role = "worker"
[[seats]]
name = "h"
role = "host"
[[seats]]
name = "j"
role = "judge"
[prompts]
list = "LIST"
judge = "JUDGE: {entries}"
repair = "REPAIR JSON ONLY for {entries}"
after = "AFTER: {rulings}"
[[phases]]
kind = "ledger"
seat = "h"
prompt = "list"
rank_field = "rank"
rank_order = ["high", "low"]
[[phases]]
kind = "judge"
seat = "j"
prompt = "judge"
repair_prompt = "repair"
apply = false
select = { ranks = ["high"] }
[[phases]]
kind = "prompt"
seat = "a"
prompt = "after"
"#,
        dir.path(),
    );
    let scripts = BTreeMap::from([
        (
            "h",
            json!([rule(
                "LIST",
                echo(
                    r#"{"items": [
                {"id": "P1", "author": "a", "rank": "high"},
                {"id": "P2", "author": "J", "rank": "high"}]}"#
                )
            )]),
        ),
        (
            "j",
            json!([
                rule("JUDGE", echo("thinking out loud")),
                rule(
                    "REPAIR",
                    echo(
                        r#"{"rulings": [{"id": "P1", "decision": "other", "rank": "low", "evidence": "plan.md:3 `retries are capped at 3`"}]}"#
                    )
                ),
            ]),
        ),
        ("a", json!([rule("AFTER", echo("ok"))])),
    ]);
    fake_seats(&mut pb, dir.path(), &scripts);
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    let summary = hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        summary.stop_reason,
        StopReason::Completed,
        "{:?}",
        summary.error
    );
    let ledger = ledger_of(&run_dir);
    assert_eq!(ledger[0]["rank"], "high", "advisory rulings change nothing");
    let ruling = ledger[0]["history"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["event"] == "ruling")
        .unwrap();
    assert_eq!(
        (
            ruling["advisory"].as_bool(),
            ruling["applied"].as_bool(),
            ruling["to"].as_str()
        ),
        (Some(true), Some(false), Some("low"))
    );
    let acp_j = std::fs::read_to_string(run_dir.join("acp-j.jsonl")).unwrap();
    let repair = acp_j
        .lines()
        .find(|l| l.contains("session/prompt") && l.contains("REPAIR"))
        .unwrap();
    assert!(
        repair.contains("P1") && !repair.contains("<entries>") && !repair.contains("P2"),
        "{repair}"
    );
    let events = events(&run_dir);
    let judged = &find(&events, "judge")[0]["fields"];
    assert_eq!(judged["recused"], json!(["P2"]), "j wrote P2");
    let acp_a = std::fs::read_to_string(run_dir.join("acp-a.jsonl")).unwrap();
    assert!(
        acp_a.contains(r#"\"advisory\": true"#),
        "{{rulings}} carries advisory rulings"
    );
}

fn ask(path: &Path) -> Value {
    json!({"op": "permission", "toolCall": {"title": "Read", "kind": "read",
           "rawInput": {"file_path": path}}})
}

/// Runs one seat with `permission` (unset when `None`) through three
/// requests: inside the workspace, outside it and through a symlink out.
async fn permission_run(permission: Option<&str>) -> (Vec<Value>, Vec<String>) {
    let dir = tempfile::tempdir().unwrap();
    let setting = permission
        .map(|p| format!("permission = {p:?}\n"))
        .unwrap_or_default();
    let mut pb = inline(
        &format!(
            r#"
schema = "hive.playbook/1"
name = "perm"
[[seats]]
name = "a"
role = "worker"
{setting}
[prompts]
inside = "Ask inside"
outside = "Ask outside"
escape = "Ask escape"
[[phases]]
kind = "prompt"
seat = "a"
prompt = "inside"
[[phases]]
kind = "prompt"
seat = "a"
prompt = "outside"
[[phases]]
kind = "prompt"
seat = "a"
prompt = "escape"
"#
        ),
        dir.path(),
    );
    let opts = options(dir.path());
    let ws = opts.workspace.clone();
    std::fs::write(ws.join("in.txt"), "").unwrap();
    std::fs::write(dir.path().join("out.txt"), "").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.path().join("out.txt"), ws.join("link.txt")).unwrap();
    let scripts = BTreeMap::from([(
        "a",
        json!([
            rule("Ask inside", ask(&ws.join("in.txt"))),
            rule("Ask outside", ask(&dir.path().join("out.txt"))),
            rule("Ask escape", ask(&ws.join("link.txt"))),
        ]),
    )]);
    fake_seats(&mut pb, dir.path(), &scripts);
    let run_dir = opts.run_dir.clone();
    let summary = hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(summary.stop_reason, StopReason::Completed);
    let events = events(&run_dir);
    let decisions: Vec<Value> = find(&events, "permission")
        .into_iter()
        .map(|e| e["fields"].clone())
        .collect();
    let replies: Vec<String> = find(&events, "turn")
        .into_iter()
        .map(|e| {
            e["fields"]["reply"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        })
        .collect();
    (decisions, replies)
}

#[cfg(unix)]
#[tokio::test]
async fn a_workspace_seat_may_touch_only_paths_inside_the_workspace() {
    let (decisions, replies) = permission_run(Some("workspace")).await;
    let shown: Vec<(&str, &str)> = decisions
        .iter()
        .map(|d| (d["tool"].as_str().unwrap(), d["decision"].as_str().unwrap()))
        .collect();
    assert_eq!(
        shown,
        [("Read", "allow"), ("Read", "reject"), ("Read", "reject")]
    );
    assert!(
        decisions[0]["paths"][0]
            .as_str()
            .unwrap()
            .ends_with("in.txt")
    );
    assert!(decisions[2]["reason"].as_str().unwrap().contains("outside"));
    assert!(replies[0].contains("\"once\""), "{replies:?}");
    assert!(replies[1].contains("\"no\""), "{replies:?}");
    assert!(replies[2].contains("\"no\""), "{replies:?}");
}

#[cfg(unix)]
#[tokio::test]
async fn reject_refuses_everything_and_the_default_still_allows() {
    let (decisions, _) = permission_run(Some("reject")).await;
    assert!(
        decisions.iter().all(|d| d["decision"] == "reject"),
        "{decisions:?}"
    );
    assert_eq!(decisions.len(), 3);
    let (decisions, _) = permission_run(None).await;
    assert!(
        decisions.iter().all(|d| d["decision"] == "allow"),
        "{decisions:?}"
    );
    assert_eq!(decisions.len(), 3);
}

#[test]
fn an_unknown_permission_is_refused_and_dry_run_shows_the_setting() {
    let dir = tempfile::tempdir().unwrap();
    let text = |value: &str| {
        format!(
            r#"
schema = "hive.playbook/1"
name = "perm"
[defaults]
permission = "workspace"
[roles.critic]
permission = {value:?}
[[seats]]
name = "a"
role = "worker"
[[seats]]
name = "b"
role = "critic"
[prompts]
p = "hi"
[[phases]]
kind = "prompt"
roles = ["worker", "critic"]
prompt = "p"
"#
        )
    };
    let err = Playbook::parse(&text("anything"), dir.path().to_path_buf()).unwrap_err();
    assert!(err.to_string().contains("workspace"), "{err}");
    let pb = inline(&text("reject"), dir.path());
    let dry = hive_core::dry_run(
        &pb,
        &hive_core::DryRunOptions {
            workspace: None,
            brief: None,
            vars: &BTreeMap::new(),
        },
    );
    let line = |seat: &str| {
        dry.lines()
            .find(|l| l.trim_start().starts_with(&format!("{seat} role=")))
            .unwrap_or_else(|| panic!("{dry}"))
            .to_string()
    };
    assert!(line("a").contains("permission=workspace"), "{dry}");
    assert!(line("b").contains("permission=reject"), "{dry}");
}

#[tokio::test]
async fn a_workspace_seat_may_call_its_room_but_not_other_pathless_tools() {
    let dir = tempfile::tempdir().unwrap();
    let mut pb = inline(
        r#"
schema = "hive.playbook/1"
name = "roomperm"
[[seats]]
name = "a"
role = "worker"
permission = "workspace"
[prompts]
room = "Ask room"
other = "Ask other"
[[phases]]
kind = "prompt"
seat = "a"
prompt = "room"
[[phases]]
kind = "prompt"
seat = "a"
prompt = "other"
"#,
        dir.path(),
    );
    let room_call = json!({"op": "permission", "toolCall": {"title": "mcp__room__room_post",
                           "rawInput": {"kind": "post", "body": "see /etc/hosts:1"}}});
    let other_call = json!({"op": "permission", "toolCall": {"title": "mcp__notes__lookup",
                            "rawInput": {"query": "x"}}});
    let scripts = BTreeMap::from([(
        "a",
        json!([rule("Ask room", room_call), rule("Ask other", other_call)]),
    )]);
    fake_seats(&mut pb, dir.path(), &scripts);
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    let summary = hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(summary.stop_reason, StopReason::Completed);
    let events = events(&run_dir);
    let decisions: Vec<(String, String)> = find(&events, "permission")
        .into_iter()
        .map(|e| {
            (
                e["fields"]["tool"].as_str().unwrap().to_string(),
                e["fields"]["decision"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(
        decisions,
        [
            ("mcp__room__room_post".to_string(), "allow".to_string()),
            ("mcp__notes__lookup".to_string(), "reject".to_string()),
        ]
    );
}

const ACCOUNT: &str = r#"
schema = "hive.playbook/1"
name = "accounting"
[rules]
verifiers = ["form", "quote_exists", "quote_required"]
[[seats]]
name = "a"
role = "worker"
[[seats]]
name = "b"
role = "worker"
[[seats]]
name = "h"
role = "host"
[prompts]
claim = "CLAIM {name}"
object = "OBJECT {name}"
reply = "REPLY {name}"
list = "LIST"
fix = "FIX {gaps}"
[[phases]]
kind = "round"
id = "claim_a"
seat = "a"
prompt = "claim"
[[phases]]
kind = "round"
id = "claim_b"
seat = "b"
prompt = "claim"
[[phases]]
kind = "round"
id = "object"
seat = "b"
prompt = "object"
[[phases]]
kind = "round"
id = "reply"
seat = "a"
prompt = "reply"
[[phases]]
kind = "ledger"
id = "list"
seat = "h"
prompt = "list"
rank_field = "rank"
rank_order = ["high", "low"]
source_field = "source"
account_room = true
fix_prompt = "fix"
"#;

const B_ONLY: &str =
    r#"{"items": [{"id": "P2", "author": "b", "rank": "low", "source": ["B-1"]}]}"#;

/// `a` claims A-1, `b` claims B-1 and objects to A-1 without evidence, `a`
/// concedes; the ledger seat answers `list` first and `fix` to the fix prompt.
fn account_scripts(list: &str, fix: Option<(&str, &str)>) -> BTreeMap<&'static str, Value> {
    let mut h = vec![once("LIST", echo(list))];
    if let Some((needle, reply)) = fix {
        h.push(rule(needle, echo(reply)));
    }
    BTreeMap::from([
        (
            "a",
            json!([
                rule(
                    "CLAIM",
                    post_args(json!({"body": "the cap is wrong", "target": "A-1", "rank": "high"}))
                ),
                rule(
                    "REPLY",
                    post_args(
                        json!({"body": "fine", "kind": "answer", "to": ["b"], "concede": true})
                    )
                ),
            ]),
        ),
        (
            "b",
            json!([
                rule(
                    "CLAIM",
                    post_args(json!({"body": "naming is off", "target": "B-1", "rank": "low"}))
                ),
                rule(
                    "OBJECT",
                    post_args(
                        json!({"body": "not that bad", "kind": "object", "to": ["a"], "target": "A-1", "rank": "low"})
                    )
                ),
            ]),
        ),
        ("h", Value::Array(h)),
    ])
}

async fn run_account(
    toml: &str,
    scripts: &BTreeMap<&str, Value>,
) -> (tempfile::TempDir, Vec<Value>) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("workspace")).unwrap();
    std::fs::write(
        dir.path().join("workspace/cap.md"),
        "x\nthe documented cap is 30s\n",
    )
    .unwrap();
    let mut pb = inline(toml, dir.path());
    fake_seats(&mut pb, dir.path(), scripts);
    let opts = options(dir.path());
    let summary = hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        summary.stop_reason,
        StopReason::Completed,
        "{:?}",
        summary.error
    );
    let events = events(&dir.path().join("run"));
    assert!(all_dead(&seat_pids(&events)));
    (dir, events)
}

fn ledger_outcome(run_dir: &Path) -> Value {
    let run: Value =
        serde_json::from_str(&std::fs::read_to_string(run_dir.join("run.json")).unwrap()).unwrap();
    run["phases"][4]["outcome"].clone()
}

#[tokio::test]
async fn a_conceded_claim_missing_from_the_ledger_is_a_gap_and_gets_the_fix_prompt() {
    let fixed = r##"{"items": [{"id": "P1", "author": "a", "rank": "low", "source": ["#1"]}]}"##;
    let (dir, events) = run_account(
        ACCOUNT,
        &account_scripts(B_ONLY, Some(("FIX A-1 (#1, a): missing", fixed))),
    )
    .await;
    let run_dir = dir.path().join("run");
    let account = &find(&events, "account")[0]["fields"];
    assert_eq!(account["claims"], 2);
    assert_eq!(account["gaps"], json!(["A-1 (#1, a): missing"]));
    assert_eq!(find(&events, "reaccount")[0]["fields"]["gaps"], json!([]));
    assert_eq!(ledger_outcome(&run_dir), "fixed");
    let ledger = ledger_of(&run_dir);
    let ids: Vec<&str> = ledger.iter().map(|e| e["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["P2", "P1"]);
    assert_eq!(
        step_kinds(&ledger[1]),
        ["initial", "objection", "concession", "ledger", "final"]
    );
}

#[tokio::test]
async fn without_account_room_a_vanished_claim_goes_unnoticed() {
    let toml = ACCOUNT.replace("account_room = true\nfix_prompt = \"fix\"\n", "");
    let (dir, events) = run_account(&toml, &account_scripts(B_ONLY, None)).await;
    assert!(find(&events, "account").is_empty());
    assert_eq!(ledger_outcome(&dir.path().join("run")), "ok");
    assert_eq!(ledger_of(&dir.path().join("run")).len(), 1);
}

#[tokio::test]
async fn a_claim_dropped_with_a_checked_quote_is_accounted_for() {
    let list = r#"{"items": [{"id": "P2", "author": "b", "rank": "low", "source": ["B-1"]}],
                   "dropped": [{"source": "A-1", "reason": "cap.md:2 `the documented cap is 30s`"}]}"#;
    let (dir, events) = run_account(ACCOUNT, &account_scripts(list, None)).await;
    let account = &find(&events, "account")[0]["fields"];
    assert_eq!(account["dropped"], json!(["A-1"]));
    assert_eq!(account["gaps"], json!([]));
    assert!(find(&events, "reaccount").is_empty());
    assert_eq!(ledger_outcome(&dir.path().join("run")), "ok");
}

#[tokio::test]
async fn under_quote_required_a_drop_with_bare_text_stays_a_gap() {
    let list = r##"{"items": [{"id": "P2", "author": "b", "rank": "low", "source": ["B-1"]}],
                   "dropped": [{"source": "#1", "reason": "cap.md:2 shows it is fine"}]}"##;
    let again = r#"{"dropped": [{"source": "A-1", "reason": "it was conceded"}]}"#;
    let (dir, events) = run_account(
        ACCOUNT,
        &account_scripts(list, Some(("FIX A-1 (#1, a)", again))),
    )
    .await;
    let gaps = find(&events, "account")[0]["fields"]["gaps"].clone();
    let gap = gaps[0].as_str().unwrap();
    assert!(
        gap.starts_with("A-1 (#1, a): dropped without evidence that checks out (")
            && gap.contains("quote_required: no checked quote"),
        "{gap}"
    );
    let left = &find(&events, "reaccount")[0]["fields"]["gaps"];
    assert_eq!(left.as_array().unwrap().len(), 1);
    assert_eq!(ledger_outcome(&dir.path().join("run")), "gaps_left");
}

#[tokio::test]
async fn untargeted_posts_are_not_claims_and_an_entry_spanning_two_claims_is_marked_merged() {
    let note = json!({"op": "room", "text": "done", "calls": [
        {"name": "room_post", "arguments": {"body": "general notes, no item"}},
        {"name": "room_post", "arguments": {"body": "the cap is wrong", "target": "A-1", "rank": "high"}},
    ]});
    let mut scripts = account_scripts(
        r#"{"items": [{"id": "P1", "author": "a", "rank": "high", "source": ["A-1", "B-1"]}]}"#,
        None,
    );
    scripts.insert("a", json!([rule("CLAIM", note)]));
    let (dir, events) = run_account(ACCOUNT, &scripts).await;
    let account = &find(&events, "account")[0]["fields"];
    assert_eq!(account["claims"], 2);
    assert_eq!(account["gaps"], json!([]));
    assert_eq!(find(&events, "merged")[0]["fields"]["ids"], json!(["P1"]));
    let ledger = ledger_of(&dir.path().join("run"));
    assert_eq!(ledger[0]["marks"], json!(["merged"]));
}

#[test]
fn dry_run_shows_account_room_and_the_fix_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let pb = inline(ACCOUNT, dir.path());
    let dry = hive_core::dry_run(
        &pb,
        &hive_core::DryRunOptions {
            workspace: None,
            brief: None,
            vars: &BTreeMap::new(),
        },
    );
    assert!(
        dry.contains("[5] ledger \"list\"  seats=h key=items id=id rank=rank:high>low account_room=true source=source output=ledger.json"),
        "{dry}"
    );
    assert!(dry.contains("-- h fix: \"fix\" --"), "{dry}");
}
