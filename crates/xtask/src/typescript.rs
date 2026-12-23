//! Renders the JSON Schema that `schemars` writes for `angelia-protocol` as
//! TypeScript, under ADR 0037.
//!
//! The renderer covers the keywords the protocol schema uses and fails on any
//! other, so a new construct in the Rust types stops the generation instead
//! of turning into `unknown`. Annotations such as `format` carry no type and
//! are dropped, and `description` becomes a JSDoc comment.

use serde_json::{Map, Value};

/// Keywords that annotate a schema without changing its TypeScript type.
const ANNOTATIONS: &[&str] = &[
    "$comment",
    "default",
    "deprecated",
    "description",
    "examples",
    "format",
    "maximum",
    "minimum",
    "readOnly",
    "title",
    "writeOnly",
];

/// Keywords the renderer turns into types.
const TYPE_KEYWORDS: &[&str] = &[
    "$ref",
    "additionalProperties",
    "anyOf",
    "const",
    "enum",
    "items",
    "oneOf",
    "properties",
    "required",
    "type",
    "unevaluatedProperties",
];

/// Lines longer than this put each union member on its own line.
const WIDTH: usize = 80;

/// How tightly a rendered type binds, so a caller knows when to wrap it in
/// parentheses.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Binding {
    Union,
    Intersection,
    Atom,
}

struct Rendered {
    text: String,
    binding: Binding,
}

impl Rendered {
    fn atom(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            binding: Binding::Atom,
        }
    }

    /// The text, in parentheses when it binds looser than `context`.
    fn within(self, context: Binding) -> String {
        if self.binding < context {
            format!("({})", self.text)
        } else {
            self.text
        }
    }
}

/// Renders one `$defs` entry as an exported declaration.
pub fn declaration(name: &str, schema: &Value) -> Result<String, String> {
    if !is_identifier(name) {
        return Err(format!(
            "definition `{name}` is not a TypeScript identifier"
        ));
    }
    let context = |error: String| format!("definition `{name}`: {error}");
    let mut out = jsdoc(schema.get("description"), 0);
    let object = schema.as_object();
    let is_interface = object.is_some_and(|object| {
        object.get("type") == Some(&Value::from("object"))
            && object.contains_key("properties")
            && !["$ref", "oneOf", "anyOf"]
                .iter()
                .any(|key| object.contains_key(*key))
    });
    if let (true, Some(object)) = (is_interface, object) {
        let body = object_literal(object, 0).map_err(context)?;
        out.push_str(&format!("export interface {name} {body}\n"));
    } else {
        let rendered = render(schema, 0).map_err(context)?.text;
        let separator = if rendered.starts_with('\n') { "" } else { " " };
        out.push_str(&format!("export type {name} ={separator}{rendered};\n"));
    }
    Ok(out)
}

/// Renders a schema as a TypeScript type at `indent` spaces.
pub fn type_of(schema: &Value, indent: usize) -> Result<String, String> {
    Ok(render(schema, indent)?.text)
}

fn render(schema: &Value, indent: usize) -> Result<Rendered, String> {
    let object = match schema {
        Value::Bool(true) => return Ok(Rendered::atom("unknown")),
        Value::Bool(false) => return Ok(Rendered::atom("never")),
        Value::Object(object) => object,
        other => return Err(format!("`{other}` is not a schema")),
    };
    if let Some(keyword) = object
        .keys()
        .find(|key| !ANNOTATIONS.contains(&key.as_str()) && !TYPE_KEYWORDS.contains(&key.as_str()))
    {
        return Err(format!("keyword `{keyword}` has no TypeScript rendering"));
    }

    // Each keyword constrains the value further, so their types intersect.
    let mut parts = Vec::new();
    if let Some(constant) = object.get("const") {
        parts.push(Rendered::atom(literal(constant)?));
    } else if let Some(values) = object.get("enum") {
        let values = values.as_array().ok_or("`enum` is not an array")?;
        let literals = values
            .iter()
            .map(|value| literal(value).map(Rendered::atom))
            .collect::<Result<Vec<_>, _>>()?;
        parts.push(union(literals, &[], indent));
    } else if object.contains_key("properties")
        || (object.get("type") == Some(&"object".into())
            && !["$ref", "oneOf", "anyOf"]
                .iter()
                .any(|key| object.contains_key(*key)))
    {
        parts.push(Rendered::atom(object_literal(object, indent)?));
    } else if let Some(types) = object.get("type") {
        parts.push(primitive(types, object, indent)?);
    }
    if let Some(reference) = object.get("$ref") {
        parts.push(Rendered::atom(reference_name(reference)?));
    }
    for keyword in ["oneOf", "anyOf"] {
        if let Some(variants) = object.get(keyword) {
            let variants = variants
                .as_array()
                .ok_or(format!("`{keyword}` is not an array"))?;
            let docs: Vec<Option<&Value>> = variants.iter().map(|v| v.get("description")).collect();
            let rendered = variants
                .iter()
                .map(|variant| render(variant, indent + 4))
                .collect::<Result<Vec<_>, _>>()?;
            parts.push(union(rendered, &docs, indent));
        }
    }

    Ok(match parts.len() {
        0 => Rendered::atom("unknown"),
        1 => parts.remove(0),
        _ => Rendered {
            text: parts
                .into_iter()
                .map(|part| part.within(Binding::Intersection))
                .collect::<Vec<_>>()
                .join(" & "),
            binding: Binding::Intersection,
        },
    })
}

/// Renders `type` when it names primitives or an array.
fn primitive(
    types: &Value,
    object: &Map<String, Value>,
    indent: usize,
) -> Result<Rendered, String> {
    let names: Vec<&str> = match types {
        Value::String(name) => vec![name],
        Value::Array(names) => names
            .iter()
            .map(|name| name.as_str().ok_or("`type` lists a non-string"))
            .collect::<Result<_, _>>()?,
        other => return Err(format!("`type` is `{other}`")),
    };
    let rendered = names
        .into_iter()
        .map(|name| {
            Ok(Rendered::atom(match name {
                "string" => "string".to_owned(),
                "integer" | "number" => "number".to_owned(),
                "boolean" => "boolean".to_owned(),
                "null" => "null".to_owned(),
                "array" => {
                    let items = object.get("items").unwrap_or(&Value::Bool(true));
                    format!("{}[]", render(items, indent)?.within(Binding::Atom))
                }
                other => return Err(format!("`type` `{other}` cannot appear here")),
            }))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(union(rendered, &[], indent))
}

/// Renders `properties`, `required` and `additionalProperties` as an object
/// type. JSON Schema leaves an object open unless it says otherwise, and the
/// protocol ignores unknown members, so only an object without properties
/// gets an index signature.
fn object_literal(object: &Map<String, Value>, indent: usize) -> Result<String, String> {
    let empty = Map::new();
    let properties = match object.get("properties") {
        None => &empty,
        Some(properties) => properties
            .as_object()
            .ok_or("`properties` is not an object")?,
    };
    let required: Vec<&str> = object
        .get("required")
        .and_then(Value::as_array)
        .map(|names| names.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if properties.is_empty() {
        return match object.get("additionalProperties") {
            None | Some(Value::Bool(true)) => Ok("Record<string, unknown>".to_owned()),
            Some(Value::Bool(false)) => Ok("Record<string, never>".to_owned()),
            Some(values) => Ok(format!("Record<string, {}>", type_of(values, indent)?)),
        };
    }
    if let Some(values) = object.get("additionalProperties")
        && values.is_object()
    {
        return Err("`additionalProperties` with a schema beside `properties`".to_owned());
    }
    let mut members = Vec::new();
    for (key, schema) in properties {
        let optional = if required.contains(&key.as_str()) {
            ""
        } else {
            "?"
        };
        let key = if is_identifier(key) {
            key.clone()
        } else {
            literal(&Value::from(key.as_str()))?
        };
        let doc = jsdoc(schema.get("description"), indent + 2);
        let rendered =
            type_of(schema, indent + 2).map_err(|error| format!("member `{key}`: {error}"))?;
        let separator = if rendered.starts_with('\n') { "" } else { " " };
        members.push((doc, format!("{key}{optional}:{separator}{rendered}")));
    }
    // A lone undocumented member, such as the tag beside a `$ref`, stays on
    // one line.
    if let [(doc, member)] = members.as_slice()
        && doc.is_empty()
        && !member.contains('\n')
    {
        return Ok(format!("{{ {member} }}"));
    }
    let pad = " ".repeat(indent + 2);
    let mut out = String::from("{\n");
    for (doc, member) in members {
        out.push_str(&format!("{doc}{pad}{member};\n"));
    }
    out.push_str(&" ".repeat(indent));
    out.push('}');
    Ok(out)
}

/// Joins union members on one line when they fit, and otherwise one per
/// line, each after its JSDoc.
fn union(members: Vec<Rendered>, docs: &[Option<&Value>], indent: usize) -> Rendered {
    if members.len() == 1 {
        return members.into_iter().next().expect("one member");
    }
    // An intersection inside a union is correct without parentheses, and
    // they make it read as one member.
    let members: Vec<String> = members
        .into_iter()
        .map(|member| member.within(Binding::Atom))
        .collect();
    let line = members.join(" | ");
    let documented = docs.iter().any(Option::is_some);
    let text = if !documented && !line.contains('\n') && indent + line.len() < WIDTH {
        line
    } else {
        let pad = " ".repeat(indent + 2);
        members
            .iter()
            .enumerate()
            .map(|(index, member)| {
                let doc = jsdoc(docs.get(index).copied().flatten(), indent + 2);
                format!("\n{doc}{pad}| {member}")
            })
            .collect()
    };
    Rendered {
        text,
        binding: Binding::Union,
    }
}

fn reference_name(reference: &Value) -> Result<String, String> {
    reference
        .as_str()
        .and_then(|reference| reference.strip_prefix("#/$defs/"))
        .filter(|name| is_identifier(name))
        .map(str::to_owned)
        .ok_or(format!("`$ref` `{reference}` does not name a definition"))
}

fn literal(value: &Value) -> Result<String, String> {
    match value {
        Value::String(_) | Value::Number(_) | Value::Bool(_) | Value::Null => Ok(value.to_string()),
        other => Err(format!("`{other}` has no literal type")),
    }
}

fn jsdoc(description: Option<&Value>, indent: usize) -> String {
    let Some(text) = description.and_then(Value::as_str) else {
        return String::new();
    };
    let pad = " ".repeat(indent);
    let text = text.replace("*/", "*\\/");
    let lines: Vec<&str> = text.lines().collect();
    if let [line] = lines.as_slice() {
        return format!("{pad}/** {line} */\n");
    }
    let mut out = format!("{pad}/**\n");
    for line in lines {
        let line = line.trim_end();
        let space = if line.is_empty() { "" } else { " " };
        out.push_str(&format!("{pad} *{space}{line}\n"));
    }
    out.push_str(&format!("{pad} */\n"));
    out
}

fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_' || first == '$')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn internally_tagged_variants_keep_their_tag() {
        let schema = json!({
            "description": "The kinds.",
            "oneOf": [
                {
                    "description": "A message.",
                    "type": "object",
                    "properties": {
                        "type": {"type": "string", "const": "message"},
                        "text": {"type": "string"},
                    },
                    "required": ["type", "text"],
                },
                {
                    "type": "object",
                    "properties": {"type": {"type": "string", "const": "call"}},
                    "required": ["type"],
                    "$ref": "#/$defs/Call",
                },
            ],
        });
        assert_eq!(
            declaration("Kind", &schema).unwrap(),
            "/** The kinds. */
export type Kind =
  /** A message. */
  | {
      text: string;
      type: \"message\";
    }
  | ({ type: \"call\" } & Call);
"
        );
    }

    #[test]
    fn primitives_enums_and_nullables_render() {
        let cases = [
            (json!({"type": "integer", "enum": [1]}), "1"),
            (json!({"type": "string", "const": "2.0"}), "\"2.0\""),
            (
                json!({"type": "string", "enum": ["a", "b"]}),
                "\"a\" | \"b\"",
            ),
            (json!({"type": ["string", "null"]}), "string | null"),
            (
                json!({"type": "array", "items": {"anyOf": [{"type": "integer"}, {"type": "string"}]}}),
                "(number | string)[]",
            ),
            (
                json!({"type": "object", "additionalProperties": true}),
                "Record<string, unknown>",
            ),
            (
                json!({"anyOf": [{"$ref": "#/$defs/Id"}, {"type": "null"}]}),
                "Id | null",
            ),
            (json!(true), "unknown"),
            (json!({"description": "Anything."}), "unknown"),
        ];
        for (schema, expected) in cases {
            assert_eq!(type_of(&schema, 0).unwrap(), expected, "{schema}");
        }
    }

    #[test]
    fn optional_members_and_interfaces() {
        let schema = json!({
            "type": "object",
            "properties": {"id": {"type": "string"}, "model": {"type": ["string", "null"]}},
            "required": ["id"],
        });
        assert_eq!(
            declaration("Thread", &schema).unwrap(),
            "export interface Thread {\n  id: string;\n  model?: string | null;\n}\n"
        );
    }

    #[test]
    fn unknown_keywords_fail_the_generation() {
        let error =
            declaration("Pattern", &json!({"type": "string", "pattern": "^a"})).unwrap_err();
        assert_eq!(
            error,
            "definition `Pattern`: keyword `pattern` has no TypeScript rendering"
        );
        assert!(type_of(&json!({"$ref": "other.json#/X"}), 0).is_err());
        assert!(declaration("not-an-identifier", &json!(true)).is_err());
    }
}
