// SPDX-License-Identifier: Apache-2.0

//! V2 entities require identity, so V1 entities without identity attributes become public
//! attribute groups when resolving for V2.
//!
//! Only base entities (no `extends`) are converted. Refining a converted entity fails when
//! converting to V2.

use std::collections::HashSet;

use weaver_resolved_schema::convert::v2_namespace_id;
use weaver_resolved_schema::v1::registry::Group;
use weaver_resolved_schema::v1::ResolvedTelemetrySchema;
use weaver_semconv::v1::attribute::AttributeRole;
use weaver_semconv::v1::entity_association::EntityAssociation;
use weaver_semconv::v1::group::{AttributeGroupVisibilitySpec, GroupType};

use crate::error::Error;
use crate::v1::registry::check_v2_signal_id_collisions;

/// Converts base V1 entities without identity in a resolved V1 schema.
///
/// When `is_root` is `false` (an upstream dependency), any `entity_associations`
/// in that same dependency referencing the converted entities are dropped with a
/// warning so unmodified dependencies continue to resolve under V2.
pub(crate) fn convert_entities_without_identity(
    schema: &mut ResolvedTelemetrySchema,
    is_root: bool,
) -> Vec<Error> {
    let catalog = &schema.catalog;
    let mut warnings = vec![];
    let mut converted = HashSet::new();
    let mut converted_entity_names = HashSet::new();
    for g in schema
        .registry
        .groups
        .iter_mut()
        .filter(|g| g.r#type == GroupType::Entity && !g.is_v2 && extends_group(g).is_none())
    {
        let has_identity = g
            .attributes
            .iter()
            .filter_map(|ar| catalog.attribute(ar))
            .any(|a| a.role == Some(AttributeRole::Identifying));
        if has_identity {
            continue;
        }
        if let Some(entity_name) = v2_namespace_id(g) {
            let _ = converted_entity_names.insert(entity_name.to_string());
        }
        g.r#type = GroupType::AttributeGroup;
        g.visibility = Some(AttributeGroupVisibilitySpec::Public);
        let _ = converted.insert(g.id.clone());
        warnings.push(Error::EntityConvertedToAttributeGroup {
            group_id: g.id.clone(),
            provenance: g.provenance().map(Box::new),
        });
    }
    if !is_root && !converted_entity_names.is_empty() {
        for g in schema.registry.groups.iter_mut() {
            if g.entity_associations.is_empty() {
                continue;
            }
            let mut dropped = Vec::new();
            let old = std::mem::take(&mut g.entity_associations);
            g.entity_associations = old
                .into_iter()
                .filter_map(|assoc| {
                    prune_entity_association(assoc, &converted_entity_names, &mut dropped)
                })
                .collect();
            if dropped.is_empty() {
                continue;
            }
            let mut seen = HashSet::new();
            for entity_type in dropped {
                if !seen.insert(entity_type.clone()) {
                    continue;
                }
                if let Some(origins) = schema.registry.entity_association_origins.get_mut(&g.id) {
                    let _ = origins.remove(&entity_type);
                }
                warnings.push(Error::EntityAssociationDropped {
                    group_id: g.id.clone(),
                    entity_type,
                    provenance: g.provenance().map(Box::new),
                });
            }
        }
    }
    let mut collisions = vec![];
    check_v2_signal_id_collisions(&schema.registry, &mut collisions);
    warnings.extend(collisions.into_iter().filter(|e| {
        matches!(e, Error::CollidingV2SignalId { group_ids, .. }
            if group_ids.iter().any(|id| converted.contains(id)))
    }));
    warnings
}

fn prune_entity_association(
    assoc: EntityAssociation,
    drop: &HashSet<String>,
    dropped: &mut Vec<String>,
) -> Option<EntityAssociation> {
    match assoc {
        EntityAssociation::Ref(name) => {
            if drop.contains(&name) {
                dropped.push(name);
                None
            } else {
                Some(EntityAssociation::Ref(name))
            }
        }
        EntityAssociation::OneOf { one_of } => {
            let mut kept: Vec<_> = one_of
                .into_iter()
                .filter_map(|item| prune_entity_association(item, drop, dropped))
                .collect();
            match kept.len() {
                0 => None,
                1 => kept.pop(),
                _ => Some(EntityAssociation::OneOf { one_of: kept }),
            }
        }
        EntityAssociation::AllOf { all_of } => {
            let mut kept: Vec<_> = all_of
                .into_iter()
                .filter_map(|item| prune_entity_association(item, drop, dropped))
                .collect();
            match kept.len() {
                0 => None,
                1 => kept.pop(),
                _ => Some(EntityAssociation::AllOf { all_of: kept }),
            }
        }
    }
}

fn extends_group(g: &Group) -> Option<&String> {
    g.lineage.as_ref()?.extends_group.as_ref()
}
