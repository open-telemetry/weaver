// SPDX-License-Identifier: Apache-2.0

//! Tests for refinements that refine other refinements.

use weaver_common::vdir::VirtualDirectoryPath;
use weaver_resolved_schema::v2::attribute::AttributeRef;
use weaver_resolved_schema::v2::catalog::AttributeCatalog;

use super::*;
use crate::graph::exclusion::is_excluded;

const BASE: &str = r#"
file_format: definition/2
attributes:
  - {key: test.req, type: string, brief: Required, stability: stable}
  - {key: test.opt, type: string, brief: Optional, stability: stable}
  - {key: test.mid, type: string, brief: Mid, stability: stable}
  - {key: test.id, type: string, brief: Identity, stability: stable}
spans:
  - type: span_base
    requirement_level: recommended
    kind: client
    name: {note: Base name}
    brief: Base span
    stability: stable
    attributes:
      - ref: test.req
        requirement_level: required
      - ref: test.opt
metrics:
  - name: metric_base
    requirement_level: recommended
    instrument: counter
    unit: '1'
    brief: Base metric
    stability: stable
    attributes:
      - ref: test.req
        requirement_level: required
      - ref: test.opt
events:
  - name: event_base
    requirement_level: recommended
    brief: Base event
    stability: stable
    attributes:
      - ref: test.req
        requirement_level: required
      - ref: test.opt
entities:
  - type: entity_base
    requirement_level: recommended
    brief: Base entity
    stability: stable
    identity:
      - ref: test.id
    description:
      - ref: test.req
        requirement_level: required
      - ref: test.opt
"#;

const KINDS: [&str; 4] = ["span", "metric", "event", "entity"];

fn attrs_field(kind: &str) -> &'static str {
    if kind == "entity" {
        "description"
    } else {
        "attributes"
    }
}

/// Mid refines the base signal with `entries`.
fn mid(kind: &str, entries: &str) -> String {
    let field = attrs_field(kind);
    format!(
        "\n{kind}_refinements:\n  - id: {kind}.mid\n    ref: {kind}_base\n    brief: Mid brief\n    {field}:\n{entries}\n"
    )
}

/// Mid refines the base signal with `mid_entries`; leaf refines mid with `leaf_entries`.
fn chain(kind: &str, mid_entries: &str, leaf_entries: &str) -> String {
    let field = attrs_field(kind);
    format!(
        "{}  - id: {kind}.leaf\n    ref: mid\n    {field}:\n{leaf_entries}\n",
        mid(kind, mid_entries)
    )
}

fn resolve_with(
    loaded: LoadedSemconvRegistry,
    target: ResolutionTarget,
) -> Result<V2Schema, Error> {
    let resolved = WeaverResolver::new(WeaverResolverConfig {
        target,
        ..Default::default()
    })
    .resolve_loaded(loaded)
    .into_result_failing_non_fatal()?;
    Ok(match Arc::unwrap_or_clone(resolved) {
        WeaverResolvedSchema::V1(v1) => V2Schema::try_from(v1).expect("V1 converts to V2"),
        WeaverResolvedSchema::V2(v2) => v2,
    })
}

fn resolve_all_targets(yaml: &str) -> Vec<Result<V2Schema, Error>> {
    [ResolutionTarget::V1, ResolutionTarget::V2]
        .into_iter()
        .map(|target| {
            resolve_with(
                LoadedSemconvRegistry::create_from_string(yaml).expect("valid registry"),
                target,
            )
        })
        .collect()
}

/// Base signal id, brief, and sorted attribute keys of refinement `id`.
fn refinement(schema: &V2Schema, kind: &str, id: &str) -> (String, String, Vec<String>) {
    let catalog = &schema.attribute_catalog;
    let key = |r: &AttributeRef| catalog.attribute(r).expect("in catalog").key.clone();
    let id_matches = |rid: &str| rid == id || rid == format!("{kind}.{id}");
    let r = &schema.refinements;
    let (base, brief, mut keys): (String, String, Vec<String>) = match kind {
        "span" => {
            let s = &r
                .spans
                .iter()
                .find(|s| id_matches(&s.id))
                .expect("span")
                .span;
            let keys = s.attributes.iter().map(|a| key(&a.base)).collect();
            (s.r#type.to_string(), s.common.brief.clone(), keys)
        }
        "metric" => {
            let m = &r
                .metrics
                .iter()
                .find(|m| id_matches(&m.id))
                .expect("metric")
                .metric;
            let keys = m.attributes.iter().map(|a| key(&a.base)).collect();
            (m.name.to_string(), m.common.brief.clone(), keys)
        }
        "event" => {
            let e = &r
                .events
                .iter()
                .find(|e| id_matches(&e.id))
                .expect("event")
                .event;
            let keys = e.attributes.iter().map(|a| key(&a.base)).collect();
            (e.name.to_string(), e.common.brief.clone(), keys)
        }
        "entity" => {
            let en = &r
                .entities
                .iter()
                .find(|e| id_matches(&e.id))
                .expect("entity")
                .entity;
            let keys = en
                .identity
                .iter()
                .map(key)
                .chain(en.description.iter().map(|a| key(&a.base)))
                .collect();
            (en.r#type.to_string(), en.common.brief.clone(), keys)
        }
        _ => unreachable!(),
    };
    keys.sort();
    (base, brief, keys)
}

fn unref_reason(error: &Error) -> &str {
    match error {
        Error::InvalidAttributeUnref { reason, .. } => reason,
        Error::CompoundError(errors) if errors.len() == 1 => unref_reason(&errors[0]),
        other => panic!("Expected one InvalidAttributeUnref, got {other:?}"),
    }
}

#[test]
fn leaf_inherits_from_mid_and_refines_the_base_signal() {
    for kind in KINDS {
        let yaml = format!(
            "{BASE}{}",
            chain(
                kind,
                "      - ref: test.mid\n      - unref: test.opt",
                "      []"
            )
        );
        for schema in resolve_all_targets(&yaml) {
            let schema = schema.unwrap_or_else(|e| panic!("{kind}: {e:?}"));
            let (base, brief, keys) = refinement(&schema, kind, "leaf");
            assert_eq!(base, format!("{kind}_base"), "{kind}");
            assert_eq!(brief, "Mid brief", "{kind}");
            let mut expected = vec!["test.mid", "test.req"];
            if kind == "entity" {
                expected.insert(0, "test.id");
            }
            assert_eq!(keys, expected, "{kind}");
        }
    }
}

#[test]
fn leaf_can_unref_attribute_required_only_by_mid() {
    for kind in KINDS {
        let yaml = format!(
            "{BASE}{}",
            chain(
                kind,
                "      - ref: test.opt\n        requirement_level: required\n      - ref: test.mid\n        requirement_level: required",
                "      - unref: test.opt\n      - unref: test.mid"
            )
        );
        for schema in resolve_all_targets(&yaml) {
            let schema = schema.unwrap_or_else(|e| panic!("{kind}: {e:?}"));
            let (_, _, keys) = refinement(&schema, kind, "leaf");
            assert!(
                !keys.iter().any(|k| k == "test.opt" || k == "test.mid"),
                "{kind}: {keys:?}"
            );
        }
    }
}

#[test]
fn leaf_cannot_unref_attribute_required_by_base_signal() {
    for kind in KINDS {
        let yaml = format!(
            "{BASE}{}",
            chain(
                kind,
                "      - ref: test.req\n        requirement_level: opt_in",
                "      - unref: test.req"
            )
        );
        for result in resolve_all_targets(&yaml) {
            let error = result.expect_err(kind);
            let reason = unref_reason(&error);
            assert!(reason.contains("required by"), "{kind}: {reason}");
            assert!(reason.contains(&format!("{kind}_base")), "{kind}: {reason}");
        }
    }
}

#[test]
fn leaf_cannot_unref_identity_of_base_entity() {
    let yaml = format!(
        "{BASE}{}",
        chain("entity", "      []", "      - unref: test.id")
    );
    for result in resolve_all_targets(&yaml) {
        let error = result.expect_err("identity unref");
        let reason = unref_reason(&error);
        assert!(
            reason.contains("identifies entity") && reason.contains("entity_base`"),
            "{reason}"
        );
    }
}

#[test]
fn refinement_cycle_is_an_error() {
    let yaml = format!(
        "{BASE}\nmetric_refinements:\n  - id: metric.a\n    ref: b\n  - id: metric.b\n    ref: a\n  - id: metric.c\n    ref: a\n"
    );
    let [v1, v2] = resolve_all_targets(&yaml).try_into().expect("two targets");
    // The V1 resolver reports unresolved `extends` instead.
    let _ = v1.expect_err("cycle");
    let error = v2.expect_err("cycle");
    let Error::CompoundError(errors) = error else {
        panic!("Expected CompoundError, got {error:?}");
    };
    let cycles: Vec<_> = errors
        .iter()
        .filter_map(|e| match e {
            Error::RefinementCycle { cycle, .. } => Some(cycle.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(cycles.len(), 1, "{errors:?}");
    assert!(
        cycles[0] == "a -> b -> a" || cycles[0] == "b -> a -> b",
        "{cycles:?}"
    );
    assert!(errors.iter().any(|e| matches!(
        e,
        Error::UnresolvedRefinementParent { refinement_id, .. } if refinement_id == "c"
    )));

    let self_cycle =
        format!("{BASE}\nmetric_refinements:\n  - id: metric.self_ref\n    ref: self_ref\n");
    let loaded = LoadedSemconvRegistry::create_from_string(&self_cycle).expect("valid registry");
    let error = match resolve_with(loaded, ResolutionTarget::V2).expect_err("self-cycle") {
        Error::CompoundError(mut errors) if errors.len() == 1 => errors.remove(0),
        other => other,
    };
    assert!(
        matches!(&error, Error::RefinementCycle { cycle, .. } if cycle == "self_ref -> self_ref"),
        "{error:?}"
    );
}

#[test]
fn refining_refinement_of_another_kind_is_an_error() {
    let yaml = format!(
        "{BASE}\nspan_refinements:\n  - id: span.mid\n    ref: span_base\nmetric_refinements:\n  - id: metric.leaf\n    ref: mid\n"
    );
    let [v1, v2] = resolve_all_targets(&yaml).try_into().expect("two targets");
    // The V1 resolver reports unresolved `extends` instead.
    let _ = v1.expect_err("wrong kind");
    let error = match v2.expect_err("wrong kind") {
        Error::CompoundError(mut errors) if errors.len() == 1 => errors.remove(0),
        other => other,
    };
    assert!(
        matches!(
            &error,
            Error::InvalidRefinement { refinement_type, signal_type, .. }
                if refinement_type == "Metric" && signal_type == "Span"
        ),
        "{error:?}"
    );
}

/// A registry with schema url `url` and unresolved `dependencies`.
fn registry(
    yaml: &str,
    url: &str,
    deps: Vec<Arc<LoadedSemconvRegistry>>,
) -> Arc<LoadedSemconvRegistry> {
    let url = SchemaUrl::try_from(url).expect("valid url");
    let mut loaded = LoadedSemconvRegistry::create_from_string(yaml).expect("valid registry");
    let LoadedSemconvRegistry::Unresolved {
        repo,
        specs,
        dependencies,
    } = &mut loaded
    else {
        unreachable!()
    };
    *repo = RegistryRepo::try_new(Some(url.clone()), &"data".try_into().unwrap(), &mut vec![])
        .expect("valid repo");
    for spec in specs {
        spec.provenance.schema_url = url.clone();
    }
    *dependencies = deps;
    Arc::new(loaded)
}

/// Mid refinements that relax `test.req` and require `test.opt`, for every kind.
fn relaxing_mids() -> String {
    KINDS
        .iter()
        .map(|kind| {
            mid(
                kind,
                "      - ref: test.req\n        requirement_level: opt_in\n      - ref: test.opt\n        requirement_level: required",
            )
        })
        .collect()
}

/// Resolves a leaf of `mid` for each of `kinds`, unreffing `unref`, on top of `dependency`.
fn resolve_leaves(
    dependency: Arc<LoadedSemconvRegistry>,
    kinds: &[&str],
    unref: &str,
    target: ResolutionTarget,
) -> Result<V2Schema, Error> {
    let mut yaml = "file_format: definition/2\n".to_owned();
    for kind in kinds {
        let field = attrs_field(kind);
        yaml.push_str(&format!(
            "{kind}_refinements:\n  - id: {kind}.leaf\n    ref: mid\n    {field}:\n      - unref: {unref}\n"
        ));
    }
    let mut loaded = LoadedSemconvRegistry::create_from_string(&yaml).expect("valid registry");
    let LoadedSemconvRegistry::Unresolved { dependencies, .. } = &mut loaded else {
        unreachable!()
    };
    dependencies.push(dependency);
    resolve_with(loaded, target)
}

fn assert_validated_against_base(dependency: Arc<LoadedSemconvRegistry>, target: ResolutionTarget) {
    let schema = resolve_leaves(dependency.clone(), &KINDS, "test.opt", target)
        .unwrap_or_else(|e| panic!("{target:?}: test.opt is required only by mid: {e:?}"));
    for kind in KINDS {
        let (base, _, keys) = refinement(&schema, kind, "leaf");
        assert_eq!(base, format!("{kind}_base"), "{target:?} {kind}");
        assert!(
            !keys.iter().any(|k| k == "test.opt"),
            "{target:?} {kind}: {keys:?}"
        );

        let error = resolve_leaves(dependency.clone(), &[kind], "test.req", target)
            .expect_err("test.req is required by the base signal");
        let reason = unref_reason(&error);
        assert!(
            reason.contains(&format!("required by `{kind}_base`"))
                || reason.contains(&format!("required by `{kind}.{kind}_base`")),
            "{target:?} {kind}: {reason}"
        );
    }
}

#[test]
fn leaf_refining_dependency_refinement_is_validated_against_base_signal() {
    for target in [ResolutionTarget::V1, ResolutionTarget::V2] {
        let parent = registry(
            &format!("{BASE}{}", relaxing_mids()),
            "https://example.com/parent/1.0.0",
            vec![],
        );
        assert_validated_against_base(parent, target);
    }
}

#[test]
fn leaf_refining_refinement_of_transitive_dependency_is_validated_against_base_signal() {
    let base = registry(BASE, "https://example.com/base/1.0.0", vec![]);
    let mid = registry(
        &format!("file_format: definition/2\n{}", relaxing_mids()),
        "https://example.com/mid/1.0.0",
        vec![base],
    );
    assert_validated_against_base(mid, ResolutionTarget::V2);
}

#[test]
fn leaf_inherits_exclusion_from_mid_unless_set_explicitly() {
    let mid = "\nmetric_refinements:\n  - id: metric.mid\n    ref: metric_base\n    annotations:\n      dependency_resolution:\n        exclude: true\n  - id: metric.leaf\n    ref: mid\n";
    for schema in resolve_all_targets(&format!("{BASE}{mid}")) {
        let schema = schema.expect("leaf inherits exclusion");
        let leaf = schema
            .refinements
            .metrics
            .iter()
            .find(|m| &*m.id == "leaf")
            .expect("leaf");
        assert!(is_excluded(&leaf.metric.common.annotations));
    }

    let opt_out = "    annotations:\n      dependency_resolution:\n        exclude: false\n";
    for result in resolve_all_targets(&format!("{BASE}{mid}{opt_out}")) {
        let error = result.expect_err("leaf opts out of exclusion");
        let error = match error {
            Error::CompoundError(mut errors) if errors.len() == 1 => errors.remove(0),
            other => other,
        };
        assert!(
            matches!(&error, Error::ExcludedFromDependencyResolution { .. }),
            "{error:?}"
        );
    }
}

#[test]
fn refinement_inherits_exclusion_from_base_signal() {
    let base = BASE.replace(
        "    brief: Base metric\n",
        "    brief: Base metric\n    annotations:\n      dependency_resolution:\n        exclude: true\n",
    );
    let yaml =
        format!("{base}\nmetric_refinements:\n  - id: metric.refined\n    ref: metric_base\n");
    for schema in resolve_all_targets(&yaml) {
        let schema = schema.expect("refinement inherits exclusion");
        let refined = schema
            .refinements
            .metrics
            .iter()
            .find(|m| &*m.id == "refined")
            .expect("refined");
        assert!(is_excluded(&refined.metric.common.annotations));
    }
}

fn resolve_published_chain(leaf: &str) -> WResult<WeaverResolvedSchema, Error> {
    let path = VirtualDirectoryPath::LocalFolder {
        path: format!("data/refinement-chain-published/{leaf}/registry"),
    };
    let repo = RegistryRepo::try_new(None, &path, &mut vec![]).expect("valid repo");
    WeaverResolver::new(WeaverResolverConfig {
        target: ResolutionTarget::V2,
        ..Default::default()
    })
    .load_and_resolve_schema(repo, DefaultSchemaVisitor)
}

#[test]
fn leaf_of_published_refinement_needs_base_registry_as_dependency() {
    let error = match resolve_published_chain("leaf") {
        WResult::FatalErr(e) => e,
        WResult::Ok(_) | WResult::OkWithNFEs(..) => panic!("Expected an error"),
    };
    let error = match error {
        Error::CompoundError(mut errors) if errors.len() == 1 => errors.remove(0),
        other => other,
    };
    assert!(
        matches!(
            &error,
            Error::UnresolvedRefinementRoot { r#ref, root, .. } if r#ref == "mid" && root.ends_with("_base")
        ),
        "{error:?}"
    );

    let schema = match resolve_published_chain("leaf_with_base") {
        WResult::Ok(s) | WResult::OkWithNFEs(s, _) => s,
        WResult::FatalErr(e) => panic!("{e:?}"),
    };
    let schema = schema.as_v2().expect("V2 schema");
    for kind in KINDS {
        let (base, brief, keys) = refinement(schema, kind, "leaf");
        assert_eq!(base, format!("{kind}_base"), "{kind}");
        assert_eq!(brief, "Mid brief", "{kind}");
        assert!(!keys.iter().any(|k| k == "test.opt"), "{kind}: {keys:?}");
    }
}

#[test]
fn dependency_refinement_reusing_base_id_is_validated_against_base_signal() {
    let base = registry(BASE, "https://example.com/base/1.0.0", vec![]);
    let mid = registry(
        "file_format: definition/2\nmetric_refinements:\n  - id: metric.metric_base\n    ref: metric_base\n    attributes:\n      - ref: test.req\n        requirement_level: opt_in\n",
        "https://example.com/mid/1.0.0",
        vec![base],
    );
    let yaml = "file_format: definition/2\nmetric_refinements:\n  - id: metric.leaf\n    ref: metric_base\n    attributes:\n      - unref: test.req\n";
    let mut loaded = LoadedSemconvRegistry::create_from_string(yaml).expect("valid registry");
    let LoadedSemconvRegistry::Unresolved { dependencies, .. } = &mut loaded else {
        unreachable!()
    };
    dependencies.push(mid);
    let error = resolve_with(loaded, ResolutionTarget::V2)
        .expect_err("test.req is required by metric_base");
    let reason = unref_reason(&error);
    assert!(reason.contains("required by `metric_base`"), "{reason}");
}

#[test]
fn leaf_cannot_change_identity_of_base_entity_from_dependency() {
    let parent = registry(
        &format!("{BASE}{}", relaxing_mids()),
        "https://example.com/parent/1.0.0",
        vec![],
    );
    let yaml = "file_format: definition/2\nentity_refinements:\n  - id: entity.leaf\n    ref: mid\n    identity:\n      - ref: test.opt\n";
    let mut loaded = LoadedSemconvRegistry::create_from_string(yaml).expect("valid registry");
    let LoadedSemconvRegistry::Unresolved { dependencies, .. } = &mut loaded else {
        unreachable!()
    };
    dependencies.push(parent);
    let error = match resolve_with(loaded, ResolutionTarget::V2).expect_err("identity change") {
        Error::CompoundError(mut errors) if errors.len() == 1 => errors.remove(0),
        other => other,
    };
    assert!(
        matches!(
            &error,
            Error::EntityRefinementChangedIdentity { r#ref, attribute_id, .. }
                if r#ref == "entity_base" && attribute_id == "test.opt"
        ),
        "{error:?}"
    );
}

#[test]
fn leaf_cannot_clear_inherited_exclusion_with_null() {
    let mid = "\nmetric_refinements:\n  - id: metric.mid\n    ref: metric_base\n    annotations:\n      dependency_resolution:\n        exclude: true\n  - id: metric.leaf\n    ref: mid\n";
    for clear in [
        "    annotations:\n      dependency_resolution: null\n",
        "    annotations:\n      dependency_resolution:\n        exclude: null\n",
    ] {
        for result in resolve_all_targets(&format!("{BASE}{mid}{clear}")) {
            let error = match result.expect_err("clearing exclusion with null must fail") {
                Error::CompoundError(mut errors) if errors.len() == 1 => errors.remove(0),
                other => other,
            };
            assert!(
                matches!(&error, Error::ExcludedFromDependencyResolution { .. }),
                "{error:?}"
            );
        }
    }
}

#[test]
fn ambiguous_transitive_base_signal_is_an_error() {
    let base_a = registry(BASE, "https://example.com/base_a/1.0.0", vec![]);
    let base_b = registry(BASE, "https://example.com/base_b/1.0.0", vec![]);
    let mid_a = registry(
        &format!("file_format: definition/2\n{}", relaxing_mids()),
        "https://example.com/mid_a/1.0.0",
        vec![base_a],
    );
    let mid_b = registry(
        "file_format: definition/2\n",
        "https://example.com/mid_b/1.0.0",
        vec![base_b],
    );
    let yaml =
        "file_format: definition/2\nmetric_refinements:\n  - id: metric.leaf\n    ref: mid\n";
    let mut loaded = LoadedSemconvRegistry::create_from_string(yaml).expect("valid registry");
    let LoadedSemconvRegistry::Unresolved { dependencies, .. } = &mut loaded else {
        unreachable!()
    };
    dependencies.push(mid_a);
    dependencies.push(mid_b);
    let error = match resolve_with(loaded, ResolutionTarget::V2).expect_err("ambiguous base") {
        Error::CompoundError(mut errors) if errors.len() == 1 => errors.remove(0),
        other => other,
    };
    assert!(
        matches!(&error, Error::AmbiguousReference { r#ref, .. } if r#ref == "metric_base"),
        "{error:?}"
    );
}

#[test]
fn v2_leaf_refining_v1_dependency_refinements_resolves_to_base_signal() {
    let parent = registry(
        &format!("{BASE}{}", relaxing_mids()),
        "https://example.com/v1_parent/1.0.0",
        vec![],
    );
    let resolved_v1 = WeaverResolver::new(WeaverResolverConfig {
        target: ResolutionTarget::V1,
        ..Default::default()
    })
    .resolve_loaded(Arc::unwrap_or_clone(parent))
    .into_result_failing_non_fatal()
    .expect("parent resolves as V1");
    let WeaverResolvedSchema::V1(v1_schema) = Arc::unwrap_or_clone(resolved_v1) else {
        unreachable!()
    };
    let dep = Arc::new(LoadedSemconvRegistry::Resolved {
        schema: v1_schema,
        direct_dependencies: vec![],
    });
    assert_validated_against_base(dep, ResolutionTarget::V2);
}

#[test]
fn local_base_signal_takes_precedence_over_dependency_refinement_with_same_id() {
    let dep_yaml = r#"
file_format: definition/2
attributes:
  - {key: test.opt, type: string, brief: Optional, stability: stable}
metrics:
  - name: unrelated_metric
    requirement_level: recommended
    instrument: counter
    unit: '1'
    brief: Unrelated
    stability: stable
    attributes:
      - ref: test.opt
        requirement_level: required
metric_refinements:
  - id: metric.local_base
    ref: unrelated_metric
"#;
    let dep = registry(dep_yaml, "https://example.com/dep/1.0.0", vec![]);
    let local_yaml = r#"
file_format: definition/2
attributes:
  - {key: test.req, type: string, brief: Required, stability: stable}
  - {key: test.opt, type: string, brief: Optional, stability: stable}
metrics:
  - name: local_base
    requirement_level: recommended
    instrument: counter
    unit: '1'
    brief: Local base
    stability: stable
    attributes:
      - ref: test.req
        requirement_level: required
      - ref: test.opt
metric_refinements:
  - id: metric.mid
    ref: local_base
    attributes:
      - ref: test.opt
        requirement_level: required
  - id: metric.leaf
    ref: mid
    attributes:
      - unref: test.opt
"#;
    for target in [ResolutionTarget::V1, ResolutionTarget::V2] {
        let mut loaded =
            LoadedSemconvRegistry::create_from_string(local_yaml).expect("valid registry");
        let LoadedSemconvRegistry::Unresolved { dependencies, .. } = &mut loaded else {
            unreachable!()
        };
        dependencies.push(dep.clone());
        let schema = resolve_with(loaded, target).expect("local base takes precedence");
        let (base, _, keys) = refinement(&schema, "metric", "leaf");
        assert_eq!(base, "local_base", "{target:?}");
        assert_eq!(keys, ["test.req"], "{target:?}");
    }
}

#[test]
fn leaf_is_validated_against_upgraded_base_dependency() {
    let base_v1_0 = registry(BASE, "https://example.com/base/1.0.0", vec![]);
    // Compatible upgrade 1.1.0 makes `test.opt` required on `metric_base`.
    let base_v1_1_yaml = BASE.replace(
        "      - ref: test.opt\nevents:",
        "      - ref: test.opt\n        requirement_level: required\nevents:",
    );
    let base_v1_1 = registry(&base_v1_1_yaml, "https://example.com/base/1.1.0", vec![]);
    let mid = registry(
        &format!("file_format: definition/2\n{}", relaxing_mids()),
        "https://example.com/mid/1.0.0",
        vec![base_v1_0.clone()],
    );
    let yaml = "file_format: definition/2\nmetric_refinements:\n  - id: metric.leaf\n    ref: mid\n    attributes:\n      - unref: test.opt\n";
    let mut loaded = LoadedSemconvRegistry::create_from_string(yaml).expect("valid registry");
    let LoadedSemconvRegistry::Unresolved { dependencies, .. } = &mut loaded else {
        unreachable!()
    };
    // Direct dep on 1.0.0 is superseded by 1.1.0 in the dependency graph.
    dependencies.push(mid);
    dependencies.push(base_v1_0);
    dependencies.push(base_v1_1);
    let error = resolve_with(loaded, ResolutionTarget::V2)
        .expect_err("test.opt is required in upgraded base 1.1.0");
    let reason = unref_reason(&error);
    assert!(reason.contains("required by `metric_base`"), "{reason}");
}
