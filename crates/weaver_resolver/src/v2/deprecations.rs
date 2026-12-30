// SPDX-License-Identifier: Apache-2.0

//! Validates `deprecated.renamed_to` targets.

use std::collections::BTreeMap;
use weaver_common::error::handle_errors;
use weaver_semconv::provenance::Provenance;
use weaver_semconv::v2::deprecated::Deprecated;
use weaver_semconv::v2::signal_id::SignalId;
use weaver_semconv::v2::CommonFields;
use weaver_semconv::YamlValue;

use super::dependency::V2Dependencies;
use super::index::{Index, Indexed};
use super::signals::SignalKind;
use crate::error::Error;
use crate::graph::chosen_versions::SchemaCacheLookup;
use crate::graph::exclusion::is_excluded;

/// Checks that every local `renamed_to` points at a definition of the same signal or attribute,
/// either local or from a dependency. Refinements may also be renamed to refinements.
pub(crate) fn validate_renamed_to_targets<C: SchemaCacheLookup>(
    index: &Index,
    deps: &V2Dependencies,
    cache_lookup: &C,
) -> Result<(), Error> {
    let mut errors = Vec::new();

    for (key, def) in index.attributes() {
        let source = Meta::of(&def.item.common);
        let Some(target) = source.renamed_to() else {
            continue;
        };
        let local_target = index
            .attributes()
            .get(target)
            .map(|t| Meta::of(&t.item.common));
        let not_found = |upgraded_url| Error::AttributeRenamedToTargetNotFound {
            attribute_key: key.clone(),
            renamed_to: target.to_owned(),
            upgraded_url,
            provenance: Some(Box::new(def.provenance.clone())),
        };
        if check_local(
            None,
            key,
            target,
            &source,
            local_target,
            &def.provenance,
            &mut errors,
        ) {
            continue;
        }
        match deps.lookup_attribute(target, cache_lookup) {
            Ok(Some(_)) => {}
            Ok(None) => errors.push(not_found(None)),
            Err(Error::AttributeNotFoundInUpgradedSchema { upgraded_url, .. }) => {
                errors.push(not_found(Some(upgraded_url)));
            }
            Err(e) => errors.push(e),
        }
    }

    let mut ctx = SignalCheck {
        deps,
        cache_lookup,
        errors: &mut errors,
    };
    ctx.check_kind(
        SignalKind::Metric,
        index.metrics(),
        |m| Meta::of(&m.common),
        index.metric_refinements(),
        |r| Meta::new(&r.deprecated, &r.annotations),
    );
    ctx.check_kind(
        SignalKind::Span,
        index.spans(),
        |s| Meta::of(&s.common),
        index.span_refinements(),
        |r| Meta::new(&r.deprecated, &r.annotations),
    );
    ctx.check_kind(
        SignalKind::Event,
        index.events(),
        |e| Meta::of(&e.common),
        index.event_refinements(),
        |r| Meta::new(&r.deprecated, &r.annotations),
    );
    ctx.check_kind(
        SignalKind::Entity,
        index.entities(),
        |e| Meta::of(&e.common),
        index.entity_refinements(),
        |r| Meta::new(&r.deprecated, &r.annotations),
    );

    handle_errors(errors)
}

/// The fields of a definition relevant to rename checks.
struct Meta<'a> {
    deprecated: &'a Option<Deprecated>,
    annotations: &'a BTreeMap<String, YamlValue>,
}

impl<'a> Meta<'a> {
    fn new(
        deprecated: &'a Option<Deprecated>,
        annotations: &'a BTreeMap<String, YamlValue>,
    ) -> Self {
        Self {
            deprecated,
            annotations,
        }
    }

    fn of(common: &'a CommonFields) -> Self {
        Self::new(&common.deprecated, &common.annotations)
    }

    fn renamed_to(&self) -> Option<&'a str> {
        match self.deprecated {
            Some(Deprecated::Renamed { renamed_to, .. }) => Some(renamed_to),
            _ => None,
        }
    }
}

/// Reports self-renames and renames to excluded local definitions. Returns `true` when no
/// dependency lookup is needed. `signal_type` is `None` for attributes.
#[allow(clippy::too_many_arguments)]
fn check_local(
    signal_type: Option<&str>,
    id: &str,
    target: &str,
    source: &Meta<'_>,
    local_target: Option<Meta<'_>>,
    provenance: &Provenance,
    errors: &mut Vec<Error>,
) -> bool {
    if id == target {
        let provenance = Some(Box::new(provenance.clone()));
        errors.push(match signal_type {
            Some(signal_type) => Error::RenamedToItself {
                signal_type: signal_type.to_owned(),
                signal_name: id.to_owned(),
                provenance,
            },
            None => Error::AttributeRenamedToItself {
                attribute_key: id.to_owned(),
                provenance,
            },
        });
        return true;
    }
    let Some(local_target) = local_target else {
        return false;
    };
    if is_excluded(local_target.annotations) && !is_excluded(source.annotations) {
        let provenance = Some(Box::new(provenance.clone()));
        errors.push(match signal_type {
            Some(signal_type) => Error::ReferencesExcludedDefinition {
                r#ref: target.to_owned(),
                ref_signal_type: signal_type.to_owned(),
                signal_type: signal_type.to_owned(),
                signal_name: id.to_owned(),
                provenance,
            },
            None => Error::AttributeRenamedToExcluded {
                attribute_key: id.to_owned(),
                renamed_to: target.to_owned(),
                provenance,
            },
        });
    }
    true
}

struct SignalCheck<'a, 'e, C> {
    deps: &'a V2Dependencies,
    cache_lookup: &'a C,
    errors: &'e mut Vec<Error>,
}

impl<C: SchemaCacheLookup> SignalCheck<'_, '_, C> {
    /// Bases may only be renamed to bases; refinements may be renamed to bases or refinements.
    fn check_kind<B, R>(
        &mut self,
        kind: SignalKind,
        bases: &BTreeMap<SignalId, Indexed<B>>,
        base_meta: impl Fn(&B) -> Meta<'_>,
        refinements: &BTreeMap<SignalId, Indexed<R>>,
        refinement_meta: impl Fn(&R) -> Meta<'_>,
    ) {
        let local_base = |id: &SignalId| bases.get(id).map(|t| base_meta(&t.item));
        let local_any = |id: &SignalId| {
            local_base(id).or_else(|| refinements.get(id).map(|t| refinement_meta(&t.item)))
        };
        for (id, indexed) in bases {
            self.check(
                kind,
                id,
                indexed,
                base_meta(&indexed.item),
                &local_base,
                false,
            );
        }
        for (id, indexed) in refinements {
            self.check(
                kind,
                id,
                indexed,
                refinement_meta(&indexed.item),
                &local_any,
                true,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check<'m, T>(
        &mut self,
        kind: SignalKind,
        id: &SignalId,
        indexed: &Indexed<T>,
        source: Meta<'_>,
        local_target: &dyn Fn(&SignalId) -> Option<Meta<'m>>,
        allow_refinement_target: bool,
    ) {
        let Some(target) = source.renamed_to() else {
            return;
        };
        let target_id = SignalId::from(target);
        if check_local(
            Some(kind.as_str()),
            id.as_ref(),
            target,
            &source,
            local_target(&target_id),
            &indexed.provenance,
            self.errors,
        ) {
            return;
        }
        let not_found = |upgraded_url| Error::RenamedToTargetNotFound {
            signal_type: kind.as_str().to_owned(),
            signal_name: id.to_string(),
            renamed_to: target.to_owned(),
            upgraded_url,
            provenance: Some(Box::new(indexed.provenance.clone())),
        };
        // The dependency lookup also matches refinement ids, which resolve to their parent.
        match self.deps.lookup_signal(
            kind,
            target,
            id.as_ref(),
            Some(&indexed.provenance),
            self.cache_lookup,
        ) {
            Ok(s) if allow_refinement_target || *s.payload.id() == target_id => {}
            Ok(_)
            | Err(Error::UnresolvedRefinementParent { .. })
            | Err(Error::InvalidRefinement { .. }) => self.errors.push(not_found(None)),
            Err(Error::SignalNotFoundInUpgradedSchema { upgraded_url, .. }) => {
                self.errors.push(not_found(Some(upgraded_url)));
            }
            Err(e) => self.errors.push(e),
        }
    }
}
