use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const MAX_BODY: usize = 12_000;
/// Well under Claude Code's MCP output cap (~25k tokens).
pub const PAGE_CHARS: usize = 40_000;
/// Kinds a seat may post through `room_post`.
pub const POST_KINDS: &[&str] = &["post", "object", "support", "answer", "pass"];
/// Kinds every seat sees, even during the blind round.
pub const PUBLIC_KINDS: &[&str] = &["system", "brief", "host"];
const EVENT_OVERHEAD: usize = 120;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub seq: u64,
    pub seat: String,
    pub kind: String,
    pub body: String,
    pub at: f64,
    #[serde(default)]
    pub to: Vec<String>,
    /// Seqs of the objections an `answer`/`pass` responds to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub re: Vec<u64>,
    /// The phase the event was posted in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    /// The item a post or objection is about: a label, or `#N` for the
    /// item posted at seq N (resolved to that post's own target).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// The rank or value the post claims (post) or proposes (object).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rank: Option<String>,
    /// An `answer` that gives in to the objections it responds to.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub concede: bool,
    /// What the room's evidence check made of an objection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<Evidence>,
    /// Why an objection was marked as piling on; such objections stay in
    /// the room but are never pending. Whether a concession is evidenced
    /// depends only on the evidence of what it concedes to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pile_on: Option<String>,
    /// For a conceding answer: the objections conceded to and whether any
    /// of them carried verified evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concession: Option<Concession>,
}

/// The result of checking the evidence in a text.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Evidence {
    pub ok: bool,
    /// Normalised citations (`path:N`, `#N`, quotes).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cites: Vec<String>,
    /// Why a check failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Concession {
    pub to: Vec<u64>,
    pub evidenced: bool,
}

pub type EvidenceCheck = Arc<dyn Fn(&str) -> Evidence + Send + Sync>;

/// Rewrites a room row before it is written to the log.
pub type Redactor = Arc<dyn Fn(&mut serde_json::Value) + Send + Sync>;

/// Discussion rules the room enforces on objections.
#[derive(Clone, Default)]
pub struct Rules {
    /// Mark later objections to the same target that bring no new verified
    /// evidence as `pile_on`.
    pub pile_on: bool,
    /// Objections one seat may make to one target before the rest are
    /// marked `pile_on`.
    pub max_objections_per_target: Option<usize>,
    /// Checks the evidence in every objection.
    pub check: Option<EvidenceCheck>,
    /// Refuse objections that name no target (also implied by `pile_on`
    /// and a cap).
    pub require_target: bool,
}

/// Optional fields of a post.
#[derive(Debug, Clone, Default)]
pub struct PostExtra {
    pub target: Option<String>,
    pub rank: Option<String>,
    pub concede: bool,
}

/// `#N` for a seq (`12`, `#12`, `seq 12`), else the trimmed text.
pub fn normalize_target(text: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    let digits = t
        .strip_prefix('#')
        .or_else(|| {
            t.get(..3)
                .filter(|p| p.eq_ignore_ascii_case("seq"))
                .map(|_| t[3..].trim_start_matches([' ', '=']))
        })
        .unwrap_or(t)
        .trim();
    if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
        return Some(format!("#{}", digits.trim_start_matches('0')));
    }
    Some(t.to_string())
}

pub fn same_target(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Open,
    Blind,
}

struct Inner {
    events: Vec<Event>,
    phase: Phase,
    blind_seats: BTreeSet<String>,
    /// Last seq before the current blind round started.
    blind_start: u64,
    auto_open: bool,
    tokens: HashMap<String, String>,
    log: Box<dyn Write + Send>,
    redact: Option<Redactor>,
    phase_label: Option<String>,
}

/// A shared, append-only room. Every read and write takes the one lock, so a
/// reader never sees a half-applied post and seqs hit disk in order.
pub struct Room {
    log_path: PathBuf,
    inner: Mutex<Inner>,
    rules: Mutex<Rules>,
}

impl Room {
    pub fn new(log_path: impl AsRef<Path>) -> io::Result<Self> {
        let log_path = log_path.as_ref().to_path_buf();
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)?;
        Ok(Self::with_log(log_path, Box::new(log)))
    }

    /// A room holding `events` (seqs 1..=n in order), written to a fresh
    /// log at `log_path` that replaces any file there.
    pub fn restore(log_path: impl AsRef<Path>, events: Vec<Event>) -> io::Result<Self> {
        if let Some((i, e)) = events
            .iter()
            .enumerate()
            .find(|(i, e)| e.seq != *i as u64 + 1)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("event {i} has seq {}, expected {}", e.seq, i + 1),
            ));
        }
        let log_path = log_path.as_ref().to_path_buf();
        let mut log = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&log_path)?;
        for event in &events {
            let mut line = serde_json::to_string(event).map_err(io::Error::other)?;
            line.push('\n');
            log.write_all(line.as_bytes())?;
        }
        let room = Self::with_log(log_path, Box::new(log));
        room.lock().events = events;
        Ok(room)
    }

    fn with_log(log_path: PathBuf, log: Box<dyn Write + Send>) -> Self {
        Self {
            log_path,
            inner: Mutex::new(Inner {
                events: Vec::new(),
                phase: Phase::Open,
                blind_seats: BTreeSet::new(),
                blind_start: 0,
                auto_open: true,
                tokens: HashMap::new(),
                log,
                redact: None,
                phase_label: None,
            }),
            rules: Mutex::new(Rules::default()),
        }
    }

    /// Replaces the discussion rules.
    pub fn set_rules(&self, rules: Rules) {
        *self.rules.lock().unwrap_or_else(|e| e.into_inner()) = rules;
    }

    /// Every later row is passed through `redact` on its way to the log;
    /// readers still get the event as posted.
    pub fn set_redactor(&self, redact: Redactor) {
        self.lock().redact = Some(redact);
    }

    /// Tags every later event with `phase`.
    pub fn set_phase(&self, phase: Option<&str>) {
        self.lock().phase_label = phase.map(str::to_string);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn log_path(&self) -> &Path {
        &self.log_path
    }

    /// Registers a seat and returns its bearer token.
    pub fn add_seat(&self, seat: &str) -> String {
        let bytes: [u8; 24] = rand::random();
        let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        self.lock().tokens.insert(token.clone(), seat.to_string());
        token
    }

    pub fn seat_for(&self, token: &str) -> Option<String> {
        self.lock().tokens.get(token).cloned()
    }

    /// Appends an event as `seat`. `to` is narrowed to known seats other than
    /// the author; `re` to earlier seqs.
    pub fn append(
        &self,
        seat: &str,
        kind: &str,
        body: &str,
        to: &[String],
        re: &[u64],
    ) -> io::Result<Event> {
        self.append_with(seat, kind, body, to, re, &PostExtra::default())
    }

    /// [`Room::append`] with a target, a rank and a concession flag. An
    /// objection is checked for evidence and, under the room's [`Rules`],
    /// marked `pile_on`; a conceding answer records what it concedes to.
    pub fn append_with(
        &self,
        seat: &str,
        kind: &str,
        body: &str,
        to: &[String],
        re: &[u64],
        extra: &PostExtra,
    ) -> io::Result<Event> {
        let rules = self.rules.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let evidence = match (&rules.check, kind) {
            (Some(check), "object") => Some(check(body)),
            _ => None,
        };
        let mut inner = self.lock();
        let known: BTreeSet<&String> = inner.tokens.values().collect();
        let mut targets: Vec<String> = Vec::new();
        for t in to {
            if known.contains(t) && t != seat && !targets.contains(t) {
                targets.push(t.clone());
            }
        }
        let seq = inner.events.len() as u64 + 1;
        let mut refs: Vec<u64> = re.iter().copied().filter(|&q| q > 0 && q < seq).collect();
        refs.sort_unstable();
        refs.dedup();
        let target = inner.resolve_target(
            extra
                .target
                .as_deref()
                .and_then(normalize_target)
                .or_else(|| {
                    (kind == "object")
                        .then(|| refs.first().map(|q| format!("#{q}")))
                        .flatten()
                }),
            seq,
        );
        if kind == "object"
            && target.is_none()
            && (rules.pile_on || rules.max_objections_per_target.is_some() || rules.require_target)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "an objection needs `target`: the label of the item it objects to, or #<seq> \
                 of the post that made it (or set `re` to that seq)",
            ));
        }
        let pile_on = match (&target, kind) {
            (Some(t), "object") => inner.pile_on(seat, t, evidence.as_ref(), &rules),
            _ => None,
        };
        let concession = (kind == "answer" && extra.concede).then(|| {
            let to_seqs = inner.conceded(seat, &targets, &refs);
            let evidenced = to_seqs.iter().any(|q| {
                inner
                    .events
                    .get(*q as usize - 1)
                    .is_some_and(|e| e.evidence.as_ref().is_some_and(|v| v.ok))
            });
            Concession {
                to: to_seqs,
                evidenced,
            }
        });
        let event = Event {
            seq,
            seat: seat.to_string(),
            kind: kind.to_string(),
            body: body.chars().take(MAX_BODY).collect(),
            at: now(),
            to: targets,
            re: refs,
            phase: inner.phase_label.clone(),
            target,
            rank: extra
                .rank
                .as_deref()
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .map(str::to_string),
            concede: kind == "answer" && extra.concede,
            evidence,
            pile_on,
            concession,
        };
        inner.push(event.clone())?;
        if inner.phase == Phase::Blind && inner.auto_open && inner.blind_done() {
            inner.phase = Phase::Open;
            let notice = "Blind round complete: every blind seat has posted. The room is open.";
            if let Err(err) = inner.system(notice) {
                eprintln!("hive-room: post seq {seq} stored but the open notice failed: {err}");
            }
        }
        Ok(event)
    }

    pub fn start_blind(&self, seats: &BTreeSet<String>, auto_open: bool) -> io::Result<()> {
        let mut inner = self.lock();
        inner.blind_seats = seats.clone();
        inner.blind_start = inner.events.len() as u64;
        inner.auto_open = auto_open;
        inner.phase = Phase::Blind;
        let names: Vec<&str> = seats.iter().map(String::as_str).collect();
        inner.system(&format!("Blind round started for: {}.", names.join(", ")))
    }

    pub fn reveal(&self) -> io::Result<()> {
        let mut inner = self.lock();
        if inner.phase == Phase::Blind {
            inner.phase = Phase::Open;
            inner.system("Blind round complete. The room is open.")?;
        }
        Ok(())
    }

    pub fn phase(&self) -> Phase {
        self.lock().phase
    }

    pub fn events(&self) -> Vec<Event> {
        self.lock().events.clone()
    }

    pub fn len(&self) -> usize {
        self.lock().events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn posted_seats(&self) -> BTreeSet<String> {
        self.lock().posted_seats()
    }

    /// Events after `since` that `seat` may see.
    pub fn visible(&self, seat: &str, since: u64) -> Vec<Event> {
        self.lock().visible(seat, since).cloned().collect()
    }

    /// Seat -> seqs of objections addressed to it that it has not answered.
    ///
    /// An `answer`/`pass` clears only what it responds to: the seqs in its
    /// `re`, or, when `re` is empty, the objections from the seats in its
    /// `to`. A bare pass clears nothing.
    pub fn pending_objections(&self) -> BTreeMap<String, Vec<u64>> {
        let inner = self.lock();
        open_objections(&inner.events, false)
            .into_iter()
            .map(|(seat, list)| (seat, list.into_iter().map(|(seq, _)| seq).collect()))
            .collect()
    }

    /// How much seats engaged with each other: addressed posts by kind.
    pub fn interaction(&self) -> BTreeMap<String, usize> {
        let mut counts = BTreeMap::new();
        for e in self.lock().events.iter().filter(|e| !e.to.is_empty()) {
            *counts.entry(e.kind.clone()).or_default() += 1;
        }
        counts
    }

    /// The `room_read` tool: one page of events after `since`, ending in
    /// `MORE ... since=<seq>` or `END of room.`
    pub fn read_page(&self, seat: &str, since: u64) -> String {
        let inner = self.lock();
        let events: Vec<&Event> = inner.visible(seat, since).collect();
        let mut size = 0;
        let mut page = Vec::new();
        for e in &events {
            let cost = e.body.chars().count() + EVENT_OVERHEAD;
            if !page.is_empty() && size + cost > PAGE_CHARS {
                break;
            }
            page.push(*e);
            size += cost;
        }
        let mut text = render(&page);
        match page.last() {
            Some(last) if page.len() < events.len() => text.push_str(&format!(
                "\n\nMORE: {} more events. Call room_read with since={} to continue.",
                events.len() - page.len(),
                last.seq
            )),
            _ => text.push_str("\n\nEND of room."),
        }
        if inner.is_blind_for(seat) {
            text.push_str(
                "\n\n(blind round: other seats' posts stay hidden until all have posted)",
            );
        }
        text
    }

    /// The `room_index` tool: one line per visible event after `since`, paged
    /// like [`Room::read_page`].
    pub fn index(&self, seat: &str, since: u64) -> String {
        let inner = self.lock();
        let lines: Vec<(u64, String)> = inner
            .visible(seat, since)
            .map(|e| {
                let first: String = e
                    .body
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .unwrap_or("")
                    .chars()
                    .take(140)
                    .collect();
                let to = if e.to.is_empty() {
                    String::new()
                } else {
                    format!(" -> {}", e.to.join(","))
                };
                let line = format!(
                    "seq {} {}/{}{} ({} chars): {}",
                    e.seq,
                    e.seat,
                    e.kind,
                    to,
                    e.body.chars().count(),
                    first
                );
                (e.seq, line)
            })
            .collect();
        if lines.is_empty() {
            return "(empty room)".into();
        }
        let mut size = 0;
        let mut page = Vec::new();
        for (seq, line) in &lines {
            let cost = line.chars().count() + 1;
            if !page.is_empty() && size + cost > PAGE_CHARS {
                break;
            }
            page.push((*seq, line.as_str()));
            size += cost;
        }
        let mut text = page
            .iter()
            .map(|(_, line)| *line)
            .collect::<Vec<_>>()
            .join("\n");
        if let Some((last, _)) = page.last().filter(|_| page.len() < lines.len()) {
            text.push_str(&format!(
                "\n\nMORE: {} more events. Call room_index with since={last} to continue.",
                lines.len() - page.len()
            ));
        }
        text
    }
}

/// Seat -> unanswered objections addressed to it as `(seq, author)`;
/// objections marked `pile_on` only when `with_pile_on`.
fn open_objections(events: &[Event], with_pile_on: bool) -> BTreeMap<String, Vec<(u64, String)>> {
    let mut open: BTreeMap<String, Vec<(u64, String)>> = BTreeMap::new();
    for e in events {
        match e.kind.as_str() {
            "object" if with_pile_on || e.pile_on.is_none() => {
                for target in &e.to {
                    open.entry(target.clone())
                        .or_default()
                        .push((e.seq, e.seat.clone()));
                }
            }
            "answer" | "pass" => {
                if let Some(list) = open.get_mut(&e.seat) {
                    if !e.re.is_empty() {
                        list.retain(|(seq, _)| !e.re.contains(seq));
                    } else {
                        list.retain(|(_, author)| !e.to.contains(author));
                    }
                }
            }
            _ => {}
        }
    }
    open.retain(|_, list| !list.is_empty());
    open
}

impl Inner {
    /// `#N` becomes the target of the post at seq N when it has one.
    fn resolve_target(&self, target: Option<String>, seq: u64) -> Option<String> {
        let target = target?;
        let Some(n) = target.strip_prefix('#').and_then(|n| n.parse::<u64>().ok()) else {
            return Some(target);
        };
        match self.events.get((n as usize).wrapping_sub(1)) {
            Some(e) if n < seq => Some(e.target.clone().unwrap_or(target)),
            _ => Some(target),
        }
    }

    /// Why an objection by `seat` to `target` piles on, if it does.
    fn pile_on(
        &self,
        seat: &str,
        target: &str,
        evidence: Option<&Evidence>,
        rules: &Rules,
    ) -> Option<String> {
        let counted: Vec<&Event> = self
            .events
            .iter()
            .filter(|e| {
                e.kind == "object"
                    && e.pile_on.is_none()
                    && e.target.as_deref().is_some_and(|t| same_target(t, target))
            })
            .collect();
        let earlier: BTreeSet<&String> = counted
            .iter()
            .filter_map(|e| e.evidence.as_ref())
            .flat_map(|e| &e.cites)
            .collect();
        let fresh = evidence.is_some_and(|e| {
            e.ok && e
                .cites
                .iter()
                .any(|c| !c.starts_with('#') && !earlier.contains(c))
        });
        if fresh {
            return None;
        }
        let mine = counted.iter().filter(|e| e.seat == seat).count();
        if let Some(cap) = rules.max_objections_per_target
            && mine >= cap
        {
            return Some(format!(
                "cap: {seat} already made {mine} objection(s) to {target}"
            ));
        }
        if !rules.pile_on {
            return None;
        }
        let first = counted.first()?;
        Some(if evidence.is_some_and(|e| e.ok) {
            format!(
                "no new evidence: cites nothing objection #{} did not already cite",
                first.seq
            )
        } else {
            format!(
                "no verified evidence; {target} already has objection #{}",
                first.seq
            )
        })
    }

    /// Objection seqs an answer from `seat` concedes to: those in `re`,
    /// else the unanswered ones from the seats in `to`.
    fn conceded(&self, seat: &str, to: &[String], re: &[u64]) -> Vec<u64> {
        if !re.is_empty() {
            return re
                .iter()
                .copied()
                .filter(|q| {
                    self.events
                        .get(*q as usize - 1)
                        .is_some_and(|e| e.kind == "object" && e.to.iter().any(|t| t == seat))
                })
                .collect();
        }
        open_objections(&self.events, true)
            .remove(seat)
            .unwrap_or_default()
            .into_iter()
            .filter(|(_, author)| to.contains(author))
            .map(|(seq, _)| seq)
            .collect()
    }

    fn push(&mut self, event: Event) -> io::Result<()> {
        let mut line = match &self.redact {
            Some(redact) => {
                let mut row = serde_json::to_value(&event).map_err(io::Error::other)?;
                redact(&mut row);
                let shown: Event = serde_json::from_value(row).map_err(io::Error::other)?;
                serde_json::to_string(&shown).map_err(io::Error::other)?
            }
            None => serde_json::to_string(&event).map_err(io::Error::other)?,
        };
        line.push('\n');
        self.log.write_all(line.as_bytes())?;
        self.events.push(event);
        Ok(())
    }

    fn system(&mut self, body: &str) -> io::Result<()> {
        let event = Event {
            seq: self.events.len() as u64 + 1,
            seat: "system".into(),
            kind: "system".into(),
            body: body.into(),
            at: now(),
            to: Vec::new(),
            re: Vec::new(),
            phase: self.phase_label.clone(),
            target: None,
            rank: None,
            concede: false,
            evidence: None,
            pile_on: None,
            concession: None,
        };
        self.push(event)
    }

    fn posted_seats(&self) -> BTreeSet<String> {
        self.events
            .iter()
            .filter(|e| e.kind == "post")
            .map(|e| e.seat.clone())
            .collect()
    }

    fn blind_done(&self) -> bool {
        let posted: BTreeSet<&String> = self
            .events
            .iter()
            .filter(|e| e.seq > self.blind_start && e.kind == "post")
            .map(|e| &e.seat)
            .collect();
        self.blind_seats.iter().all(|s| posted.contains(s))
    }

    fn is_blind_for(&self, seat: &str) -> bool {
        self.phase == Phase::Blind && self.blind_seats.contains(seat)
    }

    fn visible<'a>(&'a self, seat: &'a str, since: u64) -> impl Iterator<Item = &'a Event> + 'a {
        let hidden_after = self.is_blind_for(seat).then_some(self.blind_start);
        self.events.iter().filter(move |e| {
            e.seq > since
                && match hidden_after {
                    Some(start) => {
                        e.seq <= start || e.seat == seat || PUBLIC_KINDS.contains(&e.kind.as_str())
                    }
                    None => true,
                }
        })
    }
}

pub fn render(events: &[&Event]) -> String {
    if events.is_empty() {
        return "(no new events)".into();
    }
    events
        .iter()
        .map(|e| {
            let mut head = format!(
                "<room_event seq={} from=\"{}\" kind=\"{}\"",
                e.seq, e.seat, e.kind
            );
            if !e.to.is_empty() {
                head.push_str(&format!(" to=\"{}\"", e.to.join(",")));
            }
            if !e.re.is_empty() {
                let re: Vec<String> = e.re.iter().map(u64::to_string).collect();
                head.push_str(&format!(" re=\"{}\"", re.join(",")));
            }
            for (name, value) in [("target", &e.target), ("rank", &e.rank)] {
                if let Some(value) = value {
                    head.push_str(&format!(" {name}=\"{}\"", attr(value)));
                }
            }
            if e.concede {
                head.push_str(" concede=\"yes\"");
            }
            if e.pile_on.is_some() {
                head.push_str(" pile_on=\"yes\"");
            }
            format!("{head}>\n{}\n</room_event>", escape_tags(&e.body))
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// An attribute value without quotes or angle brackets.
fn attr(value: &str) -> String {
    value
        .chars()
        .filter(|c| !matches!(c, '"' | '<' | '>' | '\n' | '\r'))
        .take(80)
        .collect()
}

/// Neutralises `<room_event` and `</room_event` (any case, with spaces after
/// `<` or `/`) so a body cannot close its own event or open a forged one.
fn escape_tags(body: &str) -> String {
    const TAG: &[u8] = b"room_event";
    let bytes = body.as_bytes();
    let mut out = String::with_capacity(body.len());
    let mut copied = 0;
    for (i, _) in body.match_indices('<') {
        let mut j = i + 1;
        let skip_space = |mut j: usize| {
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            j
        };
        j = skip_space(j);
        if bytes.get(j) == Some(&b'/') {
            j = skip_space(j + 1);
        }
        if bytes.len() >= j + TAG.len() && bytes[j..j + TAG.len()].eq_ignore_ascii_case(TAG) {
            out.push_str(&body[copied..i]);
            out.push_str("&lt;");
            copied = i + 1;
        }
    }
    out.push_str(&body[copied..]);
    out
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FailAfter {
        ok_writes: usize,
    }

    impl Write for FailAfter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.ok_writes == 0 {
                return Err(io::Error::other("disk full"));
            }
            self.ok_writes -= 1;
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn the_log_is_redacted_but_readers_see_the_post() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("room.jsonl");
        let room = Room::new(&path).unwrap();
        room.set_redactor(Arc::new(|row: &mut serde_json::Value| {
            if let Some(body) = row.get_mut("body") {
                *body = serde_json::Value::String(
                    body.as_str()
                        .unwrap_or_default()
                        .replace("hidden-key", "[X]"),
                );
            }
        }));
        room.add_seat("a");
        room.append("a", "post", "the hidden-key is here", &[], &[])
            .unwrap();
        let log = std::fs::read_to_string(&path).unwrap();
        assert!(log.contains("the [X] is here"), "{log}");
        assert!(!log.contains("hidden-key"), "{log}");
        assert_eq!(room.events()[0].body, "the hidden-key is here");
    }

    #[test]
    fn a_restored_room_continues_its_seqs_and_rewrites_the_log() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("room.jsonl");
        let first = Room::new(&path).unwrap();
        first.add_seat("a");
        first.append("a", "post", "one", &[], &[]).unwrap();
        first.append("a", "post", "two", &[], &[]).unwrap();
        let kept = first.events()[..1].to_vec();
        drop(first);

        let room = Room::restore(&path, kept).unwrap();
        room.add_seat("a");
        let next = room.append("a", "post", "three", &[], &[]).unwrap();
        assert_eq!(next.seq, 2);
        let log = std::fs::read_to_string(&path).unwrap();
        assert_eq!(log.lines().count(), 2, "{log}");
        assert!(!log.contains("two"), "{log}");

        let mut gap = room.events();
        gap.remove(0);
        assert!(Room::restore(dir.path().join("other.jsonl"), gap).is_err());
    }

    #[test]
    fn stored_post_succeeds_even_if_the_auto_open_notice_fails() {
        let room = Room::with_log(
            PathBuf::from("unused"),
            Box::new(FailAfter { ok_writes: 3 }),
        );
        room.add_seat("r1");
        room.add_seat("r2");
        let seats = BTreeSet::from(["r1".to_string(), "r2".to_string()]);
        room.start_blind(&seats, true).unwrap();
        room.append("r1", "post", "one", &[], &[]).unwrap();
        let last = room.append("r2", "post", "two", &[], &[]);
        assert_eq!(last.map(|e| e.seq).ok(), Some(3), "the post was stored");
        assert_eq!(room.phase(), Phase::Open);
        assert_eq!(room.len(), 3);
    }
}
