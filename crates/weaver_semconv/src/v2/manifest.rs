// SPDX-License-Identifier: Apache-2.0

//! Contains the definitions for the version 2 semantic conventions registry manifest.
//!
//! Two manifest types are defined here:
//! - [`DefinitionRegistryManifest`]: the definition manifest for an unpublished registry
//! - [`PublicationRegistryManifest`]: the publication manifest produced by `weaver registry package`
//!   (strict, always includes `resolved_registry_uri`).
//! - [`RegistryManifest`]: an enum discriminated by `file_format` that can be either

use std::vec;

use crate::forward_compat::{
    annotate_schema, close_schema_objects, is_strict_mode_enabled, parse_v2_minor, prune_unknown,
    DEFINITION_MINOR_VERSION,
};
use crate::schema_url::SchemaUrl;
use crate::v2::is_v2_file_format;
use crate::v2::stability::Stability;
use crate::Error::{
    DeprecatedSyntaxInRegistryManifest, InvalidRegistryManifest, MissingManifestFileFormat,
    RegistryManifestNotFound,
};
use crate::{
    read_bounded_yaml_file, yaml_size_limit_message, BoundedReadError, Error,
    DEFAULT_MAX_YAML_FILE_BYTES,
};
use schemars::{schema_for, JsonSchema};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use weaver_common::vdir::VirtualDirectoryPath;

/// The file format version of the definition manifest.
pub const DEFINITION_MANIFEST_FILE_FORMAT: &str = "definition_manifest/2.0";

/// The file format version of the publication manifest.
pub const PUBLICATION_MANIFEST_FILE_FORMAT: &str = "manifest/2.0";

/// Represents the definition manifest for a semantic convention registry (version 2).
///
/// This is used when developing a registry before it is published.
/// See [`PublicationRegistryManifest`] for the stricter publication form produced
/// by `weaver registry package`.
#[derive(Serialize, Deserialize, Debug, Clone, JsonSchema)]
pub struct DefinitionRegistryManifest {
    /// The file format version of this definition manifest: `definition_manifest/2.<minor>`.
    #[schemars(extend("pattern" = r"^definition_manifest/2\.\d+$"))]
    pub file_format: String,

    /// The schema URL for this registry.
    /// This URL is populated before registry is published and is used as
    /// a unique identifier of the registry. It MUST follow OTel schema URL format, which is:
    /// `http[s]://server[:port]/path/<version>`.
    /// See <https://github.com/open-telemetry/opentelemetry-specification/blob/v1.53.0/specification/schemas/README.md#schema-url> for more details.
    pub schema_url: SchemaUrl,

    /// An optional description of the registry.
    ///
    /// This field can be used to provide additional context or information about the registry's
    /// purpose and contents.
    /// The format of the description is markdown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    /// List of the registry's dependencies.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub dependencies: Vec<Dependency>,

    /// The stability of this repository.
    #[serde(default)]
    pub stability: Stability,
}

impl DefinitionRegistryManifest {
    /// Creates a new `DefinitionRegistryManifest` from a schema URL with default values.
    #[must_use]
    pub fn from_schema_url(schema_url: SchemaUrl) -> Self {
        Self {
            file_format: DEFINITION_MANIFEST_FILE_FORMAT.to_owned(),
            schema_url,
            description: None,
            dependencies: vec![],
            stability: Stability::Development,
        }
    }
}

/// Represents a dependency of a semantic convention registry (version 2).
#[derive(Serialize, Deserialize, Debug, Clone, JsonSchema)]
pub struct Dependency {
    /// The schema URL for the dependency (required).
    /// It must follow OTel schema URL format, which is: `http[s]://server[:port]/path/<version>`.
    /// This is not necessarily the URL a registry can be accessed at, but it provides
    /// a unique identifier for the dependency registry and its version.
    pub schema_url: SchemaUrl,

    /// The path to the dependency (optional).
    /// This can be either:
    /// - A manifest of a published registry
    /// - A directory containing the raw definition.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub registry_path: Option<VirtualDirectoryPath>,
}

impl Dependency {
    /// Whether the declaration pins a version.
    #[must_use]
    pub fn is_versioned(&self) -> bool {
        self.schema_url.version() != UNKNOWN_VERSION
    }
}

const SCHEMA_URL_HELP: &str = "The schema_url uniquely identifies the dependency registry \
                               and its version, e.g. https://example.com/my-registry/1.0.0";

/// The version given to a dependency declared by `name`, which carries none.
const UNKNOWN_VERSION: &str = "unknown";

/// Parses a dependency declaration strictly requiring `schema_url`.
fn parse_dependency(value: serde_json::Value) -> Result<Dependency, String> {
    if value.get("schema_url").is_some() {
        return serde_json::from_value(value).map_err(|e| e.to_string());
    }
    let name = value.get("name").and_then(serde_json::Value::as_str);
    let subject = name.map_or_else(
        || "a dependency".to_owned(),
        |name| format!("dependency '{name}'"),
    );
    Err(format!(
        "{subject} is missing the required field 'schema_url'. {SCHEMA_URL_HELP}"
    ))
}

/// Raw helper for deserializing a manifest before validation.
/// All fields are optional so we can decide on the variant first, then validate.
#[derive(Deserialize)]
struct RawManifestFields {
    file_format: Option<String>,
    schema_url: Option<SchemaUrl>,
    description: Option<String>,
    /// Legacy V1 field detected for clear error messaging.
    semconv_version: Option<String>,
    /// Legacy V1 field detected for clear error messaging.
    schema_base_url: Option<String>,
    #[serde(default)]
    dependencies: Vec<serde_json::Value>,
    #[serde(default)]
    stability: Stability,
    resolved_registry_uri: Option<String>,
    /// Deprecated alias for `resolved_registry_uri`.
    resolved_schema_uri: Option<String>,
}

impl RawManifestFields {
    /// Convert to [`RegistryManifest`], reporting errors relative to `path`.
    fn into_manifest(
        self,
        path: &std::path::Path,
        nfes: &mut Vec<Error>,
    ) -> Result<RegistryManifest, Error> {
        let is_publication = self
            .file_format
            .as_deref()
            .is_some_and(|f| is_v2_file_format(f, "manifest"));
        let is_definition = self
            .file_format
            .as_deref()
            .is_some_and(|f| is_v2_file_format(f, "definition_manifest"));
        let is_empty = self.file_format.is_none();
        let has_legacy_url_fields =
            self.schema_base_url.is_some() || self.semconv_version.is_some();

        if is_publication {
            let schema_url = self
                .schema_url
                .ok_or_else(|| Error::InvalidPublicationManifest {
                    path: path.to_path_buf(),
                    details: if has_legacy_url_fields {
                        "missing required field 'schema_url'. Legacy V1 fields 'schema_base_url' and 'semconv_version' are not supported in 'manifest.yaml'; please combine them into 'schema_url'."
                    } else {
                        "missing required field 'schema_url'"
                    }
                    .into(),
                })?;
            let dependencies = self
                .dependencies
                .into_iter()
                .map(parse_dependency)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|details| Error::InvalidPublicationManifest {
                    path: path.to_path_buf(),
                    details,
                })?;
            let resolved_registry_uri = match (self.resolved_registry_uri, self.resolved_schema_uri)
            {
                (Some(v), _) => v,
                (None, Some(v)) => {
                    nfes.push(DeprecatedSyntaxInRegistryManifest {
                        path: path.to_path_buf(),
                        error: "The 'resolved_schema_uri' field is deprecated in favor of 'resolved_registry_uri'."
                            .to_owned(),
                    });
                    v
                }
                (None, None) => {
                    return Err(Error::InvalidPublicationManifest {
                        path: path.to_path_buf(),
                        details: "missing required field 'resolved_registry_uri'".into(),
                    });
                }
            };
            Ok(RegistryManifest::Publication(PublicationRegistryManifest {
                file_format: PUBLICATION_MANIFEST_FILE_FORMAT.to_owned(),
                schema_url,
                description: self.description,
                dependencies,
                stability: self.stability,
                resolved_registry_uri,
            }))
        } else if is_definition || is_empty {
            if is_empty {
                nfes.push(MissingManifestFileFormat {
                    path: path.to_path_buf(),
                    expected_format: DEFINITION_MANIFEST_FILE_FORMAT.to_owned(),
                });
            }
            let schema_url = self.schema_url.ok_or_else(|| InvalidRegistryManifest {
                path: path.to_path_buf(),
                error: if has_legacy_url_fields {
                    "missing required field 'schema_url'. Legacy V1 fields 'schema_base_url' and 'semconv_version' are not supported in 'manifest.yaml'; please combine them into 'schema_url'."
                } else {
                    "missing required field 'schema_url'"
                }
                .into(),
            })?;
            let dependencies = self
                .dependencies
                .into_iter()
                .map(parse_dependency)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| InvalidRegistryManifest {
                    path: path.to_path_buf(),
                    error,
                })?;
            Ok(RegistryManifest::Definition(DefinitionRegistryManifest {
                file_format: DEFINITION_MANIFEST_FILE_FORMAT.to_owned(),
                schema_url,
                description: self.description,
                dependencies,
                stability: self.stability,
            }))
        } else {
            let fmt = self.file_format.as_deref().unwrap_or("unknown");
            Err(InvalidRegistryManifest {
                path: path.to_path_buf(),
                error: format!(
                    "Unknown file_format '{fmt}'. Expected '{DEFINITION_MANIFEST_FILE_FORMAT}' or '{PUBLICATION_MANIFEST_FILE_FORMAT}'."
                ),
            })
        }
    }
}

/// Removes the deprecated registry and dependency `name` and warns about it.
fn remove_legacy_names(
    value: &mut serde_json::Value,
    path: &std::path::Path,
    nfes: &mut Vec<Error>,
) {
    let mut found = vec![];
    if value
        .as_object_mut()
        .and_then(|m| m.remove("name"))
        .is_some()
    {
        found.push("name".to_owned());
    }
    if let Some(deps) = value.get_mut("dependencies").and_then(|d| d.as_array_mut()) {
        for (i, dep) in deps.iter_mut().enumerate() {
            if dep.as_object_mut().and_then(|m| m.remove("name")).is_some() {
                found.push(format!("dependencies[{i}].name"));
            }
        }
    }
    if !found.is_empty() {
        nfes.push(DeprecatedSyntaxInRegistryManifest {
            path: path.to_path_buf(),
            error: format!(
                "`name` is deprecated and ignored; `schema_url` identifies the registry. Remove: {}.",
                found.join(", ")
            ),
        });
    }
}

/// Returns the JSON schema of the definition manifest with closed objects for unknown-field checks.
fn definition_manifest_raw_schema() -> &'static serde_json::Value {
    static SCHEMA: OnceLock<serde_json::Value> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        let mut schema = serde_json::to_value(schema_for!(DefinitionRegistryManifest))
            .expect("Failed to serialize definition manifest schema");
        // Closed only for unknown-field detection; the published schema and the shared
        // `Dependency` (also used by the publication manifest) stay open.
        close_schema_objects(&mut schema, &["", "/$defs/Dependency"]);
        schema
    })
}

/// Returns the JSON schema of the definition manifest annotated with open-enum fallbacks.
fn definition_manifest_schema() -> &'static serde_json::Value {
    static SCHEMA: OnceLock<serde_json::Value> = OnceLock::new();
    SCHEMA.get_or_init(|| annotate_schema(definition_manifest_raw_schema().clone()))
}

/// A registry manifest that can be either a definition or a publication manifest (version 2).
///
/// The `file_format` field is the discriminator:
/// - `"manifest/2.0"` → [`PublicationRegistryManifest`]
/// - `"definition_manifest/2.0"` → [`DefinitionRegistryManifest`]
#[derive(Serialize, Deserialize, Debug, Clone, JsonSchema)]
#[serde(untagged)]
pub enum RegistryManifest {
    /// A publication manifest (produced by `weaver registry package`).
    Publication(PublicationRegistryManifest),
    /// A definition manifest (used when developing a registry).
    Definition(DefinitionRegistryManifest),
}

impl RegistryManifest {
    /// Attempts to load a registry manifest from a file using the default YAML size limit.
    ///
    /// The expected file format is YAML.
    pub fn try_from_file<P: AsRef<std::path::Path>>(
        path: P,
        nfes: &mut Vec<Error>,
    ) -> Result<Self, Error> {
        Self::try_from_file_with_limit(path, nfes, Some(DEFAULT_MAX_YAML_FILE_BYTES))
    }

    /// Attempts to load a registry manifest from a file with an optional YAML byte size limit (`None` disables the limit).
    ///
    /// The expected file format is YAML.
    pub fn try_from_file_with_limit<P: AsRef<std::path::Path>>(
        path: P,
        nfes: &mut Vec<Error>,
        max_bytes: Option<u64>,
    ) -> Result<Self, Error> {
        Self::try_from_file_with_options(path, nfes, max_bytes, is_strict_mode_enabled())
    }

    fn try_from_file_with_options<P: AsRef<std::path::Path>>(
        path: P,
        nfes: &mut Vec<Error>,
        max_bytes: Option<u64>,
        strict: bool,
    ) -> Result<Self, Error> {
        let manifest_path_buf = path.as_ref().to_path_buf();

        if !manifest_path_buf.exists() {
            return Err(RegistryManifestNotFound {
                path: manifest_path_buf.clone(),
            });
        }

        let raw_yaml = match read_bounded_yaml_file(&manifest_path_buf, max_bytes) {
            Ok(content) => content,
            Err(BoundedReadError::Io(e)) => {
                return Err(InvalidRegistryManifest {
                    path: manifest_path_buf.clone(),
                    error: e.to_string(),
                });
            }
            Err(BoundedReadError::TooLarge { max_bytes }) => {
                return Err(InvalidRegistryManifest {
                    path: manifest_path_buf.clone(),
                    error: yaml_size_limit_message("Registry manifest YAML file", max_bytes),
                });
            }
        };
        let invalid = |e: &dyn std::fmt::Display| InvalidRegistryManifest {
            path: manifest_path_buf.clone(),
            error: e.to_string(),
        };
        let value: serde_json::Value =
            serde_saphyr::from_str(&raw_yaml).map_err(|e| invalid(&e))?;
        let file_format = value.get("file_format").and_then(serde_json::Value::as_str);
        let definition_minor = match file_format {
            None => Some(0),
            Some(f) => parse_v2_minor(f, "definition_manifest"),
        };

        if let Some(minor) = definition_minor.filter(|m| !strict && *m > DEFINITION_MINOR_VERSION) {
            // Written for a newer minor: drop what this build doesn't know.
            let mut pruned = value;
            remove_legacy_names(&mut pruned, &manifest_path_buf, nfes);
            let ignored = prune_unknown(&mut pruned, definition_manifest_schema());
            let raw: RawManifestFields = serde_json::from_value(pruned).map_err(|e| invalid(&e))?;
            let manifest = raw.into_manifest(&manifest_path_buf, nfes)?;
            for detail in ignored {
                nfes.push(Error::IgnoredNewerFormatContent {
                    path: manifest_path_buf.display().to_string(),
                    file_format: format!("definition_manifest/2.{minor}"),
                    detail,
                });
            }
            return Ok(manifest);
        }

        let raw: RawManifestFields = serde_saphyr::from_str(&raw_yaml).map_err(|e| invalid(&e))?;
        let manifest = raw.into_manifest(&manifest_path_buf, nfes)?;
        if definition_minor.is_some() {
            let mut value = value;
            remove_legacy_names(&mut value, &manifest_path_buf, nfes);
            if let Some(obj) = value.as_object_mut() {
                // Missing `file_format` was already reported; don't let it hide unknown fields.
                _ = obj
                    .entry("file_format")
                    .or_insert_with(|| DEFINITION_MANIFEST_FILE_FORMAT.into());
            }
            let unknown = prune_unknown(&mut value, definition_manifest_raw_schema());
            if !unknown.is_empty() {
                return Err(invalid(&format!(
                    "unknown field(s): {}",
                    unknown.join(", ")
                )));
            }
        }
        Ok(manifest)
    }

    /// Returns the schema URL of the registry.
    #[must_use]
    pub fn schema_url(&self) -> &SchemaUrl {
        match self {
            RegistryManifest::Definition(m) => &m.schema_url,
            RegistryManifest::Publication(m) => &m.schema_url,
        }
    }

    /// Returns the dependencies of the registry.
    #[must_use]
    pub fn dependencies(&self) -> &[Dependency] {
        match self {
            RegistryManifest::Definition(m) => &m.dependencies,
            RegistryManifest::Publication(m) => &m.dependencies,
        }
    }

    /// Returns the description of the registry, if present.
    #[must_use]
    pub fn description(&self) -> Option<&str> {
        match self {
            RegistryManifest::Definition(m) => m.description.as_deref(),
            RegistryManifest::Publication(m) => m.description.as_deref(),
        }
    }
}

/// Represents the publication manifest for a packaged semantic convention registry.
///
/// This is produced by `weaver registry package` and describes the contents of
/// a self-contained registry artifact, including the URI of the resolved
/// registry artifact (`resolved.yaml`).
#[derive(Serialize, Deserialize, Debug, Clone, JsonSchema)]
pub struct PublicationRegistryManifest {
    /// The file format version of this publication manifest.
    /// Always `"manifest/2.0"` in this version.
    #[schemars(extend("const" = "manifest/2.0"))]
    pub file_format: String,

    /// The schema URL for this registry.
    /// Uniquely identifies the registry and its version.
    pub schema_url: SchemaUrl,

    /// An optional description of the registry.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    /// List of the registry's dependencies.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub dependencies: Vec<Dependency>,

    /// The stability of this registry.
    #[serde(default)]
    pub stability: Stability,

    /// URI pointing to the resolved registry artifact included in this package.
    #[serde(alias = "resolved_schema_uri")]
    pub resolved_registry_uri: String,
}

impl PublicationRegistryManifest {
    /// Creates a `PublicationRegistryManifest` from a `DefinitionRegistryManifest` and a
    /// `resolved_registry_uri` pointing to where the resolved registry will be published.
    ///
    /// Dependencies are reduced to their `schema_url`: `registry_path` points at the author's
    /// machine and means nothing to a consumer of the published registry, who locates the
    /// dependency by its schema URL. That URL must pin a version.
    pub fn try_from_registry_manifest(
        registry_manifest: &DefinitionRegistryManifest,
        resolved_registry_uri: String,
    ) -> Result<Self, Error> {
        let dependencies = registry_manifest
            .dependencies
            .iter()
            .map(|dependency| {
                if !dependency.is_versioned() {
                    return Err(Error::UnversionedDependencyInPublication {
                        schema_url: dependency.schema_url.to_string(),
                        registry_path: dependency.registry_path.as_ref().map(ToString::to_string),
                    });
                }
                Ok(Dependency {
                    schema_url: dependency.schema_url.clone(),
                    registry_path: None,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            file_format: PUBLICATION_MANIFEST_FILE_FORMAT.to_owned(),
            schema_url: registry_manifest.schema_url.clone(),
            description: registry_manifest.description.clone(),
            dependencies,
            stability: registry_manifest.stability.clone(),
            resolved_registry_uri,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_not_found_registry_info() {
        let result =
            RegistryManifest::try_from_file("tests/test_data/missing_registry.yaml", &mut vec![]);
        assert!(
            matches!(result, Err(RegistryManifestNotFound { path, .. }) if path.ends_with("missing_registry.yaml"))
        );
    }

    fn dep_from_yaml_strict(yaml: &str) -> Result<Dependency, String> {
        parse_dependency(serde_saphyr::from_str(yaml).expect("invalid YAML"))
    }

    fn dep(schema_url: &str, registry_path: Option<&str>) -> Dependency {
        Dependency {
            schema_url: schema_url.try_into().unwrap(),
            registry_path: registry_path.map(|path| VirtualDirectoryPath::LocalFolder {
                path: path.to_owned(),
            }),
        }
    }

    #[test]
    fn test_dependency_deserialize_with_schema_url() {
        let dep = dep_from_yaml_strict(r#"schema_url: "https://opentelemetry.io/schemas/1.0.0""#)
            .expect("Failed to deserialize");
        assert_eq!(
            dep.schema_url.as_str(),
            "https://opentelemetry.io/schemas/1.0.0"
        );
        assert!(dep.registry_path.is_none());
        assert!(dep.is_versioned());
    }

    #[test]
    fn test_dependency_deserialize_with_registry_path() {
        let dep = dep_from_yaml_strict(
            r#"
schema_url: "https://opentelemetry.io/schemas/1.0.0"
registry_path: "./registry"
"#,
        )
        .expect("Failed to deserialize");
        assert_eq!(
            dep.schema_url.as_str(),
            "https://opentelemetry.io/schemas/1.0.0"
        );
        assert!(dep.registry_path.is_some());
    }

    #[test]
    fn test_v2_dependency_name_only_is_rejected() {
        let err = dep_from_yaml_strict(
            r#"
name: "acme-registry"
registry_path: "./registry"
"#,
        )
        .expect_err("a v2 manifest must reject a dependency declared by name");
        assert!(
            err.contains("schema_url") && err.contains("acme-registry"),
            "error should name the dependency missing 'schema_url'; got: {err}"
        );
    }

    #[test]
    fn test_non_semver_schema_url_is_versioned() {
        let dep = dep_from_yaml_strict(r#"schema_url: "https://example.com/dep/1.0""#)
            .expect("Failed to deserialize");
        assert!(dep.schema_url.semver().is_err());
        assert!(dep.is_versioned());
    }

    #[test]
    fn test_dependency_deserialize_missing_both_fields() {
        let err = dep_from_yaml_strict(r#"registry_path: "./registry""#)
            .expect_err("a dependency with no identity must be rejected");
        assert!(err.contains("schema_url"), "got: {err}");
    }

    #[test]
    fn test_dependency_serialize() {
        let yaml = serde_saphyr::to_string(&dep("https://opentelemetry.io/schemas/1.0.0", None))
            .expect("Failed to serialize");
        assert!(yaml.contains("schema_url"));
        assert!(yaml.contains("https://opentelemetry.io/schemas/1.0.0"));
        assert!(!yaml.contains("registry_path"));
    }

    #[test]
    fn test_dependency_serialize_with_registry_path() {
        let yaml = serde_saphyr::to_string(&dep(
            "https://opentelemetry.io/schemas/1.0.0",
            Some("./registry"),
        ))
        .expect("Failed to serialize");
        assert!(yaml.contains("schema_url"));
        assert!(yaml.contains("registry_path"));
    }

    #[test]
    fn test_dependency_roundtrip_serialization() {
        let original = dep("https://example.com/schemas/1.0.0", Some("./test/registry"));
        let yaml = serde_saphyr::to_string(&original).expect("Failed to serialize");
        let deserialized = dep_from_yaml_strict(&yaml).expect("Failed to deserialize");

        assert_eq!(original.schema_url, deserialized.schema_url);
        assert!(deserialized.registry_path.is_some());
    }

    fn manifest_from_yaml(yaml: &str, nfes: &mut Vec<Error>) -> Result<RegistryManifest, Error> {
        use std::io::Write;
        let mut tmp = tempfile::NamedTempFile::new().unwrap();
        tmp.write_all(yaml.as_bytes()).unwrap();
        RegistryManifest::try_from_file(tmp.path(), nfes)
    }

    #[test]
    fn test_unknown_file_format_is_rejected() {
        let result = manifest_from_yaml(
            r#"
file_format: "garbage/1.0.0"
schema_url: "https://example.com/schemas/1.0.0"
"#,
            &mut vec![],
        );
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("Unknown file_format"));
    }

    #[test]
    fn test_definition_manifest_parsed_as_definition_variant() {
        let manifest = manifest_from_yaml(
            r#"
file_format: "definition_manifest/2.0"
schema_url: "https://example.com/schemas/1.0.0"
description: "A test registry"
stability: stable
"#,
            &mut vec![],
        )
        .expect("Failed to load RegistryManifest");
        assert!(matches!(manifest, RegistryManifest::Definition(_)));
    }

    #[test]
    fn test_definition_manifest_missing_file_format_is_accepted_with_warning() {
        let mut nfes = vec![];
        let manifest = manifest_from_yaml(
            r#"
schema_url: "https://example.com/schemas/1.0.0"
description: "A test registry"
stability: stable
"#,
            &mut nfes,
        )
        .expect("Failed to load RegistryManifest with missing file_format");

        assert!(matches!(manifest, RegistryManifest::Definition(_)));
        assert_eq!(
            manifest.schema_url().as_str(),
            "https://example.com/schemas/1.0.0"
        );
        assert!(
            nfes.iter()
                .any(|w| matches!(w, MissingManifestFileFormat { .. })),
            "Expected MissingManifestFileFormat warning, got: {nfes:?}"
        );
    }

    #[test]
    fn test_publication_manifest_parsed_as_publication_variant() {
        let manifest = manifest_from_yaml(
            r#"
file_format: "manifest/2.0"
schema_url: "https://example.com/schemas/1.0.0"
resolved_registry_uri: "https://example.com/resolved/1.0.0/resolved.yaml"
"#,
            &mut vec![],
        )
        .expect("Failed to load RegistryManifest");
        assert!(matches!(manifest, RegistryManifest::Publication(_)));
    }

    #[test]
    fn test_newer_minor_manifests_are_accepted() {
        let publication = manifest_from_yaml(
            r#"
file_format: "manifest/2.1"
schema_url: "https://example.com/schemas/1.0.0"
resolved_registry_uri: "https://example.com/resolved/1.0.0/resolved.yaml"
"#,
            &mut vec![],
        )
        .expect("Failed to load publication manifest");
        assert!(matches!(publication, RegistryManifest::Publication(_)));

        let definition = manifest_from_yaml(
            r#"
file_format: "definition_manifest/2.1"
schema_url: "https://example.com/schemas/1.0.0"
"#,
            &mut vec![],
        )
        .expect("Failed to load definition manifest");
        assert!(matches!(definition, RegistryManifest::Definition(_)));

        let result = manifest_from_yaml(
            r#"
file_format: "manifest/3.0"
schema_url: "https://example.com/schemas/1.0.0"
"#,
            &mut vec![],
        );
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("Unknown file_format"));
    }

    #[test]
    fn test_oversized_manifest_is_rejected_and_unlimited_disables_bound() {
        use std::io::Write;
        let large = tempfile::NamedTempFile::new().expect("temp file");
        large
            .as_file()
            .set_len(DEFAULT_MAX_YAML_FILE_BYTES + 1)
            .expect("set_len");
        let err = RegistryManifest::try_from_file(large.path(), &mut vec![])
            .expect_err("oversized v2 manifest should fail");
        assert!(matches!(
            err,
            InvalidRegistryManifest { ref error, .. }
                if error.contains("exceeds maximum supported size")
                    && error.contains("--max-yaml-file-size")
                    && error.contains("unlimited")
        ));

        let mut valid = tempfile::NamedTempFile::new().expect("temp file");
        valid
            .write_all(
                b"file_format: \"definition_manifest/2.0\"\nschema_url: \"https://example.com/schemas/1.0.0\"\n",
            )
            .expect("write");
        assert!(matches!(
            RegistryManifest::try_from_file_with_limit(valid.path(), &mut vec![], Some(8)),
            Err(InvalidRegistryManifest { .. })
        ));
        assert!(
            RegistryManifest::try_from_file_with_limit(valid.path(), &mut vec![], None).is_ok()
        );
    }
}

#[cfg(test)]
mod publication_tests {
    use super::*;

    fn manifest_from_yaml(yaml: &str, nfes: &mut Vec<Error>) -> Result<RegistryManifest, Error> {
        use std::io::Write;
        let mut tmp = tempfile::NamedTempFile::new().unwrap();
        tmp.write_all(yaml.as_bytes()).unwrap();
        RegistryManifest::try_from_file(tmp.path(), nfes)
    }

    #[test]
    fn test_from_registry_manifest() {
        let manifest = manifest_from_yaml(
            r#"
file_format: "definition_manifest/2.0"
schema_url: "https://example.com/schemas/1.0.0"
description: "A test registry"
stability: stable
"#,
            &mut vec![],
        )
        .expect("Failed to load RegistryManifest");

        let RegistryManifest::Definition(definition) = manifest else {
            panic!("Expected a Definition manifest");
        };

        let resolved_registry_uri = "https://example.com/resolved/1.0.0/resolved.yaml".to_owned();
        let publication = PublicationRegistryManifest::try_from_registry_manifest(
            &definition,
            resolved_registry_uri.clone(),
        )
        .expect("Failed to build the publication manifest");

        assert_eq!(publication.file_format, PUBLICATION_MANIFEST_FILE_FORMAT);
        assert_eq!(
            publication.schema_url.as_str(),
            "https://example.com/schemas/1.0.0"
        );
        assert_eq!(publication.description.as_deref(), Some("A test registry"));
        assert_eq!(publication.stability, Stability::Stable);
        assert!(publication.dependencies.is_empty());
        assert_eq!(publication.resolved_registry_uri, resolved_registry_uri);
    }

    #[test]
    fn test_from_registry_manifest_drops_dependency_registry_path() {
        let manifest = manifest_from_yaml(
            r#"
file_format: "definition_manifest/2.0"
schema_url: "https://example.com/schemas/1.0.0"
dependencies:
  - schema_url: "https://example.com/dep/2.0.0"
    registry_path: "/home/author/dep/registry"
"#,
            &mut vec![],
        )
        .expect("Failed to load RegistryManifest");

        let RegistryManifest::Definition(definition) = manifest else {
            panic!("Expected a Definition manifest");
        };

        let publication = PublicationRegistryManifest::try_from_registry_manifest(
            &definition,
            "https://example.com/resolved/1.0.0/resolved.yaml".to_owned(),
        )
        .expect("Failed to build the publication manifest");

        let [dependency] = publication.dependencies.as_slice() else {
            panic!("expected exactly one dependency");
        };
        assert_eq!(
            dependency.schema_url.as_str(),
            "https://example.com/dep/2.0.0"
        );
        assert!(dependency.registry_path.is_none());

        let yaml = serde_saphyr::to_string(&publication).expect("Failed to serialize");
        let reparsed =
            manifest_from_yaml(&yaml, &mut vec![]).expect("publication manifest is not readable");
        assert!(matches!(reparsed, RegistryManifest::Publication(_)));
    }

    #[test]
    fn test_from_registry_manifest_rejects_unversioned_dependency() {
        let definition = DefinitionRegistryManifest {
            file_format: DEFINITION_MANIFEST_FILE_FORMAT.to_owned(),
            schema_url: "https://example.com/schemas/1.0.0".try_into().unwrap(),
            description: None,
            dependencies: vec![Dependency {
                schema_url: SchemaUrl::try_from_name_version("acme-registry", "unknown").unwrap(),
                registry_path: Some(VirtualDirectoryPath::LocalFolder {
                    path: "/home/author/dep/registry".into(),
                }),
            }],
            stability: Stability::Stable,
        };

        let result = PublicationRegistryManifest::try_from_registry_manifest(
            &definition,
            "https://example.com/resolved/1.0.0/resolved.yaml".to_owned(),
        );
        assert!(matches!(
            result,
            Err(Error::UnversionedDependencyInPublication {
                schema_url,
                registry_path,
            }) if schema_url == "https://acme-registry/unknown"
                && registry_path.as_deref() == Some("/home/author/dep/registry")
        ));
    }

    #[test]
    fn test_publication_manifest_accepts_deprecated_resolved_schema_uri() {
        let mut nfes = vec![];
        let manifest = manifest_from_yaml(
            r#"
file_format: "manifest/2.0"
schema_url: "https://example.com/schemas/1.0.0"
resolved_schema_uri: "https://example.com/resolved/1.0.0/resolved.yaml"
"#,
            &mut nfes,
        )
        .expect("Failed to load RegistryManifest");

        let RegistryManifest::Publication(pubm) = manifest else {
            panic!("expected Publication variant");
        };
        assert_eq!(
            pubm.resolved_registry_uri,
            "https://example.com/resolved/1.0.0/resolved.yaml"
        );
        assert!(
            nfes.iter()
                .any(|w| matches!(w, DeprecatedSyntaxInRegistryManifest { .. })),
            "expected a DeprecatedSyntaxInRegistryManifest warning, got: {nfes:?}"
        );
    }

    #[test]
    fn test_publication_manifest_new_name_wins_over_deprecated() {
        let mut nfes = vec![];
        let manifest = manifest_from_yaml(
            r#"
file_format: "manifest/2.0"
schema_url: "https://example.com/schemas/1.0.0"
resolved_registry_uri: "https://example.com/resolved/new.yaml"
resolved_schema_uri: "https://example.com/resolved/old.yaml"
"#,
            &mut nfes,
        )
        .expect("Failed to load RegistryManifest");

        let RegistryManifest::Publication(pubm) = manifest else {
            panic!("expected Publication variant");
        };
        assert_eq!(
            pubm.resolved_registry_uri,
            "https://example.com/resolved/new.yaml"
        );
    }

    #[test]
    fn test_publication_manifest_missing_resolved_registry_uri_is_error() {
        let result = manifest_from_yaml(
            r#"
file_format: "manifest/2.0"
schema_url: "https://example.com/schemas/1.0.0"
"#,
            &mut vec![],
        );
        assert!(matches!(
            result,
            Err(Error::InvalidPublicationManifest { details, .. })
                if details.contains("resolved_registry_uri")
        ));
    }

    #[test]
    fn test_publication_manifest_serde_untagged_roundtrip() {
        let yaml = r#"
file_format: "manifest/2.0"
schema_url: "https://example.com/schemas/1.0.0"
resolved_registry_uri: "https://example.com/resolved/1.0.0/resolved.yaml"
"#;
        let parsed: RegistryManifest =
            serde_saphyr::from_str(yaml).expect("serde_saphyr::from_str should succeed");
        assert!(
            matches!(parsed, RegistryManifest::Publication(_)),
            "expected Publication variant from untagged serde deserialization, got {parsed:?}"
        );
    }

    #[test]
    fn test_legacy_v1_url_fields_error_message() {
        let result = manifest_from_yaml(
            r#"
schema_base_url: "https://example.com/schemas"
semconv_version: "1.0.0"
"#,
            &mut vec![],
        );
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains(
                "Legacy V1 fields 'schema_base_url' and 'semconv_version' are not supported"
            ),
            "unexpected error message: {err}"
        );
    }

    #[test]
    fn test_definition_manifest_known_minor_rejects_unknown_fields() {
        for header in ["file_format: definition_manifest/2.0\n", ""] {
            let yaml = format!(
                "{header}name: legacy\nschema_url: https://example.com/schemas/1.0.0\nfuture: x\ndependencies:\n  - name: legacy\n    schema_url: https://example.com/dep/1.0.0\n    future: x\n"
            );
            let mut nfes = vec![];
            let err = manifest_from_yaml(&yaml, &mut nfes).unwrap_err();
            assert!(
                nfes.iter().any(
                    |e| matches!(e, DeprecatedSyntaxInRegistryManifest { error, .. }
                    if error.contains("name, dependencies[0].name"))
                ),
                "{nfes:?}"
            );
            assert!(
                err.to_string()
                    .contains("unknown field(s): future, dependencies[0].future"),
                "{err}"
            );
        }
    }

    #[test]
    fn test_definition_manifest_newer_minor_ignores_unknown_fields() {
        let mut nfes = vec![];
        let manifest = manifest_from_yaml(
            "file_format: definition_manifest/2.3\nschema_url: https://example.com/schemas/1.0.0\nstability: mature\nfuture: x\ndependencies:\n  - schema_url: https://example.com/dep/1.0.0\n    future: x\n",
            &mut nfes,
        )
        .expect("newer minor loads");
        assert!(matches!(manifest, RegistryManifest::Definition(_)));
        assert_eq!(manifest.dependencies().len(), 1);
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
                ("definition_manifest/2.3", "future"),
                ("definition_manifest/2.3", "dependencies[0].future"),
                (
                    "definition_manifest/2.3",
                    "stability: \"mature\" -> \"development\""
                ),
            ]
        );
    }

    #[test]
    fn test_definition_manifest_accepts_stability_experimental_alias() {
        for header in [
            "file_format: definition_manifest/2.0\n",
            "file_format: definition_manifest/2.1\n",
        ] {
            let mut nfes = vec![];
            let manifest = manifest_from_yaml(
                &format!("{header}schema_url: https://example.com/schemas/1.0.0\nstability: experimental\n"),
                &mut nfes,
            )
            .expect("experimental stability loads");
            assert!(matches!(manifest, RegistryManifest::Definition(_)));
            assert!(nfes.is_empty(), "{nfes:?}");
        }
    }

    #[test]
    fn test_definition_manifest_strict_mode_validates_newer_minor_strictly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let with_unknown = dir.path().join("unknown.yaml");
        std::fs::write(
            &with_unknown,
            "file_format: definition_manifest/2.1\nschema_url: https://example.com/schemas/1.0.0\nfuture: x\n",
        )
        .expect("write manifest");
        let mut nfes = vec![];
        let err =
            RegistryManifest::try_from_file_with_options(&with_unknown, &mut nfes, None, true)
                .expect_err("strict mode must reject unknown fields in newer minor manifest");
        assert!(
            err.to_string().contains("unknown field(s): future"),
            "{err}"
        );

        let known_only = dir.path().join("known.yaml");
        std::fs::write(
            &known_only,
            "file_format: definition_manifest/2.1\nschema_url: https://example.com/schemas/1.0.0\n",
        )
        .expect("write known manifest");
        assert!(
            RegistryManifest::try_from_file_with_options(&known_only, &mut nfes, None, true)
                .is_ok()
        );
    }

    #[test]
    fn test_publication_manifest_still_tolerates_unknown_fields() {
        let mut nfes = vec![];
        let manifest = manifest_from_yaml(
            "file_format: manifest/2.0\nschema_url: https://example.com/schemas/1.0.0\nresolved_registry_uri: r.yaml\nfuture: x\n",
            &mut nfes,
        )
        .expect("publication manifest loads");
        assert!(matches!(manifest, RegistryManifest::Publication(_)));
        assert!(nfes.is_empty(), "{nfes:?}");
    }
}
