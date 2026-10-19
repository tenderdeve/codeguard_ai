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

/// The longest list stored under `key` in any object (at any depth) in
/// `text`; failing that, the longest top-level array of objects.
pub fn list_under(text: &str, key: &str) -> Option<Vec<Value>> {
    fn walk(value: &Value, key: &str, best: &mut Option<Vec<Value>>) {
        match value {
            Value::Object(map) => {
                if let Some(Value::Array(items)) = map.get(key)
                    && best.as_ref().is_none_or(|b| items.len() > b.len())
                {
                    *best = Some(items.clone());
                }
                for v in map.values() {
                    walk(v, key, best);
                }
            }
            Value::Array(items) => {
                for v in items {
                    walk(v, key, best);
                }
            }
            _ => {}
        }
    }
    let found = values(text);
    let mut best = None;
    for (value, _) in &found {
        walk(value, key, &mut best);
    }
    best.or_else(|| {
        found
            .into_iter()
            .filter_map(|(v, _)| match v {
                Value::Array(items) if items.iter().all(Value::is_object) && !items.is_empty() => {
                    Some(items)
                }
                _ => None,
            })
            .max_by_key(Vec::len)
    })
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
    fn falls_back_to_a_bare_array_of_objects() {
        let text = "items: [{\"id\": \"P1\"}] [1, 2]";
        assert_eq!(
            list_under(text, "items").unwrap(),
            vec![json!({"id": "P1"})]
        );
    }

    #[test]
    fn nothing_parseable_is_none() {
        assert!(largest_object("{oops").is_none());
        assert!(list_under("{\"items\": [1, 2,", "items").is_none());
    }
}
