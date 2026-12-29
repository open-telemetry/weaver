// SPDX-License-Identifier: Apache-2.0

#![allow(rustdoc::invalid_html_tags)]

//! A group specification.

use globset::Glob;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fmt::{Display, Formatter};

use crate::deprecated::Deprecated;
use crate::provenance::Provenance;
use crate::v1::any_value::AnyValueSpec;
use crate::v1::attribute::{
    AttributeSpec, AttributeType, Examples, PrimitiveOrArrayTypeSpec, RequirementLevel,
};
use crate::v1::entity_association::EntityAssociation;
use crate::v1::group::InstrumentSpec::{Counter, Gauge, Histogram, UpDownCounter};
use crate::v1::semconv::Imports;
use crate::v1::stability::Stability;
use crate::{Error, YamlValue};
use weaver_common::result::WResult;

/// Specifies the visibility of the attribute group.
#[derive(Serialize, Deserialize, Debug, Clone, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AttributeGroupVisibilitySpec {
    /// Internal attribute group
    Internal,
    /// Public attribute group
    Public,
}

/// A parsed component of a span name template: either a literal string or an attribute reference.
#[derive(Serialize, Deserialize, Debug, Clone, JsonSchema, PartialEq, Eq)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TemplatePart {
    /// A literal string component.
    Literal {
        /// The literal string content.
        value: String,
    },
    /// An attribute reference component.
    Attribute {
        /// The attribute key.
        attribute: String,
    },
}

/// A parsed span name template pattern.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SpanNameTemplate {
    /// The original pattern string, e.g. "{http.request.method} {url.template}".
    pub pattern: String,
    /// The list of attribute keys required by this template.
    pub attributes: Vec<String>,
    /// The parsed components of the template.
    pub parts: Vec<TemplatePart>,
}

impl SpanNameTemplate {
    /// Parses a template pattern string into a `SpanNameTemplate`.
    pub fn parse(pattern: &str) -> Result<Self, String> {
        if pattern.trim().is_empty() {
            return Err("Span name template pattern cannot be empty".to_owned());
        }

        let mut parts = Vec::new();
        let mut attributes = Vec::new();
        let mut chars = pattern.chars().peekable();
        let mut current_literal = String::new();

        while let Some(c) = chars.next() {
            if c == '{' {
                let mut attr = String::new();
                let mut closed = false;
                for inner in chars.by_ref() {
                    if inner == '}' {
                        closed = true;
                        break;
                    }
                    if inner == '{' {
                        return Err(format!("Nested '{{' in template: `{pattern}`"));
                    }
                    attr.push(inner);
                }
                if !closed {
                    return Err(format!("Unclosed '{{' in template: `{pattern}`"));
                }
                if attr.is_empty()
                    || attr.contains(char::is_whitespace)
                    || !attr
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
                {
                    return Err(format!(
                        "Invalid attribute placeholder `{attr}` in template: `{pattern}`"
                    ));
                }
                if !current_literal.is_empty() {
                    parts.push(TemplatePart::Literal {
                        value: std::mem::take(&mut current_literal),
                    });
                }
                if !attributes.iter().any(|a| a == &attr) {
                    attributes.push(attr.to_owned());
                }
                parts.push(TemplatePart::Attribute {
                    attribute: attr.to_owned(),
                });
            } else if c == '}' {
                return Err(format!("Unmatched '}}' in template: `{pattern}`"));
            } else {
                current_literal.push(c);
            }
        }

        if !current_literal.is_empty() {
            parts.push(TemplatePart::Literal {
                value: current_literal,
            });
        }

        Ok(Self {
            pattern: pattern.to_owned(),
            attributes,
            parts,
        })
    }

    /// Renders the template given an attribute value lookup function.
    /// Returns `None` if any required attribute is missing or empty.
    pub fn render<'a, F>(&self, mut get_attr: F) -> Option<String>
    where
        F: FnMut(&str) -> Option<&'a str>,
    {
        let mut result = String::new();
        for part in &self.parts {
            match part {
                TemplatePart::Literal { value } => result.push_str(value),
                TemplatePart::Attribute { attribute } => {
                    let val = get_attr(attribute)?;
                    if val.is_empty() {
                        return None;
                    }
                    result.push_str(val);
                }
            }
        }
        Some(result)
    }
}

impl Display for SpanNameTemplate {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.pattern)
    }
}

impl TryFrom<String> for SpanNameTemplate {
    type Error = String;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        Self::parse(&s)
    }
}

impl TryFrom<&str> for SpanNameTemplate {
    type Error = String;

    fn try_from(s: &str) -> Result<Self, Self::Error> {
        Self::parse(s)
    }
}

impl<'de> Deserialize<'de> for SpanNameTemplate {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct SpanNameTemplateVisitor;

        impl<'de> serde::de::Visitor<'de> for SpanNameTemplateVisitor {
            type Value = SpanNameTemplate;

            fn expecting(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a span name template string or object")
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                SpanNameTemplate::parse(value).map_err(serde::de::Error::custom)
            }

            fn visit_map<M>(self, mut map: M) -> Result<Self::Value, M::Error>
            where
                M: serde::de::MapAccess<'de>,
            {
                let mut pattern: Option<String> = None;
                let mut attributes: Option<Vec<String>> = None;
                let mut parts: Option<Vec<TemplatePart>> = None;

                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "pattern" => pattern = Some(map.next_value()?),
                        "attributes" => attributes = Some(map.next_value()?),
                        "parts" => parts = Some(map.next_value()?),
                        unknown => {
                            return Err(serde::de::Error::unknown_field(
                                unknown,
                                &["pattern", "attributes", "parts"],
                            ));
                        }
                    }
                }

                let pattern: String =
                    pattern.ok_or_else(|| serde::de::Error::missing_field("pattern"))?;
                let parsed = SpanNameTemplate::parse(&pattern).map_err(serde::de::Error::custom)?;
                if let Some(attrs) = attributes {
                    if attrs != parsed.attributes {
                        return Err(serde::de::Error::custom(
                            "provided 'attributes' does not match attributes extracted from 'pattern'",
                        ));
                    }
                }
                if let Some(p) = parts {
                    if p != parsed.parts {
                        return Err(serde::de::Error::custom(
                            "provided 'parts' does not match parts extracted from 'pattern'",
                        ));
                    }
                }
                Ok(parsed)
            }
        }

        deserializer.deserialize_any(SpanNameTemplateVisitor)
    }
}

impl JsonSchema for SpanNameTemplate {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "SpanNameTemplate".into()
    }

    fn schema_id() -> std::borrow::Cow<'static, str> {
        concat!(module_path!(), "::SpanNameTemplate").into()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let part_schema = generator.subschema_for::<TemplatePart>();
        schemars::json_schema!({
            "oneOf": [
                { "type": "string" },
                {
                    "type": "object",
                    "properties": {
                        "pattern": { "type": "string" },
                        "attributes": {
                            "type": "array",
                            "items": { "type": "string" }
                        },
                        "parts": {
                            "type": "array",
                            "items": part_schema
                        }
                    },
                    "required": ["pattern"],
                    "additionalProperties": false
                }
            ]
        })
    }
}

/// A span name specification.
#[derive(Serialize, Deserialize, Debug, Clone, JsonSchema, PartialEq, Eq, Default)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "snake_case")]
pub struct SpanName {
    /// Ordered list of templates used to construct the span name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub templates: Vec<SpanNameTemplate>,
    /// Description of how a span name should be created.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// A span link carried through the v1 intermediate representation.
///
/// This mirrors the v2 span link definition, so the links survive
/// resolution without a shared type between v1 and v2.
#[derive(Serialize, Deserialize, Debug, Clone, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "snake_case")]
pub struct SpanLink {
    /// Declaring registry and file, retained when a refinement inherits the link.
    #[serde(skip)]
    pub provenance: Option<Provenance>,
    /// The type of the span this link points at (the link's target).
    pub r#ref: String,
    /// The brief description of the link.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brief: Option<String>,
    /// The more elaborate description of the link.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// List of attributes expected on the link itself.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attributes: Vec<LinkAttributeRef>,
}

/// A published link points at a complete catalog entry. Its origin belongs
/// to the attribute and may differ from the registry that declared the link.
#[derive(Debug, Clone, PartialEq)]
pub struct InheritedLinkAttribute {
    /// Registry defining the attribute, updated when a newer version is selected.
    pub origin: crate::schema_url::SchemaUrl,
    /// The exact value, including any overrides on the published link.
    pub definition: crate::v2::attribute::AttributeDef,
}

/// A reference to an attribute expected on a span link, carried through
/// the v1 intermediate representation.
#[derive(Serialize, Deserialize, Debug, Clone, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "snake_case")]
pub struct LinkAttributeRef {
    /// The publisher's catalog entry, even when its key is not exported.
    #[serde(skip)]
    pub catalog_entry: Option<Box<InheritedLinkAttribute>>,
    /// Reference an existing attribute by key.
    pub r#ref: String,
    /// Refines the brief description of the attribute.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brief: Option<String>,
    /// Refined example values for the attribute.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub examples: Option<Examples>,
    /// Refines the attribute requirement level.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requirement_level: Option<RequirementLevel>,
    /// Refines the more elaborate description of the attribute.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Additional annotations for the attribute.
    #[serde(default)]
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub annotations: BTreeMap<String, YamlValue>,
}

/// A group defines an attribute group, an entity, or a signal.
/// Supported group types are: `attribute_group`, `span`, `event`, `metric`, `entity`, `scope`.
/// Mandatory fields are: `id` and `brief`.
///
/// Note: The `resource` type is no longer used and is an alias for `entity`.
#[derive(Serialize, Deserialize, Debug, Clone, JsonSchema, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct GroupSpec {
    /// The id that uniquely identifies the semantic convention.
    pub id: String,
    /// The type of the semantic convention.
    #[serde(default)]
    pub r#type: GroupType,
    /// A brief description of the semantic convention.
    pub brief: String,
    /// A more elaborate description of the semantic convention.
    /// It defaults to an empty string.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String")]
    pub note: Option<String>,
    /// Prefix for the attributes for this semantic convention.
    /// It defaults to an empty string.
    #[serde(default)]
    #[serde(skip_serializing_if = "String::is_empty")]
    pub prefix: String,
    /// Reference another semantic convention id. It inherits all
    /// attributes defined in the specified semantic
    /// convention.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extends: Option<String>,
    /// Specifies the stability of the semantic convention.
    /// Note that, if stability is missing but deprecated is present, it will
    /// automatically set the stability to deprecated. If deprecated is
    /// present and stability differs from deprecated, this will result in an
    /// error.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stability: Option<Stability>,
    /// Specifies if the semantic convention is deprecated. The string
    /// provided as <description> MUST specify why it's deprecated and/or what
    /// to use instead. See also stability.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(
        deserialize_with = "crate::deprecated::deserialize_option_deprecated",
        default
    )]
    pub deprecated: Option<Deprecated>,
    /// List of attributes that belong to the semantic convention.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attributes: Vec<AttributeSpec>,
    /// Specifies the kind of the span.
    /// Note: only valid if type is span
    #[serde(skip_serializing_if = "Option::is_none")]
    pub span_kind: Option<SpanKindSpec>,
    /// List of strings that specify the ids of event semantic conventions
    /// associated with this span semantic convention.
    /// Note: only valid if type is span
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<String>,
    /// The metric name as described by the [OpenTelemetry Specification](https://github.com/open-telemetry/opentelemetry-specification/blob/main/specification/metrics/data-model.md#timeseries-model).
    /// Note: This field is required if type is metric.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metric_name: Option<String>,
    /// The instrument type that should be used to record the metric. Note that
    /// the semantic conventions must be written using the names of the
    /// synchronous instrument types (counter, gauge, updowncounter and
    /// histogram).
    /// For more details: [Metrics semantic conventions - Instrument types](https://github.com/open-telemetry/opentelemetry-specification/tree/main/specification/metrics/semantic_conventions#instrument-types).
    /// Note: This field is required if type is metric.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instrument: Option<InstrumentSpec>,
    /// The unit in which the metric is measured, which should adhere to the
    /// [guidelines](https://github.com/open-telemetry/opentelemetry-specification/tree/main/specification/metrics/semantic_conventions#instrument-units).
    /// Note: This field is required if type is metric.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// The name of the event (valid only when the group `type` is `event`).
    ///
    /// Note: If not specified, the prefix is used. If the prefix is empty (or unspecified), the name is required.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The readable name for attribute groups used when generating registry tables.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// The event body definition
    /// Note: only valid if type is event
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<AnyValueSpec>,
    /// Annotations for the group.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotations: Option<BTreeMap<String, YamlValue>>,
    /// Which resources this group should be associated with.
    /// Note: this is only viable for span, metric and event groups.
    ///
    /// The list is an implicit `one_of`: telemetry must satisfy at least one of the entries.
    /// Each entry may be a bare entity reference or a nested `one_of`/`all_of` expression.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub entity_associations: Vec<EntityAssociation>,

    /// Attribute groups to include - this parameter must not be provided
    /// in yaml, it's only used to convert v2 schema into v1
    #[serde(default)]
    #[serde(skip_serializing)]
    #[schemars(skip)]
    pub include_groups: Vec<String>,

    /// Inherited attributes removed by a v2 refinement; not part of v1 syntax.
    #[serde(skip)]
    #[schemars(skip)]
    pub attribute_unrefs: Vec<String>,

    /// Visibility of the attribute group.
    /// This parameter must not be provided in yaml, it's only used to convert v2 schema into v1
    #[serde(default)]
    #[serde(skip_serializing)]
    #[schemars(skip)]
    pub visibility: Option<AttributeGroupVisibilitySpec>,

    /// True if the group was defined using the v2 syntax.
    /// This is used during resolution to apply v2-specific inheritance rules.
    #[serde(default)]
    #[serde(skip_serializing)]
    #[schemars(skip)]
    pub is_v2: bool,

    /// The v2 span name specification, carried through the v1 intermediate
    /// representation so it survives resolution.
    /// This parameter must not be provided in yaml, it's only used to
    /// convert v2 schema into v1 and back.
    #[serde(default)]
    #[serde(skip_serializing)]
    #[schemars(skip)]
    pub span_name: Option<SpanName>,

    /// The v2 span links, carried through the v1 intermediate
    /// representation so they survive resolution.
    /// This parameter must not be provided in yaml, it's only used to
    /// convert v2 schema into v1 and back.
    #[serde(default)]
    #[serde(skip_serializing, skip_deserializing)]
    #[schemars(skip)]
    pub span_links: Vec<SpanLink>,

    /// Ignored: group-level `requirement_level` is not supported, but released registries set it.
    #[serde(default, skip_serializing)]
    #[schemars(skip)]
    pub requirement_level: Option<crate::v2::Ignored>,
}

/// Represents a wildcard expression to import one or several groups defined in an imported
/// registry.
#[derive(Serialize, Deserialize, Debug, Clone, JsonSchema, PartialEq)]
pub struct GroupWildcard(#[schemars(with = "String")] pub Glob);

impl GroupSpec {
    /// Validation logic for the group.
    #[allow(deprecated)]
    pub(crate) fn validate(&self, path_or_url: &str) -> WResult<(), Error> {
        let mut errors = vec![];

        if self.requirement_level.is_some() {
            errors.push(Error::RemovedSignalRequirementLevelWarning {
                path_or_url: path_or_url.to_owned(),
                signal_type: self.r#type.to_string(),
                signal_name: self.id.clone(),
            });
        }

        if !self.prefix.is_empty() {
            errors.push(Error::InvalidGroupUsesPrefix {
                path_or_url: path_or_url.to_owned(),
                group_id: self.id.clone(),
            });
        }

        // Field stability is required for all group types except attribute group.
        if self.r#type != GroupType::AttributeGroup && self.stability.is_none() {
            errors.push(Error::InvalidGroupStability {
                path_or_url: path_or_url.to_owned(),
                group_id: self.id.clone(),
                error: "This group does not contain a stability field.".to_owned(),
            });
        }

        // `deprecated` stability is deprecated
        if self.stability == Some(Stability::Deprecated) {
            errors.push(Error::InvalidGroupStability {
                path_or_url: path_or_url.to_owned(),
                group_id: self.id.clone(),
                error: "Group stability is set to 'deprecated' which is no longer supported."
                    .to_owned(),
            });
        }

        // Groups should only reference attributes once.
        validate_duplicate_attribute_ref(&mut errors, &self.attributes, &self.id, path_or_url);

        // All types, except metric and event, must have extends or attributes or both.
        if self.r#type != GroupType::Metric
            && self.r#type != GroupType::Event
            && self.extends.is_none()
            && self.attributes.is_empty()
        {
            errors.push(Error::InvalidGroupMissingExtendsOrAttributes {
                path_or_url: path_or_url.to_owned(),
                group_id: self.id.clone(),
                error: "This group does not contain an extends or attributes field.".to_owned(),
            });
        }

        // Fields span_kind and events are only valid if type is span.
        if self.r#type != GroupType::Span && self.r#type != GroupType::Undefined {
            if self.span_kind.is_some() {
                errors.push(Error::InvalidGroup {
                    path_or_url: path_or_url.to_owned(),
                    group_id: self.id.clone(),
                    error: "This group contains a span_kind field but the type is not set to span."
                        .to_owned(),
                });
            }
            if !self.events.is_empty() {
                errors.push(Error::InvalidGroup {
                    path_or_url: path_or_url.to_owned(),
                    group_id: self.id.clone(),
                    error: "This group contains an events field but the type is not set to span."
                        .to_owned(),
                });
            }
        }

        // Group type is required.
        if self.r#type == GroupType::Undefined {
            errors.push(Error::InvalidGroupMissingType {
                path_or_url: path_or_url.to_owned(),
                group_id: self.id.clone(),
                error: "This group does not contain a type field.".to_owned(),
            });
        }

        // Span kind is required if type is span.
        if self.r#type == GroupType::Span && self.span_kind.is_none() {
            errors.push(Error::InvalidSpanMissingSpanKind {
                path_or_url: path_or_url.to_owned(),
                group_id: self.id.clone(),
                error: "This group is a Span but the span_kind is not set.".to_owned(),
            });
        }

        // Field name is required if prefix is empty and if type is event.
        if self.r#type == GroupType::Event {
            if self.body.is_some() && self.name.is_none() {
                // Must have a name which is assigned to event.name for log based events
                errors.push(Error::InvalidGroup {
                    path_or_url: path_or_url.to_owned(),
                    group_id: self.id.clone(),
                    error: "This group contains an event type with a body definition but the name is not set.".to_owned(),
                });
            }
            if self.body.is_none() && self.name.is_none() && self.prefix.is_empty() {
                // This is ONLY for backward compatibility of span based events.
                // Must have a name (whether explicit or via a prefix which will derive the name)
                errors.push(Error::InvalidGroup {
                    path_or_url: path_or_url.to_owned(),
                    group_id: self.id.clone(),
                    error: "This group contains an event type but the name is not set and no prefix is defined.".to_owned(),
                });
            }

            validate_any_value(&mut errors, self.body.as_ref(), &self.id, path_or_url);

            match validate_any_value_examples(
                &mut errors,
                self.body.as_ref(),
                &self.id,
                path_or_url,
            ) {
                WResult::Ok(_) => {}
                WResult::OkWithNFEs(_, errs) => errors.extend(errs),
                WResult::FatalErr(err) => return WResult::FatalErr(err),
            }
        } else if self.body.is_some() {
            // Make sure that body is only used for events
            errors.push(Error::InvalidGroup {
                path_or_url: path_or_url.to_owned(),
                group_id: self.id.clone(),
                error: "This group contains a body field but the type is not set to event."
                    .to_owned(),
            });
        }

        // Fields metric_name, instrument and unit are required if type is metric.
        if self.r#type == GroupType::Metric {
            if self.metric_name.is_none() {
                errors.push(Error::InvalidMetric {
                    path_or_url: path_or_url.to_owned(),
                    group_id: self.id.clone(),
                    error: "This group contains a metric type but the metric_name is not set."
                        .to_owned(),
                });
            }
            if self.instrument.is_none() {
                errors.push(Error::InvalidMetric {
                    path_or_url: path_or_url.to_owned(),
                    group_id: self.id.clone(),
                    error: "This group contains a metric type but the instrument is not set."
                        .to_owned(),
                });
            }
            if self.unit.is_none() {
                errors.push(Error::InvalidMetric {
                    path_or_url: path_or_url.to_owned(),
                    group_id: self.id.clone(),
                    error: "This group contains a metric type but the unit is not set.".to_owned(),
                });
            }
        }

        if matches!(self.deprecated, Some(Deprecated::Unspecified { .. })) {
            errors.push(Error::UnstructuredDeprecatedProperty {
                path_or_url: path_or_url.to_owned(),
                id: self.id.clone(),
                error: "Unstructured deprecated note is not supported on groups.".to_owned(),
            });
        }

        // Validates the attributes.
        for attribute in &self.attributes {
            match attribute {
                AttributeSpec::Id {
                    brief,
                    deprecated,
                    stability,
                    r#type,
                    ..
                } => {
                    if brief.is_none() && deprecated.is_none() {
                        errors.push(Error::InvalidAttribute {
                            path_or_url: path_or_url.to_owned(),
                            group_id: self.id.clone(),
                            attribute_id: attribute.id(),
                            error: "This attribute is not deprecated and does not contain a brief field.".to_owned(),
                        });
                    }

                    if stability.is_none() {
                        errors.push(Error::InvalidAttributeWarning {
                            path_or_url: path_or_url.to_owned(),
                            group_id: self.id.clone(),
                            attribute_id: attribute.id(),
                            error: "Missing stability field.".to_owned(),
                        });
                    } else if stability.clone() == Some(Stability::Deprecated) {
                        errors.push(Error::InvalidAttributeWarning {
                            path_or_url: path_or_url.to_owned(),
                            group_id: self.id.clone(),
                            attribute_id: attribute.id(),
                            error: "Attribute stability is set to 'deprecated' which is no longer supported.".to_owned(),
                        });
                    }

                    if let AttributeType::Enum { members, .. } = r#type {
                        for member in members {
                            if member.stability.is_none() {
                                errors.push(Error::InvalidAttributeWarning {
                                    path_or_url: path_or_url.to_owned(),
                                    group_id: self.id.clone(),
                                    attribute_id: attribute.id(),
                                    error: format!(
                                        "Missing stability field on enum member {}.",
                                        member.id
                                    ),
                                });
                            } else if member.stability == Some(Stability::Deprecated) {
                                errors.push(Error::InvalidAttributeWarning {
                                    path_or_url: path_or_url.to_owned(),
                                    group_id: self.id.clone(),
                                    attribute_id: attribute.id(),
                                    error: format!(
                                        "Member {} stability is set to 'deprecated' which is no longer supported.",
                                        member.id
                                    ),
                                });
                            }

                            if matches!(member.deprecated, Some(Deprecated::Unspecified { .. })) {
                                errors.push(Error::UnstructuredDeprecatedProperty {
                                    path_or_url: path_or_url.to_owned(),
                                    id: attribute.id(),
                                    error: format!(
                                        "Unstructured deprecated note is used on enum member {}.",
                                        member.id
                                    ),
                                });
                            }
                        }
                    }

                    if matches!(deprecated, Some(Deprecated::Unspecified { .. })) {
                        errors.push(Error::UnstructuredDeprecatedProperty {
                            path_or_url: path_or_url.to_owned(),
                            id: attribute.id(),
                            error: "Unstructured deprecated note is not supported on attributes."
                                .to_owned(),
                        });
                    }
                }
                AttributeSpec::Ref { .. } => {}
            }

            // Examples are required only for string and string array attributes.
            // When examples are set, the attribute type and examples type must match.
            if let AttributeSpec::Id {
                id,
                r#type,
                examples,
                ..
            } = attribute
            {
                if let Some(examples) = examples {
                    match examples.validate(r#type, &self.id, id, path_or_url) {
                        WResult::Ok(_) => {}
                        WResult::OkWithNFEs(_, errs) => errors.extend(errs),
                        WResult::FatalErr(err) => return WResult::FatalErr(err),
                    }
                } else {
                    // No examples are set.

                    // string attributes must have examples.
                    if *r#type == AttributeType::PrimitiveOrArray(PrimitiveOrArrayTypeSpec::String)
                    {
                        errors.push(Error::InvalidExampleWarning {
                            path_or_url: path_or_url.to_owned(),
                            group_id: self.id.clone(),
                            attribute_id: attribute.id(),
                            error:
                                "This attribute is a string but it does not contain any examples."
                                    .to_owned(),
                        });
                    }

                    // string array attributes must have examples.
                    if *r#type == AttributeType::PrimitiveOrArray(PrimitiveOrArrayTypeSpec::Strings)
                    {
                        errors.push(Error::InvalidExampleWarning {
                            path_or_url: path_or_url.to_owned(),
                            group_id: self.id.clone(),
                            attribute_id: attribute.id(),
                            error:
                            "This attribute is a string array but it does not contain any examples."
                                .to_owned(),
                        });
                    }
                }
            }
        }

        // Ensure entity associations show up on the right groups.
        if !self.entity_associations.is_empty() {
            match &self.r#type {
                GroupType::Event | GroupType::Metric | GroupType::Span => (), // Everything is fine.
                t => errors.push(Error::InvalidGroup {
                    path_or_url: path_or_url.to_owned(),
                    group_id: self.id.clone(),
                    // TODO - use JSON/YAML friendly render of t.
                    error: format!("Group with entity_associations cannot have type: {t:?}"),
                }),
            }
            // Reject empty `one_of`/`all_of` combinators and empty entity references.
            for assoc in &self.entity_associations {
                if let Err(error) = validate_entity_association(assoc) {
                    errors.push(Error::InvalidGroup {
                        path_or_url: path_or_url.to_owned(),
                        group_id: self.id.clone(),
                        error,
                    });
                }
            }
        }

        WResult::with_non_fatal_errors((), errors)
    }
}

/// Recursively validates an entity association expression: combinators must be non-empty and
/// entity references must be non-blank.
fn validate_entity_association(assoc: &EntityAssociation) -> Result<(), String> {
    match assoc {
        EntityAssociation::Ref(name) => {
            if name.trim().is_empty() {
                return Err("entity_associations contains an empty entity reference".to_owned());
            }
        }
        EntityAssociation::OneOf { one_of: children } => {
            if children.is_empty() {
                return Err("entity_associations contains an empty `one_of` group".to_owned());
            }
            for child in children {
                validate_entity_association(child)?;
            }
        }
        EntityAssociation::AllOf { all_of: children } => {
            if children.is_empty() {
                return Err("entity_associations contains an empty `all_of` group".to_owned());
            }
            for child in children {
                validate_entity_association(child)?;
            }
        }
    }
    Ok(())
}

fn validate_duplicate_attribute_ref(
    errors: &mut Vec<Error>,
    attributes: &[AttributeSpec],
    group_id: &str,
    path_or_url: &str,
) {
    let mut seen = HashSet::new();
    for a in attributes.iter() {
        if let AttributeSpec::Ref { r#ref, .. } = a {
            if !seen.insert(r#ref.to_owned()) {
                errors.push(Error::InvalidGroupDuplicateAttributeRef {
                    path_or_url: path_or_url.to_owned(),
                    group_id: group_id.to_owned(),
                    attribute_ref: r#ref.to_owned(),
                });
            }
        }
    }
}

fn validate_any_value_examples(
    errors: &mut Vec<Error>,
    any_value: Option<&AnyValueSpec>,
    group_id: &str,
    path_or_url: &str,
) -> WResult<(), Error> {
    if let Some(value) = any_value {
        if let Some(examples) = &value.common().examples {
            match examples.validate_any_value(value, group_id, path_or_url) {
                WResult::Ok(_) => {}
                WResult::OkWithNFEs(_, errs) => errors.extend(errs),
                WResult::FatalErr(err) => return WResult::FatalErr(err),
            }
        } else {
            match value {
                AnyValueSpec::String { .. } | AnyValueSpec::Strings { .. } => {
                    errors.push(Error::InvalidAnyValueExampleError {
                        path_or_url: path_or_url.to_owned(),
                        group_id: group_id.to_owned(),
                        value_id: value.id(),
                        error: format!(
                            "This value is a {} but it does not contain any examples.",
                            if let AnyValueSpec::String { .. } = value {
                                "string"
                            } else {
                                "string array"
                            }
                        ),
                    });
                }
                _ => {}
            }
        }

        if let AnyValueSpec::Map { fields, .. } = value {
            for field in fields {
                if let WResult::FatalErr(err) =
                    validate_any_value_examples(errors, Some(field), group_id, path_or_url)
                {
                    return WResult::FatalErr(err);
                }
            }
        }
    }

    WResult::Ok(())
}

fn validate_any_value(
    errors: &mut Vec<Error>,
    any_value: Option<&AnyValueSpec>,
    group_id: &str,
    path_or_url: &str,
) {
    if let Some(value) = any_value {
        if value.common().stability.is_none() {
            errors.push(Error::InvalidAnyValue {
                path_or_url: path_or_url.to_owned(),
                group_id: group_id.to_owned(),
                value_id: value.id(),
                error: "Missing stability field.".to_owned(),
            });
        }

        match value {
            AnyValueSpec::Enum { members, .. } => {
                for member in members {
                    if member.stability.is_none() {
                        errors.push(Error::InvalidAnyValue {
                            path_or_url: path_or_url.to_owned(),
                            group_id: group_id.to_owned(),
                            value_id: value.id(),
                            error: format!(
                                "Missing stability field for enum member {}.",
                                member.id
                            ),
                        });
                    }
                }
            }
            AnyValueSpec::Map { fields, .. } => {
                for field in fields {
                    validate_any_value(errors, Some(field), group_id, path_or_url);
                }
            }
            _ => {}
        };
    }
}

/// The different types of groups: `attribute_group`, `span`, `event`, `metric`, `entity`, `scope`.
///
/// Note: The `resource` type is no longer used and is an alias for `entity`.
#[derive(Serialize, Deserialize, Debug, Eq, PartialEq, Hash, Clone, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GroupType {
    /// Attribute group (attribute_group type) defines a set of attributes that
    /// can be declared once and referenced by semantic conventions for
    /// different signals, for example spans and logs. Attribute groups don't
    /// have any specific fields and follow the general semconv semantics.
    AttributeGroup,
    /// Span semantic convention.
    Span,
    /// Event semantic convention.
    Event,
    /// Metric semantic convention.
    Metric,
    /// The metric group semconv is a group where related metric attributes can
    /// be defined and then referenced from other metric groups using ref.
    MetricGroup,
    /// Entity semantic convention.
    #[serde(alias = "resource")]
    Entity,
    /// Scope.
    Scope,
    /// Undefined group type.
    Undefined,
}

impl Default for GroupType {
    /// Returns the default convention type.
    /// The Undefined type is used to indicate that the type is not set.
    /// This is used for validation purposes.
    fn default() -> Self {
        Self::Undefined
    }
}

impl Display for GroupType {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            GroupType::AttributeGroup => write!(f, "attribute_group"),
            GroupType::Span => write!(f, "span"),
            GroupType::Event => write!(f, "event"),
            GroupType::Metric => write!(f, "metric"),
            GroupType::MetricGroup => write!(f, "metric_group"),
            GroupType::Entity => write!(f, "entity"),
            GroupType::Scope => write!(f, "scope"),
            GroupType::Undefined => write!(f, "undefined"),
        }
    }
}

/// The span kind.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Hash, JsonSchema)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum SpanKindSpec {
    /// An internal span.
    Internal,
    /// A client span.
    Client,
    /// A server span.
    Server,
    /// A producer span.
    Producer,
    /// A consumer span.
    Consumer,
}

/// The type of the metric.
#[derive(Serialize, Deserialize, Debug, Clone, Eq, PartialEq, Hash, JsonSchema)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum InstrumentSpec {
    /// An up-down counter metric.
    #[serde(rename = "updowncounter")]
    UpDownCounter,
    /// A counter metric.
    Counter,
    /// A gauge metric.
    Gauge,
    /// A histogram metric.
    Histogram,
}

/// Implements a human readable display for the instrument.
impl Display for InstrumentSpec {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            UpDownCounter => write!(f, "updowncounter"),
            Counter => write!(f, "counter"),
            Gauge => write!(f, "gauge"),
            Histogram => write!(f, "histogram"),
        }
    }
}

/// A group spec with its provenance (path or URL).
#[derive(Debug, Clone)]
pub struct GroupSpecWithProvenance {
    /// The group spec.
    pub spec: GroupSpec,
    /// The provenance of the group spec (path or URL).
    pub provenance: Provenance,
}

/// Imports with its provenance (path or URL).
#[derive(Debug, Clone, Deserialize)]
pub struct ImportsWithProvenance {
    /// The `imports` section.
    pub imports: Imports,
    /// The provenance of the `imports` (path or URL).
    pub provenance: Provenance,
}

#[cfg(test)]
mod tests {
    use crate::deprecated::Deprecated;
    use crate::v1::any_value::AnyValueCommonSpec;
    use crate::v1::attribute::{
        BasicRequirementLevelSpec, EnumEntriesSpec, Examples, RequirementLevel, ValueSpec,
    };
    use crate::Error::{
        CompoundError, InvalidAttributeWarning, InvalidExampleWarning, InvalidGroup,
        InvalidGroupMissingExtendsOrAttributes, InvalidGroupMissingType, InvalidGroupStability,
        InvalidGroupUsesPrefix, InvalidMetric, InvalidSpanMissingSpanKind,
        UnstructuredDeprecatedProperty,
    };

    use super::*;

    #[test]
    fn test_validate_group() {
        let mut group = GroupSpec {
            requirement_level: None,
            id: "test".to_owned(),
            r#type: GroupType::Span,
            brief: "test".to_owned(),
            note: Some("test".to_owned()),
            prefix: "".to_owned(),
            extends: None,
            include_groups: vec![],
            attribute_unrefs: vec![],
            stability: Some(Stability::Development),
            deprecated: Some(Deprecated::Obsoleted {
                note: "".to_owned(),
            }),
            attributes: vec![AttributeSpec::Id {
                id: "test".to_owned(),
                r#type: AttributeType::PrimitiveOrArray(PrimitiveOrArrayTypeSpec::String),
                brief: None,
                stability: Some(Stability::Development),
                deprecated: Some(Deprecated::Obsoleted {
                    note: "".to_owned(),
                }),
                examples: Some(Examples::String("test".to_owned())),
                tag: None,
                requirement_level: Default::default(),
                sampling_relevant: None,
                note: "".to_owned(),
                annotations: None,
                role: Default::default(),
            }],
            span_kind: Some(SpanKindSpec::Client),
            events: vec!["event".to_owned()],
            metric_name: None,
            instrument: None,
            unit: None,
            name: None,
            display_name: None,
            body: None,
            annotations: None,
            entity_associations: Vec::new(),
            visibility: None,
            is_v2: false,
            span_name: None,
            span_links: Vec::new(),
        };
        assert!(group
            .validate("<test>")
            .into_result_failing_non_fatal()
            .is_ok());

        // group has a prefix.
        group.prefix = "test".to_owned();
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(InvalidGroupUsesPrefix {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
            }),
            result
        );

        // Span kind is missing on a span group.
        group.prefix = "".to_owned();
        group.span_kind = None;
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(InvalidSpanMissingSpanKind {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                error: "This group is a Span but the span_kind is not set.".to_owned(),
            },),
            result
        );

        // Group type is missing on a group.
        group.r#type = GroupType::Undefined;
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(InvalidGroupMissingType {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                error: "This group does not contain a type field.".to_owned(),
            }),
            result
        );

        // Span kind is set but the type is not span.
        group.span_kind = Some(SpanKindSpec::Client);
        group.r#type = GroupType::Metric;
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(CompoundError(vec![
                InvalidGroup {
                    path_or_url: "<test>".to_owned(),
                    group_id: "test".to_owned(),
                    error: "This group contains a span_kind field but the type is not set to span."
                        .to_owned(),
                },
                InvalidGroup {
                    path_or_url: "<test>".to_owned(),
                    group_id: "test".to_owned(),
                    error: "This group contains an events field but the type is not set to span."
                        .to_owned(),
                },
                InvalidMetric {
                    path_or_url: "<test>".to_owned(),
                    group_id: "test".to_owned(),
                    error: "This group contains a metric type but the metric_name is not set."
                        .to_owned(),
                },
                InvalidMetric {
                    path_or_url: "<test>".to_owned(),
                    group_id: "test".to_owned(),
                    error: "This group contains a metric type but the instrument is not set."
                        .to_owned(),
                },
                InvalidMetric {
                    path_or_url: "<test>".to_owned(),
                    group_id: "test".to_owned(),
                    error: "This group contains a metric type but the unit is not set.".to_owned(),
                },
            ],),),
            result
        );

        // Field name is required if prefix is empty and if type is event.
        group.r#type = GroupType::Event;
        "".clone_into(&mut group.prefix);
        group.name = None;
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(Err(
            CompoundError(
                vec![
                    InvalidGroup {
                        path_or_url: "<test>".to_owned(),
                        group_id: "test".to_owned(),
                        error: "This group contains a span_kind field but the type is not set to span.".to_owned(),
                    },
                    InvalidGroup {
                        path_or_url: "<test>".to_owned(),
                        group_id: "test".to_owned(),
                        error: "This group contains an events field but the type is not set to span.".to_owned(),
                    },
                    InvalidGroup {
                        path_or_url: "<test>".to_owned(),
                        group_id: "test".to_owned(),
                        error: "This group contains an event type but the name is not set and no prefix is defined.".to_owned(),
                    },
                ],
            ),
        ), result);

        // Group deprecated is set to unspecified
        group.name = Some("test".to_owned());
        group.span_kind = None;
        group.events = vec![];
        group.deprecated = Some(Deprecated::Unspecified {
            note: "note".to_owned(),
        });
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(UnstructuredDeprecatedProperty {
                path_or_url: "<test>".to_owned(),
                id: "test".to_owned(),
                error: "Unstructured deprecated note is not supported on groups.".to_owned(),
            },),
            result
        );
    }

    #[test]
    fn test_validate_attribute() {
        let mut group = GroupSpec {
            requirement_level: None,
            id: "test".to_owned(),
            r#type: GroupType::Span,
            brief: "test".to_owned(),
            note: Some("test".to_owned()),
            prefix: "".to_owned(),
            extends: None,
            include_groups: vec![],
            attribute_unrefs: vec![],
            stability: Some(Stability::Development),
            deprecated: Some(Deprecated::Obsoleted {
                note: "".to_owned(),
            }),
            attributes: vec![AttributeSpec::Id {
                id: "test".to_owned(),
                r#type: AttributeType::PrimitiveOrArray(PrimitiveOrArrayTypeSpec::String),
                brief: None,
                stability: Some(Stability::Development),
                deprecated: Some(Deprecated::Obsoleted {
                    note: "".to_owned(),
                }),
                examples: Some(Examples::String("test".to_owned())),
                tag: None,
                requirement_level: Default::default(),
                sampling_relevant: None,
                note: "".to_owned(),
                annotations: None,
                role: Default::default(),
            }],
            span_kind: Some(SpanKindSpec::Client),
            events: vec!["event".to_owned()],
            metric_name: None,
            instrument: None,
            unit: None,
            name: None,
            display_name: None,
            body: None,
            annotations: None,
            entity_associations: Vec::new(),
            visibility: None,
            is_v2: false,
            span_name: None,
            span_links: Vec::new(),
        };
        assert!(group
            .validate("<test>")
            .into_result_failing_non_fatal()
            .is_ok());

        // Examples are mandatory for string attributes.
        group.attributes = vec![AttributeSpec::Id {
            id: "test".to_owned(),
            r#type: AttributeType::PrimitiveOrArray(PrimitiveOrArrayTypeSpec::String),
            brief: None,
            stability: Some(Stability::Development),
            deprecated: Some(Deprecated::Obsoleted {
                note: "".to_owned(),
            }),
            examples: None,
            tag: None,
            requirement_level: Default::default(),
            sampling_relevant: None,
            note: "".to_owned(),
            annotations: None,
            role: Default::default(),
        }];
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(InvalidExampleWarning {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                attribute_id: "test".to_owned(),
                error: "This attribute is a string but it does not contain any examples."
                    .to_owned(),
            },),
            result
        );

        // Examples are mandatory for strings attributes.
        group.attributes = vec![AttributeSpec::Id {
            id: "test".to_owned(),
            r#type: AttributeType::PrimitiveOrArray(PrimitiveOrArrayTypeSpec::Strings),
            brief: None,
            stability: Some(Stability::Development),
            deprecated: Some(Deprecated::Obsoleted {
                note: "".to_owned(),
            }),
            examples: None,
            tag: None,
            requirement_level: Default::default(),
            sampling_relevant: None,
            note: "".to_owned(),
            annotations: None,
            role: Default::default(),
        }];
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(InvalidExampleWarning {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                attribute_id: "test".to_owned(),
                error: "This attribute is a string array but it does not contain any examples."
                    .to_owned(),
            },),
            result
        );

        // Stability is missing.
        group.attributes = vec![AttributeSpec::Id {
            id: "test".to_owned(),
            r#type: AttributeType::PrimitiveOrArray(PrimitiveOrArrayTypeSpec::String),
            brief: None,
            stability: None,
            deprecated: Some(Deprecated::Obsoleted {
                note: "".to_owned(),
            }),
            examples: Some(Examples::String("test".to_owned())),
            tag: None,
            requirement_level: Default::default(),
            sampling_relevant: None,
            note: "".to_owned(),
            annotations: None,
            role: Default::default(),
        }];
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(InvalidAttributeWarning {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                attribute_id: "test".to_owned(),
                error: "Missing stability field.".to_owned(),
            },),
            result
        );

        // Stability is set to deprecated.
        group.attributes = vec![AttributeSpec::Id {
            id: "test".to_owned(),
            r#type: AttributeType::PrimitiveOrArray(PrimitiveOrArrayTypeSpec::String),
            brief: None,
            stability: Some(Stability::Deprecated),
            deprecated: Some(Deprecated::Obsoleted {
                note: "".to_owned(),
            }),
            examples: Some(Examples::String("test".to_owned())),
            tag: None,
            requirement_level: Default::default(),
            sampling_relevant: None,
            note: "".to_owned(),
            annotations: None,
            role: Default::default(),
        }];
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(InvalidAttributeWarning {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                attribute_id: "test".to_owned(),
                error: "Attribute stability is set to 'deprecated' which is no longer supported."
                    .to_owned(),
            },),
            result
        );

        // Stability is missing on enum member.
        group.attributes = vec![AttributeSpec::Id {
            id: "test".to_owned(),
            r#type: AttributeType::Enum {
                members: vec![EnumEntriesSpec {
                    id: "member_id".to_owned(),
                    value: ValueSpec::String("member_value".to_owned()),
                    brief: None,
                    note: None,
                    stability: None,
                    deprecated: None,
                    annotations: None,
                }],
            },
            brief: None,
            stability: Some(Stability::Stable),
            deprecated: Some(Deprecated::Obsoleted {
                note: "".to_owned(),
            }),
            examples: Some(Examples::String("test".to_owned())),
            tag: None,
            requirement_level: Default::default(),
            sampling_relevant: None,
            note: "".to_owned(),
            annotations: None,
            role: Default::default(),
        }];
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(InvalidAttributeWarning {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                attribute_id: "test".to_owned(),
                error: "Missing stability field on enum member member_id.".to_owned(),
            },),
            result
        );

        // Stability is set to deprecated on enum member.
        group.attributes = vec![AttributeSpec::Id {
            id: "test".to_owned(),
            r#type: AttributeType::Enum {
                members: vec![EnumEntriesSpec {
                    id: "member_id".to_owned(),
                    value: ValueSpec::String("member_value".to_owned()),
                    brief: None,
                    note: None,
                    stability: Some(Stability::Deprecated),
                    deprecated: None,
                    annotations: None,
                }],
            },
            brief: None,
            stability: Some(Stability::Stable),
            deprecated: Some(Deprecated::Obsoleted {
                note: "".to_owned(),
            }),
            examples: Some(Examples::String("test".to_owned())),
            tag: None,
            requirement_level: Default::default(),
            sampling_relevant: None,
            note: "".to_owned(),
            annotations: None,
            role: Default::default(),
        }];
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(InvalidAttributeWarning {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                attribute_id: "test".to_owned(),
                error: "Member member_id stability is set to 'deprecated' which is no longer supported.".to_owned(),
            }, ),
            result
        );

        // Deprecated is set to unspecified.
        group.attributes = vec![
            AttributeSpec::Id {
                id: "test".to_owned(),
                r#type: AttributeType::PrimitiveOrArray(PrimitiveOrArrayTypeSpec::String),
                brief: Some("brief".to_owned()),
                stability: Some(Stability::Stable),
                deprecated: Some(Deprecated::Unspecified {
                    note: "note".to_owned(),
                }),
                examples: Some(Examples::String("test".to_owned())),
                tag: None,
                requirement_level: Default::default(),
                sampling_relevant: None,
                note: "".to_owned(),
                annotations: None,
                role: Default::default(),
            },
            AttributeSpec::Id {
                id: "test_enum".to_owned(),
                r#type: AttributeType::Enum {
                    members: vec![EnumEntriesSpec {
                        id: "member_id".to_owned(),
                        value: ValueSpec::String("member_value".to_owned()),
                        brief: None,
                        note: None,
                        stability: Some(Stability::Stable),
                        deprecated: Some(Deprecated::Unspecified {
                            note: "note".to_owned(),
                        }),
                        annotations: None,
                    }],
                },
                brief: Some("brief".to_owned()),
                stability: Some(Stability::Stable),
                deprecated: None,
                examples: Some(Examples::String("test".to_owned())),
                tag: None,
                requirement_level: Default::default(),
                sampling_relevant: None,
                note: "".to_owned(),
                annotations: None,
                role: Default::default(),
            },
        ];
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(CompoundError(vec![
                UnstructuredDeprecatedProperty {
                    path_or_url: "<test>".to_owned(),
                    id: "test".to_owned(),
                    error: "Unstructured deprecated note is not supported on attributes."
                        .to_owned(),
                },
                UnstructuredDeprecatedProperty {
                    path_or_url: "<test>".to_owned(),
                    id: "test_enum".to_owned(),
                    error: "Unstructured deprecated note is used on enum member member_id."
                        .to_owned(),
                },
            ])),
            result
        );
    }

    #[test]
    fn test_validate_event() {
        let mut group = GroupSpec {
            requirement_level: None,
            id: "test".to_owned(),
            r#type: GroupType::Event,
            name: Some("test_event".to_owned()),
            brief: "test".to_owned(),
            note: Some("test".to_owned()),
            prefix: "".to_owned(),
            extends: None,
            include_groups: vec![],
            attribute_unrefs: vec![],
            stability: Some(Stability::Development),
            deprecated: Some(Deprecated::Obsoleted {
                note: "".to_owned(),
            }),
            span_kind: None,
            events: vec![],
            metric_name: None,
            instrument: None,
            unit: None,
            display_name: None,
            attributes: vec![],
            body: Some(AnyValueSpec::String {
                common: AnyValueCommonSpec {
                    id: "id".to_owned(),
                    brief: "brief".to_owned(),
                    note: "note".to_owned(),
                    stability: Some(Stability::Stable),
                    examples: Some(Examples::String("test".to_owned())),
                    requirement_level: RequirementLevel::Basic(
                        BasicRequirementLevelSpec::Recommended,
                    ),
                },
            }),
            annotations: None,
            entity_associations: Vec::new(),
            visibility: None,
            is_v2: false,
            span_name: None,
            span_links: Vec::new(),
        };
        assert!(group
            .validate("<test>")
            .into_result_failing_non_fatal()
            .is_ok());

        // Examples are mandatory for string attributes.
        group.body = Some(AnyValueSpec::String {
            common: AnyValueCommonSpec {
                id: "string_id".to_owned(),
                brief: "brief".to_owned(),
                note: "note".to_owned(),
                stability: Some(Stability::Stable),
                examples: None,
                requirement_level: RequirementLevel::Basic(BasicRequirementLevelSpec::Recommended),
            },
        });

        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(Error::InvalidAnyValueExampleError {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                value_id: "string_id".to_owned(),
                error: "This value is a string but it does not contain any examples.".to_owned(),
            },),
            result
        );

        // Examples are mandatory for strings attributes.
        group.body = Some(AnyValueSpec::Strings {
            common: AnyValueCommonSpec {
                id: "string_array_id".to_owned(),
                brief: "brief".to_owned(),
                note: "note".to_owned(),
                stability: Some(Stability::Stable),
                examples: None,
                requirement_level: RequirementLevel::Basic(BasicRequirementLevelSpec::Recommended),
            },
        });
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(Error::InvalidAnyValueExampleError {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                value_id: "string_array_id".to_owned(),
                error: "This value is a string array but it does not contain any examples."
                    .to_owned(),
            },),
            result
        );

        // Examples are not required for Map.
        group.body = Some(AnyValueSpec::Map {
            common: AnyValueCommonSpec {
                id: "map_id".to_owned(),
                brief: "brief".to_owned(),
                note: "note".to_owned(),
                stability: Some(Stability::Stable),
                examples: None,
                requirement_level: RequirementLevel::Basic(BasicRequirementLevelSpec::Recommended),
            },
            fields: vec![AnyValueSpec::String {
                common: AnyValueCommonSpec {
                    id: "string_id".to_owned(),
                    brief: "brief".to_owned(),
                    note: "note".to_owned(),
                    stability: Some(Stability::Stable),
                    examples: Some(Examples::String("test".to_owned())),
                    requirement_level: RequirementLevel::Basic(
                        BasicRequirementLevelSpec::Recommended,
                    ),
                },
            }],
        });

        assert!(group
            .validate("<test>")
            .into_result_failing_non_fatal()
            .is_ok());

        // Examples are not required for Map[].
        group.body = Some(AnyValueSpec::Maps {
            common: AnyValueCommonSpec {
                id: "map_id".to_owned(),
                brief: "brief".to_owned(),
                note: "note".to_owned(),
                stability: Some(Stability::Stable),
                examples: None,
                requirement_level: RequirementLevel::Basic(BasicRequirementLevelSpec::Recommended),
            },
            fields: vec![AnyValueSpec::String {
                common: AnyValueCommonSpec {
                    id: "string_id".to_owned(),
                    brief: "brief".to_owned(),
                    note: "note".to_owned(),
                    stability: Some(Stability::Stable),
                    examples: Some(Examples::String("test".to_owned())),
                    requirement_level: RequirementLevel::Basic(
                        BasicRequirementLevelSpec::Recommended,
                    ),
                },
            }],
        });

        assert!(group
            .validate("<test>")
            .into_result_failing_non_fatal()
            .is_ok());

        // Examples are mandatory for string attributes even if nested
        group.body = Some(AnyValueSpec::Map {
            common: AnyValueCommonSpec {
                id: "map_id".to_owned(),
                brief: "brief".to_owned(),
                note: "note".to_owned(),
                stability: Some(Stability::Stable),
                examples: None,
                requirement_level: RequirementLevel::Basic(BasicRequirementLevelSpec::Recommended),
            },
            fields: vec![AnyValueSpec::String {
                common: AnyValueCommonSpec {
                    id: "nested_string_id".to_owned(),
                    brief: "brief".to_owned(),
                    note: "note".to_owned(),
                    stability: Some(Stability::Stable),
                    examples: None,
                    requirement_level: RequirementLevel::Basic(
                        BasicRequirementLevelSpec::Recommended,
                    ),
                },
            }],
        });

        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(Error::InvalidAnyValueExampleError {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                value_id: "nested_string_id".to_owned(),
                error: "This value is a string but it does not contain any examples.".to_owned(),
            },),
            result
        );

        // Examples are mandatory for strings attributes even if nested
        group.body = Some(AnyValueSpec::Map {
            common: AnyValueCommonSpec {
                id: "map_id".to_owned(),
                brief: "brief".to_owned(),
                note: "note".to_owned(),
                stability: Some(Stability::Stable),
                examples: None,
                requirement_level: RequirementLevel::Basic(BasicRequirementLevelSpec::Recommended),
            },
            fields: vec![AnyValueSpec::Strings {
                common: AnyValueCommonSpec {
                    id: "nested_strings_id".to_owned(),
                    brief: "brief".to_owned(),
                    note: "note".to_owned(),
                    stability: Some(Stability::Stable),
                    examples: None,
                    requirement_level: RequirementLevel::Basic(
                        BasicRequirementLevelSpec::Recommended,
                    ),
                },
            }],
        });

        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(Error::InvalidAnyValueExampleError {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                value_id: "nested_strings_id".to_owned(),
                error: "This value is a string array but it does not contain any examples."
                    .to_owned(),
            },),
            result
        );
    }

    #[test]
    fn test_validate_event_stability() {
        let mut group = GroupSpec {
            requirement_level: None,
            id: "test".to_owned(),
            r#type: GroupType::Event,
            name: Some("test_event".to_owned()),
            brief: "test".to_owned(),
            note: Some("test".to_owned()),
            prefix: "".to_owned(),
            extends: None,
            include_groups: vec![],
            attribute_unrefs: vec![],
            stability: Some(Stability::Stable),
            deprecated: None,
            span_kind: None,
            events: vec![],
            metric_name: None,
            instrument: None,
            unit: None,
            display_name: None,
            attributes: vec![],
            body: Some(AnyValueSpec::String {
                common: AnyValueCommonSpec {
                    id: "id".to_owned(),
                    brief: "brief".to_owned(),
                    note: "note".to_owned(),
                    stability: Some(Stability::Stable),
                    examples: Some(Examples::String("test".to_owned())),
                    requirement_level: RequirementLevel::Basic(
                        BasicRequirementLevelSpec::Recommended,
                    ),
                },
            }),
            annotations: None,
            entity_associations: Vec::new(),
            visibility: None,
            is_v2: false,
            span_name: None,
            span_links: Vec::new(),
        };
        assert!(group
            .validate("<test>")
            .into_result_failing_non_fatal()
            .is_ok());

        // Stability is required for all types of values.
        group.body = Some(AnyValueSpec::String {
            common: AnyValueCommonSpec {
                id: "string_id".to_owned(),
                brief: "brief".to_owned(),
                note: "note".to_owned(),
                stability: None,
                examples: Some(Examples::String("test".to_owned())),
                requirement_level: RequirementLevel::Basic(BasicRequirementLevelSpec::Recommended),
            },
        });

        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(Error::InvalidAnyValue {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                value_id: "string_id".to_owned(),
                error: "Missing stability field.".to_owned(),
            },),
            result
        );

        // Stability is required for nested values.
        group.body = Some(AnyValueSpec::Map {
            common: AnyValueCommonSpec {
                id: "map_id".to_owned(),
                brief: "brief".to_owned(),
                note: "note".to_owned(),
                stability: Some(Stability::Stable),
                examples: None,
                requirement_level: RequirementLevel::Basic(BasicRequirementLevelSpec::Recommended),
            },
            fields: vec![AnyValueSpec::String {
                common: AnyValueCommonSpec {
                    id: "nested_string_id".to_owned(),
                    brief: "brief".to_owned(),
                    note: "note".to_owned(),
                    stability: None,
                    examples: Some(Examples::String("test".to_owned())),
                    requirement_level: RequirementLevel::Basic(
                        BasicRequirementLevelSpec::Recommended,
                    ),
                },
            }],
        });
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(Error::InvalidAnyValue {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                value_id: "nested_string_id".to_owned(),
                error: "Missing stability field.".to_owned(),
            },),
            result
        );

        // Stability is required on enum members of nested values.
        group.body = Some(AnyValueSpec::Map {
            common: AnyValueCommonSpec {
                id: "map_id".to_owned(),
                brief: "brief".to_owned(),
                note: "note".to_owned(),
                stability: Some(Stability::Stable),
                examples: None,
                requirement_level: RequirementLevel::Basic(BasicRequirementLevelSpec::Recommended),
            },
            fields: vec![AnyValueSpec::Enum {
                common: AnyValueCommonSpec {
                    id: "nested_enum".to_owned(),
                    brief: "brief".to_owned(),
                    note: "note".to_owned(),
                    stability: Some(Stability::Stable),
                    examples: None,
                    requirement_level: RequirementLevel::Basic(
                        BasicRequirementLevelSpec::Recommended,
                    ),
                },
                members: vec![EnumEntriesSpec {
                    id: "nested_enum_member".to_owned(),
                    value: ValueSpec::String("value".to_owned()),
                    brief: None,
                    note: None,
                    stability: None,
                    deprecated: None,
                    annotations: None,
                }],
            }],
        });
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(Error::InvalidAnyValue {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                value_id: "nested_enum".to_owned(),
                error: "Missing stability field for enum member nested_enum_member.".to_owned(),
            },),
            result
        );
    }

    #[test]
    fn test_validate_group_stability() {
        let mut group = GroupSpec {
            requirement_level: None,
            id: "test".to_owned(),
            r#type: GroupType::AttributeGroup,
            brief: "test".to_owned(),
            note: Some("test".to_owned()),
            prefix: "".to_owned(),
            extends: None,
            include_groups: vec![],
            attribute_unrefs: vec![],
            stability: None,
            deprecated: None,
            attributes: vec![AttributeSpec::Id {
                id: "test".to_owned(),
                r#type: AttributeType::PrimitiveOrArray(PrimitiveOrArrayTypeSpec::String),
                brief: None,
                stability: Some(Stability::Development),
                deprecated: Some(Deprecated::Obsoleted {
                    note: "".to_owned(),
                }),
                examples: Some(Examples::String("test".to_owned())),
                tag: None,
                requirement_level: Default::default(),
                sampling_relevant: None,
                note: "".to_owned(),
                annotations: None,
                role: Default::default(),
            }],
            span_kind: None,
            events: vec![],
            metric_name: None,
            instrument: None,
            unit: None,
            name: None,
            display_name: None,
            body: None,
            annotations: None,
            entity_associations: Vec::new(),
            visibility: None,
            is_v2: false,
            span_name: None,
            span_links: Vec::new(),
        };
        assert!(group
            .validate("<test>")
            .into_result_failing_non_fatal()
            .is_ok());

        // all other group types must have a stability field.
        group.r#type = GroupType::Span;
        group.span_kind = Some(SpanKindSpec::Client);
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(InvalidGroupStability {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                error: "This group does not contain a stability field.".to_owned(),
            }),
            result
        );
        group.stability = Some(Stability::Development);
        assert!(group
            .validate("<test>")
            .into_result_failing_non_fatal()
            .is_ok());

        group.stability = None;
        group.r#type = GroupType::Entity;
        group.span_kind = None;
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(InvalidGroupStability {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                error: "This group does not contain a stability field.".to_owned(),
            }),
            result
        );
        group.stability = Some(Stability::Development);
        assert!(group
            .validate("<test>")
            .into_result_failing_non_fatal()
            .is_ok());

        group.stability = None;

        group.r#type = GroupType::Scope;
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(InvalidGroupStability {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                error: "This group does not contain a stability field.".to_owned(),
            }),
            result
        );
        group.stability = Some(Stability::Development);
        assert!(group
            .validate("<test>")
            .into_result_failing_non_fatal()
            .is_ok());

        group.stability = None;

        group.r#type = GroupType::Metric;
        group.metric_name = Some("test".to_owned());
        group.instrument = Some(Counter);
        group.unit = Some("test".to_owned());
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(InvalidGroupStability {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                error: "This group does not contain a stability field.".to_owned(),
            }),
            result
        );
        group.stability = Some(Stability::Development);
        assert!(group
            .validate("<test>")
            .into_result_failing_non_fatal()
            .is_ok());

        group.stability = None;

        group.r#type = GroupType::Event;
        group.name = Some("test".to_owned());
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(InvalidGroupStability {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                error: "This group does not contain a stability field.".to_owned(),
            }),
            result
        );
        group.stability = Some(Stability::Development);
        assert!(group
            .validate("<test>")
            .into_result_failing_non_fatal()
            .is_ok());

        group.stability = None;

        group.r#type = GroupType::MetricGroup;
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(InvalidGroupStability {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                error: "This group does not contain a stability field.".to_owned(),
            }),
            result
        );

        group.stability = Some(Stability::Deprecated);
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(InvalidGroupStability {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                error: "Group stability is set to 'deprecated' which is no longer supported."
                    .to_owned(),
            }),
            result
        );

        group.stability = Some(Stability::Development);
        assert!(group
            .validate("<test>")
            .into_result_failing_non_fatal()
            .is_ok());
    }

    #[test]
    fn test_validate_extends_or_attributes() {
        let attributes = vec![AttributeSpec::Id {
            id: "test".to_owned(),
            r#type: AttributeType::PrimitiveOrArray(PrimitiveOrArrayTypeSpec::String),
            brief: None,
            stability: Some(Stability::Development),
            deprecated: Some(Deprecated::Obsoleted {
                note: "".to_owned(),
            }),
            examples: Some(Examples::String("test".to_owned())),
            tag: None,
            requirement_level: Default::default(),
            sampling_relevant: None,
            note: "".to_owned(),
            annotations: None,
            role: Default::default(),
        }];
        let mut group = GroupSpec {
            requirement_level: None,
            id: "test".to_owned(),
            r#type: GroupType::AttributeGroup,
            brief: "test".to_owned(),
            note: Some("test".to_owned()),
            prefix: "".to_owned(),
            extends: None,
            include_groups: vec![],
            attribute_unrefs: vec![],
            stability: Some(Stability::Stable),
            deprecated: None,
            attributes: vec![],
            span_kind: None,
            events: vec![],
            metric_name: None,
            instrument: None,
            unit: None,
            name: None,
            display_name: None,
            body: None,
            annotations: None,
            entity_associations: Vec::new(),
            visibility: None,
            is_v2: false,
            span_name: None,
            span_links: Vec::new(),
        };

        // Attribute Group must have extends or attributes.
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(InvalidGroupMissingExtendsOrAttributes {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                error: "This group does not contain an extends or attributes field.".to_owned(),
            }),
            result
        );

        group.attributes = attributes.clone();
        assert!(group
            .validate("<test>")
            .into_result_failing_non_fatal()
            .is_ok());

        group.attributes = vec![];
        group.extends = Some("test".to_owned());
        assert!(group
            .validate("<test>")
            .into_result_failing_non_fatal()
            .is_ok());
        group.extends = None;

        // Span must have extends or attributes.
        group.r#type = GroupType::Span;
        group.span_kind = Some(SpanKindSpec::Client);
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(InvalidGroupMissingExtendsOrAttributes {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                error: "This group does not contain an extends or attributes field.".to_owned(),
            }),
            result
        );

        group.attributes = attributes.clone();
        assert!(group
            .validate("<test>")
            .into_result_failing_non_fatal()
            .is_ok());

        group.attributes = vec![];
        group.extends = Some("test".to_owned());
        assert!(group
            .validate("<test>")
            .into_result_failing_non_fatal()
            .is_ok());
        group.extends = None;

        // Resource must have extends or attributes.
        group.r#type = GroupType::Entity;
        group.span_kind = None;
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(InvalidGroupMissingExtendsOrAttributes {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                error: "This group does not contain an extends or attributes field.".to_owned(),
            }),
            result
        );

        group.attributes = attributes.clone();
        assert!(group
            .validate("<test>")
            .into_result_failing_non_fatal()
            .is_ok());

        group.attributes = vec![];
        group.extends = Some("test".to_owned());
        assert!(group
            .validate("<test>")
            .into_result_failing_non_fatal()
            .is_ok());
        group.extends = None;

        // Metrics DO NOT need extends or attributes.
        group.r#type = GroupType::Metric;
        group.metric_name = Some("test".to_owned());
        group.instrument = Some(Counter);
        group.unit = Some("test".to_owned());
        assert!(group
            .validate("<test>")
            .into_result_failing_non_fatal()
            .is_ok());

        // Events DO NOT need extends or attributes.
        group.r#type = GroupType::Event;
        group.name = Some("test".to_owned());
        assert!(group
            .validate("<test>")
            .into_result_failing_non_fatal()
            .is_ok());
    }

    #[test]
    fn test_validate_duplicate_attribute_ref() {
        let bad_attributes = vec![
            AttributeSpec::Ref {
                r#ref: "attribute".to_owned(),
                brief: None,
                examples: None,
                tag: None,
                requirement_level: None,
                sampling_relevant: None,
                note: None,
                stability: None,
                deprecated: None,
                prefix: false,
                annotations: None,
                role: Default::default(),
            },
            AttributeSpec::Ref {
                r#ref: "attribute".to_owned(),
                brief: None,
                examples: None,
                tag: None,
                requirement_level: None,
                sampling_relevant: None,
                note: None,
                stability: None,
                deprecated: None,
                prefix: false,
                annotations: None,
                role: Default::default(),
            },
        ];
        let mut group = GroupSpec {
            requirement_level: None,
            id: "test".to_owned(),
            r#type: GroupType::AttributeGroup,
            brief: "test".to_owned(),
            note: Some("test".to_owned()),
            prefix: "".to_owned(),
            extends: None,
            include_groups: vec![],
            attribute_unrefs: vec![],
            stability: Some(Stability::Stable),
            deprecated: None,
            attributes: vec![],
            span_kind: None,
            events: vec![],
            metric_name: None,
            instrument: None,
            unit: None,
            name: None,
            display_name: None,
            body: None,
            annotations: None,
            entity_associations: Vec::new(),
            visibility: None,
            is_v2: false,
            span_name: None,
            span_links: Vec::new(),
        };

        // Check group with duplicate attributes.
        group.attributes = bad_attributes.clone();
        let result = group.validate("<test>");
        assert_eq!(
            Err(Error::InvalidGroupDuplicateAttributeRef {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                attribute_ref: "attribute".to_owned(),
            }),
            result.into_result_failing_non_fatal()
        );
    }

    #[test]
    fn test_instrumentation_spec() {
        assert_eq!(Counter.to_string(), "counter");
        assert_eq!(Gauge.to_string(), "gauge");
        assert_eq!(Histogram.to_string(), "histogram");
        assert_eq!(UpDownCounter.to_string(), "updowncounter");
    }

    #[test]
    fn test_validate_entity_associations() {
        let mut group = GroupSpec {
            requirement_level: None,
            id: "test".to_owned(),
            r#type: GroupType::Metric,
            brief: "test".to_owned(),
            note: Some("test".to_owned()),
            prefix: "".to_owned(),
            extends: None,
            include_groups: vec![],
            attribute_unrefs: vec![],
            stability: Some(Stability::Stable),
            deprecated: None,
            attributes: vec![AttributeSpec::Id {
                id: "test".to_owned(),
                r#type: AttributeType::PrimitiveOrArray(PrimitiveOrArrayTypeSpec::String),
                brief: None,
                stability: Some(Stability::Development),
                deprecated: Some(Deprecated::Obsoleted {
                    note: "".to_owned(),
                }),
                examples: Some(Examples::String("test".to_owned())),
                tag: None,
                requirement_level: Default::default(),
                sampling_relevant: None,
                note: "".to_owned(),
                annotations: None,
                role: Default::default(),
            }],
            span_kind: None,
            events: vec![],
            metric_name: Some("metric".to_owned()),
            instrument: Some(Gauge),
            unit: Some("{thing}".to_owned()),
            name: None,
            display_name: None,
            body: None,
            annotations: None,
            entity_associations: vec![EntityAssociation::Ref("test".to_owned())],
            visibility: None,
            is_v2: false,
            span_name: None,
            span_links: Vec::new(),
        };
        assert!(group
            .validate("<test>")
            .into_result_failing_non_fatal()
            .is_ok());

        // A nested one_of/all_of expression is valid.
        group.entity_associations = vec![EntityAssociation::AllOf {
            all_of: vec![
                EntityAssociation::Ref("tenant".to_owned()),
                EntityAssociation::OneOf {
                    one_of: vec![
                        EntityAssociation::Ref("host".to_owned()),
                        EntityAssociation::Ref("container".to_owned()),
                    ],
                },
            ],
        }];
        assert!(group
            .validate("<test>")
            .into_result_failing_non_fatal()
            .is_ok());

        // An empty combinator is rejected.
        group.entity_associations = vec![EntityAssociation::OneOf { one_of: vec![] }];
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(InvalidGroup {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                error: "entity_associations contains an empty `one_of` group".to_owned(),
            }),
            result
        );
        group.entity_associations = vec![EntityAssociation::Ref("test".to_owned())];

        // Span should allow associations.
        group.r#type = GroupType::Span;
        group.metric_name = None;
        group.instrument = None;
        group.unit = None;
        group.span_kind = Some(SpanKindSpec::Client);
        assert!(group
            .validate("<test>")
            .into_result_failing_non_fatal()
            .is_ok());
        // Event should allow associations.
        group.r#type = GroupType::Event;
        group.span_kind = None;
        group.name = Some("event".to_owned());
        assert!(group
            .validate("<test>")
            .into_result_failing_non_fatal()
            .is_ok());
        // All other types should not allow associations
        group.r#type = GroupType::AttributeGroup;
        let result = group.validate("<test>").into_result_failing_non_fatal();
        assert_eq!(
            Err(InvalidGroup {
                path_or_url: "<test>".to_owned(),
                group_id: "test".to_owned(),
                error: "Group with entity_associations cannot have type: AttributeGroup".to_owned(),
            }),
            result
        );
    }
}
