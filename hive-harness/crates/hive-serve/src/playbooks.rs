//! Finding playbooks under the configured roots and resolving a client's
//! name or path to one of them.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use hive_core::Playbook;
use serde_json::{Value, json};

/// How deep under a root `*.toml` files are looked for.
const MAX_DEPTH: usize = 3;

/// True when `path` has a `..` component.
pub fn has_traversal(path: &Path) -> bool {
    path.components().any(|c| matches!(c, Component::ParentDir))
}

/// `*.toml` files under `dir` whose real path stays inside `root`.
fn toml_files(root: &Path, dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    for path in entries {
        let hidden = path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with('.'));
        let inside = path.canonicalize().is_ok_and(|real| real.starts_with(root));
        if hidden || !inside {
            continue;
        }
        if path.is_dir() {
            if depth < MAX_DEPTH {
                toml_files(root, &path, depth + 1, out);
            }
        } else if path.extension().is_some_and(|e| e == "toml") {
            out.push(path);
        }
    }
}

/// One `*.toml` file under a root that declares the playbook schema.
pub struct Found {
    pub path: PathBuf,
    pub loaded: Result<Playbook, String>,
}

impl Found {
    pub fn name(&self) -> String {
        match &self.loaded {
            Ok(pb) => pb.name.clone(),
            Err(_) => self
                .path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
        }
    }

    pub fn describe(&self) -> Value {
        match &self.loaded {
            Ok(pb) => {
                let report = hive_core::validate(pb);
                json!({
                    "name": pb.name,
                    "path": self.path,
                    "description": pb.description.trim(),
                    "seats": pb.seats.len(),
                    "phases": pb.phases.len(),
                    "valid": report.is_ok(),
                })
            }
            Err(error) => json!({
                "name": self.name(),
                "path": self.path,
                "valid": false,
                "error": error,
            }),
        }
    }
}

/// True for a file that sets `schema = "hive.playbook/1"`; a file that does
/// not parse counts when the line is there, so its error can be shown.
fn declares_schema(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    match text.parse::<toml::Table>() {
        Ok(table) => table.get("schema").and_then(toml::Value::as_str) == Some(hive_core::SCHEMA),
        Err(_) => text.lines().any(|line| {
            line.split_once('=').is_some_and(|(k, v)| {
                k.trim() == "schema" && v.trim().trim_matches('"') == hive_core::SCHEMA
            })
        }),
    }
}

/// Every playbook under `roots`, in path order. Files that do not declare
/// `schema = "hive.playbook/1"` are not playbooks and are skipped. Each is
/// bound with `vars` before it is validated.
pub fn discover(roots: &[PathBuf], vars: &BTreeMap<String, Value>) -> Vec<Found> {
    let mut files = Vec::new();
    for root in roots {
        toml_files(root, root, 0, &mut files);
    }
    files
        .into_iter()
        .filter(|p| declares_schema(p))
        .map(|path| Found {
            loaded: Playbook::load(&path)
                .map(|pb| pb.bind(vars.clone()))
                .map_err(|e| e.to_string()),
            path,
        })
        .collect()
}

/// Resolves `wanted` (a playbook name, or a path relative to a root or
/// absolute inside one) to a playbook file under `roots`.
pub fn resolve(roots: &[PathBuf], wanted: &str) -> Result<PathBuf, String> {
    let wanted = wanted.trim();
    if wanted.is_empty() {
        return Err("playbook is empty".into());
    }
    let as_path = Path::new(wanted);
    if has_traversal(as_path) {
        return Err(format!("playbook path {wanted:?} contains '..'"));
    }
    if as_path.extension().is_some_and(|e| e == "toml") || as_path.components().count() > 1 {
        let candidates: Vec<PathBuf> = if as_path.is_absolute() {
            vec![as_path.to_path_buf()]
        } else {
            roots.iter().map(|r| r.join(as_path)).collect()
        };
        for candidate in candidates {
            let Ok(real) = candidate.canonicalize() else {
                continue;
            };
            if roots.iter().any(|r| real.starts_with(r)) && real.is_file() {
                return Ok(real);
            }
        }
        return Err(format!(
            "playbook {wanted:?} is not a file under the playbook roots"
        ));
    }
    let matches: Vec<PathBuf> = discover(roots, &BTreeMap::new())
        .into_iter()
        .filter(|f| f.name() == wanted)
        .filter_map(|f| f.path.canonicalize().ok())
        .filter(|real| roots.iter().any(|r| real.starts_with(r)) && real.is_file())
        .collect();
    match matches.as_slice() {
        [one] => Ok(one.clone()),
        [] => Err(format!(
            "no playbook named {wanted:?}; playbook_list shows what is available"
        )),
        many => Err(format!(
            "{} playbooks are named {wanted:?}; pass a path instead: {}",
            many.len(),
            many.iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}
