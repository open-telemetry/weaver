// SPDX-License-Identifier: Apache-2.0

//! Filtering of a resolved schema by stability.

use std::collections::HashSet;

use weaver_semconv::{
    schema_url::SchemaUrl,
    v2::{attribute::AttributeType, stability::Stability, CommonFields},
};

use crate::error::{handle_errors, Error};
use crate::v2::{
    attribute::AttributeRef,
    entity::{Entity, EntityAssociation, EntityRef},
    event::Event,
    metric::Metric,
    span::Span,
    ResolvedTelemetrySchema,
};

/// What [`ResolvedTelemetrySchema::retain_stable`] removed from a schema.
#[derive(Debug, Default, Clone)]
pub struct StableFilterReport {
    spans: HashSet<String>,
    entities: HashSet<String>,
    entities_without_identity: Vec<String>,
}

impl StableFilterReport {
    /// Fails if a stable entity of the schema at `schema_url` was left without identity attributes.
    pub fn check_identity(&self, schema_url: &SchemaUrl) -> Result<(), Error> {
        handle_errors(
            self.entities_without_identity
                .iter()
                .map(|entity| Error::StabilityFilter {
                    reason: format!(
                        "stable entity `{entity}` in `{schema_url}` has no stable identity attributes. Make its identity attributes stable or the entity unstable."
                    ),
                })
                .collect(),
        )
    }
}

/// Span links and entity associations to keep, given what this schema and its dependencies dropped.
struct Dropped<'a> {
    kept_spans: HashSet<String>,
    local: &'a StableFilterReport,
    /// Indexed like the schema's `dependencies`; `None` for a dependency that wasn't filtered.
    dependencies: Vec<Option<&'a StableFilterReport>>,
}

impl Dropped<'_> {
    /// A link names a span type of this registry or of a dependency.
    fn link(&self, target: &str) -> bool {
        !self.kept_spans.contains(target)
            && (self.local.spans.contains(target)
                || self
                    .dependencies
                    .iter()
                    .flatten()
                    .any(|d| d.spans.contains(target)))
    }

    /// An association names an entity of this registry, including imported ones, without a
    /// source, or an entity of the dependency its source points to.
    fn entity(&self, r: &EntityRef) -> bool {
        match r.provenance.source {
            None => self.local.entities.contains(&*r.r#type),
            Some(dep) => self
                .dependencies
                .get(dep.0 as usize)
                .copied()
                .flatten()
                .is_some_and(|d| d.entities.contains(&*r.r#type)),
        }
    }
}

impl ResolvedTelemetrySchema {
    /// Removes attributes, enum members, attribute groups, signals and refinements that are not
    /// stable, along with attribute references, span links and entity associations that point to
    /// removed items, here or in a dependency. `dependencies` returns the report from filtering a
    /// dependency, by the URL this schema declares it with.
    ///
    /// Requirement levels and deprecation are not considered. Stable entities left without
    /// identity attributes are listed in the returned report.
    pub fn retain_stable<'a>(
        &mut self,
        dependencies: impl Fn(&SchemaUrl) -> Option<&'a StableFilterReport>,
    ) -> StableFilterReport {
        for attr in &mut self.attribute_catalog {
            if let AttributeType::Enum { members } = &mut attr.r#type {
                members.retain(|m| m.stability == Stability::Stable);
            }
        }
        let stable_attrs: Vec<bool> = self
            .attribute_catalog
            .iter()
            .map(|a| is_stable(&a.common))
            .collect();
        let keep = |r: &AttributeRef| stable_attrs.get(r.0 as usize).copied().unwrap_or(false);

        let registry = &mut self.registry;
        let refinements = &mut self.refinements;

        let mut report = StableFilterReport {
            spans: registry
                .spans
                .iter()
                .filter(|s| !is_stable(&s.common))
                .map(|s| s.r#type.to_string())
                .collect(),
            entities: registry
                .entities
                .iter()
                .filter(|e| !is_stable(&e.common))
                .map(|e| e.r#type.to_string())
                .chain(
                    refinements
                        .entities
                        .iter()
                        .filter(|r| !is_stable(&r.entity.common))
                        .map(|r| r.id.to_string()),
                )
                .collect(),
            entities_without_identity: Vec::new(),
        };

        registry.attributes.retain(keep);
        registry.attribute_groups.retain(|g| is_stable(&g.common));
        for group in &mut registry.attribute_groups {
            group.attributes.retain(|a| keep(&a.base));
        }

        registry.spans.retain(|s| is_stable(&s.common));
        refinements.spans.retain(|r| is_stable(&r.span.common));
        registry.metrics.retain(|m| is_stable(&m.common));
        refinements.metrics.retain(|r| is_stable(&r.metric.common));
        registry.events.retain(|e| is_stable(&e.common));
        refinements.events.retain(|r| is_stable(&r.event.common));
        registry.entities.retain(|e| is_stable(&e.common));
        refinements.entities.retain(|r| is_stable(&r.entity.common));

        for (id, entity) in registry
            .entities
            .iter_mut()
            .map(|e| (e.r#type.to_string(), e))
            .chain(
                refinements
                    .entities
                    .iter_mut()
                    .map(|r| (r.id.to_string(), &mut r.entity)),
            )
        {
            retain_entity(entity, &keep);
            if entity.identity.is_empty() {
                report.entities_without_identity.push(id);
            }
        }

        {
            let dropped = Dropped {
                kept_spans: registry
                    .spans
                    .iter()
                    .map(|s| s.r#type.to_string())
                    .collect(),
                local: &report,
                dependencies: self.dependencies.iter().map(&dependencies).collect(),
            };
            for span in registry
                .spans
                .iter_mut()
                .chain(refinements.spans.iter_mut().map(|r| &mut r.span))
            {
                retain_span(span, &keep, &dropped);
            }
            for metric in registry
                .metrics
                .iter_mut()
                .chain(refinements.metrics.iter_mut().map(|r| &mut r.metric))
            {
                retain_metric(metric, &keep, &dropped);
            }
            for event in registry
                .events
                .iter_mut()
                .chain(refinements.events.iter_mut().map(|r| &mut r.event))
            {
                retain_event(event, &keep, &dropped);
            }
        }

        self.compact_attribute_catalog();
        report
    }

    /// Removes catalog entries that nothing references and renumbers the remaining references.
    fn compact_attribute_catalog(&mut self) {
        let mut used = vec![false; self.attribute_catalog.len()];
        self.for_each_attribute_ref(|r| {
            if let Some(u) = used.get_mut(r.0 as usize) {
                *u = true;
            }
        });

        let mut new_index = Vec::with_capacity(used.len());
        let mut next = 0u32;
        for &u in &used {
            new_index.push(next);
            if u {
                next += 1;
            }
        }
        self.for_each_attribute_ref(|r| {
            if let Some(&i) = new_index.get(r.0 as usize) {
                r.0 = i;
            }
        });

        let mut used = used.into_iter();
        self.attribute_catalog
            .retain(|_| used.next().unwrap_or(false));
    }

    fn for_each_attribute_ref(&mut self, mut f: impl FnMut(&mut AttributeRef)) {
        let registry = &mut self.registry;
        let refinements = &mut self.refinements;
        registry.attributes.iter_mut().for_each(&mut f);
        for group in &mut registry.attribute_groups {
            group.attributes.iter_mut().for_each(|a| f(&mut a.base));
        }
        for span in registry
            .spans
            .iter_mut()
            .chain(refinements.spans.iter_mut().map(|r| &mut r.span))
        {
            span.attributes.iter_mut().for_each(|a| f(&mut a.base));
            for link in &mut span.links {
                link.attributes.iter_mut().for_each(|a| f(&mut a.base));
            }
        }
        for metric in registry
            .metrics
            .iter_mut()
            .chain(refinements.metrics.iter_mut().map(|r| &mut r.metric))
        {
            metric.attributes.iter_mut().for_each(|a| f(&mut a.base));
        }
        for event in registry
            .events
            .iter_mut()
            .chain(refinements.events.iter_mut().map(|r| &mut r.event))
        {
            event.attributes.iter_mut().for_each(|a| f(&mut a.base));
        }
        for entity in registry
            .entities
            .iter_mut()
            .chain(refinements.entities.iter_mut().map(|r| &mut r.entity))
        {
            entity.identity.iter_mut().for_each(&mut f);
            entity.description.iter_mut().for_each(|a| f(&mut a.base));
        }
    }
}

fn is_stable(common: &CommonFields) -> bool {
    common.stability == Stability::Stable
}

fn retain_span(span: &mut Span, keep: &impl Fn(&AttributeRef) -> bool, dropped: &Dropped<'_>) {
    span.attributes.retain(|a| keep(&a.base));
    span.links.retain(|l| !dropped.link(&l.r#ref));
    for link in &mut span.links {
        link.attributes.retain(|a| keep(&a.base));
    }
    retain_associations(&mut span.entity_associations, dropped);
}

fn retain_metric(
    metric: &mut Metric,
    keep: &impl Fn(&AttributeRef) -> bool,
    dropped: &Dropped<'_>,
) {
    metric.attributes.retain(|a| keep(&a.base));
    retain_associations(&mut metric.entity_associations, dropped);
}

fn retain_event(event: &mut Event, keep: &impl Fn(&AttributeRef) -> bool, dropped: &Dropped<'_>) {
    event.attributes.retain(|a| keep(&a.base));
    retain_associations(&mut event.entity_associations, dropped);
}

fn retain_entity(entity: &mut Entity, keep: &impl Fn(&AttributeRef) -> bool) {
    entity.identity.retain(keep);
    entity.description.retain(|a| keep(&a.base));
}

/// Removes references to dropped entities, and `one_of`/`all_of` nodes left empty.
fn retain_associations(associations: &mut Vec<EntityAssociation>, dropped: &Dropped<'_>) {
    associations.retain_mut(|a| match a {
        EntityAssociation::Ref(r) => !dropped.entity(r),
        EntityAssociation::OneOf { one_of: children }
        | EntityAssociation::AllOf { all_of: children } => {
            retain_associations(children, dropped);
            !children.is_empty()
        }
    });
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde_json::{json, Value};
    use weaver_semconv::schema_url::SchemaUrl;

    use crate::v2::ResolvedTelemetrySchema;

    fn attr(key: &str, stability: &str) -> Value {
        json!({"key": key, "type": "string", "brief": key, "stability": stability})
    }

    fn attr_ref(index: u32) -> Value {
        json!({"base": index, "requirement_level": "recommended"})
    }

    fn filter(schema: Value) -> Value {
        let mut schema: ResolvedTelemetrySchema =
            serde_json::from_value(schema).expect("valid resolved schema");
        schema
            .retain_stable(|_| None)
            .check_identity(&schema.schema_url.clone())
            .expect("filtered schema");
        serde_json::to_value(schema).expect("serializable schema")
    }

    fn schema(catalog: Vec<Value>, registry: Value, refinements: Value) -> Value {
        let mut registry_obj = json!({
            "attributes": [],
            "attribute_groups": [],
            "spans": [],
            "metrics": [],
            "events": [],
            "entities": [],
        });
        for (k, v) in registry.as_object().expect("object") {
            registry_obj[k] = v.clone();
        }
        let mut refinements_obj = json!({"spans": [], "metrics": [], "events": [], "entities": []});
        for (k, v) in refinements.as_object().expect("object") {
            refinements_obj[k] = v.clone();
        }
        json!({
            "file_format": "resolved/2.0",
            "schema_url": "https://example.com/schemas/1.0.0",
            "attribute_catalog": catalog,
            "registry": registry_obj,
            "refinements": refinements_obj,
        })
    }

    fn keys(schema: &Value) -> Vec<&str> {
        schema["attribute_catalog"]
            .as_array()
            .expect("catalog")
            .iter()
            .map(|a| a["key"].as_str().expect("key"))
            .collect()
    }

    #[test]
    fn drops_unstable_attributes_and_renumbers_references() {
        let filtered = filter(schema(
            vec![
                attr("dev.attr", "development"),
                attr("stable.attr", "stable"),
                attr("beta.attr", "beta"),
                attr("other.stable.attr", "stable"),
            ],
            json!({
                "attributes": [0, 1, 2, 3],
                "metrics": [{
                    "name": "stable.metric",
                    "instrument": "counter",
                    "unit": "1",
                    "brief": "m",
                    "stability": "stable",
                    "attributes": [attr_ref(0), attr_ref(3)],
                }],
            }),
            json!({}),
        ));

        assert_eq!(keys(&filtered), ["stable.attr", "other.stable.attr"]);
        assert_eq!(filtered["registry"]["attributes"], json!([0, 1]));
        assert_eq!(
            filtered["registry"]["metrics"][0]["attributes"],
            json!([attr_ref(1)])
        );
    }

    #[test]
    fn drops_unstable_enum_members_and_keeps_empty_enums() {
        let mut no_stable_members = attr("no.stable.members", "stable");
        no_stable_members["type"] = json!({"members": [
            {"id": "dev", "value": "dev", "stability": "development"},
        ]});
        let mut mixed = attr("mixed", "stable");
        mixed["type"] = json!({"members": [
            {"id": "dev", "value": "dev", "stability": "development"},
            {"id": "ok", "value": "ok", "stability": "stable"},
        ]});
        let filtered = filter(schema(
            vec![no_stable_members, mixed],
            json!({"attributes": [0, 1]}),
            json!({}),
        ));

        let catalog = &filtered["attribute_catalog"];
        assert_eq!(catalog[0]["type"]["members"], json!([]));
        let ids: Vec<&str> = catalog[1]["type"]["members"]
            .as_array()
            .expect("members")
            .iter()
            .map(|m| m["id"].as_str().expect("id"))
            .collect();
        assert_eq!(ids, ["ok"]);
    }

    #[test]
    fn drops_unstable_signals_and_refinements_by_their_own_stability() {
        let metric = |name: &str, stability: &str| {
            json!({
                "name": name,
                "instrument": "counter",
                "unit": "1",
                "brief": name,
                "stability": stability,
                "attributes": [],
            })
        };
        let refinement = |id: &str, name: &str, stability: &str| {
            let mut r = metric(name, stability);
            r["id"] = json!(id);
            r
        };
        let filtered = filter(schema(
            vec![],
            json!({
                "metrics": [metric("dev.metric", "development"), metric("stable.metric", "stable")],
                "attribute_groups": [
                    {"id": "dev.group", "brief": "g", "stability": "development", "attributes": []},
                    {"id": "stable.group", "brief": "g", "stability": "stable", "attributes": []},
                ],
            }),
            json!({"metrics": [
                refinement("stable.refinement.of.dev", "dev.metric", "stable"),
                refinement("dev.refinement.of.stable", "stable.metric", "development"),
            ]}),
        ));

        assert_eq!(
            filtered["registry"]["metrics"].as_array().map(Vec::len),
            Some(1)
        );
        assert_eq!(filtered["registry"]["metrics"][0]["name"], "stable.metric");
        assert_eq!(
            filtered["registry"]["attribute_groups"]
                .as_array()
                .map(Vec::len),
            Some(1)
        );
        assert_eq!(
            filtered["registry"]["attribute_groups"][0]["id"],
            "stable.group"
        );
        assert_eq!(
            filtered["refinements"]["metrics"].as_array().map(Vec::len),
            Some(1)
        );
        assert_eq!(
            filtered["refinements"]["metrics"][0]["id"],
            "stable.refinement.of.dev"
        );
    }

    #[test]
    fn drops_references_to_dropped_spans_and_entities() {
        let entity = |ty: &str, stability: &str| {
            json!({
                "type": ty,
                "brief": ty,
                "stability": stability,
                "identity": [0],
            })
        };
        let filtered = filter(schema(
            vec![attr("id", "stable")],
            json!({
                "entities": [
                    entity("dev.entity", "development"),
                    entity("stable.entity", "stable"),
                    {
                        "type": "imported.dev.entity",
                        "brief": "e",
                        "stability": "development",
                        "identity": [0],
                        "provenance": {"source": 0},
                    },
                ],
                "spans": [
                    {"type": "dev.span", "kind": "internal", "name": {"note": "s"}, "brief": "s", "stability": "development", "attributes": []},
                    {
                        "type": "stable.span",
                        "kind": "internal",
                        "name": {"note": "s"},
                        "brief": "s",
                        "stability": "stable",
                        "attributes": [],
                        "links": [
                            {"ref": "dev.span", "attributes": []},
                            {"ref": "stable.span", "attributes": []},
                            {"ref": "dependency.span", "attributes": []},
                        ],
                        "entity_associations": [
                            {"type": "dev.entity"},
                            {"type": "stable.entity"},
                            {"type": "imported.dev.entity"},
                            {"type": "dev.entity", "provenance": {"source": 0}},
                            {"one_of": [{"type": "dev.entity"}]},
                            {"all_of": [{"type": "dev.entity"}, {"type": "stable.entity"}]},
                        ],
                    },
                ],
            }),
            json!({}),
        ));

        let span = &filtered["registry"]["spans"][0];
        assert_eq!(span["type"], "stable.span");
        assert_eq!(
            span["links"],
            json!([{"ref": "stable.span"}, {"ref": "dependency.span"}])
        );
        assert_eq!(
            span["entity_associations"],
            json!([
                {"type": "stable.entity"},
                {"type": "dev.entity", "provenance": {"source": 0}},
                {"all_of": [{"type": "stable.entity"}]},
            ])
        );
    }

    #[test]
    fn drops_unstable_attribute_references_from_every_signal_kind() {
        let refs = json!([attr_ref(0), attr_ref(1)]);
        let span = json!({
            "type": "stable.span",
            "kind": "internal",
            "name": {"note": "s"},
            "brief": "s",
            "stability": "stable",
            "attributes": refs,
            "links": [{"ref": "stable.span", "attributes": refs}],
        });
        let event = json!({"name": "stable.event", "brief": "e", "stability": "stable", "attributes": refs});
        let entity = json!({
            "type": "stable.entity",
            "brief": "e",
            "stability": "stable",
            "identity": [0, 1],
            "description": refs,
        });
        let with_id = |signal: &Value, id: &str| {
            let mut r = signal.clone();
            r["id"] = json!(id);
            r
        };
        let filtered = filter(schema(
            vec![
                attr("dev.attr", "development"),
                attr("stable.attr", "stable"),
            ],
            json!({
                "attribute_groups": [{"id": "stable.group", "brief": "g", "stability": "stable", "attributes": refs}],
                "spans": [span],
                "events": [event],
                "entities": [entity],
            }),
            json!({
                "spans": [with_id(&span, "span.refinement")],
                "events": [with_id(&event, "event.refinement")],
                "entities": [with_id(&entity, "entity.refinement")],
            }),
        ));

        let stable_only = json!([attr_ref(0)]);
        let registry = &filtered["registry"];
        let refinements = &filtered["refinements"];
        assert_eq!(keys(&filtered), ["stable.attr"]);
        assert_eq!(registry["attribute_groups"][0]["attributes"], stable_only);
        for span in [&registry["spans"][0], &refinements["spans"][0]] {
            assert_eq!(span["attributes"], stable_only);
            assert_eq!(span["links"][0]["attributes"], stable_only);
        }
        for event in [&registry["events"][0], &refinements["events"][0]] {
            assert_eq!(event["attributes"], stable_only);
        }
        for entity in [&registry["entities"][0], &refinements["entities"][0]] {
            assert_eq!(entity["identity"], json!([0]));
            assert_eq!(entity["description"], stable_only);
        }
    }

    #[test]
    fn drops_associations_to_unstable_entity_refinements() {
        let entity =
            json!({"type": "stable.entity", "brief": "e", "stability": "stable", "identity": [0]});
        let mut dev_refinement = entity.clone();
        dev_refinement["id"] = json!("dev.refinement");
        dev_refinement["stability"] = json!("development");
        let filtered = filter(schema(
            vec![attr("id", "stable")],
            json!({
                "entities": [entity],
                "metrics": [{
                    "name": "stable.metric",
                    "instrument": "counter",
                    "unit": "1",
                    "brief": "m",
                    "stability": "stable",
                    "attributes": [],
                    "entity_associations": [{"type": "dev.refinement"}, {"type": "stable.entity"}],
                }],
            }),
            json!({"entities": [dev_refinement]}),
        ));

        assert_eq!(filtered["refinements"]["entities"], json!([]));
        assert_eq!(
            filtered["registry"]["metrics"][0]["entity_associations"],
            json!([{"type": "stable.entity"}])
        );
    }

    #[test]
    fn fails_when_stable_entity_loses_its_identity() {
        let mut schema: ResolvedTelemetrySchema = serde_json::from_value(schema(
            vec![attr("dev.id", "development")],
            json!({"entities": [{"type": "stable.entity", "brief": "e", "stability": "stable", "identity": [0]}]}),
            json!({}),
        ))
        .expect("valid resolved schema");

        let schema_url = schema.schema_url.clone();
        let err = schema
            .retain_stable(|_| None)
            .check_identity(&schema_url)
            .expect_err("identity is dropped");
        assert!(err.to_string().contains("stable.entity"), "{err}");
    }

    #[test]
    fn drops_references_to_unstable_dependency_items() {
        let dep_url = "https://dep.example.com/schemas/1.0.0";
        let mut dependency: ResolvedTelemetrySchema = serde_json::from_value(schema(
            vec![attr("dep.id", "stable")],
            json!({
                "entities": [
                    {"type": "dep.dev.entity", "brief": "e", "stability": "development", "identity": [0]},
                    {"type": "dep.stable.entity", "brief": "e", "stability": "stable", "identity": [0]},
                ],
                "spans": [
                    {"type": "dep.dev.span", "kind": "internal", "name": {"note": "s"}, "brief": "s", "stability": "development", "attributes": []},
                    {"type": "dep.stable.span", "kind": "internal", "name": {"note": "s"}, "brief": "s", "stability": "stable", "attributes": []},
                ],
            }),
            json!({}),
        ))
        .expect("valid resolved schema");
        let report = dependency.retain_stable(|_| None);
        let reports = HashMap::from([(SchemaUrl::try_from(dep_url).expect("schema url"), report)]);

        let mut root = schema(
            vec![],
            json!({"spans": [{
                "type": "stable.span",
                "kind": "internal",
                "name": {"note": "s"},
                "brief": "s",
                "stability": "stable",
                "attributes": [],
                "links": [{"ref": "dep.dev.span"}, {"ref": "dep.stable.span"}],
                "entity_associations": [
                    {"type": "dep.dev.entity", "provenance": {"source": 0}},
                    {"type": "dep.stable.entity", "provenance": {"source": 0}},
                ],
            }]}),
            json!({}),
        );
        root["dependencies"] = json!([dep_url]);
        let mut root: ResolvedTelemetrySchema =
            serde_json::from_value(root).expect("valid resolved schema");
        let schema_url = root.schema_url.clone();
        root.retain_stable(|url| reports.get(url))
            .check_identity(&schema_url)
            .expect("filtered schema");
        let span =
            &serde_json::to_value(root).expect("serializable schema")["registry"]["spans"][0];

        assert_eq!(span["links"], json!([{"ref": "dep.stable.span"}]));
        assert_eq!(
            span["entity_associations"],
            json!([{"type": "dep.stable.entity", "provenance": {"source": 0}}])
        );
    }
}
