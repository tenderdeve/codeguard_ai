//! Deciding `session/request_permission` against a workspace.

use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};

/// `rawInput` keys that name a file or directory the tool acts on.
const PATH_KEYS: &[&str] = &[
    "path",
    "file_path",
    "filePath",
    "notebook_path",
    "abs_path",
    "old_path",
    "new_path",
    "source",
    "destination",
    "target_file",
    "directory",
    "dir",
];

/// `rawInput` keys whose effect no path can describe.
const OPAQUE_KEYS: &[&str] = &["command", "cmd", "script", "code", "url"];

/// Tool kinds whose effect no path can describe.
const OPAQUE_KINDS: &[&str] = &["execute", "fetch"];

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
    /// `allow_once` (when offered) for a tool named exactly as one of
    /// `allowed_tools`, or when every path the request names resolves inside
    /// `root`; otherwise reject.
    Workspace {
        root: PathBuf,
        allowed_tools: Vec<String>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Answer {
    Allow,
    AllowOnceOnly,
    Reject,
    Cancel,
}

impl PermissionPolicy {
    /// Answers a request about `tool_call`, recording what was decided.
    pub fn decide(&self, tool_call: &Value, options: &[Value]) -> (Value, PermissionDecision) {
        let (answer, reason) = match self {
            Self::AllowOnce => (Answer::Allow, None),
            Self::Reject => (Answer::Reject, None),
            Self::Cancel => (Answer::Cancel, None),
            Self::Workspace {
                root,
                allowed_tools,
            } => {
                let named = tool_name(tool_call)
                    .is_some_and(|name| allowed_tools.iter().any(|t| t == name));
                let checked = if named {
                    Ok(())
                } else {
                    root.canonicalize()
                        .map_err(|e| format!("workspace {}: {e}", root.display()))
                        .and_then(|real| check_workspace(&real, tool_call))
                };
                let exact = options
                    .iter()
                    .any(|o| o.get("kind").and_then(Value::as_str) == Some("allow_once"));
                match checked {
                    Ok(()) if exact => (Answer::AllowOnceOnly, None),
                    Ok(()) => (
                        Answer::Reject,
                        Some("no allow_once option was offered".into()),
                    ),
                    Err(why) => (Answer::Reject, Some(why)),
                }
            }
        };
        let outcome = outcome(answer, options);
        let decision = match (answer, outcome["outcome"].as_str()) {
            (_, Some("cancelled")) => "cancel",
            (Answer::Allow | Answer::AllowOnceOnly, _) => "allow",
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
}

fn outcome(answer: Answer, options: &[Value]) -> Value {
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
    let chosen = match answer {
        Answer::Allow => pick("allow_once", "allow"),
        Answer::AllowOnceOnly => pick("allow_once", "allow_once"),
        Answer::Reject => pick("reject_once", "reject"),
        Answer::Cancel => None,
    };
    match chosen.and_then(|o| o.get("optionId")) {
        Some(id) => json!({"outcome": "selected", "optionId": id}),
        None => json!({"outcome": "cancelled"}),
    }
}

/// One answered permission request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionDecision {
    /// The tool call's title, else its kind, else `tool`.
    pub tool: String,
    /// Paths the request names, as given.
    pub paths: Vec<String>,
    /// `allow`, `reject` or `cancel`.
    pub decision: String,
    /// Why a workspace check rejected it.
    pub reason: Option<String>,
}

/// The tool's own name: `_meta.claudeCode.toolName` when the agent sends
/// it, else the title.
fn tool_name(tool_call: &Value) -> Option<&str> {
    match tool_call.pointer("/_meta/claudeCode/toolName") {
        Some(name) => name.as_str(),
        None => tool_call.get("title").and_then(Value::as_str),
    }
}

/// The tool label of a `toolCall`.
fn tool_label(tool_call: &Value) -> String {
    ["title", "kind"]
        .iter()
        .find_map(|k| {
            tool_call
                .get(*k)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("tool")
        .to_string()
}

/// The paths a `toolCall` names: every `locations[].path` and every string
/// under a [`PATH_KEYS`] key of `rawInput`.
fn tool_paths(tool_call: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let locations = tool_call
        .get("locations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|l| l.get("path").and_then(Value::as_str));
    let raw = tool_call.get("rawInput").and_then(Value::as_object);
    let inputs = raw
        .into_iter()
        .flat_map(|m| PATH_KEYS.iter().filter_map(move |k| m.get(*k)))
        .filter_map(Value::as_str);
    for path in locations.chain(inputs) {
        if !out.iter().any(|p| p == path) {
            out.push(path.to_string());
        }
    }
    out
}

/// `Ok` when every path the request names resolves inside `workspace` (an
/// already canonical directory); `Err` with the reason otherwise, including
/// when the request runs a command, fetches, or names no path.
fn check_workspace(workspace: &Path, tool_call: &Value) -> Result<(), String> {
    let kind = tool_call.get("kind").and_then(Value::as_str).unwrap_or("");
    if OPAQUE_KINDS.contains(&kind) {
        return Err(format!("a tool of kind {kind:?} is not limited to paths"));
    }
    if let Some(raw) = tool_call.get("rawInput").and_then(Value::as_object)
        && let Some(key) = OPAQUE_KEYS.iter().find(|k| raw.contains_key(**k))
    {
        return Err(format!("its input has {key:?}, which no path describes"));
    }
    let paths = tool_paths(tool_call);
    if paths.is_empty() {
        return Err("it names no path".into());
    }
    for path in &paths {
        match resolve(workspace, path) {
            Some(real) if real.starts_with(workspace) => {}
            Some(_) => return Err(format!("{path} is outside the workspace")),
            None => return Err(format!("{path} cannot be resolved")),
        }
    }
    if let Some(raw) = tool_call.get("rawInput").and_then(Value::as_object) {
        for (key, value) in raw {
            if PATH_KEYS.contains(&key.as_str()) && value.is_string() {
                continue;
            }
            if path_like(key) || has_path_like(value) {
                return Err(format!(
                    "its input {key:?} holds an unchecked path-like string"
                ));
            }
        }
    }
    Ok(())
}

/// True for an absolute path, one starting with `~`, or one with `..`.
fn path_like(text: &str) -> bool {
    let path = Path::new(text);
    text.starts_with('~')
        || path.is_absolute()
        || path.components().any(|c| matches!(c, Component::ParentDir))
}

/// True when any string in `value` (object keys included) is [`path_like`].
fn has_path_like(value: &Value) -> bool {
    match value {
        Value::String(s) => path_like(s),
        Value::Array(items) => items.iter().any(has_path_like),
        Value::Object(map) => map.iter().any(|(k, v)| path_like(k) || has_path_like(v)),
        _ => false,
    }
}

/// `path` (relative to `workspace` unless absolute) with symlinks followed.
/// A path that does not exist yet resolves through its nearest existing
/// ancestor; `..` or `~` in it, or a dangling link, gives `None`.
fn resolve(workspace: &Path, path: &str) -> Option<PathBuf> {
    if path.is_empty() || path.starts_with('~') {
        return None;
    }
    let raw = Path::new(path);
    if raw.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    let full = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        workspace.join(raw)
    };
    let mut existing = full.as_path();
    let mut rest: Vec<&std::ffi::OsStr> = Vec::new();
    while std::fs::symlink_metadata(existing).is_err() {
        rest.push(existing.file_name()?);
        existing = existing.parent()?;
    }
    let mut real = existing.canonicalize().ok()?;
    for part in rest.into_iter().rev() {
        real.push(part);
    }
    Some(real)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(raw: Value) -> Value {
        json!({"toolCallId": "t", "title": "Edit", "kind": "edit", "rawInput": raw})
    }

    #[cfg(unix)]
    #[test]
    fn only_paths_that_resolve_inside_the_workspace_pass() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(ws.join("src")).unwrap();
        std::fs::write(ws.join("src/a.rs"), "").unwrap();
        std::fs::write(dir.path().join("secret.txt"), "").unwrap();
        std::os::unix::fs::symlink(dir.path().join("secret.txt"), ws.join("escape")).unwrap();
        std::os::unix::fs::symlink(dir.path(), ws.join("up")).unwrap();
        std::os::unix::fs::symlink(ws.join("missing"), ws.join("dangling")).unwrap();
        let ws = ws.canonicalize().unwrap();
        let inside = ws.join("src/a.rs").display().to_string();
        let new_file = ws.join("src/new/b.rs").display().to_string();
        for raw in [
            json!({"file_path": inside}),
            json!({"file_path": new_file}),
            json!({"path": "src/a.rs"}),
        ] {
            assert_eq!(check_workspace(&ws, &call(raw.clone())), Ok(()), "{raw}");
        }
        let located = json!({"title": "Read", "locations": [{"path": inside}]});
        assert_eq!(check_workspace(&ws, &located), Ok(()));
        for (raw, why) in [
            (
                json!({"file_path": dir.path().join("secret.txt")}),
                "outside",
            ),
            (json!({"file_path": ws.join("escape")}), "outside"),
            (json!({"file_path": ws.join("up/secret.txt")}), "outside"),
            (json!({"file_path": ws.join("up/new.txt")}), "outside"),
            (
                json!({"path": "src/../../secret.txt"}),
                "cannot be resolved",
            ),
            (json!({"path": "~/.ssh/id_rsa"}), "cannot be resolved"),
            (json!({"path": "dangling"}), "cannot be resolved"),
            (
                json!({"file_path": inside, "new_path": "/etc/hosts"}),
                "outside",
            ),
            (
                json!({"command": "cat src/a.rs", "path": inside}),
                "\"command\"",
            ),
            (json!({"pattern": "TODO"}), "names no path"),
        ] {
            let err = check_workspace(&ws, &call(raw.clone())).unwrap_err();
            assert!(err.contains(why), "{raw}: {err}");
        }
        let shell = json!({"title": "ls", "kind": "execute", "locations": [{"path": inside}]});
        assert!(
            check_workspace(&ws, &shell)
                .unwrap_err()
                .contains("execute")
        );
        let mixed = json!({"locations": [{"path": inside}, {"path": "/etc/passwd"}]});
        assert!(check_workspace(&ws, &mixed).is_err());
    }

    #[test]
    fn path_like_strings_outside_the_checked_keys_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        let ws = dir.path().canonicalize().unwrap();
        let inside = ws.join("src/a.sol").display().to_string();
        let glob = json!({"title": "Glob", "rawInput": {"pattern": "src/**/*.sol", "path": "src"}});
        assert_eq!(check_workspace(&ws, &glob), Ok(()));
        for raw in [
            json!({"pattern": "/Users/x/.ssh/*", "path": "src"}),
            json!({"path": "src", "paths": [inside, "/etc/passwd"]}),
            json!({"path": "src", "changes": {"/abs/outside": {"add": "x"}}}),
            json!({"path": "src", "nested": {"deep": ["~/.aws/credentials"]}}),
            json!({"path": "src", "glob": "src/../../*"}),
        ] {
            let err = check_workspace(&ws, &call(raw.clone())).unwrap_err();
            assert!(err.contains("unchecked"), "{raw}: {err}");
        }
    }

    #[test]
    fn named_tools_pass_without_a_path_and_only_by_exact_name() {
        let dir = tempfile::tempdir().unwrap();
        let policy = PermissionPolicy::Workspace {
            root: dir.path().to_path_buf(),
            allowed_tools: vec!["mcp__room__room_post".into()],
        };
        let options = [
            json!({"optionId": "once", "kind": "allow_once"}),
            json!({"optionId": "no", "kind": "reject_once"}),
        ];
        let ask = |tool_call: Value| policy.decide(&tool_call, &options).1.decision;
        let body = json!({"kind": "post", "body": "see /etc/hosts:1"});
        assert_eq!(
            ask(json!({"title": "mcp__room__room_post", "rawInput": body})),
            "allow"
        );
        assert_eq!(
            ask(json!({"title": "Post", "rawInput": body,
                       "_meta": {"claudeCode": {"toolName": "mcp__room__room_post"}}})),
            "allow"
        );
        for tool_call in [
            json!({"title": "mcp__room__room_post_all", "rawInput": body}),
            json!({"title": "mcp__roomy__room_post", "rawInput": body}),
            json!({"title": "run mcp__room__room_post", "rawInput": body}),
            json!({"title": "mcp__room__room_post", "rawInput": body,
                   "_meta": {"claudeCode": {"toolName": "Bash"}}}),
            json!({"title": "mcp__other__lookup", "rawInput": {"q": "x"}}),
        ] {
            assert_eq!(ask(tool_call.clone()), "reject", "{tool_call}");
        }
    }

    #[test]
    fn workspace_approves_only_with_an_exact_allow_once() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "").unwrap();
        let policy = PermissionPolicy::Workspace {
            root: dir.path().to_path_buf(),
            allowed_tools: Vec::new(),
        };
        let read = call(json!({"path": "a.txt"}));
        let once = json!({"optionId": "once", "kind": "allow_once"});
        let always = json!({"optionId": "always", "kind": "allow_always"});
        let no = json!({"optionId": "no", "kind": "reject_once"});
        let (answer, record) = policy.decide(&read, &[always.clone(), once, no.clone()]);
        assert_eq!(answer, json!({"outcome": "selected", "optionId": "once"}));
        assert_eq!(record.decision, "allow");
        let (answer, record) = policy.decide(&read, &[always.clone(), no]);
        assert_eq!(answer, json!({"outcome": "selected", "optionId": "no"}));
        assert_eq!(record.decision, "reject");
        assert!(record.reason.unwrap().contains("allow_once"));
        let (answer, record) = policy.decide(&read, &[always]);
        assert_eq!(answer, json!({"outcome": "cancelled"}));
        assert_eq!(record.decision, "cancel");
    }

    #[test]
    fn labels_and_paths_come_from_the_tool_call() {
        let tool_call = json!({"kind": "read", "locations": [{"path": "/a"}],
                               "rawInput": {"file_path": "/a", "new_path": "/b"}});
        assert_eq!(tool_label(&tool_call), "read");
        assert_eq!(tool_paths(&tool_call), ["/a", "/b"]);
        assert_eq!(tool_label(&json!({})), "tool");
    }
}
