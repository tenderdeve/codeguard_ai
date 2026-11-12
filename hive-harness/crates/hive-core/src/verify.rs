//! Verifiers: checks that the evidence a seat cites is real, shared by the
//! room rules, the ledger history, the appeal/falsify/judge phases and the
//! report check.
//!
//! - `form`: the text carries a quote (backticks or double quotes), a
//!   `file:line` reference or a room seq (`#N`, `seq N`).
//! - `quote_exists`: every `file:line` it cites resolves to a regular file
//!   inside the workspace (no `..`, no absolute path, no symlink leading out,
//!   at most `max_bytes`) with that many lines, and every quote on the same
//!   line of text as a reference appears within `window` lines of it.
//!   Vacuous when the text cites no `file:line`.
//! - `location`: the text cites at least one `file:line`.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

pub use hive_room::Evidence as Verdict;
use regex::Regex;

/// What counts as evidence on its face: a quote (backticks or double
/// quotes), a `file:line` reference, or a room seq (`#12`, `seq 12`).
pub const EVIDENCE: &str =
    r#"`[^`]+`|"[^"]+"|“[^”]+”|[\w./-]+\.[A-Za-z0-9]+:\d+|#\d+|(?i:\bseq\s*=?\s*\d+)"#;

pub const VERIFIERS: &[&str] = &["form", "quote_exists", "location"];
pub const DEFAULT_WINDOW: usize = 3;
pub const DEFAULT_MAX_BYTES: u64 = 1 << 20;
/// Quotes shorter than this (non-space characters) are too common to check.
const MIN_QUOTE: usize = 4;

fn evidence_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(EVIDENCE).expect("static pattern"))
}

fn location_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"([\w./-]+\.[A-Za-z0-9]+):(\d+)").expect("static pattern"))
}

fn quote_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"`([^`]+)`|"([^"]+)"|“([^”]+)”"#).expect("static pattern"))
}

fn seq_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"#(\d+)|(?i:\bseq\s*=?\s*(\d+))").expect("static pattern"))
}

fn squash(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// True when `text` carries evidence on its face (see [`EVIDENCE`]).
pub fn has_form(text: &str) -> bool {
    evidence_re().is_match(text)
}

/// What `text` cites, normalised: `path:N`, `#N` and quotes (whitespace
/// squashed), sorted and without repeats.
pub fn cites(text: &str) -> Vec<String> {
    let mut out = BTreeSet::new();
    for c in location_re().captures_iter(text) {
        out.insert(format!("{}:{}", c[1].trim_start_matches("./"), &c[2]));
    }
    for c in quote_re().captures_iter(text) {
        let q = c
            .get(1)
            .or(c.get(2))
            .or(c.get(3))
            .map_or("", |m| m.as_str());
        let q = squash(q);
        if q.chars().filter(|c| !c.is_whitespace()).count() >= MIN_QUOTE {
            out.insert(format!("\"{q}\""));
        }
    }
    for c in seq_re().captures_iter(text) {
        if let Some(n) = c.get(1).or(c.get(2)) {
            out.insert(format!("#{}", n.as_str()));
        }
    }
    out.into_iter().collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Verifiers {
    pub names: Vec<String>,
    /// Where `file:line` references resolve; without one, `quote_exists`
    /// fails every reference.
    pub workspace: Option<PathBuf>,
    pub window: usize,
    pub max_bytes: u64,
}

impl Default for Verifiers {
    fn default() -> Self {
        Self {
            names: vec!["form".into()],
            workspace: None,
            window: DEFAULT_WINDOW,
            max_bytes: DEFAULT_MAX_BYTES,
        }
    }
}

impl Verifiers {
    /// True when only the `form` check is configured.
    pub fn form_only(&self) -> bool {
        self.names.iter().all(|n| n == "form")
    }

    /// Runs every configured verifier on `text`.
    pub fn check(&self, text: &str) -> Verdict {
        let mut notes = Vec::new();
        for name in &self.names {
            match name.as_str() {
                "form" => {
                    if !has_form(text) {
                        notes.push("form: no quote, file:line or room seq".to_string());
                    }
                }
                "location" => {
                    if !location_re().is_match(text) {
                        notes.push("location: no file:line cited".to_string());
                    }
                }
                "quote_exists" => notes.extend(self.quotes(text)),
                other => notes.push(format!("{other}: unknown verifier")),
            }
        }
        Verdict {
            ok: notes.is_empty(),
            cites: cites(text),
            notes,
        }
    }

    fn quotes(&self, text: &str) -> Vec<String> {
        let mut notes = Vec::new();
        for line in text.lines() {
            let refs: Vec<(String, usize)> = location_re()
                .captures_iter(line)
                .filter_map(|c| Some((c[1].to_string(), c[2].parse().ok()?)))
                .collect();
            if refs.is_empty() {
                continue;
            }
            let mut files = Vec::new();
            for (path, n) in &refs {
                match self.read(path) {
                    Ok(content) => {
                        let lines: Vec<&str> = content.lines().collect();
                        if *n == 0 || *n > lines.len() {
                            notes.push(format!(
                                "quote_exists: {path}:{n}: the file has {} lines",
                                lines.len()
                            ));
                        } else {
                            files.push((path.clone(), *n, content.clone()));
                        }
                    }
                    Err(why) => notes.push(format!("quote_exists: {path}:{n}: {why}")),
                }
            }
            for c in quote_re().captures_iter(line) {
                let quote = c
                    .get(1)
                    .or(c.get(2))
                    .or(c.get(3))
                    .map_or("", |m| m.as_str());
                let quote = squash(quote);
                if quote.chars().filter(|c| !c.is_whitespace()).count() < MIN_QUOTE {
                    continue;
                }
                if refs
                    .iter()
                    .any(|(p, _)| squash(p) == quote || quote.contains(p))
                {
                    continue;
                }
                let found = files.iter().any(|(_, n, content)| {
                    let lines: Vec<&str> = content.lines().collect();
                    let lo = n.saturating_sub(self.window + 1);
                    let hi = (n + self.window).min(lines.len());
                    squash(&lines[lo..hi].join("\n")).contains(&quote)
                });
                if !found && !files.is_empty() {
                    let at: Vec<String> =
                        files.iter().map(|(p, n, _)| format!("{p}:{n}")).collect();
                    notes.push(format!(
                        "quote_exists: {quote:?} is not within {} lines of {}",
                        self.window,
                        at.join(", ")
                    ));
                }
            }
        }
        notes
    }

    /// The text of `rel` inside the workspace, refusing anything that is
    /// absolute, climbs with `..`, resolves outside it, is not a regular
    /// file or is larger than `max_bytes`.
    fn read(&self, rel: &str) -> Result<String, String> {
        let Some(root) = &self.workspace else {
            return Err("no workspace to check against".into());
        };
        let path = Path::new(rel);
        if path.is_absolute()
            || path
                .components()
                .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
        {
            return Err("path must be relative and stay inside the workspace".into());
        }
        let root = root.canonicalize().map_err(|e| format!("workspace: {e}"))?;
        let full = root
            .join(path)
            .canonicalize()
            .map_err(|_| "not found in the workspace".to_string())?;
        if !full.starts_with(&root) {
            return Err("resolves outside the workspace".into());
        }
        let meta = std::fs::metadata(&full).map_err(|e| e.to_string())?;
        if !meta.is_file() {
            return Err("not a regular file".into());
        }
        if meta.len() > self.max_bytes {
            return Err(format!(
                "{} bytes is over the {} byte cap",
                meta.len(),
                self.max_bytes
            ));
        }
        let bytes = std::fs::read(&full).map_err(|e| e.to_string())?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace() -> (tempfile::TempDir, Verifiers) {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(ws.join("docs")).unwrap();
        let body: String = (1..=20)
            .map(|i| {
                if i == 10 {
                    "the retry   cap is 30 seconds\n".to_string()
                } else {
                    format!("line {i}\n")
                }
            })
            .collect();
        std::fs::write(ws.join("docs/design.md"), body).unwrap();
        let v = Verifiers {
            names: vec!["form".into(), "quote_exists".into()],
            workspace: Some(ws),
            window: 2,
            max_bytes: 4096,
        };
        (dir, v)
    }

    #[test]
    fn form_matches_the_old_evidence_rule() {
        let v = Verifiers::default();
        assert!(v.check("`retry()` exists").ok);
        assert!(v.check("see docs/a.md:4").ok);
        assert!(v.check("conceded in #9").ok);
        assert!(v.check("answered at seq 12").ok);
        let bare = v.check("version 2 is newer");
        assert!(!bare.ok);
        assert_eq!(bare.notes, ["form: no quote, file:line or room seq"]);
    }

    #[test]
    fn quote_exists_passes_a_real_quote_near_its_line() {
        let (_d, v) = workspace();
        let verdict = v.check("docs/design.md:11 says `the retry cap is 30 seconds`");
        assert!(verdict.ok, "{:?}", verdict.notes);
        assert_eq!(
            verdict.cites,
            ["\"the retry cap is 30 seconds\"", "docs/design.md:11"]
        );
    }

    #[test]
    fn quote_exists_fails_an_invented_or_distant_quote() {
        let (_d, v) = workspace();
        let made_up = v.check("docs/design.md:10: `the retry cap is 10 seconds`");
        assert!(!made_up.ok);
        assert!(made_up.notes[0].contains("is not within 2 lines of docs/design.md:10"));
        let far = v.check("docs/design.md:3 `the retry cap is 30 seconds`");
        assert!(!far.ok, "line 10 is 7 lines away from line 3");
    }

    #[test]
    fn quote_exists_fails_missing_files_and_lines() {
        let (_d, v) = workspace();
        assert!(v.check("docs/other.md:2 `line 2 here`").notes[0].contains("not found"));
        assert!(v.check("docs/design.md:99 `line 99`").notes[0].contains("has 20 lines"));
    }

    #[test]
    fn quote_exists_refuses_paths_out_of_the_workspace() {
        let (dir, v) = workspace();
        std::fs::write(dir.path().join("secret.txt"), "top secret value\n").unwrap();
        let up = v.check("../secret.txt:1 `top secret value`");
        assert!(!up.ok);
        assert!(up.notes[0].contains("stay inside the workspace"), "{up:?}");
        let abs = format!("{}:1", dir.path().join("secret.txt").display());
        assert!(!v.check(&format!("{abs} `top secret value`")).ok);
    }

    #[cfg(unix)]
    #[test]
    fn quote_exists_refuses_a_symlink_that_leads_out() {
        let (dir, v) = workspace();
        std::fs::write(dir.path().join("secret.txt"), "top secret value\n").unwrap();
        let ws = v.workspace.clone().unwrap();
        std::os::unix::fs::symlink(dir.path().join("secret.txt"), ws.join("link.txt")).unwrap();
        std::os::unix::fs::symlink(dir.path(), ws.join("up")).unwrap();
        let file = v.check("link.txt:1 `top secret value`");
        assert!(
            file.notes[0].contains("resolves outside the workspace"),
            "{file:?}"
        );
        let via_dir = v.check("up/secret.txt:1 `top secret value`");
        assert!(via_dir.notes[0].contains("resolves outside the workspace"));
        std::os::unix::fs::symlink(ws.join("docs/design.md"), ws.join("inside.md")).unwrap();
        assert!(v.check("inside.md:10 `the retry cap is 30 seconds`").ok);
    }

    #[test]
    fn quote_exists_caps_the_file_size() {
        let (_d, v) = workspace();
        let ws = v.workspace.clone().unwrap();
        std::fs::write(ws.join("big.txt"), "x\n".repeat(4000)).unwrap();
        let verdict = v.check("big.txt:1 `xxxx`");
        assert!(
            verdict.notes[0].contains("over the 4096 byte cap"),
            "{verdict:?}"
        );
    }

    #[test]
    fn quote_exists_is_vacuous_without_a_location_and_location_requires_one() {
        let (_d, mut v) = workspace();
        assert!(v.check("`some quote` with no place").ok);
        v.names.push("location".into());
        assert_eq!(
            v.check("`some quote` with no place").notes,
            ["location: no file:line cited"]
        );
    }

    #[test]
    fn cites_normalise_locations_quotes_and_seqs() {
        assert_eq!(
            cites("./a/b.rs:3 and `x  y  zz` (seq 4, #4) \"ab\""),
            ["\"x y zz\"", "#4", "a/b.rs:3"]
        );
    }
}
