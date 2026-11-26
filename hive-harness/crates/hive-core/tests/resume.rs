mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::*;
use hive_core::{Playbook, ResumeOptions, RunError, StopReason};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

const SECRET: &str = "tok-secret-0123456789";

const PLAYBOOK: &str = r#"
schema = "hive.playbook/1"
name = "resumable"
[defaults]
env = { HIVE_TOKEN = "{token}" }
[[seats]]
name = "a"
role = "worker"
[[seats]]
name = "b"
role = "worker"
[[seats]]
name = "lead"
role = "lead"
[prompts]
plan = "Plan the work."
answer = "Answer the plan: {plan.steps}"
list = "List the items."
report = "Report on {ledger_count} items."
[[phases]]
kind = "prompt"
id = "plan"
seat = "lead"
prompt = "plan"
capture = "plan"
[[phases]]
kind = "round"
id = "answers"
roles = ["worker"]
prompt = "answer"
[[phases]]
kind = "ledger"
id = "ledger"
seat = "lead"
prompt = "list"
required = ["title"]
[[phases]]
kind = "report"
id = "report"
seat = "lead"
prompt = "report"
output = "result.md"
"#;

const LEDGER: &str = r#"{"items": [
  {"id": "A1", "title": "first point", "author": "a"},
  {"id": "B1", "title": "second point", "author": "b"}
]}"#;

fn post(body: &str) -> Value {
    json!({"op": "room", "text": "done", "calls": [{
        "name": "room_post",
        "arguments": {"kind": "post", "body": body},
    }]})
}

fn scripts(list: Value) -> BTreeMap<&'static str, Value> {
    BTreeMap::from([
        ("a", json!([rule("Answer", post("A1: first point"))])),
        ("b", json!([rule("Answer", post("B1: second point"))])),
        (
            "lead",
            json!([
                rule("Plan", echo(r#"{"steps": "two"}"#)),
                rule("List", list),
                rule("Report", echo("# Report\nA1 and B1 hold.")),
            ]),
        ),
    ])
}

fn playbook(text: &str, dir: &Path, token: Option<&str>, list: Value) -> Playbook {
    let vars = token
        .map(|t| BTreeMap::from([("token".to_string(), json!(t))]))
        .unwrap_or_default();
    let mut pb = Playbook::parse(text, dir.to_path_buf()).unwrap().bind(vars);
    if token.is_some() {
        let report = hive_core::validate(&pb);
        assert!(report.is_ok(), "{:?}", report.errors);
    }
    fake_seats(&mut pb, dir, &scripts(list));
    pb
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn json_file(path: &Path) -> Value {
    serde_json::from_str(&read(path)).unwrap()
}

/// Prompts the harness sent to a seat, across every session of the run.
fn prompts(run_dir: &Path, seat: &str) -> Vec<String> {
    read(&run_dir.join(format!("acp-{seat}.jsonl")))
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|f| f["dir"] == "out" && f["method"] == "session/prompt")
        .map(|f| {
            f["params"]["prompt"][0]["text"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect()
}

fn resume_options() -> ResumeOptions {
    ResumeOptions::default()
}

/// Runs to completion in `<dir>/run`; returns the run directory.
async fn complete(dir: &Path) -> PathBuf {
    let pb = playbook(PLAYBOOK, dir, Some(SECRET), echo(LEDGER));
    let opts = options(dir);
    let run_dir = opts.run_dir.clone();
    let summary = hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(summary.stop_reason, StopReason::Completed, "{summary:?}");
    run_dir
}

/// Starts a run whose ledger turn never ends and interrupts it there.
async fn interrupted(dir: &Path, text: &str) -> PathBuf {
    let pb = playbook(text, dir, Some(SECRET), json!({"op": "hang"}));
    let opts = options(dir);
    let run_dir = opts.run_dir.clone();
    let stop = CancellationToken::new();
    let run = tokio::spawn({
        let stop = stop.clone();
        async move { hive_core::run(&pb, opts, stop).await }
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let waiting = std::fs::read_to_string(run_dir.join("acp-lead.jsonl"))
            .is_ok_and(|log| log.contains("List the items"));
        if waiting && run_dir.join("state/02-answers.json").exists() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "ledger turn never started"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let second = playbook(text, dir, Some(SECRET), json!({"op": "hang"}));
    let busy = hive_core::resume(
        &second,
        &run_dir,
        resume_options(),
        CancellationToken::new(),
    )
    .await;
    assert!(
        matches!(busy, Err(RunError::Locked { .. })),
        "a live run is locked: {busy:?}"
    );
    stop.cancel();
    let summary = run.await.unwrap().unwrap();
    assert_eq!(summary.stop_reason, StopReason::Interrupted);
    run_dir
}

#[tokio::test]
async fn a_resumed_run_finishes_with_the_ledger_an_uninterrupted_run_gets() {
    let clean = tempfile::tempdir().unwrap();
    let expected = json_file(&complete(clean.path()).await.join("ledger.json"));

    let dir = tempfile::tempdir().unwrap();
    let run_dir = interrupted(dir.path(), PLAYBOOK).await;
    std::fs::write(run_dir.join("room.pre-resume-1.jsonl"), "kept").unwrap();
    let pb = playbook(PLAYBOOK, dir.path(), Some(SECRET), echo(LEDGER));
    let summary = hive_core::resume(&pb, &run_dir, resume_options(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(summary.stop_reason, StopReason::Completed, "{summary:?}");

    assert_eq!(json_file(&run_dir.join("ledger.json")), expected);
    assert_eq!(
        read(&run_dir.join("result.md")),
        "# Report\nA1 and B1 hold."
    );
    assert_eq!(prompts(&run_dir, "a").len(), 1, "answers ran once");
    let lead = prompts(&run_dir, "lead");
    assert_eq!(lead.len(), 4, "plan, hung list, list, report: {lead:#?}");
    assert!(lead[2].starts_with("This run continues an earlier one"));
    assert!(lead[2].contains("rewound to seq 2"), "{}", lead[2]);
    assert!(lead[2].contains("new session"), "{}", lead[2]);
    assert!(lead[2].contains("Phases already finished: plan, answers."));
    assert!(lead[2].ends_with("List the items."), "{}", lead[2]);
    assert!(!lead[3].contains("continues an earlier one"));

    let events = events(&run_dir);
    let resumed = find(&events, "resumed");
    assert_eq!(resumed.len(), 1);
    assert_eq!(resumed[0]["fields"]["next"], "ledger");
    assert_eq!(find(&events, "catch_up").len(), 3);
    let opened: Vec<&Value> = find(&events, "seat_open")
        .into_iter()
        .filter(|e| e["fields"]["session"] == "new")
        .collect();
    assert_eq!(opened.len(), 3);
    let run = json_file(&run_dir.join("run.json"));
    assert_eq!(run["stop_reason"], "completed");
    assert_eq!(run["resumes"], 1);
    assert_eq!(run["seats"]["a"]["turns"], 1);
    assert_eq!(
        run["seats"]["lead"]["turns"], 3,
        "the interrupted turn never finished"
    );
    assert_eq!(
        run["seats"]["lead"]["cost_usd"], 0.5,
        "cost before the resume is kept"
    );
    let phases: Vec<&str> = run["phases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["phase"].as_str().unwrap())
        .collect();
    assert_eq!(phases, ["plan", "answers", "ledger", "report"]);
    assert_eq!(read(&run_dir.join("room.pre-resume-1.jsonl")), "kept");
    assert!(read(&run_dir.join("room.pre-resume-2.jsonl")).contains("A1: first point"));
    assert!(run_dir.join("state/04-report.json").exists());
    assert!(all_dead(&seat_pids(&events)));
}

#[tokio::test]
async fn checkpoints_hold_hashes_of_run_time_vars_never_their_values() {
    let dir = tempfile::tempdir().unwrap();
    let run_dir = complete(dir.path()).await;
    let mut names = Vec::new();
    for entry in std::fs::read_dir(run_dir.join("state")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name == ".lock" {
            continue;
        }
        names.push(name);
        let text = read(&path);
        assert!(!text.contains(SECRET), "{}", path.display());
        let cp: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(cp["vars"]["token"].as_str().unwrap().len(), 64);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{}", path.display());
        }
    }
    names.sort();
    assert_eq!(
        names,
        [
            "00-start.json",
            "01-plan.json",
            "02-answers.json",
            "03-ledger.json",
            "04-report.json"
        ]
    );
    let answers = json_file(&run_dir.join("state/02-answers.json"));
    assert_eq!(answers["outputs"]["plan"], json!({"steps": "two"}));
    assert!(answers["ledger"].is_null());
}

#[tokio::test]
async fn resume_refuses_a_changed_playbook_and_missing_or_changed_vars() {
    let dir = tempfile::tempdir().unwrap();
    let run_dir = interrupted(dir.path(), PLAYBOOK).await;
    let refused = async |pb: Playbook| match hive_core::resume(
        &pb,
        &run_dir,
        resume_options(),
        CancellationToken::new(),
    )
    .await
    {
        Err(RunError::Resume { reason, .. }) => reason,
        other => panic!("expected a refusal, got {other:?}"),
    };

    let edited = format!("{PLAYBOOK}\n# edited\n");
    let changed = refused(playbook(&edited, dir.path(), Some(SECRET), echo(LEDGER))).await;
    assert!(changed.contains("the playbook changed"), "{changed}");

    let missing = refused(playbook(PLAYBOOK, dir.path(), None, echo(LEDGER))).await;
    assert!(missing.contains("missing: token"), "{missing}");

    let other = "tok-other-0123456789";
    let differs = refused(playbook(PLAYBOOK, dir.path(), Some(other), echo(LEDGER))).await;
    assert!(differs.contains("differ"), "{differs}");
    assert!(differs.contains("token"), "{differs}");
    for text in [&changed, &missing, &differs] {
        assert!(!text.contains(SECRET) && !text.contains(other), "{text}");
    }
    let run = json_file(&run_dir.join("run.json"));
    assert_eq!(
        run["stop_reason"], "interrupted",
        "a refusal leaves the run alone"
    );
    assert!(!run_dir.join("room.pre-resume-1.jsonl").exists());
}

#[tokio::test]
async fn a_seat_gets_its_session_back_when_the_agent_can_load_it() {
    let dir = tempfile::tempdir().unwrap();
    let text = PLAYBOOK.replace(
        "env = { HIVE_TOKEN = \"{token}\" }",
        "env = { HIVE_TOKEN = \"{token}\", HIVE_FAKE_LOAD_SESSION = \"1\" }",
    );
    let run_dir = interrupted(dir.path(), &text).await;
    let saved = json_file(&run_dir.join("state/02-answers.json"));
    let lead_session = saved["seats"]["lead"]["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(lead_session.starts_with("fake-session-"), "{lead_session}");

    let pb = playbook(&text, dir.path(), Some(SECRET), echo(LEDGER));
    let summary = hive_core::resume(&pb, &run_dir, resume_options(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(summary.stop_reason, StopReason::Completed, "{summary:?}");
    let events = events(&run_dir);
    let reopened: Vec<&Value> = find(&events, "seat_open")
        .into_iter()
        .filter(|e| e["fields"]["session"].is_string())
        .collect();
    assert_eq!(reopened.len(), 3);
    assert!(reopened.iter().all(|e| e["fields"]["session"] == "loaded"));
    let notices = find(&events, "catch_up");
    assert_eq!(notices.len(), 3);
    assert!(notices.iter().all(|e| e["fields"]["session"] == "loaded"));
    let lead = prompts(&run_dir, "lead");
    let notice = &lead[2];
    assert!(notice.contains("Phase ledger starts over"), "{notice}");
    assert!(notice.contains("Re-read the room since seq 2"), "{notice}");
    assert!(!notice.contains("new session"), "{notice}");
    let log = read(&run_dir.join("acp-lead.jsonl"));
    let load = log
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|f| f["method"] == "session/load")
        .expect("session/load sent");
    assert_eq!(load["params"]["sessionId"], lead_session.as_str());
    assert_eq!(
        json_file(&run_dir.join("ledger.json"))[0]["id"],
        "A1",
        "the ledger reply after the load is not mixed with replayed history"
    );
}

#[tokio::test]
async fn replay_reuses_earlier_phases_and_runs_the_rest_with_the_new_playbook() {
    let dir = tempfile::tempdir().unwrap();
    let source = complete(dir.path()).await;
    let text = PLAYBOOK.replace(
        "Report on {ledger_count} items.",
        "Judge again: {ledger_count}.",
    );
    let mut pb = playbook(&text, dir.path(), Some(SECRET), echo(LEDGER));
    let lead_rules = json!([rule("Judge again: 2.", echo("# Second opinion"))]);
    fake_seats(&mut pb, dir.path(), &BTreeMap::from([("lead", lead_rules)]));
    let out = dir.path().join("replay");
    let summary = hive_core::replay(
        &pb,
        &source,
        "report",
        out.clone(),
        resume_options(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(summary.stop_reason, StopReason::Completed, "{summary:?}");
    assert_eq!(read(&out.join("result.md")), "# Second opinion");
    assert_eq!(
        json_file(&out.join("ledger.json")),
        json_file(&source.join("ledger.json"))
    );
    assert_eq!(prompts(&out, "lead").len(), 1, "only the report turn ran");
    assert!(prompts(&out, "a").is_empty() && prompts(&out, "b").is_empty());
    assert_eq!(
        read(&out.join("room.jsonl")),
        read(&source.join("room.jsonl"))
    );
    let run = json_file(&out.join("run.json"));
    assert_eq!(run["replayed_from"]["phase"], "report");
    assert_eq!(run["playbook"]["sha256"], pb.sha256);
    let copied = json_file(&out.join("state/02-answers.json"));
    assert_eq!(copied["playbook"]["sha256"], pb.sha256);
    assert_eq!(find(&events(&out), "replayed")[0]["fields"]["copied"], 4);
    assert!(out.join("state/04-report.json").exists());
    assert_eq!(
        read(&source.join("result.md")),
        "# Report\nA1 and B1 hold.",
        "the source run is untouched"
    );
}

#[tokio::test]
async fn replay_refuses_a_playbook_whose_earlier_phases_differ() {
    let dir = tempfile::tempdir().unwrap();
    let source = complete(dir.path()).await;
    let refused = async |text: &str, from: &str, token: Option<&str>| {
        let pb = playbook(text, dir.path(), token, echo(LEDGER));
        let out = dir.path().join(format!("replay-{from}"));
        match hive_core::replay(
            &pb,
            &source,
            from,
            out.clone(),
            resume_options(),
            CancellationToken::new(),
        )
        .await
        {
            Err(RunError::Replay { reason, .. }) => {
                assert!(!out.exists(), "nothing is written for a refused replay");
                reason
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
    };
    let renamed = PLAYBOOK.replace("id = \"answers\"", "id = \"replies\"");
    let reason = refused(&renamed, "report", Some(SECRET)).await;
    assert!(
        reason.contains("phase 2 is round \"answers\" in the run but round \"replies\""),
        "{reason}"
    );
    let reason = refused(PLAYBOOK, "verdict", Some(SECRET)).await;
    assert!(reason.contains("no phase \"verdict\""), "{reason}");
    let reason = refused(PLAYBOOK, "report", None).await;
    assert!(reason.contains("missing: token"), "{reason}");
}

#[tokio::test]
async fn a_replay_that_stops_resumes_with_its_own_vars_and_warns_about_changed_phases() {
    let dir = tempfile::tempdir().unwrap();
    let source = complete(dir.path()).await;
    let text = PLAYBOOK
        .replace(
            "Report on {ledger_count} items.",
            "Judge again: {ledger_count}.",
        )
        .replace("List the items.", "List every item.");
    let replay_pb = |list: Value| {
        let mut pb = Playbook::parse(&text, dir.path().to_path_buf())
            .unwrap()
            .bind(BTreeMap::from([
                ("token".to_string(), json!(SECRET)),
                ("mood".to_string(), json!("calm-and-careful")),
            ]));
        fake_seats(
            &mut pb,
            dir.path(),
            &BTreeMap::from([("lead", json!([rule("Judge again", list)]))]),
        );
        pb
    };
    let out = dir.path().join("replay");
    let stop = CancellationToken::new();
    let run = tokio::spawn({
        let (pb, source, out, stop) = (
            replay_pb(json!({"op": "hang"})),
            source.clone(),
            out.clone(),
            stop.clone(),
        );
        async move { hive_core::replay(&pb, &source, "report", out, resume_options(), stop).await }
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !std::fs::read_to_string(out.join("acp-lead.jsonl"))
        .is_ok_and(|l| l.contains("Judge again"))
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "report turn never started"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    stop.cancel();
    assert_eq!(
        run.await.unwrap().unwrap().stop_reason,
        StopReason::Interrupted
    );
    let warned = find(&events(&out), "warning").iter().any(|e| {
        e["fields"]["reason"]
            .as_str()
            .unwrap()
            .contains("\"ledger\" differs")
    });
    assert!(warned, "a changed earlier phase is warned about");

    let pb = replay_pb(echo("# Judged"));
    let summary = hive_core::resume(&pb, &out, resume_options(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(summary.stop_reason, StopReason::Completed, "{summary:?}");
    assert_eq!(read(&out.join("result.md")), "# Judged");
}
