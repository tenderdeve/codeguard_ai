//! Static checks on a playbook: schema, seats, phase references and the
//! variables every template uses.

use std::collections::BTreeSet;

use crate::playbook::{
    CardMode, CardSource, Launch, PhaseSpec, Playbook, SCHEMA, launch_templates, phase_prompt_refs,
};
use crate::template::Template;

/// Variables every template can use.
pub const GLOBAL_VARS: &[&str] = &["brief", "workspace", "playbook", "phase", "roster"];
/// Variables a template rendered for one seat can use.
pub const SEAT_VARS: &[&str] = &["name", "role", "model", "since", "others", "seats"];
pub const HOST_VARS: &[&str] = &["tick", "max_ticks", "width", "pending"];
pub const TURN_VARS: &[&str] = &["instruction", "pending", "pending_note"];
/// Seat variables `mcp` and `env` templates can use (they render at launch).
pub const LAUNCH_VARS: &[&str] = &["name", "role", "model"];
pub const LEDGER_VARS: &[&str] = &["ledger", "ledger_count"];
pub const CHECK_VARS: &[&str] = &["gaps"];
/// Variables the appeal, falsify and judge prompts get.
pub const ENTRY_VARS: &[&str] = &["entries"];
pub const APPEAL_JUDGE_VARS: &[&str] = &["appeals"];
/// Files every run directory already holds (plus `acp-<seat>.jsonl`).
pub const RESERVED_FILES: &[&str] = &["run.json", "events.jsonl", "timeline.json", "room.jsonl"];
const RESERVED_SEATS: &[&str] = &["system", "conductor"];

#[derive(Debug, Default, Clone)]
pub struct Validation {
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

impl Validation {
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }
}

fn label(pb: &Playbook, i: usize) -> String {
    let phase = &pb.phases[i];
    match &phase.id {
        Some(id) => format!("phases[{i}] ({} {id:?})", phase.kind),
        None => format!("phases[{i}] ({})", phase.kind),
    }
}

struct Scope<'a> {
    pb: &'a Playbook,
    globals: BTreeSet<String>,
}

impl Scope<'_> {
    /// Checks one template against the globals, the seat variables shared by
    /// every seat in `seats`, and `extra`.
    fn check(
        &self,
        out: &mut Validation,
        at: &str,
        field: &str,
        prompt: &str,
        seats: &[String],
        extra: &[&str],
    ) {
        let Some(source) = self.pb.prompts.get(prompt) else {
            return;
        };
        let template = Template::parse(source);
        for var in template.vars() {
            let root = var.root();
            if self.globals.contains(root) || extra.contains(&root) {
                continue;
            }
            if !seats.is_empty() && SEAT_VARS.contains(&root) {
                continue;
            }
            let missing: Vec<&str> = seats
                .iter()
                .filter(|s| self.pb.seat(s).is_none_or(|spec| !spec.defines(var)))
                .map(String::as_str)
                .collect();
            if seats.is_empty() || !missing.is_empty() {
                let why = if seats.is_empty() || missing.len() == seats.len() {
                    "which is not defined".to_string()
                } else {
                    format!("which seat {} does not define", missing.join(", "))
                };
                out.errors.push(format!(
                    "{at}: {field} {prompt:?} uses {{{}}}, {why}",
                    var.display()
                ));
            }
        }
    }
}

pub fn validate(pb: &Playbook) -> Validation {
    let mut out = Validation::default();
    let seat_flags = pb
        .seats
        .iter()
        .chain(&pb.disabled_seats)
        .filter_map(|s| s.when.as_deref().map(|w| (format!("seat {:?}", s.name), w)));
    let phase_flags = pb.phases.iter().chain(&pb.disabled_phases).filter_map(|p| {
        let label = match &p.id {
            Some(id) => format!("phase {id:?}"),
            None => format!("a {} phase", p.kind),
        };
        p.when.as_deref().map(|w| (label, w))
    });
    for (what, when) in seat_flags.chain(phase_flags) {
        let name = crate::playbook::flag_name(when);
        if !pb.vars.contains_key(name) {
            out.warnings.push(format!(
                "{what}: when flag {name:?} is not a variable, so it reads as off"
            ));
        }
    }
    if pb.schema != SCHEMA {
        out.errors
            .push(format!("schema: expected {SCHEMA:?}, got {:?}", pb.schema));
    }
    if pb.name.trim().is_empty() {
        out.errors.push("name: must not be empty".into());
    }
    out.errors.extend(pb.seat_errors.iter().cloned());
    check_seats(pb, &mut out);
    out.errors.extend(pb.phase_errors.iter().cloned());
    if pb.phases.is_empty() {
        out.errors
            .push("phases: at least one phase is required".into());
    }
    check_phases(pb, &mut out);
    check_rules(pb, &mut out);
    out
}

/// The widest `quote_window` and the largest `quote_max_bytes` allowed.
pub const MAX_QUOTE_WINDOW: usize = 200;
pub const MAX_QUOTE_BYTES: u64 = 64 << 20;

fn check_rules(pb: &Playbook, out: &mut Validation) {
    let rules = &pb.rules;
    for name in &rules.verifiers {
        if !crate::verify::VERIFIERS.contains(&name.as_str()) {
            out.errors.push(format!(
                "rules.verifiers: unknown verifier {name:?}; expected one of {}",
                crate::verify::VERIFIERS.join(", ")
            ));
        }
    }
    if let Some(w) = rules.quote_window
        && w > MAX_QUOTE_WINDOW
    {
        out.errors.push(format!(
            "rules.quote_window must be at most {MAX_QUOTE_WINDOW}, got {w}"
        ));
    }
    if let Some(b) = rules.quote_max_bytes
        && (b == 0 || b > MAX_QUOTE_BYTES)
    {
        out.errors.push(format!(
            "rules.quote_max_bytes must be between 1 and {MAX_QUOTE_BYTES}, got {b}"
        ));
    }
    let quoting = rules.verifier_names().iter().any(|n| n == "quote_exists");
    if !quoting && rules.verifiers.iter().any(|n| n == "quote_required") {
        out.errors
            .push("rules.verifiers: quote_required needs quote_exists".into());
    }
    if !quoting && (rules.quote_window.is_some() || rules.quote_max_bytes.is_some()) {
        out.warnings.push(
            "rules: quote_window and quote_max_bytes only apply with the quote_exists verifier"
                .into(),
        );
    }
    if rules.max_objections_per_target == Some(0) {
        out.errors
            .push("rules.max_objections_per_target must be at least 1".into());
    }
    let ledgers: Vec<&PhaseSpec> = pb.phases.iter().filter(|p| p.kind == "ledger").collect();
    if rules.rank_floor {
        if !ledgers.iter().any(|p| p.rank_field.is_some()) {
            out.errors
                .push("rules.rank_floor needs a ledger phase with a rank_field".into());
        }
        if !pb.phases.iter().any(|p| p.kind == "check") {
            out.warnings
                .push("rules.rank_floor: no check phase enforces it".into());
        }
    }
    if rules.concession_needs_evidence
        && !ledgers
            .iter()
            .any(|p| p.rank_field.is_some() || p.status_field.is_some())
    {
        out.errors.push(
            "rules.concession_needs_evidence needs a ledger phase with a rank_field or status_field"
                .into(),
        );
    }
}

/// The longest any timeout or grace period may be.
pub const MAX_SECONDS: f64 = 7.0 * 24.0 * 3600.0;

fn check_seconds(out: &mut Validation, at: &str, name: &str, value: f64) {
    if !(value.is_finite() && value > 0.0 && value <= MAX_SECONDS) {
        out.errors.push(format!(
            "{at}: {name} must be a finite number of seconds > 0 and <= {MAX_SECONDS}, got {value:?}"
        ));
    }
}

fn check_seats(pb: &Playbook, out: &mut Validation) {
    let run = &pb.defaults.run;
    for (name, value) in [
        ("cancel_grace", run.cancel_grace),
        ("kill_grace", run.kill_grace),
        ("startup_timeout", run.startup_timeout),
    ] {
        if let Some(value) = value {
            check_seconds(out, "defaults", name, value);
        }
    }
    if pb.seats.is_empty() && pb.seat_errors.is_empty() {
        out.errors
            .push("seats: at least one seat is required".into());
    }
    if pb.serve.max_items == Some(0) {
        out.errors.push("serve.max_items must be at least 1".into());
    }
    let mut seen = BTreeSet::new();
    for (i, spec) in pb.seats.iter().enumerate() {
        let at = match &spec.item {
            Some(item) => format!("seats[{i}] ({}, {}[{}])", spec.name, item.from, item.index),
            None => format!("seats[{i}] ({})", spec.name),
        };
        if !seen.insert(spec.name.as_str()) {
            out.errors
                .push(format!("{at}: duplicate seat name {:?}", spec.name));
        }
        let valid = !spec.name.is_empty()
            && spec
                .name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        if !valid {
            out.errors.push(format!(
                "{at}: seat names use only letters, digits, '-' and '_'"
            ));
        }
        if RESERVED_SEATS.contains(&spec.name.as_str()) {
            out.errors
                .push(format!("{at}: {:?} is reserved", spec.name));
        }
        if spec.role.trim().is_empty() {
            out.errors.push(format!("{at}: role must not be empty"));
        }
        let seat = pb.resolve(spec);
        if let Launch::Command(argv) = &seat.launch
            && argv.first().is_none_or(|p| p.is_empty())
        {
            out.errors.push(format!("{at}: command must not be empty"));
        }
        if let Some(CardSource::Files(paths)) = &seat.card {
            for path in paths {
                if !path.is_file() {
                    out.errors
                        .push(format!("{at}: card_file {} not found", path.display()));
                }
                let inside = path.strip_prefix(&pb.base_dir).ok().filter(|rel| {
                    !rel.components()
                        .any(|c| matches!(c, std::path::Component::ParentDir))
                });
                if inside.is_none() {
                    let shown = path.strip_prefix(&pb.base_dir).unwrap_or(path);
                    out.warnings.push(format!(
                        "{at}: card_file {:?} is outside the playbook directory",
                        shown.display().to_string()
                    ));
                }
            }
        }
        if spec.settings.card_file.is_some() && spec.settings.card_files.is_some() {
            out.errors
                .push(format!("{at}: set card_file or card_files, not both"));
        }
        if seat.card_mode == CardMode::System
            && seat.launch != Launch::Preset(crate::AgentPreset::Claude)
        {
            out.warnings.push(format!(
                "{at}: card_mode \"system\" relies on claude-agent-acp's _meta.systemPrompt; \
                 this agent may ignore it"
            ));
        }
        for (name, value) in [
            ("turn_timeout", seat.turn_timeout),
            ("wrap_up_timeout", seat.wrap_up_timeout),
        ] {
            check_seconds(out, &at, name, value);
        }
        for (field, template) in launch_templates(&seat) {
            for var in template.vars() {
                let root = var.root();
                let known = (GLOBAL_VARS.contains(&root) && root != "phase")
                    || LAUNCH_VARS.contains(&root)
                    || pb.vars.contains_key(root)
                    || spec.defines(var);
                if !known {
                    out.errors.push(format!(
                        "{at}: {field} uses {{{}}}, which is not defined",
                        var.display()
                    ));
                }
            }
        }
        if spec.item.is_some()
            && let Some(Ok(card)) = seat.card.as_ref().map(CardSource::read)
        {
            for var in Template::parse(&card).vars() {
                if var.root() == "item" && !spec.defines(var) {
                    out.errors.push(format!(
                        "{at}: card uses {{{}}}, which its row does not define",
                        var.display()
                    ));
                }
            }
        }
        for (k, entry) in seat.mcp.iter().enumerate() {
            if entry.get("name").and_then(|n| n.as_str()).is_none() {
                out.errors.push(format!("{at}: mcp[{k}] needs a \"name\""));
            } else if entry.get("name").and_then(|n| n.as_str()) == Some("room") {
                out.errors.push(format!(
                    "{at}: mcp[{k}] is named \"room\", which is the harness's own server"
                ));
            }
        }
    }
    let seated: BTreeSet<&str> = pb
        .seats
        .iter()
        .chain(&pb.disabled_seats)
        .map(|s| s.role.as_str())
        .collect();
    for role in pb.roles.keys() {
        if !seated.contains(role.as_str()) {
            out.warnings
                .push(format!("roles.{role}: no seat has this role"));
        }
    }
}

fn check_selector(pb: &Playbook, at: &str, phase: &PhaseSpec, out: &mut Validation) {
    for name in phase.seat.iter().chain(&phase.seats) {
        if pb.seat(name).is_some() {
            continue;
        }
        match pb.disabled_seats.iter().find(|s| &s.name == name) {
            Some(off) => out.errors.push(format!(
                "{at}: seat {name:?} is disabled (when = {:?})",
                off.when.as_deref().unwrap_or_default()
            )),
            None => match pb
                .seat_defs
                .iter()
                .find(|s| &s.name == name && s.from.is_some())
            {
                Some(t) => out.errors.push(format!(
                    "{at}: seat {name:?} is a seat template; select its role {:?}",
                    t.role
                )),
                None => out
                    .errors
                    .push(format!("{at}: seat {name:?} is not a seat")),
            },
        }
    }
    let mut off_roles: Vec<&str> = Vec::new();
    for role in &phase.roles {
        if pb.seats.iter().any(|s| &s.role == role) {
            continue;
        }
        if !pb.seat_errors.is_empty()
            && pb
                .seat_defs
                .iter()
                .any(|s| s.from.is_some() && &s.role == role)
        {
            continue;
        }
        if disabled_role(pb, role) {
            off_roles.push(role);
        } else {
            out.errors.push(format!("{at}: no seat has role {role:?}"));
        }
    }
    if !off_roles.is_empty() && pb.select(phase).is_empty() {
        let which = match off_roles.as_slice() {
            [one] => format!("role {one} has none"),
            many => format!("roles {} have none", many.join(", ")),
        };
        out.errors
            .push(format!("{at}: selects no enabled seat ({which})"));
    }
}

/// The index of a report phase `seat` writes.
fn report_writer(pb: &Playbook, seat: &str) -> Option<usize> {
    pb.phases
        .iter()
        .position(|p| p.kind == "report" && pb.select(p).first().is_some_and(|s| s == seat))
}

/// The latest ledger phase, or an error that there is none.
fn needs_ledger<'a>(
    at: &str,
    ledger: Option<&'a PhaseSpec>,
    out: &mut Validation,
) -> Option<&'a PhaseSpec> {
    if ledger.is_none() {
        let kind = at
            .split_once('(')
            .and_then(|(_, r)| r.split([' ', ')']).next())
            .unwrap_or("this phase");
        out.errors
            .push(format!("{at}: {kind} needs an earlier ledger phase"));
    }
    ledger
}

/// `select` must pick something, and what it names must exist in the ledger.
fn check_select(
    at: &str,
    select: &crate::playbook::Select,
    ledger: Option<&PhaseSpec>,
    out: &mut Validation,
) {
    if select.is_empty() {
        out.errors.push(format!(
            "{at}: select picks nothing; set ranks, field + values, lowered, rejected or disputed"
        ));
    }
    if select.field.is_some() != !select.values.is_empty() {
        out.errors
            .push(format!("{at}: select.field and select.values go together"));
    }
    let Some(ledger) = ledger else { return };
    if !select.ranks.is_empty() || select.lowered {
        if ledger.rank_field.is_none() {
            out.errors.push(format!(
                "{at}: select by rank or lowered needs a ledger rank_field"
            ));
        } else {
            for rank in &select.ranks {
                if !ledger
                    .rank_order
                    .iter()
                    .any(|r| r.eq_ignore_ascii_case(rank))
                {
                    out.errors.push(format!(
                        "{at}: select.ranks: {rank:?} is not in the ledger's rank_order ({})",
                        ledger.rank_order.join(", ")
                    ));
                }
            }
        }
    }
    if select.rejected && (ledger.status_field.is_none() || ledger.reject_values.is_empty()) {
        out.errors.push(format!(
            "{at}: select.rejected needs a ledger status_field and reject_values"
        ));
    }
}

/// True when every seat of `role` was dropped by a `when` flag.
fn disabled_role(pb: &Playbook, role: &str) -> bool {
    !pb.seats.iter().any(|s| s.role == role) && pb.disabled_seats.iter().any(|s| s.role == role)
}

fn require(at: &str, field: &str, value: bool, out: &mut Validation) {
    if !value {
        out.errors.push(format!("{at}: `{field}` is required"));
    }
}

fn check_phases(pb: &Playbook, out: &mut Validation) {
    let mut scope = Scope {
        pb,
        globals: GLOBAL_VARS
            .iter()
            .map(|s| s.to_string())
            .chain(pb.vars.keys().cloned())
            .collect(),
    };
    if let Some(src) = &pb.defaults.run.wrap_up {
        let template = Template::parse(src);
        for var in template.vars() {
            let root = var.root();
            let ok = scope.globals.contains(root)
                || SEAT_VARS.contains(&root)
                || pb.seats.iter().all(|s| s.defines(var));
            if !ok {
                out.errors.push(format!(
                    "defaults.wrap_up uses {{{}}}, which is not defined for every seat",
                    var.display()
                ));
            }
        }
    }
    let mut ids = BTreeSet::new();
    let mut outputs: std::collections::BTreeMap<String, usize> = Default::default();
    let mut used = BTreeSet::new();
    let mut ledger_seen = false;
    let mut last_ledger: Option<&PhaseSpec> = None;
    let mut report_seat: Option<String> = None;
    for i in 0..pb.phases.len() {
        let phase = &pb.phases[i];
        if !crate::playbook::PHASE_KINDS.contains(&phase.kind.as_str()) {
            continue;
        }
        let at = label(pb, i);
        if !ids.insert(pb.phase_id(i)) {
            out.errors
                .push(format!("{at}: duplicate phase id {:?}", pb.phase_id(i)));
        }
        for (field, name) in phase_prompt_refs(phase) {
            used.insert(name.clone());
            if !pb.prompts.contains_key(&name) {
                out.errors.push(format!(
                    "{at}: {field} refers to prompt {name:?}, which is not in [prompts]"
                ));
            }
        }
        let output = phase.output.clone().or_else(|| match phase.kind.as_str() {
            "ledger" => Some("ledger.json".to_string()),
            "report" => Some("report.md".to_string()),
            _ => None,
        });
        if let Some(output) = output {
            let plain =
                !output.is_empty() && !output.starts_with('.') && !output.contains(['/', '\\']);
            let reserved = RESERVED_FILES.contains(&output.as_str())
                || (output.starts_with("acp-") && output.ends_with(".jsonl"));
            if !plain {
                out.errors.push(format!(
                    "{at}: output {output:?} must be a plain file name inside the run directory"
                ));
            } else if reserved {
                out.errors.push(format!(
                    "{at}: output {output:?} is a file the harness writes"
                ));
            } else if let Some(first) = outputs.get(&output) {
                out.errors.push(format!(
                    "{at}: output {output:?} is already written by phases[{first}]"
                ));
            } else {
                outputs.insert(output, i);
            }
        }
        if phase.width == Some(0) {
            out.errors.push(format!("{at}: width must be at least 1"));
        }
        check_selector(pb, &at, phase, out);
        let seats = pb.select(phase);
        let single = |out: &mut Validation| -> Option<String> {
            match seats.as_slice() {
                [one] => Some(one.clone()),
                [] => {
                    out.errors.push(format!("{at}: `seat` is required"));
                    None
                }
                _ => {
                    out.errors
                        .push(format!("{at}: needs exactly one seat, got {}", seats.len()));
                    None
                }
            }
        };
        match phase.kind.as_str() {
            "prompt" | "blind" | "round" => {
                require(&at, "prompt", phase.prompt.is_some(), out);
                if seats.is_empty()
                    && pb.seat_errors.is_empty()
                    && out.errors.iter().all(|e| !e.starts_with(&at))
                {
                    out.errors.push(format!(
                        "{at}: select seats with `seat`, `seats` or `roles`"
                    ));
                }
                if let Some(p) = &phase.prompt {
                    let plain: Vec<String> = seats
                        .iter()
                        .filter(|s| {
                            pb.seat(s)
                                .is_some_and(|spec| !phase.role_prompts.contains_key(&spec.role))
                        })
                        .cloned()
                        .collect();
                    let targets = if phase.kind == "round" {
                        &plain
                    } else {
                        &seats
                    };
                    if !targets.is_empty() {
                        scope.check(out, &at, "prompt", p, targets, &[]);
                    }
                }
                for (k, p) in phase.followups.iter().enumerate() {
                    scope.check(out, &at, &format!("followups[{k}]"), p, &seats, &[]);
                }
                for (role, p) in &phase.role_prompts {
                    let of_role: Vec<String> = seats
                        .iter()
                        .filter(|s| pb.seat(s).is_some_and(|spec| &spec.role == role))
                        .cloned()
                        .collect();
                    if of_role.is_empty() {
                        if !disabled_role(pb, role) {
                            out.warnings.push(format!(
                                "{at}: role_prompts.{role}: no selected seat has this role"
                            ));
                        }
                    } else {
                        scope.check(out, &at, &format!("role_prompts.{role}"), p, &of_role, &[]);
                    }
                }
                if let Some(reveal) = &phase.reveal
                    && reveal != "auto"
                    && reveal != "manual"
                {
                    out.errors.push(format!(
                        "{at}: reveal must be \"auto\" or \"manual\", got {reveal:?}"
                    ));
                }
                if let Some(name) = &phase.capture {
                    if seats.len() > 1 {
                        out.errors.push(format!(
                            "{at}: capture needs exactly one seat, got {}",
                            seats.len()
                        ));
                    }
                    let builtin = GLOBAL_VARS
                        .iter()
                        .chain(SEAT_VARS)
                        .chain(LEDGER_VARS)
                        .chain(&["report", "appeals", "rulings", "entries"])
                        .any(|v| v == name);
                    if builtin {
                        out.errors.push(format!(
                            "{at}: capture {name:?} would shadow a built-in variable"
                        ));
                    }
                }
            }
            "discuss" => {
                require(&at, "host", phase.host.is_some(), out);
                require(&at, "host_prompt", phase.host_prompt.is_some(), out);
                require(&at, "turn_prompt", phase.turn_prompt.is_some(), out);
                if phase.max_ticks == Some(0) {
                    out.errors
                        .push(format!("{at}: max_ticks must be at least 1"));
                }
                if seats.is_empty()
                    && pb.seat_errors.is_empty()
                    && out.errors.iter().all(|e| !e.starts_with(&at))
                {
                    out.errors
                        .push(format!("{at}: select speakers with `seats` or `roles`"));
                }
                if let Some(host) = &phase.host {
                    match pb.seat(host) {
                        None => out
                            .errors
                            .push(format!("{at}: host {host:?} is not a seat")),
                        Some(_) => {
                            if seats.contains(host) {
                                out.warnings
                                    .push(format!("{at}: host {host:?} is also a speaker"));
                            }
                            if let Some(p) = &phase.host_prompt {
                                let host = [host.clone()];
                                scope.check(out, &at, "host_prompt", p, &host, HOST_VARS);
                            }
                        }
                    }
                }
                if let Some(p) = &phase.turn_prompt {
                    scope.check(out, &at, "turn_prompt", p, &seats, TURN_VARS);
                }
                if let Some(p) = &phase.pending_prompt {
                    scope.check(out, &at, "pending_prompt", p, &seats, &["pending"]);
                }
                for (role, p) in &phase.role_extra {
                    let of_role: Vec<String> = seats
                        .iter()
                        .filter(|s| pb.seat(s).is_some_and(|spec| &spec.role == role))
                        .cloned()
                        .collect();
                    if of_role.is_empty() {
                        if !disabled_role(pb, role) {
                            out.warnings
                                .push(format!("{at}: role_extra.{role}: no speaker has this role"));
                        }
                    } else {
                        scope.check(
                            out,
                            &at,
                            &format!("role_extra.{role}"),
                            p,
                            &of_role,
                            TURN_VARS,
                        );
                    }
                }
            }
            "ledger" => {
                require(&at, "prompt", phase.prompt.is_some(), out);
                if let Some(seat) = single(out) {
                    let seat = [seat];
                    for (field, p) in [
                        ("prompt", &phase.prompt),
                        ("repair_prompt", &phase.repair_prompt),
                    ] {
                        if let Some(p) = p {
                            scope.check(out, &at, field, p, &seat, &[]);
                        }
                    }
                    if let Some(p) = &phase.fix_prompt {
                        scope.check(out, &at, "fix_prompt", p, &seat, CHECK_VARS);
                    }
                }
                if phase.account_room == Some(true) {
                    for (field, set) in [
                        ("source_field", phase.source_field.is_some()),
                        ("fix_prompt", phase.fix_prompt.is_some()),
                    ] {
                        if !set {
                            out.errors
                                .push(format!("{at}: account_room needs a {field}"));
                        }
                    }
                    if phase.key.as_deref() == Some(crate::accounting::DROPPED_KEY) {
                        out.errors.push(format!(
                            "{at}: key {:?} is where account_room reads dropped claims",
                            crate::accounting::DROPPED_KEY
                        ));
                    }
                } else if phase.fix_prompt.is_some() {
                    out.errors
                        .push(format!("{at}: fix_prompt needs account_room = true"));
                }
                if phase.rank_field.is_some() && phase.rank_order.is_empty() {
                    out.errors
                        .push(format!("{at}: rank_field needs a non-empty rank_order"));
                }
                if phase.rank_field.is_none() && !phase.rank_order.is_empty() {
                    out.errors
                        .push(format!("{at}: rank_order needs a rank_field"));
                }
                if phase.status_field.is_none() && !phase.reject_values.is_empty() {
                    out.errors
                        .push(format!("{at}: reject_values needs a status_field"));
                }
                for (name, field) in [
                    ("id_field", &phase.id_field),
                    ("rank_field", &phase.rank_field),
                    ("support_field", &phase.support_field),
                    ("author_field", &phase.author_field),
                    ("source_field", &phase.source_field),
                    ("status_field", &phase.status_field),
                ] {
                    if let Some(field) = field
                        && ["history", "marks"].contains(&field.as_str())
                    {
                        out.errors.push(format!(
                            "{at}: {name} {field:?} is a field the harness writes"
                        ));
                    }
                }
                if let Some(restored) = &phase.restored_status
                    && phase
                        .reject_values
                        .iter()
                        .any(|r| r.trim().eq_ignore_ascii_case(restored.trim()))
                {
                    out.errors.push(format!(
                        "{at}: restored_status {restored:?} is one of reject_values"
                    ));
                }
                ledger_seen = true;
                last_ledger = Some(phase);
                scope
                    .globals
                    .extend(LEDGER_VARS.iter().map(|s| s.to_string()));
            }
            "appeal" => {
                require(&at, "prompt", phase.prompt.is_some(), out);
                require(&at, "judge", phase.judge.is_some(), out);
                require(&at, "judge_prompt", phase.judge_prompt.is_some(), out);
                let ledger = needs_ledger(&at, last_ledger, out);
                if let Some(select) = &phase.select {
                    check_select(&at, select, ledger, out);
                } else if let Some(ledger) = ledger
                    && ledger.rank_field.is_none()
                    && ledger.status_field.is_none()
                {
                    out.errors.push(format!(
                        "{at}: appeal picks lowered or rejected entries, which needs a ledger \
                         rank_field or status_field (or set `select`)"
                    ));
                }
                let appellants: Vec<String> = if seats.is_empty() {
                    pb.seats.iter().map(|s| s.name.clone()).collect()
                } else {
                    seats.clone()
                };
                for (field, p) in [
                    ("prompt", &phase.prompt),
                    ("repair_prompt", &phase.repair_prompt),
                ] {
                    if let Some(p) = p {
                        scope.check(out, &at, field, p, &appellants, ENTRY_VARS);
                    }
                }
                if let Some(judge) = &phase.judge {
                    if pb.seat(judge).is_none() {
                        out.errors
                            .push(format!("{at}: judge {judge:?} is not a seat"));
                    } else {
                        if let Some(p) = &phase.judge_prompt {
                            scope.check(
                                out,
                                &at,
                                "judge_prompt",
                                p,
                                std::slice::from_ref(judge),
                                APPEAL_JUDGE_VARS,
                            );
                        }
                        if let Some(p) = &phase.repair_prompt {
                            scope.check(
                                out,
                                &at,
                                "repair_prompt",
                                p,
                                std::slice::from_ref(judge),
                                APPEAL_JUDGE_VARS,
                            );
                        }
                        if let Some(k) = report_writer(pb, judge) {
                            out.warnings.push(format!(
                                "{at}: judge {judge:?} also writes the report (phases[{k}])"
                            ));
                        }
                    }
                }
                scope.globals.insert("appeals".into());
            }
            "falsify" => {
                require(&at, "prompt", phase.prompt.is_some(), out);
                require(&at, "select", phase.select.is_some(), out);
                if phase.seat.is_none() && phase.seats.is_empty() && phase.roles.is_empty() {
                    out.errors.push(format!(
                        "{at}: select falsifiers with `seat`, `seats` or `roles`"
                    ));
                }
                let ledger = needs_ledger(&at, last_ledger, out);
                if let Some(select) = &phase.select {
                    check_select(&at, select, ledger, out);
                }
                let on_broken = phase.on_broken.as_deref().unwrap_or("flag");
                if !["flag", "lower", "set"].contains(&on_broken) {
                    out.errors.push(format!(
                        "{at}: on_broken must be \"flag\", \"lower\" or \"set\", got {on_broken:?}"
                    ));
                }
                if on_broken == "set"
                    && phase.broken_rank.is_none()
                    && phase.broken_status.is_none()
                {
                    out.errors.push(format!(
                        "{at}: on_broken = \"set\" needs broken_rank or broken_status"
                    ));
                }
                if phase.broken_status.is_some() && on_broken != "set" {
                    out.warnings.push(format!(
                        "{at}: broken_status only applies with on_broken = \"set\""
                    ));
                }
                if let Some(ledger) = ledger {
                    let ranked = ledger.rank_field.is_some();
                    if phase.broken_status.is_some() && ledger.status_field.is_none() {
                        out.errors
                            .push(format!("{at}: broken_status needs a ledger status_field"));
                    }
                    if on_broken == "lower" && !ranked {
                        out.errors.push(format!(
                            "{at}: on_broken = \"lower\" needs a ledger rank_field"
                        ));
                    }
                    if let Some(rank) = &phase.broken_rank
                        && ranked
                        && !ledger
                            .rank_order
                            .iter()
                            .any(|r| r.eq_ignore_ascii_case(rank))
                    {
                        out.errors.push(format!(
                            "{at}: broken_rank {rank:?} is not in the ledger's rank_order ({})",
                            ledger.rank_order.join(", ")
                        ));
                    }
                }
                if phase.broken_rank.is_some() && on_broken == "flag" {
                    out.warnings.push(format!(
                        "{at}: broken_rank only applies with on_broken = \"lower\" or \"set\""
                    ));
                }
                for (field, p) in [
                    ("prompt", &phase.prompt),
                    ("repair_prompt", &phase.repair_prompt),
                ] {
                    if let Some(p) = p
                        && !seats.is_empty()
                    {
                        scope.check(out, &at, field, p, &seats, ENTRY_VARS);
                    }
                }
            }
            "judge" => {
                require(&at, "prompt", phase.prompt.is_some(), out);
                let ledger = needs_ledger(&at, last_ledger, out);
                if let Some(select) = &phase.select {
                    check_select(&at, select, ledger, out);
                }
                if let Some(seat) = single(out) {
                    if let Some(k) = report_writer(pb, &seat) {
                        out.errors.push(format!(
                            "{at}: seat {seat:?} also writes the report (phases[{k}]); the judge \
                             must be independent of it"
                        ));
                    }
                    let seat = [seat];
                    for (field, p) in [
                        ("prompt", &phase.prompt),
                        ("repair_prompt", &phase.repair_prompt),
                    ] {
                        if let Some(p) = p {
                            scope.check(out, &at, field, p, &seat, ENTRY_VARS);
                        }
                    }
                }
                scope.globals.insert("rulings".into());
            }
            "report" => {
                require(&at, "prompt", phase.prompt.is_some(), out);
                if let Some(seat) = single(out) {
                    let seat = [seat];
                    for (field, p) in [
                        ("prompt", &phase.prompt),
                        ("ledger_prompt", &phase.ledger_prompt),
                    ] {
                        if let Some(p) = p {
                            scope.check(out, &at, field, p, &seat, &[]);
                        }
                    }
                    report_seat = Some(seat[0].clone());
                }
                scope.globals.insert("report".into());
            }
            "check" => {
                require(&at, "fix_prompt", phase.fix_prompt.is_some(), out);
                if !ledger_seen {
                    out.errors
                        .push(format!("{at}: check needs an earlier ledger phase"));
                }
                match (&report_seat, seats.first()) {
                    (None, _) => out
                        .errors
                        .push(format!("{at}: check needs an earlier report phase")),
                    (Some(report), seat) => {
                        let seat = [seat.cloned().unwrap_or_else(|| report.clone())];
                        if let Some(p) = &phase.fix_prompt {
                            scope.check(out, &at, "fix_prompt", p, &seat, CHECK_VARS);
                        }
                    }
                }
                if phase.min_support == Some(0) {
                    out.errors
                        .push(format!("{at}: min_support must be at least 1"));
                }
            }
            _ => {}
        }
        if let Some(name) = &phase.capture {
            scope.globals.insert(name.clone());
        }
    }
    for phase in &pb.disabled_phases {
        used.extend(phase_prompt_refs(phase).into_iter().map(|(_, name)| name));
    }
    for name in pb.prompts.keys() {
        if !used.contains(name) {
            out.warnings
                .push(format!("prompts.{name}: not used by any phase"));
        }
    }
}
