// SPDX-License-Identifier: Apache-2.0

//! Type validation and required attribute checking advisor

use serde_json::{json, Value as JsonValue};
use std::{collections::HashSet, rc::Rc};
use weaver_checker::{FindingLevel, PolicyFinding};
use weaver_forge::v1::registry::ResolvedGroup;
use weaver_forge::v2::{
    attribute_group::AttributeGroupAttribute,
    entity::{Entity as V2Entity, EntityAssociation as V2EntityAssociation, EntityRef},
    event::EventAttribute,
    metric::MetricAttribute,
    span::{Span as V2Span, SpanAttribute},
};
use weaver_resolved_schema::v1::attribute::Attribute;
use weaver_semconv::convert::v2_span_kind_to_v1;
use weaver_semconv::v1::attribute::{
    AttributeType, BasicRequirementLevelSpec, PrimitiveOrArrayTypeSpec, RequirementLevel,
    TemplateTypeSpec,
};
use weaver_semconv::v2::attribute::{
    AttributeType as V2AttributeType, BasicRequirementLevelSpec as V2BasicRequirementLevelSpec,
    RequirementLevel as V2RequirementLevel,
};

use weaver_semconv::v1::entity_association::EntityAssociation;
use weaver_semconv::v2::span::TemplatePart;

use super::{emit_findings, Advisor, FindingBuilder};
use crate::{
    enum_name,
    live_checker::{key_extends_template, LiveChecker},
    otlp_logger::OtlpEmitter,
    sample_attribute::SampleAttribute,
    sample_metric::SampleInstrument,
    Error, FindingId, LiveCheckResult, MatchedSignalV2, Sample, SampleRef, VersionedAttribute,
    VersionedEntity, VersionedSignal, ACTUAL_VALUE_ADVICE_CONTEXT_KEY,
    ATTRIBUTE_KEY_ADVICE_CONTEXT_KEY, ATTRIBUTE_TYPE_ADVICE_CONTEXT_KEY,
    ENTITY_TYPE_ADVICE_CONTEXT_KEY, EXPECTED_VALUE_ADVICE_CONTEXT_KEY,
    INSTRUMENT_ADVICE_CONTEXT_KEY, SPAN_KIND_ADVICE_CONTEXT_KEY, UNIT_ADVICE_CONTEXT_KEY,
};

/// An advisor that checks if a sample has the correct type
pub struct TypeAdvisor;

/// The name a span should have, rendered from the first of its definition's
/// name templates whose attributes the sample all sets, and that template's
/// pattern.
///
/// An attribute counts when its value is a number, a bool or a non-empty
/// string other than `_OTHER`. Returns `None` when the definition has no
/// templates or none applies.
///
/// This runs on every matched span, so it allocates only the rendered name.
pub(crate) fn expected_span_name<'a>(
    span: &'a V2Span,
    attributes: &[SampleAttribute],
) -> Option<(String, &'a str)> {
    let template = span.name.templates.iter().find(|template| {
        template
            .attributes
            .iter()
            .all(|key| template_value(attributes, key).is_some())
    })?;
    let mut name = String::new();
    for part in &template.parts {
        match part {
            TemplatePart::Literal { value } => name.push_str(value),
            TemplatePart::Attribute { attribute } => match template_value(attributes, attribute)? {
                JsonValue::String(value) => name.push_str(value),
                value => name.push_str(&value.to_string()),
            },
        }
    }
    Some((name, template.pattern.as_str()))
}

/// The value of a sample attribute that can fill a name template placeholder.
fn template_value<'v>(attributes: &'v [SampleAttribute], key: &str) -> Option<&'v JsonValue> {
    let value = attributes
        .iter()
        .find(|attribute| attribute.name == key)?
        .value
        .as_ref()?;
    match value {
        JsonValue::String(text) if text.is_empty() || text == "_OTHER" => None,
        JsonValue::String(_) | JsonValue::Number(_) | JsonValue::Bool(_) => Some(value),
        _ => None,
    }
}

/// Trait to abstract over different attribute types for checking
pub(crate) trait CheckableAttribute {
    fn key(&self) -> &str;
    fn is_template(&self) -> bool;
    fn requirement_finding(&self, key: &str) -> (FindingId, FindingLevel, String);
}

impl CheckableAttribute for Attribute {
    fn key(&self) -> &str {
        &self.name
    }

    fn is_template(&self) -> bool {
        matches!(self.r#type, AttributeType::Template(_))
    }

    fn requirement_finding(&self, key: &str) -> (FindingId, FindingLevel, String) {
        match &self.requirement_level {
            RequirementLevel::Basic(BasicRequirementLevelSpec::Required) => (
                FindingId::RequiredAttributeNotPresent,
                FindingLevel::Violation,
                format!("Required attribute '{key}' is not present."),
            ),
            RequirementLevel::Basic(BasicRequirementLevelSpec::Recommended)
            | RequirementLevel::Recommended { .. } => (
                FindingId::RecommendedAttributeNotPresent,
                FindingLevel::Improvement,
                format!("Recommended attribute '{key}' is not present."),
            ),
            RequirementLevel::Basic(BasicRequirementLevelSpec::OptIn)
            | RequirementLevel::OptIn { .. } => (
                FindingId::OptInAttributeNotPresent,
                FindingLevel::Information,
                format!("Opt-in attribute '{key}' is not present."),
            ),
            RequirementLevel::ConditionallyRequired { .. } => (
                FindingId::ConditionallyRequiredAttributeNotPresent,
                FindingLevel::Information,
                format!("Conditionally required attribute '{key}' is not present."),
            ),
        }
    }
}

/// Whether a v2 attribute type is a template.
fn v2_is_template(attribute_type: &V2AttributeType) -> bool {
    matches!(attribute_type, V2AttributeType::Template(_))
}

/// The finding for a v2 attribute that a sample does not set.
fn v2_requirement_finding(
    requirement_level: &V2RequirementLevel,
    key: &str,
) -> (FindingId, FindingLevel, String) {
    match requirement_level {
        V2RequirementLevel::Basic(V2BasicRequirementLevelSpec::Required) => (
            FindingId::RequiredAttributeNotPresent,
            FindingLevel::Violation,
            format!("Required attribute '{key}' is not present."),
        ),
        V2RequirementLevel::Basic(V2BasicRequirementLevelSpec::Recommended)
        | V2RequirementLevel::Recommended { .. } => (
            FindingId::RecommendedAttributeNotPresent,
            FindingLevel::Improvement,
            format!("Recommended attribute '{key}' is not present."),
        ),
        V2RequirementLevel::Basic(V2BasicRequirementLevelSpec::OptIn)
        | V2RequirementLevel::OptIn { .. } => (
            FindingId::OptInAttributeNotPresent,
            FindingLevel::Information,
            format!("Opt-in attribute '{key}' is not present."),
        ),
        V2RequirementLevel::ConditionallyRequired { .. } => (
            FindingId::ConditionallyRequiredAttributeNotPresent,
            FindingLevel::Information,
            format!("Conditionally required attribute '{key}' is not present."),
        ),
    }
}

impl CheckableAttribute for MetricAttribute {
    fn key(&self) -> &str {
        &self.base.key
    }

    fn is_template(&self) -> bool {
        v2_is_template(&self.base.r#type)
    }

    fn requirement_finding(&self, key: &str) -> (FindingId, FindingLevel, String) {
        v2_requirement_finding(&self.requirement_level, key)
    }
}

impl CheckableAttribute for SpanAttribute {
    fn key(&self) -> &str {
        &self.base.key
    }

    fn is_template(&self) -> bool {
        v2_is_template(&self.base.r#type)
    }

    fn requirement_finding(&self, key: &str) -> (FindingId, FindingLevel, String) {
        v2_requirement_finding(&self.requirement_level, key)
    }
}

impl CheckableAttribute for EventAttribute {
    fn key(&self) -> &str {
        &self.base.key
    }

    fn is_template(&self) -> bool {
        v2_is_template(&self.base.r#type)
    }

    fn requirement_finding(&self, key: &str) -> (FindingId, FindingLevel, String) {
        v2_requirement_finding(&self.requirement_level, key)
    }
}

impl CheckableAttribute for AttributeGroupAttribute {
    fn key(&self) -> &str {
        &self.base.key
    }

    fn is_template(&self) -> bool {
        v2_is_template(&self.base.r#type)
    }

    fn requirement_finding(&self, key: &str) -> (FindingId, FindingLevel, String) {
        v2_requirement_finding(&self.requirement_level, key)
    }
}

/// An entity definition borrowed from the registry that holds it.
///
/// A v1 definition is a group, and a v2 definition is an entity. Neither is
/// cloned: a definition is read once per sample.
pub(crate) enum EntityDef<'a> {
    /// A v1 entity group.
    V1(&'a ResolvedGroup),
    /// A v2 entity.
    V2(&'a V2Entity),
}

impl<'a> From<&'a VersionedEntity> for EntityDef<'a> {
    fn from(entity: &'a VersionedEntity) -> Self {
        match entity {
            VersionedEntity::V1(group) => EntityDef::V1(group),
            VersionedEntity::V2(entity) => EntityDef::V2(entity),
        }
    }
}

/// Checks resource attributes against an entity definition's requirements.
///
/// Findings use entity-specific `FindingId` variants and include `entity_type` in context.
pub(crate) fn check_entity_resource_attributes(
    entity: EntityDef<'_>,
    resource_attributes: &[SampleAttribute],
    parent_signal: &Sample,
) -> Vec<PolicyFinding> {
    let attribute_set: HashSet<_> = resource_attributes
        .iter()
        .map(|a| a.name.as_str())
        .collect();

    let mut advice_list = Vec::new();

    let check_attr_v1 = |key: &str,
                         requirement_level: &RequirementLevel,
                         entity_type: &str,
                         advice_list: &mut Vec<PolicyFinding>| {
        if attribute_set.contains(key) {
            return;
        }
        let (finding_id, advice_level, message) = match requirement_level {
            RequirementLevel::Basic(BasicRequirementLevelSpec::Required) => (
                FindingId::EntityRequiredAttributeNotPresent,
                FindingLevel::Violation,
                format!("Required attribute '{key}' for entity '{entity_type}' is not present in the resource."),
            ),
            RequirementLevel::Basic(BasicRequirementLevelSpec::Recommended)
            | RequirementLevel::Recommended { .. } => (
                FindingId::EntityRecommendedAttributeNotPresent,
                FindingLevel::Improvement,
                format!("Recommended attribute '{key}' for entity '{entity_type}' is not present in the resource."),
            ),
            RequirementLevel::Basic(BasicRequirementLevelSpec::OptIn)
            | RequirementLevel::OptIn { .. } => (
                FindingId::EntityOptInAttributeNotPresent,
                FindingLevel::Information,
                format!("Opt-in attribute '{key}' for entity '{entity_type}' is not present in the resource."),
            ),
            RequirementLevel::ConditionallyRequired { .. } => (
                FindingId::EntityConditionallyRequiredAttributeNotPresent,
                FindingLevel::Information,
                format!("Conditionally required attribute '{key}' for entity '{entity_type}' is not present in the resource."),
            ),
        };
        advice_list.push(PolicyFinding {
            id: finding_id.into(),
            context: Some(json!({
                ATTRIBUTE_KEY_ADVICE_CONTEXT_KEY: key,
                ENTITY_TYPE_ADVICE_CONTEXT_KEY: entity_type,
            })),
            message,
            level: advice_level,
            signal_type: parent_signal.signal_type(),
            signal_name: parent_signal.signal_name(),
        });
    };

    let check_attr_v2 = |key: &str,
                         requirement_level: &weaver_semconv::v2::attribute::RequirementLevel,
                         entity_type: &str,
                         advice_list: &mut Vec<PolicyFinding>| {
        if attribute_set.contains(key) {
            return;
        }
        let (finding_id, advice_level, message) = match requirement_level {
            weaver_semconv::v2::attribute::RequirementLevel::Basic(
                weaver_semconv::v2::attribute::BasicRequirementLevelSpec::Required,
            ) => (
                FindingId::EntityRequiredAttributeNotPresent,
                FindingLevel::Violation,
                format!("Required attribute '{key}' for entity '{entity_type}' is not present in the resource."),
            ),
            weaver_semconv::v2::attribute::RequirementLevel::Basic(
                weaver_semconv::v2::attribute::BasicRequirementLevelSpec::Recommended,
            )
            | weaver_semconv::v2::attribute::RequirementLevel::Recommended { .. } => (
                FindingId::EntityRecommendedAttributeNotPresent,
                FindingLevel::Improvement,
                format!("Recommended attribute '{key}' for entity '{entity_type}' is not present in the resource."),
            ),
            weaver_semconv::v2::attribute::RequirementLevel::Basic(
                weaver_semconv::v2::attribute::BasicRequirementLevelSpec::OptIn,
            )
            | weaver_semconv::v2::attribute::RequirementLevel::OptIn { .. } => (
                FindingId::EntityOptInAttributeNotPresent,
                FindingLevel::Information,
                format!("Opt-in attribute '{key}' for entity '{entity_type}' is not present in the resource."),
            ),
            weaver_semconv::v2::attribute::RequirementLevel::ConditionallyRequired { .. } => (
                FindingId::EntityConditionallyRequiredAttributeNotPresent,
                FindingLevel::Information,
                format!("Conditionally required attribute '{key}' for entity '{entity_type}' is not present in the resource."),
            ),
        };
        advice_list.push(PolicyFinding {
            id: finding_id.into(),
            context: Some(json!({
                ATTRIBUTE_KEY_ADVICE_CONTEXT_KEY: key,
                ENTITY_TYPE_ADVICE_CONTEXT_KEY: entity_type,
            })),
            message,
            level: advice_level,
            signal_type: parent_signal.signal_type(),
            signal_name: parent_signal.signal_name(),
        });
    };

    match entity {
        EntityDef::V1(group) => {
            let entity_type = group.name.as_deref().unwrap_or("");
            for attr in &group.attributes {
                check_attr_v1(
                    &attr.name,
                    &attr.requirement_level,
                    entity_type,
                    &mut advice_list,
                );
            }
        }
        EntityDef::V2(entity) => {
            let entity_type = entity.r#type.to_string();
            let required = weaver_semconv::v2::attribute::RequirementLevel::Basic(
                weaver_semconv::v2::attribute::BasicRequirementLevelSpec::Required,
            );
            for attr in &entity.identity {
                check_attr_v2(&attr.key, &required, &entity_type, &mut advice_list);
            }
            for attr in &entity.description {
                check_attr_v2(
                    &attr.base.key,
                    &attr.requirement_level,
                    &entity_type,
                    &mut advice_list,
                );
            }
        }
    }

    advice_list
}

/// One node of an entity association expression: a leaf that names an entity,
/// or the children of a combinator.
pub(crate) enum AssocNode<'a, A> {
    Ref(EntityKey<'a>),
    OneOf(&'a [A]),
    AllOf(&'a [A]),
}

/// What an association leaf names.
///
/// A v1 leaf holds a name, which is all the v1 registry has. A v2 leaf holds a
/// reference, which also says which registry defines the entity.
#[derive(Clone, Copy)]
pub(crate) enum EntityKey<'a> {
    /// A name, resolved against the registry under check.
    Name(&'a str),
    /// A reference, resolved against the registry it names.
    Ref(&'a EntityRef),
}

impl<'a> EntityKey<'a> {
    /// The entity type, or refinement id, that this leaf names.
    fn entity_type(self) -> &'a str {
        match self {
            EntityKey::Name(name) => name,
            EntityKey::Ref(entity_ref) => &entity_ref.r#type,
        }
    }

    /// The definition, read from wherever this leaf points.
    fn lookup<'c>(self, live_checker: &'c LiveChecker) -> Option<EntityDef<'c>> {
        match self {
            EntityKey::Name(name) => live_checker.find_entity(name).map(EntityDef::from),
            EntityKey::Ref(entity_ref) => live_checker.lookup_entity(entity_ref).map(EntityDef::V2),
        }
    }
}

/// An association expression the live checker can walk.
///
/// A v1 group holds the authored shape, where a leaf is a name. A v2 signal
/// holds a reference, which names the registry that defines the entity as well.
/// The walk is the same either way, so it is written once.
pub(crate) trait AssocExpr: Sized {
    /// The parts of this node.
    fn node(&self) -> AssocNode<'_, Self>;
}

impl AssocExpr for EntityAssociation {
    fn node(&self) -> AssocNode<'_, Self> {
        match self {
            EntityAssociation::Ref(name) => AssocNode::Ref(EntityKey::Name(name)),
            EntityAssociation::OneOf { one_of } => AssocNode::OneOf(one_of),
            EntityAssociation::AllOf { all_of } => AssocNode::AllOf(all_of),
        }
    }
}

impl AssocExpr for V2EntityAssociation {
    fn node(&self) -> AssocNode<'_, Self> {
        match self {
            V2EntityAssociation::Ref(entity_ref) => AssocNode::Ref(EntityKey::Ref(entity_ref)),
            V2EntityAssociation::OneOf { one_of } => AssocNode::OneOf(one_of),
            V2EntityAssociation::AllOf { all_of } => AssocNode::AllOf(all_of),
        }
    }
}

/// Every entity named anywhere in these expressions, in the order they appear.
fn referenced_entities<A: AssocExpr>(associations: &[A]) -> Vec<&str> {
    let mut names = Vec::new();
    let mut stack: Vec<&A> = associations.iter().rev().collect();
    while let Some(node) = stack.pop() {
        match node.node() {
            AssocNode::Ref(key) => names.push(key.entity_type()),
            AssocNode::OneOf(children) | AssocNode::AllOf(children) => {
                stack.extend(children.iter().rev());
            }
        }
    }
    names
}

/// The outcome of evaluating an entity association expression against the resource.
struct AssocEval {
    /// Whether the expression is satisfied (all required attributes of the chosen path present).
    satisfied: bool,
    /// Findings to surface to the user for the chosen path.
    findings: Vec<PolicyFinding>,
}

/// Evaluates a signal's entity associations against the resource and returns the findings to emit.
///
/// The top-level list is an implicit `one_of`: the telemetry must satisfy at least one entry.
/// `one_of`/`all_of` combinators may be nested arbitrarily.
pub(crate) fn check_entity_associations<A: AssocExpr>(
    associations: &[A],
    live_checker: &LiveChecker,
    resource_attributes: &[SampleAttribute],
    parent_signal: &Sample,
) -> Vec<PolicyFinding> {
    match associations {
        [] => Vec::new(),
        // A single top-level entry is evaluated directly so a lone `all_of` keeps its detailed
        // per-attribute findings instead of being collapsed into an aggregate.
        [single] => {
            evaluate_association(single, live_checker, resource_attributes, parent_signal).findings
        }
        // Multiple top-level entries combine as an implicit `one_of`.
        many => evaluate_one_of(many, live_checker, resource_attributes, parent_signal).findings,
    }
}

/// Adds the findings a signal's `entity_associations` raise against the resource.
pub(crate) fn add_entity_association_findings(
    signal: Option<&VersionedSignal>,
    sample_ref: &SampleRef<'_>,
    result: &mut LiveCheckResult,
    live_checker: &LiveChecker,
    parent_signal: &Sample,
) {
    let resource_attributes: &[SampleAttribute] = parent_signal
        .resource()
        .map(|resource| resource.attributes.as_slice())
        .unwrap_or(&[]);
    // A v1 group and a v2 signal store the same expression in different shapes.
    let findings = match signal {
        Some(VersionedSignal::Group(group)) => check_entity_associations(
            &group.entity_associations,
            live_checker,
            resource_attributes,
            parent_signal,
        ),
        Some(VersionedSignal::V2(MatchedSignalV2::Span(span))) => check_entity_associations(
            &span.entity_associations,
            live_checker,
            resource_attributes,
            parent_signal,
        ),
        Some(VersionedSignal::V2(MatchedSignalV2::Metric(metric))) => check_entity_associations(
            &metric.entity_associations,
            live_checker,
            resource_attributes,
            parent_signal,
        ),
        Some(VersionedSignal::V2(MatchedSignalV2::Event(event))) => check_entity_associations(
            &event.entity_associations,
            live_checker,
            resource_attributes,
            parent_signal,
        ),
        None => Vec::new(),
    };
    if findings.is_empty() {
        return;
    }
    emit_findings(
        &findings,
        sample_ref,
        live_checker.otlp_emitter.as_deref(),
        parent_signal,
    );
    result.add_advice_list(findings, live_checker.finding_modifier.as_ref(), sample_ref);
}

/// Recursively evaluates a single entity association expression.
fn evaluate_association<A: AssocExpr>(
    assoc: &A,
    live_checker: &LiveChecker,
    resource_attributes: &[SampleAttribute],
    parent_signal: &Sample,
) -> AssocEval {
    match assoc.node() {
        AssocNode::Ref(key) => match key.lookup(live_checker) {
            Some(entity) => {
                let findings =
                    check_entity_resource_attributes(entity, resource_attributes, parent_signal);
                // Satisfied when no required (Violation-level) attribute is missing. Any
                // remaining recommended/opt-in/conditional findings are surfaced as improvements.
                let satisfied = !findings.iter().any(|f| f.level == FindingLevel::Violation);
                AssocEval {
                    satisfied,
                    findings,
                }
            }
            // Unknown entity references are skipped (treated as neutral) to avoid spurious
            // violations for entities that are not present in the registry.
            None => AssocEval {
                satisfied: true,
                findings: Vec::new(),
            },
        },
        AssocNode::OneOf(children) => {
            evaluate_one_of(children, live_checker, resource_attributes, parent_signal)
        }
        AssocNode::AllOf(children) => {
            evaluate_all_of(children, live_checker, resource_attributes, parent_signal)
        }
    }
}

/// Evaluates an `all_of` group: every child must be satisfied; all child findings are surfaced.
fn evaluate_all_of<A: AssocExpr>(
    children: &[A],
    live_checker: &LiveChecker,
    resource_attributes: &[SampleAttribute],
    parent_signal: &Sample,
) -> AssocEval {
    let mut satisfied = true;
    let mut findings = Vec::new();
    for child in children {
        let eval = evaluate_association(child, live_checker, resource_attributes, parent_signal);
        satisfied &= eval.satisfied;
        findings.extend(eval.findings);
    }
    AssocEval {
        satisfied,
        findings,
    }
}

/// Evaluates a `one_of` group: at least one child must be satisfied. When satisfied, only the
/// satisfied branches' improvement findings are surfaced; when none are satisfied, a single
/// aggregate finding naming the candidate entities is emitted.
fn evaluate_one_of<A: AssocExpr>(
    children: &[A],
    live_checker: &LiveChecker,
    resource_attributes: &[SampleAttribute],
    parent_signal: &Sample,
) -> AssocEval {
    let mut any_satisfied = false;
    let mut findings = Vec::new();
    for child in children {
        let eval = evaluate_association(child, live_checker, resource_attributes, parent_signal);
        if eval.satisfied {
            any_satisfied = true;
            findings.extend(eval.findings);
        }
    }
    if any_satisfied {
        AssocEval {
            satisfied: true,
            findings,
        }
    } else {
        AssocEval {
            satisfied: false,
            findings: vec![entity_association_not_satisfied(children, parent_signal)],
        }
    }
}

/// Builds the aggregate finding emitted when no branch of a `one_of` group is satisfied.
fn entity_association_not_satisfied<A: AssocExpr>(
    children: &[A],
    parent_signal: &Sample,
) -> PolicyFinding {
    // Collect the candidate entity names, de-duplicated while preserving order.
    let mut seen = HashSet::new();
    let entities: Vec<&str> = referenced_entities(children)
        .into_iter()
        .filter(|name| seen.insert(*name))
        .collect();
    let message = format!(
        "None of the associated entities [{}] were satisfied by the resource.",
        entities.join(", ")
    );
    PolicyFinding {
        id: FindingId::EntityAssociationNotSatisfied.into(),
        context: Some(json!({
            ENTITY_TYPE_ADVICE_CONTEXT_KEY: entities,
        })),
        message,
        level: FindingLevel::Violation,
        signal_type: parent_signal.signal_type(),
        signal_name: parent_signal.signal_name(),
    }
}

/// Checks if attributes from a resolved group are present in a list of sample attributes
///
/// Returns a list of advice for the attributes based on their RequirementLevel.
///
/// If an attribute is not present in the sample:
///
/// | RequirementLevel       | Live-check advice level |
/// |------------------------|-------------------------|
/// | Required               | Violation               |
/// | Recommended            | Improvement             |
/// | Opt-In                 | Information             |
/// | Conditionally Required | Information             |
pub(crate) fn check_attributes<'a, T: CheckableAttribute + 'a>(
    semconv_attributes: impl IntoIterator<Item = &'a T>,
    sample_attributes: &[SampleAttribute],
    sample: &Sample,
) -> Vec<PolicyFinding> {
    // Create a HashSet of attribute names for O(1) lookups
    let attribute_set: HashSet<_> = sample_attributes
        .iter()
        .map(|attr| attr.name.as_str())
        .collect();

    let mut advice_list = Vec::new();
    for semconv_attribute in semconv_attributes {
        let key = semconv_attribute.key();
        let is_template = semconv_attribute.is_template();

        // For template attributes, check if any sample attribute extends the template
        // For non-template attributes, check for exact match
        let is_present = if is_template {
            sample_attributes
                .iter()
                .any(|attr| key_extends_template(&attr.name, key))
        } else {
            attribute_set.contains(key)
        };

        if !is_present {
            let (finding_id, advice_level, message) = semconv_attribute.requirement_finding(key);
            advice_list.push(PolicyFinding {
                id: finding_id.into(),
                context: Some(json!({
                    ATTRIBUTE_KEY_ADVICE_CONTEXT_KEY: key.to_owned()
                })),
                message,
                level: advice_level,
                signal_type: sample.signal_type(),
                signal_name: sample.signal_name(),
            });
        }
    }
    advice_list
}

impl Advisor for TypeAdvisor {
    fn advise(
        &mut self,
        sample: SampleRef<'_>,
        parent_signal: &Sample,
        registry_attribute: Option<Rc<VersionedAttribute>>,
        registry_group: Option<Rc<VersionedSignal>>,
        otlp_emitter: Option<Rc<OtlpEmitter>>,
    ) -> Result<Vec<PolicyFinding>, Error> {
        match sample {
            SampleRef::Attribute(sample_attribute) => {
                // Only provide advice if the attribute is a match and the type is present
                match (registry_attribute, sample_attribute.r#type.as_ref()) {
                    (Some(semconv_attribute), Some(attribute_type)) => {
                        let semconv_type = semconv_attribute.r#type();
                        let semconv_attribute_type = match semconv_type.as_ref() {
                            AttributeType::PrimitiveOrArray(primitive_or_array_type_spec) => {
                                primitive_or_array_type_spec
                            }
                            AttributeType::Template(template_type_spec) => match template_type_spec
                            {
                                TemplateTypeSpec::Boolean => &PrimitiveOrArrayTypeSpec::Boolean,
                                TemplateTypeSpec::Int => &PrimitiveOrArrayTypeSpec::Int,
                                TemplateTypeSpec::Double => &PrimitiveOrArrayTypeSpec::Double,
                                TemplateTypeSpec::String => &PrimitiveOrArrayTypeSpec::String,
                                TemplateTypeSpec::Any => &PrimitiveOrArrayTypeSpec::Any,
                                TemplateTypeSpec::Strings => &PrimitiveOrArrayTypeSpec::Strings,
                                TemplateTypeSpec::Ints => &PrimitiveOrArrayTypeSpec::Ints,
                                TemplateTypeSpec::Doubles => &PrimitiveOrArrayTypeSpec::Doubles,
                                TemplateTypeSpec::Booleans => &PrimitiveOrArrayTypeSpec::Booleans,
                            },
                            AttributeType::Enum { .. } => {
                                // Special case: Enum variants can be either string or int
                                if attribute_type != &PrimitiveOrArrayTypeSpec::String
                                    && attribute_type != &PrimitiveOrArrayTypeSpec::Int
                                {
                                    let name = &sample_attribute.name;
                                    let finding = FindingBuilder::new(FindingId::TypeMismatch)
                                        .context(json!({
                                            ATTRIBUTE_KEY_ADVICE_CONTEXT_KEY: name,
                                            ATTRIBUTE_TYPE_ADVICE_CONTEXT_KEY: attribute_type,
                                        }))
                                        .message(format!(
                                            "Enum attribute '{}' has type '{}'. Enum value type should be 'string' or 'int'.",
                                            name, attribute_type
                                        ))
                                        .level(FindingLevel::Violation)
                                        .signal(parent_signal)
                                        .build_and_emit(&sample, otlp_emitter.as_deref(), parent_signal);

                                    return Ok(vec![finding]);
                                } else {
                                    return Ok(Vec::new());
                                }
                            }
                        };

                        if !attribute_type.is_compatible(semconv_attribute_type) {
                            let name = &sample_attribute.name;
                            let finding = FindingBuilder::new(FindingId::TypeMismatch)
                                .context(json!({
                                    ATTRIBUTE_KEY_ADVICE_CONTEXT_KEY: name,
                                    ATTRIBUTE_TYPE_ADVICE_CONTEXT_KEY: attribute_type,
                                    EXPECTED_VALUE_ADVICE_CONTEXT_KEY: semconv_attribute_type,
                                }))
                                .message(format!(
                                    "Attribute '{}' has type '{}'. Type should be '{}'.",
                                    name, attribute_type, semconv_attribute_type
                                ))
                                .level(FindingLevel::Violation)
                                .signal(parent_signal)
                                .build_and_emit(&sample, otlp_emitter.as_deref(), parent_signal);

                            Ok(vec![finding])
                        } else {
                            Ok(Vec::new())
                        }
                    }
                    _ => Ok(Vec::new()),
                }
            }
            SampleRef::Metric(sample_metric) => {
                // Check the instrument and unit of the metric
                let mut advice_list = Vec::new();

                if let Some(semconv_metric) = registry_group {
                    match &sample_metric.instrument {
                        SampleInstrument::Unsupported(name) => {
                            let finding = FindingBuilder::new(FindingId::UnexpectedInstrument)
                                .context(json!({
                                    INSTRUMENT_ADVICE_CONTEXT_KEY: name,
                                }))
                                .message(format!("Instrument '{name}' is not supported"))
                                .level(FindingLevel::Violation)
                                .signal(parent_signal)
                                .build_and_emit(&sample, otlp_emitter.as_deref(), parent_signal);

                            advice_list.push(finding);
                        }
                        SampleInstrument::Supported(sample_instrument) => {
                            if let Some(semconv_instrument) = semconv_metric.instrument() {
                                if semconv_instrument != *sample_instrument {
                                    let finding = FindingBuilder::new(FindingId::UnexpectedInstrument)
                                        .context(json!({
                                            INSTRUMENT_ADVICE_CONTEXT_KEY: sample_instrument,
                                            EXPECTED_VALUE_ADVICE_CONTEXT_KEY: semconv_instrument,
                                        }))
                                        .message(format!(
                                            "Instrument should be '{semconv_instrument}', but found '{sample_instrument}'."
                                        ))
                                        .level(FindingLevel::Violation)
                                        .signal(parent_signal)
                                        .build_and_emit(&sample, otlp_emitter.as_deref(), parent_signal);

                                    advice_list.push(finding);
                                }
                            }
                        }
                    }

                    if let Some(semconv_unit) = semconv_metric.unit() {
                        if semconv_unit != &sample_metric.unit {
                            let unit = &sample_metric.unit;
                            let finding = FindingBuilder::new(FindingId::UnitMismatch)
                                .context(json!({
                                    UNIT_ADVICE_CONTEXT_KEY: unit,
                                    EXPECTED_VALUE_ADVICE_CONTEXT_KEY: semconv_unit,
                                }))
                                .message(format!(
                                    "Unit should be '{semconv_unit}', but found '{unit}'."
                                ))
                                .level(FindingLevel::Violation)
                                .signal(parent_signal)
                                .build_and_emit(&sample, otlp_emitter.as_deref(), parent_signal);

                            advice_list.push(finding);
                        }
                    }
                }
                Ok(advice_list)
            }
            SampleRef::NumberDataPoint(sample_number_data_point) => {
                if let Some(semconv_metric) = registry_group {
                    let advice_list = match &*semconv_metric {
                        VersionedSignal::Group(group) => check_attributes(
                            &group.attributes,
                            &sample_number_data_point.attributes,
                            parent_signal,
                        ),
                        VersionedSignal::V2(MatchedSignalV2::Metric(metric)) => check_attributes(
                            &metric.attributes,
                            &sample_number_data_point.attributes,
                            parent_signal,
                        ),
                        VersionedSignal::V2(MatchedSignalV2::Span(_span)) => vec![],
                        VersionedSignal::V2(MatchedSignalV2::Event(_event)) => vec![],
                    };

                    // Emit each finding if emitter available
                    emit_findings(
                        &advice_list,
                        &sample,
                        otlp_emitter.as_deref(),
                        parent_signal,
                    );

                    Ok(advice_list)
                } else {
                    Ok(Vec::new())
                }
            }
            SampleRef::HistogramDataPoint(sample_histogram_data_point) => {
                if let Some(semconv_metric) = registry_group {
                    let advice_list = match &*semconv_metric {
                        VersionedSignal::Group(group) => check_attributes(
                            &group.attributes,
                            &sample_histogram_data_point.attributes,
                            parent_signal,
                        ),
                        VersionedSignal::V2(MatchedSignalV2::Metric(metric)) => check_attributes(
                            &metric.attributes,
                            &sample_histogram_data_point.attributes,
                            parent_signal,
                        ),
                        VersionedSignal::V2(MatchedSignalV2::Span(_span)) => vec![],
                        VersionedSignal::V2(MatchedSignalV2::Event(_event)) => vec![],
                    };

                    // Emit each finding if emitter available
                    emit_findings(
                        &advice_list,
                        &sample,
                        otlp_emitter.as_deref(),
                        parent_signal,
                    );

                    Ok(advice_list)
                } else {
                    Ok(Vec::new())
                }
            }
            SampleRef::Span(sample_span) => {
                let Some(semconv_span) = registry_group else {
                    return Ok(Vec::new());
                };
                let VersionedSignal::V2(MatchedSignalV2::Span(span)) = &*semconv_span else {
                    return Ok(Vec::new());
                };
                let mut advice_list =
                    check_attributes(&span.attributes, &sample_span.attributes, parent_signal);
                if sample_span.kind != v2_span_kind_to_v1(span.kind) {
                    advice_list.push(PolicyFinding {
                        id: FindingId::KindMismatch.into(),
                        context: Some(json!({
                            SPAN_KIND_ADVICE_CONTEXT_KEY: sample_span.kind,
                            EXPECTED_VALUE_ADVICE_CONTEXT_KEY: span.kind,
                        })),
                        message: format!(
                            "Span kind '{}' does not match the registry kind '{}'.",
                            enum_name(&sample_span.kind),
                            enum_name(&span.kind)
                        ),
                        level: FindingLevel::Violation,
                        signal_type: parent_signal.signal_type(),
                        signal_name: parent_signal.signal_name(),
                    });
                }
                if let Some((expected, template)) =
                    expected_span_name(span, &sample_span.attributes)
                {
                    if expected != sample_span.name {
                        advice_list.push(PolicyFinding {
                            id: FindingId::SpanNameMismatch.into(),
                            context: Some(json!({
                                EXPECTED_VALUE_ADVICE_CONTEXT_KEY: expected,
                                ACTUAL_VALUE_ADVICE_CONTEXT_KEY: sample_span.name,
                            })),
                            message: format!(
                                "Span name '{}' does not match '{expected}', rendered from the name template '{template}'.",
                                sample_span.name
                            ),
                            level: FindingLevel::Violation,
                            signal_type: parent_signal.signal_type(),
                            signal_name: parent_signal.signal_name(),
                        });
                    }
                }
                emit_findings(
                    &advice_list,
                    &sample,
                    otlp_emitter.as_deref(),
                    parent_signal,
                );
                Ok(advice_list)
            }
            SampleRef::Log(sample_log) => {
                if let Some(semconv_event) = registry_group {
                    let advice_list = match &*semconv_event {
                        VersionedSignal::Group(group) => check_attributes(
                            &group.attributes,
                            &sample_log.attributes,
                            parent_signal,
                        ),
                        VersionedSignal::V2(MatchedSignalV2::Event(event)) => check_attributes(
                            &event.attributes,
                            &sample_log.attributes,
                            parent_signal,
                        ),
                        VersionedSignal::V2(MatchedSignalV2::Span(_span)) => vec![],
                        VersionedSignal::V2(MatchedSignalV2::Metric(_metric)) => vec![],
                    };

                    // Emit each finding if emitter available
                    emit_findings(
                        &advice_list,
                        &sample,
                        otlp_emitter.as_deref(),
                        parent_signal,
                    );

                    Ok(advice_list)
                } else {
                    Ok(Vec::new())
                }
            }
            _ => Ok(Vec::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::sample_attribute::SampleAttribute;
    use crate::sample_metric::{SampleInstrument, SampleMetric};
    use weaver_checker::FindingLevel;
    use weaver_resolved_schema::v1::attribute::Attribute;
    use weaver_semconv::v1::attribute::{
        AttributeType::PrimitiveOrArray, BasicRequirementLevelSpec, PrimitiveOrArrayTypeSpec,
        RequirementLevel,
    };

    fn create_test_attribute(name: &str, requirement_level: RequirementLevel) -> Attribute {
        Attribute {
            name: name.to_owned(),
            requirement_level,
            r#type: PrimitiveOrArray(PrimitiveOrArrayTypeSpec::String),
            brief: "test attribute".to_owned(),
            examples: None,
            tag: None,
            stability: None,
            deprecated: None,
            sampling_relevant: None,
            note: "".to_owned(),
            prefix: false,
            annotations: None,
            role: None,
            tags: None,
            value: None,
        }
    }

    fn create_sample_attribute(name: &str) -> SampleAttribute {
        SampleAttribute {
            name: name.to_owned(),
            value: None,
            r#type: None,
            live_check_result: None,
        }
    }

    #[test]
    fn test_check_attributes_all_requirement_levels() {
        let semconv_attributes = vec![
            create_test_attribute(
                "required_attr",
                RequirementLevel::Basic(BasicRequirementLevelSpec::Required),
            ),
            create_test_attribute(
                "recommended_basic",
                RequirementLevel::Basic(BasicRequirementLevelSpec::Recommended),
            ),
            create_test_attribute(
                "recommended_text",
                RequirementLevel::Recommended {
                    text: "This is recommended".to_owned(),
                },
            ),
            create_test_attribute(
                "opt_in_basic",
                RequirementLevel::Basic(BasicRequirementLevelSpec::OptIn),
            ),
            create_test_attribute(
                "opt_in_text",
                RequirementLevel::OptIn {
                    text: "This is opt-in".to_owned(),
                },
            ),
            create_test_attribute(
                "conditional",
                RequirementLevel::ConditionallyRequired {
                    text: "Required when X".to_owned(),
                },
            ),
        ];

        // Provide no attributes
        let sample_attributes = vec![];

        // Use a dummy Sample for signal_type and signal_name
        let sample = Sample::Metric(SampleMetric {
            name: "test_metric".to_owned(),
            unit: "".to_owned(),
            data_points: None,
            instrument: SampleInstrument::Supported(
                weaver_semconv::v1::group::InstrumentSpec::Counter,
            ),
            instrumentation_scope: None,
            live_check_result: None,
            resource: None,
        });

        let advice = check_attributes(&semconv_attributes, &sample_attributes, &sample);
        assert_eq!(advice.len(), 6);

        // Verify each advice type and level
        let advice_map: HashMap<_, _> = advice.iter().map(|a| (a.id.clone(), a.level)).collect();

        assert_eq!(
            advice_map.get("recommended_attribute_not_present"),
            Some(&FindingLevel::Improvement)
        );
        assert_eq!(
            advice_map.get("opt_in_attribute_not_present"),
            Some(&FindingLevel::Information)
        );
        assert_eq!(
            advice_map.get("conditionally_required_attribute_not_present"),
            Some(&FindingLevel::Information)
        );
        assert_eq!(
            advice_map.get("required_attribute_not_present"),
            Some(&FindingLevel::Violation)
        );

        // Count advice levels
        let violations = advice
            .iter()
            .filter(|a| a.level == FindingLevel::Violation)
            .count();
        let improvements = advice
            .iter()
            .filter(|a| a.level == FindingLevel::Improvement)
            .count();
        let information = advice
            .iter()
            .filter(|a| a.level == FindingLevel::Information)
            .count();

        assert_eq!(violations, 1);
        assert_eq!(improvements, 2);
        assert_eq!(information, 3);
    }

    #[test]
    fn test_check_attributes_no_missing_attributes() {
        let semconv_attributes = vec![
            create_test_attribute(
                "attr1",
                RequirementLevel::Basic(BasicRequirementLevelSpec::Required),
            ),
            create_test_attribute(
                "attr2",
                RequirementLevel::Basic(BasicRequirementLevelSpec::Recommended),
            ),
        ];
        let sample_attributes = vec![
            create_sample_attribute("attr1"),
            create_sample_attribute("attr2"),
        ];

        // Use a dummy Sample for signal_type and signal_name
        let sample = Sample::Metric(SampleMetric {
            name: "test_metric".to_owned(),
            unit: "".to_owned(),
            data_points: None,
            instrument: SampleInstrument::Supported(
                weaver_semconv::v1::group::InstrumentSpec::Counter,
            ),
            instrumentation_scope: None,
            live_check_result: None,
            resource: None,
        });
        let advice = check_attributes(&semconv_attributes, &sample_attributes, &sample);
        assert!(advice.is_empty());
    }

    #[test]
    fn test_check_attributes_template_type() {
        use weaver_semconv::v1::attribute::{AttributeType, TemplateTypeSpec};

        // Create a template attribute like "weaver.finding.context"
        let template_attribute = Attribute {
            name: "weaver.finding.context".to_owned(),
            requirement_level: RequirementLevel::Basic(BasicRequirementLevelSpec::Recommended),
            r#type: AttributeType::Template(TemplateTypeSpec::Any),
            brief: "Template attribute for context".to_owned(),
            examples: None,
            tag: None,
            stability: None,
            deprecated: None,
            sampling_relevant: None,
            note: "".to_owned(),
            prefix: false,
            annotations: None,
            role: None,
            tags: None,
            value: None,
        };

        let semconv_attributes = vec![template_attribute];

        // Test 1: Template attribute with matching prefix - should NOT generate advice
        let sample_attributes_with_match = vec![
            create_sample_attribute("weaver.finding.context.foo"),
            create_sample_attribute("weaver.finding.context.bar"),
        ];

        let sample = Sample::Metric(SampleMetric {
            name: "test_metric".to_owned(),
            unit: "".to_owned(),
            data_points: None,
            instrument: SampleInstrument::Supported(
                weaver_semconv::v1::group::InstrumentSpec::Counter,
            ),
            instrumentation_scope: None,
            live_check_result: None,
            resource: None,
        });

        let advice = check_attributes(&semconv_attributes, &sample_attributes_with_match, &sample);
        assert!(
            advice.is_empty(),
            "Expected no advice when template attribute has matching prefixed attributes"
        );

        // Test 2: Template attribute without matching prefix - SHOULD generate advice
        let sample_attributes_without_match = vec![
            create_sample_attribute("other.attribute"),
            create_sample_attribute("another.attribute"),
        ];

        let advice = check_attributes(
            &semconv_attributes,
            &sample_attributes_without_match,
            &sample,
        );
        assert_eq!(
            advice.len(),
            1,
            "Expected advice when template attribute has no matching prefixed attributes"
        );
        assert_eq!(advice[0].id, "recommended_attribute_not_present");
        assert_eq!(advice[0].level, FindingLevel::Improvement);

        // Test 3: Mix of template and non-template attributes
        let regular_attribute = create_test_attribute(
            "regular.attr",
            RequirementLevel::Basic(BasicRequirementLevelSpec::Required),
        );
        let mixed_semconv_attributes = vec![
            Attribute {
                name: "template.attr".to_owned(),
                requirement_level: RequirementLevel::Basic(BasicRequirementLevelSpec::Required),
                r#type: AttributeType::Template(TemplateTypeSpec::String),
                brief: "Template attribute".to_owned(),
                examples: None,
                tag: None,
                stability: None,
                deprecated: None,
                sampling_relevant: None,
                note: "".to_owned(),
                prefix: false,
                annotations: None,
                role: None,
                tags: None,
                value: None,
            },
            regular_attribute,
        ];

        let mixed_sample_attributes = vec![
            create_sample_attribute("template.attr.key1"), // Matches template
            create_sample_attribute("regular.attr"),       // Matches regular
        ];

        let advice = check_attributes(&mixed_semconv_attributes, &mixed_sample_attributes, &sample);
        assert!(
            advice.is_empty(),
            "Expected no advice when both template and regular attributes are present"
        );
    }

    #[test]
    fn test_check_attributes_template_needs_the_namespace_separator() {
        use weaver_semconv::v1::attribute::{AttributeType, TemplateTypeSpec};

        let semconv_attributes = vec![Attribute {
            name: "http.request.header".to_owned(),
            requirement_level: RequirementLevel::Basic(BasicRequirementLevelSpec::Recommended),
            r#type: AttributeType::Template(TemplateTypeSpec::Strings),
            brief: "HTTP request headers".to_owned(),
            examples: None,
            tag: None,
            stability: None,
            deprecated: None,
            sampling_relevant: None,
            note: "".to_owned(),
            prefix: false,
            annotations: None,
            role: None,
            tags: None,
            value: None,
        }];

        let sample = Sample::Metric(SampleMetric {
            name: "test_metric".to_owned(),
            unit: "".to_owned(),
            data_points: None,
            instrument: SampleInstrument::Supported(
                weaver_semconv::v1::group::InstrumentSpec::Counter,
            ),
            instrumentation_scope: None,
            live_check_result: None,
            resource: None,
        });

        // "http.request.headers.host" extends the template's name without the
        // separator, so the template is still not present.
        let advice = check_attributes(
            &semconv_attributes,
            &[create_sample_attribute("http.request.headers.host")],
            &sample,
        );
        assert_eq!(advice.len(), 1, "got: {advice:?}");
        assert_eq!(advice[0].id, "recommended_attribute_not_present");

        let advice = check_attributes(
            &semconv_attributes,
            &[create_sample_attribute("http.request.header.host")],
            &sample,
        );
        assert!(advice.is_empty(), "got: {advice:?}");
    }

    #[test]
    fn test_mismatched_v2_signal_gives_no_findings() {
        let metric: weaver_forge::v2::metric::Metric = serde_json::from_value(json!({
            "name": "test.metric",
            "instrument": "counter",
            "unit": "s",
            "brief": "",
            "stability": "stable",
        }))
        .unwrap();
        let span: weaver_forge::v2::span::Span = serde_json::from_value(json!({
            "type": "test.span",
            "kind": "client",
            "name": {},
            "brief": "",
            "stability": "stable",
        }))
        .unwrap();
        let event: weaver_forge::v2::event::Event = serde_json::from_value(json!({
            "name": "test.event",
            "brief": "",
            "stability": "stable",
        }))
        .unwrap();
        let metric = Rc::new(VersionedSignal::V2(MatchedSignalV2::Metric(metric)));
        let span = Rc::new(VersionedSignal::V2(MatchedSignalV2::Span(span)));
        let event = Rc::new(VersionedSignal::V2(MatchedSignalV2::Event(event)));

        let number_point: crate::SampleNumberDataPoint = serde_json::from_value(json!({
            "attributes": [],
            "value": 1,
            "flags": 0,
            "exemplars": [],
        }))
        .unwrap();
        let histogram_point: crate::SampleHistogramDataPoint = serde_json::from_value(json!({
            "attributes": [],
            "count": 0,
            "bucket_counts": [],
            "explicit_bounds": [],
            "flags": 0,
            "exemplars": [],
        }))
        .unwrap();
        let log: crate::sample_log::SampleLog = serde_json::from_value(json!({
            "event_name": "test.event",
            "attributes": [],
        }))
        .unwrap();
        let parent = Sample::Log(log.clone());

        let cases = [
            (SampleRef::NumberDataPoint(&number_point), &span),
            (SampleRef::NumberDataPoint(&number_point), &event),
            (SampleRef::HistogramDataPoint(&histogram_point), &span),
            (SampleRef::HistogramDataPoint(&histogram_point), &event),
            (SampleRef::Log(&log), &span),
            (SampleRef::Log(&log), &metric),
        ];
        for (sample, signal) in cases {
            let findings = TypeAdvisor
                .advise(sample, &parent, None, Some(Rc::clone(signal)), None)
                .unwrap();
            assert!(findings.is_empty(), "got: {findings:?}");
        }
    }
}
