//! `hive dry-run`: the resolved seats and every prompt each phase would
//! send, with the variables known before the run filled in. Values that only
//! exist at run time render as `<name>`.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;

use serde_json::{Value, json};

use crate::playbook::{CardMode, CardSource, PhaseSpec, Playbook};
use crate::template::Context;

pub struct DryRunOptions<'a> {
    pub workspace: Option<&'a Path>,
    pub brief: Option<&'a str>,
    pub vars: &'a BTreeMap<String, Value>,
}

fn indent(text: &str) -> String {
    text.lines()
        .map(|l| {
            if l.is_empty() {
                String::new()
            } else {
                format!("    {l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn secs(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{value}s")
    } else {
        format!("{value:.1}s")
    }
}

struct Dry<'a> {
    pb: &'a Playbook,
    globals: BTreeMap<String, Value>,
}

impl Dry<'_> {
    fn ctx(&self, phase: &str, seat: &str, peers: &[String], extra: &[(&str, &str)]) -> Context {
        let mut globals = self.globals.clone();
        globals.insert("phase".into(), json!(phase));
        let Some(s) = self.pb.resolve_seat(seat) else {
            return Context::new().with_placeholders().layer(globals);
        };
        let mut vars = s.var_layer();
        let others: Vec<&str> = peers
            .iter()
            .filter(|p| *p != seat)
            .map(String::as_str)
            .collect();
        let seats: Vec<String> = peers
            .iter()
            .filter_map(|p| self.pb.seat(p).map(|spec| format!("{p} ({})", spec.role)))
            .collect();
        vars.insert("name".into(), json!(seat));
        vars.insert("role".into(), json!(s.role));
        vars.insert("others".into(), json!(others.join(", ")));
        vars.insert("seats".into(), json!(seats.join(", ")));
        if let Some(model) = &s.model {
            vars.insert("model".into(), json!(model));
        }
        let extra: BTreeMap<String, Value> = extra
            .iter()
            .map(|(k, v)| (k.to_string(), json!(v)))
            .collect();
        Context::new()
            .with_placeholders()
            .layer(globals)
            .layer(vars)
            .layer(extra)
            .for_seat(seat)
    }

    fn prompt(&self, out: &mut String, label: &str, name: &str, ctx: &Context) {
        let text = self
            .pb
            .template(name)
            .map(|t| t.render(ctx))
            .unwrap_or_else(|| format!("<missing prompt {name:?}>"));
        let _ = writeln!(out, "  -- {label} {name:?} --");
        let _ = writeln!(out, "{}", indent(&text));
    }
}

pub fn dry_run(pb: &Playbook, opts: &DryRunOptions) -> String {
    let mut globals: BTreeMap<String, Value> = pb
        .vars
        .iter()
        .chain(opts.vars)
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let brief = opts.brief.unwrap_or(&pb.brief);
    if !brief.is_empty() {
        globals.insert("brief".into(), json!(brief));
    }
    if let Some(ws) = opts.workspace {
        globals.insert("workspace".into(), json!(ws.display().to_string()));
    }
    globals.insert("playbook".into(), json!(pb.name));
    globals.insert("roster".into(), pb.roster());
    let dry = Dry { pb, globals };

    let mut out = String::new();
    let _ = writeln!(out, "playbook: {} ({})", pb.name, pb.schema);
    if !pb.description.is_empty() {
        let _ = writeln!(out, "description: {}", pb.description.trim());
    }
    let _ = writeln!(
        out,
        "brief: {}",
        if brief.is_empty() {
            "<none>"
        } else {
            brief.trim()
        }
    );
    let _ = writeln!(
        out,
        "workspace: {}",
        opts.workspace
            .map_or("<workspace>".to_string(), |w| w.display().to_string())
    );
    if !pb.rules.is_default() {
        let _ = writeln!(out, "rules: {}", rules_line(&pb.rules));
    }
    let _ = writeln!(out, "\nseats:");
    for spec in &pb.seats {
        let Some(s) = pb.resolve_seat(&spec.name) else {
            continue;
        };
        let mut line = format!(
            "  {} role={} agent={} model={} fallback={} turn_timeout={} wrap_up_timeout={} permission={}",
            s.name,
            s.role,
            s.launch.label(),
            s.model.as_deref().unwrap_or("<default>"),
            s.fallback_model.as_deref().unwrap_or("-"),
            secs(s.turn_timeout),
            secs(s.wrap_up_timeout),
            s.permission.label(),
        );
        if let Some(card) = &s.card {
            let mode = match s.card_mode {
                CardMode::System => "system",
                CardMode::Prompt => "prompt",
            };
            let size = s.card_text().and_then(Result::ok).map_or_else(
                || "unreadable".to_string(),
                |t| format!("{} chars", t.chars().count()),
            );
            let from = match card {
                CardSource::Inline(_) => "inline".to_string(),
                CardSource::Files(paths) => paths
                    .iter()
                    .map(|p| {
                        p.strip_prefix(&pb.base_dir)
                            .unwrap_or(p)
                            .display()
                            .to_string()
                    })
                    .collect::<Vec<_>>()
                    .join("+"),
            };
            let _ = write!(line, " card={mode}:{from} ({size})");
        }
        let mcp: Vec<&str> = std::iter::once("room")
            .chain(
                s.mcp
                    .iter()
                    .filter_map(|m| m.get("name").and_then(Value::as_str)),
            )
            .collect();
        let _ = write!(line, " mcp={}", mcp.join(","));
        if let Some(meta) = &s.meta {
            let _ = write!(line, " meta={}", hive_acp::redacted(meta));
        }
        if !s.env.is_empty() {
            let keys: Vec<&str> = s.env.keys().map(String::as_str).collect();
            let _ = write!(line, " env={}", keys.join(","));
        }
        if let Some(item) = &s.item {
            let _ = write!(line, " item={}[{}]", item.from, item.index);
        }
        let _ = writeln!(out, "{line}");
    }

    for spec in &pb.disabled_seats {
        let _ = writeln!(
            out,
            "  ({} disabled: when = {:?})",
            spec.name,
            spec.when.as_deref().unwrap_or_default()
        );
    }
    let _ = writeln!(out, "\nphases:");
    for (i, phase) in pb.phases.iter().enumerate() {
        let id = pb.phase_id(i);
        let seats = pb.select(phase);
        let _ = writeln!(
            out,
            "\n[{}] {} {:?}{}",
            i + 1,
            phase.kind,
            id,
            summary(phase, &seats)
        );
        match phase.kind.as_str() {
            "prompt" | "blind" | "round" => {
                for seat in &seats {
                    let role = pb.seat(seat).map(|s| s.role.clone()).unwrap_or_default();
                    let name = phase.role_prompts.get(&role).or(phase.prompt.as_ref());
                    let ctx = dry.ctx(&id, seat, &seats, &[]);
                    if let Some(name) = name {
                        dry.prompt(&mut out, &format!("{seat}:"), name, &ctx);
                    }
                    for follow in &phase.followups {
                        dry.prompt(&mut out, &format!("{seat} followup:"), follow, &ctx);
                    }
                }
            }
            "discuss" => {
                let host = phase.host.clone().unwrap_or_default();
                if let Some(p) = &phase.host_prompt {
                    let peers: Vec<String> =
                        seats.iter().filter(|s| **s != host).cloned().collect();
                    let ctx = dry.ctx(&id, &host, &peers, &[]);
                    dry.prompt(&mut out, &format!("{host} (host):"), p, &ctx);
                }
                for seat in &seats {
                    let mut text_ctx = dry.ctx(&id, seat, &seats, &[]);
                    if let Some(p) = &phase.pending_prompt {
                        dry.prompt(&mut out, &format!("{seat} pending:"), p, &text_ctx);
                        text_ctx =
                            dry.ctx(&id, seat, &seats, &[("pending_note", "<pending_note>")]);
                    }
                    if let Some(p) = &phase.turn_prompt {
                        dry.prompt(&mut out, &format!("{seat}:"), p, &text_ctx);
                    }
                    let role = pb.seat(seat).map(|s| s.role.clone()).unwrap_or_default();
                    if let Some(p) = phase.role_extra.get(&role) {
                        dry.prompt(&mut out, &format!("{seat} extra:"), p, &text_ctx);
                    }
                }
            }
            "appeal" => {
                let appellants: Vec<String> = if seats.is_empty() {
                    vec!["(entry author)".to_string()]
                } else {
                    seats.clone()
                };
                for seat in &appellants {
                    let ctx = dry.ctx(&id, seat, &[], &[]);
                    if let Some(p) = &phase.prompt {
                        dry.prompt(&mut out, &format!("{seat}:"), p, &ctx);
                    }
                }
                if let (Some(judge), Some(p)) = (&phase.judge, &phase.judge_prompt) {
                    let ctx = dry.ctx(&id, judge, &[], &[]);
                    dry.prompt(&mut out, &format!("{judge} (judge):"), p, &ctx);
                }
            }
            "falsify" | "judge" => {
                for seat in &seats {
                    let ctx = dry.ctx(&id, seat, &[], &[]);
                    if let Some(p) = &phase.prompt {
                        dry.prompt(&mut out, &format!("{seat}:"), p, &ctx);
                    }
                }
            }
            "ledger" | "report" | "check" => {
                let seat = seats.first().cloned().or_else(|| last_report_seat(pb, i));
                let Some(seat) = seat else { continue };
                let ctx = dry.ctx(&id, &seat, &[], &[]);
                for (label, name) in [
                    ("", &phase.prompt),
                    ("repair", &phase.repair_prompt),
                    ("with ledger", &phase.ledger_prompt),
                    ("fix", &phase.fix_prompt),
                ] {
                    if let Some(name) = name {
                        let label = if label.is_empty() {
                            format!("{seat}:")
                        } else {
                            format!("{seat} {label}:")
                        };
                        dry.prompt(&mut out, &label, name, &ctx);
                    }
                }
            }
            _ => {}
        }
    }
    for phase in &pb.disabled_phases {
        let _ = writeln!(
            out,
            "\n(disabled) {} {:?}: when = {:?}",
            phase.kind,
            phase.id.as_deref().unwrap_or("-"),
            phase.when.as_deref().unwrap_or_default()
        );
    }
    out
}

fn rules_line(rules: &crate::playbook::Rules) -> String {
    let mut parts = vec![format!("verifiers={}", rules.verifier_names().join(","))];
    if rules.verifier_names().iter().any(|n| n == "quote_exists") {
        parts.push(format!(
            "quote_window={} quote_max_bytes={}",
            rules.quote_window.unwrap_or(crate::verify::DEFAULT_WINDOW),
            rules
                .quote_max_bytes
                .unwrap_or(crate::verify::DEFAULT_MAX_BYTES)
        ));
    }
    if rules.pile_on {
        parts.push("pile_on".into());
    }
    if let Some(cap) = rules.max_objections_per_target {
        parts.push(format!("max_objections_per_target={cap}"));
    }
    if rules.concession_needs_evidence {
        parts.push("concession_needs_evidence".into());
    }
    if rules.rank_floor {
        parts.push("rank_floor".into());
    }
    parts.join(" ")
}

fn last_report_seat(pb: &Playbook, before: usize) -> Option<String> {
    pb.phases[..before]
        .iter()
        .rev()
        .find(|p| p.kind == "report")
        .and_then(|p| pb.select(p).into_iter().next())
}

fn summary(phase: &PhaseSpec, seats: &[String]) -> String {
    let mut parts = Vec::new();
    if !seats.is_empty() {
        let key = if phase.kind == "discuss" {
            "speakers"
        } else {
            "seats"
        };
        parts.push(format!("{key}={}", seats.join(",")));
    }
    if let Some(host) = &phase.host {
        parts.push(format!("host={host}"));
    }
    match phase.kind.as_str() {
        "blind" => {
            let reveal = phase.reveal.clone().unwrap_or_else(|| {
                if phase.followups.is_empty() {
                    "auto"
                } else {
                    "manual"
                }
                .to_string()
            });
            parts.push(format!("reveal={reveal}"));
        }
        "discuss" => {
            parts.push(format!("max_ticks={}", phase.max_ticks.unwrap_or(8)));
            parts.push(format!("width={}", phase.width.unwrap_or(2)));
            parts.push(format!(
                "force_objections={}",
                phase.force_objections.unwrap_or(true)
            ));
        }
        "round" => {
            if let Some(min) = phase.min_seats {
                parts.push(format!("min_seats={min}"));
            }
        }
        "ledger" => {
            parts.push(format!("key={}", phase.key.as_deref().unwrap_or("items")));
            parts.push(format!("id={}", phase.id_field.as_deref().unwrap_or("id")));
            if !phase.required.is_empty() {
                parts.push(format!("required={}", phase.required.join(",")));
            }
            if let Some(rank) = &phase.rank_field {
                parts.push(format!("rank={rank}:{}", phase.rank_order.join(">")));
            }
            if phase.account_room == Some(true) {
                parts.push(format!(
                    "account_room=true source={}",
                    phase.source_field.as_deref().unwrap_or("-")
                ));
            }
            parts.push(format!(
                "output={}",
                phase.output.as_deref().unwrap_or("ledger.json")
            ));
        }
        "report" => parts.push(format!(
            "output={}",
            phase.output.as_deref().unwrap_or("report.md")
        )),
        "appeal" => {
            if seats.is_empty() {
                parts.push("appellants=authors".into());
            }
            if let Some(judge) = &phase.judge {
                parts.push(format!("judge={judge}"));
            }
            let select = phase.select.as_ref().map_or_else(
                || "lowered or rejected".to_string(),
                crate::playbook::Select::describe,
            );
            parts.push(format!("select={select:?}"));
        }
        "judge" => {
            let select = phase
                .select
                .as_ref()
                .map_or_else(|| "disputed".to_string(), crate::playbook::Select::describe);
            parts.push(format!("select={select:?}"));
            if phase.apply == Some(false) {
                parts.push("apply=false (advisory)".into());
            }
        }
        "falsify" => {
            if let Some(select) = &phase.select {
                parts.push(format!("select={:?}", select.describe()));
            }
            parts.push(format!(
                "on_broken={}",
                phase.on_broken.as_deref().unwrap_or("flag")
            ));
            if let Some(rank) = &phase.broken_rank {
                parts.push(format!("broken_rank={rank}"));
            }
            if let Some(status) = &phase.broken_status {
                parts.push(format!("broken_status={status}"));
            }
        }
        "check" => {
            if let Some(section) = &phase.section {
                parts.push(format!("section={section:?}"));
            }
            if let Some(marker) = &phase.reject_marker {
                parts.push(format!("reject_marker={marker:?}"));
            }
        }
        _ => {}
    }
    if let Some(width) = phase.width
        && phase.kind != "discuss"
    {
        parts.push(format!("width={width}"));
    }
    if let Some(capture) = &phase.capture {
        parts.push(format!("capture={capture}"));
    }
    if let Some(post) = &phase.post {
        parts.push(format!("post={post}"));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("  {}", parts.join(" "))
    }
}
