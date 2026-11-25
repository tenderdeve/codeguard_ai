use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::Value;

const HIVE: &str = env!("CARGO_BIN_EXE_hive");

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// `target/<profile>/hive-fake-agent`, built on first use if missing.
fn fake_agent() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        let path = Path::new(HIVE).with_file_name("hive-fake-agent");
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

fn wait_for<T>(limit: Duration, mut probe: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if let Some(value) = probe() {
            return Some(value);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

fn snapshot(name: &str, actual: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots")
        .join(name);
    if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
        std::fs::write(&path, actual).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("missing {}; run with UPDATE_SNAPSHOTS=1", path.display()));
    assert!(
        expected == actual,
        "dry-run output changed for {name}; rerun with UPDATE_SNAPSHOTS=1 if intended.\n--- actual ---\n{actual}"
    );
}

#[test]
fn dry_run_output_is_stable() {
    for example in ["review", "episode", "review-judged"] {
        let out = Command::new(HIVE)
            .current_dir(root())
            .args(["dry-run", &format!("examples/{example}.toml")])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        snapshot(
            &format!("{example}.dry-run.txt"),
            &String::from_utf8(out.stdout).unwrap(),
        );
    }
}

#[test]
fn validate_prints_each_error_and_exits_2() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("bad.toml");
    std::fs::write(
        &file,
        r#"
schema = "hive.playbook/1"
name = "bad"
[[seats]]
name = "a"
role = "worker"
[prompts]
p = "{missing}"
[[phases]]
kind = "round"
roles = ["worker"]
prompt = "p"
[[phases]]
kind = "vote"
"#,
    )
    .unwrap();
    let out = Command::new(HIVE)
        .arg("validate")
        .arg(&file)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("error: phases[1]: unknown phase kind \"vote\""),
        "{stderr}"
    );
    assert!(
        stderr.contains(
            "error: phases[0] (round): prompt \"p\" uses {missing}, which is not defined"
        ),
        "{stderr}"
    );
    assert!(stderr.contains("2 error(s)"), "{stderr}");

    let ok = Command::new(HIVE)
        .current_dir(root())
        .args(["validate", "examples/review.toml"])
        .output()
        .unwrap();
    assert!(ok.status.success());
    assert_eq!(
        String::from_utf8_lossy(&ok.stdout),
        "ok: review (5 seats, 6 phases)\n"
    );
}

#[test]
fn ctrl_c_closes_seats_and_records_the_interrupt() {
    let dir = tempfile::tempdir().unwrap();
    let rules = dir.path().join("rules.json");
    std::fs::write(
        &rules,
        r#"[{"match": "work", "script": {"op": "grandchild"}}]"#,
    )
    .unwrap();
    let playbook = dir.path().join("pb.toml");
    std::fs::write(
        &playbook,
        format!(
            r#"
schema = "hive.playbook/1"
name = "interrupt"
[defaults]
command = [{fake:?}]
env = {{ HIVE_FAKE_SCRIPT = {rules:?} }}
kill_grace = 1
[[seats]]
name = "busy"
role = "worker"
[[seats]]
name = "also"
role = "worker"
[prompts]
work = "work"
[[phases]]
kind = "blind"
roles = ["worker"]
prompt = "work"
"#,
            fake = fake_agent().display().to_string(),
            rules = rules.display().to_string(),
        ),
    )
    .unwrap();
    let run_dir = dir.path().join("run");
    let mut child = Command::new(HIVE)
        .arg("run")
        .arg(&playbook)
        .arg("--workspace")
        .arg(dir.path())
        .arg("--run-dir")
        .arg(&run_dir)
        .arg("--quiet")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let grandchildren: Vec<i32> = wait_for(Duration::from_secs(20), || {
        let pids: Vec<i32> = ["busy", "also"]
            .iter()
            .filter_map(|seat| {
                let log =
                    std::fs::read_to_string(run_dir.join(format!("acp-{seat}.jsonl"))).ok()?;
                let tail = log.split("pid=").nth(1)?;
                tail.chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
                    .parse()
                    .ok()
            })
            .collect();
        (pids.len() == 2).then_some(pids)
    })
    .expect("both seats started their grandchild");
    let events = std::fs::read_to_string(run_dir.join("events.jsonl")).unwrap();
    let mut pids: Vec<i32> = events
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|e| e["event"] == "seat_open")
        .map(|e| e["fields"]["pid"].as_i64().unwrap() as i32)
        .collect();
    assert_eq!(pids.len(), 2);
    pids.extend(grandchildren);
    assert!(pids.iter().all(|p| alive(*p)));

    // SAFETY: sends SIGINT to the hive process this test spawned.
    unsafe {
        libc::kill(child.id() as i32, libc::SIGINT);
    }
    let status = wait_for(Duration::from_secs(15), || child.try_wait().unwrap())
        .expect("hive exits after SIGINT");
    assert_eq!(status.code(), Some(130));
    assert!(
        wait_for(Duration::from_secs(5), || pids
            .iter()
            .all(|p| !alive(*p))
            .then_some(()))
        .is_some(),
        "left running: {:?}",
        pids.iter().filter(|p| alive(**p)).collect::<Vec<_>>()
    );
    let run: Value =
        serde_json::from_str(&std::fs::read_to_string(run_dir.join("run.json")).unwrap()).unwrap();
    assert_eq!(run["stop_reason"], "interrupted");
    assert!(run["ended_at"].is_string());
    assert_eq!(run["seats"]["busy"]["alive"], false);
}

#[test]
fn sighup_starts_a_clean_stop_and_a_second_signal_forces_it() {
    let dir = tempfile::tempdir().unwrap();
    let rules = dir.path().join("rules.json");
    std::fs::write(&rules, r#"[{"match": "work", "script": {"op": "hang"}}]"#).unwrap();
    let playbook = dir.path().join("pb.toml");
    let deaf = format!("trap '' TERM; {}; sleep 600", fake_agent().display());
    std::fs::write(
        &playbook,
        format!(
            r#"
schema = "hive.playbook/1"
name = "force"
[defaults]
command = ["sh", "-c", {deaf:?}]
env = {{ HIVE_FAKE_SCRIPT = {rules:?} }}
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
    let run_dir = dir.path().join("run");
    let mut child = Command::new(HIVE)
        .arg("run")
        .arg(&playbook)
        .arg("--workspace")
        .arg(dir.path())
        .arg("--run-dir")
        .arg(&run_dir)
        .arg("--quiet")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pid: i32 = wait_for(Duration::from_secs(20), || {
        let events = std::fs::read_to_string(run_dir.join("events.jsonl")).ok()?;
        let turn_started = std::fs::read_to_string(run_dir.join("acp-deaf.jsonl"))
            .ok()?
            .contains("session/prompt");
        events
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .find(|e| e["event"] == "seat_open")
            .filter(|_| turn_started)
            .map(|e| e["fields"]["pid"].as_i64().unwrap() as i32)
    })
    .expect("seat opened and prompted");

    let hive = child.id() as i32;
    let signal = |sig| {
        // SAFETY: signals the hive process this test spawned.
        unsafe { libc::kill(hive, sig) };
    };
    signal(libc::SIGHUP);
    std::thread::sleep(Duration::from_millis(1500));
    assert!(
        child.try_wait().unwrap().is_none(),
        "the seat ignores SIGTERM, so a clean close waits"
    );
    signal(libc::SIGQUIT);
    let status = wait_for(Duration::from_secs(10), || child.try_wait().unwrap())
        .expect("a second signal forces the stop");
    assert_eq!(status.code(), Some(130));
    assert!(wait_for(Duration::from_secs(5), || (!alive(pid)).then_some(())).is_some());
    let run: Value =
        serde_json::from_str(&std::fs::read_to_string(run_dir.join("run.json")).unwrap()).unwrap();
    assert_eq!(run["stop_reason"], "interrupted");
}

#[test]
fn at_null_reaches_dry_run_and_session_new_as_null() {
    let dir = tempfile::tempdir().unwrap();
    let playbook = dir.path().join("pb.toml");
    std::fs::write(
        &playbook,
        format!(
            r#"
schema = "hive.playbook/1"
name = "nulls"
[defaults]
command = [{fake:?}]
meta = {{ claudeCode = {{ options = {{ extraArgs = {{ strict-mcp-config = "@null", tag = "@@null" }} }} }} }}
[[seats]]
name = "solo"
role = "worker"
[prompts]
p = "hi"
[[phases]]
kind = "prompt"
seat = "solo"
prompt = "p"
"#,
            fake = fake_agent().display().to_string(),
        ),
    )
    .unwrap();
    let validate = Command::new(HIVE)
        .arg("validate")
        .arg(&playbook)
        .output()
        .unwrap();
    assert!(
        validate.status.success(),
        "{}",
        String::from_utf8_lossy(&validate.stderr)
    );
    let dry = Command::new(HIVE)
        .arg("dry-run")
        .arg(&playbook)
        .output()
        .unwrap();
    let dry = String::from_utf8(dry.stdout).unwrap();
    assert!(
        dry.contains(r#""extraArgs":{"strict-mcp-config":null,"tag":"@null"}"#),
        "{dry}"
    );

    let run_dir = dir.path().join("run");
    let status = Command::new(HIVE)
        .arg("run")
        .arg(&playbook)
        .arg("--workspace")
        .arg(dir.path())
        .arg("--run-dir")
        .arg(&run_dir)
        .arg("--quiet")
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    let log = std::fs::read_to_string(run_dir.join("acp-solo.jsonl")).unwrap();
    let session_new = log
        .lines()
        .find(|l| l.contains("session/new"))
        .expect("session/new frame");
    assert!(
        session_new.contains(r#""strict-mcp-config":null"#),
        "{session_new}"
    );
}

#[test]
fn serve_mcp_refuses_to_start_without_a_token() {
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(HIVE)
        .args(["serve-mcp", "--port", "0", "--playbooks"])
        .arg(dir.path())
        .arg("--out")
        .arg(dir.path().join("runs"))
        .env_remove("HIVE_SERVE_TOKEN")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("bearer token is required"), "{stderr}");
}

#[cfg(unix)]
#[test]
fn serve_mcp_refuses_to_start_with_a_shared_or_missing_var_file() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().join("server.toml");
    std::fs::write(&shared, "bridge_bearer = \"srv-cli-secret\"\n").unwrap();
    std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o644)).unwrap();
    let missing = dir.path().join("missing.toml");
    for (file, needle) in [(&shared, "chmod 600"), (&missing, "missing.toml")] {
        let out = Command::new(HIVE)
            .args(["serve-mcp", "--port", "0", "--playbooks"])
            .arg(dir.path())
            .arg("--out")
            .arg(dir.path().join("runs"))
            .arg("--var-file")
            .arg(file)
            .env("HIVE_SERVE_TOKEN", "cli-test-token-0123456789")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{}", file.display());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(needle), "{stderr}");
        assert!(!stderr.contains("srv-cli-secret"), "{stderr}");
    }
}

async fn call_tool(url: &str, token: &str, name: &str, args: Value) -> Value {
    let reply: Value = reqwest::Client::new()
        .post(url)
        .header("Accept", "application/json, text/event-stream")
        .header("Authorization", format!("Bearer {token}"))
        .json(
            &serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                                  "params": {"name": name, "arguments": args}}),
        )
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert_ne!(reply["result"]["isError"], true, "{text}");
    serde_json::from_str(text).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn ctrl_c_on_serve_mcp_stops_live_runs_and_their_seats() {
    use std::io::BufRead;
    let dir = tempfile::tempdir().unwrap();
    let books = dir.path().join("books");
    let work = dir.path().join("work");
    std::fs::create_dir_all(&books).unwrap();
    std::fs::create_dir_all(work.join("ws")).unwrap();
    let rules = books.join("rules.json");
    std::fs::write(
        &rules,
        r#"[{"match": "work", "script": {"op": "grandchild"}}]"#,
    )
    .unwrap();
    std::fs::write(
        books.join("busy.toml"),
        format!(
            r#"
schema = "hive.playbook/1"
name = "busy"
[defaults]
command = [{fake:?}]
env = {{ HIVE_FAKE_SCRIPT = {rules:?} }}
kill_grace = 1
[[seats]]
name = "busy"
role = "worker"
[prompts]
work = "work"
[[phases]]
kind = "prompt"
seat = "busy"
prompt = "work"
"#,
            fake = fake_agent().display().to_string(),
            rules = rules.display().to_string(),
        ),
    )
    .unwrap();
    let token = "cli-test-token-0123456789";
    let mut child = Command::new(HIVE)
        .args(["serve-mcp", "--port", "0", "--playbooks"])
        .arg(&books)
        .arg("--out")
        .arg(dir.path().join("runs"))
        .arg("--workspace-root")
        .arg(&work)
        .env("HIVE_SERVE_TOKEN", token)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let url = line
        .trim()
        .strip_prefix("hive serve-mcp: ")
        .unwrap_or_else(|| panic!("{line}"))
        .to_string();

    let started = call_tool(
        &url,
        token,
        "run_start",
        serde_json::json!({"playbook": "busy", "workspace": "ws"}),
    )
    .await;
    let run_dir = PathBuf::from(started["run_dir"].as_str().unwrap());
    let grandchild: i32 = wait_for(Duration::from_secs(20), || {
        let log = std::fs::read_to_string(run_dir.join("acp-busy.jsonl")).ok()?;
        let tail = log.split("pid=").nth(1)?;
        tail.chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse()
            .ok()
    })
    .expect("seat started its grandchild");
    let status = call_tool(
        &url,
        token,
        "run_status",
        serde_json::json!({"run_id": started["run_id"]}),
    )
    .await;
    assert_eq!(status["running"], true);
    let seat: i32 = std::fs::read_to_string(run_dir.join("events.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .find(|e| e["event"] == "seat_open")
        .map(|e| e["fields"]["pid"].as_i64().unwrap() as i32)
        .unwrap();

    // SAFETY: sends SIGINT to the hive process this test spawned.
    unsafe {
        libc::kill(child.id() as i32, libc::SIGINT);
    }
    let exit = wait_for(Duration::from_secs(15), || child.try_wait().unwrap())
        .expect("serve-mcp exits after SIGINT");
    assert!(exit.success(), "{exit:?}");
    assert!(
        wait_for(Duration::from_secs(5), || (!alive(seat)
            && !alive(grandchild))
        .then_some(()))
        .is_some(),
        "seat or grandchild left running"
    );
    let run: Value =
        serde_json::from_str(&std::fs::read_to_string(run_dir.join("run.json")).unwrap()).unwrap();
    assert_eq!(run["stop_reason"], "interrupted");
}

#[tokio::test(flavor = "multi_thread")]
async fn serve_mcp_seats_never_see_the_serve_token() {
    use std::io::BufRead;
    let dir = tempfile::tempdir().unwrap();
    let books = dir.path().join("books");
    let work = dir.path().join("work");
    std::fs::create_dir_all(&books).unwrap();
    std::fs::create_dir_all(work.join("ws")).unwrap();
    let rules = books.join("rules.json");
    std::fs::write(
        &rules,
        r#"[{"match": "hi", "script": {"op": "echo", "text": "ok"}}]"#,
    )
    .unwrap();
    let dump = dir.path().join("dump.json");
    std::fs::write(
        books.join("peek.toml"),
        format!(
            r#"
schema = "hive.playbook/1"
name = "peek"
[defaults]
command = [{fake:?}]
env = {{ HIVE_FAKE_SCRIPT = {rules:?}, HIVE_FAKE_DUMP = {dump:?}, HIVE_FAKE_DUMP_ENV = "HIVE_SERVE_TOKEN,HIVE_FAKE_SCRIPT" }}
[[seats]]
name = "peek"
role = "worker"
[prompts]
hi = "hi"
[[phases]]
kind = "prompt"
seat = "peek"
prompt = "hi"
"#,
            fake = fake_agent().display().to_string(),
            rules = rules.display().to_string(),
            dump = dump.display().to_string(),
        ),
    )
    .unwrap();
    let token = "cli-env-token-0123456789";
    let mut child = Command::new(HIVE)
        .args(["serve-mcp", "--port", "0", "--playbooks"])
        .arg(&books)
        .arg("--out")
        .arg(dir.path().join("runs"))
        .arg("--workspace-root")
        .arg(&work)
        .env("HIVE_SERVE_TOKEN", token)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let url = line
        .trim()
        .strip_prefix("hive serve-mcp: ")
        .unwrap_or_else(|| panic!("{line}"))
        .to_string();
    let started = call_tool(
        &url,
        token,
        "run_start",
        serde_json::json!({"playbook": "peek", "workspace": "ws"}),
    )
    .await;
    let dumped: Value = wait_for(Duration::from_secs(20), || {
        serde_json::from_str(&std::fs::read_to_string(&dump).ok()?).ok()
    })
    .expect("seat wrote its dump");
    let run_dir = PathBuf::from(started["run_dir"].as_str().unwrap());
    wait_for(Duration::from_secs(20), || {
        let run = std::fs::read_to_string(run_dir.join("run.json")).ok()?;
        (!run.contains("\"running\"")).then_some(())
    })
    .expect("run finished");
    // SAFETY: sends SIGINT to the hive process this test spawned.
    unsafe {
        libc::kill(child.id() as i32, libc::SIGINT);
    }
    let exit = wait_for(Duration::from_secs(15), || child.try_wait().unwrap())
        .expect("serve-mcp exits after SIGINT");
    assert!(exit.success(), "{exit:?}");
    assert!(dumped["env"].get("HIVE_FAKE_SCRIPT").is_some(), "{dumped}");
    assert!(dumped["env"].get("HIVE_SERVE_TOKEN").is_none(), "{dumped}");
}

#[test]
fn version_prints_the_git_rev_it_was_built_from() {
    let out = Command::new(HIVE).arg("--version").output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    let head = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(root())
        .output()
        .unwrap();
    let head = String::from_utf8(head.stdout).unwrap();
    let rev = text
        .trim()
        .strip_prefix(concat!("hive ", env!("CARGO_PKG_VERSION"), " ("))
        .and_then(|rest| rest.strip_suffix(')'))
        .unwrap_or_else(|| panic!("{text}"));
    let rev = rev.strip_suffix("-dirty").unwrap_or(rev);
    assert_eq!(rev, head.trim(), "{text}");
}

#[cfg(unix)]
#[test]
fn var_files_feed_tables_and_flags_and_must_be_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let playbook = dir.path().join("pb.toml");
    std::fs::write(
        &playbook,
        r#"
schema = "hive.playbook/1"
name = "vf"
[vars]
skeptic = "false"
[defaults]
mcp = [{ name = "bridge", url = "{bridge_url}", headers = [{ name = "Authorization", value = "Bearer {bridge_token}" }] }]
[[seats]]
name = "ada"
role = "worker"
[[seats]]
name = "sk"
role = "skeptic"
when = "skeptic"
[prompts]
look = "Look at {facet.$seat}."
doubt = "Doubt."
[[phases]]
kind = "round"
roles = ["worker"]
prompt = "look"
[[phases]]
kind = "prompt"
seat = "sk"
prompt = "doubt"
when = "skeptic"
"#,
    )
    .unwrap();
    let vars = dir.path().join("vars.toml");
    std::fs::write(
        &vars,
        "bridge_url = \"http://127.0.0.1:9/mcp\"\nbridge_token = \"tok-0123456789\"\n[facet]\nada = \"the parser\"\n",
    )
    .unwrap();
    let hive = |extra: &[&str]| {
        Command::new(HIVE)
            .arg("dry-run")
            .arg(&playbook)
            .arg("--var-file")
            .arg(&vars)
            .args(extra)
            .output()
            .unwrap()
    };
    std::fs::set_permissions(&vars, std::fs::Permissions::from_mode(0o644)).unwrap();
    let open = hive(&[]);
    assert_eq!(open.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&open.stderr).contains("chmod 600"));

    std::fs::set_permissions(&vars, std::fs::Permissions::from_mode(0o600)).unwrap();
    let off = hive(&[]);
    assert!(
        off.status.success(),
        "{}",
        String::from_utf8_lossy(&off.stderr)
    );
    let text = String::from_utf8(off.stdout).unwrap();
    assert!(text.contains("Look at the parser."), "{text}");
    assert!(text.contains("(sk disabled: when = \"skeptic\")"), "{text}");
    assert!(text.contains("(disabled) prompt"), "{text}");
    assert!(!text.contains("tok-0123456789"), "{text}");

    let on = hive(&["--var", "skeptic=true"]);
    let text = String::from_utf8(on.stdout).unwrap();
    assert!(text.contains("  sk role=skeptic"), "{text}");
    assert!(!text.contains("disabled"), "{text}");

    let missing = Command::new(HIVE)
        .arg("validate")
        .arg(&playbook)
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(
        stderr.contains("mcp[0].url uses {bridge_url}, which is not defined"),
        "{stderr}"
    );
}

fn write_resumable(dir: &Path, rules: &Path, report_prompt: &str) -> PathBuf {
    let playbook = dir.join(format!("pb-{}.toml", report_prompt.len()));
    std::fs::write(
        &playbook,
        format!(
            r#"
schema = "hive.playbook/1"
name = "crashy"
[defaults]
command = [{fake:?}]
env = {{ HIVE_FAKE_SCRIPT = {rules:?}, HIVE_TOKEN = "{{token}}" }}
kill_grace = 1
[[seats]]
name = "a"
role = "worker"
[[seats]]
name = "lead"
role = "lead"
[prompts]
answer = "Answer."
list = "List the items."
report = "{report_prompt}"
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
"#,
            fake = fake_agent().display().to_string(),
            rules = rules.display().to_string(),
        ),
    )
    .unwrap();
    playbook
}

fn write_rules(rules: &Path, list: &str) {
    std::fs::write(
        rules,
        format!(
            r##"[
  {{"match": "Answer", "script": {{"op": "echo", "text": "A1 holds"}}}},
  {{"match": "List", "script": {list}}},
  {{"match": "Report", "script": {{"op": "echo", "text": "# Report"}}}},
  {{"match": "Judge", "script": {{"op": "echo", "text": "# Judged again"}}}}
]"##
        ),
    )
    .unwrap();
}

#[test]
fn a_killed_run_resumes_from_its_last_checkpoint_and_replays_from_a_phase() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let rules = dir.path().join("rules.json");
    write_rules(&rules, r#"{"op": "hang"}"#);
    let playbook = write_resumable(dir.path(), &rules, "Report on {ledger_count}.");
    let vars = dir.path().join("vars.toml");
    std::fs::write(&vars, "token = \"cli-secret-0123456789\"\n").unwrap();
    std::fs::set_permissions(&vars, std::fs::Permissions::from_mode(0o600)).unwrap();
    let run_dir = dir.path().join("runs/crash");
    let mut child = Command::new(HIVE)
        .arg("run")
        .arg(&playbook)
        .args(["--workspace", "."])
        .arg("--var-file")
        .arg(&vars)
        .arg("--run-dir")
        .arg(&run_dir)
        .arg("--quiet")
        .current_dir(dir.path())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_for(Duration::from_secs(20), || {
        let log = std::fs::read_to_string(run_dir.join("acp-lead.jsonl")).ok()?;
        (log.contains("List the items") && run_dir.join("state/01-answers.json").exists())
            .then_some(())
    })
    .expect("the ledger turn started");
    child.kill().unwrap();
    child.wait().unwrap();
    let events = std::fs::read_to_string(run_dir.join("events.jsonl")).unwrap();
    let pids: Vec<i32> = events
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|e| e["event"] == "seat_open")
        .map(|e| e["fields"]["pid"].as_i64().unwrap() as i32)
        .collect();
    assert!(
        wait_for(Duration::from_secs(10), || pids
            .iter()
            .all(|p| !alive(*p))
            .then_some(()))
        .is_some(),
        "seats outlived the killed run"
    );
    let run: Value =
        serde_json::from_str(&std::fs::read_to_string(run_dir.join("run.json")).unwrap()).unwrap();
    assert_eq!(run["stop_reason"], "running");

    write_rules(
        &rules,
        r#"{"op": "echo", "text": "{\"items\": [{\"id\": \"A1\", \"title\": \"holds\"}]}"}"#,
    );
    let resume = |extra: &[&str]| {
        Command::new(HIVE)
            .arg("resume")
            .arg(&run_dir)
            .arg("--quiet")
            .args(extra)
            .current_dir(dir.path())
            .output()
            .unwrap()
    };
    let missing = resume(&[]);
    assert_eq!(missing.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(stderr.contains("missing: token"), "{stderr}");

    let vars_arg = vars.display().to_string();
    let resumed = resume(&["--var-file", &vars_arg]);
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(run_dir.join("result.md")).unwrap(),
        "# Report"
    );
    let run: Value =
        serde_json::from_str(&std::fs::read_to_string(run_dir.join("run.json")).unwrap()).unwrap();
    assert_eq!(run["stop_reason"], "completed");
    assert_eq!(run["resumes"], 1);

    let again = resume(&["--var-file", &vars_arg]);
    assert_eq!(again.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&again.stderr).contains("every phase has already finished"));

    let judged = write_resumable(dir.path(), &rules, "Judge {ledger_count} again.");
    let replayed = Command::new(HIVE)
        .arg("replay")
        .arg(&run_dir)
        .args(["--from", "report", "--playbook"])
        .arg(&judged)
        .args(["--var-file", &vars_arg, "--quiet"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        replayed.status.success(),
        "{}",
        String::from_utf8_lossy(&replayed.stderr)
    );
    let stdout = String::from_utf8(replayed.stdout).unwrap();
    let new_dir = PathBuf::from(
        stdout
            .lines()
            .find_map(|l| l.strip_prefix("run: "))
            .unwrap(),
    );
    assert_eq!(new_dir.parent(), run_dir.parent());
    assert_eq!(
        std::fs::read_to_string(new_dir.join("result.md")).unwrap(),
        "# Judged again"
    );
}
