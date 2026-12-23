//! Variables, `${name}` placeholders, subset matching and captures.
//!
//! A string that is exactly one placeholder becomes the variable's value with
//! its JSON type, so `"${request_id}"` can stand for an integer id. A
//! placeholder inside a longer string is replaced by the value's text. `$${`
//! writes a literal `${`. A name starting with `env.` reads the environment.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

/// The variables of a running transcript.
pub struct Vars(BTreeMap<String, Value>);

impl Vars {
    pub fn new(initial: BTreeMap<String, Value>) -> Self {
        Self(initial)
    }

    pub fn set(&mut self, name: &str, value: Value) {
        self.0.insert(name.to_owned(), value);
    }

    pub fn get(&self, name: &str) -> Option<&Value> {
        self.0.get(name)
    }

    fn lookup(&self, name: &str) -> Result<Value, String> {
        if let Some(var) = name.strip_prefix("env.") {
            return std::env::var(var)
                .map(Value::String)
                .map_err(|_| format!("the environment variable {var} is not set"));
        }
        self.0
            .get(name)
            .cloned()
            .ok_or_else(|| format!("the variable `{name}` is not set"))
    }

    /// Replaces every placeholder in `value`, including those in object keys.
    pub fn render(&self, value: &Value) -> Result<Value, String> {
        Ok(match value {
            Value::String(text) => self.render_str(text)?,
            Value::Array(items) => Value::Array(
                items
                    .iter()
                    .map(|item| self.render(item))
                    .collect::<Result<_, _>>()?,
            ),
            Value::Object(members) => {
                let mut out = Map::new();
                for (key, member) in members {
                    out.insert(self.render_text(key)?, self.render(member)?);
                }
                Value::Object(out)
            }
            other => other.clone(),
        })
    }

    /// Renders a string and returns its text.
    pub fn render_text(&self, text: &str) -> Result<String, String> {
        Ok(match self.render_str(text)? {
            Value::String(text) => text,
            other => other.to_string(),
        })
    }

    fn render_str(&self, text: &str) -> Result<Value, String> {
        if let Some(name) = whole_placeholder(text) {
            return self.lookup(name);
        }
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find('$') {
            out.push_str(&rest[..at]);
            let tail = &rest[at..];
            if let Some(after) = tail.strip_prefix("$${") {
                out.push_str("${");
                rest = after;
            } else if let Some(after) = tail.strip_prefix("${") {
                let end = after
                    .find('}')
                    .ok_or_else(|| format!("unclosed placeholder in `{text}`"))?;
                match self.lookup(&after[..end])? {
                    Value::String(value) => out.push_str(&value),
                    value => out.push_str(&value.to_string()),
                }
                rest = &after[end + 1..];
            } else {
                out.push('$');
                rest = &tail[1..];
            }
        }
        out.push_str(rest);
        Ok(Value::String(out))
    }

    /// Stores the value at each JSON pointer of `captures` in its variable.
    pub fn capture(&mut self, captures: &[(String, String)], from: &Value) -> Result<(), String> {
        for (name, pointer) in captures {
            let value = from.pointer(pointer).ok_or_else(|| {
                format!("nothing at `{pointer}` to capture as `{name}` in {from}")
            })?;
            self.set(name, value.clone());
        }
        Ok(())
    }
}

fn whole_placeholder(text: &str) -> Option<&str> {
    let name = text.strip_prefix("${")?.strip_suffix('}')?;
    (!name.is_empty() && !name.contains(['$', '{', '}'])).then_some(name)
}

/// Checks that `actual` holds every member of `pattern`. Objects may carry
/// more members than the pattern names, while arrays must have the same
/// length and match element by element.
pub fn matches(pattern: &Value, actual: &Value) -> Result<(), String> {
    match_at(pattern, actual, "")
}

fn match_at(pattern: &Value, actual: &Value, path: &str) -> Result<(), String> {
    let shown = if path.is_empty() { "/" } else { path };
    match (pattern, actual) {
        (Value::Object(want), Value::Object(have)) => {
            for (key, member) in want {
                let here = format!("{path}/{key}");
                let found = have
                    .get(key)
                    .ok_or_else(|| format!("missing member `{here}`"))?;
                match_at(member, found, &here)?;
            }
            Ok(())
        }
        (Value::Array(want), Value::Array(have)) => {
            if want.len() != have.len() {
                return Err(format!(
                    "at `{shown}` expected {} elements, got {}",
                    want.len(),
                    have.len()
                ));
            }
            for (index, (member, found)) in want.iter().zip(have).enumerate() {
                match_at(member, found, &format!("{path}/{index}"))?;
            }
            Ok(())
        }
        (Value::Number(want), Value::Number(have)) if want.as_f64() == have.as_f64() => Ok(()),
        (want, have) if want == have => Ok(()),
        (want, have) => Err(format!("at `{shown}` expected {want}, got {have}")),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn vars() -> Vars {
        let mut vars = Vars::new(BTreeMap::new());
        vars.set("id", json!(7));
        vars.set("name", json!("thread"));
        vars
    }

    #[test]
    fn whole_placeholder_keeps_the_type() {
        let out = vars()
            .render(&json!({"id": "${id}", "list": ["${name}"], "${name}": 1}))
            .unwrap();
        assert_eq!(out, json!({"id": 7, "list": ["thread"], "thread": 1}));
    }

    #[test]
    fn inner_placeholders_become_text() {
        let out = vars()
            .render(&json!("a ${name} ${id} $${name} $5"))
            .unwrap();
        assert_eq!(out, json!("a thread 7 ${name} $5"));
    }

    #[test]
    fn unknown_variable_is_an_error() {
        assert!(vars().render(&json!("${missing}")).is_err());
    }

    #[test]
    fn subset_matching() {
        let actual = json!({"a": 1, "b": {"c": [1, 2], "d": "x"}});
        assert!(matches(&json!({"b": {"c": [1, 2.0]}}), &actual).is_ok());
        assert!(matches(&json!({"b": {"c": [1]}}), &actual).is_err());
        assert!(matches(&json!({"b": {"e": 1}}), &actual).is_err());
        assert!(matches(&json!({"a": "1"}), &actual).is_err());
    }

    #[test]
    fn capture_reads_a_pointer() {
        let mut vars = vars();
        vars.capture(&[("got".into(), "/b/0".into())], &json!({"b": ["x"]}))
            .unwrap();
        assert_eq!(vars.get("got"), Some(&json!("x")));
        assert!(
            vars.capture(&[("got".into(), "/c".into())], &json!({}))
                .is_err()
        );
    }
}
