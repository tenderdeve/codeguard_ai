//! The hive episode engine: a TOML playbook names the seats, the prompts and
//! an ordered list of phases; [`run`] plays them against ACP agents that
//! share one room.

pub mod template;

pub mod jsonscan;
