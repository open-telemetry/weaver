// SPDX-License-Identifier: Apache-2.0

//! Shared, version-neutral refinement inheritance and validation rules.

use std::collections::{HashMap, HashSet};
use weaver_semconv::provenance::Provenance;

use crate::error::{AttributeRole, Error};

/// Merge fields independently, preserving explicit clears until after inheritance.
pub(crate) fn inherit_span_name_fields<T: Clone>(
    templates: Option<Vec<T>>,
    note: Option<String>,
    parent_templates: &[T],
    parent_note: &Option<String>,
    signal_name: &str,
    provenance: Option<&Provenance>,
) -> Result<(Vec<T>, Option<String>), Error> {
    let templates = templates.unwrap_or_else(|| parent_templates.to_vec());
    let note = note
        .or_else(|| parent_note.clone())
        .filter(|s| !s.is_empty());
    if templates.is_empty() && note.is_none() {
        return Err(Error::EmptySpanName {
            signal_name: signal_name.to_owned(),
            provenance: provenance.cloned().map(Box::new),
        });
    }
    Ok((templates, note))
}

/// Validates attribute `unref` entries against parent and refinement constraints.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub(crate) fn validate_attribute_unrefs<'a>(
    signal_type: &str,
    refinement_id: &str,
    parent_ref: &str,
    unrefs: impl IntoIterator<Item = &'a str>,
    parent_attr_keys: &HashSet<String>,
    parent_required_keys: &HashSet<String>,
    parent_identifying_keys: &HashSet<String>,
    local_attr_keys: &HashSet<String>,
    included_group_attrs: &HashMap<String, String>,
    provenance: Option<&Provenance>,
) -> Vec<Error> {
    let mut seen = HashSet::new();
    let mut errors = Vec::new();

    for key in unrefs {
        let reason = if !seen.insert(key) {
            "duplicate unref entry".to_owned()
        } else if local_attr_keys.contains(key) {
            "the attribute is also explicitly referenced by this refinement".to_owned()
        } else if let Some(source) = included_group_attrs.get(key) {
            format!("the attribute is also included by ref_group `{source}`")
        } else if parent_identifying_keys.contains(key) {
            format!("the attribute identifies entity `{parent_ref}`; refinements must preserve identity")
        } else if parent_required_keys.contains(key) {
            format!("the attribute is required by `{parent_ref}`")
        } else if !parent_attr_keys.contains(key) {
            format!("the attribute is not inherited from `{parent_ref}`")
        } else {
            continue;
        };

        errors.push(Error::InvalidAttributeUnref {
            signal_type: signal_type.to_owned(),
            signal_name: refinement_id.to_owned(),
            attribute_key: key.to_owned(),
            reason,
            provenance: provenance.cloned().map(Box::new),
        });
    }

    errors
}

/// Validates that an entity refinement preserves its parent's identifying attribute set.
#[must_use]
pub(crate) fn validate_entity_identity_refinements<'a>(
    refinement_id: &str,
    parent_ref: &str,
    parent_identifying_keys: &HashSet<String>,
    refined_roles: impl IntoIterator<Item = (&'a str, AttributeRole)>,
    provenance: Option<&Provenance>,
) -> Vec<Error> {
    if parent_identifying_keys.is_empty() {
        return vec![Error::EntityRefinementWithoutIdentity {
            signal_type: "entity".to_owned(),
            signal_name: refinement_id.to_owned(),
            r#ref: parent_ref.to_owned(),
            provenance: provenance.cloned().map(Box::new),
        }];
    }

    refined_roles
        .into_iter()
        .filter_map(|(key, role)| {
            let changes_identity = match role {
                AttributeRole::Identifying => !parent_identifying_keys.contains(key),
                AttributeRole::Descriptive => parent_identifying_keys.contains(key),
            };
            changes_identity.then(|| Error::EntityRefinementChangedIdentity {
                signal_type: "entity".to_owned(),
                signal_name: refinement_id.to_owned(),
                r#ref: parent_ref.to_owned(),
                attribute_key: key.to_owned(),
                role,
                provenance: provenance.cloned().map(Box::new),
            })
        })
        .collect()
}
