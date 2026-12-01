mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use common::*;
use hive_core::{Playbook, StopReason};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

fn fanout(units: &str) -> String {
    format!(
        r#"
schema = "hive.playbook/1"
name = "fanout"
[vars]
units = {units}
[defaults]
turn_timeout = 0.5
wrap_up_timeout = 0.5
[[seats]]
name = "unit"
role = "worker"
from = "units"
key = "name"
card = "You own {{item.path}}."
card_mode = "prompt"
[[seats]]
name = "lead"
role = "lead"
[prompts]
work = "Work on {{item.path}} as {{name}}."
[[phases]]
kind = "round"
id = "work"
roles = ["worker"]
prompt = "work"
"#
    )
}

fn rows(n: usize) -> String {
    let rows: Vec<String> = (1..=n)
        .map(|i| format!(r#"{{ name = "u{i}", path = "p{i}" }}"#))
        .collect();
    format!("[{}]", rows.join(", "))
}

fn post(body: &str) -> Value {
    json!({"op": "room", "text": "done", "calls": [{
        "name": "room_post",
        "arguments": {"kind": "post", "body": body},
    }]})
}

fn errors(text: &str) -> Vec<String> {
    hive_core::validate(&Playbook::parse(text, PathBuf::from(".")).unwrap()).errors
}

fn run_json(run_dir: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(run_dir.join("run.json")).unwrap()).unwrap()
}

#[tokio::test]
async fn ten_rows_become_ten_seats_in_one_room() {
    let dir = tempfile::tempdir().unwrap();
    let mut pb = inline(&fanout(&rows(10)), dir.path());
    let names: Vec<&str> = pb.seats.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names.len(), 11);
    assert_eq!(&names[..3], ["u1", "u2", "u3"]);
    assert_eq!(names[10], "lead");
    let scripts: BTreeMap<String, Value> = (1..=10)
        .map(|i| {
            let needle = format!("You own p{i}.\n\n---\n\nWork on p{i} as u{i}.");
            (
                format!("u{i}"),
                json!([rule(&needle, post(&format!("notes p{i}")))]),
            )
        })
        .collect();
    let scripts = scripts
        .iter()
        .map(|(k, v)| (k.as_str(), v.clone()))
        .collect();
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

    let room = std::fs::read_to_string(run_dir.join("room.jsonl")).unwrap();
    let posts: Vec<Value> = room
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|e| e["kind"] == "post")
        .collect();
    assert_eq!(posts.len(), 10, "{room}");
    let run = run_json(&run_dir);
    let items = run["items"].as_object().unwrap();
    assert_eq!(items.len(), 10);
    for i in 1..=10 {
        let item = &items[&format!("u{i}")];
        assert_eq!(item["status"], "covered", "u{i}: {item}");
        assert_eq!(item["key"], format!("u{i}"));
        assert_eq!(item["index"], i - 1);
        assert_eq!(item["reruns"], 0);
    }
    assert!(!items.contains_key("lead"));
    assert!(all_dead(&seat_pids(&events(&run_dir))));
}

#[tokio::test]
async fn a_seat_that_dies_is_rerun_once_then_marked_lost() {
    let dir = tempfile::tempdir().unwrap();
    let mut pb = inline(&fanout(&rows(3)), dir.path());
    let marker = dir.path().join("u2-hung");
    let scripts = BTreeMap::from([
        ("u1", json!([rule("Work", post("u1 notes"))])),
        (
            "u2",
            json!([
                {"match": "Work", "marker": marker.display().to_string(), "script": {"op": "hang"}},
                rule("Work", post("u2 notes")),
            ]),
        ),
        ("u3", json!([rule("Work", json!({"op": "hang"}))])),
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
    let seats_of = |event: &str| -> Vec<&str> {
        find(&events, event)
            .iter()
            .map(|e| e["seat"].as_str().unwrap())
            .collect()
    };
    let mut reruns = seats_of("seat_rerun");
    reruns.sort();
    assert_eq!(reruns, ["u2", "u3"]);
    assert_eq!(seats_of("item_lost"), ["u3"]);
    let lost = find(&events, "item_lost")[0];
    assert_eq!(lost["phase"], "work");
    assert_eq!(
        lost["fields"],
        json!({"from": "units", "index": 2, "key": "u3"})
    );
    assert_eq!(
        seats_of("seat_open").iter().filter(|s| **s == "u3").count(),
        2
    );

    let run = run_json(&run_dir);
    let status = |seat: &str| run["items"][seat]["status"].clone();
    assert_eq!(status("u1"), "covered");
    assert_eq!(status("u2"), "covered");
    assert_eq!(status("u3"), "lost");
    assert_eq!(run["items"]["u1"]["reruns"], 0);
    assert_eq!(run["items"]["u2"]["reruns"], 1);
    assert_eq!(run["items"]["u3"]["reruns"], 1);
    assert_eq!(run["seats"]["u3"]["timeouts"], 2);
    assert!(all_dead(&seat_pids(&events)), "seat processes left behind");
}

#[tokio::test]
async fn a_seat_that_posts_nothing_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    let mut pb = inline(&fanout(&rows(2)), dir.path());
    let scripts = BTreeMap::from([("u1", json!([rule("Work", post("notes"))]))]);
    fake_seats(&mut pb, dir.path(), &scripts);
    let opts = options(dir.path());
    let run_dir = opts.run_dir.clone();
    hive_core::run(&pb, opts, CancellationToken::new())
        .await
        .unwrap();
    let run = run_json(&run_dir);
    assert_eq!(run["items"]["u1"]["status"], "covered");
    assert_eq!(run["items"]["u2"]["status"], "empty");
    assert!(find(&events(&run_dir), "seat_rerun").is_empty());
}

#[test]
fn template_rows_are_checked() {
    let dup = errors(&fanout(
        r#"[{ name = "u1", path = "a" }, { name = "u1", path = "b" }]"#,
    ));
    assert_eq!(dup, [r#"seats[0] (unit): units[1]: duplicate key "u1""#]);
    let empty = errors(&fanout("[]"));
    assert_eq!(
        empty,
        [r#"seats[0] (unit): from = "units" is an empty list"#]
    );
    let unnamed = errors(&fanout(r#"[{ path = "a" }]"#));
    assert_eq!(
        unnamed,
        [r#"seats[0] (unit): units[0] has no string or number "name" to name its seat"#]
    );
    let not_rows = errors(&fanout(r#""u1""#));
    assert_eq!(
        not_rows,
        [r#"seats[0] (unit): from = "units" is not a list of tables"#]
    );
    let missing_field = errors(&fanout(r#"[{ name = "u1" }]"#));
    assert!(
        missing_field
            .iter()
            .any(|e| e.contains("uses {item.path}, which is not defined")),
        "{missing_field:?}"
    );
    assert!(
        missing_field.iter().any(|e| e
            == "seats[0] (u1, units[0]): card uses {item.path}, which its row does not define"),
        "{missing_field:?}"
    );
    let clash = errors(&fanout(r#"[{ name = "lead", path = "a" }]"#));
    assert!(
        clash
            .iter()
            .any(|e| e.contains(r#"duplicate seat name "lead""#)),
        "{clash:?}"
    );
}

#[test]
fn template_names_and_keys_without_from_are_refused() {
    let by_name = fanout(&rows(2)).replace(r#"roles = ["worker"]"#, r#"seats = ["unit"]"#);
    assert!(
        errors(&by_name)
            .iter()
            .any(|e| e.contains(r#"seat "unit" is a seat template; select its role "worker""#)),
    );
    let stray_key = fanout(&rows(2)).replace("from = \"units\"\n", "");
    let err = Playbook::parse(&stray_key, PathBuf::from(".")).unwrap_err();
    assert!(err.contains("`key` needs `from`"), "{err}");
    let numbered = fanout(&rows(2)).replace("key = \"name\"\n", "");
    let pb = Playbook::parse(&numbered, PathBuf::from(".")).unwrap();
    let names: Vec<&str> = pb.seats.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["unit-1", "unit-2", "lead"]);
}

#[test]
fn bound_rows_replace_the_default_list() {
    let pb = Playbook::parse(&fanout(&rows(2)), PathBuf::from("."))
        .unwrap()
        .bind(BTreeMap::from([(
            "units".to_string(),
            json!([{"name": "x", "path": "px"}, {"name": "y", "path": "py"}, {"name": "z", "path": "pz"}]),
        )]));
    assert!(hive_core::validate(&pb).is_ok());
    let names: Vec<&str> = pb.seats.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["x", "y", "z", "lead"]);
}

#[test]
fn client_rows_need_client_vars_and_respect_max_items() {
    let pb = Playbook::parse(&fanout(&rows(2)), PathBuf::from(".")).unwrap();
    assert_eq!(
        pb.client_var_errors(["units"]),
        [
            r#"var "units" is set by the playbook's [vars]; a client may set it only if [serve] client_vars lists it"#
        ]
    );
    let no_default = fanout(&rows(2)).replace("units = [", "unused = [");
    let pb = Playbook::parse(&no_default, PathBuf::from(".")).unwrap();
    assert_eq!(
        pb.client_var_errors(["units"]),
        [
            r#"var "units" feeds seat template "unit"; a client may set it only if [serve] client_vars lists it"#
        ]
    );
    let allowed = format!(
        "{}\n[serve]\nclient_vars = [\"units\"]\nmax_items = 2\n",
        fanout(&rows(2))
    );
    let pb = Playbook::parse(&allowed, PathBuf::from(".")).unwrap();
    assert!(pb.client_var_errors(["units"]).is_empty());
    let three = BTreeMap::from([("units".to_string(), json!([{}, {}, {}]))]);
    assert_eq!(
        pb.client_item_errors(&three),
        [r#"var "units" has 3 rows; [serve] max_items allows 2"#]
    );
    let many: Vec<Value> = (0..33).map(|i| json!({"name": format!("u{i}")})).collect();
    let default_cap = Playbook::parse(&fanout(&rows(1)), PathBuf::from(".")).unwrap();
    assert_eq!(
        default_cap.client_item_errors(&BTreeMap::from([("units".to_string(), json!(many))])),
        [r#"var "units" has 33 rows; [serve] max_items allows 32"#]
    );
}

#[test]
fn rows_from_run_time_vars_are_launch_secrets() {
    let text = fanout(&rows(1)).replace(
        "card_mode = \"prompt\"",
        "card_mode = \"prompt\"\nenv = { UNIT_TOKEN = \"{item.token}\" }",
    );
    let pb = Playbook::parse(&text, PathBuf::from("."))
        .unwrap()
        .bind(BTreeMap::from([(
            "units".to_string(),
            json!([{"name": "u1", "path": "p1", "token": "row-secret-1"}]),
        )]));
    assert!(
        hive_core::validate(&pb).is_ok(),
        "{:?}",
        hive_core::validate(&pb).errors
    );
    assert_eq!(pb.launch_secrets(), ["row-secret-1"]);
    let unbound = Playbook::parse(
        &text.replace(
            r#"path = "p1" }"#,
            r#"path = "p1", token = "plain-value" }"#,
        ),
        PathBuf::from("."),
    )
    .unwrap();
    assert!(unbound.launch_secrets().is_empty());
}

#[tokio::test]
async fn a_lost_item_stays_lost_in_later_phases() {
    let dir = tempfile::tempdir().unwrap();
    let text = format!(
        "{}\n[[phases]]\nkind = \"round\"\nid = \"again\"\nroles = [\"worker\"]\nprompt = \"again\"\n",
        fanout(&rows(2)).replace(
            "[prompts]\n",
            "[prompts]\nagain = \"Again on {item.path}.\"\n"
        )
    );
    let mut pb = inline(&text, dir.path());
    let hang = json!({"op": "hang", "on_cancel": true});
    let scripts = BTreeMap::from([
        (
            "u1",
            json!([
                rule("Work", hang.clone()),
                rule("Again", hang.clone()),
                rule("Time is up", echo("wrapped")),
            ]),
        ),
        (
            "u2",
            json!([rule("Work", post("notes")), rule("Again", post("more"))]),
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
    let of = |event: &str, phase: &str| -> usize {
        find(&events, event)
            .iter()
            .filter(|e| e["seat"] == "u1" && e["phase"] == phase)
            .count()
    };
    assert_eq!(of("seat_rerun", "work"), 1);
    assert_eq!(of("item_lost", "work"), 1);
    assert_eq!(of("seat_rerun", "again"), 0);
    assert_eq!(of("turn_skipped", "again"), 1);
    let run = run_json(&run_dir);
    assert_eq!(run["items"]["u1"]["status"], "lost");
    assert_eq!(run["items"]["u1"]["reruns"], 1);
    assert_eq!(run["seats"]["u1"]["alive"], false);
    assert_eq!(run["items"]["u2"]["status"], "covered");
    assert!(all_dead(&seat_pids(&events)), "seat processes left behind");
}
