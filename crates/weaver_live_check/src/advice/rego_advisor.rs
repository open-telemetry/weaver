// SPDX-License-Identifier: Apache-2.0

//! Rego policy-based advisor

use schemars::{generate::SchemaSettings, JsonSchema, Schema};
use serde::Serialize;
use serde_json::{to_value, Map, Value};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};
use weaver_checker::{Engine, InputValue, PolicyFinding};
use weaver_common::jq::JqLimits;
use weaver_forge::jq;
use weaver_forge::v1::registry::ResolvedGroup;
use weaver_forge::v2::attribute::Attribute as AttributeV2;
use weaver_resolved_schema::v1::attribute::Attribute as AttributeV1;

use super::{emit_findings, Advisor};
use crate::{
    live_checker::LiveChecker, otlp_logger::OtlpEmitter,
    sample_instrumentation_scope::SampleInstrumentationScope, sample_resource::SampleResource,
    Error, MatchedSignalV2, Sample, SampleRef, VersionedAttribute, VersionedSignal,
    DEFAULT_LIVE_CHECK_JQ, DEFAULT_LIVE_CHECK_REGO, DEFAULT_LIVE_CHECK_REGO_HELPERS,
    DEFAULT_LIVE_CHECK_REGO_HELPERS_PATH, DEFAULT_LIVE_CHECK_REGO_POLICY_PATH,
};

/// The `--advice-policies` value that names the built-in policies.
pub const BUILTIN_ADVICE_POLICIES: &str = "builtin://otel.rego";

const BUILTIN_SCHEME: &str = "builtin://";

/// A source of rego advice policies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdvicePolicySource {
    /// The policies built into weaver.
    Builtin,
    /// A `.rego` file or a directory of them.
    Path(PathBuf),
}

impl AdvicePolicySource {
    /// Returns the built-in source that `source` names, or `None` when `source` is not a `builtin://` URI.
    pub fn builtin(source: &str) -> Result<Option<Self>, Error> {
        if source == BUILTIN_ADVICE_POLICIES {
            Ok(Some(Self::Builtin))
        } else if source.starts_with(BUILTIN_SCHEME) {
            Err(Error::AdviceError {
                error: format!(
                    "Unknown built-in advice policies `{source}`; expected `{BUILTIN_ADVICE_POLICIES}`."
                ),
            })
        } else {
            Ok(None)
        }
    }
}

impl From<PathBuf> for AdvicePolicySource {
    fn from(path: PathBuf) -> Self {
        Self::Path(path)
    }
}

impl From<&Path> for AdvicePolicySource {
    fn from(path: &Path) -> Self {
        Self::Path(path.to_path_buf())
    }
}

/// An advisor which runs a rego policy on the attribute
#[derive(Clone)]
pub struct RegoAdvisor {
    engine: Engine,
    resource: SharedInput<SampleResource>,
    instrumentation_scope: SharedInput<SampleInstrumentationScope>,
}

impl RegoAdvisor {
    /// Creates a RegoAdvisor from `policies`, or from the built-in policies when there are none.
    pub fn new(
        live_checker: &LiveChecker,
        policies: &[AdvicePolicySource],
        jq_preprocessor: &Option<PathBuf>,
        advice_data: &Option<String>,
    ) -> Result<Self, Error> {
        Self::new_with_jq_limits(
            live_checker,
            policies,
            jq_preprocessor,
            advice_data,
            JqLimits::default(),
        )
    }

    /// Creates a RegoAdvisor with explicit [`JqLimits`] applied to the `jq` preprocessor.
    pub fn new_with_jq_limits(
        live_checker: &LiveChecker,
        policies: &[AdvicePolicySource],
        jq_preprocessor: &Option<PathBuf>,
        advice_data: &Option<String>,
        jq_limits: JqLimits,
    ) -> Result<Self, Error> {
        let mut engine = Engine::new();
        let mut add_builtin = |path: &str, rego: &str| {
            engine
                .add_policy(path, rego)
                .map(|_| ())
                .map_err(|e| Error::AdviceError {
                    error: e.to_string(),
                })
        };
        add_builtin(
            DEFAULT_LIVE_CHECK_REGO_HELPERS_PATH,
            DEFAULT_LIVE_CHECK_REGO_HELPERS,
        )?;
        if policies.is_empty() || policies.contains(&AdvicePolicySource::Builtin) {
            add_builtin(DEFAULT_LIVE_CHECK_REGO_POLICY_PATH, DEFAULT_LIVE_CHECK_REGO)?;
        }
        for source in policies {
            if let AdvicePolicySource::Path(path) = source {
                engine
                    .add_policy_from_file_or_dir(path)
                    .map_err(|e| Error::AdviceError {
                        error: e.to_string(),
                    })?;
            }
        }

        if let Some(pattern) = advice_data {
            engine
                .add_data_from_file_or_dir(pattern)
                .map_err(|e| Error::AdviceError {
                    error: e.to_string(),
                })?;
        }

        // If there is a jq preprocessor then pass the live_checker data through it before adding it to the engine
        // Otherwise use the default jq preprocessor
        let jq_filter = if let Some(path) = jq_preprocessor {
            std::fs::read_to_string(path).map_err(|e| Error::AdviceError {
                error: e.to_string(),
            })?
        } else {
            DEFAULT_LIVE_CHECK_JQ.to_owned()
        };

        let jq_result = jq::execute_jq_with_limits(
            &to_value(live_checker).map_err(|e| Error::AdviceError {
                error: e.to_string(),
            })?,
            &jq_filter,
            &BTreeMap::new(),
            jq_limits,
        )
        .map_err(|e| Error::AdviceError {
            error: e.to_string(),
        })?;

        engine
            .add_data(&jq_result)
            .map_err(|e| Error::AdviceError {
                error: e.to_string(),
            })?;

        Ok(RegoAdvisor {
            engine,
            resource: None,
            instrumentation_scope: None,
        })
    }

    /// Configures the Rego execution timer limit, or disables it when `None`.
    #[must_use]
    pub fn with_policy_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.engine.set_execution_timer(timeout);
        self
    }

    fn check(&mut self, input: InputValue) -> Result<Vec<PolicyFinding>, Error> {
        self.engine.set_input_value(input);
        let violations = self
            .engine
            .check(weaver_checker::PolicyStage::LiveCheckAdvice)
            .map_err(|e| Error::AdviceError {
                error: e.to_string(),
            })?;
        // Extract advice from violations
        Ok(violations)
    }
}

/// Attribute list fields of a sample, each with the name of its by-key map.
const ATTRIBUTE_LISTS: [(&str, &str); 2] = [
    ("attributes", "attributes_by_key"),
    ("filtered_attributes", "filtered_attributes_by_key"),
];

/// Fields that are not searched for attribute lists.
const SKIPPED_FIELDS: [&str; 3] = ["attributes", "filtered_attributes", "live_check_result"];

/// Adds a key-to-value map next to every attribute list in a serialized sample.
fn add_attributes_by_key(value: &mut Value) {
    match value {
        Value::Object(object) => {
            object
                .iter_mut()
                .filter(|(key, _)| !SKIPPED_FIELDS.contains(&key.as_str()))
                .for_each(|(_, child)| add_attributes_by_key(child));
            for (list, by_key) in ATTRIBUTE_LISTS {
                if let Some(Value::Array(attributes)) = object.get(list) {
                    let map: Map<String, Value> = attributes
                        .iter()
                        .filter_map(|attribute| {
                            let key = attribute.get("name")?.as_str()?;
                            let value = attribute.get("value").cloned().unwrap_or(Value::Null);
                            Some((key.to_owned(), value))
                        })
                        .collect();
                    let _ = object.insert(by_key.to_owned(), Value::Object(map));
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(add_attributes_by_key),
        _ => {}
    }
}

/// Whether the by-name attribute maps are added to an input value.
#[derive(Clone, Copy, PartialEq)]
enum AttributeMaps {
    Add,
    Omit,
}

/// Converts a value for the policy input.
fn input_value<T: Serialize>(value: &T, maps: AttributeMaps) -> Result<InputValue, Error> {
    let mut json = to_value(value).map_err(|e| Error::AdviceError {
        error: e.to_string(),
    })?;
    if maps == AttributeMaps::Add {
        add_attributes_by_key(&mut json);
    }
    InputValue::from_json(json).map_err(|e| Error::AdviceError {
        error: e.to_string(),
    })
}

/// The converted input of the last shared value. The `Rc` keeps its allocation
/// alive, so pointer equality identifies it.
type SharedInput<T> = Option<(Rc<T>, InputValue)>;

/// Returns the input of `shared`, converted only when it differs from the cached one.
fn shared_input_value<T: Serialize>(
    cache: &mut SharedInput<T>,
    shared: &Rc<T>,
) -> Result<InputValue, Error> {
    if let Some((cached, input)) = cache {
        if Rc::ptr_eq(cached, shared) {
            return Ok(input.clone());
        }
    }
    let input = input_value(shared.as_ref(), AttributeMaps::Add)?;
    *cache = Some((Rc::clone(shared), input.clone()));
    Ok(input)
}

/// The `input` of a `live_check_advice` policy, as built by [`RegoAdvisor::advise`],
/// with `A` and `S` the attribute and signal definitions of the registry version.
/// Used only to generate its JSON schema.
#[derive(JsonSchema)]
#[schemars(
    rename = "LiveCheckAdviceInput",
    description = "The `input` of a `live_check_advice` Rego policy. Every key is always present, `null` when absent."
)]
pub struct LiveCheckAdviceInput<'a, A, S> {
    /// The sample under assessment, keyed by its type, e.g. `span` or `attribute`.
    pub sample: SampleRef<'a>,
    /// The resource of the signal, or `null` when there is none.
    pub resource: Option<SampleResource>,
    /// The instrumentation scope of the signal, or `null` when there is none.
    pub instrumentation_scope: Option<SampleInstrumentationScope>,
    /// The attribute definition matched to the sample, or `null` when there is none.
    pub registry_attribute: Option<A>,
    /// The signal definition matched to the sample or to the signal it belongs to, or `null` when there is none.
    pub registry_group: Option<S>,
}

/// The `live_check_advice` policy input for a v1 registry.
pub type LiveCheckAdviceInputV1<'a> = LiveCheckAdviceInput<'a, AttributeV1, ResolvedGroup>;

/// The `live_check_advice` policy input for a v2 registry.
pub type LiveCheckAdviceInputV2<'a> = LiveCheckAdviceInput<'a, AttributeV2, MatchedSignalV2>;

/// The keys of the `live_check_advice` policy input, in the order `advise` builds them.
/// Must match the fields of [`LiveCheckAdviceInput`].
const ADVICE_INPUT_KEYS: [&str; 5] = [
    "sample",
    "resource",
    "instrumentation_scope",
    "registry_attribute",
    "registry_group",
];

impl<A: JsonSchema, S: JsonSchema> LiveCheckAdviceInput<'static, A, S> {
    /// The JSON schema of the input as sent to policies, so `null` fields are required.
    #[must_use]
    pub fn json_schema() -> Schema {
        SchemaSettings::default()
            .for_serialize()
            .into_generator()
            .into_root_schema_for::<Self>()
    }
}

impl Advisor for RegoAdvisor {
    fn advise(
        &mut self,
        sample: SampleRef<'_>,
        signal: &Sample,
        registry_attribute: Option<Rc<VersionedAttribute>>,
        registry_group: Option<Rc<VersionedSignal>>,
        otlp_emitter: Option<Rc<OtlpEmitter>>,
    ) -> Result<Vec<PolicyFinding>, Error> {
        // An attribute sample has no attribute lists, and its value is arbitrary data.
        let sample_maps = if matches!(sample, SampleRef::Attribute(_)) {
            AttributeMaps::Omit
        } else {
            AttributeMaps::Add
        };
        let resource = match signal.shared_resource() {
            Some(shared) => shared_input_value(&mut self.resource, shared)?,
            None => input_value(&signal.resource(), AttributeMaps::Add)?,
        };
        let instrumentation_scope = match signal.shared_instrumentation_scope() {
            Some(shared) => shared_input_value(&mut self.instrumentation_scope, shared)?,
            None => InputValue::null(),
        };
        let input = InputValue::object(ADVICE_INPUT_KEYS.into_iter().zip([
            input_value(&sample, sample_maps)?,
            resource,
            instrumentation_scope,
            input_value(&registry_attribute, AttributeMaps::Omit)?,
            input_value(&registry_group, AttributeMaps::Omit)?,
        ]));
        let mut findings = self.check(input)?;

        // Populate signal_type and signal_name from the parent signal if not already set
        for finding in &mut findings {
            if finding.signal_type.is_none() {
                finding.signal_type = signal.signal_type();
            }
            if finding.signal_name.is_none() {
                finding.signal_name = signal.signal_name();
            }
        }

        // Emit each finding if emitter available
        emit_findings(&findings, &sample, otlp_emitter.as_deref(), signal);

        Ok(findings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn input_schema_requires_every_input_key() {
        for schema in [
            LiveCheckAdviceInputV1::json_schema(),
            LiveCheckAdviceInputV2::json_schema(),
        ] {
            let mut properties: Vec<&str> = schema
                .get("properties")
                .and_then(Value::as_object)
                .expect("properties")
                .keys()
                .map(String::as_str)
                .collect();
            let mut required: Vec<&str> = schema
                .get("required")
                .and_then(Value::as_array)
                .expect("required")
                .iter()
                .filter_map(Value::as_str)
                .collect();
            let mut keys = ADVICE_INPUT_KEYS.to_vec();
            properties.sort_unstable();
            required.sort_unstable();
            keys.sort_unstable();
            assert_eq!(properties, keys);
            assert_eq!(required, keys);
        }
    }

    #[test]
    fn builtin_source_is_parsed_from_its_uri() {
        assert_eq!(
            AdvicePolicySource::builtin(BUILTIN_ADVICE_POLICIES).expect("a known built-in"),
            Some(AdvicePolicySource::Builtin)
        );
        assert_eq!(
            AdvicePolicySource::builtin("policies").expect("not a built-in"),
            None
        );
        assert!(AdvicePolicySource::builtin("builtin://unknown.rego").is_err());
    }

    #[test]
    fn adds_a_map_next_to_each_attribute_list() {
        let mut sample = json!({
            "span": {
                "name": "checkout",
                "attributes": [
                    {"name": "error.type", "value": "timeout", "type": "string"},
                    {"name": "retry.count", "value": 2},
                    {"name": "no.value"}
                ],
                "span_events": [
                    {"name": "retry", "attributes": [{"name": "attempt", "value": 1}]}
                ],
                "span_links": [{"attributes": []}]
            }
        });
        add_attributes_by_key(&mut sample);

        let span = &sample["span"];
        assert_eq!(
            span["attributes_by_key"],
            json!({"error.type": "timeout", "retry.count": 2, "no.value": null})
        );
        assert_eq!(
            span["span_events"][0]["attributes_by_key"],
            json!({"attempt": 1})
        );
        assert_eq!(span["span_links"][0]["attributes_by_key"], json!({}));
        assert_eq!(span["attributes"].as_array().map(Vec::len), Some(3));
    }

    #[test]
    fn adds_a_map_for_exemplar_filtered_attributes() {
        let mut sample = json!({
            "number_data_point": {
                "attributes": [{"name": "state", "value": "idle"}],
                "exemplars": [
                    {"filtered_attributes": [{"name": "user.id", "value": "u1"}]}
                ]
            }
        });
        add_attributes_by_key(&mut sample);

        let point = &sample["number_data_point"];
        assert_eq!(point["attributes_by_key"], json!({"state": "idle"}));
        assert_eq!(
            point["exemplars"][0]["filtered_attributes_by_key"],
            json!({"user.id": "u1"})
        );
    }

    #[test]
    fn attribute_values_and_results_are_left_unchanged() {
        let nested = json!({"attributes": [{"name": "inner", "value": 1}]});
        let mut sample = json!({
            "log": {
                "attributes": [{"name": "payload", "value": nested.clone()}],
                "live_check_result": {"all_advice": [{"context": nested.clone()}]}
            }
        });
        add_attributes_by_key(&mut sample);

        let log = &sample["log"];
        assert_eq!(log["attributes"][0]["value"], nested);
        assert_eq!(log["attributes_by_key"]["payload"], nested);
        assert_eq!(log["live_check_result"]["all_advice"][0]["context"], nested);
    }

    #[test]
    fn policy_timeout_bounds_slow_advice_and_allows_unlimited() {
        use crate::sample_attribute::SampleAttribute;
        use std::sync::Arc;
        use weaver_forge::v1::registry::ResolvedRegistry;

        let temp_dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(
            temp_dir.path().join("slow.rego"),
            r#"
package live_check_advice
import rego.v1

deny contains finding if {
    heavy := [x | some i in numbers.range(1, 200); some j in numbers.range(1, 200); x := i + j]
    count(heavy) == 0
    finding := {"type": "advice", "advice_type": "slow", "advice_level": "violation", "message": "unreachable"}
}
"#,
        )
        .expect("write slow advice policy");

        let registry = crate::VersionedRegistry::V1(Box::new(ResolvedRegistry {
            registry_url: "https://example.com/1.0.0".to_owned(),
            groups: vec![],
        }));
        let live_checker = LiveChecker::new(Arc::new(registry), vec![]);
        let advisor = RegoAdvisor::new(&live_checker, &[temp_dir.path().into()], &None, &None)
            .expect("create RegoAdvisor");

        let attr = SampleAttribute {
            name: "test.attr".to_owned(),
            value: None,
            r#type: None,
            live_check_result: None,
        };
        let signal = Sample::Attribute(attr.clone());

        let mut bounded = advisor
            .clone()
            .with_policy_timeout(Some(Duration::from_nanos(1)));
        let err = bounded
            .advise(SampleRef::Attribute(&attr), &signal, None, None, None)
            .expect_err("slow advice policy should hit 1ns timeout");
        assert!(
            matches!(&err, Error::AdviceError { error } if error.contains("--policy-timeout")),
            "unexpected error: {err:?}"
        );

        let mut unlimited = advisor.with_policy_timeout(None);
        let findings = unlimited
            .advise(SampleRef::Attribute(&attr), &signal, None, None, None)
            .expect("unlimited timeout should allow slow advice policy to finish");
        assert!(findings.is_empty());
    }

    #[test]
    fn jq_limits_bound_custom_preprocessor() {
        use std::sync::Arc;
        use weaver_forge::v1::registry::ResolvedRegistry;

        let temp_dir = tempfile::tempdir().expect("temp dir");
        let jq_path = temp_dir.path().join("preprocessor.jq");
        std::fs::write(&jq_path, "range(5)").expect("write jq preprocessor");

        let registry = crate::VersionedRegistry::V1(Box::new(ResolvedRegistry {
            registry_url: "https://example.com/1.0.0".to_owned(),
            groups: vec![],
        }));
        let live_checker = LiveChecker::new(Arc::new(registry), vec![]);

        let tight_limits = JqLimits {
            max_results: Some(2),
            ..JqLimits::default()
        };
        let result = RegoAdvisor::new_with_jq_limits(
            &live_checker,
            &[],
            &Some(jq_path.clone()),
            &None,
            tight_limits,
        );
        let err = match result {
            Ok(_) => panic!("tight jq limit should reject 5 preprocessor results"),
            Err(err) => err,
        };
        assert!(
            matches!(&err, Error::AdviceError { error } if error.contains("maximum allowed result count of 2")),
            "unexpected error: {err:?}"
        );

        let object_jq_path = temp_dir.path().join("object.jq");
        std::fs::write(&object_jq_path, "{}").expect("write object jq preprocessor");
        assert!(RegoAdvisor::new_with_jq_limits(
            &live_checker,
            &[],
            &Some(object_jq_path),
            &None,
            tight_limits,
        )
        .is_ok());
    }
}
