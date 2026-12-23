//! Renders the JSON Schema that `codex app-server generate-json-schema`
//! writes as Rust types with serde derives, under ADR 0044.
//!
//! The schema comes from serde types through `schemars`, so each construct
//! maps back onto a serde representation.
//!
//! - An object with `properties` becomes a struct. A member outside
//!   `required` becomes an `Option` that is left out when it is `None`.
//! - A string `enum` becomes an enum of unit variants.
//! - A `oneOf` or `anyOf` whose members share one required string member
//!   with a single value becomes an enum tagged by that member.
//! - A `oneOf` or `anyOf` of string enums and objects with exactly one
//!   member becomes an externally tagged enum. A trailing member that allows
//!   several types becomes an untagged `Unknown` variant holding the value.
//! - Any other `oneOf` or `anyOf` becomes an untagged enum.
//! - An `anyOf` with a `null` member becomes an `Option`.
//!
//! A keyword outside the supported set stops the generation with an error,
//! so a new construct gets a rule on purpose. The types ignore members the
//! schema does not list, and `additionalProperties: false` has no effect.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

/// Keywords that annotate or constrain a schema without changing its Rust
/// type.
const ANNOTATIONS: &[&str] = &[
    "$comment",
    "$schema",
    "default",
    "deprecated",
    "description",
    "examples",
    "format",
    "maxLength",
    "maximum",
    "minLength",
    "minimum",
    "readOnly",
    "title",
    "writeOnly",
];

/// Keywords the renderer turns into types.
const TYPE_KEYWORDS: &[&str] = &[
    "$ref",
    "additionalProperties",
    "allOf",
    "anyOf",
    "const",
    "enum",
    "items",
    "oneOf",
    "properties",
    "required",
    "type",
];

/// Prelude names the generated code uses unqualified, which no definition
/// may take.
const RESERVED: &[&str] = &["Box", "Option", "String", "Vec"];

/// The prefix of every `$ref` the renderer accepts.
const REFERENCE: &str = "#/definitions/";

/// A Rust type.
#[derive(Clone, Debug, PartialEq)]
enum Ty {
    Named(String),
    /// A primitive or `String`, by its Rust name.
    Primitive(&'static str),
    /// Any JSON value.
    Value,
    /// Any JSON object.
    Object,
    Map(Box<Ty>),
    Vec(Box<Ty>),
    Option(Box<Ty>),
    Boxed(Box<Ty>),
}

impl Ty {
    fn render(&self) -> String {
        match self {
            Ty::Named(name) => name.clone(),
            Ty::Primitive(name) => (*name).to_owned(),
            Ty::Value => "serde_json::Value".to_owned(),
            Ty::Object => "serde_json::Map<String, serde_json::Value>".to_owned(),
            Ty::Map(values) => format!("std::collections::BTreeMap<String, {}>", values.render()),
            Ty::Vec(items) => format!("Vec<{}>", items.render()),
            Ty::Option(inner) => format!("Option<{}>", inner.render()),
            Ty::Boxed(inner) => format!("Box<{}>", inner.render()),
        }
    }

    /// Calls `visit` on every named type held without a collection between,
    /// which is where a cycle needs a `Box`.
    fn visit_direct(&mut self, visit: &mut impl FnMut(&mut Ty)) {
        match self {
            Ty::Named(_) => visit(self),
            Ty::Option(inner) | Ty::Boxed(inner) => inner.visit_direct(visit),
            Ty::Primitive(_) | Ty::Value | Ty::Object | Ty::Map(_) | Ty::Vec(_) => {}
        }
    }
}

struct Field {
    json: String,
    ident: String,
    ty: Ty,
    /// Outside `required`, so the member is left out when it is `None`.
    optional: bool,
    flatten: bool,
    doc: Option<String>,
}

enum Body {
    Unit,
    Newtype(Ty),
    Struct(Vec<Field>),
}

struct Variant {
    ident: String,
    json: String,
    /// Tried after every tagged variant fails, as the catch-all of an
    /// externally tagged enum.
    untagged: bool,
    doc: Option<String>,
    body: Body,
}

enum Repr {
    External,
    Internal(String),
    Untagged,
}

enum Kind {
    Alias(Ty),
    Struct(Vec<Field>),
    Enum(Repr, Vec<Variant>),
}

struct Item {
    doc: Option<String>,
    kind: Kind,
}

impl Item {
    /// Every type the item holds, for the cycle search and for boxing.
    fn types(&mut self) -> Vec<&mut Ty> {
        fn fields(fields: &mut [Field]) -> impl Iterator<Item = &mut Ty> {
            fields.iter_mut().map(|field| &mut field.ty)
        }
        match &mut self.kind {
            Kind::Alias(ty) => vec![ty],
            Kind::Struct(members) => fields(members).collect(),
            Kind::Enum(_, variants) => variants
                .iter_mut()
                .flat_map(|variant| match &mut variant.body {
                    Body::Unit => Vec::new(),
                    Body::Newtype(ty) => vec![ty],
                    Body::Struct(members) => fields(members).collect(),
                })
                .collect(),
        }
    }
}

/// Renders every definition as Rust items, in name order. Each `$ref` must
/// have the form `#/definitions/Name` and name one of `definitions`.
pub fn render(definitions: &BTreeMap<String, Value>) -> Result<String, String> {
    let mut renderer = Renderer {
        definitions: definitions.keys().cloned().collect(),
        items: BTreeMap::new(),
    };
    for (name, schema) in definitions {
        renderer
            .definition(name, schema)
            .map_err(|error| format!("definition `{name}`: {error}"))?;
    }
    renderer.box_cycles();
    Ok(renderer.write())
}

struct Renderer {
    definitions: BTreeSet<String>,
    items: BTreeMap<String, Item>,
}

impl Renderer {
    fn definition(&mut self, name: &str, schema: &Value) -> Result<(), String> {
        if !is_type_name(name) {
            return Err("the name is not a Rust type name".to_owned());
        }
        if RESERVED.contains(&name) {
            return Err("the name shadows a prelude type".to_owned());
        }
        let doc = description(schema);
        let kind = match schema.as_object() {
            Some(object) => self.kind(name, object)?,
            None => Kind::Alias(self.ty(schema, name)?),
        };
        self.insert(name.to_owned(), Item { doc, kind })
    }

    /// Chooses how a named schema renders: an enum, a struct or an alias.
    fn kind(&mut self, name: &str, object: &Map<String, Value>) -> Result<Kind, String> {
        check_keywords(object)?;
        if object.contains_key("properties") {
            return Ok(Kind::Struct(self.fields(name, object, None)?));
        }
        if is_enumeration(object) {
            let (repr, variants) = self.enumeration(name, object)?;
            return Ok(Kind::Enum(repr, variants));
        }
        if is_type(object, "object") && is_open(object) {
            // An object with no members, such as an empty response.
            return Ok(Kind::Struct(Vec::new()));
        }
        Ok(Kind::Alias(self.ty(&Value::Object(object.clone()), name)?))
    }

    fn insert(&mut self, name: String, item: Item) -> Result<(), String> {
        if self.items.contains_key(&name) {
            return Err(format!("the type name `{name}` is taken twice"));
        }
        self.items.insert(name, item);
        Ok(())
    }

    /// Declares an inline schema as a type of its own, named after where it
    /// sits.
    fn inline(&mut self, name: &str, doc: Option<String>, kind: Kind) -> Result<Ty, String> {
        if self.definitions.contains(name) {
            return Err(format!(
                "the inline type `{name}` has the name of a definition"
            ));
        }
        self.insert(name.to_owned(), Item { doc, kind })?;
        Ok(Ty::Named(name.to_owned()))
    }

    /// The type of a schema in a member, an item or a variant. `name` is the
    /// name an inline enum or struct takes.
    fn ty(&mut self, schema: &Value, name: &str) -> Result<Ty, String> {
        let object = match schema {
            Value::Bool(true) => return Ok(Ty::Value),
            Value::Object(object) => object,
            other => return Err(format!("`{other}` cannot be rendered as a type")),
        };
        check_keywords(object)?;
        let shaping: Vec<&str> = object
            .keys()
            .map(String::as_str)
            .filter(|key| TYPE_KEYWORDS.contains(key))
            .collect();

        if let Some(all) = object.get("allOf") {
            // `schemars` wraps a `$ref` in `allOf` to give it a description.
            return match (all.as_array().map(Vec::as_slice), shaping.as_slice()) {
                (Some([only]), ["allOf"]) => self.ty(only, name),
                _ => Err("`allOf` with more than one member".to_owned()),
            };
        }
        if let Some(reference) = object.get("$ref") {
            if shaping != ["$ref"] {
                return Err("`$ref` beside other keywords".to_owned());
            }
            return Ok(Ty::Named(self.reference(reference)?));
        }
        for keyword in ["anyOf", "oneOf"] {
            let Some(members) = object.get(keyword) else {
                continue;
            };
            let members = members
                .as_array()
                .ok_or(format!("`{keyword}` is not an array"))?;
            let present: Vec<&Value> = members.iter().filter(|m| !is_null(m)).collect();
            if present.len() < members.len() {
                return match (present.as_slice(), shaping.as_slice()) {
                    ([only], [_]) => Ok(Ty::Option(Box::new(self.ty(only, name)?))),
                    _ => Err(format!("`{keyword}` with `null` and several other members")),
                };
            }
        }
        if is_enumeration(object) && !object.contains_key("properties") {
            let (repr, variants) = self.enumeration(name, object)?;
            return self.inline(name, description(schema), Kind::Enum(repr, variants));
        }

        let types: Vec<&str> = match object.get("type") {
            None => Vec::new(),
            Some(Value::String(single)) => vec![single.as_str()],
            Some(Value::Array(list)) => list
                .iter()
                .map(|t| t.as_str().ok_or("`type` lists a non-string"))
                .collect::<Result<_, _>>()?,
            Some(other) => return Err(format!("`type` is `{other}`")),
        };
        let present: Vec<&str> = types.iter().copied().filter(|t| *t != "null").collect();
        if present.len() < types.len() {
            let mut inner = object.clone();
            return match present.as_slice() {
                [single] => {
                    inner.insert("type".into(), Value::from(*single));
                    Ok(Ty::Option(Box::new(self.ty(&Value::Object(inner), name)?)))
                }
                // A request without params declares `params` as `null`.
                [] => Ok(Ty::Primitive("()")),
                _ => Ok(Ty::Option(Box::new(Ty::Value))),
            };
        }
        match present.as_slice() {
            // A value of several types stays a JSON value.
            [_, _, ..] => Ok(Ty::Value),
            ["string"] => Ok(Ty::Primitive("String")),
            ["boolean"] => Ok(Ty::Primitive("bool")),
            ["integer"] => integer(object.get("format")).map(Ty::Primitive),
            ["number"] => number(object.get("format")).map(Ty::Primitive),
            ["array"] => {
                let items = object.get("items").unwrap_or(&Value::Bool(true));
                if items.is_array() {
                    return Err("`items` as a tuple".to_owned());
                }
                Ok(Ty::Vec(Box::new(self.ty(items, &format!("{name}Item"))?)))
            }
            ["object"] if object.contains_key("properties") => {
                let fields = self.fields(name, object, None)?;
                self.inline(name, description(schema), Kind::Struct(fields))
            }
            ["object"] => match object.get("additionalProperties") {
                None | Some(Value::Bool(_)) => Ok(Ty::Object),
                Some(values) => Ok(Ty::Map(Box::new(self.ty(values, &format!("{name}Value"))?))),
            },
            [other] => Err(format!("`type` `{other}` cannot appear here")),
            [] if shaping.is_empty() => Ok(Ty::Value),
            [] => Err(format!("keywords {shaping:?} without a `type`")),
        }
    }

    fn reference(&self, reference: &Value) -> Result<String, String> {
        let name = reference
            .as_str()
            .and_then(|reference| reference.strip_prefix(REFERENCE))
            .ok_or(format!("`$ref` `{reference}` is not a local definition"))?;
        if !self.definitions.contains(name) {
            return Err(format!("`$ref` `{reference}` names no definition"));
        }
        Ok(name.to_owned())
    }

    /// The members of an object schema as fields. `skip` names the tag of an
    /// internally tagged variant, which serde reads itself.
    fn fields(
        &mut self,
        owner: &str,
        object: &Map<String, Value>,
        skip: Option<&str>,
    ) -> Result<Vec<Field>, String> {
        if !matches!(object.get("type"), None | Some(Value::String(_)))
            || !matches!(
                object.get("additionalProperties"),
                None | Some(Value::Bool(_))
            )
        {
            return Err(
                "an object with `properties` and another `type` or `additionalProperties` schema"
                    .to_owned(),
            );
        }
        let empty = Map::new();
        let properties = match object.get("properties") {
            None => &empty,
            Some(properties) => properties
                .as_object()
                .ok_or("`properties` is not an object")?,
        };
        let required: BTreeSet<&str> = object
            .get("required")
            .and_then(Value::as_array)
            .map(|names| names.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let mut fields = Vec::new();
        for (key, schema) in properties {
            if Some(key.as_str()) == skip {
                continue;
            }
            let ident = field_name(key)?;
            let optional = !required.contains(key.as_str());
            let mut ty = self
                .ty(schema, &format!("{owner}{}", type_name(key)?))
                .map_err(|error| format!("member `{key}`: {error}"))?;
            if optional && !matches!(ty, Ty::Option(_)) {
                ty = Ty::Option(Box::new(ty));
            }
            fields.push(Field {
                json: key.clone(),
                ident,
                ty,
                optional,
                flatten: false,
                doc: description(schema),
            });
        }
        if is_enumeration(object) {
            // Members beside a `oneOf` or `anyOf` that adds alternatives,
            // such as two ways of naming an image.
            let name = format!("{owner}Variant");
            let (repr, variants) = self.enumeration(&name, object)?;
            let ty = self.inline(&name, None, Kind::Enum(repr, variants))?;
            fields.push(Field {
                json: String::new(),
                ident: "variant".to_owned(),
                ty,
                optional: false,
                flatten: true,
                doc: None,
            });
        }
        let mut seen = BTreeSet::new();
        for field in &fields {
            if !seen.insert(&field.ident) {
                return Err(format!("two members become the field `{}`", field.ident));
            }
        }
        Ok(fields)
    }

    /// The variants of a string `enum`, `oneOf` or `anyOf`.
    fn enumeration(
        &mut self,
        name: &str,
        object: &Map<String, Value>,
    ) -> Result<(Repr, Vec<Variant>), String> {
        if object.contains_key("enum") {
            let mut variants = unit_variants(object, None)?;
            disambiguate(&mut variants)?;
            return Ok((Repr::External, variants));
        }
        let members = alternatives(object)?;
        let variants = if let Some(tag) = internal_tag(members) {
            let variants = members
                .iter()
                .map(|member| self.internal_variant(name, member, &tag))
                .collect::<Result<_, _>>()?;
            (Repr::Internal(tag), variants)
        } else if let Some((tagged, catch_all)) = external(members) {
            let mut variants = Vec::new();
            for member in tagged {
                variants.extend(self.external_variants(name, member)?);
            }
            if catch_all {
                variants.push(Variant {
                    ident: "Unknown".to_owned(),
                    json: String::new(),
                    untagged: true,
                    doc: Some("A value outside the listed forms.".to_owned()),
                    body: Body::Newtype(Ty::Value),
                });
            }
            (Repr::External, variants)
        } else {
            let variants = members
                .iter()
                .enumerate()
                .map(|(index, member)| self.untagged_variant(name, index, member))
                .collect::<Result<_, _>>()?;
            (Repr::Untagged, variants)
        };
        let (repr, mut variants) = variants;
        disambiguate(&mut variants)?;
        Ok((repr, variants))
    }

    fn internal_variant(
        &mut self,
        name: &str,
        member: &Value,
        tag: &str,
    ) -> Result<Variant, String> {
        let object = member
            .as_object()
            .ok_or("a tagged member is not an object")?;
        check_keywords(object)?;
        let value = single_value(&object["properties"][tag]).ok_or("the tag has no value")?;
        let ident = type_name(value)?;
        let fields = self.fields(&format!("{name}{ident}"), object, Some(tag))?;
        Ok(Variant {
            ident,
            json: value.to_owned(),
            untagged: false,
            doc: description(member),
            body: if fields.is_empty() {
                Body::Unit
            } else {
                Body::Struct(fields)
            },
        })
    }

    fn external_variants(&mut self, name: &str, member: &Value) -> Result<Vec<Variant>, String> {
        let object = member.as_object().ok_or("a member is not an object")?;
        check_keywords(object)?;
        if object.contains_key("enum") {
            return unit_variants(object, description(member));
        }
        let (key, schema) = object["properties"]
            .as_object()
            .and_then(|properties| properties.iter().next())
            .ok_or("an externally tagged member has no member")?;
        let ident = type_name(key)?;
        let body = match schema.as_object() {
            Some(inner) if inner.contains_key("properties") => {
                check_keywords(inner)?;
                Body::Struct(self.fields(&format!("{name}{ident}"), inner, None)?)
            }
            _ => Body::Newtype(self.ty(schema, &format!("{name}{ident}"))?),
        };
        Ok(vec![Variant {
            ident,
            json: key.clone(),
            untagged: false,
            doc: description(member),
            body,
        }])
    }

    fn untagged_variant(
        &mut self,
        name: &str,
        index: usize,
        member: &Value,
    ) -> Result<Variant, String> {
        let object = member.as_object().ok_or("a member is not an object")?;
        check_keywords(object)?;
        let doc = description(member);
        if let Some(reference) = object.get("$ref") {
            let target = self.reference(reference)?;
            return Ok(Variant {
                ident: target.clone(),
                json: String::new(),
                untagged: false,
                doc,
                body: Body::Newtype(Ty::Named(target)),
            });
        }
        if object.contains_key("properties") {
            let ident = match object.get("title").and_then(Value::as_str) {
                Some(title) => type_name(title)?,
                None => format!("Variant{index}"),
            };
            let fields = self.fields(&format!("{name}{ident}"), object, None)?;
            return Ok(Variant {
                ident,
                json: String::new(),
                untagged: false,
                doc,
                body: Body::Struct(fields),
            });
        }
        let ident = match object.get("type").and_then(Value::as_str) {
            Some("string") => "String",
            Some("integer") => "Integer",
            Some("number") => "Number",
            Some("boolean") => "Boolean",
            Some("array") => "Array",
            Some("object") => "Object",
            _ => return Err(format!("untagged member {index} has no single `type`")),
        }
        .to_owned();
        let ty = self.ty(member, &format!("{name}{ident}"))?;
        Ok(Variant {
            ident,
            json: String::new(),
            untagged: false,
            doc,
            body: Body::Newtype(ty),
        })
    }

    /// Boxes each named type held directly by a type it reaches again, so
    /// recursive types have a size.
    fn box_cycles(&mut self) {
        let edges: BTreeMap<String, BTreeSet<String>> = self
            .items
            .iter_mut()
            .map(|(name, item)| {
                let mut targets = BTreeSet::new();
                for ty in item.types() {
                    ty.visit_direct(&mut |ty| {
                        if let Ty::Named(target) = ty {
                            targets.insert(target.clone());
                        }
                    });
                }
                (name.clone(), targets)
            })
            .collect();
        let reaches = |from: &str, to: &str| -> bool {
            let mut stack = vec![from.to_owned()];
            let mut seen = BTreeSet::new();
            while let Some(next) = stack.pop() {
                if next == to {
                    return true;
                }
                if seen.insert(next.clone())
                    && let Some(targets) = edges.get(&next)
                {
                    stack.extend(targets.iter().cloned());
                }
            }
            false
        };
        for (name, item) in &mut self.items {
            for ty in item.types() {
                ty.visit_direct(&mut |ty| {
                    if let Ty::Named(target) = ty
                        && reaches(target, name)
                    {
                        *ty = Ty::Boxed(Box::new(ty.clone()));
                    }
                });
            }
        }
    }

    fn write(&self) -> String {
        let mut out = String::new();
        for (name, item) in &self.items {
            out.push('\n');
            out.push_str(&doc_comment(item.doc.as_deref(), 0));
            match &item.kind {
                Kind::Alias(ty) => {
                    out.push_str(&format!("pub type {name} = {};\n", ty.render()));
                }
                Kind::Struct(fields) => {
                    let mut derives = vec!["Clone", "Debug"];
                    if fields.iter().all(|field| field.optional) {
                        derives.push("Default");
                    }
                    derives.extend(["PartialEq", "serde::Deserialize", "serde::Serialize"]);
                    out.push_str(&format!("#[derive({})]\n", derives.join(", ")));
                    if fields.is_empty() {
                        out.push_str(&format!("pub struct {name} {{}}\n"));
                    } else {
                        out.push_str(&format!("pub struct {name} {{\n"));
                        out.push_str(&write_fields(fields, 4, "pub "));
                        out.push_str("}\n");
                    }
                }
                Kind::Enum(repr, variants) => {
                    let unit = matches!(repr, Repr::External)
                        && variants.iter().all(|v| matches!(v.body, Body::Unit));
                    let derives = if unit {
                        "Clone, Copy, Debug, Eq, Hash, PartialEq, serde::Deserialize, serde::Serialize"
                    } else {
                        "Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize"
                    };
                    out.push_str(&format!("#[derive({derives})]\n"));
                    match repr {
                        Repr::External => {}
                        Repr::Internal(tag) => {
                            out.push_str(&format!("#[serde(tag = {})]\n", string(tag)));
                        }
                        Repr::Untagged => out.push_str("#[serde(untagged)]\n"),
                    }
                    out.push_str(&format!("pub enum {name} {{\n"));
                    for variant in variants {
                        out.push_str(&write_variant(variant, repr));
                    }
                    out.push_str("}\n");
                }
            }
        }
        out
    }
}

fn write_variant(variant: &Variant, repr: &Repr) -> String {
    let mut out = doc_comment(variant.doc.as_deref(), 4);
    if variant.untagged {
        out.push_str("    #[serde(untagged)]\n");
    } else if !matches!(repr, Repr::Untagged) && variant.json != variant.ident {
        out.push_str(&format!(
            "    #[serde(rename = {})]\n",
            string(&variant.json)
        ));
    }
    match &variant.body {
        Body::Unit => out.push_str(&format!("    {},\n", variant.ident)),
        Body::Newtype(ty) => out.push_str(&format!("    {}({}),\n", variant.ident, ty.render())),
        Body::Struct(fields) => {
            out.push_str(&format!("    {} {{\n", variant.ident));
            out.push_str(&write_fields(fields, 8, ""));
            out.push_str("    },\n");
        }
    }
    out
}

fn write_fields(fields: &[Field], indent: usize, visibility: &str) -> String {
    let pad = " ".repeat(indent);
    let mut out = String::new();
    for field in fields {
        out.push_str(&doc_comment(field.doc.as_deref(), indent));
        let mut attributes = Vec::new();
        if field.flatten {
            attributes.push("flatten".to_owned());
        } else if field.ident.trim_start_matches("r#") != field.json {
            attributes.push(format!("rename = {}", string(&field.json)));
        }
        if field.optional {
            attributes.push("skip_serializing_if = \"Option::is_none\"".to_owned());
        }
        if !attributes.is_empty() {
            out.push_str(&format!("{pad}#[serde({})]\n", attributes.join(", ")));
        }
        out.push_str(&format!(
            "{pad}{visibility}{}: {},\n",
            field.ident,
            field.ty.render()
        ));
    }
    out
}

/// Renames variants whose names collide, such as those of `openai/form`
/// and `openaiForm`, by spelling out the separators in their JSON names.
fn disambiguate(variants: &mut [Variant]) -> Result<(), String> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for variant in variants.iter() {
        *counts.entry(variant.ident.clone()).or_default() += 1;
    }
    for variant in variants.iter_mut() {
        if counts[&variant.ident] > 1 && !variant.json.is_empty() {
            let spelled = variant
                .json
                .replace('/', " slash ")
                .replace('-', " dash ")
                .replace('.', " dot ");
            variant.ident = type_name(&spelled)?;
        }
    }
    let mut seen = BTreeSet::new();
    for variant in variants.iter() {
        if !seen.insert(&variant.ident) {
            return Err(format!(
                "two members become the variant `{}`",
                variant.ident
            ));
        }
    }
    Ok(())
}

/// The unit variants of a string `enum`, each documented with `doc`.
fn unit_variants(object: &Map<String, Value>, doc: Option<String>) -> Result<Vec<Variant>, String> {
    let values = object["enum"].as_array().ok_or("`enum` is not an array")?;
    values
        .iter()
        .map(|value| {
            let value = value
                .as_str()
                .ok_or(format!("`enum` value `{value}` is not a string"))?;
            Ok(Variant {
                ident: type_name(value)?,
                json: value.to_owned(),
                untagged: false,
                doc: doc.clone(),
                body: Body::Unit,
            })
        })
        .collect()
}

/// The members of a `oneOf` or `anyOf`. When both appear, one of them must
/// only constrain which members are required, and it is ignored.
fn alternatives(object: &Map<String, Value>) -> Result<&[Value], String> {
    let list = |keyword: &str| object.get(keyword).and_then(Value::as_array);
    let constraint_only = |members: &[Value]| {
        members.iter().all(|member| {
            member.as_object().is_some_and(|member| {
                member
                    .keys()
                    .all(|key| ["required", "title", "description"].contains(&key.as_str()))
            })
        })
    };
    match (list("oneOf"), list("anyOf")) {
        (Some(members), None) | (None, Some(members)) => Ok(members),
        (Some(one), Some(any)) if constraint_only(one) => Ok(any),
        (Some(one), Some(any)) if constraint_only(any) => Ok(one),
        (Some(_), Some(_)) => Err("`oneOf` and `anyOf` together".to_owned()),
        (None, None) => Err("no `oneOf` or `anyOf`".to_owned()),
    }
}

/// The member every alternative tags itself with, when there is one.
fn internal_tag(members: &[Value]) -> Option<String> {
    let mut common: Option<BTreeSet<String>> = None;
    for member in members {
        let object = member.as_object()?;
        if !is_type(object, "object") {
            return None;
        }
        let properties = object.get("properties")?.as_object()?;
        let required: BTreeSet<&str> = object
            .get("required")?
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let tags: BTreeSet<String> = properties
            .iter()
            .filter(|(key, schema)| {
                required.contains(key.as_str()) && single_value(schema).is_some()
            })
            .map(|(key, _)| key.clone())
            .collect();
        common = Some(match common {
            None => tags,
            Some(previous) => previous.intersection(&tags).cloned().collect(),
        });
    }
    let common = common?;
    match common.len() {
        1 => common.into_iter().next(),
        _ => None,
    }
}

/// Splits the members of an externally tagged enum from a trailing
/// catch-all, or returns `None` when the members do not have that form.
fn external(members: &[Value]) -> Option<(&[Value], bool)> {
    let (tagged, catch_all) = match members.split_last() {
        Some((last, rest)) if is_catch_all(last) => (rest, true),
        _ => (members, false),
    };
    let every = tagged.iter().all(|member| {
        let Some(object) = member.as_object() else {
            return false;
        };
        if is_type(object, "string") && object.contains_key("enum") {
            return true;
        }
        let properties = object.get("properties").and_then(Value::as_object);
        let required = object.get("required").and_then(Value::as_array);
        matches!(
            (properties, required, object.get("additionalProperties")),
            (Some(properties), Some(required), Some(Value::Bool(false)))
                if properties.len() == 1
                    && required.len() == 1
                    && properties.contains_key(required[0].as_str().unwrap_or_default())
        )
    });
    (every && !tagged.is_empty()).then_some((tagged, catch_all))
}

/// A member that allows any value of several types.
fn is_catch_all(member: &Value) -> bool {
    match member {
        Value::Bool(true) => true,
        Value::Object(object) => {
            object
                .keys()
                .all(|key| key == "type" || ANNOTATIONS.contains(&key.as_str()))
                && object
                    .get("type")
                    .and_then(Value::as_array)
                    .is_some_and(|types| types.len() > 1)
        }
        _ => false,
    }
}

fn is_enumeration(object: &Map<String, Value>) -> bool {
    let nullable = ["anyOf", "oneOf"].iter().any(|keyword| {
        object
            .get(*keyword)
            .and_then(Value::as_array)
            .is_some_and(|members| members.iter().any(is_null))
    });
    let string_enum = object
        .get("enum")
        .and_then(Value::as_array)
        .is_some_and(|values| values.iter().all(Value::is_string))
        && matches!(object.get("type"), None | Some(Value::String(_)));
    !nullable && (string_enum || object.contains_key("oneOf") || object.contains_key("anyOf"))
}

fn is_null(schema: &Value) -> bool {
    schema.get("type") == Some(&Value::from("null"))
}

fn is_type(object: &Map<String, Value>, name: &str) -> bool {
    object.get("type") == Some(&Value::from(name))
}

/// An object schema that lists no members and allows any.
fn is_open(object: &Map<String, Value>) -> bool {
    !object.contains_key("properties")
        && matches!(
            object.get("additionalProperties"),
            None | Some(Value::Bool(true))
        )
}

/// The one value of a string schema with a single-value `enum`.
fn single_value(schema: &Value) -> Option<&str> {
    let object = schema.as_object()?;
    if !is_type(object, "string") {
        return None;
    }
    match object.get("enum")?.as_array()?.as_slice() {
        [Value::String(value)] => Some(value),
        _ => None,
    }
}

fn check_keywords(object: &Map<String, Value>) -> Result<(), String> {
    match object
        .keys()
        .find(|key| !ANNOTATIONS.contains(&key.as_str()) && !TYPE_KEYWORDS.contains(&key.as_str()))
    {
        Some(keyword) => Err(format!("keyword `{keyword}` has no Rust rendering")),
        None => Ok(()),
    }
}

fn integer(format: Option<&Value>) -> Result<&'static str, String> {
    match format.and_then(Value::as_str) {
        None | Some("int64") => Ok("i64"),
        Some("int32") => Ok("i32"),
        Some("uint8") => Ok("u8"),
        Some("uint16") => Ok("u16"),
        Some("uint32") => Ok("u32"),
        Some("uint64" | "uint") => Ok("u64"),
        Some(other) => Err(format!("integer format `{other}` has no Rust type")),
    }
}

fn number(format: Option<&Value>) -> Result<&'static str, String> {
    match format.and_then(Value::as_str) {
        None | Some("double") => Ok("f64"),
        Some("float") => Ok("f32"),
        Some(other) => Err(format!("number format `{other}` has no Rust type")),
    }
}

fn description(schema: &Value) -> Option<String> {
    schema
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn doc_comment(doc: Option<&str>, indent: usize) -> String {
    let Some(doc) = doc else {
        return String::new();
    };
    let pad = " ".repeat(indent);
    doc.lines()
        .map(|line| {
            let line = line.trim_end();
            if line.is_empty() {
                format!("{pad}///\n")
            } else {
                format!("{pad}/// {line}\n")
            }
        })
        .collect()
}

/// A Rust string literal.
fn string(text: &str) -> String {
    format!("{text:?}")
}

/// Splits a name into words at separators and at lower to upper case steps.
fn words(name: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut previous: Option<char> = None;
    for c in name.chars() {
        if !c.is_ascii_alphanumeric() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            previous = None;
            continue;
        }
        if c.is_ascii_uppercase()
            && previous.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit())
            && !current.is_empty()
        {
            words.push(std::mem::take(&mut current));
        }
        current.push(c);
        previous = Some(c);
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// An `UpperCamelCase` name for a variant or an inline type.
fn type_name(name: &str) -> Result<String, String> {
    let mut out = String::new();
    for word in words(name) {
        let all_upper = word.chars().all(|c| !c.is_ascii_lowercase());
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            if all_upper {
                out.extend(chars.map(|c| c.to_ascii_lowercase()));
            } else {
                out.extend(chars);
            }
        }
    }
    if out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, 'V');
    }
    if !is_type_name(&out) || out == "Self" {
        return Err(format!("`{name}` has no Rust type name"));
    }
    Ok(out)
}

/// A `snake_case` field name, as a raw identifier when it is a keyword.
fn field_name(name: &str) -> Result<String, String> {
    let snake = words(name)
        .iter()
        .map(|word| word.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("_");
    if snake.is_empty() || snake.starts_with(|c: char| c.is_ascii_digit()) {
        return Err(format!("`{name}` has no Rust field name"));
    }
    Ok(match snake.as_str() {
        "self" | "super" | "crate" => format!("{snake}_"),
        keyword if KEYWORDS.contains(&keyword) => format!("r#{keyword}"),
        _ => snake,
    })
}

const KEYWORDS: &[&str] = &[
    "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "do", "dyn",
    "else", "enum", "extern", "false", "final", "fn", "for", "gen", "if", "impl", "in", "let",
    "loop", "macro", "match", "mod", "move", "mut", "override", "priv", "pub", "ref", "return",
    "static", "struct", "trait", "true", "try", "type", "typeof", "unsafe", "unsized", "use",
    "virtual", "where", "while", "yield",
];

fn is_type_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|first| first.is_ascii_uppercase())
        && chars.all(|c| c.is_ascii_alphanumeric())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn render_one(name: &str, schema: Value) -> Result<String, String> {
        render(&BTreeMap::from([(name.to_owned(), schema)]))
    }

    #[test]
    fn structs_rename_members_and_skip_absent_options() {
        let rendered = render_one(
            "Thread",
            json!({
                "description": "A thread.",
                "type": "object",
                "properties": {
                    "threadId": {"type": "string"},
                    "type": {"type": "string"},
                    "turnCount": {"type": ["integer", "null"], "format": "uint32", "minimum": 0},
                },
                "required": ["threadId", "type"],
            }),
        )
        .unwrap();
        assert_eq!(
            rendered,
            "
/// A thread.
#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct Thread {
    #[serde(rename = \"threadId\")]
    pub thread_id: String,
    #[serde(rename = \"turnCount\", skip_serializing_if = \"Option::is_none\")]
    pub turn_count: Option<u32>,
    pub r#type: String,
}
"
        );
    }

    #[test]
    fn internally_tagged_members_become_variants() {
        let rendered = render_one(
            "Status",
            json!({"oneOf": [
                {
                    "type": "object",
                    "properties": {"type": {"type": "string", "enum": ["idle"]}},
                    "required": ["type"],
                },
                {
                    "description": "Working.",
                    "type": "object",
                    "properties": {
                        "type": {"type": "string", "enum": ["active"]},
                        "flags": {"type": "array", "items": {"type": "string"}},
                    },
                    "required": ["type", "flags"],
                },
            ]}),
        )
        .unwrap();
        assert_eq!(
            rendered,
            "
#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(tag = \"type\")]
pub enum Status {
    #[serde(rename = \"idle\")]
    Idle,
    /// Working.
    #[serde(rename = \"active\")]
    Active {
        flags: Vec<String>,
    },
}
"
        );
    }

    #[test]
    fn external_tags_keep_a_catch_all() {
        let rendered = render_one(
            "Decision",
            json!({"anyOf": [
                {"type": "string", "enum": ["accept", "on-request"]},
                {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {"amend": {"$ref": "#/definitions/Decision"}},
                    "required": ["amend"],
                },
                {"type": ["string", "object"]},
            ]}),
        )
        .unwrap();
        assert_eq!(
            rendered,
            "
#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub enum Decision {
    #[serde(rename = \"accept\")]
    Accept,
    #[serde(rename = \"on-request\")]
    OnRequest,
    #[serde(rename = \"amend\")]
    Amend(Box<Decision>),
    /// A value outside the listed forms.
    #[serde(untagged)]
    Unknown(serde_json::Value),
}
"
        );
    }

    #[test]
    fn plain_string_enums_are_copy() {
        let rendered = render_one(
            "Mode",
            json!({"type": "string", "enum": ["read-only", "never"]}),
        )
        .unwrap();
        assert!(rendered.contains("#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq,"));
        assert!(rendered.contains("    #[serde(rename = \"read-only\")]\n    ReadOnly,\n"));
    }

    #[test]
    fn other_alternatives_are_untagged() {
        let rendered = render_one(
            "Id",
            json!({"anyOf": [{"type": "string"}, {"type": "integer", "format": "int64"}]}),
        )
        .unwrap();
        assert!(rendered.contains(
            "#[serde(untagged)]\npub enum Id {\n    String(String),\n    Integer(i64),\n}"
        ));
    }

    #[test]
    fn nullable_references_become_options() {
        let definitions = BTreeMap::from([
            ("Id".to_owned(), json!({"type": "string"})),
            (
                "Holder".to_owned(),
                json!({
                    "type": "object",
                    "properties": {
                        "id": {"anyOf": [{"$ref": "#/definitions/Id"}, {"type": "null"}]},
                        "described": {"description": "Wrapped.", "allOf": [{"$ref": "#/definitions/Id"}]},
                        "params": {"type": "null"},
                    },
                    "required": ["id", "described"],
                }),
            ),
        ]);
        let rendered = render(&definitions).unwrap();
        assert!(rendered.contains("    pub id: Option<Id>,\n"), "{rendered}");
        assert!(
            rendered.contains("    /// Wrapped.\n    pub described: Id,\n"),
            "{rendered}"
        );
        assert!(
            rendered.contains("    pub params: Option<()>,\n"),
            "{rendered}"
        );
        assert!(rendered.contains("pub type Id = String;\n"), "{rendered}");
    }

    #[test]
    fn members_beside_alternatives_are_flattened() {
        let rendered = render_one(
            "Notification",
            json!({
                "properties": {"emittedAtMs": {"type": "integer", "format": "int64"}},
                "oneOf": [{
                    "type": "object",
                    "properties": {"method": {"type": "string", "enum": ["turn/started"]}},
                    "required": ["method"],
                }],
            }),
        )
        .unwrap();
        assert!(
            rendered.contains("    #[serde(flatten)]\n    pub variant: NotificationVariant,\n")
        );
        assert!(rendered.contains("#[serde(tag = \"method\")]\npub enum NotificationVariant {"));
        assert!(rendered.contains("    #[serde(rename = \"turn/started\")]\n    TurnStarted,\n"));
    }

    #[test]
    fn colliding_variants_spell_out_separators() {
        let rendered = render_one(
            "Mode",
            json!({"type": "string", "enum": ["openai/form", "openaiForm"]}),
        )
        .unwrap();
        assert!(rendered.contains("    OpenaiSlashForm,\n"));
        assert!(rendered.contains("    OpenaiForm,\n"));
        assert!(render_one("Mode", json!({"type": "string", "enum": ["a_b", "aB"]})).is_err());
    }

    #[test]
    fn unsupported_constructs_fail_the_generation() {
        let error = render_one("Pattern", json!({"type": "string", "pattern": "^a"})).unwrap_err();
        assert_eq!(
            error,
            "definition `Pattern`: keyword `pattern` has no Rust rendering"
        );
        assert!(render_one("Other", json!({"$ref": "other.json#/X"})).is_err());
        assert!(render_one("Missing", json!({"$ref": "#/definitions/Nowhere"})).is_err());
        assert!(
            render_one(
                "Tuple",
                json!({"type": "array", "items": [{"type": "string"}]})
            )
            .is_err()
        );
        assert!(render_one("Wide", json!({"type": "integer", "format": "int128"})).is_err());
        assert!(render_one("String", json!({"type": "string"})).is_err());
        assert!(render_one("lower", json!({"type": "string"})).is_err());
    }

    #[test]
    fn names_follow_rust_conventions() {
        assert_eq!(
            type_name("item/commandExecution/requestApproval").unwrap(),
            "ItemCommandExecutionRequestApproval"
        );
        assert_eq!(type_name("HTTP").unwrap(), "Http");
        assert_eq!(type_name("5.1").unwrap(), "V51");
        assert_eq!(field_name("httpStatusCode").unwrap(), "http_status_code");
        assert_eq!(field_name("_meta").unwrap(), "meta");
        assert_eq!(field_name("type").unwrap(), "r#type");
        assert_eq!(field_name("self").unwrap(), "self_");
    }
}
