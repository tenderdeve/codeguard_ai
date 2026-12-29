#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use hive_core::{Playbook, RunOptions};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

/// `target/<profile>/hive-fake-agent`, built on first use if missing.
pub fn fake_agent() -> &'static Path {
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

pub fn examples_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples")
}

/// Writes `rules` (fake-agent rule JSON) for one seat and returns its path.
pub fn rules(dir: &Path, seat: &str, rules: Value) -> String {
    let path = dir.join(format!("rules-{seat}.json"));
    std::fs::write(&path, rules.to_string()).unwrap();
    path.display().to_string()
}

pub fn events(run_dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(run_dir.join("events.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

pub fn find<'a>(events: &'a [Value], event: &str) -> Vec<&'a Value> {
    events.iter().filter(|e| e["event"] == event).collect()
}

pub fn seat_pids(events: &[Value]) -> Vec<i32> {
    find(events, "seat_open")
        .iter()
        .map(|e| e["fields"]["pid"].as_i64().unwrap() as i32)
        .collect()
}

pub fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

pub fn all_dead(pids: &[i32]) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if pids.iter().all(|p| !alive(*p)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

pub fn echo(text: &str) -> Value {
    json!({"op": "echo", "text": text})
}

pub fn rule(needle: &str, script: Value) -> Value {
    json!({"match": needle, "script": script})
}

/// Points every seat at the fake agent with its own rule file.
pub fn fake_seats(pb: &mut Playbook, dir: &Path, scripts: &BTreeMap<&str, Value>) {
    pb.defaults.run.cancel_grace = Some(0.5);
    pb.defaults.run.kill_grace = Some(1.0);
    pb.defaults.run.startup_timeout = Some(10.0);
    for seat in &mut pb.seats {
        seat.settings.command = Some(vec![fake_agent().display().to_string()]);
        let file = rules(
            dir,
            &seat.name,
            scripts
                .get(seat.name.as_str())
                .cloned()
                .unwrap_or(json!([])),
        );
        seat.settings.env.insert("HIVE_FAKE_SCRIPT".into(), file);
    }
    for role in pb.roles.values_mut() {
        role.command = None;
    }
}

pub fn options(dir: &Path) -> RunOptions {
    let workspace = dir.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    RunOptions {
        workspace,
        run_dir: dir.join("run"),
        brief: None,
        vars: BTreeMap::new(),
        secrets: Vec::new(),
        echo: false,
        force: CancellationToken::new(),
    }
}

pub fn inline(toml: &str, dir: &Path) -> Playbook {
    let pb = Playbook::parse(toml, dir.to_path_buf()).unwrap();
    let report = hive_core::validate(&pb);
    assert!(report.is_ok(), "{:?}", report.errors);
    pb
}
