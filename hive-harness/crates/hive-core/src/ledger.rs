//! Ledgers: a list of JSON entries a seat emits, and the check that every
//! entry is accounted for in a later text.

use regex::Regex;
use serde_json::Value;

use crate::jsonscan;
use crate::playbook::PhaseSpec;
use crate::verify::Verifiers;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LedgerSpec {
    pub key: String,
    pub id_field: String,
    pub required: Vec<String>,
    pub rank_field: Option<String>,
    /// Highest first, compared case-insensitively.
    pub rank_order: Vec<String>,
    pub support_field: Option<String>,
    /// Names the seat that raised an entry.
    pub author_field: String,
    /// Holds the room labels or `#seq`s an entry came from.
    pub source_field: Option<String>,
    pub status_field: Option<String>,
    /// Lower-cased status values that mean rejected.
    pub reject_values: Vec<String>,
    /// The status a lifted rejection gets.
    pub restored_status: String,
}

impl LedgerSpec {
    pub fn from_phase(phase: &PhaseSpec) -> Self {
        Self {
            key: phase.key.clone().unwrap_or_else(|| "items".into()),
            id_field: phase.id_field.clone().unwrap_or_else(|| "id".into()),
            required: phase.required.clone(),
            rank_field: phase.rank_field.clone(),
            rank_order: phase.rank_order.iter().map(|r| r.to_lowercase()).collect(),
            support_field: phase.support_field.clone(),
            author_field: phase
                .author_field
                .clone()
                .unwrap_or_else(|| "author".into()),
            source_field: phase.source_field.clone(),
            status_field: phase.status_field.clone(),
            reject_values: phase
                .reject_values
                .iter()
                .map(|r| r.trim().to_lowercase())
                .collect(),
            restored_status: phase
                .restored_status
                .clone()
                .unwrap_or_else(|| "restored".into()),
        }
    }

    pub(crate) fn rank_of(&self, word: &str) -> Option<usize> {
        let word = word.to_lowercase();
        self.rank_order.iter().position(|r| *r == word)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Parsed {
    pub entries: Vec<Value>,
    /// Why entries were dropped.
    pub dropped: Vec<String>,
}

pub fn id_of(entry: &Value, spec: &LedgerSpec) -> Option<String> {
    match entry.get(&spec.id_field)? {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Entries from a reply, or `None` when no list could be found at all.
/// Entries that are not objects, lack a required field or repeat an id are
/// dropped and reported. With a rank field, entries are ordered by rank
/// (unknown ranks last), stable otherwise.
pub fn parse(text: &str, spec: &LedgerSpec) -> Option<Parsed> {
    let items = jsonscan::list_under(text, &spec.key)?;
    let mut parsed = Parsed::default();
    let mut ids = std::collections::BTreeSet::new();
    for (i, item) in items.into_iter().enumerate() {
        if !item.is_object() {
            parsed.dropped.push(format!("entry {i}: not an object"));
            continue;
        }
        let Some(id) = id_of(&item, spec) else {
            parsed
                .dropped
                .push(format!("entry {i}: no {:?}", spec.id_field));
            continue;
        };
        let missing: Vec<&str> = spec
            .required
            .iter()
            .filter(|f| item.get(f.as_str()).is_none_or(Value::is_null))
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            parsed
                .dropped
                .push(format!("{id}: missing {}", missing.join(", ")));
            continue;
        }
        if !ids.insert(id.clone()) {
            parsed.dropped.push(format!("{id}: duplicate id"));
            continue;
        }
        parsed.entries.push(item);
    }
    sort(&mut parsed.entries, spec);
    Some(parsed)
}

/// Orders entries by rank (unknown ranks last), stable otherwise.
fn sort(entries: &mut [Value], spec: &LedgerSpec) {
    if let Some(field) = &spec.rank_field {
        let rank = |e: &Value| {
            e.get(field)
                .and_then(Value::as_str)
                .and_then(|r| spec.rank_of(r))
                .unwrap_or(usize::MAX)
        };
        entries.sort_by_key(rank);
    }
}

/// Adds `more` to `entries`: an entry with a known id replaces it, a new
/// one is appended; the result is ordered as [`parse`] orders it.
pub fn merge(entries: &mut Vec<Value>, more: Vec<Value>, spec: &LedgerSpec) {
    for entry in more {
        let id = id_of(&entry, spec);
        match entries
            .iter_mut()
            .find(|e| id.is_some() && id_of(e, spec) == id)
        {
            Some(old) => *old = entry,
            None => entries.push(entry),
        }
    }
    sort(entries, spec);
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CheckSpec {
    pub section: Option<String>,
    pub reject_marker: Option<String>,
    pub min_support: usize,
    /// What a rejection's or demotion's evidence must pass.
    pub verifiers: Verifiers,
    /// Every demotion below the ledger rank needs passing evidence,
    /// whatever its support.
    pub floor: bool,
}

impl CheckSpec {
    pub fn from_phase(phase: &PhaseSpec) -> Self {
        Self {
            section: phase.section.clone(),
            reject_marker: phase.reject_marker.clone(),
            min_support: phase.min_support.unwrap_or(2),
            verifiers: Verifiers::default(),
            floor: false,
        }
    }
}

fn weak(verdict: &crate::verify::Verdict) -> String {
    if verdict.notes.iter().all(|n| n.starts_with("form:")) {
        "a quote, file:line or room seq".to_string()
    } else {
        format!("evidence that checks out: {}", verdict.notes.join("; "))
    }
}

pub use crate::verify::EVIDENCE;

fn word(text: &str) -> Regex {
    Regex::new(&format!(
        r"(?i)(^|[^A-Za-z0-9_]){}($|[^A-Za-z0-9_])",
        regex::escape(text)
    ))
    .expect("escaped pattern")
}

/// Ledger entries `text` does not account for, one description each.
///
/// An entry is accounted for when a line in the checked section names its
/// id. With `reject_marker`, a line that rejects the entry must carry
/// evidence that passes the check's verifiers (by default the form rule,
/// [`EVIDENCE`]). With a rank field, a line that ranks an entry below its
/// ledger rank needs such evidence too when at least `min_support` seats
/// backed it, or always under `floor`.
pub fn gaps(entries: &[Value], text: &str, ledger: &LedgerSpec, check: &CheckSpec) -> Vec<String> {
    let section = match &check.section {
        Some(marker) => text.rsplit_once(marker.as_str()).map_or("", |(_, s)| s),
        None => text,
    };
    let ids: Vec<Regex> = entries
        .iter()
        .filter_map(|e| id_of(e, ledger))
        .map(|id| word(&id))
        .collect();
    let mut out = Vec::new();
    for entry in entries {
        let Some(id) = id_of(entry, ledger) else {
            continue;
        };
        let pattern = word(&id);
        let Some(line) = section.lines().find(|l| pattern.is_match(l)) else {
            out.push(format!("{id} (missing)"));
            continue;
        };
        let after = line.split_once("->").map_or_else(
            || pattern.replace(line, " ").into_owned(),
            |(_, r)| r.to_string(),
        );
        let mut masked = crate::verify::mask_citations(&after);
        let mut rest = after.clone().into_bytes();
        for id in &ids {
            let hits: Vec<(usize, usize)> = id
                .find_iter(&masked)
                .map(|m| (m.start(), m.end()))
                .collect();
            for (a, b) in hits {
                rest[a..b].fill(b' ');
            }
            masked = id.replace_all(&masked, " ").into_owned();
        }
        let rest = String::from_utf8(rest).unwrap_or_default();
        let verdict = check.verifiers.check(&rest);
        let evidence = verdict.ok;
        if let Some(marker) = &check.reject_marker
            && line.to_lowercase().contains(&marker.to_lowercase())
        {
            if !evidence {
                out.push(format!("{id} (rejected without {})", weak(&verdict)));
            }
            continue;
        }
        let Some(field) = &ledger.rank_field else {
            continue;
        };
        let want = entry
            .get(field)
            .and_then(Value::as_str)
            .and_then(|r| ledger.rank_of(r));
        let found = ledger
            .rank_order
            .iter()
            .enumerate()
            .filter_map(|(i, r)| word(r).find(&masked).map(|m| (m.start(), i)))
            .min()
            .map(|(_, i)| i);
        let support = ledger
            .support_field
            .as_ref()
            .and_then(|f| entry.get(f))
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        if let (true, Some(want), None) = (check.floor, want, found) {
            let rank = &ledger.rank_order[want];
            out.push(format!(
                "{id} (no rank on its line; the ledger's floor is {rank})"
            ));
            continue;
        }
        if let (Some(want), Some(found)) = (want, found)
            && found > want
            && (check.floor || support >= check.min_support)
            && !evidence
        {
            let rank = &ledger.rank_order[want];
            let floor = if check.floor { " floor" } else { "" };
            out.push(format!(
                "{id} (ranked below the ledger's {rank}{floor} without {})",
                weak(&verdict)
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spec() -> LedgerSpec {
        LedgerSpec {
            key: "items".into(),
            id_field: "id".into(),
            required: vec!["title".into()],
            rank_field: Some("weight".into()),
            rank_order: vec!["must".into(), "should".into(), "could".into()],
            support_field: Some("backed_by".into()),
            ..LedgerSpec::default()
        }
    }

    #[test]
    fn parse_drops_bad_entries_and_sorts_by_rank() {
        let text = r#"Here you go:
```json
{"items": [
  {"id": "P1", "title": "a", "weight": "could"},
  {"id": "P2", "title": "b", "weight": "must"},
  {"id": "P2", "title": "dup"},
  {"id": "P3"},
  {"title": "no id"},
  7
]}
```
Hope that {helps}."#;
        let parsed = parse(text, &spec()).unwrap();
        let ids: Vec<_> = parsed.entries.iter().map(|e| e["id"].clone()).collect();
        assert_eq!(ids, [json!("P2"), json!("P1")]);
        assert_eq!(
            parsed.dropped,
            [
                "P2: duplicate id",
                "P3: missing title",
                "entry 4: no \"id\"",
                "entry 5: not an object"
            ]
        );
    }

    #[test]
    fn parse_without_any_list_is_none() {
        assert!(parse("I could not build it.", &spec()).is_none());
    }

    #[test]
    fn gaps_cover_missing_rejected_and_demoted_entries() {
        let entries = vec![
            json!({"id": "P1", "weight": "must", "backed_by": ["a", "b"]}),
            json!({"id": "P2", "weight": "must", "backed_by": ["a", "b"]}),
            json!({"id": "P3", "weight": "should"}),
            json!({"id": "P4", "weight": "should"}),
            json!({"id": "P10", "weight": "could"}),
        ];
        let report = "body mentions P4 but only above the section\n\
                      ACCOUNTING\n\
                      P1 -> item-2 could\n\
                      P2 -> item-3 could: `retry() already exists`\n\
                      P3 -> REJECTED: it is fine\n\
                      P10 -> item-1 could";
        let check = CheckSpec {
            section: Some("ACCOUNTING".into()),
            reject_marker: Some("rejected".into()),
            min_support: 2,
            ..CheckSpec::default()
        };
        assert_eq!(
            gaps(&entries, report, &spec(), &check),
            [
                "P1 (ranked below the ledger's must without a quote, file:line or room seq)",
                "P3 (rejected without a quote, file:line or room seq)",
                "P4 (missing)",
            ]
        );
    }

    #[test]
    fn rejections_need_a_quote_a_file_line_or_a_room_seq() {
        let entries: Vec<Value> = (1..=8).map(|i| json!({"id": format!("P{i}")})).collect();
        let report = "P1 -> dropped: 2 reasons\n\
                      P2 -> dropped: `retry()` exists\n\
                      P3 -> dropped: \"the cap is 30s\" per the note\n\
                      P4 -> dropped: see docs/design.md:42\n\
                      P5 -> dropped: answered at seq 12\n\
                      P6 -> dropped: conceded in #9\n\
                      P7 -> dropped: it's fine, they're wrong\n\
                      P8 -> dropped: version 2 is newer";
        let check = CheckSpec {
            section: None,
            reject_marker: Some("dropped".into()),
            min_support: 2,
            ..CheckSpec::default()
        };
        let plain = LedgerSpec {
            rank_field: None,
            rank_order: vec![],
            ..spec()
        };
        assert_eq!(
            gaps(&entries, report, &plain, &check),
            [
                "P1 (rejected without a quote, file:line or room seq)",
                "P7 (rejected without a quote, file:line or room seq)",
                "P8 (rejected without a quote, file:line or room seq)",
            ]
        );
    }

    #[test]
    fn ids_match_whole_words_only() {
        let entries = vec![json!({"id": "P1"})];
        let check = CheckSpec {
            section: None,
            reject_marker: None,
            min_support: 2,
            ..CheckSpec::default()
        };
        let plain = LedgerSpec {
            rank_field: None,
            rank_order: vec![],
            ..spec()
        };
        assert_eq!(
            gaps(&entries, "see P10 and P11", &plain, &check),
            ["P1 (missing)"]
        );
        assert!(gaps(&entries, "see (P1).", &plain, &check).is_empty());
    }

    #[test]
    fn rank_floor_needs_verified_evidence_for_any_demotion() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("notes.md"), "a\nthe limit is 5\nc\n").unwrap();
        let entries = vec![
            json!({"id": "P1", "weight": "must"}),
            json!({"id": "P2", "weight": "must"}),
            json!({"id": "P3", "weight": "must"}),
            json!({"id": "P4", "weight": "should"}),
        ];
        let report = "P1 -> kept could: `the limit is 50` per notes.md:2\n\
                      P2 -> kept could: notes.md:2 `the limit is 5`\n\
                      P3 -> kept should, it felt minor\n\
                      P4 -> dropped: notes.md:9";
        let check = CheckSpec {
            reject_marker: Some("dropped".into()),
            min_support: 2,
            verifiers: Verifiers {
                names: vec!["form".into(), "quote_exists".into()],
                workspace: Some(dir.path().to_path_buf()),
                ..Verifiers::default()
            },
            floor: true,
            ..CheckSpec::default()
        };
        let got = gaps(&entries, report, &spec(), &check);
        assert_eq!(got.len(), 3, "{got:#?}");
        assert!(got[0].starts_with("P1 (ranked below the ledger's must floor without evidence that checks out: quote_exists: \"the limit is 50\" is not within 3 lines of notes.md:2"), "{}", got[0]);
        assert_eq!(
            got[1],
            "P3 (ranked below the ledger's must floor without a quote, file:line or room seq)"
        );
        assert!(got[2].starts_with("P4 (rejected without evidence that checks out: quote_exists: notes.md:9: the file has 3 lines"), "{}", got[2]);
        let no_floor = CheckSpec {
            floor: false,
            ..check
        };
        assert_eq!(
            gaps(&entries, report, &spec(), &no_floor).len(),
            1,
            "unbacked demotions pass without the floor"
        );
    }

    #[test]
    fn quote_required_closes_bare_line_and_seq_demotions() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("notes.md"),
            "a\nthe limit is 5 seconds\nc\n",
        )
        .unwrap();
        let entries = vec![
            json!({"id": "P1", "weight": "must"}),
            json!({"id": "P2", "weight": "must"}),
            json!({"id": "P3", "weight": "must"}),
        ];
        let report = "P1 -> kept could per #7\n\
                      P2 -> dropped: notes.md:2\n\
                      P3 -> kept could: notes.md:2 `the limit is 5 seconds`";
        let mut check = floor_check(dir.path());
        assert!(gaps(&entries, report, &spec(), &check).is_empty());
        check.verifiers.names.push("quote_required".into());
        assert_eq!(
            gaps(&entries, report, &spec(), &check),
            [
                "P1 (ranked below the ledger's must floor without evidence that checks out: quote_required: no checked quote)",
                "P2 (rejected without evidence that checks out: quote_required: no checked quote)",
            ]
        );
    }

    fn floor_check(dir: &std::path::Path) -> CheckSpec {
        CheckSpec {
            reject_marker: Some("dropped".into()),
            min_support: 2,
            verifiers: Verifiers {
                names: vec!["form".into(), "quote_exists".into()],
                workspace: Some(dir.to_path_buf()),
                ..Verifiers::default()
            },
            floor: true,
            ..CheckSpec::default()
        }
    }

    #[test]
    fn label_stripping_leaves_quotes_and_file_lines_alone() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(
            dir.path().join("src/v2.rs"),
            "fn a() {}\nlet sha256 = digest(P1 input);\n",
        )
        .unwrap();
        let entries = vec![json!({"id": "P1", "weight": "must"})];
        let report = "P1 -> dropped: src/v2.rs:2 `let sha256 = digest(P1 input);`";
        assert_eq!(
            gaps(&entries, report, &spec(), &floor_check(dir.path())),
            Vec::<String>::new()
        );
    }

    #[test]
    fn the_floor_reads_the_rank_after_the_arrow_and_needs_one() {
        let dir = tempfile::tempdir().unwrap();
        let entries = vec![
            json!({"id": "P1", "weight": "must"}),
            json!({"id": "P2", "weight": "should"}),
            json!({"id": "P3", "weight": "must"}),
        ];
        let report = "P1 was must -> kept could\nP2 -> kept\nP3 -> kept must";
        assert_eq!(
            gaps(&entries, report, &spec(), &floor_check(dir.path())),
            [
                "P1 (ranked below the ledger's must floor without a quote, file:line or room seq)",
                "P2 (no rank on its line; the ledger's floor is should)",
            ]
        );
    }
}
