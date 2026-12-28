// SPDX-License-Identifier: Apache-2.0

//! Semantic convention specification loading and version detection.

use crate::convert::v2_to_v1_spec;
use crate::forward_compat::{
    annotate_schema, check_recognized_annotations, is_strict_mode_enabled, parse_v2_minor,
    prune_unknown, DEFINITION_MINOR_VERSION,
};
use crate::json_schema::JsonSchemaValidator;
use crate::provenance::Provenance;
use crate::schema_url::SchemaUrl;
use crate::v1::group::GroupSpec;
use crate::v1::semconv::Imports as V1Imports;
pub use crate::v1::semconv::{SemConvSpecV1, SemConvSpecV1WithProvenance};
use crate::v2::{
    attribute::AttributeDef,
    attribute_group::AttributeGroup,
    entity::{Entity, EntityRefinement},
    event::{Event, EventRefinement},
    metric::{Metric, MetricRefinement},
    span::{Span, SpanRefinement},
    Imports as V2Imports, SemConvSpecV2,
};
use crate::{
    read_bounded_yaml_file, yaml_size_limit_error, BoundedReadError, Error,
    DEFAULT_MAX_YAML_FILE_BYTES,
};
use schemars::JsonSchema;
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Component, Path};
use std::sync::OnceLock;
use weaver_common::result::WResult;

static VALIDATOR_V1: OnceLock<JsonSchemaValidator> = OnceLock::new();
static VALIDATOR_V2: OnceLock<JsonSchemaValidator> = OnceLock::new();
static PRUNING_SCHEMA_V2: OnceLock<Value> = OnceLock::new();

/// A versioned semantic convention file.
#[derive(Serialize, Debug, Clone, JsonSchema)]
#[serde(tag = "file_format")]
#[allow(
    clippy::large_enum_variant,
    reason = "We plan to remove the variant in the future, and want SemconvSpecV2 (largest) to remain on stack."
)]
pub enum Versioned {
    /// Version 1 of the semantic convention schema.
    #[serde(rename = "definition/1")]
    V1(SemConvSpecV1),
    /// Version 2 of the semantic convention schema.
    #[serde(rename = "definition/2")]
    V2(SemConvSpecV2),
}

/// A wrapper for a [`Versioned`] with its provenance.
#[derive(Debug, Clone)]
pub struct SemConvSpecWithProvenance {
    /// The semantic convention spec.
    pub spec: Versioned,
    /// The provenance of the semantic convention spec (path or URL).
    pub provenance: Provenance,
}

impl Versioned {
    /// Converts this versioned spec into the file_format 1 specification.
    ///
    /// `file_name`: A unique identifier to use for synthetic group ids in this semconv, if needed.
    #[must_use]
    pub fn into_v1(self, file_name: &str) -> SemConvSpecV1 {
        match self {
            Versioned::V1(v1) => v1,
            Versioned::V2(v2) => v2_to_v1_spec(v2, file_name),
        }
    }

    /// Validates invariants on the model.
    pub fn validate(self, provenance: &str) -> WResult<Self, Error> {
        let provenance = provenance.replace('\\', "/");
        match self {
            Versioned::V1(v1) => v1.validate(&provenance).map(Versioned::V1),
            Versioned::V2(v2) => v2.validate(&provenance).map(Versioned::V2),
        }
    }
}

/// Converts normal path components of `path` (stripping file extensions) into a dot-separated identifier.
fn provenance_path_to_name(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let mut result = String::with_capacity(normalized.len());
    let mut need_dot = false;
    let p = Path::new(&normalized);
    for component in p.components() {
        if let Component::Normal(part) = component {
            if let Some(safe_name) = Path::new(part)
                .file_stem()
                .and_then(|stem| stem.to_str())
                .or(part.to_str())
            {
                if need_dot {
                    result.push('.');
                }
                result.push_str(safe_name);
                need_dot = true;
            }
        }
    }

    result
}

/// The detected file format of a semantic convention spec.
#[derive(Debug)]
enum FileFormat {
    /// Explicit `file_format: definition/1` (or legacy `version: 1`).
    V1,
    /// Explicit `file_format: definition/2[.<minor>]` (or legacy `version: 2`).
    V2 {
        /// The declared minor version (`0` when omitted).
        minor: u32,
    },
    /// No `file_format` or `version` field — treated as V1.
    Unversioned,
}

impl FileFormat {
    /// Detects the file format of a semantic convention spec from its YAML representation
    /// and produces warnings for deprecated formats.
    /// Returns an error if the file format is invalid.
    fn detect(
        yaml_value: &Value,
        provenance: &str,
        warnings: &mut Vec<Error>,
    ) -> Result<Self, Error> {
        // Check for deprecated version field
        let version = yaml_value
            .get("version")
            .and_then(|v| v.as_str())
            .map(|s| s.to_owned());

        if version.is_some() {
            warnings.push(Error::DeprecatedVersionField {
                provenance: provenance.to_owned(),
            });
        }

        let file_format = yaml_value
            .get("file_format")
            .and_then(|v| v.as_str())
            .map(|s| s.to_owned());

        let v2_minor = file_format
            .as_deref()
            .and_then(|f| parse_v2_minor(f, "definition"))
            .or_else(|| (version.as_deref() == Some("2")).then_some(0));
        let is_v1 =
            file_format == Some("definition/1".to_owned()) || version == Some("1".to_owned());

        if let Some(minor) = v2_minor {
            Ok(FileFormat::V2 { minor })
        } else if is_v1 {
            Ok(FileFormat::V1)
        } else if file_format.is_none() && version.is_none() {
            Ok(FileFormat::Unversioned)
        } else {
            Err(Error::InvalidFileFormat {
                field_key: if version.is_some() {
                    "version".to_owned()
                } else {
                    "file_format".to_owned()
                },
                field_value: version
                    .as_deref()
                    .or(file_format.as_deref())
                    .unwrap_or("unknown")
                    .to_owned(),
            })
        }
    }

    /// Returns the JSON schema validator for this file format, initializing it if necessary.
    fn validator(&self) -> &'static JsonSchemaValidator {
        match self {
            FileFormat::V1 | FileFormat::Unversioned => {
                VALIDATOR_V1.get_or_init(JsonSchemaValidator::new_for::<SemConvSpecV1>)
            }
            FileFormat::V2 { .. } => {
                VALIDATOR_V2.get_or_init(JsonSchemaValidator::new_for::<SemConvSpecV2>)
            }
        }
    }
}

/// Removes top-level `file_format` and `version` keys from a parsed YAML root mapping.
fn clean_yaml_mapping(yaml_value: Value, provenance: &str) -> Result<Value, Error> {
    let mut mapping = match yaml_value {
        Value::Object(m) => m,
        o => {
            return Err(Error::DeserializationError {
                path_or_url: provenance.to_owned(),
                error: format!("Expected a YAML mapping at the root, but found: {o:?}"),
            })
        }
    };

    _ = mapping.remove("file_format");
    _ = mapping.remove("version");
    Ok(Value::Object(mapping))
}

/// Runs JSON Schema validation to produce a span-annotated error when serde deserialization fails.
fn better_error(
    value: &Value,
    raw_yaml: &str,
    provenance: &str,
    validator: &JsonSchemaValidator,
    e: impl ToString,
) -> Error {
    let fallback = Error::DeserializationError {
        path_or_url: provenance.to_owned(),
        error: e.to_string(),
    };
    match validator.validate_yaml_str(value, raw_yaml, provenance) {
        Ok(()) => fallback,
        Err(better_err) => better_err,
    }
}

/// Deserialization target for V1 semantic convention files that accepts and ignores version header fields.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSemConvSpecV1 {
    #[serde(default)]
    #[allow(dead_code)]
    file_format: Option<IgnoredAny>,
    #[serde(default)]
    #[allow(dead_code)]
    version: Option<IgnoredAny>,
    #[serde(default)]
    groups: Vec<GroupSpec>,
    imports: Option<V1Imports>,
}

impl From<RawSemConvSpecV1> for SemConvSpecV1 {
    fn from(raw: RawSemConvSpecV1) -> Self {
        SemConvSpecV1 {
            groups: raw.groups,
            imports: raw.imports,
        }
    }
}

/// Deserialization target for V2 semantic convention files that accepts and ignores version header fields.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSemConvSpecV2 {
    #[serde(default)]
    #[allow(dead_code)]
    file_format: Option<IgnoredAny>,
    #[serde(default)]
    #[allow(dead_code)]
    version: Option<IgnoredAny>,
    #[serde(default)]
    attributes: Vec<AttributeDef>,
    #[serde(default)]
    entities: Vec<Entity>,
    #[serde(default)]
    events: Vec<Event>,
    #[serde(default)]
    metrics: Vec<Metric>,
    #[serde(default)]
    spans: Vec<Span>,
    #[serde(default)]
    attribute_groups: Vec<AttributeGroup>,
    #[serde(default)]
    entity_refinements: Vec<EntityRefinement>,
    #[serde(default)]
    event_refinements: Vec<EventRefinement>,
    #[serde(default)]
    metric_refinements: Vec<MetricRefinement>,
    #[serde(default)]
    span_refinements: Vec<SpanRefinement>,
    imports: Option<V2Imports>,
}

impl From<RawSemConvSpecV2> for SemConvSpecV2 {
    fn from(raw: RawSemConvSpecV2) -> Self {
        SemConvSpecV2 {
            attributes: raw.attributes,
            entities: raw.entities,
            events: raw.events,
            metrics: raw.metrics,
            spans: raw.spans,
            attribute_groups: raw.attribute_groups,
            entity_refinements: raw.entity_refinements,
            event_refinements: raw.event_refinements,
            metric_refinements: raw.metric_refinements,
            span_refinements: raw.span_refinements,
            imports: raw.imports,
        }
    }
}

/// Parses a YAML string into a [`Versioned`] semantic convention spec, recording format warnings.
fn from_yaml_str(
    raw_yaml: &str,
    provenance: &str,
    warnings: &mut Vec<Error>,
) -> Result<Versioned, Error> {
    from_yaml_str_with_strict(raw_yaml, provenance, is_strict_mode_enabled(), warnings)
}

fn from_yaml_str_with_strict(
    raw_yaml: &str,
    provenance: &str,
    strict: bool,
    warnings: &mut Vec<Error>,
) -> Result<Versioned, Error> {
    let normalized_provenance = provenance.replace('\\', "/");
    let provenance = normalized_provenance.as_str();
    let yaml_value: Value = serde_saphyr::from_str_with_options(
        raw_yaml,
        serde_saphyr::options! { strict_booleans: true },
    )
    .map_err(|e| Error::DeserializationError {
        path_or_url: provenance.to_owned(),
        error: e.to_string(),
    })?;
    let format = FileFormat::detect(&yaml_value, provenance, warnings)?;
    let cleaned = clean_yaml_mapping(yaml_value, provenance)?;
    let validator = format.validator();
    let opts = serde_saphyr::options! { strict_booleans: true };

    match format {
        FileFormat::V2 { minor } => {
            let annotation_issues = check_recognized_annotations(&cleaned);
            if !annotation_issues.is_empty() {
                if !strict && minor > DEFINITION_MINOR_VERSION {
                    for detail in annotation_issues {
                        warnings.push(Error::IgnoredNewerFormatContent {
                            path: provenance.to_owned(),
                            file_format: format!("definition/2.{minor}"),
                            detail,
                        });
                    }
                } else {
                    return Err(Error::DeserializationError {
                        path_or_url: provenance.to_owned(),
                        error: format!(
                            "Invalid recognized annotation(s): {}",
                            annotation_issues.join(", ")
                        ),
                    });
                }
            }
            match serde_saphyr::from_str_with_options::<RawSemConvSpecV2>(raw_yaml, opts.clone()) {
                Ok(raw) => Ok(Versioned::V2(raw.into())),
                Err(_) if !strict && minor > DEFINITION_MINOR_VERSION => {
                    // Written for a newer minor: drop what this build doesn't know and retry.
                    let mut pruned = cleaned;
                    let schema = PRUNING_SCHEMA_V2
                        .get_or_init(|| annotate_schema(validator.schema().clone()));
                    let ignored = prune_unknown(&mut pruned, schema);
                    // Preserve YAML scalar coercion for fields such as numeric-looking units.
                    let pruned_yaml = serde_saphyr::to_string(&pruned)
                        .map_err(|e| better_error(&pruned, raw_yaml, provenance, validator, e))?;
                    let raw =
                        serde_saphyr::from_str_with_options::<RawSemConvSpecV2>(&pruned_yaml, opts)
                            .map_err(|e| {
                                better_error(&pruned, raw_yaml, provenance, validator, e)
                            })?;
                    for detail in ignored {
                        warnings.push(Error::IgnoredNewerFormatContent {
                            path: provenance.to_owned(),
                            file_format: format!("definition/2.{minor}"),
                            detail,
                        });
                    }
                    Ok(Versioned::V2(raw.into()))
                }
                Err(e) => Err(better_error(&cleaned, raw_yaml, provenance, validator, e)),
            }
        }
        FileFormat::V1 | FileFormat::Unversioned => {
            serde_saphyr::from_str_with_options::<RawSemConvSpecV1>(raw_yaml, opts)
                .map(SemConvSpecV1::from)
                .map(Versioned::V1)
                .map_err(|e| better_error(&cleaned, raw_yaml, provenance, validator, e))
        }
    }
}

impl SemConvSpecWithProvenance {
    /// Converts this semconv specification into version 1, preserving provenance.
    #[must_use]
    pub fn into_v1(self) -> SemConvSpecV1WithProvenance {
        let file_name = provenance_path_to_name(&self.provenance.path);
        log::debug!(
            "Translating v2 spec into v1 spec for {file_name}, {}",
            self.provenance.path
        );
        SemConvSpecV1WithProvenance {
            spec: self.spec.into_v1(&file_name),
            provenance: self.provenance,
        }
    }

    /// Creates a semantic convention spec with provenance from a file using the default YAML size limit.
    pub fn from_file<P: AsRef<Path>>(
        schema_url: SchemaUrl,
        path: P,
    ) -> WResult<SemConvSpecWithProvenance, Error> {
        Self::from_file_with_limit(schema_url, path, Some(DEFAULT_MAX_YAML_FILE_BYTES))
    }

    /// Creates a semantic convention spec with provenance from a file with an optional YAML byte size limit (`None` disables the limit).
    pub fn from_file_with_limit<P: AsRef<Path>>(
        schema_url: SchemaUrl,
        path: P,
        max_bytes: Option<u64>,
    ) -> WResult<SemConvSpecWithProvenance, Error> {
        Self::from_file_with_mapped_path_and_limit(schema_url, path, |path| path, max_bytes)
    }

    /// Creates a semantic convention spec with provenance from a file with a mapped path using the default YAML size limit.
    pub fn from_file_with_mapped_path<P, F>(
        schema_url: SchemaUrl,
        path: P,
        path_fixer: F,
    ) -> WResult<SemConvSpecWithProvenance, Error>
    where
        P: AsRef<Path>,
        F: Fn(String) -> String,
    {
        Self::from_file_with_mapped_path_and_limit(
            schema_url,
            path,
            path_fixer,
            Some(DEFAULT_MAX_YAML_FILE_BYTES),
        )
    }

    /// Creates a semantic convention spec with provenance from a file with a mapped path and an optional YAML byte size limit (`None` disables the limit).
    pub fn from_file_with_mapped_path_and_limit<P, F>(
        schema_url: SchemaUrl,
        path: P,
        path_fixer: F,
        max_bytes: Option<u64>,
    ) -> WResult<SemConvSpecWithProvenance, Error>
    where
        P: AsRef<Path>,
        F: Fn(String) -> String,
    {
        let path_str = path.as_ref().display().to_string();
        let provenance = Provenance::new(schema_url, &path_fixer(path_str));
        let raw_yaml = match read_bounded_yaml_file(path.as_ref(), max_bytes) {
            Ok(content) => content,
            Err(BoundedReadError::Io(e)) => {
                return WResult::FatalErr(Error::RegistryNotFound {
                    path_or_url: provenance.path,
                    error: e.to_string(),
                })
            }
            Err(BoundedReadError::TooLarge { max_bytes }) => {
                return WResult::FatalErr(yaml_size_limit_error(
                    "YAML file",
                    max_bytes,
                    &provenance.path,
                ));
            }
        };
        let mut warnings = Vec::new();

        let raw_spec = match from_yaml_str(&raw_yaml, &provenance.path, &mut warnings) {
            Ok(semconv_spec) => semconv_spec.validate(&provenance.path),
            Err(e) => WResult::FatalErr(e),
        };
        let result = raw_spec.map(|spec| SemConvSpecWithProvenance {
            spec,
            provenance: provenance.clone(),
        });
        if warnings.is_empty() {
            result
        } else {
            result.extend_non_fatal_errors(warnings)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error::{InvalidSemConvSpec, RegistryNotFound};
    use std::io::Write;
    use std::path::PathBuf;

    fn make_temp_file(spec: &str) -> tempfile::NamedTempFile {
        let mut temp_file = tempfile::NamedTempFile::new().expect("Failed to create temp file");
        temp_file
            .write_all(spec.as_bytes())
            .expect("Failed to write to temp file");
        temp_file
    }

    fn semconv_from_file(spec: &str) -> WResult<SemConvSpecWithProvenance, Error> {
        let temp_file = make_temp_file(spec);
        SemConvSpecWithProvenance::from_file(SchemaUrl::new_unknown(), temp_file.path())
    }

    #[test]
    fn test_v1_group_requirement_level_is_ignored() {
        let spec = r#"
        groups:
          - id: entity.test
            type: entity
            name: test
            stability: development
            requirement_level: opt_in
            brief: Test entity
            attributes:
              - ref: test.id
                role: identifying
        "#;
        let (_, warnings) = semconv_from_file(spec)
            .into_result_with_non_fatal()
            .unwrap();
        assert!(warnings.iter().any(|w| matches!(
            w,
            Error::RemovedSignalRequirementLevelWarning { signal_type, signal_name, .. }
                if signal_type == "entity" && signal_name == "entity.test"
        )));
    }

    #[test]
    fn test_v2_signal_requirement_level_is_ignored() {
        let spec = r#"
        file_format: definition/2
        metrics:
          - name: test.metric
            instrument: counter
            unit: 1
            brief: Test metric
            stability: development
            requirement_level: opt_in
        spans:
          - type: test.span
            kind: client
            name:
              note: Test
            brief: Test span
            stability: development
            requirement_level: opt_in
        events:
          - name: test.event
            brief: Test event
            stability: development
            requirement_level: opt_in
        entities:
          - type: test.entity
            identity:
              - ref: test.id
            brief: Test entity
            stability: development
            requirement_level: opt_in
        "#;
        let (spec, warnings) = semconv_from_file(spec)
            .into_result_with_non_fatal()
            .unwrap();
        let SemConvSpecWithProvenance {
            spec: Versioned::V2(spec),
            ..
        } = spec
        else {
            panic!("Expected a v2 spec");
        };
        assert_eq!(spec.metrics().len(), 1);
        assert_eq!(spec.metrics()[0].unit, "1");
        assert_eq!(spec.spans().len(), 1);
        assert_eq!(spec.events().len(), 1);
        assert_eq!(spec.entities().len(), 1);
        let mut ignored: Vec<_> = warnings
            .iter()
            .filter_map(|w| match w {
                Error::RemovedSignalRequirementLevelWarning {
                    signal_type,
                    signal_name,
                    ..
                } => Some(format!("{signal_type}:{signal_name}")),
                _ => None,
            })
            .collect();
        ignored.sort_unstable();
        assert_eq!(
            ignored,
            [
                "entity:test.entity",
                "event:test.event",
                "metric:test.metric",
                "span:test.span"
            ]
        );

        let invalid = r#"
        file_format: definition/2
        metrics:
          - name: test.metric
            instrument: counter
            unit: "1"
            brief: Test metric
            stability: development
            requirement_level: opt_in
            unknown_field: true
        "#;
        assert!(from_yaml_str(invalid, "test.yaml", &mut vec![]).is_err());
    }

    #[test]
    fn test_semconv_spec_from_file() {
        let path = PathBuf::from("data/database.yaml");
        let semconv_spec = SemConvSpecWithProvenance::from_file(SchemaUrl::new_unknown(), path)
            .into_result_failing_non_fatal()
            .unwrap();
        assert_eq!(semconv_spec.spec.into_v1("test").groups.len(), 10);

        let path = PathBuf::from("data/non-existing.yaml");
        let semconv_spec = SemConvSpecWithProvenance::from_file(SchemaUrl::new_unknown(), path)
            .into_result_failing_non_fatal();
        assert!(semconv_spec.is_err());
        assert!(matches!(semconv_spec.unwrap_err(), RegistryNotFound { .. }));

        let path = PathBuf::from("data/invalid/invalid-semconv.yaml");
        let semconv_spec = SemConvSpecWithProvenance::from_file(SchemaUrl::new_unknown(), path)
            .into_result_failing_non_fatal();
        assert!(semconv_spec.is_err());
        assert!(matches!(
            semconv_spec.unwrap_err(),
            InvalidSemConvSpec { .. }
        ));
    }

    #[test]
    fn test_semconv_spec_from_file_2() {
        let spec = r#"
        groups:
          - id: "group1"
            stability: "stable"
            brief: "description1"
            span_kind: "client"
            type: span
            attributes:
              - id: "attr1"
                stability: "stable"
                brief: "description1"
                type: "string"
                examples: "example1"
          - id: "group2"
            stability: "stable"
            brief: "description2"
            span_kind: "server"
            type: span
            attributes:
              - id: "attr2"
                stability: "stable"
                brief: "description2"
                type: "int"
        imports:
          metrics:
            - db.*
          events:
            - db.*
          entities:
            - host
          spans:
            - db.*
          attribute_groups:
            - db.*
        "#;

        let semconv_spec = semconv_from_file(spec)
            .into_result_failing_non_fatal()
            .unwrap()
            .spec
            .into_v1("test");
        assert_eq!(semconv_spec.groups.len(), 2);
        assert!(semconv_spec.imports.is_some());
    }

    #[test]
    fn test_versioned_semconv() {
        let v1_yaml = r#"
        file_format: definition/1
        groups:
          - id: "group1"
            brief: "description1"
            stability: "stable"
            type: attribute_group
            attributes:
              - id: "attr1"
                type: "int"
                brief: "desc"
                stability: "stable"
        "#;
        let v1 = semconv_from_file(v1_yaml)
            .into_result_failing_non_fatal()
            .unwrap();
        assert!(matches!(v1.spec, Versioned::V1(_)));

        let v1_with_templates = r#"
        groups:
          - id: "span1"
            brief: "description1"
            stability: "stable"
            type: span
            span_kind: "internal"
            attributes:
              - id: "attr1"
                type: "string"
                brief: "test attr"
                examples: "test"
            span_name:
              templates:
                - pattern: "{foo}"
        "#;
        let res = semconv_from_file(v1_with_templates).into_result_failing_non_fatal();
        assert!(res.is_err(), "v1 yaml must reject span name templates");

        let v2_yaml = r#"
        file_format: definition/2
        attributes:
          - key: "attr1"
            type: string
            brief: "desc"
            stability: stable
        "#;
        let (v2, _) = semconv_from_file(v2_yaml)
            .into_result_with_non_fatal()
            .unwrap();
        assert!(matches!(v2.spec, Versioned::V2(_)));
    }

    #[test]
    fn test_provenance_path_to_name_helper() {
        assert_eq!(
            provenance_path_to_name("data/database.yaml"),
            "data.database"
        );
        assert_eq!(provenance_path_to_name("simple.yaml"), "simple");
        assert_eq!(
            provenance_path_to_name("a/b/c/file.semconv.yaml"),
            "a.b.c.file.semconv"
        );
        assert_eq!(
            provenance_path_to_name(r"a\b\c\file.semconv.yaml"),
            "a.b.c.file.semconv"
        );
    }

    #[test]
    fn test_from_file_with_mapped_windows_path_normalizes_provenance() {
        let valid_with_warnings = r#"
        file_format: 'definition/2'
        metrics:
          - name: test.metric
            instrument: counter
            unit: "1"
            brief: Test metric
            stability: development
            requirement_level: required
        "#;
        let temp_file = make_temp_file(valid_with_warnings);
        let (spec, nfes) = SemConvSpecWithProvenance::from_file_with_mapped_path(
            SchemaUrl::new_unknown(),
            temp_file.path(),
            |_| r"data\sub\metrics.yaml".to_owned(),
        )
        .into_result_with_non_fatal()
        .unwrap();

        assert_eq!(spec.provenance.path, "data/sub/metrics.yaml");
        assert!(nfes.iter().any(|e| matches!(
            e,
            Error::RemovedSignalRequirementLevelWarning { path_or_url, .. }
                if path_or_url == "data/sub/metrics.yaml"
        )));

        let duplicate_ref_spec = r#"
        file_format: 'definition/2'
        metrics:
          - name: test.metric
            instrument: counter
            unit: "1"
            brief: Test metric
            stability: development
            attributes:
              - ref: dup.attr
              - ref: dup.attr
        "#;
        let dup_temp = make_temp_file(duplicate_ref_spec);
        let err = SemConvSpecWithProvenance::from_file_with_mapped_path(
            SchemaUrl::new_unknown(),
            dup_temp.path(),
            |_| r"data\sub\dup.yaml".to_owned(),
        )
        .into_result_failing_non_fatal()
        .unwrap_err();
        assert!(matches!(
            err,
            Error::CompoundError(ref errs)
                if errs.iter().any(|e| matches!(
                    e,
                    Error::DuplicateAttributeRef { provenance: Some(p), .. }
                        if p == "data/sub/dup.yaml"
                ))
        ));

        let missing_err = SemConvSpecWithProvenance::from_file_with_mapped_path(
            SchemaUrl::new_unknown(),
            PathBuf::from(r"data\sub\non-existing.yaml"),
            |p| p,
        )
        .into_result_failing_non_fatal()
        .unwrap_err();
        assert!(matches!(
            missing_err,
            RegistryNotFound { ref path_or_url, .. }
                if path_or_url == "data/sub/non-existing.yaml"
        ));
    }

    #[test]
    fn test_semconv_spec_with_provenance_from_file_v2() {
        let spec = r#"
        file_format: 'definition/2'
        attributes:
        - key: "attr1"
          stability: "stable"
          brief: "description1"
          type: "string"
          examples: ["example1"]
        spans:
        - type: "group2"
          stability: "stable"
          brief: "description2"
          kind: "server"
          name:
           note: "{myspan}"
          attributes:
            - ref: "attr1"
        imports:
          metrics:
            - foo/*
        "#;

        let (semconv_spec, _) = semconv_from_file(spec)
            .into_result_with_non_fatal()
            .unwrap();

        let spec_v1 = semconv_spec.clone().into_v1().spec;
        assert_eq!(spec_v1.groups.len(), 2);
        let mut group_ids: Vec<&str> = spec_v1.groups.iter().map(|g| g.id.as_str()).collect();
        group_ids.sort();
        assert_eq!(
            format!(
                "registry.{}",
                provenance_path_to_name(&semconv_spec.provenance.path)
            ),
            group_ids[0]
        );
        assert_eq!("span.group2", group_ids[1]);
    }

    #[test]
    fn test_newer_definition_minor_is_v2() {
        for file_format in ["definition/2.0", "definition/2.1"] {
            let spec = format!(
                "file_format: '{file_format}'\nattributes:\n- key: attr1\n  stability: stable\n  brief: b\n  type: string\n"
            );
            let (semconv_spec, _) = semconv_from_file(&spec)
                .into_result_with_non_fatal()
                .unwrap();
            assert!(
                matches!(semconv_spec.spec, Versioned::V2(_)),
                "{file_format}"
            );
        }
        assert!(semconv_from_file("file_format: 'definition/3.0'\n")
            .into_result_with_non_fatal()
            .is_err());
    }

    #[test]
    fn test_error_message_bad_format() {
        let spec = r#"
        file_format: 'definition/24'
        attributes:
        - key: "attr1"
          stability: "stable"
          brief: "description1"
          type: "string"
          examples: ["example1"]
        "#;

        let result = semconv_from_file(spec);
        assert!(result.is_fatal());
        let error_message = match result {
            WResult::FatalErr(e) => e.to_string(),
            _ => panic!("Expected fatal error"),
        };
        assert!(
            error_message.contains("Invalid file format: `file_format: definition/24`. Expected 'file_format: definition/1' or 'file_format: definition/2.<minor>'"),
            "Actual error message: {error_message}"
        );
    }

    #[test]
    fn test_error_message_invalid_v1() {
        let spec = r#"
        file_format: 'definition/1'
        attributes:
        - key: "attr1"
        "#;

        let result = semconv_from_file(spec);
        assert!(result.is_fatal());
        let error_message = match result {
            WResult::FatalErr(e) => e.to_string(),
            _ => panic!("Expected fatal error"),
        };
        assert!(
            error_message.contains("Object contains unexpected properties: attributes. These properties are not defined in the schema."),
            "Actual error message: {error_message}"
        );
    }

    #[test]
    fn test_error_message_invalid_unversioned() {
        let spec = r#"
        attributes:
        - key: "attr1"
        "#;

        let result = semconv_from_file(spec);
        assert!(result.is_fatal());
        let error_message = match result {
            WResult::FatalErr(e) => e.to_string(),
            _ => panic!("Expected fatal error"),
        };
        assert!(
            error_message.contains("Object contains unexpected properties: attributes. These properties are not defined in the schema."),
            "Actual error message: {error_message}"
        );
    }

    #[test]
    fn test_error_message_invalid_format_2() {
        let spec = r#"
        file_format: 'definition/2'
        groups:
          - id: group
        "#;

        let result = semconv_from_file(spec);
        assert!(result.is_fatal());
        let error_message = match result {
            WResult::FatalErr(e) => e.to_string(),
            _ => panic!("Expected fatal error"),
        };
        assert!(
            error_message.contains("Object contains unexpected properties: groups. These properties are not defined in the schema."),
            "Actual error message: {error_message}"
        );
    }

    #[test]
    fn test_oversized_yaml_file_is_rejected_and_unlimited_disables_bound() {
        let temp_file = tempfile::NamedTempFile::new().expect("temp file");
        temp_file
            .as_file()
            .set_len(DEFAULT_MAX_YAML_FILE_BYTES + 1)
            .expect("set_len");

        let result =
            SemConvSpecWithProvenance::from_file(SchemaUrl::new_unknown(), temp_file.path());
        match result {
            WResult::FatalErr(Error::DeserializationError { error, .. }) => {
                assert!(
                    error.contains("exceeds maximum supported size"),
                    "Actual error: {error}"
                );
                assert!(
                    error.contains("--max-yaml-file-size"),
                    "Actual error: {error}"
                );
                assert!(
                    error.contains("[registry].max_yaml_file_size"),
                    "Actual error: {error}"
                );
                assert!(error.contains("unlimited"), "Actual error: {error}");
            }
            _ => panic!("Expected FatalErr(DeserializationError)"),
        }

        // Custom limit rejects a valid spec exceeding it, while `None` (unlimited) allows it.
        let valid_spec = "\
file_format: 'definition/1'
groups:
  - id: test.group
    type: attribute_group
    stability: stable
    brief: test group
    attributes:
      - id: test.attr
        type: string
        stability: stable
        brief: test attr
        examples: [\"a\"]
";
        let valid_file = make_temp_file(valid_spec);
        let custom_err = SemConvSpecWithProvenance::from_file_with_limit(
            SchemaUrl::new_unknown(),
            valid_file.path(),
            Some(32),
        );
        assert!(matches!(
            custom_err,
            WResult::FatalErr(Error::DeserializationError { .. })
        ));

        let unlimited_ok = SemConvSpecWithProvenance::from_file_with_limit(
            SchemaUrl::new_unknown(),
            valid_file.path(),
            None,
        )
        .into_result_failing_non_fatal()
        .expect("unlimited limit should parse valid spec");
        assert_eq!(unlimited_ok.spec.into_v1("test").groups.len(), 1);
    }

    #[test]
    fn test_yaml_alias_bomb_is_rejected() {
        let bomb = "\
file_format: 'definition/1'
a: &a [\"lol\", \"lol\", \"lol\", \"lol\", \"lol\", \"lol\", \"lol\", \"lol\", \"lol\"]
b: &b [*a, *a, *a, *a, *a, *a, *a, *a, *a]
c: &c [*b, *b, *b, *b, *b, *b, *b, *b, *b]
d: &d [*c, *c, *c, *c, *c, *c, *c, *c, *c]
e: &e [*d, *d, *d, *d, *d, *d, *d, *d, *d]
f: &f [*e, *e, *e, *e, *e, *e, *e, *e, *e]
g: &g [*f, *f, *f, *f, *f, *f, *f, *f, *f]
h: &h [*g, *g, *g, *g, *g, *g, *g, *g, *g]
i: [*h, *h, *h, *h, *h, *h, *h, *h, *h]
";
        let mut warnings = Vec::new();
        let result = from_yaml_str(bomb, "bomb.yaml", &mut warnings);
        assert!(
            matches!(result, Err(Error::DeserializationError { .. })),
            "Expected DeserializationError for YAML alias bomb, got {result:?}"
        );
    }

    #[test]
    fn test_deeply_nested_yaml_is_rejected() {
        let depth = 80;
        let mut nested = String::new();
        for _ in 0..depth {
            nested.push_str("{a: ");
        }
        nested.push('1');
        for _ in 0..depth {
            nested.push('}');
        }

        let mut warnings = Vec::new();
        let result = from_yaml_str(&nested, "deep.yaml", &mut warnings);
        assert!(
            matches!(result, Err(Error::DeserializationError { .. })),
            "Expected DeserializationError for deeply nested YAML, got {result:?}"
        );
    }

    const SPEC_WITH_FUTURE_CONTENT: &str = r#"
attributes:
  - key: a
    type: string
    brief: b
    stability: stable
    future_field: x
  - key: c
    type: future_type
    brief: b
    stability: stable
"#;

    #[test]
    fn test_known_minor_with_unknown_content_fails() {
        for file_format in ["definition/2", "definition/2.0"] {
            let spec = format!("file_format: {file_format}{SPEC_WITH_FUTURE_CONTENT}");
            assert!(
                semconv_from_file(&spec).is_fatal(),
                "{file_format} must be strict"
            );
        }
    }

    #[test]
    fn test_newer_minor_ignores_unknown_content() {
        let spec = format!("file_format: definition/2.1{SPEC_WITH_FUTURE_CONTENT}");
        let (spec, nfes) = semconv_from_file(&spec)
            .into_result_with_non_fatal()
            .expect("newer minor loads");
        let Versioned::V2(v2) = spec.spec else {
            panic!("expected v2 spec");
        };
        assert_eq!(v2.attributes().len(), 2);
        let details: Vec<(&str, &str)> = nfes
            .iter()
            .map(|e| match e {
                Error::IgnoredNewerFormatContent {
                    file_format,
                    detail,
                    ..
                } => (file_format.as_str(), detail.as_str()),
                other => panic!("unexpected warning: {other:?}"),
            })
            .collect();
        assert_eq!(
            details,
            vec![
                ("definition/2.1", "attributes[0].future_field"),
                (
                    "definition/2.1",
                    "attributes[1].type: \"future_type\" -> \"any\""
                ),
            ]
        );
    }

    #[test]
    fn test_recognized_annotations_strict_on_known_minor_lenient_on_newer() {
        let body = "\nattributes:\n  - key: a\n    type: string\n    brief: b\n    stability: stable\n    annotations:\n      dependency_resolution:\n        exclude: \"yes\"\n        future_opt: true\n";
        let known = format!("file_format: definition/2.0{body}");
        assert!(semconv_from_file(&known).is_fatal());

        let newer = format!("file_format: definition/2.1{body}");
        let (spec, nfes) = semconv_from_file(&newer)
            .into_result_with_non_fatal()
            .expect("newer minor loads with unrecognized annotation shape");
        let Versioned::V2(v2) = spec.spec else {
            panic!("expected v2 spec");
        };
        assert!(v2.attributes()[0]
            .common
            .annotations
            .contains_key("dependency_resolution"));
        let details: Vec<&str> = nfes
            .iter()
            .map(|e| match e {
                Error::IgnoredNewerFormatContent { detail, .. } => detail.as_str(),
                other => panic!("unexpected warning: {other:?}"),
            })
            .collect();
        assert_eq!(
            details,
            vec![
                "attributes[0].annotations.dependency_resolution.exclude: expected boolean",
                "attributes[0].annotations.dependency_resolution.future_opt: unknown annotation property",
            ]
        );
    }

    #[test]
    fn test_newer_minor_without_unknown_content_has_no_warning() {
        let spec = "file_format: definition/2.7\nattributes:\n  - key: a\n    type: string\n    brief: b\n    stability: stable\n";
        let (_, nfes) = semconv_from_file(spec)
            .into_result_with_non_fatal()
            .expect("newer minor loads");
        assert!(nfes.is_empty(), "{nfes:?}");
    }

    #[test]
    fn test_newer_minor_preserves_unquoted_metric_unit() {
        for extra_field in ["", "future_field: true\n"] {
            let spec = format!(
                "file_format: definition/2.1\n{extra_field}metrics:\n  - name: requests\n    instrument: counter\n    unit: 1\n    brief: Request count\n    stability: stable\n"
            );
            let (spec, warnings) = semconv_from_file(&spec)
                .into_result_with_non_fatal()
                .expect("unquoted unit loads with or without unknown content");
            let Versioned::V2(v2) = spec.spec else {
                panic!("expected v2 spec");
            };
            assert_eq!(v2.metrics()[0].unit, "1");
            if extra_field.is_empty() {
                assert!(warnings.is_empty(), "{warnings:?}");
            } else {
                assert!(matches!(
                    warnings.as_slice(),
                    [Error::IgnoredNewerFormatContent { detail, .. }]
                        if detail == "future_field"
                ));
            }
        }
    }

    #[test]
    fn test_newer_minor_still_fails_on_closed_enum_and_invalid_content() {
        for body in [
            "metrics:\n  - name: m\n    instrument: future_instrument\n    unit: '1'\n    brief: b\n    stability: stable\n",
            "attributes:\n  - key: a\n    type: string\n    stability: stable\n",
        ] {
            let spec = format!("file_format: definition/2.1\n{body}");
            assert!(semconv_from_file(&spec).is_fatal(), "{body}");
        }
    }

    #[test]
    fn test_unsupported_major_fails() {
        let spec = format!("file_format: definition/3.0{SPEC_WITH_FUTURE_CONTENT}");
        assert!(matches!(
            semconv_from_file(&spec),
            WResult::FatalErr(Error::InvalidFileFormat { .. })
        ));
    }

    #[test]
    fn test_strict_mode_validates_newer_minor_strictly() {
        let with_unknown = format!("file_format: definition/2.1{SPEC_WITH_FUTURE_CONTENT}");
        let mut warnings = vec![];
        assert!(
            from_yaml_str_with_strict(&with_unknown, "test.yaml", true, &mut warnings).is_err(),
            "strict mode must reject unknown fields/variants on a newer minor"
        );

        let known_only = "file_format: definition/2.1\nattributes:\n  - key: a\n    type: string\n    brief: b\n    stability: stable\n";
        assert!(
            from_yaml_str_with_strict(known_only, "test.yaml", true, &mut warnings).is_ok(),
            "strict mode accepts a newer minor with only known content"
        );
    }
}
