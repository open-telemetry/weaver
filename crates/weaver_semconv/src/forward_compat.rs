// SPDX-License-Identifier: Apache-2.0

//! Forward compatibility for v2 semantic convention files (`definition/2.N`,
//! `definition_manifest/2.N`, `manifest/2.N`, and `resolved/2.N`).
//!
//! Files declaring a minor version newer than [`DEFINITION_MINOR_VERSION`] are loaded leniently:
//! properties unknown to this build are dropped and unknown variants of open enums degrade as
//! described by [`VARIANT_POLICIES`]. Files declaring a known minor version are parsed strictly.

use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};

/// Newest `definition/2.N` and `definition_manifest/2.N` minor version this build understands.
pub const DEFINITION_MINOR_VERSION: u32 = 0;

/// When enabled, files declaring a newer definition minor version fail instead of loading leniently.
static STRICT_MODE: AtomicBool = AtomicBool::new(false);

/// Enables strict mode, rejecting definition files and manifests with a newer minor version.
pub fn enable_strict_mode() {
    STRICT_MODE.store(true, Ordering::Relaxed);
}

/// Disables strict mode.
pub fn disable_strict_mode() {
    STRICT_MODE.store(false, Ordering::Relaxed);
}

/// Returns true if strict mode is enabled.
#[must_use]
pub fn is_strict_mode_enabled() -> bool {
    STRICT_MODE.load(Ordering::Relaxed)
}

/// What to remove when a value is an unknown variant.
#[derive(Debug)]
pub(crate) enum Target {
    /// The value itself (`0`) or its n-th ancestor, removed from its parent list or object.
    Ancestor(usize),
    /// The nearest enclosing property with this name.
    Property(&'static str),
}

/// How an unknown variant of an open enum degrades.
#[derive(Debug)]
pub(crate) enum Fallback {
    /// Replace the whole value.
    Replace(&'static str),
    /// Keep the object and switch its tag, dropping fields the new variant doesn't have.
    Retag {
        tag: &'static str,
        value: &'static str,
        /// Fields to populate if absent on the unknown variant so the fallback variant deserializes.
        defaults: &'static [(&'static str, &'static str)],
    },
    /// Remove it from the document.
    Drop(Target),
}

/// What an older weaver does with a variant it doesn't know.
#[derive(Debug)]
pub(crate) enum Policy {
    /// New variants are allowed in a minor version; older weavers apply the fallback.
    Open(Fallback),
    /// New variants require a major version. Lists the known variants.
    Closed(#[allow(dead_code, reason = "checked by tests")] &'static [&'static str]),
    /// Variants are a subset of another enum and degrade with it.
    PartOf(#[allow(dead_code, reason = "checked by tests")] &'static str),
}

/// Every enum and variant type in the definition and definition manifest schemas, by `$defs`
/// name or `$defs`-relative path for inlined types.
///
/// A test fails when the schema has a variant type missing here or a closed enum gains a
/// variant: give a new type a fallback, or mark it closed and accept that new variants need a
/// new major version.
pub(crate) const VARIANT_POLICIES: &[(&str, Policy)] = &[
    ("AttributeType", Policy::Open(Fallback::Replace("any"))),
    ("PrimitiveOrArrayTypeSpec", Policy::PartOf("AttributeType")),
    ("TemplateTypeSpec", Policy::PartOf("AttributeType")),
    (
        "RequirementLevel",
        Policy::Open(Fallback::Replace("opt_in")),
    ),
    (
        "BasicRequirementLevelSpec",
        Policy::PartOf("RequirementLevel"),
    ),
    (
        "Deprecated",
        Policy::Open(Fallback::Retag {
            tag: "reason",
            value: "uncategorized",
            defaults: &[("note", "")],
        }),
    ),
    ("Stability", Policy::Open(Fallback::Replace("development"))),
    (
        "AttributeGroup",
        Policy::Open(Fallback::Retag {
            tag: "visibility",
            value: "internal",
            defaults: &[],
        }),
    ),
    (
        "Examples",
        Policy::Open(Fallback::Drop(Target::Ancestor(0))),
    ),
    // Dropping an attribute reference would change the signal as much as dropping the signal.
    (
        "AttributeOrGroupRef",
        Policy::Closed(&["AttributeRef", "GroupRef"]),
    ),
    (
        "SpanAttributeOrGroupRef",
        Policy::Closed(&["SpanAttributeRef", "SpanGroupRef"]),
    ),
    (
        "EntityRefinement/properties/description/items",
        Policy::Closed(&["AttributeRef", "AttributeUnref"]),
    ),
    (
        "EventRefinement/properties/attributes/items",
        Policy::Closed(&["AttributeRef", "GroupRef", "AttributeUnref"]),
    ),
    (
        "MetricRefinement/properties/attributes/items",
        Policy::Closed(&["AttributeRef", "GroupRef", "AttributeUnref"]),
    ),
    (
        "SpanRefinement/properties/attributes/items",
        Policy::Closed(&["SpanAttributeRef", "SpanGroupRef", "AttributeUnref"]),
    ),
    // A span name template without one of its parts would produce a wrong name.
    (
        "SpanNameTemplate",
        Policy::Open(Fallback::Drop(Target::Ancestor(0))),
    ),
    // Part -> `parts` -> template.
    (
        "TemplatePart",
        Policy::Open(Fallback::Drop(Target::Ancestor(2))),
    ),
    // Dropping one entry of a `one_of`/`all_of` would change what the expression means.
    (
        "EntityAssociation",
        Policy::Open(Fallback::Drop(Target::Property("entity_associations"))),
    ),
    // Dropping the signal would break everything that refines or imports it.
    (
        "InstrumentSpec",
        Policy::Closed(&["updowncounter", "counter", "gauge", "histogram"]),
    ),
    (
        "SpanKindSpec",
        Policy::Closed(&["internal", "client", "server", "producer", "consumer"]),
    ),
    // A new value type comes with a new attribute type, which is open.
    (
        "ValueSpec",
        Policy::Closed(&["integer", "number", "string", "boolean"]),
    ),
];

/// Schema keyword holding the index of a node's entry in [`VARIANT_POLICIES`].
const POLICY_KEYWORD: &str = "x-weaver-variant-policy";

/// Returns the minor version of a `<kind>/2` or `<kind>/2.<minor>` file format.
///
/// Omitting the minor version (`<kind>/2`) is a shortcut for [`DEFINITION_MINOR_VERSION`].
#[must_use]
pub fn parse_v2_minor(file_format: &str, kind: &str) -> Option<u32> {
    let version = file_format.strip_prefix(kind)?.strip_prefix('/')?;
    match version.split_once('.') {
        None => (version == "2").then_some(DEFINITION_MINOR_VERSION),
        Some(("2", minor)) if !minor.is_empty() && minor.bytes().all(|b| b.is_ascii_digit()) => {
            minor.parse().ok()
        }
        Some(_) => None,
    }
}

/// Marks the schema nodes listed in [`VARIANT_POLICIES`] so [`prune_unknown`] can find them.
#[must_use]
pub fn annotate_schema(mut schema: Value) -> Value {
    for (index, (location, _)) in VARIANT_POLICIES.iter().enumerate() {
        if let Some(node) = schema
            .pointer_mut(&format!("/$defs/{location}"))
            .and_then(Value::as_object_mut)
        {
            _ = node.insert(POLICY_KEYWORD.to_owned(), Value::from(index));
        }
    }
    // `Stability::Development` accepts `"experimental"` via `#[serde(alias)]`, which schemars omits.
    if let Some(variants) = schema
        .pointer_mut("/$defs/Stability/oneOf")
        .and_then(Value::as_array_mut)
    {
        variants.push(serde_json::json!({ "type": "string", "const": "experimental" }));
    }
    schema
}

/// Sets `additionalProperties: false` on each JSON pointer in `pointers` within `schema`.
pub fn close_schema_objects(schema: &mut Value, pointers: &[&str]) {
    for pointer in pointers {
        if let Some(obj) = schema.pointer_mut(pointer).and_then(Value::as_object_mut) {
            _ = obj.insert("additionalProperties".to_owned(), Value::Bool(false));
        }
    }
}

/// Removes properties not allowed by `schema` (annotated with [`annotate_schema`]) and applies
/// the fallbacks of open enums to unknown variants.
///
/// Objects are pruned only where the schema is closed (`additionalProperties: false`), which is
/// what `#[serde(deny_unknown_fields)]` generates. Returns everything changed.
pub fn prune_unknown(value: &mut Value, schema: &Value) -> Vec<String> {
    let mut walker = Walker {
        root: schema,
        changes: vec![],
    };
    _ = walker.walk(value, &[schema], "");
    walker.changes
}

/// Validates Weaver-recognized annotations (currently `dependency_resolution.exclude: bool`)
/// anywhere in `value`.
///
/// Returns each issue found. Callers treat issues as errors on supported minor versions (or in
/// strict mode) and as per-item warnings on newer minor versions while passing the annotations
/// through unchanged.
#[must_use]
pub fn check_recognized_annotations(value: &Value) -> Vec<String> {
    let mut issues = vec![];
    walk_annotations(value, "", &mut issues);
    issues
}

/// Checks that every enum and variant type in `schema` has a policy in [`VARIANT_POLICIES`],
/// that closed enums match their recorded variants, and that open-enum fallbacks exist.
///
/// Returns a list of policy violations (empty when valid).
#[must_use]
pub fn check_schema_variant_policies(schema: &Value) -> Vec<String> {
    let mut issues = vec![];
    let mut found = BTreeSet::new();
    if let Some(defs) = schema.get("$defs") {
        variant_nodes(defs, "", &mut found);
    }
    if let Some(props) = schema.get("properties") {
        let mut root = BTreeSet::new();
        variant_nodes(props, "", &mut root);
        if !root.is_empty() {
            issues.push(format!(
                "Inline variant types at the root: {root:?}. Move them into a named type."
            ));
        }
    }
    let listed: BTreeSet<String> = VARIANT_POLICIES
        .iter()
        .map(|(location, _)| (*location).to_owned())
        .collect();
    let missing: Vec<&String> = found
        .iter()
        .filter(|f| {
            !listed
                .iter()
                .any(|l| *f == l || f.starts_with(&format!("{l}/")))
        })
        .collect();
    if !missing.is_empty() {
        issues.push(format!(
            "Enum or variant types without a forward compatibility policy: {missing:?}. \
             Add them to VARIANT_POLICIES with a fallback for older weaver versions, or mark them \
             Closed (adding variants then requires a new major version)."
        ));
    }
    for (location, policy) in VARIANT_POLICIES {
        let pointer = format!("/$defs/{location}");
        let Some(node) = schema.pointer(&pointer) else {
            continue;
        };
        match policy {
            Policy::Closed(known) => {
                let actual = variant_labels(node);
                if actual != *known {
                    issues.push(format!(
                        "Variants of closed `{location}` changed: expected {known:?}, got {actual:?}. \
                         Adding a variant requires a new major version; or make it open with a fallback."
                    ));
                }
            }
            Policy::PartOf(parent) => {
                if !VARIANT_POLICIES.iter().any(|(l, _)| l == parent) {
                    issues.push(format!("`{location}` is part of unknown `{parent}`"));
                }
            }
            Policy::Open(Fallback::Replace(value) | Fallback::Retag { value, .. }) => {
                let mut leaves = vec![];
                let walker = Walker {
                    root: schema,
                    changes: vec![],
                };
                walker.expand(node, None, &mut leaves, 0);
                if !leaves
                    .iter()
                    .any(|l| l.schema.to_string().contains(&format!("\"{value}\"")))
                {
                    issues.push(format!(
                        "fallback `{value}` is not a variant of `{location}`"
                    ));
                }
            }
            Policy::Open(Fallback::Drop(_)) => {}
        }
    }
    issues
}

/// `$defs`-relative locations of nodes that choose between variants, except `Option`s.
fn variant_nodes(node: &Value, location: &str, out: &mut BTreeSet<String>) {
    match node {
        Value::Object(obj) => {
            let branches = obj
                .get("oneOf")
                .or_else(|| obj.get("anyOf"))
                .or_else(|| obj.get("enum"))
                .and_then(Value::as_array);
            if let Some(branches) = branches {
                let non_null = branches
                    .iter()
                    .filter(|b| b.get("type") != Some(&Value::String("null".to_owned())))
                    .count();
                if non_null > 1 {
                    _ = out.insert(location.to_owned());
                }
            }
            for (key, child) in obj {
                let child_location = if location.is_empty() {
                    key.clone()
                } else {
                    format!("{location}/{key}")
                };
                variant_nodes(child, &child_location, out);
            }
        }
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                variant_nodes(item, &format!("{location}/{i}"), out);
            }
        }
        _ => {}
    }
}

/// One label per variant: its `const`, `enum` value, `$ref` name, or `type`.
fn variant_labels(node: &Value) -> Vec<String> {
    if let Some(values) = node.get("enum").and_then(Value::as_array) {
        return values
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| v.to_string())
            })
            .collect();
    }
    node.get("oneOf")
        .or_else(|| node.get("anyOf"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|branch| {
            branch
                .get("const")
                .and_then(Value::as_str)
                .or_else(|| {
                    branch
                        .get("$ref")
                        .and_then(Value::as_str)
                        .and_then(|r| r.rsplit('/').next())
                })
                .map(str::to_owned)
                .or_else(|| {
                    branch
                        .get("type")
                        .map(|t| t.as_str().unwrap_or("?").to_owned())
                })
                .unwrap_or_else(|| branch.to_string())
        })
        .collect()
}

fn walk_annotations(value: &Value, path: &str, issues: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if let Some(annotations) = map.get("annotations").and_then(Value::as_object) {
                let base = child_path(path, "annotations");
                if let Some(dep_res) = annotations.get("dependency_resolution") {
                    let dep_path = child_path(&base, "dependency_resolution");
                    match dep_res.as_object() {
                        Some(obj) => {
                            for (key, val) in obj {
                                let key_path = child_path(&dep_path, key);
                                if key == "exclude" {
                                    if !val.is_boolean() {
                                        issues.push(format!("{key_path}: expected boolean"));
                                    }
                                } else {
                                    issues.push(format!("{key_path}: unknown annotation property"));
                                }
                            }
                        }
                        None => issues.push(format!("{dep_path}: expected mapping")),
                    }
                }
            }
            for (key, child) in map {
                if key == "annotations" {
                    continue;
                }
                walk_annotations(child, &child_path(path, key), issues);
            }
        }
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                walk_annotations(item, &format!("{path}[{i}]"), issues);
            }
        }
        _ => {}
    }
}

/// A schema candidate for a value, with the fallback of the outermost open enum it belongs to.
#[derive(Clone, Copy)]
struct Leaf<'s> {
    schema: &'s Value,
    fallback: Option<&'static Fallback>,
}

/// A removal requested by a descendant, resolved by the frame that owns the target.
struct PendingDrop {
    target: &'static Target,
    levels_left: usize,
    origin: String,
}

struct Walker<'s> {
    root: &'s Value,
    changes: Vec<String>,
}

impl<'s> Walker<'s> {
    /// Walks `value`; returns a removal that an ancestor has to perform.
    fn walk(
        &mut self,
        value: &mut Value,
        schemas: &[&'s Value],
        path: &str,
    ) -> Option<PendingDrop> {
        let mut leaves = vec![];
        for schema in schemas {
            self.expand(schema, None, &mut leaves, 0);
        }
        let check_array_items = leaves.iter().any(|leaf| leaf.fallback.is_some());
        if !leaves
            .iter()
            .any(|leaf| self.variant_matches(leaf.schema, value, check_array_items, 0))
        {
            // Leave objects missing a required discriminator tag untouched so deserialization reports it.
            let missing_tag = value.as_object().is_some_and(|map| {
                let obj_leaves: Vec<&Value> = leaves
                    .iter()
                    .map(|l| l.schema)
                    .filter(|s| type_matches(s, value))
                    .collect();
                !obj_leaves.is_empty()
                    && obj_leaves.iter().all(|s| has_discriminator(s))
                    && !obj_leaves.iter().any(|s| has_any_discriminator_key(s, map))
            });
            if !missing_tag {
                // Without a fallback, leave the value as written so deserialization reports it.
                let fallback = leaves.iter().find_map(|leaf| leaf.fallback)?;
                if let Some(drop) = self.apply_fallback(value, fallback, path) {
                    return Some(drop);
                }
            }
        }
        leaves.retain(|leaf| type_matches(leaf.schema, value));
        if leaves.is_empty() {
            return None;
        }
        match value {
            Value::Object(map) => self.walk_object(map, leaves, path),
            Value::Array(items) => {
                let item_schemas: Vec<&Value> = leaves
                    .iter()
                    .filter_map(|leaf| leaf.schema.get("items"))
                    .collect();
                if item_schemas.is_empty() {
                    return None;
                }
                let mut i = 0;
                let mut index = 0;
                while i < items.len() {
                    let item_path = format!("{path}[{index}]");
                    index += 1;
                    match self.walk(&mut items[i], &item_schemas, &item_path) {
                        None => i += 1,
                        Some(drop) => match self.resolve_drop(drop, &item_path, None) {
                            None => _ = items.remove(i),
                            Some(drop) => return Some(drop),
                        },
                    }
                }
                None
            }
            _ => None,
        }
    }

    fn walk_object(
        &mut self,
        map: &mut Map<String, Value>,
        leaves: Vec<Leaf<'s>>,
        path: &str,
    ) -> Option<PendingDrop> {
        // Narrow tagged enum variants by their discriminator.
        let narrowed: Vec<Leaf<'s>> = leaves
            .iter()
            .copied()
            .filter(|leaf| discriminators_match(leaf.schema, map))
            .collect();
        let leaves = if narrowed.is_empty() {
            leaves
        } else {
            narrowed
        };

        let closed = leaves.iter().all(|leaf| {
            leaf.schema.get("additionalProperties") == Some(&Value::Bool(false))
                && leaf.schema.get("patternProperties").is_none()
        });
        if closed {
            let unknown: Vec<String> = map
                .keys()
                .filter(|key| {
                    !leaves
                        .iter()
                        .any(|leaf| property(leaf.schema, key).is_some())
                })
                .cloned()
                .collect();
            for key in unknown {
                _ = map.remove(&key);
                self.changes.push(child_path(path, &key));
            }
        }

        let keys: Vec<String> = map.keys().cloned().collect();
        for key in keys {
            let child_schemas: Vec<&'s Value> = leaves
                .iter()
                .filter_map(|leaf| {
                    property(leaf.schema, &key).or_else(|| {
                        leaf.schema
                            .get("additionalProperties")
                            .filter(|ap| ap.is_object() || ap == &&Value::Bool(true))
                    })
                })
                .collect();
            if child_schemas.is_empty() {
                continue;
            }
            let key_path = child_path(path, &key);
            let Some(child) = map.get_mut(&key) else {
                continue;
            };
            if let Some(drop) = self.walk(child, &child_schemas, &key_path) {
                match self.resolve_drop(drop, &key_path, Some(&key)) {
                    None => _ = map.remove(&key),
                    Some(drop) => return Some(drop),
                }
            }
        }
        None
    }

    /// Returns `None` if the child at `path` (named `key` in an object) has to be removed,
    /// otherwise the drop to pass to the parent.
    fn resolve_drop(
        &mut self,
        mut drop: PendingDrop,
        path: &str,
        key: Option<&str>,
    ) -> Option<PendingDrop> {
        let here = match drop.target {
            Target::Ancestor(_) => drop.levels_left == 0,
            Target::Property(name) => key == Some(name),
        };
        if !here {
            drop.levels_left = drop.levels_left.saturating_sub(1);
            return Some(drop);
        }
        if drop.origin == path {
            self.changes
                .push(format!("{path}: dropped unknown variant"));
        } else {
            self.changes.push(format!(
                "{path}: dropped, unknown variant at {}",
                drop.origin
            ));
        }
        None
    }

    fn apply_fallback(
        &mut self,
        value: &mut Value,
        fallback: &'static Fallback,
        path: &str,
    ) -> Option<PendingDrop> {
        match (fallback, value) {
            (Fallback::Replace(replacement), value) => {
                self.changes
                    .push(format!("{path}: {value} -> \"{replacement}\""));
                *value = Value::String((*replacement).to_owned());
            }
            (
                Fallback::Retag {
                    tag,
                    value: new,
                    defaults,
                },
                Value::Object(map),
            ) => {
                if let Some(old) = map.get_mut(*tag) {
                    let old_val = std::mem::replace(old, Value::String((*new).to_owned()));
                    self.changes
                        .push(format!("{}: {old_val} -> \"{new}\"", child_path(path, tag)));
                    for (key, default_val) in *defaults {
                        _ = map
                            .entry((*key).to_owned())
                            .or_insert_with(|| Value::String((*default_val).to_owned()));
                    }
                }
            }
            (Fallback::Drop(target), _) => {
                return Some(PendingDrop {
                    target,
                    levels_left: match target {
                        Target::Ancestor(n) => *n,
                        Target::Property(_) => 0,
                    },
                    origin: path.to_owned(),
                });
            }
            _ => {}
        }
        None
    }

    /// Flattens `$ref` and `allOf`/`anyOf`/`oneOf` into the schemas that constrain a value.
    fn expand(
        &self,
        schema: &'s Value,
        fallback: Option<&'static Fallback>,
        out: &mut Vec<Leaf<'s>>,
        depth: usize,
    ) {
        const MAX_DEPTH: usize = 32;
        const COMBINATORS: [&str; 3] = ["allOf", "anyOf", "oneOf"];
        if depth > MAX_DEPTH {
            return;
        }
        let obj = match schema {
            Value::Bool(true) => return out.push(Leaf { schema, fallback }),
            Value::Object(obj) => obj,
            _ => return,
        };
        let fallback = fallback.or_else(|| match policy(schema) {
            Some(Policy::Open(fallback)) => Some(fallback),
            _ => None,
        });
        let mut has_combinator = false;
        if let Some(reference) = obj.get("$ref").and_then(Value::as_str) {
            has_combinator = true;
            if let Some(target) = reference
                .strip_prefix('#')
                .and_then(|pointer| self.root.pointer(pointer))
            {
                self.expand(target, fallback, out, depth + 1);
            }
        }
        for combinator in COMBINATORS {
            if let Some(variants) = obj.get(combinator).and_then(Value::as_array) {
                has_combinator = true;
                for variant in variants {
                    self.expand(variant, fallback, out, depth + 1);
                }
            }
        }
        let constrains = obj.keys().any(|k| {
            matches!(
                k.as_str(),
                "type"
                    | "properties"
                    | "additionalProperties"
                    | "patternProperties"
                    | "items"
                    | "const"
                    | "enum"
            )
        });
        if constrains || !has_combinator {
            out.push(Leaf { schema, fallback });
        }
    }

    /// Whether `value` could be this variant, ignoring unknown properties.
    fn variant_matches(
        &self,
        schema: &'s Value,
        value: &Value,
        check_array_items: bool,
        depth: usize,
    ) -> bool {
        const MAX_DEPTH: usize = 32;
        if depth > MAX_DEPTH || !type_matches(schema, value) {
            return false;
        }
        match value {
            Value::String(s) => accepts_str(schema, s),
            Value::Object(map) => {
                if has_discriminator(schema) {
                    return discriminators_present_and_match(schema, map);
                }
                let required_present =
                    schema
                        .get("required")
                        .and_then(Value::as_array)
                        .is_none_or(|req| {
                            req.iter()
                                .filter_map(Value::as_str)
                                .all(|k| map.contains_key(k))
                        });
                required_present && discriminators_match(schema, map)
            }
            Value::Array(items) if check_array_items => {
                let Some(item_schema) = schema.get("items") else {
                    return true;
                };
                let mut item_leaves = vec![];
                self.expand(item_schema, None, &mut item_leaves, 0);
                items.iter().all(|item| {
                    item_leaves
                        .iter()
                        .any(|leaf| self.variant_matches(leaf.schema, item, true, depth + 1))
                })
            }
            _ => true,
        }
    }
}

fn policy(schema: &Value) -> Option<&'static Policy> {
    let index = schema.get(POLICY_KEYWORD)?.as_u64()?;
    VARIANT_POLICIES
        .get(usize::try_from(index).ok()?)
        .map(|(_, policy)| policy)
}

fn child_path(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_owned()
    } else {
        format!("{path}.{key}")
    }
}

fn property<'s>(schema: &'s Value, key: &str) -> Option<&'s Value> {
    schema.get("properties").and_then(|props| props.get(key))
}

/// Checks the JSON type only; `const`/`enum` are handled by the callers.
fn type_matches(schema: &Value, value: &Value) -> bool {
    let Some(ty) = schema.get("type") else {
        return true;
    };
    let matches = |t: &str| match t {
        "null" => value.is_null(),
        "boolean" => value.is_boolean(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => value.is_i64() || value.is_u64(),
        _ => true,
    };
    match ty {
        Value::String(t) => matches(t),
        Value::Array(types) => types.iter().filter_map(Value::as_str).any(matches),
        _ => true,
    }
}

fn accepts_str(schema: &Value, s: &str) -> bool {
    if let Some(c) = schema.get("const") {
        return c.as_str() == Some(s);
    }
    if let Some(values) = schema.get("enum").and_then(Value::as_array) {
        return values.iter().any(|v| v.as_str() == Some(s));
    }
    true
}

/// Returns true if `schema` has any property constrained by a `const` discriminator.
fn has_discriminator(schema: &Value) -> bool {
    schema
        .get("properties")
        .and_then(Value::as_object)
        .is_some_and(|props| props.values().any(|prop| prop.get("const").is_some()))
}

/// Returns true if `map` contains at least one discriminator property key defined by `schema`.
fn has_any_discriminator_key(schema: &Value, map: &Map<String, Value>) -> bool {
    schema
        .get("properties")
        .and_then(Value::as_object)
        .is_some_and(|props| {
            props
                .iter()
                .any(|(key, prop)| prop.get("const").is_some() && map.contains_key(key))
        })
}

/// Returns true if every `const` discriminator property in `schema` is present in `map` and matches.
fn discriminators_present_and_match(schema: &Value, map: &Map<String, Value>) -> bool {
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return false;
    };
    props.iter().all(|(key, prop)| match prop.get("const") {
        Some(expected) => map.get(key) == Some(expected),
        None => true,
    })
}

/// Returns false if a property with a `const` value (a serde tag) has a different value in `map`.
fn discriminators_match(schema: &Value, map: &Map<String, Value>) -> bool {
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return true;
    };
    props
        .iter()
        .all(|(key, prop)| match (prop.get("const"), map.get(key)) {
            (Some(expected), Some(actual)) => expected == actual,
            _ => true,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v2::manifest::DefinitionRegistryManifest;
    use crate::v2::SemConvSpecV2;
    use schemars::schema_for;
    use serde_json::json;
    use std::collections::BTreeSet;

    fn spec_schema() -> Value {
        annotate_schema(serde_json::to_value(schema_for!(SemConvSpecV2)).expect("schema"))
    }

    fn manifest_schema() -> Value {
        serde_json::to_value(schema_for!(DefinitionRegistryManifest)).expect("schema")
    }

    #[test]
    fn test_every_variant_type_has_a_policy() {
        let mut found = BTreeSet::new();
        for schema in [spec_schema(), manifest_schema()] {
            let issues = check_schema_variant_policies(&schema);
            assert!(issues.is_empty(), "{issues:#?}");
            if let Some(defs) = schema.get("$defs") {
                variant_nodes(defs, "", &mut found);
            }
        }
        let listed: BTreeSet<String> = VARIANT_POLICIES
            .iter()
            .map(|(location, _)| (*location).to_owned())
            .collect();
        let stale: Vec<&String> = listed.difference(&found).collect();
        assert!(
            stale.is_empty(),
            "VARIANT_POLICIES lists types that are not in the schemas: {stale:?}"
        );
    }

    #[test]
    fn test_closed_enums_did_not_change() {
        let schemas = [spec_schema(), manifest_schema()];
        for schema in &schemas {
            let issues = check_schema_variant_policies(schema);
            assert!(issues.is_empty(), "{issues:#?}");
        }
        for (location, _) in VARIANT_POLICIES {
            let pointer = format!("/$defs/{location}");
            assert!(
                schemas.iter().any(|s| s.pointer(&pointer).is_some()),
                "`{location}` is not in any schema"
            );
        }
    }

    #[test]
    fn test_parse_v2_minor() {
        assert_eq!(parse_v2_minor("definition/2", "definition"), Some(0));
        assert_eq!(parse_v2_minor("definition/2.0", "definition"), Some(0));
        assert_eq!(parse_v2_minor("definition/2.13", "definition"), Some(13));
        assert_eq!(
            parse_v2_minor("definition_manifest/2.1", "definition_manifest"),
            Some(1)
        );
        for invalid in [
            "definition/1",
            "definition/3.0",
            "definition/2.",
            "definition/2.x",
            "definition/2.1.0",
            "definition_manifest/2.1",
            "definition2.1",
        ] {
            assert_eq!(parse_v2_minor(invalid, "definition"), None, "{invalid}");
        }
    }

    #[test]
    fn test_prune_unknown_properties_and_enum_values() {
        let mut value = json!({
            "future_signals": [],
            "attributes": [{
                "key": "a",
                "type": "string[][]",
                "brief": "b",
                "stability": "mature",
                "future": true,
                "examples": {"future_examples": 1},
                "deprecated": {"reason": "split", "note": "n", "split_into": ["x"]}
            }, {
                "key": "e",
                "type": {"members": [{"id": "x", "value": "x", "brief": "x", "stability": "stable", "future": 1}]},
                "brief": "b",
                "stability": "stable",
                "deprecated": {"reason": "obsoleted", "note": "n", "future": 1},
                "annotations": {"anything": {"goes": 1}}
            }],
            "attribute_groups": [{
                "id": "g",
                "visibility": "protected",
                "brief": "b",
                "stability": "stable",
                "attributes": [{"ref": "a"}]
            }],
            "metrics": [{
                "name": "m",
                "instrument": "counter",
                "unit": "1",
                "brief": "b",
                "stability": "stable",
                "entity_associations": ["host", {"one_of": ["a", {"none_of": ["b"]}]}]
            }],
            "spans": [{
                "type": "s",
                "kind": "client",
                "brief": "b",
                "stability": "stable",
                "name": {"note": "n", "templates": [
                    "{a}",
                    {"pattern": "{a} {b}", "parts": [{"type": "literal", "value": "x"}, {"type": "future"}]},
                    {"future_template": 1}
                ]},
                "attributes": [
                    {"ref": "a", "requirement_level": "sometimes", "future": 1},
                    {"ref": "e", "requirement_level": {"maybe": "x"}},
                    {"ref_group": "g", "future": 1}
                ]
            }],
            "span_refinements": [{
                "id": "r",
                "ref": "s",
                "attributes": [{"unref": "a"}]
            }]
        });
        let mut changes = prune_unknown(&mut value, &spec_schema());
        changes.sort();
        assert_eq!(
            changes,
            vec![
                "attribute_groups[0].brief",
                "attribute_groups[0].stability",
                "attribute_groups[0].visibility: \"protected\" -> \"internal\"",
                "attributes[0].deprecated.reason: \"split\" -> \"uncategorized\"",
                "attributes[0].deprecated.split_into",
                "attributes[0].examples: dropped unknown variant",
                "attributes[0].future",
                "attributes[0].stability: \"mature\" -> \"development\"",
                "attributes[0].type: \"string[][]\" -> \"any\"",
                "attributes[1].deprecated.future",
                "attributes[1].type.members[0].future",
                "future_signals",
                "metrics[0].entity_associations: dropped, unknown variant at metrics[0].entity_associations[1].one_of[1]",
                "spans[0].attributes[0].future",
                "spans[0].attributes[0].requirement_level: \"sometimes\" -> \"opt_in\"",
                "spans[0].attributes[1].requirement_level: {\"maybe\":\"x\"} -> \"opt_in\"",
                "spans[0].attributes[2].future",
                "spans[0].name.templates[1]: dropped, unknown variant at spans[0].name.templates[1].parts[1]",
                "spans[0].name.templates[2]: dropped unknown variant",
            ]
        );
        assert_eq!(value["attributes"][1]["annotations"]["anything"]["goes"], 1);
        assert_eq!(value["spans"][0]["name"]["templates"], json!(["{a}"]));
        assert!(value["metrics"][0].get("entity_associations").is_none());
        let _: SemConvSpecV2 = serde_json::from_value(value).expect("pruned value deserializes");
    }

    #[test]
    fn test_prune_keeps_closed_enum_values() {
        let original = json!({
            "metrics": [{
                "name": "m",
                "instrument": "future_instrument",
                "unit": "1",
                "brief": "b",
                "stability": "stable",
                "attributes": [{"ref_pattern": "a.*"}]
            }]
        });
        let mut value = original.clone();
        assert!(prune_unknown(&mut value, &spec_schema()).is_empty());
        assert_eq!(value, original);
    }

    #[test]
    fn test_prune_does_not_repair_invalid_known_tagged_variants_or_missing_tags() {
        for invalid in [
            // Public group missing required brief/stability must not be retagged to internal.
            json!({"attribute_groups": [{"id": "g", "visibility": "public", "attributes": [{"ref": "a"}]}]}),
            // Group missing visibility tag must not be silently assigned internal.
            json!({"attribute_groups": [{"id": "g", "attributes": [{"ref": "a"}]}]}),
            // Renamed deprecation missing required renamed_to must not be retagged to uncategorized.
            json!({"attributes": [{"key": "a", "type": "string", "brief": "b", "stability": "stable", "deprecated": {"reason": "renamed", "note": "n"}}]}),
            // Deprecation missing reason tag must not be silently assigned uncategorized.
            json!({"attributes": [{"key": "a", "type": "string", "brief": "b", "stability": "stable", "deprecated": {"note": "n"}}]}),
            // Literal template part missing required value must not drop the whole template.
            json!({"spans": [{"type": "s", "kind": "client", "brief": "b", "stability": "stable", "name": {"templates": [{"pattern": "{a}", "parts": [{"type": "literal"}]}]}}]}),
            // Template part missing type tag must not drop the whole template.
            json!({"spans": [{"type": "s", "kind": "client", "brief": "b", "stability": "stable", "name": {"templates": [{"pattern": "{a}", "parts": [{"value": "x"}]}]}}]}),
        ] {
            let mut value = invalid.clone();
            assert!(
                prune_unknown(&mut value, &spec_schema()).is_empty(),
                "expected no pruning for invalid known variant: {invalid}"
            );
            assert!(
                serde_json::from_value::<SemConvSpecV2>(value).is_err(),
                "invalid content must still fail deserialization: {invalid}"
            );
        }
    }

    #[test]
    fn test_prune_drops_array_shaped_unknown_examples_and_defaults_deprecated_note() {
        let mut value = json!({
            "attributes": [{
                "key": "a",
                "type": "string",
                "brief": "b",
                "stability": "stable",
                "examples": [{"k": "v"}],
                "deprecated": {"reason": "split", "split_into": ["x", "y"]}
            }, {
                "key": "b",
                "type": "string",
                "brief": "b",
                "stability": "stable",
                "examples": [[["nested"]]]
            }]
        });
        let mut changes = prune_unknown(&mut value, &spec_schema());
        changes.sort();
        assert_eq!(
            changes,
            vec![
                "attributes[0].deprecated.reason: \"split\" -> \"uncategorized\"",
                "attributes[0].deprecated.split_into",
                "attributes[0].examples: dropped unknown variant",
                "attributes[1].examples: dropped unknown variant",
            ]
        );
        let _: SemConvSpecV2 = serde_json::from_value(value).expect("pruned value deserializes");
    }

    #[test]
    fn test_prune_accepts_stability_experimental_alias() {
        let mut value = json!({
            "attributes": [{
                "key": "a",
                "type": "string",
                "brief": "b",
                "stability": "experimental"
            }]
        });
        assert!(prune_unknown(&mut value, &spec_schema()).is_empty());
        let _: SemConvSpecV2 = serde_json::from_value(value).expect("experimental alias loads");
    }
}
