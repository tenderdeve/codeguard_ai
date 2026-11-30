mod common;

use std::path::PathBuf;

use hive_core::Playbook;

const BASE: &str = r#"
schema = "hive.playbook/1"
name = "t"
[[seats]]
name = "a"
role = "worker"
vars = { lens = "x" }
[[seats]]
name = "b"
role = "worker"
[[seats]]
name = "h"
role = "host"
[prompts]
p = "hello {name}"
"#;

fn errors(extra: &str) -> Vec<String> {
    let pb = Playbook::parse(&format!("{BASE}{extra}"), PathBuf::from(".")).unwrap();
    hive_core::validate(&pb).errors
}

fn one(extra: &str) -> String {
    let errs = errors(extra);
    assert_eq!(errs.len(), 1, "{errs:#?}");
    errs[0].clone()
}

#[test]
fn both_examples_are_valid() {
    for name in ["review.toml", "episode.toml", "review-judged.toml"] {
        let pb = Playbook::load(common::examples_dir().join(name)).unwrap();
        let report = hive_core::validate(&pb);
        assert!(report.is_ok(), "{name}: {:?}", report.errors);
        assert!(report.warnings.is_empty(), "{name}: {:?}", report.warnings);
    }
}

#[test]
fn unknown_phase_kind() {
    assert_eq!(
        one("[[phases]]\nkind = \"vote\"\n"),
        "phases[0]: unknown phase kind \"vote\"; expected one of prompt, blind, round, discuss, ledger, appeal, falsify, judge, report, check"
    );
}

#[test]
fn field_not_allowed_for_kind() {
    assert_eq!(
        one("[[phases]]\nkind = \"prompt\"\nseat = \"a\"\nprompt = \"p\"\nhost = \"h\"\n"),
        "phases[0] (prompt): field \"host\" not allowed for kind prompt \
         (allowed: id, when, seat, seats, roles, prompt, capture, post, width)"
    );
}

#[test]
fn missing_prompt_reference() {
    assert_eq!(
        one("[[phases]]\nkind = \"round\"\nid = \"r\"\nroles = [\"worker\"]\nprompt = \"nope\"\n"),
        "phases[0] (round \"r\"): prompt refers to prompt \"nope\", which is not in [prompts]"
    );
}

#[test]
fn undefined_template_variable() {
    let extra = "[[phases]]\nkind = \"round\"\nroles = [\"worker\"]\nprompt = \"q\"\n";
    let pb = Playbook::parse(
        &format!("{BASE}q = \"{{lens}} {{nope}} {{since}}\"\n{extra}"),
        PathBuf::from("."),
    );
    let errs = hive_core::validate(&pb.unwrap()).errors;
    assert_eq!(
        errs,
        [
            "phases[0] (round): prompt \"q\" uses {lens}, which seat b does not define",
            "phases[0] (round): prompt \"q\" uses {nope}, which is not defined",
        ]
    );
}

#[test]
fn captures_are_visible_only_to_later_phases() {
    let toml = format!(
        "{BASE}q = \"{{plan.part.$seat}}\"\n\
         [[phases]]\nkind = \"round\"\nroles = [\"worker\"]\nprompt = \"q\"\n\
         [[phases]]\nkind = \"prompt\"\nseat = \"h\"\nprompt = \"p\"\ncapture = \"plan\"\n\
         [[phases]]\nkind = \"round\"\nid = \"later\"\nroles = [\"worker\"]\nprompt = \"q\"\n"
    );
    let errs = hive_core::validate(&Playbook::parse(&toml, PathBuf::from(".")).unwrap()).errors;
    assert_eq!(
        errs,
        ["phases[0] (round): prompt \"q\" uses {plan.part.$seat}, which is not defined"]
    );
}

#[test]
fn discuss_host_must_be_a_seat_and_needs_its_prompts() {
    let errs = errors(
        "[[phases]]\nkind = \"discuss\"\nid = \"d\"\nhost = \"hst\"\nroles = [\"worker\"]\nhost_prompt = \"p\"\n",
    );
    assert_eq!(
        errs,
        [
            "phases[0] (discuss \"d\"): `turn_prompt` is required",
            "phases[0] (discuss \"d\"): host \"hst\" is not a seat",
        ]
    );
}

#[test]
fn check_needs_an_earlier_ledger_and_report() {
    let errs = errors("[[phases]]\nkind = \"check\"\nfix_prompt = \"p\"\n");
    assert_eq!(
        errs,
        [
            "phases[0] (check): check needs an earlier ledger phase",
            "phases[0] (check): check needs an earlier report phase",
        ]
    );
}

#[test]
fn ledger_needs_exactly_one_seat_and_a_rank_order() {
    let errs = errors(
        "[[phases]]\nkind = \"ledger\"\nseat = \"zed\"\nprompt = \"p\"\nrank_field = \"weight\"\n",
    );
    assert_eq!(
        errs,
        [
            "phases[0] (ledger): seat \"zed\" is not a seat",
            "phases[0] (ledger): `seat` is required",
            "phases[0] (ledger): rank_field needs a non-empty rank_order",
        ]
    );
}

#[test]
fn seats_and_schema_problems() {
    let toml = r#"
schema = "hive.playbook/2"
name = "t"
[[seats]]
name = "a"
role = "w"
[[seats]]
name = "a"
role = "w"
command = []
[[seats]]
name = "bad name"
role = "w"
[prompts]
p = "x"
[[phases]]
kind = "prompt"
roles = ["ghost"]
prompt = "p"
"#;
    let errs = hive_core::validate(&Playbook::parse(toml, PathBuf::from(".")).unwrap()).errors;
    assert_eq!(
        errs,
        [
            "schema: expected \"hive.playbook/1\", got \"hive.playbook/2\"",
            "seats[1] (a): duplicate seat name \"a\"",
            "seats[1] (a): command must not be empty",
            "seats[2] (bad name): seat names use only letters, digits, '-' and '_'",
            "phases[0] (prompt): no seat has role \"ghost\"",
        ]
    );
}

#[test]
fn unknown_seat_field_fails_to_parse_with_its_path() {
    let err = Playbook::parse(
        &BASE.replace("role = \"host\"", "role = \"host\"\nmodle = \"x\""),
        PathBuf::from("."),
    )
    .unwrap_err();
    assert!(
        err.starts_with("seats[2] (h): unknown field `modle`"),
        "{err}"
    );
}

#[test]
fn missing_card_file_is_reported() {
    let errs = errors(
        "[roles.worker]\ncard_file = \"cards/none.md\"\n[[phases]]\nkind = \"prompt\"\nseat = \"a\"\nprompt = \"p\"\n",
    );
    assert_eq!(
        errs,
        [
            "seats[0] (a): card_file ./cards/none.md not found",
            "seats[1] (b): card_file ./cards/none.md not found",
        ]
    );
}

#[test]
fn outputs_stay_inside_the_run_directory() {
    assert_eq!(
        one(
            "[[phases]]\nkind = \"report\"\nseat = \"a\"\nprompt = \"p\"\noutput = \"../out.md\"\n"
        ),
        "phases[0] (report): output \"../out.md\" must be a plain file name inside the run directory"
    );
}

#[test]
fn timeouts_must_be_finite_positive_and_at_most_a_week() {
    let toml = BASE.replace(
        "[[seats]]\nname = \"a\"",
        "[defaults]\nturn_timeout = inf\nwrap_up_timeout = 1e300\ncancel_grace = -1.0\nkill_grace = nan\nstartup_timeout = 604801\n[[seats]]\nname = \"a\"",
    );
    let toml = format!("{toml}[[phases]]\nkind = \"prompt\"\nseat = \"a\"\nprompt = \"p\"\n");
    let errs = hive_core::validate(&Playbook::parse(&toml, PathBuf::from(".")).unwrap()).errors;
    let bound = "must be a finite number of seconds > 0 and <= 604800";
    assert_eq!(
        errs,
        [
            format!("defaults: cancel_grace {bound}, got -1.0"),
            format!("defaults: kill_grace {bound}, got NaN"),
            format!("defaults: startup_timeout {bound}, got 604801.0"),
            format!("seats[0] (a): turn_timeout {bound}, got inf"),
            format!("seats[0] (a): wrap_up_timeout {bound}, got 1e300"),
            format!("seats[1] (b): turn_timeout {bound}, got inf"),
            format!("seats[1] (b): wrap_up_timeout {bound}, got 1e300"),
            format!("seats[2] (h): turn_timeout {bound}, got inf"),
            format!("seats[2] (h): wrap_up_timeout {bound}, got 1e300"),
        ]
    );
}

#[test]
fn outputs_cannot_replace_harness_files_or_each_other() {
    let phase = |kind: &str, output: Option<&str>| {
        let out = output.map_or(String::new(), |o| format!("output = \"{o}\"\n"));
        format!("[[phases]]\nkind = \"{kind}\"\nseat = \"a\"\nprompt = \"p\"\n{out}")
    };
    let extra = [
        phase("ledger", Some("events.jsonl")),
        phase("report", Some("run.json")),
        phase("report", Some("acp-a.jsonl")),
        phase("report", Some("timeline.json")),
        phase("report", Some("room.jsonl")),
        phase("report", None),
        phase("report", Some("report.md")),
    ]
    .concat();
    assert_eq!(
        errors(&extra),
        [
            "phases[0] (ledger): output \"events.jsonl\" is a file the harness writes",
            "phases[1] (report): output \"run.json\" is a file the harness writes",
            "phases[2] (report): output \"acp-a.jsonl\" is a file the harness writes",
            "phases[3] (report): output \"timeline.json\" is a file the harness writes",
            "phases[4] (report): output \"room.jsonl\" is a file the harness writes",
            "phases[6] (report): output \"report.md\" is already written by phases[5]",
        ]
    );
}

#[test]
fn card_files_outside_the_playbook_directory_warn() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("pb");
    std::fs::create_dir_all(base.join("cards")).unwrap();
    std::fs::write(dir.path().join("outside.md"), "x").unwrap();
    std::fs::write(base.join("cards/in.md"), "x").unwrap();
    let toml = BASE
        .replace(
            "role = \"worker\"\nvars",
            "role = \"worker\"\ncard_file = \"../outside.md\"\nvars",
        )
        .replace(
            "name = \"b\"\nrole = \"worker\"",
            "name = \"b\"\nrole = \"worker\"\ncard_file = \"/etc/hosts\"",
        )
        .replace(
            "name = \"h\"\nrole = \"host\"",
            "name = \"h\"\nrole = \"host\"\ncard_file = \"cards/in.md\"",
        );
    let toml = format!("{toml}[[phases]]\nkind = \"prompt\"\nseat = \"a\"\nprompt = \"p\"\n");
    let report = hive_core::validate(&Playbook::parse(&toml, base).unwrap());
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let outside: Vec<&String> = report
        .warnings
        .iter()
        .filter(|w| w.contains("outside the playbook directory"))
        .collect();
    assert_eq!(
        outside,
        [
            "seats[0] (a): card_file \"../outside.md\" is outside the playbook directory",
            "seats[1] (b): card_file \"/etc/hosts\" is outside the playbook directory",
        ]
    );
}

#[test]
fn card_file_and_card_files_together_are_an_error() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.md"), "a").unwrap();
    let pb = Playbook::parse(
        r#"
schema = "hive.playbook/1"
name = "t"
[[seats]]
name = "a"
role = "worker"
card_file = "a.md"
card_files = ["a.md", "missing.md"]
[prompts]
p = "hi"
[[phases]]
kind = "prompt"
seat = "a"
prompt = "p"
"#,
        dir.path().to_path_buf(),
    )
    .unwrap();
    let errors = hive_core::validate(&pb).errors;
    assert_eq!(
        errors,
        [
            format!(
                "seats[0] (a): card_file {} not found",
                dir.path().join("missing.md").display()
            ),
            "seats[0] (a): set card_file or card_files, not both".to_string(),
        ]
    );
}

const OPTIONAL: &str = r#"
schema = "hive.playbook/1"
name = "opt"
[vars]
skeptic = "no"
[[seats]]
name = "a"
role = "worker"
[[seats]]
name = "sk"
role = "skeptic"
when = "skeptic"
[prompts]
p = "hello"
doubt = "doubt it"
[[phases]]
kind = "prompt"
seat = "a"
prompt = "p"
[[phases]]
kind = "round"
roles = ["skeptic"]
prompt = "doubt"
when = "{skeptic}"
"#;

fn bound(text: &str, vars: &[(&str, serde_json::Value)]) -> Playbook {
    Playbook::parse(text, PathBuf::from(".")).unwrap().bind(
        vars.iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect(),
    )
}

#[test]
fn disabled_seats_and_phases_leave_no_errors_or_warnings() {
    let off = bound(OPTIONAL, &[]);
    assert_eq!(off.seats.len(), 1);
    assert_eq!(off.phases.len(), 1);
    let report = hive_core::validate(&off);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);

    let on = bound(OPTIONAL, &[("skeptic", serde_json::json!("true"))]);
    assert_eq!(on.seats.len(), 2);
    assert_eq!(on.phases.len(), 2);
    assert!(hive_core::validate(&on).is_ok());
}

#[test]
fn an_enabled_phase_that_needs_a_disabled_seat_says_so() {
    let text = OPTIONAL.replace("when = \"{skeptic}\"", "");
    let errors = hive_core::validate(&bound(&text, &[])).errors;
    assert_eq!(
        errors,
        ["phases[1] (round): selects no enabled seat (role skeptic has none)"]
    );
    let text = format!("{OPTIONAL}[[phases]]\nkind = \"prompt\"\nseat = \"sk\"\nprompt = \"p\"\n");
    let errors = hive_core::validate(&bound(&text, &[])).errors;
    assert_eq!(
        errors,
        ["phases[1] (prompt): seat \"sk\" is disabled (when = \"skeptic\")"]
    );
}

#[test]
fn mcp_and_env_templates_must_use_known_variables() {
    let text = r#"
schema = "hive.playbook/1"
name = "launch"
[vars]
bridge_url = "http://x"
[defaults]
mcp = [{ name = "b", url = "{bridge_url}/{name}", headers = [{ name = "Authorization", value = "Bearer {bridge_token}" }] }]
env = { ROLE = "{role}", LENS = "{lens}", PHASE = "{phase}" }
[[seats]]
name = "a"
role = "worker"
vars = { lens = "x" }
[prompts]
p = "hi"
[[phases]]
kind = "prompt"
seat = "a"
prompt = "p"
"#;
    let errors = hive_core::validate(&bound(text, &[])).errors;
    assert_eq!(
        errors,
        [
            "seats[0] (a): mcp[0].headers[0].value uses {bridge_token}, which is not defined",
            "seats[0] (a): env.PHASE uses {phase}, which is not defined",
        ]
    );
    let ok = bound(text, &[("bridge_token", serde_json::json!("t"))]);
    let errors = hive_core::validate(&ok).errors;
    assert_eq!(
        errors,
        ["seats[0] (a): env.PHASE uses {phase}, which is not defined"]
    );
}

const MIXED_ROLES: &str = r#"
schema = "hive.playbook/1"
name = "mixed"
[vars]
skeptic = "false"
[[seats]]
name = "r1"
role = "reviewer"
[[seats]]
name = "r2"
role = "reviewer"
[[seats]]
name = "sk"
role = "skeptic"
when = "skeptic"
[prompts]
review = "Review."
doubt = "Doubt."
[[phases]]
kind = "round"
roles = ["reviewer", "skeptic"]
prompt = "review"
role_prompts = { skeptic = "doubt" }
"#;

#[test]
fn a_role_with_no_enabled_seat_is_skipped_in_a_mixed_role_phase() {
    let off = bound(MIXED_ROLES, &[]);
    let report = hive_core::validate(&off);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(off.select(&off.phases[0]), ["r1", "r2"]);

    let on = bound(MIXED_ROLES, &[("skeptic", serde_json::json!("true"))]);
    let report = hive_core::validate(&on);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(on.select(&on.phases[0]), ["r1", "r2", "sk"]);
}

#[test]
fn a_phase_left_with_no_seats_or_naming_an_unknown_role_is_an_error() {
    let only_off = MIXED_ROLES.replace(
        "roles = [\"reviewer\", \"skeptic\"]",
        "roles = [\"skeptic\"]",
    );
    let errors = hive_core::validate(&bound(&only_off, &[])).errors;
    assert_eq!(
        errors,
        ["phases[0] (round): selects no enabled seat (role skeptic has none)"]
    );
    let unknown = MIXED_ROLES.replace(
        "roles = [\"reviewer\", \"skeptic\"]",
        "roles = [\"reviewer\", \"judge\"]",
    );
    let errors = hive_core::validate(&bound(&unknown, &[])).errors;
    assert_eq!(errors, ["phases[0] (round): no seat has role \"judge\""]);
}

const LEDGER: &str = "[[phases]]\nkind = \"ledger\"\nseat = \"h\"\nprompt = \"p\"\n";

#[test]
fn rules_reject_unknown_verifiers_and_out_of_range_knobs() {
    let errs = errors(&format!(
        "[rules]\nverifiers = [\"form\", \"vibes\"]\nquote_window = 500\nquote_max_bytes = 0\n\
         max_objections_per_target = 0\nrank_floor = true\nconcession_needs_evidence = true\n{LEDGER}"
    ));
    assert_eq!(
        errs,
        [
            "rules.verifiers: unknown verifier \"vibes\"; expected one of form, quote_exists, location, quote_required",
            "rules.quote_window must be at most 200, got 500",
            "rules.quote_max_bytes must be between 1 and 67108864, got 0",
            "rules.max_objections_per_target must be at least 1",
            "rules.rank_floor needs a ledger phase with a rank_field",
            "rules.concession_needs_evidence needs a ledger phase with a rank_field or status_field",
        ]
    );
}

#[test]
fn quote_required_needs_quote_exists() {
    assert_eq!(
        errors(&format!(
            "[rules]\nverifiers = [\"quote_required\"]\n{LEDGER}"
        )),
        ["rules.verifiers: quote_required needs quote_exists"]
    );
    let both = format!("[rules]\nverifiers = [\"quote_exists\", \"quote_required\"]\n{LEDGER}");
    assert!(errors(&both).is_empty());
}

#[test]
fn rules_warn_about_knobs_that_do_nothing() {
    let pb = Playbook::parse(
        &format!(
            "{BASE}[rules]\nquote_window = 2\nrank_floor = true\n{LEDGER}rank_field = \"r\"\nrank_order = [\"a\"]\n"
        ),
        PathBuf::from("."),
    )
    .unwrap();
    let report = hive_core::validate(&pb);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(
        report.warnings,
        [
            "rules: quote_window and quote_max_bytes only apply with the quote_exists verifier",
            "rules.rank_floor: no check phase enforces it",
        ]
    );
}

#[test]
fn an_unknown_rules_key_fails_to_load() {
    let err = Playbook::parse(
        &format!("{BASE}[rules]\npile_onn = true\n"),
        PathBuf::from("."),
    )
    .unwrap_err();
    assert!(err.contains("unknown field `pile_onn`"), "{err}");
}

#[test]
fn ledger_status_and_history_fields() {
    let errs = errors(&format!(
        "{LEDGER}reject_values = [\"dropped\"]\nsource_field = \"history\"\n"
    ));
    assert_eq!(
        errs,
        [
            "phases[0] (ledger): reject_values needs a status_field",
            "phases[0] (ledger): source_field \"history\" is a field the harness writes",
        ]
    );
}

#[test]
fn account_room_needs_a_source_field_and_a_fix_prompt() {
    let errs = errors(&format!("{LEDGER}account_room = true\nkey = \"dropped\"\n"));
    assert_eq!(
        errs,
        [
            "phases[0] (ledger): account_room needs a source_field",
            "phases[0] (ledger): account_room needs a fix_prompt",
            "phases[0] (ledger): key \"dropped\" is where account_room reads dropped claims",
        ]
    );
    assert_eq!(
        one(&format!("{LEDGER}fix_prompt = \"p\"\n")),
        "phases[0] (ledger): fix_prompt needs account_room = true"
    );
    assert!(
        errors(&format!(
            "fix = \"{{gaps}}\"\n{LEDGER}account_room = true\nsource_field = \"source\"\nfix_prompt = \"fix\"\n"
        ))
        .is_empty()
    );
}

#[test]
fn appeal_needs_a_ledger_a_judge_and_its_prompts() {
    let errs = errors("[[phases]]\nkind = \"appeal\"\nprompt = \"p\"\njudge = \"zed\"\n");
    assert_eq!(
        errs,
        [
            "phases[0] (appeal): `judge_prompt` is required",
            "phases[0] (appeal): appeal needs an earlier ledger phase",
            "phases[0] (appeal): judge \"zed\" is not a seat",
        ]
    );
}

#[test]
fn appeal_select_must_fit_the_ledger() {
    let errs = errors(&format!(
        "{LEDGER}rank_field = \"r\"\nrank_order = [\"hi\", \"lo\"]\n\
         [[phases]]\nkind = \"appeal\"\nprompt = \"p\"\njudge = \"h\"\njudge_prompt = \"p\"\n\
         select = {{ ranks = [\"mid\"], rejected = true, field = \"state\" }}\n"
    ));
    assert_eq!(
        errs,
        [
            "phases[1] (appeal): select.field and select.values go together",
            "phases[1] (appeal): select.ranks: \"mid\" is not in the ledger's rank_order (hi, lo)",
            "phases[1] (appeal): select.rejected needs a ledger status_field and reject_values",
        ]
    );
    let none = errors(&format!(
        "{LEDGER}[[phases]]\nkind = \"appeal\"\nprompt = \"p\"\njudge = \"h\"\njudge_prompt = \"p\"\n"
    ));
    assert_eq!(
        none,
        [
            "phases[1] (appeal): appeal picks lowered or rejected entries, which needs a ledger \
          rank_field or status_field (or set `select`)"
        ]
    );
}

#[test]
fn appeal_prompts_see_entries_and_appeals_and_later_phases_see_appeals() {
    let pb = Playbook::parse(
        &format!(
            "{BASE}e = \"{{entries}}\"\nj = \"{{appeals}} {{entries}}\"\nlater = \"{{appeals}}\"\n\
             {LEDGER}rank_field = \"r\"\nrank_order = [\"hi\"]\n\
             [[phases]]\nkind = \"appeal\"\nprompt = \"e\"\njudge = \"h\"\njudge_prompt = \"j\"\n\
             [[phases]]\nkind = \"prompt\"\nseat = \"h\"\nprompt = \"later\"\n"
        ),
        PathBuf::from("."),
    )
    .unwrap();
    assert_eq!(
        hive_core::validate(&pb).errors,
        ["phases[1] (appeal): judge_prompt \"j\" uses {entries}, which is not defined"]
    );
}

#[test]
fn falsify_needs_seats_a_select_and_a_known_broken_rank() {
    let errs = errors(&format!(
        "{LEDGER}rank_field = \"r\"\nrank_order = [\"hi\", \"lo\"]\n\
         [[phases]]\nkind = \"falsify\"\nprompt = \"p\"\non_broken = \"drop\"\nbroken_rank = \"mid\"\n"
    ));
    assert_eq!(
        errs,
        [
            "phases[1] (falsify): `select` is required",
            "phases[1] (falsify): select falsifiers with `seat`, `seats` or `roles`",
            "phases[1] (falsify): on_broken must be \"flag\", \"lower\" or \"set\", got \"drop\"",
            "phases[1] (falsify): broken_rank \"mid\" is not in the ledger's rank_order (hi, lo)",
        ]
    );
    let errs = errors(&format!(
        "{LEDGER}[[phases]]\nkind = \"falsify\"\nroles = [\"worker\"]\nprompt = \"p\"\n\
         on_broken = \"lower\"\nselect = {{ field = \"state\", values = [\"clear\"] }}\n"
    ));
    assert_eq!(
        errs,
        ["phases[1] (falsify): on_broken = \"lower\" needs a ledger rank_field"]
    );
    let errs = errors(
        "[[phases]]\nkind = \"falsify\"\nroles = [\"worker\"]\nprompt = \"p\"\nselect = { disputed = true }\n",
    );
    assert_eq!(
        errs,
        ["phases[0] (falsify): falsify needs an earlier ledger phase"]
    );
}

#[test]
fn judge_needs_one_seat_and_a_ledger_and_offers_rulings_later() {
    let errs = errors("[[phases]]\nkind = \"judge\"\nprompt = \"p\"\n");
    assert_eq!(
        errs,
        [
            "phases[0] (judge): judge needs an earlier ledger phase",
            "phases[0] (judge): `seat` is required",
        ]
    );
    let pb = Playbook::parse(
        &format!(
            "{BASE}j = \"{{entries}}\"\nw = \"{{rulings}}\"\n{LEDGER}\
             [[phases]]\nkind = \"report\"\nseat = \"h\"\nprompt = \"w\"\n\
             [[phases]]\nkind = \"judge\"\nseat = \"a\"\nprompt = \"j\"\n"
        ),
        PathBuf::from("."),
    )
    .unwrap();
    assert_eq!(
        hive_core::validate(&pb).errors,
        ["phases[1] (report): prompt \"w\" uses {rulings}, which is not defined"]
    );
}

#[test]
fn harness_field_names_are_reserved_for_every_ledger_field() {
    let errs = errors(&format!(
        "{LEDGER}id_field = \"marks\"\nrank_field = \"history\"\nrank_order = [\"a\"]\n\
         support_field = \"marks\"\nstatus_field = \"history\"\nreject_values = [\"x\"]\n\
         restored_status = \"X\"\n"
    ));
    assert_eq!(
        errs,
        [
            "phases[0] (ledger): id_field \"marks\" is a field the harness writes",
            "phases[0] (ledger): rank_field \"history\" is a field the harness writes",
            "phases[0] (ledger): support_field \"marks\" is a field the harness writes",
            "phases[0] (ledger): status_field \"history\" is a field the harness writes",
            "phases[0] (ledger): restored_status \"X\" is one of reject_values",
        ]
    );
}

#[test]
fn falsify_set_needs_something_to_set_and_seats_are_always_reported() {
    let errs = errors(&format!(
        "{LEDGER}rank_field = \"r\"\nrank_order = [\"hi\", \"lo\"]\n\
         [[phases]]\nkind = \"falsify\"\nprompt = \"p\"\non_broken = \"set\"\nselect = {{ disputed = true }}\n\
         broken_status = \"reopened\"\n"
    ));
    assert_eq!(
        errs,
        [
            "phases[1] (falsify): select falsifiers with `seat`, `seats` or `roles`",
            "phases[1] (falsify): broken_status needs a ledger status_field",
        ]
    );
    let errs = errors(&format!(
        "{LEDGER}rank_field = \"r\"\nrank_order = [\"hi\", \"lo\"]\n\
         [[phases]]\nkind = \"falsify\"\nroles = [\"worker\"]\nprompt = \"p\"\non_broken = \"set\"\n\
         select = {{ disputed = true }}\n"
    ));
    assert_eq!(
        errs,
        ["phases[1] (falsify): on_broken = \"set\" needs broken_rank or broken_status"]
    );
}

#[test]
fn the_judge_may_not_write_the_report_and_appeal_repairs_fit_both_scopes() {
    let errs = errors(&format!(
        "{LEDGER}[[phases]]\nkind = \"judge\"\nseat = \"a\"\nprompt = \"p\"\n\
         [[phases]]\nkind = \"report\"\nseat = \"a\"\nprompt = \"p\"\n"
    ));
    assert_eq!(
        errs,
        [
            "phases[1] (judge): seat \"a\" also writes the report (phases[2]); the judge must be independent of it"
        ]
    );
    let pb = Playbook::parse(
        &format!(
            "{BASE}e = \"{{entries}}\"\nj = \"{{appeals}}\"\n{LEDGER}rank_field = \"r\"\nrank_order = [\"hi\"]\n\
             [[phases]]\nkind = \"appeal\"\nprompt = \"e\"\njudge = \"h\"\njudge_prompt = \"j\"\nrepair_prompt = \"e\"\n"
        ),
        PathBuf::from("."),
    )
    .unwrap();
    assert_eq!(
        hive_core::validate(&pb).errors,
        ["phases[1] (appeal): repair_prompt \"e\" uses {entries}, which is not defined"]
    );
}
