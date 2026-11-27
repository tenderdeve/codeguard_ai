//! Room accounting: every room post that opened a target must reach the
//! ledger, as a source of an entry or in the reply's `dropped` list with a
//! `reason` whose evidence passes the verifiers.

use hive_room::{Event, same_target};
use serde_json::Value;

use crate::history::{self, source_labels};
use crate::ledger::{LedgerSpec, id_of};
use crate::verify::Verifiers;

/// Key of the list of dropped claims in a ledger reply.
pub const DROPPED_KEY: &str = "dropped";
pub const REASON: &str = "reason";
/// Mark on an entry whose sources span more than one claim.
pub const MERGED: &str = "merged";

/// The first `post` naming a target.
#[derive(Debug, Clone, PartialEq)]
pub struct Claim {
    pub seq: u64,
    pub seat: String,
    pub target: String,
}

impl Claim {
    fn label(&self) -> String {
        format!("{} (#{}, {})", self.target, self.seq, self.seat)
    }

    fn named_by(&self, labels: &[String]) -> bool {
        labels.iter().any(|l| same_target(l, &self.target))
    }
}

pub fn claims(events: &[Event]) -> Vec<Claim> {
    let mut out: Vec<Claim> = Vec::new();
    for e in events.iter().filter(|e| e.kind == "post") {
        let Some(target) = &e.target else { continue };
        if !out.iter().any(|c| same_target(&c.target, target)) {
            out.push(Claim {
                seq: e.seq,
                seat: e.seat.clone(),
                target: target.clone(),
            });
        }
    }
    out
}

/// What became of the claims: those dropped with passing evidence, and a
/// description of each one the ledger does not account for.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Accounting {
    pub dropped: Vec<String>,
    pub gaps: Vec<String>,
}

pub fn account(
    claims: &[Claim],
    entries: &[Value],
    dropped: &[Value],
    spec: &LedgerSpec,
    events: &[Event],
    verifiers: &Verifiers,
) -> Accounting {
    let Some(field) = &spec.source_field else {
        return Accounting::default();
    };
    let sourced: Vec<String> = entries
        .iter()
        .flat_map(|e| source_labels(e.get(field), events))
        .collect();
    let mut out = Accounting::default();
    for claim in claims.iter().filter(|c| !c.named_by(&sourced)) {
        let reasons: Vec<&str> = dropped
            .iter()
            .filter(|d| claim.named_by(&source_labels(d.get(field), events)))
            .map(|d| d.get(REASON).and_then(Value::as_str).unwrap_or_default())
            .collect();
        if reasons.is_empty() {
            out.gaps.push(format!("{}: missing", claim.label()));
            continue;
        }
        let verdicts: Vec<_> = reasons.iter().map(|r| verifiers.check(r)).collect();
        if verdicts.iter().any(|v| v.ok) {
            out.dropped.push(claim.target.clone());
        } else {
            let notes: Vec<String> = verdicts.into_iter().flat_map(|v| v.notes).collect();
            out.gaps.push(format!(
                "{}: dropped without evidence that checks out ({})",
                claim.label(),
                notes.join("; ")
            ));
        }
    }
    out
}

/// Marks entries whose sources name more than one claim; returns their ids.
pub fn mark_merged(
    entries: &mut [Value],
    claims: &[Claim],
    spec: &LedgerSpec,
    events: &[Event],
) -> Vec<String> {
    let Some(field) = &spec.source_field else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for entry in entries.iter_mut() {
        let labels = source_labels(entry.get(field), events);
        if claims.iter().filter(|c| c.named_by(&labels)).count() > 1 {
            history::mark(entry, MERGED);
            ids.extend(id_of(entry, spec));
        }
    }
    ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn post(seq: u64, seat: &str, kind: &str, target: Option<&str>) -> Event {
        Event {
            seq,
            seat: seat.into(),
            kind: kind.into(),
            body: String::new(),
            at: 0.0,
            to: vec![],
            re: vec![],
            phase: None,
            target: target.map(str::to_string),
            rank: None,
            concede: false,
            evidence: None,
            pile_on: None,
            concession: None,
        }
    }

    fn spec() -> LedgerSpec {
        LedgerSpec {
            id_field: "id".into(),
            source_field: Some("source".into()),
            ..LedgerSpec::default()
        }
    }

    fn room() -> Vec<Event> {
        vec![
            post(1, "a", "post", Some("A-1")),
            post(2, "b", "post", Some("B-1")),
            post(3, "b", "object", Some("A-1")),
            post(4, "a", "post", Some("a-1")),
            post(5, "c", "post", None),
            post(6, "c", "post", Some("C-1")),
        ]
    }

    #[test]
    fn claims_are_first_posts_per_target_and_ignore_untargeted_posts() {
        let targets: Vec<(u64, String)> = claims(&room())
            .into_iter()
            .map(|c| (c.seq, c.target))
            .collect();
        assert_eq!(
            targets,
            [(1, "A-1".into()), (2, "B-1".into()), (6, "C-1".into())]
        );
    }

    #[test]
    fn sources_by_label_or_seq_account_and_the_rest_are_gaps() {
        let events = room();
        let entries = [
            json!({"id": "P1", "source": ["#3"]}),
            json!({"id": "P2", "source": "b-1"}),
        ];
        let got = account(
            &claims(&events),
            &entries,
            &[],
            &spec(),
            &events,
            &Verifiers::default(),
        );
        assert_eq!(got.gaps, ["C-1 (#6, c): missing"]);
    }

    #[test]
    fn a_drop_counts_only_with_evidence_that_passes() {
        let events = room();
        let dropped = [
            json!({"source": "#6", "reason": "duplicate of #2"}),
            json!({"source": "B-1", "reason": "not an issue"}),
        ];
        let got = account(
            &claims(&events),
            &[json!({"id": "P1", "source": "A-1"})],
            &dropped,
            &spec(),
            &events,
            &Verifiers::default(),
        );
        assert_eq!(got.dropped, ["C-1"]);
        assert_eq!(
            got.gaps,
            ["B-1 (#2, b): dropped without evidence that checks out \
              (form: no quote, file:line or room seq)"]
        );
    }

    #[test]
    fn an_entry_sourced_from_two_claims_is_marked_merged() {
        let events = room();
        let mut entries = [
            json!({"id": "P1", "source": ["A-1", "#2"]}),
            json!({"id": "P2", "source": ["C-1", "#6"]}),
        ];
        let ids = mark_merged(&mut entries, &claims(&events), &spec(), &events);
        assert_eq!(ids, ["P1"]);
        assert_eq!(entries[0]["marks"], json!([MERGED]));
        assert!(entries[1].get("marks").is_none());
    }
}
