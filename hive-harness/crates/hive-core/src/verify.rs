//! Verifiers: checks that the evidence a seat cites is real, shared by the
//! room rules, the ledger history, the appeal/falsify/judge phases and the
//! report check.
//!
//! - `form`: the text carries a quote (backticks or double quotes), a
//!   `file:line` reference or a room seq (`#N`, `seq N`).
//! - `quote_exists`: every `file:line` it cites resolves to a regular file
//!   inside the workspace (no `..`, no absolute path, no symlink leading out,
//!   at most `max_bytes`) with that many lines, and every quote of at least
//!   12 non-space characters is anchored by a `file:line` on its own line of
//!   text or the line before and appears within `window` lines of it. An
//!   unanchored quote fails. Only checked citations are reported as cites.
//!
//! `form` always runs, so `quote_exists` alone still needs some evidence.
//! A name without an extension (`Makefile:2`) is a reference only when that
//! file exists in the workspace; `example.com:8080` is a host, not a file.
//! - `location`: the text cites at least one `file:line`.
//! - `quote_required` (with `quote_exists`): the text carries at least one
//!   quote that `quote_exists` checked and found; a bare `file:line` or room
//!   seq is not enough.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

pub use hive_room::Evidence as Verdict;
use regex::Regex;

/// What counts as evidence on its face: a quote (backticks or double
/// quotes), a `file:line` reference, or a room seq (`#12`, `seq 12`).
pub const EVIDENCE: &str =
    r#"`[^`]+`|"[^"]+"|“[^”]+”|[\w./@+-]+\.[A-Za-z0-9]+:\d+|#\d+|(?i:\bseq\s*=?\s*\d+)"#;

pub const VERIFIERS: &[&str] = &["form", "quote_exists", "location", "quote_required"];
pub const DEFAULT_WINDOW: usize = 3;
pub const DEFAULT_MAX_BYTES: u64 = 1 << 20;
/// Quotes shorter than this (non-space characters) are too common to check;
/// they are neither checked nor cited.
const MIN_QUOTE: usize = 12;
/// Name endings that make `name.tld:N` a host and port, not a file.
const TLDS: &[&str] = &[
    "com", "org", "net", "io", "dev", "app", "local", "internal", "co", "ai", "gov", "edu",
];

fn evidence_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(EVIDENCE).expect("static pattern"))
}

fn location_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"([\w./@+-]+\.[A-Za-z0-9]+):(\d+)").expect("static pattern"))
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

/// `text` with every quote and every `name:N` token blanked out (same byte
/// length), so words inside them are not read as labels or ranks.
pub fn mask_citations(text: &str) -> String {
    static TOKEN: OnceLock<Regex> = OnceLock::new();
    let token = TOKEN.get_or_init(|| Regex::new(r"[\w./@+-]+:\d+").expect("static pattern"));
    let mut bytes = text.as_bytes().to_vec();
    for m in quote_spans().find_iter(text).chain(token.find_iter(text)) {
        for b in &mut bytes[m.start()..m.end()] {
            *b = b' ';
        }
    }
    String::from_utf8(bytes).unwrap_or_default()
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
    /// `form` always runs, listed or not.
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

fn ref_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?:^|[^\w./:@+-])((?:\.{0,2}/)?[\w.@+-]+(?:/[\w.@+-]+)*):(\d+)\b")
            .expect("static pattern")
    })
}

fn quote_spans() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"`([^`]+)`|"([^"\n]+)"|“([^”]+)”"#).expect("static pattern"))
}

fn long_enough(quote: &str) -> bool {
    quote.chars().filter(|c| !c.is_whitespace()).count() >= MIN_QUOTE
}

/// A `file:line` reference in a text, with the line of the text it is on.
struct Ref {
    path: String,
    line: usize,
    at: usize,
}

type Files = std::collections::HashMap<String, Result<String, String>>;

impl Verifiers {
    /// True when only the `form` check is configured.
    pub fn form_only(&self) -> bool {
        self.names.iter().all(|n| n == "form")
    }

    pub fn has(&self, name: &str) -> bool {
        self.names.iter().any(|n| n == name)
    }

    /// Runs `form` and every configured verifier on `text`. Under
    /// `quote_exists`, `cites` holds only what was checked and found.
    pub fn check(&self, text: &str) -> Verdict {
        let mut notes = Vec::new();
        let form = has_form(text);
        if !form {
            notes.push("form: no quote, file:line or room seq".to_string());
        }
        let mut files = Files::new();
        let refs = self.refs(text);
        for name in &self.names {
            match name.as_str() {
                "form" | "quote_exists" | "quote_required" => {}
                "location" => {
                    if refs.is_empty() {
                        notes.push("location: no file:line cited".to_string());
                    }
                }
                other => notes.push(format!("{other}: unknown verifier")),
            }
        }
        let checked = self.has("quote_exists");
        let cites = if checked {
            let (found, missing) = self.quotes(text, &refs, &mut files);
            notes.extend(missing);
            found
        } else {
            cites(text)
        };
        let quoted = checked && cites.iter().any(|c| c.starts_with('"'));
        if form && self.has("quote_required") && !quoted {
            notes.push("quote_required: no checked quote".to_string());
        }
        Verdict {
            ok: notes.is_empty(),
            cites,
            notes,
        }
    }

    /// The `file:line` references in `text`. A name without an extension
    /// counts only when it is a file in the workspace; `name.tld:N` that is
    /// no file is a host and port.
    fn refs(&self, text: &str) -> Vec<Ref> {
        let mut out = Vec::new();
        for (at, line) in text.lines().enumerate() {
            for c in ref_re().captures_iter(line) {
                let path = c[1].to_string();
                let Ok(n) = c[2].parse::<usize>() else {
                    continue;
                };
                let name = path.rsplit('/').next().unwrap_or(&path);
                let ext = name
                    .rsplit_once('.')
                    .map(|(stem, e)| (stem, e.to_ascii_lowercase()))
                    .filter(|(stem, e)| {
                        !stem.is_empty()
                            && !e.is_empty()
                            && e.chars().all(|c| c.is_ascii_alphanumeric())
                    })
                    .map(|(_, e)| e);
                let keep = match ext {
                    None => self.is_file(&path),
                    Some(e) if TLDS.contains(&e.as_str()) && !path.contains('/') => {
                        self.is_file(&path)
                    }
                    Some(_) => true,
                };
                if keep {
                    out.push(Ref { path, line: n, at });
                }
            }
        }
        out
    }

    fn is_file(&self, rel: &str) -> bool {
        self.resolve(rel).is_ok_and(|p| p.is_file())
    }

    /// Checks every reference and every quote; returns the citations that
    /// checked out and the notes for those that did not.
    fn quotes(&self, text: &str, refs: &[Ref], files: &mut Files) -> (Vec<String>, Vec<String>) {
        let mut found = BTreeSet::new();
        let mut notes = Vec::new();
        let mut good: Vec<(usize, String, usize, String)> = Vec::new();
        for r in refs {
            let content = files
                .entry(r.path.clone())
                .or_insert_with(|| self.read(&r.path))
                .clone();
            match content {
                Ok(content) => {
                    let count = content.lines().count();
                    if r.line == 0 || r.line > count {
                        notes.push(format!(
                            "quote_exists: {}:{}: the file has {count} lines",
                            r.path, r.line
                        ));
                    } else {
                        found.insert(format!("{}:{}", r.path.trim_start_matches("./"), r.line));
                        good.push((r.at, r.path.clone(), r.line, content));
                    }
                }
                Err(why) => notes.push(format!("quote_exists: {}:{}: {why}", r.path, r.line)),
            }
        }
        for c in quote_spans().captures_iter(text) {
            let whole = c.get(0).expect("match");
            let quote = squash(
                c.get(1)
                    .or(c.get(2))
                    .or(c.get(3))
                    .map_or("", |m| m.as_str()),
            );
            if !long_enough(&quote) {
                continue;
            }
            let is_ref = refs
                .iter()
                .any(|r| quote == r.path || quote == format!("{}:{}", r.path, r.line));
            if is_ref {
                continue;
            }
            let at = text[..whole.start()].matches('\n').count();
            let anchors: Vec<&Ref> = refs
                .iter()
                .filter(|r| r.at == at || r.at + 1 == at)
                .collect();
            if anchors.is_empty() {
                notes.push(format!(
                    "quote_exists: {quote:?} has no file:line on its line or the line before"
                ));
                continue;
            }
            let hit = good.iter().any(|(ref_at, _, n, content)| {
                (*ref_at == at || ref_at + 1 == at) && {
                    let lines: Vec<&str> = content.lines().collect();
                    let lo = n.saturating_sub(self.window + 1);
                    let hi = (n + self.window).min(lines.len());
                    squash(&lines[lo..hi].join("\n")).contains(&quote)
                }
            });
            if hit {
                found.insert(format!("\"{quote}\""));
            } else {
                let at: Vec<String> = anchors
                    .iter()
                    .map(|r| format!("{}:{}", r.path, r.line))
                    .collect();
                notes.push(format!(
                    "quote_exists: {quote:?} is not within {} lines of {}",
                    self.window,
                    at.join(", ")
                ));
            }
        }
        (found.into_iter().collect(), notes)
    }

    /// `rel` resolved inside the workspace, refusing anything absolute,
    /// climbing with `..` or resolving outside it.
    fn resolve(&self, rel: &str) -> Result<PathBuf, String> {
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
        Ok(full)
    }

    /// The text of `rel` inside the workspace: a regular file of at most
    /// `max_bytes`, read through a bounded reader.
    fn read(&self, rel: &str) -> Result<String, String> {
        use std::io::Read;
        let full = self.resolve(rel)?;
        let file = std::fs::File::open(&full).map_err(|e| e.to_string())?;
        let meta = file.metadata().map_err(|e| e.to_string())?;
        if !meta.is_file() {
            return Err("not a regular file".into());
        }
        let over = |n: u64| format!("{n} bytes is over the {} byte cap", self.max_bytes);
        if meta.len() > self.max_bytes {
            return Err(over(meta.len()));
        }
        let mut bytes = Vec::new();
        file.take(self.max_bytes + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() as u64 > self.max_bytes {
            return Err(over(bytes.len() as u64));
        }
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
    fn a_short_quote_without_a_location_is_ignored_and_location_requires_one() {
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
            cites("./a/b.rs:3 and `xx  yyyy  zzzzzz` (seq 4, #4) \"ab\""),
            ["\"xx yyyy zzzzzz\"", "#4", "a/b.rs:3"]
        );
    }

    #[test]
    fn an_unanchored_quote_fails_quote_exists() {
        let (_d, v) = workspace();
        let bare = v.check("\"it is overstated by far\"");
        assert!(!bare.ok, "{bare:?}");
        assert!(bare.notes[0].contains("has no file:line"), "{bare:?}");
        let next_line = v.check("docs/design.md:10\n`the retry cap is 30 seconds`");
        assert!(
            next_line.ok,
            "a quote on the line after its anchor: {next_line:?}"
        );
        let far = v.check("docs/design.md:10\n\n`the retry cap is 30 seconds`");
        assert!(!far.ok, "two lines down is not anchored");
        let loose = Verifiers::default().check("\"it is overstated by far\"");
        assert!(loose.ok, "form alone stays loose");
    }

    #[test]
    fn a_quote_that_merely_contains_the_path_is_checked() {
        let (_d, v) = workspace();
        let sneaky = v.check("docs/design.md:10 `docs/design.md says the cap is 10 seconds`");
        assert!(!sneaky.ok, "{sneaky:?}");
        assert!(
            v.check("see `docs/design.md:10`").ok,
            "a quoted reference is only a reference"
        );
    }

    #[test]
    fn quote_exists_without_form_still_needs_evidence() {
        let (_d, mut v) = workspace();
        v.names = vec!["quote_exists".into()];
        assert!(!v.check("").ok);
        assert!(!v.check("trust me").ok);
        assert!(
            v.check("docs/design.md:10 `the retry cap is 30 seconds`")
                .ok
        );
    }

    #[test]
    fn trivial_quotes_never_verify_and_only_checked_citations_are_cited() {
        let (_d, v) = workspace();
        let short = v.check("docs/design.md:10 `cap is`");
        assert!(short.ok);
        assert_eq!(
            short.cites,
            ["docs/design.md:10"],
            "the short quote is not a citation"
        );
        let bad = v.check("docs/design.md:10 `the retry cap is 10 seconds`");
        assert!(
            !bad.cites.iter().any(|c| c.contains("10 seconds")),
            "{bad:?}"
        );
    }

    #[test]
    fn host_ports_are_not_files_and_extensionless_files_are() {
        let (_d, v) = workspace();
        let ws = v.workspace.clone().unwrap();
        std::fs::write(ws.join("Makefile"), "all:\n\tcargo build --release\n").unwrap();
        assert!(
            v.check("example.com:8080 is the service, http://example.com:8080/x too")
                .ok
        );
        let make = v.check("Makefile:2 `cargo build --release`");
        assert!(
            make.ok && make.cites.contains(&"Makefile:2".to_string()),
            "{make:?}"
        );
        assert!(!v.check("Makefile:2 `cargo build --debug-x`").ok);
        let prose = v.check("ratio step:3 in prose, see docs/design.md:10");
        assert!(prose.ok, "an extensionless word that is no file: {prose:?}");
        assert_eq!(prose.cites, ["docs/design.md:10"]);
    }

    #[test]
    fn paths_with_at_and_plus_are_references() {
        let (_d, v) = workspace();
        let ws = v.workspace.clone().unwrap();
        let oz = ws.join("node_modules/@openzeppelin/contracts/token/ERC20");
        std::fs::create_dir_all(&oz).unwrap();
        std::fs::write(
            oz.join("ERC20.sol"),
            "pragma x;\nfunction transfer(address to)\n",
        )
        .unwrap();
        std::fs::create_dir_all(ws.join("lib/c++")).unwrap();
        std::fs::write(ws.join("lib/c++/a+b.cpp"), "int main() { return 42; }\n").unwrap();
        let oz_ref = "node_modules/@openzeppelin/contracts/token/ERC20/ERC20.sol";
        let verdict = v.check(&format!("{oz_ref}:2 `function transfer(address to)`"));
        assert!(verdict.ok, "{verdict:?}");
        assert!(
            verdict.cites.contains(&format!("{oz_ref}:2")),
            "{verdict:?}"
        );
        let plus = v.check("lib/c++/a+b.cpp:1 `int main() { return 42; }`");
        assert!(plus.ok, "{plus:?}");
        assert!(plus.cites.contains(&"lib/c++/a+b.cpp:1".to_string()));
        assert_eq!(
            cites(&format!("{oz_ref}:2")),
            [format!("{oz_ref}:2")],
            "the unchecked cite keeps the whole path"
        );
    }

    #[test]
    fn emails_and_decorators_in_prose_are_not_references() {
        let (_d, v) = workspace();
        let verdict = v.check(
            "mail dev@example.com:25 or ops@corp.io:587, see @Override:3 and @dev:1; \
             docs/design.md:10 `the retry cap is 30 seconds`",
        );
        assert!(verdict.ok, "{verdict:?}");
        assert_eq!(
            verdict.cites,
            ["\"the retry cap is 30 seconds\"", "docs/design.md:10"]
        );
    }

    #[test]
    fn a_multi_line_quote_is_checked_as_a_whole() {
        let (_d, v) = workspace();
        assert!(
            v.check("docs/design.md:10 `line 9\nthe retry cap is 30 seconds`")
                .ok
        );
        assert!(
            !v.check("docs/design.md:10 `line 9\nthe retry cap is 99 seconds`")
                .ok
        );
    }

    #[test]
    fn quote_required_needs_a_checked_quote() {
        let (_d, mut v) = workspace();
        let bare = [
            "docs/design.md:10 shows it is fine",
            "C2 -> F-2 Low per #7",
            "C4 -> REJECTED: docs/design.md:10",
            "docs/design.md:10 `cap is`",
        ];
        for text in bare {
            assert!(v.check(text).ok, "quote_exists alone: {text}");
        }
        v.names.push("quote_required".into());
        for text in bare {
            let verdict = v.check(text);
            assert!(!verdict.ok, "{text}");
            assert_eq!(
                verdict.notes,
                ["quote_required: no checked quote"],
                "{text}"
            );
        }
        assert!(
            v.check("C2 -> F-2 Low per docs/design.md:10 `the retry cap is 30 seconds`")
                .ok
        );
        let wrong = v.check("docs/design.md:10 `the retry cap is 10 seconds`");
        assert!(!wrong.ok);
        assert!(wrong.notes[0].starts_with("quote_exists:"), "{wrong:?}");
        assert_eq!(wrong.notes[1], "quote_required: no checked quote");
        assert!(
            !v.check("see `docs/design.md:10`").ok,
            "a quoted reference is no quote"
        );
    }

    #[test]
    fn quote_required_without_quote_exists_never_passes() {
        let (_d, mut v) = workspace();
        v.names = vec!["form".into(), "quote_required".into()];
        assert_eq!(
            v.check("trust me").notes,
            ["form: no quote, file:line or room seq"],
            "no evidence at all is a form failure only"
        );
        let verdict = v.check("docs/design.md:10 `the retry cap is 30 seconds`");
        assert_eq!(verdict.notes, ["quote_required: no checked quote"]);
    }
}
