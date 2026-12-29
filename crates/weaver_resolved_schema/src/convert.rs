// SPDX-License-Identifier: Apache-2.0

//! Conversions from V1 to V2 Resolved Telemetry Schema.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use weaver_semconv::schema_url::SchemaUrl;
use weaver_semconv::v1::group::{GroupType, InheritedLinkAttribute};
use weaver_semconv::v2::{signal_id::SignalId, span::SpanName, CommonFields};

use crate::v1::{
    attribute::{Attribute as V1Attribute, AttributeRef as V1AttributeRef},
    catalog::Catalog as V1Catalog,
    registry::{Group as V1Group, Registry as V1Registry},
    ResolvedTelemetrySchema as V1ResolvedSchema,
};
use crate::v2::V2_RESOLVED_FILE_FORMAT;
use crate::v2::{
    attribute::{Attribute as V2Attribute, AttributeRef as V2AttributeRef},
    attribute_group::{self, AttributeGroup as V2AttributeGroup},
    entity::{self, Entity as V2Entity},
    event::{self, Event as V2Event},
    metric::{self, Metric as V2Metric},
    provenance::{self, Provenance as V2Provenance},
    refinements::Refinements as V2Refinements,
    registry::Registry as V2Registry,
    span::{self, Span as V2Span, SpanRefinement as V2SpanRefinement},
    ResolvedTelemetrySchema as V2ResolvedSchema,
};

/// Temporary catalog used to index V2 attributes and map V1 attributes to V2 AttributeRefs.
#[derive(Debug, Clone, Default)]
struct V2CatalogBuilder {
    attributes: Vec<V2Attribute>,
    lookup: BTreeMap<String, Vec<usize>>,
}

impl From<V2CatalogBuilder> for Vec<V2Attribute> {
    fn from(val: V2CatalogBuilder) -> Self {
        val.attributes
    }
}

impl V2CatalogBuilder {
    fn from_attributes(
        regular: impl IntoIterator<Item = V2Attribute>,
        inherited: impl IntoIterator<Item = V2Attribute>,
    ) -> Self {
        // Deduplicate by the complete entry, including its source. Only entries
        // also present in the V1 catalog participate in ordinary V1 lookups.
        let mut entries = BTreeMap::new();
        entries.extend(inherited.into_iter().map(|attr| (attr, false)));
        entries.extend(regular.into_iter().map(|attr| (attr, true)));
        let mut attributes = Vec::with_capacity(entries.len());
        let mut lookup: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (attr, in_v1) in entries {
            if in_v1 {
                lookup
                    .entry(attr.key.clone())
                    .or_default()
                    .push(attributes.len());
            }
            attributes.push(attr);
        }
        Self { attributes, lookup }
    }

    fn convert_ref(&self, attribute: &V1Attribute) -> Option<V2AttributeRef> {
        let v2_type = weaver_semconv::convert::v1_attribute_type_to_v2(attribute.r#type.clone());
        let v2_examples = attribute
            .examples
            .clone()
            .map(weaver_semconv::convert::v1_examples_to_v2);
        let (expected_v2_stability, expected_v2_deprecated) =
            convert_v1_stability_and_deprecated(&attribute.stability, &attribute.deprecated);

        self.lookup.get(&attribute.name)?.iter().find_map(|idx| {
            self.attributes
                .get(*idx)
                .filter(|a| {
                    a.key == attribute.name
                        && a.r#type == v2_type
                        && a.examples == v2_examples
                        && a.common.brief == attribute.brief
                        && a.common.note.as_deref().unwrap_or_default() == attribute.note
                        && a.common.stability == expected_v2_stability
                        && a.common.deprecated == expected_v2_deprecated
                        && attribute
                            .annotations
                            .as_ref()
                            .map(|ans| a.common.annotations == *ans)
                            .unwrap_or(a.common.annotations.is_empty())
                })
                .map(|_| V2AttributeRef(*idx as u32))
        })
    }
}

/// Easy conversion from v1 to v2.
impl TryFrom<V1ResolvedSchema> for V2ResolvedSchema {
    type Error = crate::error::Error;
    fn try_from(value: V1ResolvedSchema) -> Result<Self, Self::Error> {
        let (attribute_catalog, registry, refinements, dependencies) =
            convert_v1_to_v2(value.catalog, value.registry, value.dependencies)?;
        let schema_url_str = value.schema_url.clone();
        let schema_url: SchemaUrl =
            value
                .schema_url
                .try_into()
                .map_err(|e| crate::error::Error::InvalidSchemaUrl {
                    url: schema_url_str,
                    error: e,
                })?;

        Ok(V2ResolvedSchema {
            file_format: V2_RESOLVED_FILE_FORMAT.to_owned(),
            schema_url,
            attribute_catalog,
            registry,
            refinements,
            dependencies,
        })
    }
}

/// Turns the name an association entry uses into an entity reference.
struct EntityRefResolver<'a> {
    local: &'a HashMap<SignalId, Option<provenance::DependencyRef>>,
    dep_index: &'a HashMap<&'a SchemaUrl, provenance::DependencyRef>,
    origins: &'a crate::v1::registry::EntityAssociationOrigins,
}

impl EntityRefResolver<'_> {
    fn resolve(&self, group_id: &str, name: &str) -> Option<entity::EntityRef> {
        let Some(origin) = self.origins.get(group_id).and_then(|g| g.get(name)) else {
            let name = SignalId::from(name.to_owned());
            return self
                .local
                .contains_key(&name)
                .then(|| entity::EntityRef::local(name));
        };
        let source = self.dep_index.get(origin).copied();
        if source.is_none() {
            log::warn!(
                "Logic failure - entity `{name}` resolved to `{origin}`, which is not a dependency"
            );
        }
        let name = SignalId::from(name.to_owned());
        if self.local.get(&name) == Some(&source) {
            return Some(entity::EntityRef::local(name));
        }
        Some(entity::EntityRef {
            r#type: name,
            provenance: provenance::Provenance {
                source,
                ..Default::default()
            },
        })
    }
}

fn convert_entity_associations(
    associations: &[weaver_semconv::v1::entity_association::EntityAssociation],
    entity_refs: &EntityRefResolver<'_>,
    group_id: &str,
) -> Result<Vec<entity::EntityAssociation>, crate::error::Error> {
    use weaver_semconv::v1::entity_association::EntityAssociation as SpecAssociation;
    associations
        .iter()
        .map(|assoc| match assoc {
            SpecAssociation::Ref(name) => entity_refs
                .resolve(group_id, name)
                .map(entity::EntityAssociation::Ref)
                .ok_or_else(|| crate::error::Error::EntityAssociationNotFound {
                    group_id: group_id.to_owned(),
                    entity_type: name.clone(),
                }),
            SpecAssociation::OneOf { one_of } => Ok(entity::EntityAssociation::OneOf {
                one_of: convert_entity_associations(one_of, entity_refs, group_id)?,
            }),
            SpecAssociation::AllOf { all_of } => Ok(entity::EntityAssociation::AllOf {
                all_of: convert_entity_associations(all_of, entity_refs, group_id)?,
            }),
        })
        .collect()
}

fn fix_group_id(prefix: &'static str, group_id: &str) -> SignalId {
    group_id
        .strip_prefix(prefix)
        .unwrap_or(group_id)
        .to_owned()
        .into()
}

fn fix_span_group_id(group_id: &str) -> SignalId {
    fix_group_id("span.", group_id)
}

/// Follows `extends` through refinements in `groups` and returns the id of the root base group.
fn root_extends_group<'a>(groups: &'a [V1Group], extends_group: &'a str) -> &'a str {
    let mut id = extends_group;
    for _ in 0..groups.len() {
        let next = groups
            .iter()
            .find(|g| g.id == id)
            .filter(|g| is_refinement_of(g))
            .and_then(|g| g.lineage.as_ref())
            .and_then(|l| l.extends_group.as_deref());
        match next {
            Some(next) => id = next,
            None => break,
        }
    }
    id
}

fn convert_v1_stability_and_deprecated(
    stability: &Option<weaver_semconv::v1::stability::Stability>,
    deprecated: &Option<weaver_semconv::deprecated::Deprecated>,
) -> (
    weaver_semconv::v2::stability::Stability,
    Option<weaver_semconv::v2::deprecated::Deprecated>,
) {
    let (stab, dep) = weaver_semconv::convert::v1_stability_and_deprecated_to_v2(
        stability.clone(),
        deprecated.clone(),
    );
    (stab.unwrap_or_default(), dep)
}

fn group_common_fields(g: &V1Group) -> CommonFields {
    let (stability, deprecated) = convert_v1_stability_and_deprecated(&g.stability, &g.deprecated);
    CommonFields {
        brief: g.brief.clone(),
        note: g.note.clone(),
        stability,
        deprecated,
        annotations: g.annotations.clone().unwrap_or_default(),
    }
}

/// Returns `true` if `group` is a refinement of another group of the same signal type.
#[must_use]
pub fn is_refinement_of(group: &V1Group) -> bool {
    group
        .lineage
        .as_ref()
        .is_some_and(|l| l.extends_group_type.as_ref() == Some(&group.r#type))
}

fn entity_type_of(group: &V1Group) -> SignalId {
    group
        .name
        .clone()
        .map(SignalId::from)
        .unwrap_or_else(|| fix_group_id("entity.", &group.id))
}

/// The id that a v1 group takes in the v2 namespace of its signal type.
#[must_use]
pub fn v2_namespace_id(group: &V1Group) -> Option<SignalId> {
    let refines = is_refinement_of(group);
    match group.r#type {
        GroupType::Span => Some(fix_span_group_id(&group.id)),
        GroupType::AttributeGroup => Some(fix_group_id("attribute_group.", &group.id)),
        GroupType::Entity if refines => Some(fix_group_id("entity.", &group.id)),
        GroupType::Entity => Some(entity_type_of(group)),
        GroupType::Event if refines => Some(fix_group_id("event.", &group.id)),
        GroupType::Event => group.name.clone().map(SignalId::from),
        GroupType::Metric if refines => Some(fix_group_id("metric.", &group.id)),
        GroupType::Metric => group.metric_name.clone().map(SignalId::from),
        GroupType::MetricGroup | GroupType::Scope | GroupType::Undefined => None,
    }
}

fn convert_attribute_ref<'a>(
    group_id: &str,
    attr_ref: &V1AttributeRef,
    c: &'a V1Catalog,
    v2_catalog: &V2CatalogBuilder,
) -> Result<(&'a V1Attribute, V2AttributeRef), crate::error::Error> {
    let not_found = || crate::error::Error::AttributeNotFound {
        group_id: group_id.to_owned(),
        attr_ref: *attr_ref,
    };
    let attr = c.attribute(attr_ref).ok_or_else(not_found)?;
    let v2_ref = v2_catalog.convert_ref(attr).ok_or_else(not_found)?;
    Ok((attr, v2_ref))
}

/// Rebase the selected attribute origin independently of the link's origin.
fn inherited_link_attribute(
    entry: &InheritedLinkAttribute,
    dependencies: &[SchemaUrl],
) -> Option<V2Attribute> {
    let index = dependencies.iter().position(|url| url == &entry.origin)?;
    Some(V2Attribute::from_definition(
        &entry.definition,
        V2Provenance {
            source: Some(provenance::DependencyRef(index as u32)),
            ..Default::default()
        },
    ))
}

/// Resolves one link attribute to a V2 catalog reference.
fn convert_span_link_attribute(
    ar: &weaver_semconv::v1::group::LinkAttributeRef,
    g: &V1Group,
    link: &weaver_semconv::v1::group::SpanLink,
    dependencies: &[SchemaUrl],
    c: &V1Catalog,
    v2_catalog: &V2CatalogBuilder,
) -> Result<span::LinkAttributeRef, crate::error::Error> {
    let not_found = || crate::error::Error::SpanLinkAttributeNotFound {
        group_id: g.id.clone(),
        link_ref: link.r#ref.clone(),
        attribute: ar.r#ref.clone(),
    };
    if let Some(entry) = &ar.catalog_entry {
        let attr = inherited_link_attribute(entry, dependencies).ok_or_else(not_found)?;
        let index = v2_catalog
            .attributes
            .binary_search(&attr)
            .map_err(|_| not_found())?;
        return Ok(span::LinkAttributeRef {
            base: V2AttributeRef(index as u32),
            requirement_level: weaver_semconv::convert::v1_requirement_level_to_v2(
                ar.requirement_level.clone().unwrap_or_default(),
            ),
        });
    }
    let (merged, _) = resolve_local_link_attribute(c, ar).ok_or_else(not_found)?;
    let base = v2_catalog.convert_ref(&merged).ok_or_else(not_found)?;
    Ok(span::LinkAttributeRef {
        base,
        requirement_level: weaver_semconv::convert::v1_requirement_level_to_v2(
            merged.requirement_level,
        ),
    })
}

/// Rebuilds the attribute value and source group for a link authored in a
/// V1-resolved registry. Published links already carry their own catalog entry.
#[must_use]
pub fn resolve_local_link_attribute<'a>(
    catalog: &'a V1Catalog,
    ar: &weaver_semconv::v1::group::LinkAttributeRef,
) -> Option<(V1Attribute, &'a str)> {
    let (root, source) = catalog.root_attribute(&ar.r#ref)?;
    let mut merged = root.clone();
    if let Some(brief) = &ar.brief {
        merged.brief = brief.clone();
    }
    if let Some(note) = &ar.note {
        merged.note = note.clone();
    }
    if let Some(examples) = &ar.examples {
        merged.examples = Some(examples.clone());
    }
    if !ar.annotations.is_empty() {
        merged.annotations = Some(ar.annotations.clone());
    }
    if let Some(level) = &ar.requirement_level {
        merged.requirement_level = level.clone();
    }
    Some((merged, source))
}

/// Converts the span links carried on a v1 group into resolved links;
/// link attributes map to the catalog entries the resolver placed.
fn convert_span_links(
    g: &V1Group,
    span_types: &HashSet<SignalId>,
    validate_targets: bool,
    dependencies: &[SchemaUrl],
    c: &V1Catalog,
    v2_catalog: &V2CatalogBuilder,
) -> Result<Vec<span::SpanLink>, crate::error::Error> {
    let mut links = Vec::new();
    for link in g.span_links.iter() {
        // The caller scopes validation: refinements and imported spans skip
        // it, because their link targets may live in a dependency.
        if validate_targets && !span_types.contains(&SignalId::from(link.r#ref.clone())) {
            return Err(crate::error::Error::SpanLinkTargetNotFound {
                group_id: g.id.clone(),
                link_ref: link.r#ref.clone(),
            });
        }
        let mut attributes = Vec::new();
        for ar in link.attributes.iter() {
            attributes.push(convert_span_link_attribute(
                ar,
                g,
                link,
                dependencies,
                c,
                v2_catalog,
            )?);
        }
        // The dependency list contains the chosen version of each registry.
        let provenance = link
            .provenance
            .as_ref()
            .map_or_else(V2Provenance::default, |p| V2Provenance {
                source: dependencies
                    .iter()
                    .position(|url| url.name() == p.schema_url.name())
                    .map(|idx| provenance::DependencyRef(idx as u32)),
                path: p.path.clone(),
            });
        links.push(span::SpanLink {
            provenance,
            r#ref: SignalId::from(link.r#ref.clone()),
            brief: link.brief.clone(),
            note: link.note.clone(),
            attributes,
        });
    }
    Ok(links)
}

/// Converts a V1 registry + catalog to V2.
pub fn convert_v1_to_v2(
    c: V1Catalog,
    r: V1Registry,
    dependencies: BTreeSet<SchemaUrl>,
) -> Result<
    (
        Vec<V2Attribute>,
        V2Registry,
        V2Refinements,
        BTreeSet<SchemaUrl>,
    ),
    crate::error::Error,
> {
    let deps_list: Vec<_> = dependencies.iter().cloned().collect();

    let get_provenance = |g: &V1Group| -> V2Provenance {
        let mut prov = V2Provenance::default();
        if let Some(p) = g.provenance() {
            prov.path = p.path.clone();
            if p.schema_url.to_string() != r.registry_url {
                if let Some(idx) = deps_list.iter().position(|u| u == &p.schema_url) {
                    prov.source = Some(provenance::DependencyRef(idx as u32));
                }
            }
        }
        prov
    };

    let attr_provenance = |a: &V1Attribute| -> V2Provenance {
        for group in r.groups.iter() {
            if let Some(lineage) = group.lineage.as_ref() {
                if let Some(attr_lineage) = lineage.attribute(&a.name) {
                    if attr_lineage.source_group == group.id {
                        return get_provenance(group);
                    }
                }
            }
        }

        if let Some((_, source_group_id)) = c.root_attribute(&a.name) {
            if let Some(group) = r.groups.iter().find(|g| g.id == *source_group_id) {
                return get_provenance(group);
            }
            if let Some(dep_name) = source_group_id.strip_prefix("v2_dependency.") {
                if let Some(idx) = deps_list.iter().position(|u| u.name() == dep_name) {
                    return V2Provenance {
                        source: Some(provenance::DependencyRef(idx as u32)),
                        ..Default::default()
                    };
                }
                return V2Provenance::default();
            }
            if let Some(idx) = deps_list.iter().position(|u| {
                u.name() == source_group_id
                    || source_group_id.starts_with(u.as_str())
                    || source_group_id.starts_with(u.name())
            }) {
                return V2Provenance {
                    source: Some(provenance::DependencyRef(idx as u32)),
                    ..Default::default()
                };
            }
        }

        for group in r.groups.iter() {
            if group
                .attributes
                .iter()
                .any(|ar| c.attribute(ar).is_some_and(|attr| attr.name == a.name))
            {
                return get_provenance(group);
            }
        }

        V2Provenance::default()
    };

    let attributes: Vec<_> = c
        .attributes()
        .cloned()
        .map(|a| {
            let provenance = attr_provenance(&a);
            let r#type = weaver_semconv::convert::v1_attribute_type_to_v2(a.r#type);
            let examples = a.examples.map(weaver_semconv::convert::v1_examples_to_v2);
            let (stability, deprecated) =
                convert_v1_stability_and_deprecated(&a.stability, &a.deprecated);
            V2Attribute {
                key: a.name,
                r#type,
                examples,
                common: CommonFields {
                    brief: a.brief,
                    note: (!a.note.is_empty()).then_some(a.note),
                    stability,
                    deprecated,
                    annotations: a.annotations.unwrap_or_default(),
                },
                provenance,
            }
        })
        .collect();
    let inherited = r
        .groups
        .iter()
        .flat_map(|group| &group.span_links)
        .flat_map(|link| &link.attributes)
        .filter_map(|attr| attr.catalog_entry.as_deref())
        .filter_map(|entry| inherited_link_attribute(entry, &deps_list));
    let v2_catalog = V2CatalogBuilder::from_attributes(attributes, inherited);

    let mut spans = Vec::new();
    let mut span_refinements = Vec::new();
    let mut metrics = Vec::new();
    let mut metric_refinements = Vec::new();
    let mut events = Vec::new();
    let mut event_refinements = Vec::new();
    let mut entities = Vec::new();
    let mut entity_refinements = Vec::new();
    let mut attribute_groups = Vec::new();
    // Every entity without identity, so they are all reported at once.
    let mut missing_identity = Vec::new();

    for g in r.groups.iter().filter(|g| g.r#type == GroupType::Entity) {
        let is_refinement = is_refinement_of(g);
        let mut id_attrs = Vec::new();
        let mut desc_attrs = Vec::new();
        for attr_ref in g.attributes.iter() {
            let (attr, base) = convert_attribute_ref(&g.id, attr_ref, &c, &v2_catalog)?;
            if let Some(weaver_semconv::v1::attribute::AttributeRole::Identifying) = attr.role {
                id_attrs.push(base);
            } else {
                let req_level = weaver_semconv::convert::v1_requirement_level_to_v2(
                    attr.requirement_level.clone(),
                );
                desc_attrs.push(entity::EntityAttributeRef {
                    base,
                    requirement_level: req_level,
                });
            }
        }
        let entity_type = if is_refinement {
            let Some(extends_group) = g.lineage.as_ref().and_then(|l| l.extends_group.as_ref())
            else {
                return Err(crate::error::Error::RefinementBaseNotFound {
                    group_id: g.id.clone(),
                });
            };
            let extends_group = root_extends_group(&r.groups, extends_group);
            match r.groups.iter().find(|base| base.id == extends_group) {
                Some(base) if base.r#type != GroupType::Entity => {
                    return Err(crate::error::Error::RefinementBaseNotFound {
                        group_id: g.id.clone(),
                    });
                }
                Some(base) => entity_type_of(base),
                None => fix_group_id("entity.", extends_group),
            }
        } else {
            entity_type_of(g)
        };
        if id_attrs.is_empty() {
            missing_identity.push(crate::error::Error::EntityMissingIdentity {
                group_id: g.id.clone(),
                provenance: g.provenance(),
            });
            continue;
        }
        let entity = V2Entity {
            requirement_level: None,
            r#type: entity_type,
            identity: id_attrs,
            description: desc_attrs,
            common: group_common_fields(g),
            provenance: get_provenance(g),
        };
        if is_refinement {
            entity_refinements.push(entity::EntityRefinement {
                id: fix_group_id("entity.", &g.id),
                entity,
            });
        } else {
            entities.push(entity.clone());
            entity_refinements.push(entity::EntityRefinement {
                id: entity.r#type.clone(),
                entity,
            });
        }
    }
    if !missing_identity.is_empty() {
        return Err(crate::error::Error::compound_error(missing_identity));
    }

    let local_entities: HashMap<SignalId, Option<provenance::DependencyRef>> = entity_refinements
        .iter()
        .map(|refinement| (refinement.id.clone(), refinement.entity.provenance.source))
        .collect();
    let dep_index: HashMap<&SchemaUrl, provenance::DependencyRef> = deps_list
        .iter()
        .enumerate()
        .map(|(index, url)| (url, provenance::DependencyRef(index as u32)))
        .collect();
    let entity_refs = EntityRefResolver {
        local: &local_entities,
        dep_index: &dep_index,
        origins: &r.entity_association_origins,
    };

    // Span link targets are validated against this set. Refinements are
    // excluded: a link targets a span type, not a refinement id.
    let span_types: HashSet<SignalId> = r
        .groups
        .iter()
        .filter(|g| g.r#type == GroupType::Span && !is_refinement_of(g))
        .map(|g| fix_span_group_id(&g.id))
        .collect();

    for g in r.groups.iter() {
        match g.r#type {
            GroupType::Span => {
                let is_refinement = is_refinement_of(g);
                let mut span_attributes = Vec::new();
                for attr_ref in g.attributes.iter() {
                    let (attr, base) = convert_attribute_ref(&g.id, attr_ref, &c, &v2_catalog)?;
                    let req_level = weaver_semconv::convert::v1_requirement_level_to_v2(
                        attr.requirement_level.clone(),
                    );
                    span_attributes.push(span::SpanAttributeRef {
                        base,
                        requirement_level: req_level,
                        sampling_relevant: attr.sampling_relevant,
                    });
                }
                let span_kind = g
                    .span_kind
                    .clone()
                    .map(weaver_semconv::convert::v1_span_kind_to_v2)
                    .unwrap_or(weaver_semconv::v2::span::SpanKindSpec::Internal);
                let span_name = g
                    .span_name
                    .clone()
                    .map(weaver_semconv::convert::v1_span_name_to_v2)
                    .unwrap_or_else(|| SpanName {
                        templates: Vec::new(),
                        note: g.name.clone(),
                    });
                if !is_refinement {
                    let provenance = get_provenance(g);
                    let validate_targets = provenance.source.is_none();
                    let links = convert_span_links(
                        g,
                        &span_types,
                        validate_targets,
                        &deps_list,
                        &c,
                        &v2_catalog,
                    )?;
                    let span = V2Span {
                        requirement_level: None,
                        r#type: fix_span_group_id(&g.id),
                        kind: span_kind,
                        name: span_name,
                        entity_associations: convert_entity_associations(
                            &g.entity_associations,
                            &entity_refs,
                            &g.id,
                        )?,
                        links,
                        common: group_common_fields(g),
                        attributes: span_attributes,
                        provenance,
                    };
                    spans.push(span.clone());
                    span_refinements.push(V2SpanRefinement {
                        id: span.r#type.clone(),
                        span,
                    });
                } else {
                    let Some(extends_group) =
                        g.lineage.as_ref().and_then(|l| l.extends_group.as_ref())
                    else {
                        return Err(crate::error::Error::RefinementBaseNotFound {
                            group_id: g.id.clone(),
                        });
                    };
                    let span_type = fix_span_group_id(root_extends_group(&r.groups, extends_group));
                    let provenance = get_provenance(g);
                    let links =
                        convert_span_links(g, &span_types, false, &deps_list, &c, &v2_catalog)?;
                    span_refinements.push(V2SpanRefinement {
                        id: fix_span_group_id(&g.id),
                        span: V2Span {
                            requirement_level: None,
                            r#type: span_type,
                            kind: span_kind,
                            name: span_name,
                            entity_associations: convert_entity_associations(
                                &g.entity_associations,
                                &entity_refs,
                                &g.id,
                            )?,
                            links,
                            common: group_common_fields(g),
                            attributes: span_attributes,
                            provenance,
                        },
                    });
                }
            }
            GroupType::Event => {
                let is_refinement = is_refinement_of(g);
                let mut event_attributes = Vec::new();
                for attr_ref in g.attributes.iter() {
                    let (attr, base) = convert_attribute_ref(&g.id, attr_ref, &c, &v2_catalog)?;
                    let req_level = weaver_semconv::convert::v1_requirement_level_to_v2(
                        attr.requirement_level.clone(),
                    );
                    event_attributes.push(event::EventAttributeRef {
                        base,
                        requirement_level: req_level,
                    });
                }
                if let Some(name) = g.name.clone() {
                    let event = V2Event {
                        requirement_level: None,
                        name: name.into(),
                        attributes: event_attributes,
                        entity_associations: convert_entity_associations(
                            &g.entity_associations,
                            &entity_refs,
                            &g.id,
                        )?,
                        common: group_common_fields(g),
                        provenance: get_provenance(g),
                    };
                    if !is_refinement {
                        events.push(event.clone());
                        event_refinements.push(event::EventRefinement {
                            id: event.name.clone(),
                            event,
                        });
                    } else {
                        event_refinements.push(event::EventRefinement {
                            id: fix_group_id("event.", &g.id),
                            event,
                        });
                    }
                } else {
                    return Err(crate::error::Error::EventNameNotFound {
                        group_id: g.id.clone(),
                    });
                }
            }
            GroupType::Metric => {
                let is_refinement = is_refinement_of(g);
                let mut metric_attributes = Vec::new();
                for attr_ref in g.attributes.iter() {
                    let (attr, base) = convert_attribute_ref(&g.id, attr_ref, &c, &v2_catalog)?;
                    let req_level = weaver_semconv::convert::v1_requirement_level_to_v2(
                        attr.requirement_level.clone(),
                    );
                    metric_attributes.push(metric::MetricAttributeRef {
                        base,
                        requirement_level: req_level,
                    });
                }
                let instrument = g
                    .instrument
                    .clone()
                    .map(weaver_semconv::convert::v1_instrument_to_v2)
                    .ok_or_else(|| crate::error::Error::MissingMetricField {
                        group_id: g.id.clone(),
                        field: "instrument",
                    })?;
                let metric_name = g.metric_name.clone().ok_or_else(|| {
                    crate::error::Error::MissingMetricField {
                        group_id: g.id.clone(),
                        field: "metric_name",
                    }
                })?;
                let unit =
                    g.unit
                        .clone()
                        .ok_or_else(|| crate::error::Error::MissingMetricField {
                            group_id: g.id.clone(),
                            field: "unit",
                        })?;
                let metric = V2Metric {
                    requirement_level: None,
                    name: metric_name.into(),
                    instrument,
                    unit,
                    attributes: metric_attributes,
                    entity_associations: convert_entity_associations(
                        &g.entity_associations,
                        &entity_refs,
                        &g.id,
                    )?,
                    common: group_common_fields(g),
                    provenance: get_provenance(g),
                };
                if is_refinement {
                    metric_refinements.push(metric::MetricRefinement {
                        id: fix_group_id("metric.", &g.id),
                        metric,
                    });
                } else {
                    metrics.push(metric.clone());
                    metric_refinements.push(metric::MetricRefinement {
                        id: metric.name.clone(),
                        metric,
                    });
                }
            }
            GroupType::Entity => {}
            GroupType::AttributeGroup => {
                let is_public = g.visibility.as_ref().is_some_and(|v| match v {
                    weaver_semconv::v1::group::AttributeGroupVisibilitySpec::Public => true,
                    weaver_semconv::v1::group::AttributeGroupVisibilitySpec::Internal => false,
                });
                if is_public {
                    let mut attributes = Vec::new();
                    for attr_ref in g.attributes.iter() {
                        let (attr, base) = convert_attribute_ref(&g.id, attr_ref, &c, &v2_catalog)?;
                        let req_level = weaver_semconv::convert::v1_requirement_level_to_v2(
                            attr.requirement_level.clone(),
                        );
                        attributes.push(attribute_group::AttributeGroupAttributeRef {
                            base,
                            requirement_level: req_level,
                        });
                    }
                    attribute_groups.push(V2AttributeGroup {
                        id: fix_group_id("attribute_group.", &g.id),
                        attributes,
                        common: group_common_fields(g),
                        provenance: get_provenance(g),
                    });
                }
            }
            GroupType::MetricGroup | GroupType::Scope | GroupType::Undefined => {}
        }
    }

    let mut attributes = Vec::new();
    for g in r.groups.iter() {
        for a in g.attributes.iter() {
            if let Some(attr) = c.attribute(a) {
                let is_def = g
                    .lineage
                    .as_ref()
                    .and_then(|l| l.attribute(&attr.name))
                    .is_none();
                if is_def {
                    if let Some(v2) = v2_catalog.convert_ref(attr) {
                        attributes.push(v2);
                    }
                }
            }
        }
    }
    attributes.sort_by_key(|a| a.0);
    attributes.dedup();

    let v2_registry = V2Registry {
        attributes,
        spans,
        metrics,
        events,
        entities,
        attribute_groups,
    };
    // V1 prefixes base group IDs with `span.`, but V2 orders implicit and
    // explicit refinements together by their emitted IDs.
    span_refinements.sort_by(|a, b| a.id.cmp(&b.id));
    let v2_refinements = V2Refinements {
        spans: span_refinements,
        metrics: metric_refinements,
        events: event_refinements,
        entities: entity_refinements,
    };
    Ok((v2_catalog.into(), v2_registry, v2_refinements, dependencies))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v1::attribute::Attribute as V1Attribute;
    use crate::v1::registry::Group as V1Group;
    use crate::v1::V1_RESOLVED_FILE_FORMAT;
    use crate::v2::attribute::AttributeRef;
    use weaver_semconv::provenance::Provenance;
    use weaver_semconv::v1::group::InstrumentSpec as V1InstrumentSpec;
    use weaver_semconv::v1::group::{LinkAttributeRef as V1LinkAttributeRef, SpanLink};
    use weaver_semconv::v1::stability::Stability;

    /// Builds a minimal v1 span group carrying the given span links.
    fn span_group_with_links(id: &str, links: Vec<SpanLink>) -> V1Group {
        V1Group {
            id: id.to_owned(),
            r#type: GroupType::Span,
            brief: "".to_owned(),
            note: None,
            prefix: "".to_owned(),
            extends: None,
            stability: Some(Stability::Stable),
            deprecated: None,
            attributes: vec![],
            span_kind: Some(weaver_semconv::v1::group::SpanKindSpec::Client),
            events: vec![],
            metric_name: None,
            instrument: None,
            unit: None,
            name: Some("span name".to_owned()),
            lineage: None,
            display_name: None,
            body: None,
            annotations: None,
            entity_associations: vec![],
            visibility: None,
            is_v2: true,
            span_name: None,
            span_links: links,
        }
    }

    /// Runs the conversion over the given groups and returns the error it
    /// must produce.
    fn convert_links_err(
        v1_catalog: crate::v1::catalog::Catalog,
        groups: Vec<V1Group>,
    ) -> crate::error::Error {
        let v1_registry = V1Registry {
            registry_url: "my.schema.url".to_owned(),
            entity_association_origins: Default::default(),
            groups,
        };
        convert_v1_to_v2(v1_catalog, v1_registry, BTreeSet::new())
            .expect_err("conversion must fail")
    }

    /// Builds a minimal string attribute with the given name.
    fn test_attribute(name: &str) -> crate::v1::attribute::Attribute {
        use weaver_semconv::v1::attribute::{
            AttributeType, BasicRequirementLevelSpec, PrimitiveOrArrayTypeSpec, RequirementLevel,
        };
        crate::v1::attribute::Attribute {
            name: name.to_owned(),
            r#type: AttributeType::PrimitiveOrArray(PrimitiveOrArrayTypeSpec::String),
            brief: "a test attribute".to_owned(),
            examples: None,
            tag: None,
            requirement_level: RequirementLevel::Basic(BasicRequirementLevelSpec::Recommended),
            sampling_relevant: None,
            note: "".to_owned(),
            stability: Some(Stability::Stable),
            deprecated: None,
            prefix: false,
            tags: None,
            annotations: None,
            value: None,
            role: None,
        }
    }

    /// Builds a minimal span link to the given target type.
    fn link_to(target: &str) -> SpanLink {
        SpanLink {
            provenance: None,
            r#ref: target.to_owned(),
            brief: None,
            note: None,
            attributes: vec![],
        }
    }

    /// Builds a minimal link attribute reference with the given overrides.
    fn link_attribute(name: &str, brief: Option<&str>) -> V1LinkAttributeRef {
        V1LinkAttributeRef {
            catalog_entry: None,
            r#ref: name.to_owned(),
            brief: brief.map(str::to_owned),
            examples: None,
            requirement_level: None,
            note: None,
            annotations: Default::default(),
        }
    }

    #[test]
    fn test_span_link_target_not_found() {
        let err = convert_links_err(
            crate::v1::catalog::test_utils::CatalogBuilder::default().build(),
            vec![span_group_with_links("span.a", vec![link_to("missing")])],
        );
        assert!(matches!(
            err,
            crate::error::Error::SpanLinkTargetNotFound { .. }
        ));
    }

    #[test]
    fn test_imported_span_link_target_in_dependency_not_imported() {
        use weaver_semconv::schema_url::SchemaUrl;

        let dep_url = SchemaUrl::try_from("https://dep.example.com/schemas/1.0.0").unwrap();
        let mut imported_span = span_group_with_links(
            "dep.consumer",
            // The target is defined in the dependency, not imported locally.
            vec![link_to("dep.producer")],
        );
        imported_span.lineage = Some(crate::v1::lineage::GroupLineage::new(Provenance::new(
            dep_url.clone(),
            "dep.yaml",
        )));

        let v1_catalog = crate::v1::catalog::test_utils::CatalogBuilder::default().build();
        let v1_registry = V1Registry {
            registry_url: "https://my.schema.url".to_owned(),
            entity_association_origins: Default::default(),
            groups: vec![imported_span],
        };
        let mut deps = BTreeSet::new();
        _ = deps.insert(dep_url);

        let result = convert_v1_to_v2(v1_catalog, v1_registry, deps);
        assert!(
            result.is_ok(),
            "an imported span that links an unimported dependency span must not fail target validation: {:?}",
            result.err()
        );
    }

    #[test]
    fn test_span_link_attribute_override_variant_missing_from_catalog() {
        // The resolver places one catalog entry per override combination; a
        // conversion that finds the root but not the overridden variant
        // fails loudly.
        let mut builder = crate::v1::catalog::test_utils::CatalogBuilder::default();
        _ = builder.add(test_attribute("test.key"), Some("registry.test"));
        let mut link = link_to("b");
        link.attributes = vec![link_attribute("test.key", Some("an override"))];
        let err = convert_links_err(
            builder.build(),
            vec![
                span_group_with_links("span.a", vec![link]),
                span_group_with_links("span.b", vec![]),
            ],
        );
        assert!(matches!(
            err,
            crate::error::Error::SpanLinkAttributeNotFound { .. }
        ));
    }

    #[test]
    fn test_span_link_annotation_override_binds_variant() {
        // An annotations-only override must bind the overridden catalog
        // entry, not the root that differs only in annotations.
        let mut annotations = BTreeMap::new();
        _ = annotations.insert(
            "code_generation".to_owned(),
            serde_json::from_str::<weaver_semconv::YamlValue>("\"exclude\"").unwrap(),
        );

        let mut builder = crate::v1::catalog::test_utils::CatalogBuilder::default();
        let root = test_attribute("test.key");
        let mut variant = root.clone();
        variant.annotations = Some(annotations.clone());
        _ = builder.add(root, Some("registry.test"));
        _ = builder.add(variant, None);

        let mut link = link_to("b");
        link.attributes = vec![V1LinkAttributeRef {
            catalog_entry: None,
            r#ref: "test.key".to_owned(),
            brief: None,
            examples: None,
            requirement_level: None,
            note: None,
            annotations: annotations.clone(),
        }];
        let v1_registry = V1Registry {
            registry_url: "my.schema.url".to_owned(),
            entity_association_origins: Default::default(),
            groups: vec![
                span_group_with_links("span.a", vec![link]),
                span_group_with_links("span.b", vec![]),
            ],
        };
        let (v2_catalog, registry, _, _) =
            convert_v1_to_v2(builder.build(), v1_registry, BTreeSet::new())
                .expect("conversion must succeed");

        let span = registry
            .spans
            .iter()
            .find(|s| &*s.r#type == "a")
            .expect("span.a must be in the output");
        let base = span.links[0].attributes[0].base;
        assert_eq!(
            v2_catalog[base.0 as usize].common.annotations, annotations,
            "the link must bind the annotated variant, not the root"
        );
    }

    #[test]
    fn test_span_link_attribute_unknown_name_not_found() {
        let mut link = link_to("b");
        link.attributes = vec![link_attribute("nope.key", None)];
        let err = convert_links_err(
            crate::v1::catalog::test_utils::CatalogBuilder::default().build(),
            vec![
                span_group_with_links("span.a", vec![link]),
                span_group_with_links("span.b", vec![]),
            ],
        );
        assert!(matches!(
            err,
            crate::error::Error::SpanLinkAttributeNotFound { .. }
        ));
    }

    #[test]
    fn test_convert_span_v1_to_v2() {
        let mut builder = crate::v1::catalog::test_utils::CatalogBuilder::default();
        let ref0 = builder.add(
            V1Attribute {
                name: "test.key".to_owned(),
                r#type: weaver_semconv::v1::attribute::AttributeType::PrimitiveOrArray(
                    weaver_semconv::v1::attribute::PrimitiveOrArrayTypeSpec::String,
                ),
                brief: "".to_owned(),
                examples: None,
                tag: None,
                requirement_level: weaver_semconv::v1::attribute::RequirementLevel::Basic(
                    weaver_semconv::v1::attribute::BasicRequirementLevelSpec::Required,
                ),
                sampling_relevant: None,
                note: "".to_owned(),
                stability: Some(Stability::Stable),
                deprecated: None,
                prefix: false,
                tags: None,
                annotations: None,
                value: None,
                role: None,
            },
            None,
        );
        let ref1 = builder.add(
            V1Attribute {
                name: "test.key".to_owned(),
                r#type: weaver_semconv::v1::attribute::AttributeType::PrimitiveOrArray(
                    weaver_semconv::v1::attribute::PrimitiveOrArrayTypeSpec::String,
                ),
                brief: "".to_owned(),
                examples: None,
                tag: None,
                requirement_level: weaver_semconv::v1::attribute::RequirementLevel::Basic(
                    weaver_semconv::v1::attribute::BasicRequirementLevelSpec::Recommended,
                ),
                sampling_relevant: Some(true),
                note: "".to_owned(),
                stability: Some(Stability::Stable),
                deprecated: None,
                prefix: false,
                tags: None,
                annotations: None,
                value: None,
                role: None,
            },
            None,
        );
        let catalog = builder.build();

        let registry = V1Registry {
            registry_url: "http://test/schemas/1.0.0".to_owned(),
            entity_association_origins: Default::default(),
            groups: vec![V1Group {
                id: "span.test".to_owned(),
                r#type: GroupType::Span,
                brief: "brief".to_owned(),
                note: Some("note".to_owned()),
                prefix: "".to_owned(),
                extends: None,
                stability: Some(Stability::Stable),
                deprecated: None,
                name: None,
                lineage: None,
                display_name: None,
                attributes: vec![ref0, ref1],
                span_kind: Some(weaver_semconv::v1::group::SpanKindSpec::Client),
                events: vec![],
                metric_name: None,
                instrument: None,
                unit: None,
                body: None,
                annotations: None,
                entity_associations: vec![],
                visibility: None,
                is_v2: false,
                span_name: None,
                span_links: Vec::new(),
            }],
        };

        let (attribute_catalog, registry, _, _) =
            convert_v1_to_v2(catalog, registry, BTreeSet::new()).unwrap();

        assert_eq!(attribute_catalog.len(), 1);
        assert_eq!(registry.spans.len(), 1);
        assert_eq!(registry.spans[0].attributes.len(), 2);
        assert_eq!(registry.spans[0].attributes[0].base, AttributeRef(0));
        assert_eq!(
            registry.spans[0].attributes[0].requirement_level,
            weaver_semconv::v2::attribute::RequirementLevel::Basic(
                weaver_semconv::v2::attribute::BasicRequirementLevelSpec::Required
            )
        );
        assert_eq!(registry.spans[0].attributes[1].base, AttributeRef(0));
        assert_eq!(
            registry.spans[0].attributes[1].requirement_level,
            weaver_semconv::v2::attribute::RequirementLevel::Basic(
                weaver_semconv::v2::attribute::BasicRequirementLevelSpec::Recommended
            )
        );
        assert_eq!(
            registry.spans[0].attributes[1].sampling_relevant,
            Some(true)
        );
    }

    #[test]
    fn test_try_from_v1_to_v2() {
        let mut dependencies = BTreeSet::new();
        let _ = dependencies.insert("http://dependency/url/1.0.0".try_into().unwrap());

        let v1_schema = V1ResolvedSchema {
            file_format: V1_RESOLVED_FILE_FORMAT.to_owned(),
            schema_url: "http://test/schemas/1.0.0".to_owned(),
            registry_id: "my-registry".to_owned(),
            catalog: V1Catalog::default(),
            registry: V1Registry {
                registry_url: "http://another/url/1.0".to_owned(),
                entity_association_origins: Default::default(),
                groups: vec![],
            },
            instrumentation_library: None,
            resource: None,
            dependencies: dependencies.clone(),
            versions: None,
            registry_manifest: None,
        };

        let v2_schema: Result<V2ResolvedSchema, _> = v1_schema.try_into();
        assert!(v2_schema.is_ok());
        let v2_schema = v2_schema.unwrap();
        assert_eq!(v2_schema.file_format, V2_RESOLVED_FILE_FORMAT);
        assert_eq!(
            v2_schema.schema_url,
            "http://test/schemas/1.0.0".try_into().unwrap()
        );
        assert_eq!(v2_schema.dependencies, dependencies);
    }

    #[test]
    fn test_convert_metric_v1_to_v2() {
        let mut builder = crate::v1::catalog::test_utils::CatalogBuilder::default();
        let attr_ref = builder.add(
            V1Attribute {
                name: "http.response.status_code".to_owned(),
                r#type: weaver_semconv::v1::attribute::AttributeType::PrimitiveOrArray(
                    weaver_semconv::v1::attribute::PrimitiveOrArrayTypeSpec::Int,
                ),
                brief: "Status code".to_owned(),
                examples: None,
                tag: None,
                requirement_level: weaver_semconv::v1::attribute::RequirementLevel::Basic(
                    weaver_semconv::v1::attribute::BasicRequirementLevelSpec::Required,
                ),
                sampling_relevant: None,
                note: "".to_owned(),
                stability: Some(Stability::Stable),
                deprecated: None,
                prefix: false,
                tags: None,
                annotations: None,
                value: None,
                role: None,
            },
            None,
        );
        let catalog = builder.build();

        let mut metric_lineage = crate::v1::lineage::GroupLineage::new(Provenance::new(
            SchemaUrl::new_unknown(),
            "test.yaml",
        ));
        metric_lineage.extends("metric.http.server.duration", GroupType::Metric);

        let registry = V1Registry {
            registry_url: "http://test/schemas/1.0.0".to_owned(),
            entity_association_origins: Default::default(),
            groups: vec![
                V1Group {
                    id: "metric.http.server.duration".to_owned(),
                    r#type: GroupType::Metric,
                    brief: "Duration".to_owned(),
                    note: Some("Note".to_owned()),
                    prefix: "".to_owned(),
                    extends: None,
                    stability: Some(Stability::Stable),
                    deprecated: None,
                    name: None,
                    lineage: None,
                    display_name: None,
                    attributes: vec![attr_ref],
                    span_kind: None,
                    events: vec![],
                    metric_name: Some("http.server.duration".to_owned()),
                    instrument: Some(V1InstrumentSpec::Histogram),
                    unit: Some("ms".to_owned()),
                    body: None,
                    annotations: None,
                    entity_associations: vec![],
                    visibility: None,
                    is_v2: false,
                    span_name: None,
                    span_links: Vec::new(),
                },
                V1Group {
                    id: "metric.http.server.duration.refined".to_owned(),
                    r#type: GroupType::Metric,
                    brief: "Refined duration".to_owned(),
                    note: None,
                    prefix: "".to_owned(),
                    extends: Some("metric.http.server.duration".to_owned()),
                    stability: Some(Stability::Stable),
                    deprecated: None,
                    name: None,
                    lineage: Some(metric_lineage),
                    display_name: None,
                    attributes: vec![],
                    span_kind: None,
                    events: vec![],
                    metric_name: Some("http.server.duration".to_owned()),
                    instrument: Some(V1InstrumentSpec::Histogram),
                    unit: Some("ms".to_owned()),
                    body: None,
                    annotations: None,
                    entity_associations: vec![],
                    visibility: None,
                    is_v2: false,
                    span_name: None,
                    span_links: Vec::new(),
                },
            ],
        };

        let (attribute_catalog, reg, refs, _) =
            convert_v1_to_v2(catalog, registry, BTreeSet::new()).unwrap();
        assert_eq!(attribute_catalog.len(), 1);
        assert_eq!(reg.metrics.len(), 1);
        assert_eq!(&*reg.metrics[0].name, "http.server.duration");
        assert_eq!(
            reg.metrics[0].instrument,
            weaver_semconv::v2::metric::InstrumentSpec::Histogram
        );
        assert_eq!(reg.metrics[0].unit, "ms");
        assert_eq!(refs.metrics.len(), 2);
    }

    #[test]
    fn test_convert_event_v1_to_v2() {
        let catalog = V1Catalog::default();
        let mut event_lineage = crate::v1::lineage::GroupLineage::new(Provenance::new(
            SchemaUrl::new_unknown(),
            "test.yaml",
        ));
        event_lineage.extends("event.exception", GroupType::Event);

        let registry = V1Registry {
            registry_url: "http://test/schemas/1.0.0".to_owned(),
            entity_association_origins: Default::default(),
            groups: vec![
                V1Group {
                    id: "event.exception".to_owned(),
                    r#type: GroupType::Event,
                    brief: "An exception occurred".to_owned(),
                    note: None,
                    prefix: "".to_owned(),
                    extends: None,
                    stability: Some(Stability::Stable),
                    deprecated: None,
                    name: Some("exception".to_owned()),
                    lineage: None,
                    display_name: None,
                    attributes: vec![],
                    span_kind: None,
                    events: vec![],
                    metric_name: None,
                    instrument: None,
                    unit: None,
                    body: None,
                    annotations: None,
                    entity_associations: vec![],
                    visibility: None,
                    is_v2: false,
                    span_name: None,
                    span_links: Vec::new(),
                },
                V1Group {
                    id: "event.exception.refined".to_owned(),
                    r#type: GroupType::Event,
                    brief: "Refined exception".to_owned(),
                    note: None,
                    prefix: "".to_owned(),
                    extends: Some("event.exception".to_owned()),
                    stability: Some(Stability::Stable),
                    deprecated: None,
                    name: Some("exception".to_owned()),
                    lineage: Some(event_lineage),
                    display_name: None,
                    attributes: vec![],
                    span_kind: None,
                    events: vec![],
                    metric_name: None,
                    instrument: None,
                    unit: None,
                    body: None,
                    annotations: None,
                    entity_associations: vec![],
                    visibility: None,
                    is_v2: false,
                    span_name: None,
                    span_links: Vec::new(),
                },
            ],
        };

        let (_, reg, refs, _) = convert_v1_to_v2(catalog, registry, BTreeSet::new()).unwrap();
        assert_eq!(reg.events.len(), 1);
        assert_eq!(&*reg.events[0].name, "exception");
        assert_eq!(refs.events.len(), 2);
    }

    #[test]
    fn test_convert_entity_v1_to_v2() {
        let mut builder = crate::v1::catalog::test_utils::CatalogBuilder::default();
        let id_ref = builder.add(
            V1Attribute {
                name: "k8s.pod.uid".to_owned(),
                r#type: weaver_semconv::v1::attribute::AttributeType::PrimitiveOrArray(
                    weaver_semconv::v1::attribute::PrimitiveOrArrayTypeSpec::String,
                ),
                brief: "Pod UID".to_owned(),
                examples: None,
                tag: None,
                requirement_level: weaver_semconv::v1::attribute::RequirementLevel::Basic(
                    weaver_semconv::v1::attribute::BasicRequirementLevelSpec::Required,
                ),
                sampling_relevant: None,
                note: "".to_owned(),
                stability: Some(Stability::Stable),
                deprecated: None,
                prefix: false,
                tags: None,
                annotations: None,
                value: None,
                role: Some(weaver_semconv::v1::attribute::AttributeRole::Identifying),
            },
            None,
        );
        let desc_ref = builder.add(
            V1Attribute {
                name: "k8s.pod.name".to_owned(),
                r#type: weaver_semconv::v1::attribute::AttributeType::PrimitiveOrArray(
                    weaver_semconv::v1::attribute::PrimitiveOrArrayTypeSpec::String,
                ),
                brief: "Pod name".to_owned(),
                examples: None,
                tag: None,
                requirement_level: weaver_semconv::v1::attribute::RequirementLevel::Basic(
                    weaver_semconv::v1::attribute::BasicRequirementLevelSpec::Recommended,
                ),
                sampling_relevant: None,
                note: "".to_owned(),
                stability: Some(Stability::Stable),
                deprecated: None,
                prefix: false,
                tags: None,
                annotations: None,
                value: None,
                role: None,
            },
            None,
        );
        let catalog = builder.build();

        let mut entity_lineage = crate::v1::lineage::GroupLineage::new(Provenance::new(
            SchemaUrl::new_unknown(),
            "test.yaml",
        ));
        entity_lineage.extends("entity.k8s.pod", GroupType::Entity);

        let registry = V1Registry {
            registry_url: "http://test/schemas/1.0.0".to_owned(),
            entity_association_origins: Default::default(),
            groups: vec![
                V1Group {
                    id: "entity.k8s.pod".to_owned(),
                    r#type: GroupType::Entity,
                    brief: "Kubernetes pod".to_owned(),
                    note: None,
                    prefix: "".to_owned(),
                    extends: None,
                    stability: Some(Stability::Stable),
                    deprecated: None,
                    name: Some("k8s.pod".to_owned()),
                    lineage: None,
                    display_name: None,
                    attributes: vec![id_ref, desc_ref],
                    span_kind: None,
                    events: vec![],
                    metric_name: None,
                    instrument: None,
                    unit: None,
                    body: None,
                    annotations: None,
                    entity_associations: vec![],
                    visibility: None,
                    is_v2: false,
                    span_name: None,
                    span_links: Vec::new(),
                },
                V1Group {
                    id: "entity.k8s.pod.refined".to_owned(),
                    r#type: GroupType::Entity,
                    brief: "Refined pod".to_owned(),
                    note: None,
                    prefix: "".to_owned(),
                    extends: Some("entity.k8s.pod".to_owned()),
                    stability: Some(Stability::Stable),
                    deprecated: None,
                    name: None,
                    lineage: Some(entity_lineage),
                    display_name: None,
                    attributes: vec![id_ref],
                    span_kind: None,
                    events: vec![],
                    metric_name: None,
                    instrument: None,
                    unit: None,
                    body: None,
                    annotations: None,
                    entity_associations: vec![],
                    visibility: None,
                    is_v2: false,
                    span_name: None,
                    span_links: Vec::new(),
                },
            ],
        };

        let (_, reg, refs, _) = convert_v1_to_v2(catalog, registry, BTreeSet::new()).unwrap();
        assert_eq!(reg.entities.len(), 1);
        assert_eq!(&*reg.entities[0].r#type, "k8s.pod");
        assert_eq!(reg.entities[0].identity.len(), 1);
        assert_eq!(reg.entities[0].description.len(), 1);
        assert_eq!(refs.entities.len(), 2);
    }

    #[test]
    fn test_convert_attribute_group_v1_to_v2() {
        let mut builder = crate::v1::catalog::test_utils::CatalogBuilder::default();
        let attr_ref = builder.add(
            V1Attribute {
                name: "custom.attr".to_owned(),
                r#type: weaver_semconv::v1::attribute::AttributeType::PrimitiveOrArray(
                    weaver_semconv::v1::attribute::PrimitiveOrArrayTypeSpec::String,
                ),
                brief: "".to_owned(),
                examples: None,
                tag: None,
                requirement_level: weaver_semconv::v1::attribute::RequirementLevel::Basic(
                    weaver_semconv::v1::attribute::BasicRequirementLevelSpec::Required,
                ),
                sampling_relevant: None,
                note: "".to_owned(),
                stability: Some(Stability::Stable),
                deprecated: None,
                prefix: false,
                tags: None,
                annotations: None,
                value: None,
                role: None,
            },
            None,
        );
        let catalog = builder.build();

        let registry = V1Registry {
            registry_url: "http://test/schemas/1.0.0".to_owned(),
            entity_association_origins: Default::default(),
            groups: vec![
                V1Group {
                    id: "attribute_group.public_grp".to_owned(),
                    r#type: GroupType::AttributeGroup,
                    brief: "Public group".to_owned(),
                    note: None,
                    prefix: "".to_owned(),
                    extends: None,
                    stability: Some(Stability::Stable),
                    deprecated: None,
                    name: None,
                    lineage: None,
                    display_name: None,
                    attributes: vec![attr_ref],
                    span_kind: None,
                    events: vec![],
                    metric_name: None,
                    instrument: None,
                    unit: None,
                    body: None,
                    annotations: None,
                    entity_associations: vec![],
                    visibility: Some(
                        weaver_semconv::v1::group::AttributeGroupVisibilitySpec::Public,
                    ),
                    is_v2: false,
                    span_name: None,
                    span_links: Vec::new(),
                },
                V1Group {
                    id: "attribute_group.internal_grp".to_owned(),
                    r#type: GroupType::AttributeGroup,
                    brief: "Internal group".to_owned(),
                    note: None,
                    prefix: "".to_owned(),
                    extends: None,
                    stability: Some(Stability::Stable),
                    deprecated: None,
                    name: None,
                    lineage: None,
                    display_name: None,
                    attributes: vec![attr_ref],
                    span_kind: None,
                    events: vec![],
                    metric_name: None,
                    instrument: None,
                    unit: None,
                    body: None,
                    annotations: None,
                    entity_associations: vec![],
                    visibility: Some(
                        weaver_semconv::v1::group::AttributeGroupVisibilitySpec::Internal,
                    ),
                    is_v2: false,
                    span_name: None,
                    span_links: Vec::new(),
                },
            ],
        };

        let (_, reg, _, _) = convert_v1_to_v2(catalog, registry, BTreeSet::new()).unwrap();
        // Only public group should be present in V2 registry
        assert_eq!(reg.attribute_groups.len(), 1);
        assert_eq!(&*reg.attribute_groups[0].id, "public_grp");
    }

    #[test]
    fn test_v2_namespace_id_all_variants() {
        let make_group = |id: &str, r#type: GroupType, name: Option<&str>, extends: bool| {
            let lineage = if extends {
                let mut lin = crate::v1::lineage::GroupLineage::new(Provenance::new(
                    SchemaUrl::new_unknown(),
                    "test.yaml",
                ));
                lin.extends("base", r#type.clone());
                Some(lin)
            } else {
                None
            };
            V1Group {
                id: id.to_owned(),
                r#type: r#type.clone(),
                brief: "".to_owned(),
                note: None,
                prefix: "".to_owned(),
                extends: None,
                stability: Some(Stability::Stable),
                deprecated: None,
                name: name.map(|s| s.to_owned()),
                lineage,
                display_name: None,
                attributes: vec![],
                span_kind: None,
                events: vec![],
                metric_name: name.map(|s| s.to_owned()),
                instrument: None,
                unit: None,
                body: None,
                annotations: None,
                entity_associations: vec![],
                visibility: None,
                is_v2: false,
                span_name: None,
                span_links: Vec::new(),
            }
        };

        assert_eq!(
            v2_namespace_id(&make_group("span.client", GroupType::Span, None, false)),
            Some(SignalId::from("client"))
        );
        assert_eq!(
            v2_namespace_id(&make_group(
                "attribute_group.common",
                GroupType::AttributeGroup,
                None,
                false
            )),
            Some(SignalId::from("common"))
        );
        assert_eq!(
            v2_namespace_id(&make_group(
                "entity.k8s.pod",
                GroupType::Entity,
                Some("k8s.pod"),
                false
            )),
            Some(SignalId::from("k8s.pod"))
        );
        assert_eq!(
            v2_namespace_id(&make_group(
                "entity.k8s.pod.refined",
                GroupType::Entity,
                None,
                true
            )),
            Some(SignalId::from("k8s.pod.refined"))
        );
        assert_eq!(
            v2_namespace_id(&make_group(
                "event.exception",
                GroupType::Event,
                Some("exception"),
                false
            )),
            Some(SignalId::from("exception"))
        );
        assert_eq!(
            v2_namespace_id(&make_group(
                "event.exception.refined",
                GroupType::Event,
                None,
                true
            )),
            Some(SignalId::from("exception.refined"))
        );
        assert_eq!(
            v2_namespace_id(&make_group(
                "metric.duration",
                GroupType::Metric,
                Some("duration"),
                false
            )),
            Some(SignalId::from("duration"))
        );
        assert_eq!(
            v2_namespace_id(&make_group(
                "metric.duration.refined",
                GroupType::Metric,
                None,
                true
            )),
            Some(SignalId::from("duration.refined"))
        );
        assert_eq!(
            v2_namespace_id(&make_group(
                "metric_group.test",
                GroupType::MetricGroup,
                None,
                false
            )),
            None
        );
        assert_eq!(
            v2_namespace_id(&make_group("scope.test", GroupType::Scope, None, false)),
            None
        );
        assert_eq!(
            v2_namespace_id(&make_group(
                "undefined.test",
                GroupType::Undefined,
                None,
                false
            )),
            None
        );
    }

    #[test]
    fn test_convert_errors() {
        // Test EventNameNotFound
        let registry_no_event_name = V1Registry {
            registry_url: "http://test/schemas/1.0.0".to_owned(),
            entity_association_origins: Default::default(),
            groups: vec![V1Group {
                id: "event.unnamed".to_owned(),
                r#type: GroupType::Event,
                brief: "".to_owned(),
                note: None,
                prefix: "".to_owned(),
                extends: None,
                stability: Some(Stability::Stable),
                deprecated: None,
                name: None, // Missing name!
                lineage: None,
                display_name: None,
                attributes: vec![],
                span_kind: None,
                events: vec![],
                metric_name: None,
                instrument: None,
                unit: None,
                body: None,
                annotations: None,
                entity_associations: vec![],
                visibility: None,
                is_v2: false,
                span_name: None,
                span_links: Vec::new(),
            }],
        };
        let err = convert_v1_to_v2(
            V1Catalog::default(),
            registry_no_event_name,
            BTreeSet::new(),
        )
        .unwrap_err();
        assert!(matches!(err, crate::error::Error::EventNameNotFound { .. }));

        // Test RefinementBaseNotFound for span
        let mut span_lin_no_base = crate::v1::lineage::GroupLineage::new(Provenance::new(
            SchemaUrl::new_unknown(),
            "test.yaml",
        ));
        span_lin_no_base.extends_group_type = Some(GroupType::Span);
        let registry_no_span_base = V1Registry {
            registry_url: "http://test/schemas/1.0.0".to_owned(),
            entity_association_origins: Default::default(),
            groups: vec![V1Group {
                id: "span.refined".to_owned(),
                r#type: GroupType::Span,
                brief: "".to_owned(),
                note: None,
                prefix: "".to_owned(),
                extends: Some("span.base".to_owned()),
                stability: Some(Stability::Stable),
                deprecated: None,
                name: None,
                lineage: Some(span_lin_no_base),
                display_name: None,
                attributes: vec![],
                span_kind: None,
                events: vec![],
                metric_name: None,
                instrument: None,
                unit: None,
                body: None,
                annotations: None,
                entity_associations: vec![],
                visibility: None,
                is_v2: false,
                span_name: None,
                span_links: Vec::new(),
            }],
        };
        let err = convert_v1_to_v2(V1Catalog::default(), registry_no_span_base, BTreeSet::new())
            .unwrap_err();
        assert!(matches!(
            err,
            crate::error::Error::RefinementBaseNotFound { .. }
        ));

        // Test EntityAssociationNotFound
        let registry_bad_assoc = V1Registry {
            registry_url: "http://test/schemas/1.0.0".to_owned(),
            entity_association_origins: Default::default(),
            groups: vec![V1Group {
                id: "span.db".to_owned(),
                r#type: GroupType::Span,
                brief: "".to_owned(),
                note: None,
                prefix: "".to_owned(),
                extends: None,
                stability: Some(Stability::Stable),
                deprecated: None,
                name: None,
                lineage: None,
                display_name: None,
                attributes: vec![],
                span_kind: None,
                events: vec![],
                metric_name: None,
                instrument: None,
                unit: None,
                body: None,
                annotations: None,
                entity_associations: vec![
                    weaver_semconv::v1::entity_association::EntityAssociation::Ref(
                        "nonexistent.entity".to_owned(),
                    ),
                ],
                visibility: None,
                is_v2: false,
                span_name: None,
                span_links: Vec::new(),
            }],
        };
        let err = convert_v1_to_v2(V1Catalog::default(), registry_bad_assoc, BTreeSet::new())
            .unwrap_err();
        assert!(matches!(
            err,
            crate::error::Error::EntityAssociationNotFound { .. }
        ));

        // Test InvalidSchemaUrl on TryInto
        let bad_schema = V1ResolvedSchema {
            file_format: V1_RESOLVED_FILE_FORMAT.to_owned(),
            schema_url: "not a url".to_owned(),
            registry_id: "reg".to_owned(),
            catalog: V1Catalog::default(),
            registry: V1Registry {
                registry_url: "http://reg".to_owned(),
                entity_association_origins: Default::default(),
                groups: vec![],
            },
            instrumentation_library: None,
            resource: None,
            dependencies: BTreeSet::new(),
            versions: None,
            registry_manifest: None,
        };
        let res: Result<V2ResolvedSchema, _> = bad_schema.try_into();
        assert!(matches!(
            res.unwrap_err(),
            crate::error::Error::InvalidSchemaUrl { .. }
        ));
    }

    #[test]
    fn test_convert_entity_associations_complex_and_provenance() {
        use weaver_semconv::v1::entity_association::EntityAssociation as SpecAssociation;
        let mut builder = crate::v1::catalog::test_utils::CatalogBuilder::default();
        let identity = builder.add(
            serde_json::from_value(serde_json::json!({
                "name": "server.id",
                "type": "string",
                "brief": "Server identifier",
                "requirement_level": "required",
                "role": "identifying"
            }))
            .unwrap(),
            None,
        );
        let dep_url: SchemaUrl = "http://external.dep/1.0.0".try_into().unwrap();
        let mut deps = BTreeSet::new();
        let _ = deps.insert(dep_url.clone());

        let mut origins = BTreeMap::new();
        let mut group_origins = BTreeMap::new();
        let _ = group_origins.insert("db.remote_instance".to_owned(), dep_url);
        let _ = origins.insert("span.db_query".to_owned(), group_origins);

        let entity_group = V1Group {
            id: "entity.local_server".to_owned(),
            r#type: GroupType::Entity,
            brief: "".to_owned(),
            note: None,
            prefix: "".to_owned(),
            extends: None,
            stability: Some(Stability::Stable),
            deprecated: None,
            name: Some("local_server".to_owned()),
            lineage: None,
            display_name: None,
            attributes: vec![identity],
            span_kind: None,
            events: vec![],
            metric_name: None,
            instrument: None,
            unit: None,
            body: None,
            annotations: None,
            entity_associations: vec![],
            visibility: None,
            is_v2: false,
            span_name: None,
            span_links: Vec::new(),
        };

        let span_group = V1Group {
            id: "span.db_query".to_owned(),
            r#type: GroupType::Span,
            brief: "".to_owned(),
            note: None,
            prefix: "".to_owned(),
            extends: None,
            stability: Some(Stability::Stable),
            deprecated: None,
            name: None,
            lineage: None,
            display_name: None,
            attributes: vec![],
            span_kind: None,
            events: vec![],
            metric_name: None,
            instrument: None,
            unit: None,
            body: None,
            annotations: None,
            entity_associations: vec![
                SpecAssociation::OneOf {
                    one_of: vec![
                        SpecAssociation::Ref("local_server".to_owned()),
                        SpecAssociation::Ref("db.remote_instance".to_owned()),
                    ],
                },
                SpecAssociation::AllOf {
                    all_of: vec![SpecAssociation::Ref("local_server".to_owned())],
                },
            ],
            visibility: None,
            is_v2: false,
            span_name: None,
            span_links: Vec::new(),
        };

        let registry = V1Registry {
            registry_url: "http://test/schemas/1.0.0".to_owned(),
            entity_association_origins: origins,
            groups: vec![entity_group, span_group],
        };

        let (_, reg, _, _) = convert_v1_to_v2(builder.build(), registry, deps).unwrap();
        assert_eq!(reg.spans.len(), 1);
        let span = &reg.spans[0];
        assert_eq!(span.entity_associations.len(), 2);
        match &span.entity_associations[0] {
            entity::EntityAssociation::OneOf { one_of } => {
                assert_eq!(one_of.len(), 2);
                match &one_of[0] {
                    entity::EntityAssociation::Ref(entity_ref) => {
                        assert_eq!(&*entity_ref.r#type, "local_server");
                        assert!(entity_ref.provenance.source.is_none());
                    }
                    _ => panic!("Expected EntityAssociation::Ref"),
                }
                match &one_of[1] {
                    entity::EntityAssociation::Ref(entity_ref) => {
                        assert_eq!(&*entity_ref.r#type, "db.remote_instance");
                        assert_eq!(
                            entity_ref.provenance.source,
                            Some(provenance::DependencyRef(0))
                        );
                    }
                    _ => panic!("Expected EntityAssociation::Ref"),
                }
            }
            _ => panic!("Expected EntityAssociation::OneOf"),
        }
    }

    /// A catalog entry stores a missing stability as the default stability (e.g. Alpha or Stable).
    /// A lookup for a span attribute with no stability must find that entry and retain it.
    #[test]
    fn test_convert_span_keeps_attribute_without_stability() {
        let mut builder = crate::v1::catalog::test_utils::CatalogBuilder::default();
        let ref0 = builder.add(
            V1Attribute {
                name: "test.key".to_owned(),
                r#type: weaver_semconv::v1::attribute::AttributeType::PrimitiveOrArray(
                    weaver_semconv::v1::attribute::PrimitiveOrArrayTypeSpec::String,
                ),
                brief: "test brief".to_owned(),
                examples: None,
                tag: None,
                requirement_level: weaver_semconv::v1::attribute::RequirementLevel::Basic(
                    weaver_semconv::v1::attribute::BasicRequirementLevelSpec::Required,
                ),
                sampling_relevant: Some(false),
                note: "".to_owned(),
                stability: None, // No stability specified in V1
                deprecated: None,
                prefix: false,
                tags: None,
                annotations: None,
                value: None,
                role: None,
            },
            None,
        );
        let catalog = builder.build();

        let span_group = V1Group {
            id: "span.test_span".to_owned(),
            r#type: GroupType::Span,
            brief: "span brief".to_owned(),
            note: None,
            prefix: "".to_owned(),
            extends: None,
            stability: Some(Stability::Stable),
            deprecated: None,
            name: None,
            lineage: None,
            display_name: None,
            attributes: vec![ref0],
            span_kind: Some(weaver_semconv::v1::group::SpanKindSpec::Server),
            events: vec![],
            metric_name: None,
            instrument: None,
            unit: None,
            body: None,
            annotations: None,
            entity_associations: vec![],
            visibility: None,
            is_v2: false,
            span_name: None,
            span_links: Vec::new(),
        };

        let registry = V1Registry {
            registry_url: "http://test/schemas/1.0.0".to_owned(),
            entity_association_origins: Default::default(),
            groups: vec![span_group],
        };

        let (catalog_v2, reg, _, _) = convert_v1_to_v2(catalog, registry, BTreeSet::new()).unwrap();
        assert_eq!(catalog_v2.len(), 1);
        assert_eq!(reg.spans.len(), 1);
        assert_eq!(reg.spans[0].attributes.len(), 1);
        assert_eq!(reg.spans[0].attributes[0].base, AttributeRef(0));
    }

    /// A catalog entry stores a missing stability as default stability.
    /// An entity with attributes having no stability must retain them in identity and description.
    #[test]
    fn test_convert_entity_keeps_attribute_without_stability() {
        let mut builder = crate::v1::catalog::test_utils::CatalogBuilder::default();
        let ref_id = builder.add(
            V1Attribute {
                name: "k8s.pod.uid".to_owned(),
                r#type: weaver_semconv::v1::attribute::AttributeType::PrimitiveOrArray(
                    weaver_semconv::v1::attribute::PrimitiveOrArrayTypeSpec::String,
                ),
                brief: "Pod UID".to_owned(),
                examples: None,
                tag: None,
                requirement_level: weaver_semconv::v1::attribute::RequirementLevel::Basic(
                    weaver_semconv::v1::attribute::BasicRequirementLevelSpec::Required,
                ),
                sampling_relevant: None,
                note: "".to_owned(),
                stability: None,
                deprecated: None,
                prefix: false,
                tags: None,
                annotations: None,
                value: None,
                role: Some(weaver_semconv::v1::attribute::AttributeRole::Identifying),
            },
            None,
        );
        let ref_desc = builder.add(
            V1Attribute {
                name: "k8s.pod.name".to_owned(),
                r#type: weaver_semconv::v1::attribute::AttributeType::PrimitiveOrArray(
                    weaver_semconv::v1::attribute::PrimitiveOrArrayTypeSpec::String,
                ),
                brief: "Pod Name".to_owned(),
                examples: None,
                tag: None,
                requirement_level: weaver_semconv::v1::attribute::RequirementLevel::Basic(
                    weaver_semconv::v1::attribute::BasicRequirementLevelSpec::Recommended,
                ),
                sampling_relevant: None,
                note: "".to_owned(),
                stability: None,
                deprecated: None,
                prefix: false,
                tags: None,
                annotations: None,
                value: None,
                role: Some(weaver_semconv::v1::attribute::AttributeRole::Descriptive),
            },
            None,
        );
        let catalog = builder.build();

        let entity_group = V1Group {
            id: "entity.k8s.pod".to_owned(),
            r#type: GroupType::Entity,
            brief: "Kubernetes pod".to_owned(),
            note: None,
            prefix: "".to_owned(),
            extends: None,
            stability: Some(Stability::Stable),
            deprecated: None,
            name: Some("k8s.pod".to_owned()),
            lineage: None,
            display_name: None,
            attributes: vec![ref_id, ref_desc],
            span_kind: None,
            events: vec![],
            metric_name: None,
            instrument: None,
            unit: None,
            body: None,
            annotations: None,
            entity_associations: vec![],
            visibility: None,
            is_v2: false,
            span_name: None,
            span_links: Vec::new(),
        };

        let registry = V1Registry {
            registry_url: "http://test/schemas/1.0.0".to_owned(),
            entity_association_origins: Default::default(),
            groups: vec![entity_group],
        };

        let missing_identity_ids = |result: Result<_, crate::error::Error>| match result {
            Err(crate::error::Error::CompoundError(errors)) => errors
                .into_iter()
                .map(|e| match e {
                    crate::error::Error::EntityMissingIdentity { group_id, .. } => group_id,
                    other => panic!("Expected EntityMissingIdentity, got {other:?}"),
                })
                .collect::<Vec<_>>(),
            other => panic!("Expected CompoundError, got {other:?}"),
        };

        for attributes in [vec![], vec![ref_desc]] {
            let mut invalid_registry = registry.clone();
            invalid_registry.groups[0].attributes = attributes;
            assert_eq!(
                missing_identity_ids(convert_v1_to_v2(
                    catalog.clone(),
                    invalid_registry,
                    BTreeSet::new()
                )),
                vec!["entity.k8s.pod".to_owned()]
            );
        }

        // Every entity without identity is reported, not just the first. An
        // entity from a dependency names the registry and file to fix.
        let mut invalid_registry = registry.clone();
        invalid_registry.groups[0].attributes = vec![];
        let mut second = invalid_registry.groups[0].clone();
        second.id = "entity.k8s.node".to_owned();
        second.attributes = vec![ref_desc];
        second.lineage = Some(crate::v1::lineage::GroupLineage::new(Provenance::new(
            SchemaUrl::try_from("https://dep.example.com/schemas/1.0.0").unwrap(),
            "dep/entities.yaml",
        )));
        invalid_registry.groups.push(second);
        let result = convert_v1_to_v2(catalog.clone(), invalid_registry, BTreeSet::new());
        let rendered = result.as_ref().err().map(ToString::to_string);
        let messages: Vec<String> = match &result {
            Err(crate::error::Error::CompoundError(errors)) => {
                errors.iter().map(ToString::to_string).collect()
            }
            other => panic!("Expected CompoundError, got {other:?}"),
        };
        assert_eq!(
            missing_identity_ids(result),
            vec!["entity.k8s.pod".to_owned(), "entity.k8s.node".to_owned()]
        );
        assert_eq!(
            messages,
            vec![
                "Entity entity.k8s.pod has no identity attributes. Add at least one identifying attribute before converting to V2 schema.".to_owned(),
                "Entity entity.k8s.node (defined in https://dep.example.com/schemas/1.0.0:dep/entities.yaml) has no identity attributes. Add at least one identifying attribute before converting to V2 schema.".to_owned(),
            ]
        );
        // The CLI shows the compound error itself: one message per line.
        assert_eq!(rendered, Some(messages.join("\n")));

        let (catalog_v2, reg, _, _) = convert_v1_to_v2(catalog, registry, BTreeSet::new()).unwrap();
        assert_eq!(catalog_v2.len(), 2);
        assert_eq!(reg.entities.len(), 1);
        let entity = &reg.entities[0];
        assert_eq!(entity.identity.len(), 1);
        assert_eq!(entity.identity[0], AttributeRef(1));
        assert_eq!(entity.description.len(), 1);
        assert_eq!(entity.description[0].base, AttributeRef(0));
    }

    /// Tests that span refinement name and note propagate when converting from V1 to V2.
    #[test]
    fn test_span_refinement_name_note_propagates() {
        let span_refinement_group = V1Group {
            span_links: Vec::new(),
            id: "span.http.client.refinement".to_owned(),
            r#type: GroupType::Span,
            brief: "HTTP client span refinement".to_owned(),
            note: None,
            prefix: "".to_owned(),
            extends: Some("http.client".to_owned()),
            stability: Some(Stability::Stable),
            deprecated: None,
            name: None,
            lineage: None,
            display_name: None,
            attributes: vec![],
            span_kind: Some(weaver_semconv::v1::group::SpanKindSpec::Client),
            events: vec![],
            metric_name: None,
            instrument: None,
            unit: None,
            body: None,
            annotations: None,
            entity_associations: vec![],
            visibility: None,
            is_v2: false,
            span_name: Some(weaver_semconv::v1::group::SpanName {
                templates: Vec::new(),
                note: Some("HTTP {http.request.method}".to_owned()),
            }),
        };

        let registry = V1Registry {
            registry_url: "http://test/schemas/1.0.0".to_owned(),
            entity_association_origins: Default::default(),
            groups: vec![span_refinement_group],
        };

        let (_, _, refinements, _) =
            convert_v1_to_v2(V1Catalog::default(), registry, BTreeSet::new()).unwrap();
        assert_eq!(refinements.spans.len(), 1);
        let refinement = &refinements.spans[0];
        assert_eq!(&*refinement.id, "http.client.refinement");
        assert_eq!(
            refinement.span.kind,
            weaver_semconv::v2::span::SpanKindSpec::Client
        );
        assert_eq!(
            refinement.span.name.note.as_deref(),
            Some("HTTP {http.request.method}")
        );
    }

    /// Converting a public attribute group carries the group-specific requirement level.
    #[test]
    fn test_convert_public_attribute_group_carries_requirement_level() {
        let mut builder = crate::v1::catalog::test_utils::CatalogBuilder::default();
        let ref0 = builder.add(
            V1Attribute {
                name: "group.attr".to_owned(),
                r#type: weaver_semconv::v1::attribute::AttributeType::PrimitiveOrArray(
                    weaver_semconv::v1::attribute::PrimitiveOrArrayTypeSpec::String,
                ),
                brief: "group attr brief".to_owned(),
                examples: None,
                tag: None,
                // Overridden requirement level within this group:
                requirement_level: weaver_semconv::v1::attribute::RequirementLevel::Basic(
                    weaver_semconv::v1::attribute::BasicRequirementLevelSpec::Required,
                ),
                sampling_relevant: None,
                note: "".to_owned(),
                stability: Some(Stability::Stable),
                deprecated: None,
                prefix: false,
                tags: None,
                annotations: None,
                value: None,
                role: None,
            },
            None,
        );
        let catalog = builder.build();

        let group = V1Group {
            id: "attribute_group.test.group".to_owned(),
            r#type: GroupType::AttributeGroup,
            brief: "a public group".to_owned(),
            note: None,
            prefix: "".to_owned(),
            extends: None,
            stability: Some(Stability::Stable),
            deprecated: None,
            attributes: vec![ref0],
            span_kind: None,
            events: vec![],
            metric_name: None,
            instrument: None,
            unit: None,
            name: None,
            lineage: None,
            display_name: None,
            body: None,
            annotations: None,
            entity_associations: vec![],
            visibility: Some(weaver_semconv::v1::group::AttributeGroupVisibilitySpec::Public),
            is_v2: false,
            span_name: None,
            span_links: Vec::new(),
        };

        let registry = V1Registry {
            registry_url: "http://test/schemas/1.0.0".to_owned(),
            entity_association_origins: Default::default(),
            groups: vec![group],
        };

        let (_, v2_registry, _, _) = convert_v1_to_v2(catalog, registry, BTreeSet::new())
            .expect("Failed to convert v1 to v2");
        assert_eq!(v2_registry.attribute_groups.len(), 1);
        let group = &v2_registry.attribute_groups[0];
        assert_eq!(&*group.id, "test.group");
        assert_eq!(group.attributes.len(), 1);
        assert_eq!(group.attributes[0].base, AttributeRef(0));
        assert_eq!(
            group.attributes[0].requirement_level,
            weaver_semconv::v2::attribute::RequirementLevel::Basic(
                weaver_semconv::v2::attribute::BasicRequirementLevelSpec::Required
            )
        );
    }

    #[test]
    fn test_convert_refinement_base_missing_fails() {
        let catalog = crate::v1::catalog::Catalog::default();
        let mut lineage = crate::v1::lineage::GroupLineage::new(Provenance::new(
            SchemaUrl::new_unknown(),
            "test.yaml",
        ));
        lineage.extends_group_type = Some(GroupType::Entity);
        lineage.extends_group = None;

        let group = V1Group {
            id: "entity.missing_base".to_owned(),
            r#type: GroupType::Entity,
            brief: "entity refinement without base".to_owned(),
            note: None,
            prefix: "".to_owned(),
            extends: None,
            stability: Some(Stability::Stable),
            deprecated: None,
            attributes: vec![],
            span_kind: None,
            events: vec![],
            metric_name: None,
            instrument: None,
            unit: None,
            name: Some("missing_base".to_owned()),
            lineage: Some(lineage),
            display_name: None,
            body: None,
            annotations: None,
            entity_associations: vec![],
            visibility: None,
            is_v2: true,
            span_name: None,
            span_links: Vec::new(),
        };

        let registry = V1Registry {
            registry_url: "http://test/schemas/1.0.0".to_owned(),
            entity_association_origins: Default::default(),
            groups: vec![group],
        };

        let result = convert_v1_to_v2(catalog, registry, BTreeSet::new());
        assert!(matches!(
            result,
            Err(crate::error::Error::RefinementBaseNotFound { group_id }) if group_id == "entity.missing_base"
        ));
    }

    #[test]
    fn test_convert_attr_ref_missing_from_catalog() {
        let catalog = crate::v1::catalog::Catalog::default();
        let group = V1Group {
            id: "entity.dangling_attr".to_owned(),
            r#type: GroupType::Entity,
            brief: "entity referencing missing attr".to_owned(),
            note: None,
            prefix: "".to_owned(),
            extends: None,
            stability: Some(Stability::Stable),
            deprecated: None,
            attributes: vec![crate::v1::attribute::AttributeRef(9999)],
            span_kind: None,
            events: vec![],
            metric_name: None,
            instrument: None,
            unit: None,
            name: Some("dangling_attr".to_owned()),
            lineage: None,
            display_name: None,
            body: None,
            annotations: None,
            entity_associations: vec![],
            visibility: None,
            is_v2: false,
            span_name: None,
            span_links: Vec::new(),
        };

        let registry = V1Registry {
            registry_url: "http://test/schemas/1.0.0".to_owned(),
            entity_association_origins: Default::default(),
            groups: vec![group],
        };

        let result = convert_v1_to_v2(catalog, registry, BTreeSet::new());
        assert!(matches!(
            result,
            Err(crate::error::Error::AttributeNotFound { group_id, attr_ref })
                if group_id == "entity.dangling_attr" && attr_ref == crate::v1::attribute::AttributeRef(9999)
        ));
    }

    #[test]
    fn test_convert_unresolved_registry_all_group_types() {
        let catalog = crate::v1::catalog::Catalog::default();
        let groups = vec![
            V1Group {
                id: "metric_group.test".to_owned(),
                r#type: GroupType::MetricGroup,
                brief: "metric group".to_owned(),
                note: None,
                prefix: "".to_owned(),
                extends: None,
                stability: Some(Stability::Stable),
                deprecated: None,
                attributes: vec![],
                span_kind: None,
                events: vec![],
                metric_name: None,
                instrument: None,
                unit: None,
                name: None,
                lineage: None,
                display_name: None,
                body: None,
                annotations: None,
                entity_associations: vec![],
                visibility: None,
                is_v2: false,
                span_name: None,
                span_links: Vec::new(),
            },
            V1Group {
                id: "scope.test".to_owned(),
                r#type: GroupType::Scope,
                brief: "scope group".to_owned(),
                note: None,
                prefix: "".to_owned(),
                extends: None,
                stability: Some(Stability::Stable),
                deprecated: None,
                attributes: vec![],
                span_kind: None,
                events: vec![],
                metric_name: None,
                instrument: None,
                unit: None,
                name: None,
                lineage: None,
                display_name: None,
                body: None,
                annotations: None,
                entity_associations: vec![],
                visibility: None,
                is_v2: false,
                span_name: None,
                span_links: Vec::new(),
            },
        ];
        let registry = V1Registry {
            registry_url: "http://test/schemas/1.0.0".to_owned(),
            entity_association_origins: Default::default(),
            groups,
        };

        let (_, v2_registry, _, _) = convert_v1_to_v2(catalog, registry, BTreeSet::new())
            .expect("MetricGroup and Scope should be cleanly ignored");
        assert!(v2_registry.metrics.is_empty());
        assert!(v2_registry.spans.is_empty());
        assert!(v2_registry.events.is_empty());
        assert!(v2_registry.entities.is_empty());
    }

    #[test]
    fn test_convert_attribute_lineage_source_group_provenance() {
        let mut builder = crate::v1::catalog::test_utils::CatalogBuilder::default();
        let ref0 = builder.add(
            V1Attribute {
                name: "source.attr".to_owned(),
                r#type: weaver_semconv::v1::attribute::AttributeType::PrimitiveOrArray(
                    weaver_semconv::v1::attribute::PrimitiveOrArrayTypeSpec::String,
                ),
                brief: "".to_owned(),
                examples: None,
                tag: None,
                requirement_level: weaver_semconv::v1::attribute::RequirementLevel::Basic(
                    weaver_semconv::v1::attribute::BasicRequirementLevelSpec::Required,
                ),
                sampling_relevant: None,
                note: "".to_owned(),
                stability: Some(Stability::Stable),
                deprecated: None,
                prefix: false,
                tags: None,
                annotations: None,
                value: None,
                role: None,
            },
            None,
        );
        let catalog = builder.build();

        let group_provenance = Provenance::new(
            SchemaUrl::try_from_name_version("main", "1.0.0").unwrap(),
            "source_group.yaml",
        );
        let mut lineage = crate::v1::lineage::GroupLineage::new(group_provenance);
        let attr_lineage = crate::v1::lineage::AttributeLineage::new("span.my_group");
        lineage.add_attribute_lineage("source.attr".to_owned(), attr_lineage);

        let group = V1Group {
            id: "span.my_group".to_owned(),
            r#type: GroupType::Span,
            brief: "span with source attribute".to_owned(),
            note: None,
            prefix: "".to_owned(),
            extends: None,
            stability: Some(Stability::Stable),
            deprecated: None,
            attributes: vec![ref0],
            span_kind: None,
            events: vec![],
            metric_name: None,
            instrument: None,
            unit: None,
            name: Some("my_group".to_owned()),
            lineage: Some(lineage),
            display_name: None,
            body: None,
            annotations: None,
            entity_associations: vec![],
            visibility: None,
            is_v2: false,
            span_name: None,
            span_links: Vec::new(),
        };

        let registry = V1Registry {
            registry_url: "http://test/schemas/1.0.0".to_owned(),
            entity_association_origins: Default::default(),
            groups: vec![group],
        };

        let (attrs, _, _, _) = convert_v1_to_v2(catalog, registry, BTreeSet::new())
            .expect("Failed to convert v1 to v2");
        assert_eq!(attrs.len(), 1);
        assert_eq!(attrs[0].provenance.path, "source_group.yaml");
    }

    #[test]
    fn test_convert_v1_to_v2_with_deprecation_and_diff() {
        use weaver_semconv::deprecated::Deprecated;
        use weaver_version::schema_changes::SchemaItemChange;

        let mut builder = crate::v1::catalog::test_utils::CatalogBuilder::default();
        let attr_ref = builder.add(
            V1Attribute {
                name: "http.status_code".to_owned(),
                r#type: weaver_semconv::v1::attribute::AttributeType::PrimitiveOrArray(
                    weaver_semconv::v1::attribute::PrimitiveOrArrayTypeSpec::Int,
                ),
                brief: "Status code".to_owned(),
                examples: None,
                tag: None,
                requirement_level: weaver_semconv::v1::attribute::RequirementLevel::Basic(
                    weaver_semconv::v1::attribute::BasicRequirementLevelSpec::Required,
                ),
                sampling_relevant: None,
                note: "".to_owned(),
                stability: Some(Stability::Stable),
                deprecated: None,
                prefix: false,
                tags: None,
                annotations: None,
                value: None,
                role: None,
            },
            None,
        );
        let catalog = builder.build();

        let baseline_group = V1Group {
            id: "metric.http.server.duration".to_owned(),
            r#type: GroupType::Metric,
            brief: "Duration".to_owned(),
            note: None,
            prefix: "".to_owned(),
            extends: None,
            stability: Some(Stability::Stable),
            deprecated: None,
            name: None,
            lineage: None,
            display_name: None,
            attributes: vec![attr_ref],
            span_kind: None,
            events: vec![],
            metric_name: Some("http.server.duration".to_owned()),
            instrument: Some(V1InstrumentSpec::Histogram),
            unit: Some("ms".to_owned()),
            body: None,
            annotations: None,
            entity_associations: vec![],
            visibility: None,
            is_v2: false,
            span_name: None,
            span_links: Vec::new(),
        };

        let mut latest_group = baseline_group.clone();
        latest_group.deprecated = Some(Deprecated::Renamed {
            renamed_to: "http.server.request.duration".to_owned(),
            note: Some("Renamed in v1.1".to_owned()),
        });

        let v1_baseline = V1ResolvedSchema {
            file_format: V1_RESOLVED_FILE_FORMAT.to_owned(),
            schema_url: "http://test/schemas/1.0.0".to_owned(),
            registry_id: "test".to_owned(),
            catalog: catalog.clone(),
            registry: V1Registry {
                registry_url: "http://test/registry/1.0.0".to_owned(),
                entity_association_origins: Default::default(),
                groups: vec![baseline_group],
            },
            instrumentation_library: None,
            resource: None,
            dependencies: Default::default(),
            versions: None,
            registry_manifest: None,
        };

        let v1_latest = V1ResolvedSchema {
            file_format: V1_RESOLVED_FILE_FORMAT.to_owned(),
            schema_url: "http://test/schemas/1.1.0".to_owned(),
            registry_id: "test".to_owned(),
            catalog,
            registry: V1Registry {
                registry_url: "http://test/registry/1.1.0".to_owned(),
                entity_association_origins: Default::default(),
                groups: vec![latest_group],
            },
            instrumentation_library: None,
            resource: None,
            dependencies: Default::default(),
            versions: None,
            registry_manifest: None,
        };

        // Convert both V1 schemas to V2
        let v2_baseline: V2ResolvedSchema = v1_baseline
            .try_into()
            .expect("Failed to convert baseline v1 to v2");
        let v2_latest: V2ResolvedSchema = v1_latest
            .try_into()
            .expect("Failed to convert latest v1 to v2");

        // Verify deprecation is preserved through conversion
        assert_eq!(v2_baseline.registry.metrics.len(), 1);
        assert!(v2_baseline.registry.metrics[0].common.deprecated.is_none());

        assert_eq!(v2_latest.registry.metrics.len(), 1);
        assert!(matches!(
            &v2_latest.registry.metrics[0].common.deprecated,
            Some(weaver_semconv::v2::deprecated::Deprecated::Renamed { renamed_to, .. }) if renamed_to == "http.server.request.duration"
        ));

        // Diffing converted V2 schemas detects the rename
        let diff = v2_latest.diff(&v2_baseline);
        assert_eq!(diff.registry.metric_changes.len(), 1);
        match &diff.registry.metric_changes[0] {
            SchemaItemChange::Renamed {
                old_name, new_name, ..
            } => {
                assert_eq!(old_name, "http.server.duration");
                assert_eq!(new_name, "http.server.request.duration");
            }
            other => panic!("Expected Renamed change, got {other:?}"),
        }

        // When deprecation is identical across baseline and latest, diff detects 0 changes
        let same_diff = v2_latest.diff(&v2_latest);
        assert!(same_diff.registry.metric_changes.is_empty());
    }

    #[test]
    fn test_convert_v1_to_v2_missing_metric_fields() {
        let catalog = V1Catalog::default();
        let metric_group_missing_name = V1Group {
            id: "metric.test".to_owned(),
            r#type: GroupType::Metric,
            brief: "Test metric".to_owned(),
            note: None,
            prefix: String::new(),
            extends: None,
            stability: None,
            deprecated: None,
            attributes: vec![],
            span_kind: None,
            events: vec![],
            metric_name: None,
            instrument: Some(weaver_semconv::v1::group::InstrumentSpec::Counter),
            unit: Some("1".to_owned()),
            name: None,
            lineage: None,
            display_name: None,
            body: None,
            annotations: None,
            entity_associations: vec![],
            visibility: None,
            is_v2: false,
            span_name: None,
            span_links: Vec::new(),
        };

        let v1_schema = V1ResolvedSchema {
            file_format: V1_RESOLVED_FILE_FORMAT.to_owned(),
            schema_url: "http://test/schemas/1.0.0".to_owned(),
            registry_id: "test".to_owned(),
            catalog,
            registry: V1Registry {
                registry_url: "http://test/registry/1.0.0".to_owned(),
                entity_association_origins: Default::default(),
                groups: vec![metric_group_missing_name],
            },
            instrumentation_library: None,
            resource: None,
            dependencies: Default::default(),
            versions: None,
            registry_manifest: None,
        };

        let result: Result<V2ResolvedSchema, _> = v1_schema.try_into();
        assert!(matches!(
            result,
            Err(crate::error::Error::MissingMetricField {
                field: "metric_name",
                ..
            })
        ));
    }

    #[test]
    fn test_v2_catalog_builder_deterministic_sorting() {
        use weaver_semconv::v2::attribute::{AttributeType, PrimitiveOrArrayTypeSpec};
        use weaver_semconv::v2::stability::Stability;

        let attr1 = V2Attribute {
            key: "server.port".to_owned(),
            r#type: AttributeType::PrimitiveOrArray(PrimitiveOrArrayTypeSpec::Int),
            examples: None,
            common: CommonFields {
                brief: "Server port".to_owned(),
                note: None,
                stability: Stability::Stable,
                deprecated: None,
                annotations: Default::default(),
            },
            provenance: Default::default(),
        };

        let attr2 = V2Attribute {
            key: "server.address".to_owned(),
            r#type: AttributeType::PrimitiveOrArray(PrimitiveOrArrayTypeSpec::String),
            examples: None,
            common: CommonFields {
                brief: "Server address".to_owned(),
                note: None,
                stability: Stability::Stable,
                deprecated: None,
                annotations: Default::default(),
            },
            provenance: Default::default(),
        };

        let builder1 = V2CatalogBuilder::from_attributes([attr1.clone(), attr2.clone()], []);
        let builder2 = V2CatalogBuilder::from_attributes([attr2.clone(), attr1.clone()], []);

        let list1: Vec<_> = builder1.into();
        let list2: Vec<_> = builder2.into();

        assert_eq!(list1, list2);
        assert_eq!(list1[0].key, "server.address");
        assert_eq!(list1[1].key, "server.port");
    }

    #[test]
    fn test_lookup_defaults_missing_stability() {
        use weaver_semconv::v1::attribute::{BasicRequirementLevelSpec, RequirementLevel};
        use weaver_semconv::v2::attribute::{AttributeType, PrimitiveOrArrayTypeSpec};
        use weaver_semconv::v2::stability::Stability;

        let key = "test.key".to_owned();
        let atype = AttributeType::PrimitiveOrArray(PrimitiveOrArrayTypeSpec::String);
        let attr = V2Attribute {
            key: key.clone(),
            r#type: atype,
            examples: None,
            common: CommonFields {
                brief: "brief".to_owned(),
                note: Some("note".to_owned()),
                // What `convert_v1_to_v2` stores for an attribute with no stability.
                stability: Stability::default(),
                deprecated: None,
                annotations: BTreeMap::new(),
            },
            provenance: Default::default(),
        };
        let catalog = V2CatalogBuilder::from_attributes([attr], []);

        let result = catalog.convert_ref(&V1Attribute {
            name: key,
            r#type: weaver_semconv::v1::attribute::AttributeType::PrimitiveOrArray(
                weaver_semconv::v1::attribute::PrimitiveOrArrayTypeSpec::String,
            ),
            brief: "brief".to_owned(),
            examples: None,
            tag: None,
            requirement_level: RequirementLevel::Basic(BasicRequirementLevelSpec::Required),
            sampling_relevant: Some(true),
            note: "note".to_owned(),
            stability: None,
            deprecated: None,
            prefix: false,
            tags: None,
            annotations: None,
            value: None,
            role: None,
        });
        assert!(result.is_some());
    }

    #[test]
    fn test_lookup_works_and_matches_annotations() {
        use weaver_semconv::v1::attribute::{BasicRequirementLevelSpec, RequirementLevel};
        use weaver_semconv::v2::attribute::{AttributeType, PrimitiveOrArrayTypeSpec};
        use weaver_semconv::v2::stability::Stability;

        let key = "test.key".to_owned();
        let atype = AttributeType::PrimitiveOrArray(PrimitiveOrArrayTypeSpec::String);
        let brief = "brief".to_owned();
        let note = "note".to_owned();
        let stability = Stability::Stable;
        let annotations = BTreeMap::new();
        let attr = V2Attribute {
            key: key.clone(),
            r#type: atype,
            examples: None,
            common: CommonFields {
                brief: brief.clone(),
                note: Some(note.clone()),
                stability: stability.clone(),
                deprecated: None,
                annotations: annotations.clone(),
            },
            provenance: Default::default(),
        };
        let catalog = V2CatalogBuilder::from_attributes([attr], []);

        let result = catalog.convert_ref(&V1Attribute {
            name: key.clone(),
            r#type: weaver_semconv::v1::attribute::AttributeType::PrimitiveOrArray(
                weaver_semconv::v1::attribute::PrimitiveOrArrayTypeSpec::String,
            ),
            brief: brief.clone(),
            examples: None,
            tag: None,
            requirement_level: RequirementLevel::Basic(BasicRequirementLevelSpec::Required),
            sampling_relevant: Some(true),
            note: note.clone(),
            stability: Some(weaver_semconv::v1::stability::Stability::from(
                stability.clone(),
            )),
            deprecated: None,
            prefix: false,
            tags: None,
            annotations: Some(annotations),
            value: None,
            role: None,
        });
        assert!(result.is_some());

        // Make sure None annotations matches empty annotations.
        let result2 = catalog.convert_ref(&V1Attribute {
            name: key,
            r#type: weaver_semconv::v1::attribute::AttributeType::PrimitiveOrArray(
                weaver_semconv::v1::attribute::PrimitiveOrArrayTypeSpec::String,
            ),
            brief,
            examples: None,
            tag: None,
            requirement_level: RequirementLevel::Basic(BasicRequirementLevelSpec::Required),
            sampling_relevant: Some(true),
            note,
            stability: Some(stability.into()),
            deprecated: None,
            prefix: false,
            tags: None,
            annotations: None,
            value: None,
            role: None,
        });
        assert!(result2.is_some());
    }

    #[test]
    fn test_v1_deprecated_stability_attribute_conversion() {
        #[allow(deprecated)]
        let deprecated_v1 = Stability::Deprecated;

        let catalog = V1Catalog::new(
            vec![V1Attribute {
                name: "legacy.deprecated.attr".to_owned(),
                r#type: weaver_semconv::v1::attribute::AttributeType::PrimitiveOrArray(
                    weaver_semconv::v1::attribute::PrimitiveOrArrayTypeSpec::String,
                ),
                brief: "A legacy deprecated attribute".to_owned(),
                examples: None,
                tag: None,
                requirement_level: weaver_semconv::v1::attribute::RequirementLevel::Basic(
                    weaver_semconv::v1::attribute::BasicRequirementLevelSpec::Recommended,
                ),
                sampling_relevant: None,
                note: String::new(),
                stability: Some(deprecated_v1.clone()),
                deprecated: None,
                prefix: false,
                tags: None,
                annotations: None,
                value: None,
                role: None,
            }],
            Default::default(),
        );

        let registry = V1Registry {
            registry_url: "https://opentelemetry.io/schemas/1.0.0".to_owned(),
            groups: vec![V1Group {
                id: "span.legacy.test".to_owned(),
                r#type: GroupType::Span,
                brief: "Legacy span".to_owned(),
                note: None,
                prefix: String::new(),
                extends: None,
                stability: Some(deprecated_v1),
                deprecated: None,
                attributes: vec![V1AttributeRef(0)],
                span_kind: Some(weaver_semconv::v1::group::SpanKindSpec::Internal),
                events: vec![],
                metric_name: None,
                instrument: None,
                unit: None,
                name: Some("legacy.span".to_owned()),
                lineage: None,
                display_name: None,
                body: None,
                annotations: None,
                entity_associations: vec![],
                visibility: None,
                is_v2: false,
                span_name: None,
                span_links: Vec::new(),
            }],
            entity_association_origins: Default::default(),
        };

        let v1_schema = V1ResolvedSchema {
            file_format: "1.0.0".to_owned(),
            schema_url: "https://opentelemetry.io/schemas/1.0.0".to_owned(),
            registry_id: "test".to_owned(),
            registry,
            catalog,
            resource: None,
            instrumentation_library: None,
            dependencies: BTreeSet::new(),
            versions: None,
            registry_manifest: None,
        };

        let v2_schema = V2ResolvedSchema::try_from(v1_schema)
            .expect("V1 schema with Stability::Deprecated should convert cleanly to V2");

        assert_eq!(v2_schema.attribute_catalog.len(), 1);
        let attr = &v2_schema.attribute_catalog[0];
        assert_eq!(attr.key, "legacy.deprecated.attr");
        assert_eq!(
            attr.common.stability,
            weaver_semconv::v2::stability::Stability::Development
        );
        assert_eq!(
            attr.common.deprecated,
            Some(weaver_semconv::v2::deprecated::Deprecated::Uncategorized {
                note: "converted from no-note legacy V1 deprecation".to_owned(),
            })
        );

        assert_eq!(v2_schema.registry.spans.len(), 1);
        let span = &v2_schema.registry.spans[0];
        assert_eq!(
            span.common.stability,
            weaver_semconv::v2::stability::Stability::Development
        );
        assert_eq!(
            span.common.deprecated,
            Some(weaver_semconv::v2::deprecated::Deprecated::Uncategorized {
                note: "converted from no-note legacy V1 deprecation".to_owned(),
            })
        );
        assert_eq!(span.attributes.len(), 1);
        assert_eq!(span.attributes[0].base.0, 0);
    }
}
