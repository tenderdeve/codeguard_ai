//! The hive episode engine: a TOML playbook names the seats, the prompts and
//! an ordered list of phases; [`run`] plays them against ACP agents that
//! share one room.

pub mod accounting;
pub mod checkpoint;
mod dryrun;
mod episode;
pub mod history;
pub mod jsonscan;
pub mod ledger;
mod playbook;
pub mod telemetry;
pub mod template;
mod validate;
mod varfile;
pub mod verify;

pub use dryrun::{DryRunOptions, dry_run};
pub use episode::{
    ResumeOptions, RunError, RunOptions, RunSummary, StopReason, replay, replayable, resumable,
    resume, run, run_dir,
};
pub use hive_acp::Secrets;
pub use playbook::{
    AgentPreset, CardMode, CardSource, DEFAULT_REPAIR, DEFAULT_WRAP_UP, Defaults, Launch,
    LoadError, NULL_MARK, PHASE_KINDS, Permission, PhaseSpec, Playbook, ResolvedSeat, Rules,
    RunDefaults, SCHEMA, SeatItem, SeatSettings, SeatSpec, Select, ServeSection, allowed_fields,
};
pub use validate::{Validation, validate};
pub use varfile::{VarFile, load_var_file, read_var_file};
