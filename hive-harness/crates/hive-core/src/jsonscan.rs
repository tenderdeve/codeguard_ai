//! Pulling JSON out of free-form agent replies.
//!
//! Every `{` or `[` is tried as the start of a JSON value with a raw decode
//! (parse one value, ignore what follows). A value that parses is kept and
//! the scan resumes after it, so prose, code fences and stray braces around
//! or after the JSON do not break it the way a greedy `\{.*\}` match does.

use serde_json::Value;

/// Every top-level JSON object or array in `text`, with its byte length.
pub fn values(text: &str) -> Vec<(Value, usize)> {
    let mut found = Vec::new();
    let mut i = 0;
    while let Some(off) = text[i..].find(['{', '[']) {
        let start = i + off;
        let mut stream = serde_json::Deserializer::from_str(&text[start..]).into_iter::<Value>();
        match stream.next() {
            Some(Ok(value)) => {
                let len = stream.byte_offset();
                found.push((value, len));
                i = start + len;
            }
            _ => i = start + 1,
        }
    }
    found
}

/// The largest JSON object in `text` (by source length).
pub fn largest_object(text: &str) -> Option<serde_json::Map<String, Value>> {
    values(text)
        .into_iter()
        .filter_map(|(v, len)| match v {
            Value::Object(map) => Some((map, len)),
            _ => None,
        })
        .max_by_key(|(_, len)| *len)
        .map(|(map, _)| map)
}

/// The list stored under `key` in the last JSON value in `text` that has
/// one (the shallowest such list within that value), so a corrected list
/// that follows a draft wins. Failing that, the last top-level array of
/// objects.
pub fn list_under(text: &str, key: &str) -> Option<Vec<Value>> {
    keyed_list(text, key).or_else(|| {
        values(text)
            .into_iter()
            .filter_map(|(v, _)| match v {
                Value::Array(items) if items.iter().all(Value::is_object) && !items.is_empty() => {
                    Some(items)
                }
                _ => None,
            })
            .next_back()
    })
}

/// [`list_under`] without the fallback: only a list stored under `key`.
pub fn keyed_list(text: &str, key: &str) -> Option<Vec<Value>> {
    fn first(value: &Value, key: &str) -> Option<Vec<Value>> {
        let mut queue = std::collections::VecDeque::from([value]);
        while let Some(value) = queue.pop_front() {
            match value {
                Value::Object(map) => {
                    if let Some(Value::Array(items)) = map.get(key) {
                        return Some(items.clone());
                    }
                    queue.extend(map.values());
                }
                Value::Array(items) => queue.extend(items),
                _ => {}
            }
        }
        None
    }
    values(text)
        .iter()
        .filter_map(|(v, _)| first(v, key))
        .next_back()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn prose_and_trailing_braces_do_not_break_the_object() {
        let text = "Sure! {\"next\": [\"a\"], \"stop\": false}\nNote: {not json} and }";
        let obj = largest_object(text).unwrap();
        assert_eq!(obj.get("next"), Some(&json!(["a"])));
    }

    #[test]
    fn picks_the_largest_object() {
        let text = r#"{"a": 1} then {"b": {"c": [1, 2, 3]}}"#;
        assert!(largest_object(text).unwrap().contains_key("b"));
    }

    #[test]
    fn finds_a_list_nested_under_its_key_inside_a_fence() {
        let text = "```json\n{\"result\": {\"items\": [{\"id\": \"P1\"}, {\"id\": \"P2\"}]}}\n```\nThat {is} all.";
        assert_eq!(list_under(text, "items").unwrap().len(), 2);
    }

    #[test]
    fn the_last_list_wins_over_a_longer_draft() {
        let text = r#"Draft: {"items": [{"id": "A"}, {"id": "B"}, {"id": "C"}]}
Final: {"items": [{"id": "A"}]}"#;
        assert_eq!(list_under(text, "items").unwrap(), vec![json!({"id": "A"})]);
    }

    #[test]
    fn falls_back_to_a_bare_array_of_objects() {
        let text = "items: [{\"id\": \"P1\"}] [1, 2]";
        assert_eq!(
            list_under(text, "items").unwrap(),
            vec![json!({"id": "P1"})]
        );
    }

    #[test]
    fn a_keyed_list_never_falls_back_to_a_bare_array() {
        let text = r#"{"items": [{"id": "P1"}]} [{"id": "P2"}]"#;
        assert!(keyed_list(text, "dropped").is_none());
        assert_eq!(
            keyed_list(text, "items").unwrap(),
            vec![json!({"id": "P1"})]
        );
    }

    #[test]
    fn nothing_parseable_is_none() {
        assert!(largest_object("{oops").is_none());
        assert!(list_under("{\"items\": [1, 2,", "items").is_none());
    }
}
