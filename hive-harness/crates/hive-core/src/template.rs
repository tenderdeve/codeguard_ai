//! Prompt templates: `{var}` substitution from a context.
//!
//! - `{name}` is replaced by the value of `name`.
//! - `{a.b.c}` walks into a JSON value; a `$seat` segment is replaced by the
//!   name of the seat the prompt is rendered for.
//! - `{name|fallback text}` renders `fallback text` when the value is missing,
//!   null or an empty string.
//! - `{{name}}` is the literal text `{name}`.
//! - Every other brace is literal, so JSON examples need no escaping: a `{`
//!   only opens a variable when a valid name and a `}` follow on the same line.

use std::collections::BTreeMap;

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VarRef {
    pub path: Vec<String>,
    pub fallback: Option<String>,
}

impl VarRef {
    pub fn root(&self) -> &str {
        &self.path[0]
    }

    pub fn display(&self) -> String {
        self.path.join(".")
    }

    /// The variable as it was written, braces included.
    pub fn written(&self) -> String {
        match &self.fallback {
            Some(fallback) => format!("{{{}|{fallback}}}", self.display()),
            None => format!("{{{}}}", self.display()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Text(String),
    Var(VarRef),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    pieces: Vec<Piece>,
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_ident(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

fn parse_var(inner: &str) -> Option<VarRef> {
    let (path, fallback) = match inner.split_once('|') {
        Some((p, f)) => (p, Some(f.to_string())),
        None => (inner, None),
    };
    let segments: Vec<&str> = path.split('.').collect();
    let first = segments.first()?;
    if !first.starts_with(is_ident_start) || !first.chars().all(is_ident) {
        return None;
    }
    let valid = segments[1..]
        .iter()
        .all(|s| *s == "$seat" || (!s.is_empty() && s.chars().all(is_ident)));
    valid.then(|| VarRef {
        path: segments.iter().map(|s| s.to_string()).collect(),
        fallback,
    })
}

/// A variable at the start of `body` (just after its `{`), with the index
/// of its closing `}`.
fn var_at(body: &str) -> Option<(VarRef, usize)> {
    let end = body.find(['}', '{', '\n'])?;
    if body.as_bytes()[end] != b'}' {
        return None;
    }
    parse_var(&body[..end]).map(|v| (v, end))
}

impl Template {
    pub fn parse(source: &str) -> Self {
        let mut pieces = Vec::new();
        let mut text = String::new();
        let mut rest = source;
        while let Some(i) = rest.find('{') {
            text.push_str(&rest[..i]);
            let tail = &rest[i..];
            if let Some(inner) = tail.strip_prefix("{{")
                && let Some((_, end)) = var_at(inner)
                && inner[end + 1..].starts_with('}')
            {
                text.push('{');
                text.push_str(&inner[..end]);
                text.push('}');
                rest = &inner[end + 2..];
                continue;
            }
            if let Some((var, end)) = var_at(&tail[1..]) {
                if !text.is_empty() {
                    pieces.push(Piece::Text(std::mem::take(&mut text)));
                }
                pieces.push(Piece::Var(var));
                rest = &tail[end + 2..];
                continue;
            }
            text.push('{');
            rest = &tail[1..];
        }
        text.push_str(rest);
        if !text.is_empty() {
            pieces.push(Piece::Text(text));
        }
        Self { pieces }
    }

    pub fn vars(&self) -> impl Iterator<Item = &VarRef> {
        self.pieces.iter().filter_map(|p| match p {
            Piece::Var(v) => Some(v),
            Piece::Text(_) => None,
        })
    }

    /// Renders only the variables whose root is `root`; the others stay as
    /// written.
    pub fn render_root(&self, ctx: &Context, root: &str) -> String {
        let mut out = String::new();
        for piece in &self.pieces {
            match piece {
                Piece::Text(t) => out.push_str(t),
                Piece::Var(v) if v.root() == root => out.push_str(&ctx.resolve(v)),
                Piece::Var(v) => out.push_str(&v.written()),
            }
        }
        out
    }

    pub fn render(&self, ctx: &Context) -> String {
        let mut out = String::new();
        for piece in &self.pieces {
            match piece {
                Piece::Text(t) => out.push_str(t),
                Piece::Var(v) => out.push_str(&ctx.resolve(v)),
            }
        }
        out
    }
}

/// Layered variables: lookups try each layer from the last pushed to the
/// first, so seat variables shadow phase variables shadow globals.
#[derive(Debug, Clone, Default)]
pub struct Context {
    layers: Vec<BTreeMap<String, Value>>,
    seat: Option<String>,
    /// When set, missing variables render as `<path>` instead of empty.
    placeholders: bool,
}

impl Context {
    pub fn new() -> Self {
        Self::default()
    }

    /// Renders missing variables as `<path>` (dry runs).
    pub fn with_placeholders(mut self) -> Self {
        self.placeholders = true;
        self
    }

    pub fn layer(mut self, vars: BTreeMap<String, Value>) -> Self {
        self.layers.push(vars);
        self
    }

    pub fn set(mut self, key: &str, value: impl Into<Value>) -> Self {
        if self.layers.is_empty() {
            self.layers.push(BTreeMap::new());
        }
        let top = self.layers.last_mut().expect("one layer");
        top.insert(key.to_string(), value.into());
        self
    }

    pub fn for_seat(mut self, seat: &str) -> Self {
        self.seat = Some(seat.to_string());
        self
    }

    fn lookup(&self, var: &VarRef) -> Option<&Value> {
        let root = self.layers.iter().rev().find_map(|l| l.get(var.root()))?;
        let mut value = root;
        for seg in &var.path[1..] {
            let key = if seg == "$seat" {
                self.seat.as_deref()?
            } else {
                seg.as_str()
            };
            value = match value {
                Value::Object(map) => map.get(key)?,
                Value::Array(items) => items.get(key.parse::<usize>().ok()?)?,
                _ => return None,
            };
        }
        Some(value)
    }

    /// The text `var` renders to in this context.
    pub fn resolve(&self, var: &VarRef) -> String {
        let text = match self.lookup(var) {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(other) => Some(serde_json::to_string_pretty(other).unwrap_or_default()),
        }
        .filter(|s| !s.is_empty());
        match (text, &var.fallback) {
            (Some(text), _) => text,
            (None, Some(fallback)) if self.placeholders => {
                format!("<{}|{fallback}>", var.display())
            }
            (None, Some(fallback)) => fallback.clone(),
            (None, None) if self.placeholders => format!("<{}>", var.display()),
            (None, None) => String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ctx() -> Context {
        Context::new()
            .set("name", "alice")
            .set("plan", json!({"parts": {"alice": "the parser"}, "n": 3}))
            .for_seat("alice")
    }

    #[test]
    fn substitutes_paths_seat_segments_and_fallbacks() {
        let t = Template::parse("{name}: {plan.parts.$seat} ({plan.n}) {plan.parts.bob|all of it}");
        assert_eq!(t.render(&ctx()), "alice: the parser (3) all of it");
    }

    #[test]
    fn json_examples_and_escapes_stay_literal() {
        let t = Template::parse(r#"{"a": {"b": [1]}} {{name}} {{"x": 1}} { name } {name}"#);
        assert_eq!(
            t.render(&ctx()),
            r#"{"a": {"b": [1]}} {name} {{"x": 1}} { name } alice"#
        );
        assert_eq!(t.vars().map(VarRef::display).collect::<Vec<_>>(), ["name"]);
    }

    #[test]
    fn missing_values_render_empty_or_as_placeholders() {
        let t = Template::parse("[{since}] [{plan.parts.bob|all}]");
        assert_eq!(t.render(&ctx()), "[] [all]");
        assert_eq!(
            t.render(&ctx().with_placeholders()),
            "[<since>] [<plan.parts.bob|all>]"
        );
    }

    #[test]
    fn render_root_leaves_other_variables_as_written() {
        let t = Template::parse("{item.name} {name} {item.x|none} {other|fb} {\"k\": 1}");
        let c = Context::new().set("item", json!({"name": "u1"}));
        assert_eq!(
            t.render_root(&c, "item"),
            "u1 {name} none {other|fb} {\"k\": 1}"
        );
    }

    #[test]
    fn later_layers_shadow_earlier_ones() {
        let c = Context::new()
            .layer(BTreeMap::from([("x".to_string(), json!("global"))]))
            .layer(BTreeMap::from([("x".to_string(), json!("seat"))]));
        assert_eq!(Template::parse("{x}").render(&c), "seat");
    }
}
