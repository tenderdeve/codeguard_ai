use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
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
}

/// A shared, append-only room. Every read and write takes the one lock, so a
/// reader never sees a half-applied post and seqs hit disk in order.
pub struct Room {
    log_path: PathBuf,
    inner: Mutex<Inner>,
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
            }),
        }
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
        let event = Event {
            seq,
            seat: seat.to_string(),
            kind: kind.to_string(),
            body: body.chars().take(MAX_BODY).collect(),
            at: now(),
            to: targets,
            re: refs,
        };
        inner.push(event.clone())?;
        if inner.phase == Phase::Blind && inner.auto_open && inner.blind_done() {
            inner.phase = Phase::Open;
            let notice = "Blind round complete: every reviewer has posted. The room is open.";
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
        let mut open: BTreeMap<String, Vec<(u64, String)>> = BTreeMap::new();
        for e in &inner.events {
            match e.kind.as_str() {
                "object" => {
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
        open.into_iter()
            .filter(|(_, list)| !list.is_empty())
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
                "\n\n(blind round: other reviewers' notes stay hidden until all have posted)",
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

impl Inner {
    fn push(&mut self, event: Event) -> io::Result<()> {
        let mut line = serde_json::to_string(&event).map_err(io::Error::other)?;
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
            format!("{head}>\n{}\n</room_event>", escape_tags(&e.body))
        })
        .collect::<Vec<_>>()
        .join("\n\n")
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
