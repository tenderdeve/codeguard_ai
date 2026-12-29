//! Ledger entry history: where an entry's rank started, every change
//! proposed to it (who, in which phase, from what to what, with what
//! evidence and whether that evidence passed the verifiers), and where it
//! ended. Stored on each entry as `history` (a list of steps) and `marks`.

use hive_room::{Event, normalize_target, same_target};
use serde_json::{Map, Value, json};

use crate::ledger::{LedgerSpec, id_of};
use crate::playbook::{Rules, Select};
use crate::verify::Verifiers;

pub const HISTORY: &str = "history";
pub const MARKS: &str = "marks";
pub const CONCEDED_WITHOUT_EVIDENCE: &str = "conceded_without_evidence";
pub const SURVIVED_FALSIFICATION: &str = "survived_falsification";
pub const BROKEN: &str = "broken";
const EXCERPT: usize = 240;

fn excerpt(text: &str) -> String {
    text.trim().chars().take(EXCERPT).collect()
}

fn value(entry: &Value, spec: &LedgerSpec) -> Value {
    spec.rank_field
        .as_ref()
        .and_then(|f| entry.get(f))
        .cloned()
        .unwrap_or(Value::Null)
}

fn status(entry: &Value, spec: &LedgerSpec) -> Value {
    spec.status_field
        .as_ref()
        .and_then(|f| entry.get(f))
        .cloned()
        .unwrap_or(Value::Null)
}

fn rejected_status(status: &Value, spec: &LedgerSpec) -> bool {
    status
        .as_str()
        .is_some_and(|s| spec.reject_values.contains(&s.trim().to_lowercase()))
}

pub fn rank_index(spec: &LedgerSpec, value: &Value) -> Option<usize> {
    value.as_str().and_then(|v| spec.rank_of(v))
}

pub fn steps(entry: &Value) -> &[Value] {
    entry
        .get(HISTORY)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

pub fn marks(entry: &Value) -> Vec<String> {
    entry
        .get(MARKS)
        .and_then(Value::as_array)
        .map(|m| {
            m.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn initial(entry: &Value) -> Option<&Value> {
    steps(entry).iter().find(|s| s["event"] == "initial")
}

pub fn initial_value(entry: &Value) -> Value {
    initial(entry).map_or(Value::Null, |s| s["value"].clone())
}

fn initial_status(entry: &Value) -> Value {
    initial(entry)
        .and_then(|s| s.get("status"))
        .cloned()
        .unwrap_or(Value::Null)
}

pub fn is_rejected(entry: &Value, spec: &LedgerSpec) -> bool {
    rejected_status(&status(entry, spec), spec)
}

/// Ranked below its initial rank, or rejected although it did not start so.
pub fn is_lowered(entry: &Value, spec: &LedgerSpec) -> bool {
    let lower = match (
        rank_index(spec, &initial_value(entry)),
        rank_index(spec, &value(entry, spec)),
    ) {
        (Some(was), Some(now)) => now > was,
        _ => false,
    };
    lower || (is_rejected(entry, spec) && !rejected_status(&initial_status(entry), spec))
}

/// At least one objection, a rank other than the initial one, or a
/// rejection the entry did not start with (or the reverse).
pub fn is_disputed(entry: &Value, spec: &LedgerSpec) -> bool {
    steps(entry).iter().any(|s| s["event"] == "objection")
        || (initial(entry).is_some()
            && (value(entry, spec) != initial_value(entry)
                || is_rejected(entry, spec) != rejected_status(&initial_status(entry), spec)))
}

pub fn matches(entry: &Value, spec: &LedgerSpec, select: &Select) -> bool {
    let rank = value(entry, spec);
    let by_rank = rank.as_str().is_some_and(|r| {
        select
            .ranks
            .iter()
            .any(|w| w.eq_ignore_ascii_case(r.trim()))
    });
    let by_field = select.field.as_ref().is_some_and(|f| {
        entry.get(f).is_some_and(|v| {
            let text = v.as_str().map_or_else(|| v.to_string(), str::to_string);
            select
                .values
                .iter()
                .any(|w| w.eq_ignore_ascii_case(text.trim()))
        })
    });
    by_rank
        || by_field
        || (select.lowered && is_lowered(entry, spec))
        || (select.rejected && is_rejected(entry, spec))
        || (select.disputed && is_disputed(entry, spec))
}

pub fn push(entry: &mut Value, step: Value) {
    if let Some(map) = entry.as_object_mut() {
        let list = map
            .entry(HISTORY)
            .or_insert_with(|| Value::Array(Vec::new()));
        if !list.is_array() {
            *list = Value::Array(Vec::new());
        }
        if let Value::Array(items) = list {
            items.retain(|s| s["event"] != "final");
            items.push(step);
        }
    }
}

pub fn mark(entry: &mut Value, name: &str) {
    if let Some(map) = entry.as_object_mut() {
        let list = map.entry(MARKS).or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(items) = list
            && !items.iter().any(|m| m == name)
        {
            items.push(json!(name));
        }
    }
}

fn unmark(entry: &mut Value, name: &str) {
    if let Some(Value::Array(items)) = entry.get_mut(MARKS) {
        items.retain(|m| m != name);
    }
}

fn set(entry: &mut Value, spec: &LedgerSpec, rank: &Value, status: Option<&Value>) {
    let Some(map) = entry.as_object_mut() else {
        return;
    };
    if let Some(field) = &spec.rank_field
        && !rank.is_null()
    {
        map.insert(field.clone(), rank.clone());
    }
    if let (Some(field), Some(status)) = (&spec.status_field, status) {
        if status.is_null() {
            map.remove(field);
        } else {
            map.insert(field.clone(), status.clone());
        }
    }
}

/// Sets `rank`; a rejected entry gets its initial status back, or
/// `restored_status` when it started without a plain one.
fn restore(entry: &mut Value, spec: &LedgerSpec, rank: &Value) {
    let status = is_rejected(entry, spec).then(|| {
        let initial = initial_status(entry);
        if initial.is_null() || rejected_status(&initial, spec) {
            json!(if spec.restored_status.is_empty() {
                "restored"
            } else {
                spec.restored_status.as_str()
            })
        } else {
            initial
        }
    });
    set(entry, spec, rank, status.as_ref());
}

/// One rank lower than `value`, if there is one.
pub fn lower_one(spec: &LedgerSpec, value: &Value) -> Option<String> {
    let i = rank_index(spec, value)?;
    spec.rank_order.get(i + 1).cloned()
}

/// The labels an entry answers to: its id and its [`source_labels`].
fn keys(entry: &Value, spec: &LedgerSpec, events: &[Event]) -> Vec<String> {
    let mut out: Vec<String> = id_of(entry, spec).into_iter().collect();
    if let Some(field) = &spec.source_field {
        out.extend(source_labels(entry.get(field), events));
    }
    out
}

/// The labels a source value (one label or `#seq`, or a list of them)
/// names: each label and, for a `#N`, the target of the post at seq N.
pub fn source_labels(sources: Option<&Value>, events: &[Event]) -> Vec<String> {
    let items: Vec<Value> = match sources {
        Some(Value::Array(items)) => items.clone(),
        Some(Value::Null) | None => Vec::new(),
        Some(one) => vec![one.clone()],
    };
    let mut out = Vec::new();
    for item in items {
        let text = match &item {
            Value::Number(n) => format!("#{n}"),
            Value::String(s) => s.clone(),
            _ => continue,
        };
        let Some(key) = normalize_target(&text) else {
            continue;
        };
        if let Some(n) = key.strip_prefix('#').and_then(|n| n.parse::<usize>().ok())
            && let Some(target) = events.get(n.wrapping_sub(1)).and_then(|e| e.target.clone())
        {
            out.push(target);
        }
        out.push(key);
    }
    out
}

fn about(event: &Event, keys: &[String]) -> bool {
    event
        .target
        .as_deref()
        .is_some_and(|t| keys.iter().any(|k| same_target(k, t)))
}

/// Gives every entry its history: the initial rank (the author's first
/// room post on it with a `rank`, else the ledger's own), every objection
/// and concession on it, and the ledger's change. Under
/// `concession_needs_evidence`, an entry whose author conceded only to
/// unevidenced objections is marked and, if the ledger ranked it lower,
/// restored to its initial rank.
pub fn build(
    entries: &mut [Value],
    spec: &LedgerSpec,
    events: &[Event],
    ledger_seat: &str,
    phase: &str,
    rules: &Rules,
) {
    for entry in entries.iter_mut() {
        let keys = keys(entry, spec, events);
        let author = entry
            .get(&spec.author_field)
            .and_then(Value::as_str)
            .map(str::to_string);
        let listed = value(entry, spec);
        let listed_status = status(entry, spec);
        let claim = events.iter().find(|e| {
            e.kind == "post"
                && e.rank.is_some()
                && about(e, &keys)
                && author
                    .as_ref()
                    .is_none_or(|a| a.eq_ignore_ascii_case(&e.seat))
        });
        let mut first = Map::new();
        first.insert("event".into(), json!("initial"));
        match claim {
            Some(e) => {
                first.insert("by".into(), json!(e.seat));
                first.insert("phase".into(), json!(e.phase));
                first.insert("value".into(), json!(e.rank));
                first.insert("seq".into(), json!(e.seq));
                first.insert("source".into(), json!("room"));
            }
            None => {
                let stated = spec.rank_field.as_ref().and_then(|f| {
                    entry
                        .get(format!("initial_{f}"))
                        .filter(|v| rank_index(spec, v).is_some())
                        .cloned()
                });
                first.insert("by".into(), json!(author.as_deref().unwrap_or(ledger_seat)));
                first.insert("phase".into(), json!(phase));
                first.insert("value".into(), stated.clone().unwrap_or(listed.clone()));
                if !listed_status.is_null() && !rejected_status(&listed_status, spec) {
                    first.insert("status".into(), listed_status.clone());
                }
                let source = if stated.is_some() {
                    "ledger_stated"
                } else {
                    "ledger"
                };
                first.insert("source".into(), json!(source));
            }
        }
        let start = first["value"].clone();
        let start_status = first.get("status").cloned().unwrap_or(Value::Null);
        if let Some(map) = entry.as_object_mut() {
            map.insert(HISTORY.into(), json!([Value::Object(first)]));
            map.insert(MARKS.into(), json!([]));
        }
        let mut evidenced_objection = false;
        let mut objections = Vec::new();
        for e in events
            .iter()
            .filter(|e| e.kind == "object" && about(e, &keys))
        {
            let ok = e.evidence.as_ref().is_some_and(|v| v.ok);
            evidenced_objection |= ok;
            objections.push(e.seq);
            push(
                entry,
                json!({
                    "event": "objection", "by": e.seat, "phase": e.phase, "seq": e.seq,
                    "from": start, "to": e.rank, "evidence": excerpt(&e.body),
                    "evidence_ok": ok,
                    "cites": e.evidence.as_ref().map(|v| v.cites.clone()).unwrap_or_default(),
                    "notes": e.evidence.as_ref().map(|v| v.notes.clone()).unwrap_or_default(),
                    "pile_on": e.pile_on,
                }),
            );
        }
        let mut concessions = Vec::new();
        for e in events.iter().filter(|e| e.kind == "answer") {
            let Some(c) = &e.concession else { continue };
            let to: Vec<u64> =
                c.to.iter()
                    .copied()
                    .filter(|q| objections.contains(q))
                    .collect();
            if to.is_empty() {
                continue;
            }
            let evidenced = to.iter().any(|q| {
                events
                    .get(*q as usize - 1)
                    .is_some_and(|o| o.evidence.as_ref().is_some_and(|v| v.ok))
            });
            concessions.push(evidenced);
            push(
                entry,
                json!({"event": "concession", "by": e.seat, "phase": e.phase, "seq": e.seq,
                       "to": to, "evidenced": evidenced}),
            );
        }
        let changed = listed != start
            || rejected_status(&listed_status, spec) != rejected_status(&start_status, spec);
        if changed {
            let mut step = json!({"event": "ledger", "by": ledger_seat, "phase": phase,
                                  "from": start, "to": listed, "evidence_ok": evidenced_objection});
            if !listed_status.is_null() {
                step["status"] = listed_status.clone();
            }
            push(entry, step);
        }
        if rules.concession_needs_evidence
            && !concessions.is_empty()
            && concessions.iter().all(|e| !e)
        {
            mark(entry, CONCEDED_WITHOUT_EVIDENCE);
            if is_lowered(entry, spec) && !evidenced_objection {
                let from = value(entry, spec);
                restore(entry, spec, &start);
                push(
                    entry,
                    json!({"event": "restored", "by": "harness", "phase": phase, "from": from,
                           "to": start, "reason": CONCEDED_WITHOUT_EVIDENCE}),
                );
            }
        }
    }
}

/// Appends the `final` step (replacing an earlier one) to every entry.
pub fn finalize(entries: &mut [Value], spec: &LedgerSpec) {
    for entry in entries.iter_mut() {
        let mut step = json!({"event": "final", "value": value(entry, spec)});
        if spec.status_field.is_some() {
            step["status"] = status(entry, spec);
        }
        push(entry, step);
    }
}

/// The ledger as prompts see it: disputed entries keep their history
/// (without the `final` step), the rest lose it; empty `marks` are dropped.
pub fn view(entries: &[Value], spec: &LedgerSpec) -> Value {
    Value::Array(
        entries
            .iter()
            .map(|entry| {
                let disputed = is_disputed(entry, spec);
                let mut entry = entry.clone();
                if let Some(map) = entry.as_object_mut() {
                    if disputed {
                        if let Some(Value::Array(items)) = map.get_mut(HISTORY) {
                            items.retain(|s| s["event"] != "final");
                        }
                    } else {
                        map.remove(HISTORY);
                    }
                    if map
                        .get(MARKS)
                        .and_then(Value::as_array)
                        .is_some_and(Vec::is_empty)
                    {
                        map.remove(MARKS);
                    }
                }
                entry
            })
            .collect(),
    )
}

/// The entries without the harness's `history` and `marks`, as `{ledger}`
/// showed them before judging existed.
pub fn bare(entries: &[Value]) -> Value {
    Value::Array(
        entries
            .iter()
            .map(|e| {
                let mut e = e.clone();
                if let Some(map) = e.as_object_mut() {
                    map.remove(HISTORY);
                    map.remove(MARKS);
                }
                e
            })
            .collect(),
    )
}

/// What a ruling did to an entry.
#[derive(Debug, Clone)]
pub struct Applied {
    pub step: Value,
    pub applied: bool,
}

/// Applies one ruling (`{id, decision: keep|restore|other, rank, evidence}`)
/// by `by` to `entry`. `keep` changes nothing; `restore` returns the entry to
/// its initial rank (lifting a rejection) and needs evidence that passes the
/// verifiers, in the ruling or (`backing_ok`) in the appeal it answers;
/// `other` sets `rank` (one of the ledger's ranks) and needs passing
/// evidence in the ruling itself. A ruling that fails is recorded but not
/// applied. With `apply` off the ruling is advisory: recorded with what it
/// would do, the entry left as it is.
#[allow(clippy::too_many_arguments)]
pub fn apply_ruling(
    entry: &mut Value,
    spec: &LedgerSpec,
    ruling: &Value,
    by: &str,
    phase: &str,
    verifiers: &Verifiers,
    backing_ok: bool,
    apply: bool,
) -> Applied {
    let decision = ruling
        .get("decision")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let evidence = ruling
        .get("evidence")
        .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string))
        .unwrap_or_default();
    let verdict = verifiers.check(&evidence);
    let from = value(entry, spec);
    let (target, problem): (Value, Option<String>) = match decision.as_str() {
        "keep" => (from.clone(), None),
        "restore" => (
            initial_value(entry),
            (!verdict.ok && !backing_ok)
                .then(|| "restore needs evidence that passes the verifiers".to_string()),
        ),
        "other" => {
            let rank = ruling.get("rank").cloned().unwrap_or(Value::Null);
            if spec.rank_field.is_some() && rank_index(spec, &rank).is_none() {
                (rank.clone(), Some(format!("unknown rank {rank}")))
            } else if !verdict.ok {
                (
                    rank,
                    Some("a new rank needs evidence that passes the verifiers".into()),
                )
            } else {
                (rank, None)
            }
        }
        other => (
            from.clone(),
            Some(format!(
                "unknown decision {other:?}; use keep, restore or other"
            )),
        ),
    };
    let valid = problem.is_none();
    let applied = valid && apply;
    if applied && decision != "keep" {
        restore(entry, spec, &target);
    }
    let mut step = json!({
        "event": "ruling", "by": by, "phase": phase, "decision": decision,
        "from": from, "to": if valid { target } else { value(entry, spec) },
        "evidence": excerpt(&evidence), "evidence_ok": verdict.ok,
        "notes": verdict.notes, "applied": applied, "problem": problem,
    });
    if !apply {
        step["advisory"] = json!(true);
    }
    push(entry, step.clone());
    Applied { step, applied }
}

/// One seat's attempt to break an entry.
#[derive(Debug, Clone)]
pub struct Attempt {
    pub by: String,
    /// `broken`, `held` or `unclear` as the seat reported it.
    pub outcome: String,
    pub evidence: String,
    pub verdict: crate::verify::Verdict,
}

/// Records every attempt and settles the entry: `broken` when any attempt
/// broke it with evidence that passed the verifiers (an unverified break
/// counts as `unclear`), else `held` when any attempt held with at least
/// some evidence (a bare "held" is `unclear`; with `held_needs_check`, only
/// evidence that passed the verifiers), else `unclear`. A held entry
/// is marked `survived_falsification`; a broken one is marked `broken` and
/// then, by `on_broken`: `flag` leaves it there, `lower` moves it one rank
/// down (or to `broken.rank` when that is lower; it never raises), `set`
/// sets `broken.rank` and/or `broken.status` as given.
pub fn apply_falsify(
    entry: &mut Value,
    spec: &LedgerSpec,
    attempts: &[Attempt],
    phase: &str,
    on_broken: &str,
    broken: &Broken,
    held_needs_check: bool,
) -> &'static str {
    let mut result = "unclear";
    for a in attempts {
        let outcome = a.outcome.trim().to_lowercase();
        let counted = match outcome.as_str() {
            "broken" if a.verdict.ok => "broken",
            "held"
                if crate::verify::has_form(&a.evidence) && (a.verdict.ok || !held_needs_check) =>
            {
                "held"
            }
            _ => "unclear",
        };
        result = match (result, counted) {
            (_, "broken") | ("broken", _) => "broken",
            (_, "held") | ("held", _) => "held",
            _ => "unclear",
        };
        push(
            entry,
            json!({"event": "falsify", "by": a.by, "phase": phase, "outcome": outcome,
                   "counted": counted, "evidence": excerpt(&a.evidence),
                   "evidence_ok": a.verdict.ok, "notes": a.verdict.notes}),
        );
    }
    let from = value(entry, spec);
    let mut step = json!({"event": "falsified", "by": "harness", "phase": phase,
                          "outcome": result});
    match result {
        "broken" => {
            unmark(entry, SURVIVED_FALSIFICATION);
            mark(entry, BROKEN);
            let to = match on_broken {
                "lower" => {
                    let one = lower_one(spec, &from);
                    match (&broken.rank, rank_index(spec, &from)) {
                        (Some(r), Some(now)) if spec.rank_of(r).is_some_and(|i| i > now) => {
                            Some(r.clone())
                        }
                        _ => one,
                    }
                }
                "set" => broken.rank.clone(),
                _ => None,
            };
            if let Some(to) = &to {
                set(entry, spec, &json!(to), None);
                step["from"] = from;
                step["to"] = json!(to);
            }
            if on_broken == "set"
                && let Some(status) = &broken.status
            {
                set(entry, spec, &Value::Null, Some(&json!(status)));
                step["status"] = json!(status);
            }
        }
        "held" => mark(entry, SURVIVED_FALSIFICATION),
        _ => {}
    }
    push(entry, step);
    result
}

/// What `on_broken` sets on a broken entry.
#[derive(Debug, Clone, Default)]
pub struct Broken {
    pub rank: Option<String>,
    pub status: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use hive_room::{Concession, Evidence};

    fn spec() -> LedgerSpec {
        LedgerSpec {
            key: "items".into(),
            id_field: "id".into(),
            rank_field: Some("rank".into()),
            rank_order: vec!["high".into(), "medium".into(), "low".into()],
            source_field: Some("source".into()),
            status_field: Some("status".into()),
            reject_values: vec!["dropped".into()],
            author_field: "author".into(),
            ..LedgerSpec::default()
        }
    }

    fn ev(seq: u64, seat: &str, kind: &str, target: &str, rank: Option<&str>) -> Event {
        Event {
            seq,
            seat: seat.into(),
            kind: kind.into(),
            body: format!("{kind} by {seat}"),
            at: 0.0,
            to: vec!["a".into()],
            re: vec![],
            phase: Some("talk".into()),
            target: Some(target.into()),
            rank: rank.map(str::to_string),
            concede: false,
            evidence: None,
            pile_on: None,
            concession: None,
        }
    }

    fn room(evidenced: bool) -> Vec<Event> {
        let mut obj = ev(2, "b", "object", "A-1", Some("low"));
        obj.evidence = Some(Evidence {
            ok: evidenced,
            ..Default::default()
        });
        let mut pile = ev(3, "c", "object", "A-1", Some("low"));
        pile.pile_on = Some("no new evidence".into());
        pile.evidence = Some(Evidence {
            ok: evidenced,
            ..Default::default()
        });
        let mut answer = ev(4, "a", "answer", "", None);
        answer.target = None;
        answer.concede = true;
        answer.concession = Some(Concession {
            to: vec![2, 3],
            evidenced,
        });
        vec![ev(1, "a", "post", "A-1", Some("high")), obj, pile, answer]
    }

    fn entry() -> Value {
        json!({"id": "P1", "author": "a", "rank": "low", "source": ["A-1"]})
    }

    #[test]
    fn history_records_the_claim_objections_concession_and_ledger_change() {
        let mut entries = vec![entry()];
        build(
            &mut entries,
            &spec(),
            &room(true),
            "host",
            "list",
            &Rules::default(),
        );
        let kinds: Vec<&str> = steps(&entries[0])
            .iter()
            .map(|s| s["event"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            ["initial", "objection", "objection", "concession", "ledger"]
        );
        let h = steps(&entries[0]);
        assert_eq!(h[0]["value"], "high");
        assert_eq!(h[0]["by"], "a");
        assert_eq!(h[0]["phase"], "talk");
        assert_eq!(h[1]["to"], "low");
        assert_eq!(h[1]["evidence_ok"], true);
        assert_eq!(h[2]["pile_on"], "no new evidence");
        assert_eq!(h[3]["evidenced"], true);
        assert_eq!(
            h[4],
            json!({"event": "ledger", "by": "host", "phase": "list",
                                "from": "high", "to": "low", "evidence_ok": true})
        );
        assert_eq!(entries[0]["rank"], "low");
        assert!(is_lowered(&entries[0], &spec()));
        assert!(is_disputed(&entries[0], &spec()));
        finalize(&mut entries, &spec());
        finalize(&mut entries, &spec());
        let h = steps(&entries[0]);
        assert_eq!(
            h.last().unwrap(),
            &json!({"event": "final", "value": "low", "status": null})
        );
        assert_eq!(h.iter().filter(|s| s["event"] == "final").count(), 1);
    }

    #[test]
    fn a_concession_to_unevidenced_objections_keeps_the_original_rank() {
        let rules = Rules {
            concession_needs_evidence: true,
            ..Rules::default()
        };
        let mut entries = vec![entry()];
        build(&mut entries, &spec(), &room(false), "host", "list", &rules);
        assert_eq!(entries[0]["rank"], "high");
        assert_eq!(marks(&entries[0]), [CONCEDED_WITHOUT_EVIDENCE]);
        let last = steps(&entries[0]).last().unwrap().clone();
        assert_eq!(last["event"], "restored");
        assert_eq!(last["from"], "low");
        assert_eq!(last["to"], "high");

        let mut evidenced = vec![entry()];
        build(&mut evidenced, &spec(), &room(true), "host", "list", &rules);
        assert_eq!(
            evidenced[0]["rank"], "low",
            "an evidenced concession stands"
        );
        assert!(marks(&evidenced[0]).is_empty());
    }

    #[test]
    fn a_rejection_after_an_unevidenced_concession_is_lifted() {
        let rules = Rules {
            concession_needs_evidence: true,
            ..Rules::default()
        };
        let mut entries = vec![json!({"id": "P1", "author": "a", "rank": "high",
                                      "status": "dropped", "source": "#1"})];
        build(&mut entries, &spec(), &room(false), "host", "list", &rules);
        assert_eq!(
            entries[0]["status"], "restored",
            "a lifted rejection gets a plain status"
        );
        assert!(!is_rejected(&entries[0], &spec()));
    }

    #[test]
    fn without_a_room_claim_the_ledger_value_is_the_start() {
        let mut entries = vec![json!({"id": "P9", "author": "z", "rank": "medium"})];
        build(
            &mut entries,
            &spec(),
            &room(true),
            "host",
            "list",
            &Rules::default(),
        );
        let h = steps(&entries[0]);
        assert_eq!(h.len(), 1);
        assert_eq!(h[0]["source"], "ledger");
        assert_eq!(h[0]["by"], "z");
        assert!(!is_disputed(&entries[0], &spec()));
        let v = view(&entries, &spec());
        assert_eq!(v, json!([{"id": "P9", "author": "z", "rank": "medium"}]));
    }

    #[test]
    fn a_ledger_rejection_is_a_change_not_the_initial_status() {
        let mut entries =
            vec![json!({"id": "P7", "author": "z", "rank": "low", "status": "Dropped"})];
        build(
            &mut entries,
            &spec(),
            &[],
            "host",
            "list",
            &Rules::default(),
        );
        let h = steps(&entries[0]);
        assert!(h[0].get("status").is_none(), "{h:?}");
        assert_eq!(h[1]["event"], "ledger");
        assert_eq!(h[1]["status"], "Dropped");
        assert!(is_rejected(&entries[0], &spec()));
        assert!(is_lowered(&entries[0], &spec()));
        assert!(is_disputed(&entries[0], &spec()));
    }

    #[test]
    fn a_plain_status_on_a_claimed_entry_is_not_a_dispute() {
        let events = vec![ev(1, "a", "post", "A-1", Some("high"))];
        let mut entries = vec![json!({"id": "P1", "author": "a", "rank": "high",
                                      "status": "open", "source": "A-1"})];
        build(
            &mut entries,
            &spec(),
            &events,
            "host",
            "list",
            &Rules::default(),
        );
        assert_eq!(steps(&entries[0]).len(), 1, "{:?}", steps(&entries[0]));
        assert!(!is_disputed(&entries[0], &spec()));
    }

    fn rules_on() -> Rules {
        Rules {
            concession_needs_evidence: true,
            ..Rules::default()
        }
    }

    #[test]
    fn a_verified_objection_keeps_the_demotion_even_after_a_bare_concession() {
        let mut verified = ev(5, "d", "object", "A-1", Some("low"));
        verified.evidence = Some(Evidence {
            ok: true,
            ..Default::default()
        });
        let mut events = room(false);
        events.push(verified);
        let mut entries = vec![entry()];
        build(&mut entries, &spec(), &events, "host", "list", &rules_on());
        assert_eq!(entries[0]["rank"], "low");
        assert!(!steps(&entries[0]).iter().any(|s| s["event"] == "restored"));
    }

    #[test]
    fn a_piled_but_verified_objection_makes_a_concession_evidenced() {
        let mut events = room(false);
        events[2].evidence = Some(Evidence {
            ok: true,
            ..Default::default()
        });
        let mut entries = vec![entry()];
        build(&mut entries, &spec(), &events, "host", "list", &rules_on());
        let c = steps(&entries[0])
            .iter()
            .find(|s| s["event"] == "concession")
            .unwrap()
            .clone();
        assert_eq!(c["evidenced"], true);
        assert_eq!(entries[0]["rank"], "low");
    }

    #[test]
    fn the_author_matches_its_seat_in_any_case() {
        let mut entries = vec![json!({"id": "P1", "author": "A", "rank": "low", "source": "A-1"})];
        build(
            &mut entries,
            &spec(),
            &room(true),
            "host",
            "list",
            &Rules::default(),
        );
        assert_eq!(steps(&entries[0])[0]["source"], "room");
        assert_eq!(steps(&entries[0])[0]["value"], "high");
    }

    #[test]
    fn harness_marks_are_never_taken_from_the_ledger_seat() {
        let mut entries =
            vec![json!({"id": "P1", "rank": "low", "marks": ["survived_falsification"]})];
        build(
            &mut entries,
            &spec(),
            &[],
            "host",
            "list",
            &Rules::default(),
        );
        assert_eq!(entries[0]["marks"], json!([]));
    }

    #[test]
    fn a_stated_initial_rank_is_used_only_without_a_room_claim() {
        let mut entries = vec![
            json!({"id": "P1", "author": "z", "rank": "low", "initial_rank": "high"}),
            json!({"id": "P2", "author": "z", "rank": "low", "initial_rank": "huge"}),
            json!({"id": "P3", "author": "a", "rank": "low", "initial_rank": "medium", "source": "A-1"}),
        ];
        build(
            &mut entries,
            &spec(),
            &room(true),
            "host",
            "list",
            &Rules::default(),
        );
        let first = |i: usize| steps(&entries[i])[0].clone();
        assert_eq!(
            (first(0)["value"].as_str(), first(0)["source"].as_str()),
            (Some("high"), Some("ledger_stated"))
        );
        assert!(is_lowered(&entries[0], &spec()));
        assert_eq!(
            (first(1)["value"].as_str(), first(1)["source"].as_str()),
            (Some("low"), Some("ledger")),
            "not a known rank"
        );
        assert_eq!(
            (first(2)["value"].as_str(), first(2)["source"].as_str()),
            (Some("high"), Some("room"))
        );
    }

    #[test]
    fn a_held_result_without_evidence_is_unclear() {
        let mut e = json!({"id": "P1", "rank": "high"});
        let bare = Attempt {
            by: "b".into(),
            outcome: "held".into(),
            evidence: String::new(),
            verdict: Evidence::default(),
        };
        assert_eq!(
            apply_falsify(
                &mut e,
                &spec(),
                &[bare],
                "f",
                "flag",
                &Broken::default(),
                false
            ),
            "unclear"
        );
        assert!(marks(&e).is_empty());
    }

    #[test]
    fn select_matches_any_criterion() {
        let mut entries = vec![
            entry(),
            json!({"id": "P2", "rank": "high", "state": "clear"}),
        ];
        build(
            &mut entries,
            &spec(),
            &room(true),
            "host",
            "list",
            &Rules::default(),
        );
        let pick = |s: Select| -> Vec<String> {
            entries
                .iter()
                .filter(|e| matches(e, &spec(), &s))
                .map(|e| e["id"].as_str().unwrap().to_string())
                .collect()
        };
        let ranks = Select {
            ranks: vec!["HIGH".into()],
            ..Default::default()
        };
        assert_eq!(pick(ranks), ["P2"]);
        let field = Select {
            field: Some("state".into()),
            values: vec!["clear".into()],
            ..Default::default()
        };
        assert_eq!(pick(field), ["P2"]);
        let lowered = Select {
            lowered: true,
            ..Default::default()
        };
        assert_eq!(pick(lowered), ["P1"]);
    }

    #[test]
    fn rulings_keep_restore_or_set_a_rank_only_with_evidence() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("a.txt"),
            "one\ntwo\nthe measured value is 7\n",
        )
        .unwrap();
        let v = Verifiers {
            names: vec!["form".into(), "quote_exists".into()],
            workspace: Some(dir.path().to_path_buf()),
            ..Verifiers::default()
        };
        let mut entries = vec![entry()];
        build(
            &mut entries,
            &spec(),
            &room(true),
            "host",
            "list",
            &Rules::default(),
        );
        let e = &mut entries[0];
        let keep = apply_ruling(
            e,
            &spec(),
            &json!({"id": "P1", "decision": "keep"}),
            "j",
            "ap",
            &v,
            false,
            true,
        );
        assert!(keep.applied);
        assert_eq!(e["rank"], "low");
        let weak = apply_ruling(
            e,
            &spec(),
            &json!({"decision": "restore", "evidence": "trust me"}),
            "j",
            "ap",
            &v,
            false,
            true,
        );
        assert!(!weak.applied);
        assert_eq!(e["rank"], "low");
        let backed = apply_ruling(
            e,
            &spec(),
            &json!({"decision": "restore"}),
            "j",
            "ap",
            &v,
            true,
            true,
        );
        assert!(
            backed.applied,
            "the appeal's verified evidence backs a restore"
        );
        assert_eq!(e["rank"], "high");
        let fake = apply_ruling(
            e,
            &spec(),
            &json!({"decision": "other", "rank": "medium",
            "evidence": "a.txt:3 `the measured value is 9`"}),
            "j",
            "ap",
            &v,
            true,
            true,
        );
        assert!(!fake.applied, "an invented quote does not move the rank");
        let real = apply_ruling(
            e,
            &spec(),
            &json!({"decision": "other", "rank": "medium",
            "evidence": "a.txt:3 `the measured value is 7`"}),
            "j",
            "ap",
            &v,
            false,
            true,
        );
        assert!(real.applied);
        assert_eq!(e["rank"], "medium");
        let bad = apply_ruling(
            e,
            &spec(),
            &json!({"decision": "other", "rank": "huge",
            "evidence": "a.txt:3 `the measured value is 7`"}),
            "j",
            "ap",
            &v,
            false,
            true,
        );
        assert_eq!(bad.step["problem"], "unknown rank \"huge\"");
        let rulings = steps(e).iter().filter(|s| s["event"] == "ruling").count();
        assert_eq!(rulings, 6);
    }

    fn attempt(by: &str, outcome: &str, ok: bool) -> Attempt {
        Attempt {
            by: by.into(),
            outcome: outcome.into(),
            evidence: "`checked every caller`".into(),
            verdict: Evidence {
                ok,
                ..Default::default()
            },
        }
    }

    #[test]
    fn a_hold_needs_checked_evidence_when_asked() {
        let settle = |ok: bool, held_needs_check: bool| {
            let mut e = json!({"id": "P1", "rank": "high"});
            let held = [attempt("b", "held", ok)];
            apply_falsify(
                &mut e,
                &spec(),
                &held,
                "f",
                "flag",
                &Broken::default(),
                held_needs_check,
            )
        };
        assert_eq!(settle(false, false), "held");
        assert_eq!(settle(false, true), "unclear");
        assert_eq!(settle(true, true), "held");
    }

    #[test]
    fn falsify_needs_a_verified_break_and_marks_what_held() {
        let mut held = json!({"id": "P1", "rank": "high"});
        let r = apply_falsify(
            &mut held,
            &spec(),
            &[attempt("b", "held", true), attempt("c", "broken", false)],
            "f",
            "lower",
            &Broken::default(),
            false,
        );
        assert_eq!(r, "held", "an unverified break does not count");
        assert_eq!(marks(&held), [SURVIVED_FALSIFICATION]);
        assert_eq!(held["rank"], "high");
        assert_eq!(steps(&held)[1]["counted"], "unclear");

        let r = apply_falsify(
            &mut held,
            &spec(),
            &[attempt("c", "BROKEN", true)],
            "f2",
            "lower",
            &Broken::default(),
            false,
        );
        assert_eq!(r, "broken");
        assert_eq!(
            marks(&held),
            [BROKEN],
            "a later break removes the survived mark"
        );
        assert_eq!(held["rank"], "medium");
        let last = steps(&held).last().unwrap();
        assert_eq!(
            (last["from"].as_str(), last["to"].as_str()),
            (Some("high"), Some("medium"))
        );

        let mut flagged = json!({"id": "P2", "rank": "high"});
        apply_falsify(
            &mut flagged,
            &spec(),
            &[attempt("c", "broken", true)],
            "f",
            "flag",
            &Broken::default(),
            false,
        );
        assert_eq!(flagged["rank"], "high");
        assert_eq!(marks(&flagged), [BROKEN]);
        let mut pinned = json!({"id": "P3", "rank": "high"});
        apply_falsify(
            &mut pinned,
            &spec(),
            &[attempt("c", "broken", true)],
            "f",
            "lower",
            &Broken {
                rank: Some("low".into()),
                status: None,
            },
            false,
        );
        assert_eq!(pinned["rank"], "low");
        let mut not_up = json!({"id": "P5", "rank": "medium"});
        let up = Broken {
            rank: Some("high".into()),
            status: Some("reopened".into()),
        };
        apply_falsify(
            &mut not_up,
            &spec(),
            &[attempt("c", "broken", true)],
            "f",
            "lower",
            &up,
            false,
        );
        assert_eq!(
            not_up["rank"], "low",
            "lower never raises: one step down instead"
        );
        let mut set = json!({"id": "P6", "rank": "medium"});
        apply_falsify(
            &mut set,
            &spec(),
            &[attempt("c", "broken", true)],
            "f",
            "set",
            &up,
            false,
        );
        assert_eq!(
            (set["rank"].as_str(), set["status"].as_str()),
            (Some("high"), Some("reopened"))
        );
        let mut vague = json!({"id": "P4", "rank": "high"});
        assert_eq!(
            apply_falsify(
                &mut vague,
                &spec(),
                &[attempt("c", "maybe", true)],
                "f",
                "flag",
                &Broken::default(),
                false
            ),
            "unclear"
        );
        assert!(marks(&vague).is_empty());
    }
}
