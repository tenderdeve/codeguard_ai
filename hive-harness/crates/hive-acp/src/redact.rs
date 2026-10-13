use serde_json::Value;

pub const REDACTED: &str = "[REDACTED]";

fn is_secret_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    matches!(
        key.as_str(),
        "authorization" | "proxy-authorization" | "x-api-key" | "api-key" | "cookie"
    ) || key.contains("api_key")
        || key.contains("auth_token")
        || key.contains("secret")
        || key.contains("password")
}

/// Redacts secrets in place: values under secret-looking keys, the `value` of
/// `{"name": "Authorization", "value": ...}` header pairs (the shape ACP uses
/// for `mcpServers[].headers`), and any `Bearer <token>` inside a string.
pub fn redact_value(value: &mut Value) {
    match value {
        Value::Object(map) => {
            let named_secret = map
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(is_secret_key);
            for (key, child) in map.iter_mut() {
                let secret = is_secret_key(key) || (named_secret && key == "value");
                if secret && !child.is_null() {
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
}
