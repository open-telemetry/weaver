// SPDX-License-Identifier: Apache-2.0

#![doc = include_str!("../README.md")]

use crate::Error::CompoundError;
use miette::{Diagnostic, NamedSource, SourceSpan};
use schemars::{json_schema, JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;
use std::cmp::Ordering;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use weaver_common::diagnostic::{DiagnosticMessage, DiagnosticMessages};
use weaver_common::error::{format_errors, WeaverError};
use weaver_common::serialize_normalized_path;

pub mod attribute_role;
pub use attribute_role::AttributeRole;
pub mod convert;
pub mod deprecated;
pub mod json_schema;
pub mod provenance;
pub mod registry_repo;
pub mod schema_url;
pub mod semconv;
pub mod v1;
pub mod v2;

/// Default maximum size in bytes accepted when reading a single YAML file into memory (64 MiB).
pub const DEFAULT_MAX_YAML_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Error returned when reading a YAML file with a byte size limit.
#[derive(Debug)]
pub enum BoundedReadError {
    /// Underlying filesystem or UTF-8 validation failure.
    Io(std::io::Error),
    /// Input exceeded `max_bytes`.
    TooLarge {
        /// Configured byte limit that was exceeded.
        max_bytes: u64,
    },
}

/// Formats an actionable size-limit message for oversized YAML files.
#[must_use]
pub fn yaml_size_limit_message(kind: &str, max_bytes: u64) -> String {
    format!(
        "{kind} exceeds maximum supported size of {max_bytes} bytes. \
         Increase it with `--max-yaml-file-size <SIZE>` or `[registry].max_yaml_file_size` in `.weaver.toml` (use `unlimited` or `0` to disable)"
    )
}

/// Builds an actionable size-limit error for oversized YAML files.
#[must_use]
pub fn yaml_size_limit_error(kind: &str, max_bytes: u64, path_or_url: &str) -> Error {
    Error::DeserializationError {
        path_or_url: path_or_url.to_owned(),
        error: yaml_size_limit_message(kind, max_bytes),
    }
}

/// Reads at most `max_bytes` UTF-8 bytes from `path`, or the entire file when `max_bytes` is `None`.
pub fn read_bounded_yaml_file(
    path: &std::path::Path,
    max_bytes: Option<u64>,
) -> Result<String, BoundedReadError> {
    let file = std::fs::File::open(path).map_err(BoundedReadError::Io)?;
    read_bounded_utf8(file, max_bytes)
}

fn read_bounded_utf8<R: std::io::Read>(
    mut reader: R,
    max_bytes: Option<u64>,
) -> Result<String, BoundedReadError> {
    use std::io::Read;

    let mut bytes = Vec::new();
    if let Some(max_bytes) = max_bytes {
        let limit = max_bytes.saturating_add(1);
        let _ = reader
            .take(limit)
            .read_to_end(&mut bytes)
            .map_err(BoundedReadError::Io)?;
        if bytes.len() as u64 > max_bytes {
            return Err(BoundedReadError::TooLarge { max_bytes });
        }
    } else {
        let _ = reader
            .read_to_end(&mut bytes)
            .map_err(BoundedReadError::Io)?;
    }
    String::from_utf8(bytes)
        .map_err(|e| BoundedReadError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, e)))
}

#[cfg(test)]
mod bounded_read_tests {
    use super::*;

    #[test]
    fn accepts_exact_limit_and_rejects_one_byte_over_including_multibyte_utf8() {
        let exact = read_bounded_utf8(&b"hello"[..], Some(5));
        assert_eq!(exact.ok().as_deref(), Some("hello"));

        let over = read_bounded_utf8(&b"hello!"[..], Some(5));
        assert!(matches!(
            over,
            Err(BoundedReadError::TooLarge { max_bytes: 5 })
        ));

        // Multi-byte UTF-8 character straddling the byte limit must report TooLarge, not InvalidData.
        let split_utf8 = read_bounded_utf8("abcd🦀".as_bytes(), Some(5));
        assert!(matches!(
            split_utf8,
            Err(BoundedReadError::TooLarge { max_bytes: 5 })
        ));

        // Unlimited (`None`) disables the byte bound.
        let unlimited = read_bounded_utf8(&b"hello world!"[..], None);
        assert_eq!(unlimited.ok().as_deref(), Some("hello world!"));
    }

    #[test]
    fn read_bounded_yaml_file_reports_io_and_size_limit_errors() {
        let missing = read_bounded_yaml_file(
            std::path::Path::new("tests/test_data/definitely_does_not_exist.yaml"),
            Some(DEFAULT_MAX_YAML_FILE_BYTES),
        );
        assert!(matches!(missing, Err(BoundedReadError::Io(_))));

        let tmp = tempfile::NamedTempFile::new().expect("temp file");
        std::fs::write(tmp.path(), "schema_url: https://example.com/1.0.0\n").expect("write");
        let over = read_bounded_yaml_file(tmp.path(), Some(4));
        assert!(matches!(
            over,
            Err(BoundedReadError::TooLarge { max_bytes: 4 })
        ));

        let ok = read_bounded_yaml_file(tmp.path(), None).expect("unlimited read");
        assert!(ok.contains("schema_url"));

        let err = yaml_size_limit_error("YAML file", 4, "manifest.yaml");
        assert!(matches!(
            err,
            Error::DeserializationError { ref error, .. }
                if error.contains("--max-yaml-file-size") && error.contains("[registry].max_yaml_file_size")
        ));
    }
}

/// Formats an optional provenance string as a trailing `Provenance: ...` line.
fn format_provenance(provenance: &Option<String>) -> String {
    match provenance {
        Some(p) => format!("\nProvenance: {p}"),
        None => String::new(),
    }
}

/// An error that can occur while loading a semantic convention registry.
#[derive(thiserror::Error, Debug, Clone, PartialEq, Serialize, Diagnostic)]
#[non_exhaustive]
pub enum Error {
    /// An attribute reference is duplicated within the same signal, group, entity, or refinement.
    #[error("Duplicate attribute ref `{attribute_key}` in {signal_type} `{signal_name}`{section}{provenance}", section = .section.as_ref().map(|s| format!(" ({s})")).unwrap_or_default(), provenance = format_provenance(.provenance))]
    #[diagnostic(help(
        "Remove the duplicate attribute reference `{attribute_key}` or rename one of them."
    ))]
    DuplicateAttributeRef {
        /// The kind of definition (a signal type or `attribute_group`).
        signal_type: &'static str,
        /// The name of the definition.
        signal_name: String,
        /// The duplicate attribute key.
        attribute_key: String,
        /// The part of the definition holding the duplicate (e.g. `identity`, `link to 'a.span'`).
        #[serde(skip_serializing_if = "Option::is_none")]
        section: Option<String>,
        /// Optional provenance of the duplicate reference.
        #[serde(skip_serializing_if = "Option::is_none")]
        provenance: Option<String>,
    },
    /// The semantic convention registry path pattern is invalid.
    #[error("The semantic convention registry path pattern is invalid (path_pattern: {path_pattern:?}). {error}")]
    InvalidRegistryPathPattern {
        /// The path pattern pointing to the semantic convention registry.
        path_pattern: String,
        /// The error that occurred.
        error: String,
    },

    /// The semantic convention registry is not found.
    #[error(
        "The semantic convention registry is not found (path_or_url: {path_or_url:?}). {error}"
    )]
    RegistryNotFound {
        /// The path or URL of the semantic convention asset.
        path_or_url: String,
        /// The error that occurred.
        error: String,
    },

    /// A generic error related to a semantic convention spec.
    #[error(
        "The following error occurred during the processing of semantic convention file: {error}"
    )]
    SemConvSpecError {
        /// The error that occurred.
        error: String,
    },

    /// A deserialization error occurred while processing a semantic convention group.
    #[error("{error}")]
    #[diagnostic(severity(Error))]
    DeserializationError {
        /// The path or URL of the semantic convention asset.
        path_or_url: String,
        /// The error that occurred.
        error: String,
    },

    /// The semantic convention spec is invalid.
    ///
    /// Note: We use a boxed error type here to keep the main `Error` type under the 128 bytes
    /// limit and avoid the `result_large_err` clippy lint.
    #[error(transparent)]
    #[diagnostic(transparent)]
    InvalidSemConvSpec(#[from] Box<InvalidSemConvSpecError>),

    /// The provided xpath is invalid.
    #[error("Invalid XPath `{xpath}` detected while validating semantic convention spec.\nError: {error}")]
    InvalidXPath {
        /// The invalid XPath expression.
        xpath: String,
        /// The reason of the error.
        error: String,
    },

    /// The semantic convention spec contains an invalid group definition.
    #[error("Invalid group '{group_id}' detected while resolving '{path_or_url:?}'. {error}")]
    InvalidGroup {
        /// The path or URL of the semantic convention asset.
        path_or_url: String,
        /// The group id.
        group_id: String,
        /// The reason of the error.
        error: String,
    },

    /// The semantic convention spec contains a group with duplicate attribute references.
    #[error("Duplicate attribute refs for '{attribute_ref}' found on group '{group_id}' detected while resolving '{path_or_url:?}'.")]
    #[diagnostic(severity(Warning))]
    InvalidGroupDuplicateAttributeRef {
        /// The path or URL of the semantic convention asset.
        path_or_url: String,
        /// That path or URL of the semantic convention asset.
        group_id: String,
        /// The attribute being referenced twice.
        attribute_ref: String,
    },

    /// The semantic convention spec contains an invalid group stability definition.
    #[error("Invalid stability on group '{group_id}' detected while resolving '{path_or_url:?}'. {error}")]
    #[diagnostic(severity(Warning))]
    InvalidGroupStability {
        /// The path or URL of the semantic convention asset.
        path_or_url: String,
        /// The group id.
        group_id: String,
        /// The reason of the error.
        error: String,
    },

    /// The semantic convention spec contains an invalid group definition. Missing extends or attributes
    #[error("Invalid group '{group_id}', missing extends or attributes, detected while resolving '{path_or_url:?}'. {error}")]
    #[diagnostic(severity(Warning))]
    InvalidGroupMissingExtendsOrAttributes {
        /// The path or URL of the semantic convention asset.
        path_or_url: String,
        /// The group id.
        group_id: String,
        /// The reason of the error.
        error: String,
    },

    /// The semantic convention spec contains an invalid group definition. Group missing type.
    #[error("Invalid group '{group_id}', missing type, detected while resolving '{path_or_url:?}'. {error}")]
    #[diagnostic(severity(Warning))]
    InvalidGroupMissingType {
        /// The path or URL of the semantic convention asset.
        path_or_url: String,
        /// The group id.
        group_id: String,
        /// The reason of the error.
        error: String,
    },

    /// The semantic convention spec contains an invalid group definition. Span missing span_kind.
    #[error("Invalid Span group '{group_id}', missing span_kind, detected while resolving '{path_or_url:?}'. {error}")]
    #[diagnostic(severity(Warning))]
    InvalidSpanMissingSpanKind {
        /// The path or URL of the semantic convention asset.
        path_or_url: String,
        /// The group id.
        group_id: String,
        /// The reason of the error.
        error: String,
    },

    /// The semantic convention asset contains an invalid attribute definition.
    #[error("Invalid attribute definition detected while resolving '{path_or_url:?}' (group_id='{group_id}', attribute_id='{attribute_id}'). {error}")]
    InvalidAttribute {
        /// The path or URL of the semantic convention asset.
        path_or_url: String,
        /// The group id of the attribute.
        group_id: String,
        /// The id of the attribute.
        attribute_id: String,
        /// The reason of the error.
        error: String,
    },

    /// The semantic convention asset contains an invalid attribute definition.
    #[error("Invalid attribute definition detected while resolving '{path_or_url:?}' (group_id='{group_id}', attribute_id='{attribute_id}'). {error}")]
    #[diagnostic(severity(Warning))]
    InvalidAttributeWarning {
        /// The path or URL of the semantic convention asset.
        path_or_url: String,
        /// The group id of the attribute.
        group_id: String,
        /// The id of the attribute.
        attribute_id: String,
        /// The reason of the error.
        error: String,
    },

    /// This error occurs when a semantic convention asset contains an invalid example.
    /// This is treated as a critical error in the current context.
    #[error("The attribute `{attribute_id}` in the group `{group_id}` contains an invalid example. {error}.\nProvenance: {path_or_url:?}")]
    #[diagnostic(severity(Error))]
    InvalidExampleError {
        /// The path or URL of the semantic convention asset.
        path_or_url: String,
        /// The group id of the attribute.
        group_id: String,
        /// The id of the attribute.
        attribute_id: String,
        /// The reason of the error.
        error: String,
    },

    /// This warning indicates that a semantic convention asset contains an invalid example.
    /// It is treated as a non-critical warning unless the `--future` flag is enabled.
    /// With the `--future` flag, this warning is elevated to an error.
    #[error("The attribute `{attribute_id}` in the group `{group_id}` contains an example that will be considered invalid in the future. {error}.\nProvenance: {path_or_url:?}")]
    #[diagnostic(severity(Warning))]
    InvalidExampleWarning {
        /// The path or URL of the semantic convention asset.
        path_or_url: String,
        /// The group id of the attribute.
        group_id: String,
        /// The id of the attribute.
        attribute_id: String,
        /// The reason of the error.
        error: String,
    },

    /// This warning indicates usage of `prefix` on a group.
    /// With the `--future` flag, this warning is elevated to an error.
    #[error("The group `{group_id}` defines a prefix. These are no longer used.\nProvenance: {path_or_url:?}")]
    #[diagnostic(severity(Warning))]
    InvalidGroupUsesPrefix {
        /// The path or URL of the semantic convention asset.
        path_or_url: String,
        /// The group id of the attribute.
        group_id: String,
    },

    /// This warning indicates that a signal group does not set a requirement level.
    /// It is treated as a non-critical warning unless the `--future` flag is enabled.
    /// With the `--future` flag, this warning is elevated to an error.
    #[error("The signal group `{group_id}` does not set `requirement_level`. This will be required in the future.\nProvenance: {path_or_url:?}")]
    #[diagnostic(severity(Warning))]
    MissingRequirementLevelWarning {
        /// The path or URL of the semantic convention asset.
        path_or_url: String,
        /// The group id of the signal.
        group_id: String,
    },

    /// A v2 signal does not set a requirement level.
    /// It is treated as a non-critical warning unless the `--future` flag is enabled.
    /// With the `--future` flag, this warning is elevated to an error.
    #[error("The {signal_type} `{signal_name}` does not set `requirement_level`. This will be required in the future.\nProvenance: {path_or_url:?}")]
    #[diagnostic(severity(Warning))]
    SignalMissingRequirementLevelWarning {
        /// The path or URL of the semantic convention asset.
        path_or_url: String,
        /// The kind of signal (`metric`, `span`, `event`, or `entity`).
        signal_type: String,
        /// The name of the signal.
        signal_name: String,
    },

    /// The semantic convention spec contains an invalid v2 signal or refinement definition.
    #[error(
        "Invalid {signal_type} `{signal_name}` detected while resolving '{path_or_url:?}'. {error}"
    )]
    InvalidSignal {
        /// The path or URL of the semantic convention asset.
        path_or_url: String,
        /// The kind of signal (`metric`, `span`, `event`, or `entity`).
        signal_type: String,
        /// The name of the signal or refinement id.
        signal_name: String,
        /// The reason of the error.
        error: String,
    },

    /// A v2 signal or refinement contains an invalid attribute reference.
    #[error("Invalid attribute definition detected while resolving '{path_or_url:?}' ({signal_type} `{signal_name}`, attribute `{attribute_key}`). {error}")]
    #[diagnostic(severity(Warning))]
    InvalidSignalAttributeWarning {
        /// The path or URL of the semantic convention asset.
        path_or_url: String,
        /// The kind of signal (`metric`, `span`, `event`, or `entity`).
        signal_type: String,
        /// The name of the signal or refinement id.
        signal_name: String,
        /// The attribute key.
        attribute_key: String,
        /// The reason of the error.
        error: String,
    },

    /// An attribute is listed under both `identity` and `description` of the
    /// same entity or entity refinement.
    #[error("The attribute `{attribute_key}` is listed under both `identity` and `description` of {signal_type} `{signal_name}`.\nProvenance: {path_or_url:?}")]
    #[diagnostic(help(
        "List the attribute only once: under `identity` if it identifies the entity, under `description` otherwise."
    ))]
    AttributeInIdentityAndDescription {
        /// The path or URL of the semantic convention asset.
        path_or_url: String,
        /// The kind of signal (always `entity`).
        signal_type: String,
        /// The entity type or entity refinement id.
        signal_name: String,
        /// The attribute listed in both lists.
        attribute_key: String,
    },

    /// An entity does not declare any `identity` attributes.
    #[error("The {signal_type} `{signal_name}` does not declare any `identity` attributes.\nProvenance: {path_or_url:?}")]
    #[diagnostic(help(
        "List at least one attribute under `identity`; these are the attributes that uniquely identify the entity."
    ))]
    EntityMissingIdentity {
        /// The path or URL of the semantic convention asset.
        path_or_url: String,
        /// The kind of signal (always `entity`).
        signal_type: String,
        /// The entity type.
        signal_name: String,
    },

    /// The semantic convention asset contains an invalid metric definition.
    #[error("Invalid metric definition in {path_or_url:?}.\ngroup_id=`{group_id}`. {error}")]
    InvalidMetric {
        /// The path or URL of the semantic convention asset.
        path_or_url: String,
        /// The group id of the metric.
        group_id: String,
        /// The reason of the error.
        error: String,
    },

    /// This indicates that any_value is invalid.
    #[error("The value `{value_id}` in the group `{group_id}` is invalid. {error}\nProvenance: {path_or_url:?}")]
    #[diagnostic(severity(Warning))]
    InvalidAnyValue {
        /// The path or URL of the semantic convention asset.
        path_or_url: String,
        /// The group id of the attribute.
        group_id: String,
        /// The id of the any_value
        value_id: String,
        /// The reason of the error.
        error: String,
    },

    /// This indicates that a semantic convention asset contains an invalid example.
    #[error("The value `{value_id}` in the group `{group_id}` contains an invalid example. {error}.\nProvenance: {path_or_url:?}")]
    #[diagnostic(severity(Error))]
    InvalidAnyValueExampleError {
        /// The path or URL of the semantic convention asset.
        path_or_url: String,
        /// The group id of the attribute.
        group_id: String,
        /// The id of the any_value
        value_id: String,
        /// The reason of the error.
        error: String,
    },

    /// This error is raised when a registry manifest is not found.
    #[error("The registry manifest at {path:?} is not found.")]
    #[diagnostic(severity(Error))]
    RegistryManifestNotFound {
        /// The path to the registry manifest file.
        #[serde(serialize_with = "serialize_normalized_path")]
        path: PathBuf,
    },

    /// This error is raised when a registry manifest is invalid.
    #[error("The registry manifest at {path:?} is invalid. {error}")]
    #[diagnostic(severity(Error))]
    InvalidRegistryManifest {
        /// The path to the registry manifest file.
        #[serde(serialize_with = "serialize_normalized_path")]
        path: PathBuf,
        /// The error that occurred.
        error: String,
    },

    /// A virtual directory error.
    #[error(transparent)]
    VirtualDirectoryError(#[from] weaver_common::Error),

    /// An invalid registry archive.
    #[error("The registry archive `{archive}` is invalid: {error}")]
    InvalidRegistryArchive {
        /// The registry archive path
        archive: String,
        /// The error message
        error: String,
    },

    /// This indicates the file format (version) used is not yet stable.
    #[error("File format `{file_format}` is not yet stable: {provenance}")]
    #[diagnostic(severity(Warning))]
    UnstableFileFormat {
        /// The file_format specified.
        file_format: String,
        /// The source using that version.
        provenance: String,
    },

    /// This indicates the deprecated 'version' field is being used instead of 'file_format'.
    #[error("The 'version' field is deprecated and will be removed in a future version. Please use 'file_format: definition/2' instead: {provenance}")]
    #[diagnostic(severity(Warning))]
    DeprecatedVersionField {
        /// The source using the deprecated field.
        provenance: String,
    },

    /// This indicates the file format (version) used is not yet stable.
    #[error("Invalid file format: `{field_key}: {field_value}`. Expected 'file_format: definition/1' or 'file_format: definition/2'.")]
    #[diagnostic(severity(Error))]
    InvalidFileFormat {
        /// The file_format or version field key.
        field_key: String,

        /// The version specified.
        field_value: String,
    },

    /// This indicates that deprecated property is invalid
    #[error(
        "The `deprecated` property in `{id}` is invalid. {error}\nProvenance: {path_or_url:?}"
    )]
    #[diagnostic(severity(Warning))]
    UnstructuredDeprecatedProperty {
        /// The path or URL of the semantic convention asset.
        path_or_url: String,
        /// The group id of the attribute.
        id: String,
        /// The reason of the error.
        error: String,
    },

    /// This error is raised when a registry manifest is using a legacy file name.
    #[diagnostic(severity(Warning))]
    #[error("The registry manifest at {path:?} is using a legacy file name. Please rename it to `manifest.yaml`.")]
    LegacyRegistryManifest {
        /// The path to the registry manifest file.
        #[serde(serialize_with = "serialize_normalized_path")]
        path: PathBuf,
    },

    /// This warning is raised when a `manifest.yaml` file is missing the `file_format` field.
    #[diagnostic(severity(Warning))]
    #[error("The registry manifest at {path:?} is missing the 'file_format' field. It is assumed to be a V2 definition manifest ('{expected_format}'). Please add 'file_format: {expected_format}' to the manifest.")]
    MissingManifestFileFormat {
        /// The path to the registry manifest file.
        #[serde(serialize_with = "serialize_normalized_path")]
        path: PathBuf,
        /// The expected file format string.
        expected_format: String,
    },

    /// This error is raised when a registry manifest includes deprecated properties.
    #[error("The syntax used in the registry manifest at {path:?} is deprecated. {error}")]
    #[diagnostic(severity(Warning))]
    DeprecatedSyntaxInRegistryManifest {
        /// The path to the registry manifest file.
        #[serde(serialize_with = "serialize_normalized_path")]
        path: PathBuf,
        /// The error that occurred.
        error: String,
    },

    /// A publication registry manifest is invalid.
    #[error("The publication manifest at {path:?} is invalid: {details}")]
    #[diagnostic(severity(Error))]
    InvalidPublicationManifest {
        /// The path to the publication manifest file.
        #[serde(serialize_with = "serialize_normalized_path")]
        path: PathBuf,
        /// Details about what is wrong.
        details: String,
    },

    /// A publication manifest was passed where a definition registry was expected.
    #[error("Registry `{schema_url}` contains a publication manifest; `weaver registry package` requires a definition registry as input.")]
    #[diagnostic(severity(Error))]
    UnexpectedPublicationManifest {
        /// The schema URL of the publication manifest.
        schema_url: String,
    },

    /// Failed to resolve the schema URL for a registry.
    #[error("Schema URL is missing in the manifest and cannot be constructed from the registry name and version.")]
    #[diagnostic(severity(Error))]
    FailToResolveSchemaUrl {},

    /// A registry whose dependencies do not pin a version cannot be packaged.
    #[error("Dependency `{schema_url}` (registry_path: {}) does not pin a version, which a publication manifest requires. Declare it with a versioned `schema_url` before packaging.", .registry_path.as_deref().unwrap_or("not specified"))]
    #[diagnostic(severity(Error))]
    UnversionedDependencyInPublication {
        /// The schema URL of the dependency, which carries no usable version.
        /// It is a placeholder when the dependency is declared by `name`.
        schema_url: String,
        /// Where the dependency's files were declared to live, if anywhere.
        registry_path: Option<String>,
    },

    /// A schema_url has an invalid version component.
    #[error("Registry `{schema_url}` contains an invalid version: {err}.")]
    #[diagnostic(severity(Error))]
    InvalidSemVer {
        /// The schema url with invalid version.
        schema_url: String,
        /// The semver parsing error.
        err: String,
    },

    /// A container for multiple errors.
    #[error("{}", format_errors(.0))]
    CompoundError(#[related] Vec<Error>),
}

/// The semantic convention spec is invalid.
///
/// Boxed detailed error struct for `InvalidSemConvSpec` variant.
/// This is used to keep main error type `Error` under the limit of 128 bytes.
/// See: [result_large_err](https://rust-lang.github.io/rust-clippy/master/index.html#result_large_err)
///
/// Note: The JSON schema governing the syntax of semantic conventions can be generated
/// using the `weaver registry json-schema -j semconv-group` command.
#[derive(Debug, thiserror::Error, Clone, PartialEq, Serialize, Diagnostic)]
#[error("{error}")]
#[diagnostic(severity(Error), code(invalid_semconv_group))]
pub struct InvalidSemConvSpecError {
    /// The YAML content of the semantic convention spec (if available).
    #[source_code]
    #[serde(skip_serializing)]
    pub src: NamedSource<Cow<'static, str>>,

    /// The span of the error in the semantic convention spec.
    #[label("somewhere in this block")]
    pub err_span: Option<SourceSpan>,

    /// The error that occurred.
    pub error: String,

    /// Optional advice to help the user understand the error.
    #[help]
    pub advice: Option<String>,
}

impl WeaverError<Error> for Error {
    /// Flattens nested [`Error::CompoundError`] variants into a single compound error.
    fn compound(errors: Vec<Error>) -> Error {
        CompoundError(
            errors
                .into_iter()
                .flat_map(|e| match e {
                    CompoundError(errors) => errors,
                    e => vec![e],
                })
                .collect(),
        )
    }
}

impl From<Error> for DiagnosticMessages {
    fn from(error: Error) -> Self {
        DiagnosticMessages::new(match error {
            CompoundError(errors) => errors
                .into_iter()
                .flat_map(|e| {
                    let diag_msgs: DiagnosticMessages = e.into();
                    diag_msgs.into_inner()
                })
                .collect(),
            _ => vec![DiagnosticMessage::new(error)],
        })
    }
}

/// Create a newtype wrapper for serde_json::Value in order to implement
/// JsonSchema for it.
#[derive(Serialize, Deserialize, Debug, Clone, Eq, PartialEq)]
#[serde(transparent)]
pub struct YamlValue(pub Value);

impl PartialOrd for YamlValue {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Defines a total ordering over [`Value`] consistent with `Eq` (sorting object keys).
fn cmp_json_value(left: &Value, right: &Value) -> Ordering {
    match (left, right) {
        (Value::Null, Value::Null) => Ordering::Equal,
        (Value::Null, _) => Ordering::Less,
        (_, Value::Null) => Ordering::Greater,
        (Value::Bool(l), Value::Bool(r)) => l.cmp(r),
        (Value::Bool(_), _) => Ordering::Less,
        (_, Value::Bool(_)) => Ordering::Greater,
        (Value::Number(l), Value::Number(r)) => {
            if l == r {
                return Ordering::Equal;
            }
            let ord = match (l.as_i64(), r.as_i64()) {
                (Some(lv), Some(rv)) => lv.cmp(&rv),
                _ => match (l.as_u64(), r.as_u64()) {
                    (Some(lv), Some(rv)) => lv.cmp(&rv),
                    _ => match (l.as_f64(), r.as_f64()) {
                        (Some(lf), Some(rf)) => lf.total_cmp(&rf),
                        _ => Ordering::Equal,
                    },
                },
            };
            ord.then_with(|| (l.is_f64(), l.to_string()).cmp(&(r.is_f64(), r.to_string())))
        }
        (Value::Number(_), _) => Ordering::Less,
        (_, Value::Number(_)) => Ordering::Greater,
        (Value::String(l), Value::String(r)) => l.cmp(r),
        (Value::String(_), _) => Ordering::Less,
        (_, Value::String(_)) => Ordering::Greater,
        (Value::Array(l), Value::Array(r)) => {
            for (lv, rv) in l.iter().zip(r.iter()) {
                let ord = cmp_json_value(lv, rv);
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            l.len().cmp(&r.len())
        }
        (Value::Array(_), Value::Object(_)) => Ordering::Less,
        (Value::Object(_), Value::Array(_)) => Ordering::Greater,
        (Value::Object(l), Value::Object(r)) => {
            if l.len() <= 1 && r.len() <= 1 {
                return match (l.iter().next(), r.iter().next()) {
                    (None, None) => Ordering::Equal,
                    (None, Some(_)) => Ordering::Less,
                    (Some(_), None) => Ordering::Greater,
                    (Some((lk, lv)), Some((rk, rv))) => {
                        lk.cmp(rk).then_with(|| cmp_json_value(lv, rv))
                    }
                };
            }
            let mut l_entries: Vec<(&String, &Value)> = l.iter().collect();
            let mut r_entries: Vec<(&String, &Value)> = r.iter().collect();
            l_entries.sort_by_key(|(k, _)| *k);
            r_entries.sort_by_key(|(k, _)| *k);
            for ((lk, lv), (rk, rv)) in l_entries.iter().zip(r_entries.iter()) {
                let ord = lk.cmp(rk).then_with(|| cmp_json_value(lv, rv));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            l_entries.len().cmp(&r_entries.len())
        }
    }
}

impl Ord for YamlValue {
    fn cmp(&self, other: &Self) -> Ordering {
        cmp_json_value(&self.0, &other.0)
    }
}

impl JsonSchema for YamlValue {
    fn schema_name() -> Cow<'static, str> {
        "YamlValue".into()
    }

    fn schema_id() -> Cow<'static, str> {
        concat!(module_path!(), "::YamlValue").into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        // Accept any JSON type
        json_schema!({
            "type": ["null", "boolean", "object", "array", "number", "string"]
        })
    }
}

#[cfg(feature = "openapi")]
impl utoipa::PartialSchema for YamlValue {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        utoipa::openapi::RefOr::T(utoipa::openapi::schema::Schema::Object(
            utoipa::openapi::schema::ObjectBuilder::new()
                .description(Some("A YAML value that can be any valid YAML type"))
                .build(),
        ))
    }
}

#[cfg(feature = "openapi")]
impl utoipa::ToSchema for YamlValue {
    fn name() -> Cow<'static, str> {
        Cow::Borrowed("YamlValue")
    }
}

/// Hashes a [`Value`] deterministically by sorting object keys.
fn hash_json_value<H: Hasher>(val: &Value, state: &mut H) {
    match val {
        Value::Null => {
            0_u8.hash(state);
            "null".hash(state);
        }
        Value::Bool(b) => {
            1_u8.hash(state);
            b.hash(state);
        }
        Value::Number(n) => {
            2_u8.hash(state);
            // Convert number to string for hashing as Number itself doesn't implement Hash
            n.to_string().hash(state);
        }
        Value::String(s) => {
            3_u8.hash(state);
            s.hash(state);
        }
        Value::Array(seq) => {
            4_u8.hash(state);
            for item in seq {
                hash_json_value(item, state);
            }
        }
        Value::Object(map) => {
            5_u8.hash(state);
            if map.len() <= 1 {
                if let Some((key, value)) = map.iter().next() {
                    key.hash(state);
                    hash_json_value(value, state);
                }
            } else {
                // Sort keys for consistent hashing
                let mut entries: Vec<(&String, &Value)> = map.iter().collect();
                entries.sort_by_key(|(k, _)| *k);
                for (key, value) in entries {
                    key.hash(state);
                    hash_json_value(value, state);
                }
            }
        }
    }
}

/// Implement Hash for YamlValue.
/// Keys are sorted for consistent hashing in the case of mappings/objects.
impl Hash for YamlValue {
    fn hash<H: Hasher>(&self, state: &mut H) {
        hash_json_value(&self.0, state);
    }
}

#[cfg(test)]
mod tests {
    use crate::{schema_url::SchemaUrl, v1::registry::SemConvRegistry, YamlValue};
    use std::{error::Error, vec};
    use weaver_common::diagnostic::DiagnosticMessages;

    /// Load multiple semantic convention files in the semantic convention registry.
    /// No error should be emitted.
    #[test]
    fn test_valid_semconv_registry() {
        let schema_url: SchemaUrl = "https://main/1.0.0"
            .try_into()
            .expect("Failed to parse schema_url");
        let result = SemConvRegistry::try_from_path_pattern(schema_url, "data/*.yaml")
            .into_result_failing_non_fatal();
        assert!(result.is_ok(), "{:#?}", result.err().unwrap());
    }

    #[test]
    fn test_invalid_semconv_registry() {
        let yaml_files = vec!["data/invalid/*.yaml"];
        let schema_url: SchemaUrl = "https://main/1.0.0"
            .try_into()
            .expect("Failed to parse schema_url");
        for yaml in yaml_files {
            let result = SemConvRegistry::try_from_path_pattern(schema_url.clone(), yaml)
                .into_result_failing_non_fatal();
            assert!(result.is_err(), "{:#?}", result.ok().unwrap());
            if let Err(err) = result {
                let output = format!("{err}");
                let diag_msgs: DiagnosticMessages = err.into();
                assert_eq!(diag_msgs.len(), 1, "Unexpected diagnostics: {diag_msgs:#?}");
                assert!(!output.is_empty());
            }
        }
    }

    #[test]
    fn test_yaml_comparison() -> Result<(), Box<dyn Error>> {
        let boolean = YamlValue(serde_saphyr::from_str("false")?);
        let number = YamlValue(serde_saphyr::from_str("5")?);
        let string = YamlValue(serde_saphyr::from_str("\"5\"")?);
        let sequence = YamlValue(serde_saphyr::from_str("- 1.0\n- \"hi\"")?);
        let mapping = YamlValue(serde_saphyr::from_str("x: one\ny: two")?);
        let mut values = vec![
            mapping.clone(),
            sequence.clone(),
            string.clone(),
            number.clone(),
            boolean.clone(),
        ];
        values.sort();
        assert_eq!(values, vec![boolean, number, string, sequence, mapping]);

        // Nested objects and arrays must satisfy `a == b` <=> `a.cmp(&b) == Equal`.
        let map_catalog = YamlValue(serde_saphyr::from_str("acme:\n  source: catalog")?);
        let map_group = YamlValue(serde_saphyr::from_str("acme:\n  source: group")?);
        let map_span = YamlValue(serde_saphyr::from_str("acme:\n  source: span")?);
        assert_ne!(map_catalog, map_span);
        assert_eq!(map_catalog.cmp(&map_span), std::cmp::Ordering::Less);

        let mut set = std::collections::BTreeSet::new();
        assert!(set.insert(map_span.clone()));
        assert!(set.insert(map_catalog.clone()));
        assert!(set.insert(map_group.clone()));
        assert!(!set.insert(map_span.clone()));
        let ordered: Vec<_> = set.into_iter().collect();
        assert_eq!(ordered, vec![map_catalog, map_group, map_span]);

        let arr_a = YamlValue(serde_saphyr::from_str("[1, 2]")?);
        let arr_b = YamlValue(serde_saphyr::from_str("[1, 3]")?);
        assert_eq!(arr_a.cmp(&arr_b), std::cmp::Ordering::Less);
        Ok(())
    }

    #[test]
    fn test_manifest_error_serializes_normalized_path() {
        let deprecated = crate::Error::DeprecatedSyntaxInRegistryManifest {
            path: std::path::PathBuf::from(
                r"data\v1-dependency-syntax\main\registry\registry_manifest.yaml",
            ),
            error: "deprecated".to_owned(),
        };
        let json = serde_json::to_value(&deprecated).unwrap();
        assert_eq!(
            json["DeprecatedSyntaxInRegistryManifest"]["path"],
            "data/v1-dependency-syntax/main/registry/registry_manifest.yaml"
        );

        let missing = crate::Error::MissingManifestFileFormat {
            path: std::path::PathBuf::from(r"data\v2\manifest.yaml"),
            expected_format: "definition_manifest/2.0".to_owned(),
        };
        let missing_json = serde_json::to_value(&missing).unwrap();
        assert_eq!(
            missing_json["MissingManifestFileFormat"]["path"],
            "data/v2/manifest.yaml"
        );
    }
}
