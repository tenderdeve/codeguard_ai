use std::collections::BTreeMap;

/// Removed from every seat's environment: seats run on the user's own
/// Claude/ChatGPT login, never an API key. `CLAUDECODE` is dropped so a seat
/// spawned from inside Claude Code does not think it is nested.
pub const SCRUBBED_ENV: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "OPENAI_API_KEY",
    "CLAUDECODE",
];

/// The environment a seat process gets: `base` minus [`SCRUBBED_ENV`], then
/// `extra` on top. Scrubbed keys are dropped from `extra` too, so a per-seat
/// override cannot reintroduce an API key.
pub fn plan_env<I, K, V>(base: I, extra: &BTreeMap<String, String>) -> BTreeMap<String, String>
where
    I: IntoIterator<Item = (K, V)>,
    K: Into<String>,
    V: Into<String>,
{
    let mut env: BTreeMap<String, String> = base
        .into_iter()
        .map(|(k, v)| (k.into(), v.into()))
        .collect();
    env.extend(extra.iter().map(|(k, v)| (k.clone(), v.clone())));
    for key in SCRUBBED_ENV {
        env.remove(*key);
    }
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrubs_base_and_extra() {
        let base = [
            ("ANTHROPIC_API_KEY", "a"),
            ("OPENAI_API_KEY", "o"),
            ("CLAUDECODE", "1"),
            ("HOME", "/h"),
        ];
        let extra = BTreeMap::from([
            ("CODEX_HOME".to_string(), "/c".to_string()),
            ("ANTHROPIC_AUTH_TOKEN".to_string(), "t".to_string()),
        ]);
        let env = plan_env(base, &extra);
        assert_eq!(
            env.keys().map(String::as_str).collect::<Vec<_>>(),
            ["CODEX_HOME", "HOME"]
        );
    }
}
