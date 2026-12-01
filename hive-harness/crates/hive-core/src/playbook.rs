//! The `hive.playbook/1` schema: seats, roles, prompt templates and an
//! ordered list of phases, loaded from TOML.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::template::{Context, Template, VarRef};

pub const SCHEMA: &str = "hive.playbook/1";

pub const DEFAULT_WRAP_UP: &str = "Time is up for this turn. Stop starting new work. Using only \
what you already have, finish what this turn asked for now: post your result to the room and \
mark anything unfinished as unfinished. Then reply \"done\".";

pub const DEFAULT_REPAIR: &str = "Your last reply could not be read as JSON. Reply again with \
ONLY the JSON object, no prose and no code fence.";

pub const PHASE_KINDS: &[&str] = &[
    "prompt", "blind", "round", "discuss", "ledger", "appeal", "falsify", "judge", "report",
    "check",
];

/// `[rules]`: how evidence is checked and how the room, the ledger and the
/// report check treat claims that lack it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    /// Verifiers every piece of evidence must pass; `form` always runs.
    #[serde(default)]
    pub verifiers: Vec<String>,
    /// `quote_exists`: lines either side of the cited line searched.
    pub quote_window: Option<usize>,
    /// `quote_exists`: largest file read, in bytes.
    pub quote_max_bytes: Option<u64>,
    /// Mark later objections to the same target without new verified
    /// evidence as `pile_on`.
    #[serde(default)]
    pub pile_on: bool,
    /// Objections one seat may make to one target; later ones are `pile_on`.
    pub max_objections_per_target: Option<usize>,
    /// A ledger entry its author conceded only to unevidenced objections
    /// keeps its original rank, flagged `conceded_without_evidence`.
    #[serde(default)]
    pub concession_needs_evidence: bool,
    /// The check phase treats the ledger rank as a floor: a report that
    /// ranks an entry lower needs evidence that passes the verifiers.
    #[serde(default)]
    pub rank_floor: bool,
}

impl Rules {
    /// The configured verifiers, `form` first whether listed or not.
    pub fn verifier_names(&self) -> Vec<String> {
        let mut names = vec!["form".to_string()];
        for name in &self.verifiers {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
        names
    }

    /// The verifiers for a run in `workspace`.
    pub fn verifiers(&self, workspace: Option<&Path>) -> crate::verify::Verifiers {
        crate::verify::Verifiers {
            names: self.verifier_names(),
            workspace: workspace.map(Path::to_path_buf),
            window: self.quote_window.unwrap_or(crate::verify::DEFAULT_WINDOW),
            max_bytes: self
                .quote_max_bytes
                .unwrap_or(crate::verify::DEFAULT_MAX_BYTES),
            index: Default::default(),
        }
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Which ledger entries a phase works on. An entry is picked when any
/// criterion set here matches it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Select {
    /// Entries whose rank is one of these.
    #[serde(default)]
    pub ranks: Vec<String>,
    /// Entries whose `field` holds one of `values`.
    pub field: Option<String>,
    #[serde(default)]
    pub values: Vec<String>,
    /// Entries ranked below where their author first put them.
    #[serde(default)]
    pub lowered: bool,
    /// Entries whose status is one of the ledger's `reject_values`.
    #[serde(default)]
    pub rejected: bool,
    /// Entries with at least one objection or rank change.
    #[serde(default)]
    pub disputed: bool,
}

impl Select {
    pub fn is_empty(&self) -> bool {
        self.ranks.is_empty()
            && self.values.is_empty()
            && !self.lowered
            && !self.rejected
            && !self.disputed
    }

    /// How the selection reads in a dry run.
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if !self.ranks.is_empty() {
            parts.push(format!("rank in {}", self.ranks.join("|")));
        }
        if let Some(field) = &self.field {
            parts.push(format!("{field} in {}", self.values.join("|")));
        }
        for (on, name) in [
            (self.lowered, "lowered"),
            (self.rejected, "rejected"),
            (self.disputed, "disputed"),
        ] {
            if on {
                parts.push(name.to_string());
            }
        }
        parts.join(" or ")
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("cannot read {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{path}: {message}")]
    Parse { path: PathBuf, message: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentPreset {
    Claude,
    Codex,
}

/// How a seat answers the agent's permission requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Permission {
    /// Approve every request.
    #[default]
    Allow,
    /// Reject every request.
    Reject,
    /// Approve only requests whose paths all resolve inside the workspace.
    Workspace,
}

impl Permission {
    pub fn label(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Reject => "reject",
            Self::Workspace => "workspace",
        }
    }
}

/// How a seat's card reaches the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CardMode {
    /// `session/new._meta.systemPrompt.append` (claude-agent-acp).
    System,
    /// Prepended to the seat's first prompt.
    Prompt,
}

/// Settings a seat inherits: playbook defaults, then its role, then itself.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeatSettings {
    pub agent: Option<AgentPreset>,
    pub command: Option<Vec<String>>,
    pub model: Option<String>,
    pub fallback_model: Option<String>,
    pub card: Option<String>,
    pub card_file: Option<PathBuf>,
    /// Several card files, joined with a blank line in order.
    pub card_files: Option<Vec<PathBuf>>,
    pub card_mode: Option<CardMode>,
    /// Seconds.
    pub turn_timeout: Option<f64>,
    pub wrap_up_timeout: Option<f64>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Extra `session/new.mcpServers` entries, passed through verbatim.
    #[serde(default)]
    pub mcp: Vec<toml::Value>,
    /// `session/new._meta`, passed through verbatim (deep-merged role, then seat).
    pub meta: Option<toml::Table>,
    /// Answer to `session/request_permission`; default `allow`.
    pub permission: Option<Permission>,
}

#[derive(Debug, Clone, Default)]
pub struct Defaults {
    pub seat: SeatSettings,
    pub run: RunDefaults,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunDefaults {
    /// Template sent after a timed-out turn.
    pub wrap_up: Option<String>,
    /// Seconds an agent gets to end a cancelled turn before it is killed.
    pub cancel_grace: Option<f64>,
    /// Seconds between SIGTERM and SIGKILL when closing a seat.
    pub kill_grace: Option<f64>,
    /// Seconds for each startup request.
    pub startup_timeout: Option<f64>,
}

/// Default cap on the rows a serve client may pass for a seat template.
pub const DEFAULT_MAX_ITEMS: usize = 32;

#[derive(Debug, Clone)]
pub struct SeatSpec {
    pub name: String,
    pub role: String,
    pub settings: SeatSettings,
    /// Template variables only this seat sees.
    pub vars: BTreeMap<String, String>,
    /// A flag variable; the seat is dropped by [`Playbook::bind`] when it is off.
    pub when: Option<String>,
    /// A seat template: one seat per row of this list-of-tables variable.
    pub from: Option<String>,
    /// Template: the row field that names each seat (default `<name>-<n>`).
    pub key: Option<String>,
    /// The row a template expanded this seat from.
    pub item: Option<SeatItem>,
}

/// The row of a seat template's list one seat works on, `{item.<field>}`.
#[derive(Debug, Clone, PartialEq)]
pub struct SeatItem {
    pub template: String,
    pub from: String,
    pub index: usize,
    pub key: String,
    pub row: Value,
}

impl SeatSpec {
    /// Whether `var` resolves from this seat's own variables or its row.
    pub fn defines(&self, var: &VarRef) -> bool {
        let root = var.root();
        if self.vars.contains_key(root) {
            return true;
        }
        match (&self.item, var.path.get(1)) {
            (Some(_), _) if root == "item" && var.fallback.is_some() => true,
            (Some(_), None) => root == "item",
            (Some(item), Some(field)) => root == "item" && item.row.get(field).is_some(),
            (None, _) => false,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SeatIdentity {
    name: String,
    role: String,
    #[serde(default)]
    vars: BTreeMap<String, String>,
    when: Option<String>,
    from: Option<String>,
    key: Option<String>,
}

/// Splits `table` into the entries named in `keys` and the rest.
fn split(table: &toml::Table, keys: &[&str]) -> (toml::Table, toml::Table) {
    let (mut picked, mut rest) = (toml::Table::new(), toml::Table::new());
    for (k, v) in table {
        let side = if keys.contains(&k.as_str()) {
            &mut picked
        } else {
            &mut rest
        };
        side.insert(k.clone(), v.clone());
    }
    (picked, rest)
}

fn parse_defaults(table: &toml::Table) -> Result<Defaults, String> {
    let (run, seat) = split(
        table,
        &["wrap_up", "cancel_grace", "kill_grace", "startup_timeout"],
    );
    Ok(Defaults {
        seat: SeatSettings::deserialize(toml::Value::Table(seat))
            .map_err(|e| format!("defaults: {e}"))?,
        run: RunDefaults::deserialize(toml::Value::Table(run))
            .map_err(|e| format!("defaults: {e}"))?,
    })
}

fn parse_seat(i: usize, table: &toml::Table) -> Result<SeatSpec, String> {
    let label = match table.get("name").and_then(toml::Value::as_str) {
        Some(name) => format!("seats[{i}] ({name})"),
        None => format!("seats[{i}]"),
    };
    let (identity, settings) = split(table, &["name", "role", "vars", "when", "from", "key"]);
    let identity = SeatIdentity::deserialize(toml::Value::Table(identity))
        .map_err(|e| format!("{label}: {e}"))?;
    let settings = SeatSettings::deserialize(toml::Value::Table(settings))
        .map_err(|e| format!("{label}: {e}"))?;
    if identity.key.is_some() && identity.from.is_none() {
        return Err(format!("{label}: `key` needs `from`"));
    }
    Ok(SeatSpec {
        name: identity.name,
        role: identity.role,
        settings,
        vars: identity.vars,
        when: identity.when,
        from: identity.from,
        key: identity.key,
        item: None,
    })
}

/// One seat per row of `spec.from`, or why the template cannot expand.
fn expand_template(
    spec: &SeatSpec,
    from: &str,
    vars: &BTreeMap<String, Value>,
) -> Result<Vec<SeatSpec>, String> {
    let rows = match vars.get(from) {
        Some(Value::Array(rows)) => rows,
        Some(_) => return Err(format!("from = {from:?} is not a list of tables")),
        None => return Err(format!("from = {from:?} names no variable")),
    };
    if rows.is_empty() {
        return Err(format!("from = {from:?} is an empty list"));
    }
    let mut seen = BTreeSet::new();
    let mut seats = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        if !row.is_object() {
            return Err(format!("{from}[{index}] is not a table"));
        }
        let key = match &spec.key {
            Some(field) => match row.get(field) {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Number(n)) => n.to_string(),
                _ => {
                    return Err(format!(
                        "{from}[{index}] has no string or number {field:?} to name its seat"
                    ));
                }
            },
            None => format!("{}-{}", spec.name, index + 1),
        };
        if !seen.insert(key.clone()) {
            return Err(format!("{from}[{index}]: duplicate key {key:?}"));
        }
        seats.push(SeatSpec {
            name: key.clone(),
            from: None,
            key: None,
            item: Some(SeatItem {
                template: spec.name.clone(),
                from: from.to_string(),
                index,
                key,
                row: row.clone(),
            }),
            ..spec.clone()
        });
    }
    Ok(seats)
}

/// `defs` with every seat template replaced by its seats, and the
/// templates that could not expand.
fn expand_seats(defs: &[SeatSpec], vars: &BTreeMap<String, Value>) -> (Vec<SeatSpec>, Vec<String>) {
    let mut seats = Vec::new();
    let mut errors = Vec::new();
    for (i, spec) in defs.iter().enumerate() {
        let Some(from) = &spec.from else {
            seats.push(spec.clone());
            continue;
        };
        match expand_template(spec, from, vars) {
            Ok(expanded) => seats.extend(expanded),
            Err(e) => errors.push(format!("seats[{i}] ({}): {e}", spec.name)),
        }
    }
    (seats, errors)
}

/// One phase as written. Which fields apply depends on `kind`; see
/// [`allowed_fields`].
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhaseSpec {
    pub kind: String,
    pub id: Option<String>,
    /// A flag variable; the phase is dropped by [`Playbook::bind`] when it is off.
    pub when: Option<String>,
    pub seat: Option<String>,
    #[serde(default)]
    pub seats: Vec<String>,
    #[serde(default)]
    pub roles: Vec<String>,
    pub prompt: Option<String>,
    /// prompt: store the reply as a variable (parsed as JSON when it holds an object).
    pub capture: Option<String>,
    /// prompt: post the reply to the room with this kind.
    pub post: Option<String>,
    /// Bounded concurrency; for discuss, the most seats the host may pick per tick.
    pub width: Option<usize>,
    /// blind: prompts each seat gets after its first, before the room opens.
    #[serde(default)]
    pub followups: Vec<String>,
    /// blind: "auto" opens the room once every seat has posted; "manual" when all turns end.
    pub reveal: Option<String>,
    /// round: a different prompt for seats of these roles.
    #[serde(default)]
    pub role_prompts: BTreeMap<String, String>,
    /// round: skipped when fewer seats than this are selected.
    pub min_seats: Option<usize>,
    pub host: Option<String>,
    pub host_prompt: Option<String>,
    pub turn_prompt: Option<String>,
    /// discuss: rendered into `{pending_note}` for a seat with open objections.
    pub pending_prompt: Option<String>,
    /// discuss: appended to the turn prompt of seats with these roles.
    #[serde(default)]
    pub role_extra: BTreeMap<String, String>,
    pub max_ticks: Option<u32>,
    /// discuss: schedule seats with open objections and refuse to stop while any are open.
    pub force_objections: Option<bool>,
    pub repair_prompt: Option<String>,
    /// ledger: key of the list in the reply.
    pub key: Option<String>,
    pub id_field: Option<String>,
    #[serde(default)]
    pub required: Vec<String>,
    pub rank_field: Option<String>,
    /// ledger: rank values, highest first.
    #[serde(default)]
    pub rank_order: Vec<String>,
    /// ledger: list field naming the seats that backed an entry.
    pub support_field: Option<String>,
    pub output: Option<String>,
    /// report: appended to the prompt when the ledger has entries.
    pub ledger_prompt: Option<String>,
    pub fix_prompt: Option<String>,
    /// check: only the text after the last occurrence of this marker is checked.
    pub section: Option<String>,
    /// check: a line with this word marks the entry as rejected; it needs evidence.
    pub reject_marker: Option<String>,
    /// check: entries backed by at least this many seats need evidence to rank lower.
    pub min_support: Option<usize>,
    /// ledger: field naming the seat that raised an entry (default `author`).
    pub author_field: Option<String>,
    /// ledger: field holding the room labels or `#seq`s an entry came from.
    pub source_field: Option<String>,
    /// ledger: every room post that opened a target must be a source of an
    /// entry or be dropped with evidence; gaps get `fix_prompt` once.
    pub account_room: Option<bool>,
    /// ledger: field holding an entry's status.
    pub status_field: Option<String>,
    /// ledger: status values that mean the entry was rejected.
    #[serde(default)]
    pub reject_values: Vec<String>,
    /// appeal: the seat that rules on appeals.
    pub judge: Option<String>,
    /// appeal: the prompt the judge gets with `{appeals}`.
    pub judge_prompt: Option<String>,
    /// appeal, falsify, judge: which ledger entries the phase works on.
    pub select: Option<Select>,
    /// falsify: what a verified break does: "flag" (default), "lower" or "set".
    pub on_broken: Option<String>,
    /// falsify: with "lower", a lower rank than one step; with "set", the
    /// rank a broken entry gets (it may be higher).
    pub broken_rank: Option<String>,
    /// falsify: with "set", the status a broken entry gets.
    pub broken_status: Option<String>,
    /// judge: false makes rulings advisory (recorded, not applied).
    pub apply: Option<bool>,
    /// ledger: the status a lifted rejection gets when the entry started
    /// without a plain one (default "restored").
    pub restored_status: Option<String>,
}

pub fn allowed_fields(kind: &str) -> &'static [&'static str] {
    match kind {
        "prompt" => &[
            "kind", "id", "when", "seat", "seats", "roles", "prompt", "capture", "post", "width",
        ],
        "blind" => &[
            "kind",
            "id",
            "when",
            "seat",
            "seats",
            "roles",
            "prompt",
            "followups",
            "reveal",
            "width",
        ],
        "round" => &[
            "kind",
            "id",
            "when",
            "seat",
            "seats",
            "roles",
            "prompt",
            "role_prompts",
            "width",
            "min_seats",
        ],
        "discuss" => &[
            "kind",
            "id",
            "when",
            "seats",
            "roles",
            "host",
            "host_prompt",
            "turn_prompt",
            "pending_prompt",
            "role_extra",
            "max_ticks",
            "width",
            "force_objections",
        ],
        "ledger" => &[
            "kind",
            "id",
            "when",
            "seat",
            "prompt",
            "repair_prompt",
            "key",
            "id_field",
            "required",
            "rank_field",
            "rank_order",
            "support_field",
            "author_field",
            "source_field",
            "status_field",
            "reject_values",
            "restored_status",
            "account_room",
            "fix_prompt",
            "output",
        ],
        "appeal" => &[
            "kind",
            "id",
            "when",
            "seat",
            "seats",
            "roles",
            "prompt",
            "judge",
            "judge_prompt",
            "repair_prompt",
            "select",
            "width",
        ],
        "falsify" => &[
            "kind",
            "id",
            "when",
            "seat",
            "seats",
            "roles",
            "prompt",
            "repair_prompt",
            "select",
            "on_broken",
            "broken_rank",
            "broken_status",
            "width",
        ],
        "judge" => &[
            "kind",
            "id",
            "when",
            "seat",
            "prompt",
            "repair_prompt",
            "select",
            "apply",
        ],
        "report" => &[
            "kind",
            "id",
            "when",
            "seat",
            "prompt",
            "ledger_prompt",
            "output",
        ],
        "check" => &[
            "kind",
            "id",
            "when",
            "seat",
            "fix_prompt",
            "section",
            "reject_marker",
            "min_support",
        ],
        _ => &[],
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPlaybook {
    schema: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    brief: String,
    #[serde(default)]
    defaults: toml::Table,
    #[serde(default)]
    vars: BTreeMap<String, toml::Value>,
    #[serde(default)]
    roles: BTreeMap<String, toml::Table>,
    #[serde(default)]
    seats: Vec<toml::Table>,
    #[serde(default)]
    prompts: BTreeMap<String, String>,
    #[serde(default)]
    phases: Vec<toml::Table>,
    #[serde(default)]
    serve: ServeSection,
    #[serde(default)]
    rules: Rules,
}

/// `[serve]`: what a remote client of `hive serve-mcp` may set.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServeSection {
    /// Vars a client may set although the playbook defines them, uses them
    /// in `mcp`/`env`, reads them as `when` flags or expands seat templates
    /// from them.
    #[serde(default)]
    pub client_vars: Vec<String>,
    /// Most rows a client may pass for a seat template (default 32).
    pub max_items: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct Playbook {
    pub path: PathBuf,
    /// Directory relative paths (card files) resolve against.
    pub base_dir: PathBuf,
    pub sha256: String,
    pub schema: String,
    pub name: String,
    pub description: String,
    pub brief: String,
    pub defaults: Defaults,
    /// Global template variables: strings, or tables for `{a.b.$seat}` lookups.
    pub vars: BTreeMap<String, Value>,
    pub roles: BTreeMap<String, SeatSettings>,
    /// Seats as written, seat templates included.
    pub seat_defs: Vec<SeatSpec>,
    /// Seats with every template expanded against the vars.
    pub seats: Vec<SeatSpec>,
    pub prompts: BTreeMap<String, String>,
    pub phases: Vec<PhaseSpec>,
    /// Problems found while reading phases (unknown kinds, unknown fields),
    /// reported by [`crate::validate`].
    pub phase_errors: Vec<String>,
    /// Seat templates that could not expand, reported by [`crate::validate`].
    pub seat_errors: Vec<String>,
    /// Seats [`Playbook::bind`] dropped because their `when` flag is off.
    pub disabled_seats: Vec<SeatSpec>,
    /// Phases [`Playbook::bind`] dropped because their `when` flag is off.
    pub disabled_phases: Vec<PhaseSpec>,
    pub serve: ServeSection,
    pub rules: Rules,
    /// Variables supplied at bind time (var file, `--var`, a client); their
    /// values are secrets once rendered into `mcp` or `env`.
    pub bound: BTreeSet<String>,
}

/// The variable a `when` expression reads: `flag`, `{flag}` or `!flag`.
pub fn flag_name(when: &str) -> &str {
    let expr = when.trim();
    let expr = expr.strip_prefix('!').map_or(expr, str::trim);
    expr.strip_prefix('{')
        .and_then(|e| e.strip_suffix('}'))
        .unwrap_or(expr)
        .trim()
}

/// Whether the flag expression `when` is on: a variable name, optionally
/// wrapped in braces and prefixed with `!`. A variable is on when it is
/// `true`, a non-zero number, or a string `true`/`yes`/`on`/`1` (any case).
pub fn flag_on(vars: &BTreeMap<String, Value>, when: &str) -> bool {
    let negate = when.trim().starts_with('!');
    let on = match vars.get(flag_name(when)) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => {
            matches!(
                s.trim().to_ascii_lowercase().as_str(),
                "true" | "yes" | "on" | "1"
            )
        }
        _ => false,
    };
    on != negate
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl Playbook {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, LoadError> {
        let path = path.as_ref().to_path_buf();
        let bytes = std::fs::read(&path).map_err(|source| LoadError::Io {
            path: path.clone(),
            source,
        })?;
        let text = String::from_utf8_lossy(&bytes);
        let base_dir = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let mut playbook = Self::parse(&text, base_dir).map_err(|message| LoadError::Parse {
            path: path.clone(),
            message,
        })?;
        playbook.sha256 = sha256_hex(&bytes);
        playbook.path = path;
        Ok(playbook)
    }

    /// Parses TOML. Phase problems are collected in `phase_errors`, not failed on.
    pub fn parse(text: &str, base_dir: PathBuf) -> Result<Self, String> {
        let raw: RawPlaybook = toml::from_str(text).map_err(|e| e.to_string())?;
        let defaults = parse_defaults(&raw.defaults)?;
        let mut roles = BTreeMap::new();
        for (role, table) in &raw.roles {
            let settings = SeatSettings::deserialize(toml::Value::Table(table.clone()))
                .map_err(|e| format!("roles.{role}: {e}"))?;
            roles.insert(role.clone(), settings);
        }
        let seat_defs = raw
            .seats
            .iter()
            .enumerate()
            .map(|(i, t)| parse_seat(i, t))
            .collect::<Result<Vec<_>, _>>()?;
        let vars: BTreeMap<String, Value> = raw
            .vars
            .iter()
            .map(|(k, v)| (k.clone(), toml_to_json(v)))
            .collect();
        let (seats, seat_errors) = expand_seats(&seat_defs, &vars);
        let mut phases = Vec::new();
        let mut phase_errors = Vec::new();
        for (i, table) in raw.phases.into_iter().enumerate() {
            let at = format!("phases[{i}]");
            let Some(kind) = table.get("kind").and_then(toml::Value::as_str) else {
                phase_errors.push(format!("{at}: missing `kind`"));
                phases.push(PhaseSpec::default());
                continue;
            };
            if !PHASE_KINDS.contains(&kind) {
                phase_errors.push(format!(
                    "{at}: unknown phase kind {kind:?}; expected one of {}",
                    PHASE_KINDS.join(", ")
                ));
                phases.push(PhaseSpec {
                    kind: kind.to_string(),
                    ..Default::default()
                });
                continue;
            }
            let allowed = allowed_fields(kind);
            let stray: Vec<&String> = table
                .keys()
                .filter(|k| !allowed.contains(&k.as_str()))
                .collect();
            if !stray.is_empty() {
                phase_errors.push(format!(
                    "{at} ({kind}): field{} {} not allowed for kind {kind} (allowed: {})",
                    if stray.len() == 1 { "" } else { "s" },
                    stray
                        .iter()
                        .map(|s| format!("{s:?}"))
                        .collect::<Vec<_>>()
                        .join(", "),
                    allowed[1..].join(", ")
                ));
            }
            let mut clean = table.clone();
            clean.retain(|k, _| allowed.contains(&k));
            match PhaseSpec::deserialize(toml::Value::Table(clean)) {
                Ok(spec) => phases.push(spec),
                Err(e) => {
                    phase_errors.push(format!("{at} ({kind}): {e}"));
                    phases.push(PhaseSpec {
                        kind: kind.to_string(),
                        ..Default::default()
                    });
                }
            }
        }
        Ok(Self {
            path: PathBuf::new(),
            base_dir,
            sha256: sha256_hex(text.as_bytes()),
            schema: raw.schema,
            name: raw.name,
            description: raw.description,
            brief: raw.brief,
            defaults,
            vars,
            roles,
            seat_defs,
            seats,
            prompts: raw.prompts,
            phases,
            phase_errors,
            seat_errors,
            disabled_seats: Vec::new(),
            disabled_phases: Vec::new(),
            bound: BTreeSet::new(),
            serve: raw.serve,
            rules: raw.rules,
        })
    }

    /// Adds `vars` (over `[vars]`), expands seat templates against them and
    /// drops the seats and phases whose `when` flag is off. Call once,
    /// before validating and running.
    pub fn bind(mut self, vars: BTreeMap<String, Value>) -> Self {
        self.bound.extend(vars.keys().cloned());
        self.vars.extend(vars);
        let (expanded, errors) = expand_seats(&self.seat_defs, &self.vars);
        self.seat_errors = errors;
        let on = |when: &Option<String>| when.as_deref().is_none_or(|w| flag_on(&self.vars, w));
        let (seats, off): (Vec<SeatSpec>, Vec<SeatSpec>) =
            expanded.into_iter().partition(|s| on(&s.when));
        let (phases, off_phases): (Vec<PhaseSpec>, Vec<PhaseSpec>) =
            std::mem::take(&mut self.phases)
                .into_iter()
                .partition(|p| on(&p.when));
        self.seats = seats;
        self.disabled_seats = off;
        self.phases = phases;
        self.disabled_phases = off_phases;
        self
    }

    pub fn seat(&self, name: &str) -> Option<&SeatSpec> {
        self.seats.iter().find(|s| s.name == name)
    }

    /// Why each of `keys` may not come from a remote client: a var the
    /// playbook defines, uses in a seat's `mcp`/`env`, reads as a `when`
    /// flag or expands a seat template from must be listed in
    /// `[serve] client_vars`. Call before [`Playbook::bind`].
    pub fn client_var_errors<'k>(&self, keys: impl IntoIterator<Item = &'k str>) -> Vec<String> {
        let allowed = |k: &str| self.serve.client_vars.iter().any(|c| c == k);
        let seats = self.seat_defs.iter();
        let mut launch: BTreeMap<String, String> = BTreeMap::new();
        for spec in seats.clone() {
            for (field, template) in launch_templates(&self.resolve(spec)) {
                for var in template.vars() {
                    launch
                        .entry(var.root().to_string())
                        .or_insert_with(|| format!("seat {} {field}", spec.name));
                }
            }
        }
        let flags: BTreeSet<String> = seats
            .filter_map(|s| s.when.as_deref())
            .chain(
                self.phases
                    .iter()
                    .chain(&self.disabled_phases)
                    .filter_map(|p| p.when.as_deref()),
            )
            .map(|w| flag_name(w).to_string())
            .collect();
        let mut errors = Vec::new();
        for key in keys {
            if allowed(key) {
                continue;
            }
            let why = if let Some(at) = launch.get(key) {
                format!("is used in {at}")
            } else if self.vars.contains_key(key) {
                "is set by the playbook's [vars]".to_string()
            } else if flags.contains(key) {
                "is a `when` flag".to_string()
            } else if let Some(t) = self.templates().find(|t| t.from.as_deref() == Some(key)) {
                format!("feeds seat template {:?}", t.name)
            } else {
                continue;
            };
            errors.push(format!(
                "var {key:?} {why}; a client may set it only if [serve] client_vars lists it"
            ));
        }
        errors
    }

    fn templates(&self) -> impl Iterator<Item = &SeatSpec> {
        self.seat_defs.iter().filter(|s| s.from.is_some())
    }

    /// Lists a client passes for seat templates that are longer than
    /// `[serve] max_items`.
    pub fn client_item_errors(&self, vars: &BTreeMap<String, Value>) -> Vec<String> {
        let cap = self.serve.max_items.unwrap_or(DEFAULT_MAX_ITEMS);
        let froms: BTreeSet<&str> = self.templates().filter_map(|t| t.from.as_deref()).collect();
        froms
            .into_iter()
            .filter_map(|from| match vars.get(from) {
                Some(Value::Array(rows)) if rows.len() > cap => Some(format!(
                    "var {from:?} has {} rows; [serve] max_items allows {cap}",
                    rows.len()
                )),
                _ => None,
            })
            .collect()
    }

    /// The values run-time vars put into the seats' `mcp` and `env`.
    pub fn launch_secrets(&self) -> Vec<String> {
        self.launch_secrets_with(&self.vars, &self.bound)
    }

    /// [`Playbook::launch_secrets`] with explicit globals and secret roots.
    pub fn launch_secrets_with(
        &self,
        globals: &BTreeMap<String, Value>,
        roots: &BTreeSet<String>,
    ) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for spec in &self.seats {
            let mut seat = self.resolve(spec);
            let mut vars = seat.var_layer();
            vars.insert("name".into(), Value::String(seat.name.clone()));
            vars.insert("role".into(), Value::String(seat.role.clone()));
            if let Some(model) = &seat.model {
                vars.insert("model".into(), Value::String(model.clone()));
            }
            let ctx = Context::new()
                .layer(globals.clone())
                .layer(vars)
                .for_seat(&spec.name);
            for value in seat.render_launch(&ctx, &seat.launch_roots(roots)) {
                if !out.contains(&value) {
                    out.push(value);
                }
            }
        }
        out
    }

    /// `id`, or `<kind><index>` when the phase has none.
    pub fn phase_id(&self, index: usize) -> String {
        let phase = &self.phases[index];
        phase
            .id
            .clone()
            .unwrap_or_else(|| format!("{}{}", phase.kind, index + 1))
    }

    /// Seats a phase addresses: `seat`, then `seats`, then every seat of each
    /// role in `roles`, in playbook order, without repeats. Unknown names
    /// are skipped here and reported by validation.
    pub fn select(&self, phase: &PhaseSpec) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut push = |name: &str| {
            if self.seat(name).is_some() && !out.iter().any(|n| n == name) {
                out.push(name.to_string());
            }
        };
        if let Some(seat) = &phase.seat {
            push(seat);
        }
        for seat in &phase.seats {
            push(seat);
        }
        for role in &phase.roles {
            for seat in self.seats.iter().filter(|s| &s.role == role) {
                push(&seat.name);
            }
        }
        out
    }

    pub fn template(&self, name: &str) -> Option<Template> {
        self.prompts.get(name).map(|t| Template::parse(t))
    }

    pub fn wrap_up(&self) -> Template {
        Template::parse(
            self.defaults
                .run
                .wrap_up
                .as_deref()
                .unwrap_or(DEFAULT_WRAP_UP),
        )
    }

    /// Seat names by role, comma-separated (`{roster.<role>}`).
    pub fn roster(&self) -> Value {
        let mut roles: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for seat in &self.seats {
            roles
                .entry(seat.role.clone())
                .or_default()
                .push(seat.name.clone());
        }
        Value::Object(
            roles
                .into_iter()
                .map(|(role, names)| (role, Value::String(names.join(", "))))
                .collect(),
        )
    }

    pub fn resolve_seat(&self, name: &str) -> Option<ResolvedSeat> {
        self.seat(name).map(|spec| self.resolve(spec))
    }

    /// `spec` with defaults and its role's settings applied.
    pub fn resolve(&self, spec: &SeatSpec) -> ResolvedSeat {
        let layers: Vec<&SeatSettings> = [Some(&self.defaults.seat), self.roles.get(&spec.role)]
            .into_iter()
            .flatten()
            .chain(std::iter::once(&spec.settings))
            .collect();
        let command: Option<Vec<String>> = pick(&layers, |l| l.command.clone());
        let agent = pick(&layers, |l| l.agent).unwrap_or(AgentPreset::Claude);
        let card = pick(&layers, |l| {
            let files = l
                .card_files
                .clone()
                .or_else(|| l.card_file.clone().map(|f| vec![f]));
            match (&l.card, files) {
                (Some(text), _) => Some(CardSource::Inline(text.clone())),
                (None, Some(files)) => Some(CardSource::Files(
                    files.iter().map(|f| self.base_dir.join(f)).collect(),
                )),
                (None, None) => None,
            }
        });
        let default_mode = if command.is_none() && agent == AgentPreset::Claude {
            CardMode::System
        } else {
            CardMode::Prompt
        };
        let mut env = BTreeMap::new();
        let mut mcp = Vec::new();
        let mut meta = serde_json::Map::new();
        for layer in &layers {
            env.extend(layer.env.clone());
            mcp.extend(layer.mcp.iter().map(toml_to_json));
            if let Some(m) = &layer.meta
                && let Value::Object(m) = toml_to_json(&toml::Value::Table(m.clone()))
            {
                deep_merge(&mut meta, m);
            }
        }
        mcp.iter_mut().for_each(apply_nulls);
        meta.values_mut().for_each(apply_nulls);
        ResolvedSeat {
            name: spec.name.clone(),
            role: spec.role.clone(),
            launch: match command {
                Some(command) => Launch::Command(command),
                None => Launch::Preset(agent),
            },
            model: pick(&layers, |l| l.model.clone()),
            fallback_model: pick(&layers, |l| l.fallback_model.clone()),
            card,
            card_mode: pick(&layers, |l| l.card_mode).unwrap_or(default_mode),
            turn_timeout: pick(&layers, |l| l.turn_timeout).unwrap_or(1800.0),
            wrap_up_timeout: pick(&layers, |l| l.wrap_up_timeout).unwrap_or(900.0),
            permission: pick(&layers, |l| l.permission).unwrap_or_default(),
            env,
            mcp,
            meta: (!meta.is_empty()).then_some(Value::Object(meta)),
            vars: spec.vars.clone(),
            item: spec.item.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Launch {
    Preset(AgentPreset),
    Command(Vec<String>),
}

impl Launch {
    pub fn argv(&self) -> Vec<String> {
        match self {
            Self::Preset(AgentPreset::Claude) => hive_acp::claude_command(),
            Self::Preset(AgentPreset::Codex) => hive_acp::codex_command(),
            Self::Command(argv) => argv.clone(),
        }
    }

    /// How the agent is named in records: the preset, or the command with
    /// secrets redacted.
    pub fn label(&self) -> String {
        match self {
            Self::Preset(AgentPreset::Claude) => "claude".into(),
            Self::Preset(AgentPreset::Codex) => "codex".into(),
            Self::Command(argv) => hive_acp::redact_argv(argv).join(" "),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum CardSource {
    Inline(String),
    Files(Vec<PathBuf>),
}

impl CardSource {
    /// The card text with `<!-- ... -->` comments removed; several files are
    /// joined with a blank line.
    pub fn read(&self) -> std::io::Result<String> {
        let text = match self {
            Self::Inline(text) => text.clone(),
            Self::Files(paths) => {
                let mut parts = Vec::with_capacity(paths.len());
                for path in paths {
                    let text = std::fs::read_to_string(path).map_err(|e| {
                        std::io::Error::new(e.kind(), format!("{}: {e}", path.display()))
                    })?;
                    parts.push(text.trim_end().to_string());
                }
                parts.join("\n\n")
            }
        };
        Ok(strip_html_comments(&text).trim().to_string())
    }
}

/// `text` without `<!-- ... -->` comments; an unclosed `<!--` is kept.
pub fn strip_html_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("<!--") {
        let Some(len) = rest[start + 4..].find("-->") else {
            break;
        };
        out.push_str(&rest[..start]);
        rest = &rest[start + 4 + len + 3..];
    }
    out.push_str(rest);
    out
}

/// A seat with defaults and role settings applied.
#[derive(Debug, Clone)]
pub struct ResolvedSeat {
    pub name: String,
    pub role: String,
    pub launch: Launch,
    pub model: Option<String>,
    pub fallback_model: Option<String>,
    pub card: Option<CardSource>,
    pub card_mode: CardMode,
    pub turn_timeout: f64,
    pub wrap_up_timeout: f64,
    pub permission: Permission,
    pub env: BTreeMap<String, String>,
    pub mcp: Vec<Value>,
    pub meta: Option<Value>,
    pub vars: BTreeMap<String, String>,
    pub item: Option<SeatItem>,
}

fn render_strings(
    value: &mut Value,
    ctx: &Context,
    secret_roots: &BTreeSet<String>,
    used: &mut Vec<String>,
) {
    match value {
        Value::String(s) => *s = render_one(s, ctx, secret_roots, used),
        Value::Array(items) => items
            .iter_mut()
            .for_each(|v| render_strings(v, ctx, secret_roots, used)),
        Value::Object(map) => map
            .values_mut()
            .for_each(|v| render_strings(v, ctx, secret_roots, used)),
        _ => {}
    }
}

fn render_one(
    text: &str,
    ctx: &Context,
    secret_roots: &BTreeSet<String>,
    used: &mut Vec<String>,
) -> String {
    let template = Template::parse(text);
    for var in template.vars() {
        if !secret_roots.contains(var.root()) {
            continue;
        }
        let value = ctx.resolve(var);
        if !value.is_empty() && !used.contains(&value) {
            used.push(value);
        }
    }
    template.render(ctx)
}

/// Every string in `mcp` entries and every `env` value, as templates.
pub fn launch_templates(seat: &ResolvedSeat) -> Vec<(String, Template)> {
    fn walk(at: &str, value: &Value, out: &mut Vec<(String, Template)>) {
        match value {
            Value::String(s) => out.push((at.to_string(), Template::parse(s))),
            Value::Array(items) => {
                for (i, v) in items.iter().enumerate() {
                    walk(&format!("{at}[{i}]"), v, out);
                }
            }
            Value::Object(map) => {
                for (k, v) in map {
                    walk(&format!("{at}.{k}"), v, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for (i, entry) in seat.mcp.iter().enumerate() {
        walk(&format!("mcp[{i}]"), entry, &mut out);
    }
    for (key, value) in &seat.env {
        out.push((format!("env.{key}"), Template::parse(value)));
    }
    out
}

impl ResolvedSeat {
    /// The seat's own variables and, for a template seat, `item`.
    pub fn var_layer(&self) -> BTreeMap<String, Value> {
        let mut vars: BTreeMap<String, Value> = self
            .vars
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect();
        if let Some(item) = &self.item {
            vars.insert("item".into(), item.row.clone());
        }
        vars
    }

    /// `roots`, plus `item` when the seat's row came from one of them.
    pub fn launch_roots(&self, roots: &BTreeSet<String>) -> BTreeSet<String> {
        let mut roots = roots.clone();
        if self.item.as_ref().is_some_and(|i| roots.contains(&i.from)) {
            roots.insert("item".into());
        }
        roots
    }

    /// The card text; a template seat's card has its `{item.<field>}`
    /// filled in.
    pub fn card_text(&self) -> Option<std::io::Result<String>> {
        let card = self.card.as_ref()?;
        Some(card.read().map(|text| match &self.item {
            Some(item) => {
                let ctx = Context::new().set("item", item.row.clone());
                Template::parse(&text).render_root(&ctx, "item")
            }
            None => text,
        }))
    }

    /// Renders `{var}` in every string of the seat's `mcp` entries and in its
    /// `env` values. Returns the values substituted for variables whose root
    /// is in `secret_roots` (the run-time vars), so records can redact them.
    pub fn render_launch(&mut self, ctx: &Context, secret_roots: &BTreeSet<String>) -> Vec<String> {
        let mut used = Vec::new();
        for entry in &mut self.mcp {
            render_strings(entry, ctx, secret_roots, &mut used);
        }
        for value in self.env.values_mut() {
            *value = render_one(value, ctx, secret_roots, &mut used);
        }
        used
    }
}

fn pick<T>(layers: &[&SeatSettings], f: impl Fn(&SeatSettings) -> Option<T>) -> Option<T> {
    layers.iter().rev().find_map(|l| f(l))
}

pub fn toml_to_json(value: &toml::Value) -> Value {
    match value {
        toml::Value::String(s) => Value::String(s.clone()),
        toml::Value::Integer(i) => Value::from(*i),
        toml::Value::Float(f) => Value::from(*f),
        toml::Value::Boolean(b) => Value::Bool(*b),
        toml::Value::Datetime(d) => Value::String(d.to_string()),
        toml::Value::Array(items) => Value::Array(items.iter().map(toml_to_json).collect()),
        toml::Value::Table(t) => Value::Object(
            t.iter()
                .map(|(k, v)| (k.clone(), toml_to_json(v)))
                .collect(),
        ),
    }
}

/// A string that becomes JSON `null` in `meta` and `mcp` (TOML has no null).
pub const NULL_MARK: &str = "@null";

/// Replaces every string `"@null"` in `value` with `null` and unescapes
/// `"@@null"` to the literal string `"@null"`.
pub fn apply_nulls(value: &mut Value) {
    match value {
        Value::String(s) if s == NULL_MARK => *value = Value::Null,
        Value::String(s) if s == "@@null" => *s = NULL_MARK.to_string(),
        Value::Array(items) => items.iter_mut().for_each(apply_nulls),
        Value::Object(map) => map.values_mut().for_each(apply_nulls),
        _ => {}
    }
}

pub fn deep_merge(into: &mut serde_json::Map<String, Value>, from: serde_json::Map<String, Value>) {
    for (key, value) in from {
        match (into.get_mut(&key), value) {
            (Some(Value::Object(a)), Value::Object(b)) => deep_merge(a, b),
            (_, value) => {
                into.insert(key, value);
            }
        }
    }
}

/// Names of every prompt a phase references, with the field it came from.
pub fn phase_prompt_refs(phase: &PhaseSpec) -> Vec<(String, String)> {
    let mut refs = Vec::new();
    let mut add = |field: &str, name: &Option<String>| {
        if let Some(name) = name {
            refs.push((field.to_string(), name.clone()));
        }
    };
    add("prompt", &phase.prompt);
    add("host_prompt", &phase.host_prompt);
    add("turn_prompt", &phase.turn_prompt);
    add("pending_prompt", &phase.pending_prompt);
    add("repair_prompt", &phase.repair_prompt);
    add("ledger_prompt", &phase.ledger_prompt);
    add("fix_prompt", &phase.fix_prompt);
    add("judge_prompt", &phase.judge_prompt);
    for (i, name) in phase.followups.iter().enumerate() {
        refs.push((format!("followups[{i}]"), name.clone()));
    }
    for (role, name) in &phase.role_prompts {
        refs.push((format!("role_prompts.{role}"), name.clone()));
    }
    for (role, name) in &phase.role_extra {
        refs.push((format!("role_extra.{role}"), name.clone()));
    }
    refs
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NULLS: &str = r#"
schema = "hive.playbook/1"
name = "nulls"
[defaults]
meta = { claudeCode = { options = { extraArgs = { strict-mcp-config = "x", debug = "1" } } } }
[roles.worker]
meta = { claudeCode = { options = { extraArgs = { strict-mcp-config = "@null" } } } }
mcp = [{ name = "docs", url = "@null", note = "@@null", tags = ["@null", "@@null", "@@@null"] }]
[[seats]]
name = "a"
role = "worker"
meta = { keep = "@@null", gone = "@null", nested = { list = [1, "@null"] } }
[[seats]]
name = "b"
role = "other"
meta = { extraArgs = { strict-mcp-config = "@null" } }
"#;

    #[test]
    fn at_null_becomes_json_null_after_merge() {
        let pb = Playbook::parse(NULLS, PathBuf::from(".")).unwrap();
        let a = pb.resolve_seat("a").unwrap();
        let meta = a.meta.unwrap();
        assert_eq!(
            meta["claudeCode"]["options"]["extraArgs"],
            json!({"strict-mcp-config": null, "debug": "1"})
        );
        assert_eq!(meta["keep"], "@null");
        assert_eq!(meta["gone"], Value::Null);
        assert!(meta.as_object().unwrap().contains_key("gone"));
        assert_eq!(meta["nested"]["list"], json!([1, null]));
        assert_eq!(
            a.mcp,
            [json!({"name": "docs", "url": null, "note": "@null",
                    "tags": [null, "@null", "@@@null"]})]
        );
    }

    #[test]
    fn at_null_overrides_an_inherited_table() {
        let pb = Playbook::parse(NULLS, PathBuf::from(".")).unwrap();
        let b = pb.resolve_seat("b").unwrap();
        let meta = b.meta.unwrap();
        assert_eq!(meta["extraArgs"], json!({"strict-mcp-config": null}));
        assert_eq!(
            meta["claudeCode"]["options"]["extraArgs"]["strict-mcp-config"], "x",
            "defaults keep their value for seats that do not override it"
        );
    }

    #[test]
    fn at_null_elsewhere_stays_a_string() {
        let mut pb = Playbook::parse(NULLS, PathBuf::from(".")).unwrap();
        pb.seats[0].settings.env.insert("E".into(), "@null".into());
        let a = pb.resolve_seat("a").unwrap();
        assert_eq!(a.env["E"], "@null");
    }

    #[test]
    fn card_files_join_in_order_without_html_comments() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("a.md"),
            "<!-- maintainer note -->\nFirst.\n\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("b.md"),
            "Second <!-- inline -->part.\n<!--\nmulti\nline\n-->\n",
        )
        .unwrap();
        let pb = Playbook::parse(
            r#"
schema = "hive.playbook/1"
name = "cards"
[roles.worker]
card = "role text"
[[seats]]
name = "a"
role = "worker"
card_files = ["a.md", "b.md"]
[[seats]]
name = "b"
role = "worker"
"#,
            dir.path().to_path_buf(),
        )
        .unwrap();
        let a = pb.resolve_seat("a").unwrap();
        assert_eq!(
            a.card,
            Some(CardSource::Files(vec![
                dir.path().join("a.md"),
                dir.path().join("b.md")
            ]))
        );
        assert_eq!(a.card.unwrap().read().unwrap(), "First.\n\nSecond part.");
        let b = pb.resolve_seat("b").unwrap();
        assert_eq!(b.card.unwrap().read().unwrap(), "role text");
    }

    #[test]
    fn strip_html_comments_keeps_an_unclosed_one() {
        assert_eq!(strip_html_comments("a<!--x-->b<!--y"), "ab<!--y");
        assert_eq!(strip_html_comments("<!---->"), "");
    }

    #[test]
    fn render_launch_fills_mcp_and_env_and_reports_long_values() {
        let pb = Playbook::parse(
            r#"
schema = "hive.playbook/1"
name = "launch"
[defaults]
mcp = [{ name = "b", url = "{base}/{name}", headers = [{ name = "Authorization", value = "Bearer {tok}" }], keep = "{{literal}}" }]
env = { KEY = "{tok}", ROLE = "{role}" }
[[seats]]
name = "a"
role = "worker"
"#,
            PathBuf::from("."),
        )
        .unwrap();
        let mut seat = pb.resolve_seat("a").unwrap();
        let ctx = Context::new()
            .set("base", "http://x")
            .set("tok", "long-secret")
            .set("name", "a")
            .set("role", "worker");
        let roots = BTreeSet::from(["base".to_string(), "tok".to_string()]);
        let mut used = seat.render_launch(&ctx, &roots);
        used.sort();
        assert_eq!(seat.mcp[0]["url"], "http://x/a");
        assert_eq!(seat.mcp[0]["headers"][0]["value"], "Bearer long-secret");
        assert_eq!(seat.mcp[0]["keep"], "{literal}");
        assert_eq!(seat.env["KEY"], "long-secret");
        assert_eq!(seat.env["ROLE"], "worker");
        assert_eq!(used, ["http://x", "long-secret"]);
    }

    #[test]
    fn flags_accept_bools_numbers_words_braces_and_negation() {
        let vars: BTreeMap<String, Value> = [
            ("t", json!(true)),
            ("f", json!(false)),
            ("one", json!(1)),
            ("zero", json!(0)),
            ("yes", json!("Yes")),
            ("no", json!("no")),
            ("obj", json!({"a": 1})),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        for (expr, on) in [
            ("t", true),
            ("f", false),
            ("one", true),
            ("zero", false),
            ("yes", true),
            ("{yes}", true),
            ("no", false),
            ("obj", false),
            ("missing", false),
            ("!missing", true),
            ("! t", false),
        ] {
            assert_eq!(flag_on(&vars, expr), on, "{expr}");
        }
    }
}
