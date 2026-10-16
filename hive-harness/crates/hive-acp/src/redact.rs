use serde_json::Value;

pub const REDACTED: &str = "[REDACTED]";

const SECRET_PARTS: &[&str] = &[
    "token",
    "apikey",
    "secret",
    "password",
    "passwd",
    "auth",
    "cookie",
    "credential",
    "privatekey",
];

/// Whether a key or header name names a secret. Case, `-` and `_` are
/// ignored, so `apiKey`, `API_KEY` and `x-api-key` all match. Token counts
/// (`inputTokens`) and `author` do not.
fn is_secret_key(key: &str) -> bool {
    let key: String = key
        .chars()
        .filter(|c| !matches!(c, '-' | '_'))
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if key.ends_with("tokens") || key == "author" || key == "authors" {
        return false;
    }
    SECRET_PARTS.iter().any(|part| key.contains(part))
}

/// Redacts secrets in place: scalar values under secret-looking keys, the
/// `value` of `{"name": "Authorization", "value": ...}` pairs (the shape ACP
/// uses for `mcpServers[].headers` and `mcpServers[].env`), and any
/// `Bearer <token>` inside a string.
pub fn redact_value(value: &mut Value) {
    match value {
        Value::Object(map) => {
            let named_secret = map
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(is_secret_key);
            for (key, child) in map.iter_mut() {
                let secret = is_secret_key(key) || (named_secret && key == "value");
                if secret && (child.is_string() || child.is_number()) {
                    *child = Value::String(REDACTED.into());
                } else {
                    redact_value(child);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(redact_value),
        Value::String(text) => {
            if let Some(clean) = redact_bearer(text) {
                *text = clean;
            }
        }
        _ => {}
    }
}

/// Replaces the token after every case-insensitive `Bearer ` with
/// [`REDACTED`]. Returns `None` when there was nothing to redact.
pub fn redact_bearer(text: &str) -> Option<String> {
    const WORD: &str = "bearer";
    let lower = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut search = 0;
    let mut changed = false;
    while let Some(found) = lower[search..].find(WORD) {
        let start = search + found;
        let mut cursor = start + WORD.len();
        let gap_start = cursor;
        while cursor < bytes.len() && (bytes[cursor] == b' ' || bytes[cursor] == b'\t') {
            cursor += 1;
        }
        let token_start = cursor;
        while cursor < bytes.len() && !is_token_end(bytes[cursor]) {
            cursor += 1;
        }
        let boundary = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        if boundary && token_start > gap_start && cursor > token_start {
            out.push_str(&text[copied..token_start]);
            out.push_str(REDACTED);
            copied = cursor;
            changed = true;
        }
        search = cursor.max(start + WORD.len());
    }
    if !changed {
        return None;
    }
    out.push_str(&text[copied..]);
    Some(out)
}

/// A copy of `argv` with secrets replaced: `--key=value` and `KEY=value`
/// values, `Name: value` header values, the argument after a secret flag
/// such as `--token`, and any `Bearer <token>`.
pub fn redact_argv(argv: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(argv.len());
    let mut redact_next = false;
    for arg in argv {
        if std::mem::take(&mut redact_next) {
            out.push(REDACTED.to_string());
            continue;
        }
        if let Some((key, _)) = arg.split_once('=')
            && is_secret_key(key.trim_start_matches('-'))
        {
            out.push(format!("{key}={REDACTED}"));
        } else if let Some((name, _)) = arg.split_once(':')
            && is_secret_key(name)
        {
            out.push(format!("{name}: {REDACTED}"));
        } else if arg.starts_with('-') && is_secret_key(arg.trim_start_matches('-')) {
            redact_next = true;
            out.push(arg.clone());
        } else {
            out.push(redact_bearer(arg).unwrap_or_else(|| arg.clone()));
        }
    }
    out
}

/// A redacted copy of `value`.
pub fn redacted(value: &Value) -> Value {
    let mut value = value.clone();
    redact_value(&mut value);
    value
}

fn is_token_end(byte: u8) -> bool {
    byte.is_ascii_whitespace() || matches!(byte, b'"' | b'\'' | b',' | b';' | b'\\' | b'}' | b']')
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bearer_in_text() {
        assert_eq!(
            redact_bearer("Authorization: Bearer abc.DEF-123 rest").as_deref(),
            Some("Authorization: Bearer [REDACTED] rest")
        );
        assert_eq!(
            redact_bearer("x bearer   tok1, and BEARER tok2").as_deref(),
            Some("x bearer   [REDACTED], and BEARER [REDACTED]")
        );
        assert_eq!(
            redact_bearer("the bearer of news"),
            Some("the bearer [REDACTED] news".into())
        );
        assert_eq!(redact_bearer("nothing here"), None);
        assert_eq!(redact_bearer("trailing Bearer"), None);
        assert_eq!(redact_bearer("forbearer x"), None);
    }

    #[test]
    fn header_pairs_and_keys() {
        let mut frame = json!({
            "params": {
                "mcpServers": [{
                    "url": "http://127.0.0.1:1/mcp",
                    "headers": [
                        {"name": "Authorization", "value": "Bearer s3cret"},
                        {"name": "X-Trace", "value": "keep"}
                    ]
                }],
                "env": {"OPENAI_API_KEY": "sk-1", "HOME": "/h"},
                "note": "sent Bearer s3cret along"
            }
        });
        redact_value(&mut frame);
        let text = frame.to_string();
        assert!(!text.contains("s3cret"), "{text}");
        assert!(!text.contains("sk-1"), "{text}");
        assert!(text.contains("keep"));
        assert!(text.contains("/h"));
    }

    #[test]
    fn key_spellings_and_env_pairs() {
        let mut frame = json!({
            "apiKey": "k-camel",
            "accessToken": "k-access",
            "token": "k-bare",
            "access_token": "k-snake",
            "X-Auth-Token": "k-header",
            "clientSecret": "k-secret",
            "db-password": "k-pw",
            "usage": {"inputTokens": 12, "outputTokens": 3},
            "mcpServers": [{
                "name": "gh",
                "command": "gh-mcp",
                "env": [
                    {"name": "GITHUB_TOKEN", "value": "k-env"},
                    {"name": "LOG_LEVEL", "value": "debug"}
                ],
                "headers": [{"name": "X-Auth-Token", "value": "k-pair"}]
            }]
        });
        redact_value(&mut frame);
        let text = frame.to_string();
        assert!(!text.contains("k-"), "{text}");
        assert!(text.contains("debug"));
        assert_eq!(frame["usage"]["inputTokens"], 12, "numbers are not secrets");
        assert_eq!(frame["mcpServers"][0]["name"], "gh");
    }

    #[test]
    fn argv_secrets() {
        let argv: Vec<String> = [
            "agent",
            "--api-key=k-eq",
            "--token",
            "k-next",
            "GITHUB_TOKEN=k-env",
            "--header",
            "Authorization: Bearer k-bearer",
            "--verbose",
            "file.txt",
        ]
        .map(String::from)
        .to_vec();
        let clean = redact_argv(&argv);
        let text = clean.join(" ");
        assert!(!text.contains("k-"), "{text}");
        assert_eq!(clean[0], "agent");
        assert_eq!(clean[1], "--api-key=[REDACTED]");
        assert_eq!(clean[2], "--token");
        assert_eq!(clean[7..], ["--verbose", "file.txt"]);
    }
}
