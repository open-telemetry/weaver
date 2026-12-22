// SPDX-License-Identifier: Apache-2.0

//! Package a semantic convention registry.

use std::fs;
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use clap::Args;
use log::{info, warn};
use weaver_common::log_success;

use weaver_common::diagnostic::{DiagnosticMessage, DiagnosticMessages};
use weaver_common::vdir::VirtualDirectoryLoader;
use weaver_config::{
    excluded_args, override_if_set, CliOverrides, ConfigError, EffectiveDiagnosticConfig,
    EffectivePolicyConfig, EffectiveRegistryConfig, FieldMapping, PackageConfig, WeaverConfig,
};
use weaver_forge::annotation_filter::AnnotationFilter;
use weaver_semconv::registry_repo::RegistryRepo;
use weaver_semconv::v2::manifest::{PublicationRegistryManifest, RegistryManifest};

use crate::registry::{load_config, Error, PolicyArgs, RegistryArgs};
use crate::weaver::WeaverEngine;
use crate::{DiagnosticArgs, ExitDirectives};

/// Package a resolved registry for publication (produces `resolved.yaml` and `manifest.yaml`).
#[derive(Debug, Args)]
pub struct RegistryPackageArgs {
    /// Parameters to specify the semantic convention registry
    #[command(flatten)]
    registry: RegistryArgs,

    /// Path to the directory where the package will be written. [default: output]
    #[arg(short, long)]
    output: Option<PathBuf>,

    /// URI where the resolved registry artifact will eventually be published.
    /// This value is embedded in the publication manifest as `resolved_registry_uri`.
    #[arg(long, alias = "resolved-schema-uri")]
    resolved_registry_uri: Option<String>,

    /// Dot-separated annotation path to keep (repeatable). Supports `*` segment wildcards
    /// and JSON-quoted keys (e.g. `value`, `*.policy_exceptions`, `"com.example".flag`,
    /// or `*` to keep all). Strips all annotations by default when omitted in both config
    /// and CLI; strictly narrows `[package.annotations].allow` when set in config.
    #[arg(long, value_name = "PATH")]
    allow_annotation: Option<Vec<String>>,

    /// Dot-separated annotation path to remove after applying allowlists (repeatable).
    /// Supports `*` segment wildcards and JSON-quoted keys. Unions with
    /// `[package.annotations].deny`. Setting only `--deny-annotation` without an allowlist
    /// still strips all annotations by default.
    #[arg(long, value_name = "PATH")]
    deny_annotation: Option<Vec<String>>,

    /// Policy parameters
    #[command(flatten)]
    policy: PolicyArgs,

    /// Parameters to specify the diagnostic format.
    #[command(flatten)]
    pub diagnostic: DiagnosticArgs,
}

impl CliOverrides for RegistryPackageArgs {
    type Config = PackageConfig;

    const SUBCOMMAND: &'static str = "package";

    fn extract_config(weaver_config: &WeaverConfig) -> Result<Self::Config, ConfigError> {
        weaver_config.command_config("package")
    }

    fn apply_overrides(&self, config: &mut Self::Config) {
        override_if_set!(config.output, self.output);
        override_if_set!(
            config.resolved_registry_uri,
            self.resolved_registry_uri,
            optional
        );
        config.annotations.narrow_with(
            self.allow_annotation.as_deref(),
            self.deny_annotation.as_deref(),
        );
    }

    fn excluded_args() -> &'static [&'static str] {
        excluded_args!(
            RegistryArgs::EXCLUDED_ARGS,
            PolicyArgs::EXCLUDED_ARGS,
            DiagnosticArgs::EXCLUDED_ARGS
        )
    }

    fn field_mappings() -> &'static [FieldMapping] {
        &[
            FieldMapping {
                config_name: "annotations_allow",
                cli_name: "allow_annotation",
            },
            FieldMapping {
                config_name: "annotations_deny",
                cli_name: "deny_annotation",
            },
        ]
    }

    fn apply_registry_overrides(&self, config: &mut EffectiveRegistryConfig) {
        self.registry.apply_to(config);
    }

    fn apply_policy_overrides(&self, config: &mut EffectivePolicyConfig) {
        self.policy.apply_to(config);
    }

    fn apply_diagnostic_overrides(&self, config: &mut EffectiveDiagnosticConfig) {
        self.diagnostic.apply_to(config);
    }
}

fn write_yaml(path: &Path, data: &impl serde::Serialize) -> Result<(), DiagnosticMessages> {
    let file = fs::File::create(path).map_err(|e| Error::OutputWrite {
        path: path.to_path_buf(),
        error: e.to_string(),
    })?;
    serde_saphyr::to_io_writer(&mut BufWriter::new(file), data).map_err(|e| {
        Error::OutputWrite {
            path: path.to_path_buf(),
            error: e.to_string(),
        }
    })?;
    Ok(())
}

/// Package a semantic convention registry.
pub(crate) fn command(
    args: &RegistryPackageArgs,
    cfg: Option<&WeaverConfig>,
    vdir_loader: &VirtualDirectoryLoader,
) -> Result<ExitDirectives, DiagnosticMessages> {
    let cmd_config = load_config(args, cfg)?;
    let output = cmd_config.config.output;
    let allow_layers = cmd_config.config.annotations.allow_layers();
    let deny = &cmd_config.config.annotations.deny;
    if std::env::args()
        .any(|a| a == "--resolved-schema-uri" || a.starts_with("--resolved-schema-uri="))
    {
        warn!(
            "The `--resolved-schema-uri` flag is deprecated; use `--resolved-registry-uri` instead."
        );
    }
    let resolved_registry_uri = cmd_config.config.resolved_registry_uri.ok_or_else(|| {
        DiagnosticMessages::from(Error::Config {
            error: "resolved_registry_uri is required (set via --resolved-registry-uri or [package] config)".to_owned(),
        })
    })?;
    info!("Packaging registry `{}`", cmd_config.registry.registry);

    // we only support packaging v2 registries
    if !cmd_config.registry.v2 {
        return Err(Error::PackagingRequiresV2.into());
    }

    let annotation_filter = AnnotationFilter::compile(&allow_layers, deny).map_err(|e| {
        DiagnosticMessages::from(Error::InvalidAnnotationFilter {
            target: None,
            error: e.to_string(),
        })
    })?;
    if allow_layers.is_empty() && !deny.is_empty() {
        warn!(
            "Annotation deny rules were configured without an allowlist; all annotations are stripped by default. Set --allow-annotation '*' or [package.annotations].allow = [\"*\"] to keep non-denied annotations."
        );
    }

    let mut diag_msgs = DiagnosticMessages::empty();
    let weaver = WeaverEngine::new(
        &cmd_config.registry,
        &cmd_config.policy,
        &cmd_config.resolve,
        vdir_loader,
    );
    let registry_path = &cmd_config.registry.registry;

    let mut nfes = vec![];
    let repo = RegistryRepo::try_new_with_loader_and_limit(
        None,
        registry_path,
        &mut nfes,
        vdir_loader,
        cmd_config.registry.max_yaml_file_size.as_bytes(),
    )?;
    diag_msgs.extend_from_vec(nfes.into_iter().map(DiagnosticMessage::new).collect());

    // we require a definition manifest file to be present for packaging
    let manifest =
        repo.v2_manifest()
            .transpose()?
            .ok_or_else(|| Error::PackagingRequiresManifest {
                registry: registry_path.to_string(),
            })?;

    let definition_manifest = match manifest {
        RegistryManifest::Definition(m) => m,
        RegistryManifest::Publication(m) => {
            return Err(weaver_semconv::Error::UnexpectedPublicationManifest {
                schema_url: m.schema_url.to_string(),
            }
            .into());
        }
    };

    let resolved = weaver.load_and_resolve_repo(repo, &mut diag_msgs)?;

    let resolved_v2 = match resolved {
        crate::weaver::Resolved::V2(v) => v,
        crate::weaver::Resolved::V1(v) => v.try_into()?,
    };
    resolved_v2.check_after_resolution_policy(&mut diag_msgs)?;

    if diag_msgs.has_error() {
        return Err(diag_msgs);
    }

    let mut resolved_schema = resolved_v2.into_resolved_schema();
    if annotation_filter.is_strip_all() {
        resolved_schema.strip_annotations();
    } else if !annotation_filter.is_keep_all() {
        resolved_schema
            .transform_annotations(|target, annotations| {
                annotation_filter
                    .apply_annotations(annotations)
                    .map_err(|e| Error::InvalidAnnotationFilter {
                        target: Some(target.to_string()),
                        error: e.to_string(),
                    })
            })
            .map_err(DiagnosticMessages::from)?;
    }

    fs::create_dir_all(&output).map_err(|e| Error::OutputWrite {
        path: output.clone(),
        error: e.to_string(),
    })?;
    let publication_manifest = PublicationRegistryManifest::try_from_registry_manifest(
        &definition_manifest,
        resolved_registry_uri,
    )?;

    write_yaml(&output.join("resolved.yaml"), &resolved_schema)?;
    write_yaml(&output.join("manifest.yaml"), &publication_manifest)?;

    log_success(format!(
        "Registry packaged successfully to `{}`",
        output.display()
    ));

    Ok(ExitDirectives {
        exit_code: 0,
        warnings: (!diag_msgs.is_empty()).then_some(diag_msgs),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use weaver_common::vdir::VirtualDirectoryPath;
    use weaver_semconv::v2::manifest::PUBLICATION_MANIFEST_FILE_FORMAT;

    use crate::registry::{PolicyArgs, RegistryArgs};

    #[test]
    fn test_config_cli_consistency() {
        use crate::registry::tests::assert_config_cli_consistency;
        assert_config_cli_consistency::<RegistryPackageArgs>();
    }

    fn make_args(
        registry_path: &str,
        output: PathBuf,
        v2: bool,
        resolved_registry_uri: &str,
    ) -> RegistryPackageArgs {
        RegistryPackageArgs {
            registry: RegistryArgs {
                registry: Some(VirtualDirectoryPath::LocalFolder {
                    path: registry_path.to_owned(),
                }),
                v2: v2.then_some(true),
                ..Default::default()
            },
            output: Some(output),
            resolved_registry_uri: Some(resolved_registry_uri.to_owned()),
            allow_annotation: None,
            deny_annotation: None,
            policy: PolicyArgs {
                skip_policies: Some(true),
                ..Default::default()
            },
            diagnostic: Default::default(),
        }
    }

    /// A valid v2 registry with a manifest and a simple definition packages successfully.
    /// Both `resolved.yaml` and `manifest.yaml` are written to the output directory.
    #[test]
    fn test_package_happy_path() {
        let output = tempfile::tempdir().expect("failed to create tempdir");
        let args = make_args(
            "tests/package/valid_registry/",
            output.path().to_path_buf(),
            true,
            "https://test/semconv/1.0.0/resolved.yaml",
        );

        let result = command(&args, None, &VirtualDirectoryLoader::new());
        assert!(result.is_ok(), "Expected success, got: {result:?}");

        let resolved_path = output.path().join("resolved.yaml");
        assert!(resolved_path.exists(), "resolved.yaml not written");
        let resolved_content =
            fs::read_to_string(&resolved_path).expect("failed to read resolved.yaml");
        let resolved: serde_json::Value =
            serde_saphyr::from_str(&resolved_content).expect("resolved.yaml is not valid YAML");
        assert_eq!(
            resolved["file_format"].as_str(),
            Some("resolved/2.0"),
            "resolved.yaml does not contain the expected v2 resolved schema file_format"
        );

        let manifest_path = output.path().join("manifest.yaml");
        assert!(manifest_path.exists(), "manifest.yaml not written");
        let manifest = match RegistryManifest::try_from_file(&manifest_path, &mut vec![]) {
            Ok(RegistryManifest::Publication(manifest)) => manifest,
            other => panic!("expected manifest.yaml to be a publication manifest, got: {other:?}"),
        };

        assert_eq!(manifest.file_format, PUBLICATION_MANIFEST_FILE_FORMAT);
        assert_eq!(manifest.schema_url.as_str(), "https://test/schemas/1.0.0");
        assert_eq!(
            manifest.resolved_registry_uri,
            "https://test/semconv/1.0.0/resolved.yaml"
        );
        assert_eq!(
            manifest.description.as_deref(),
            Some("A test registry for packaging tests.")
        );
    }

    /// The output directory is created automatically if it does not exist.
    #[test]
    fn test_package_creates_output_dir() {
        let base = tempfile::tempdir().expect("failed to create tempdir");
        let nested_output = base.path().join("deep").join("nested").join("output");
        assert!(!nested_output.exists());

        let args = make_args(
            "tests/package/valid_registry/",
            nested_output.clone(),
            true,
            "https://test/semconv/1.0.0/resolved.yaml",
        );

        let result = command(&args, None, &VirtualDirectoryLoader::new());
        assert!(result.is_ok(), "Expected success, got: {result:?}");
        assert!(nested_output.exists(), "output directory was not created");
        assert!(nested_output.join("resolved.yaml").exists());
        assert!(nested_output.join("manifest.yaml").exists());
    }

    /// Packaging without the `--v2` flag fails immediately with `PackagingRequiresV2`.
    #[test]
    fn test_package_requires_v2_flag() {
        let output = tempfile::tempdir().expect("failed to create tempdir");
        let args = make_args(
            "tests/package/valid_registry/",
            output.path().to_path_buf(),
            false,
            "https://test/semconv/1.0.0/resolved.yaml",
        );

        let result = command(&args, None, &VirtualDirectoryLoader::new());
        assert!(result.is_err());
        let diag_msgs = result.unwrap_err();
        let msg = format!("{diag_msgs:?}");
        assert!(
            msg.contains("PackagingRequiresV2") || msg.contains("--v2"),
            "unexpected error: {msg}"
        );
    }

    /// Packaging a registry that has no manifest fails with `PackagingRequiresManifest`.
    #[test]
    fn test_package_requires_manifest() {
        let output = tempfile::tempdir().expect("failed to create tempdir");
        let args = make_args(
            "tests/package/no_manifest_registry/",
            output.path().to_path_buf(),
            true,
            "https://test/semconv/1.0.0/resolved.yaml",
        );

        let result = command(&args, None, &VirtualDirectoryLoader::new());
        assert!(result.is_err());
        let diag_msgs = result.unwrap_err();
        let msg = format!("{diag_msgs:?}");
        assert!(
            msg.contains("PackagingRequiresManifest") || msg.contains("manifest"),
            "unexpected error: {msg}"
        );
    }

    /// A definition file that references a nonexistent attribute fails during resolution.
    #[test]
    fn test_package_invalid_definition() {
        let output = tempfile::tempdir().expect("failed to create tempdir");
        let args = make_args(
            "tests/package/invalid_definition_registry/",
            output.path().to_path_buf(),
            true,
            "https://test/semconv/1.0.0/resolved.yaml",
        );

        let result = command(&args, None, &VirtualDirectoryLoader::new());
        assert!(
            result.is_err(),
            "Expected resolution failure for invalid definition"
        );
        assert!(!output.path().join("resolved.yaml").exists());
        assert!(!output.path().join("manifest.yaml").exists());
    }

    fn write_v2_registry(dir: &Path, manifest: &str, defs: &str) {
        let model_dir = dir.join("model");
        fs::create_dir_all(&model_dir).expect("failed to create model dir");
        fs::write(dir.join("manifest.yaml"), manifest).expect("failed to write manifest.yaml");
        fs::write(model_dir.join("defs.yaml"), defs).expect("failed to write defs.yaml");
    }

    fn full_annotated_v2_defs() -> &'static str {
        r#"
file_format: definition/2
attributes:
  - key: test.enum
    type:
      members:
        - id: ok
          value: ok
          stability: stable
          annotations:
            value:
              unbounded_size: true
              policy_exceptions: ["enum_exc"]
            markdown:
              omit: true
    brief: Enum attr
    stability: stable
    annotations:
      value:
        unbounded_size: true
        internal: true
        policy_exceptions: ["attr_exc"]
      code_generation:
        policy_exceptions: ["cg_exc"]
      "com.example":
        flag: true
        secret: x
      markdown:
        omit: true
attribute_groups:
  - id: test.group
    visibility: public
    brief: Public group
    stability: stable
    annotations:
      value:
        keep: true
      markdown:
        omit: true
    attributes:
      - ref: test.enum
spans:
  - type: test.span
    kind: client
    name:
      note: test span
    brief: Test span
    stability: stable
    annotations:
      value:
        keep: true
      markdown:
        omit: true
    attributes:
      - ref: test.enum
metrics:
  - name: test.metric
    instrument: counter
    unit: "1"
    brief: Test metric
    stability: stable
    annotations:
      internal_marker: true
      value:
        keep: true
      markdown:
        omit: true
events:
  - name: test.event
    brief: Test event
    stability: stable
    annotations:
      value:
        keep: true
      markdown:
        omit: true
entities:
  - type: test.entity
    identity:
      - ref: test.enum
    brief: Test entity
    stability: stable
    annotations:
      value:
        keep: true
      markdown:
        omit: true
span_refinements:
  - id: test.span.ref
    ref: test.span
    brief: Refined span
    annotations:
      markdown:
        omit: true
metric_refinements:
  - id: test.metric.ref
    ref: test.metric
    brief: Refined metric
    annotations:
      markdown:
        omit: true
event_refinements:
  - id: test.event.ref
    ref: test.event
    brief: Refined event
    annotations:
      markdown:
        omit: true
entity_refinements:
  - id: test.entity.ref
    ref: test.entity
    brief: Refined entity
    annotations:
      markdown:
        omit: true
"#
    }

    fn package_to_value(
        registry_dir: &Path,
        cfg: Option<&WeaverConfig>,
        allow_annotation: Option<&[&str]>,
        deny_annotation: Option<&[&str]>,
    ) -> Result<serde_json::Value, DiagnosticMessages> {
        let output = tempfile::tempdir().expect("failed to create output tempdir");
        let mut args = make_args(
            registry_dir.to_str().expect("utf8 tempdir path"),
            output.path().to_path_buf(),
            true,
            "https://test/semconv/1.0.0/resolved.yaml",
        );
        args.allow_annotation =
            allow_annotation.map(|items| items.iter().map(|s| (*s).to_owned()).collect());
        args.deny_annotation =
            deny_annotation.map(|items| items.iter().map(|s| (*s).to_owned()).collect());
        let _ = command(&args, cfg, &VirtualDirectoryLoader::new())?;
        let content = fs::read_to_string(output.path().join("resolved.yaml"))
            .expect("failed to read resolved.yaml");
        Ok(serde_saphyr::from_str(&content).expect("resolved.yaml is not valid YAML"))
    }

    fn load_test_config(content: &str) -> WeaverConfig {
        let cfg_file = tempfile::NamedTempFile::new().expect("failed to create temp config");
        fs::write(cfg_file.path(), content).expect("failed to write temp config");
        weaver_config::load(cfg_file.path()).expect("valid config")
    }

    #[test]
    fn test_package_strips_all_annotations_by_default() {
        let workspace = tempfile::tempdir().expect("failed to create workspace tempdir");
        let registry = workspace.path().join("registry");
        write_v2_registry(
            &registry,
            "file_format: definition_manifest/2.0\nschema_url: https://test/schemas/1.0.0\nstability: stable\n",
            full_annotated_v2_defs(),
        );

        let resolved = package_to_value(&registry, None, None, None).expect("package failed");
        assert_eq!(resolved["attribute_catalog"][0]["key"], "test.enum");
        assert_eq!(resolved["registry"]["metrics"][0]["name"], "test.metric");
        let json_text = serde_json::to_string(&resolved).expect("serialize");
        assert!(
            !json_text.contains("\"annotations\""),
            "expected no annotations keys in packaged schema: {json_text}"
        );
    }

    #[test]
    fn test_package_config_annotations_allow_and_deny() {
        let workspace = tempfile::tempdir().expect("failed to create workspace tempdir");
        let registry = workspace.path().join("registry");
        write_v2_registry(
            &registry,
            "file_format: definition_manifest/2.0\nschema_url: https://test/schemas/1.0.0\nstability: stable\n",
            full_annotated_v2_defs(),
        );

        let cfg = load_test_config(
            r#"
[package.annotations]
allow = ["value", "code_generation", "\"com.example\".flag"]
deny = ["*.policy_exceptions"]
"#,
        );
        let resolved = package_to_value(&registry, Some(&cfg), None, None).expect("package failed");
        let attr = &resolved["attribute_catalog"][0];
        assert_eq!(
            attr["annotations"],
            serde_json::json!({
                "value": { "unbounded_size": true, "internal": true },
                "com.example": { "flag": true },
            })
        );
        assert_eq!(
            attr["type"]["members"][0]["annotations"],
            serde_json::json!({ "value": { "unbounded_size": true } })
        );
        assert_eq!(
            resolved["registry"]["metrics"][0]["annotations"],
            serde_json::json!({ "value": { "keep": true } })
        );
        let span_ref = resolved["refinements"]["spans"]
            .as_array()
            .expect("span refinements array")
            .iter()
            .find(|s| s["id"] == "test.span.ref")
            .expect("test.span.ref");
        assert_eq!(
            span_ref["annotations"],
            serde_json::json!({ "value": { "keep": true } })
        );
    }

    #[test]
    fn test_package_strictly_narrows_allow_and_unions_deny() {
        let workspace = tempfile::tempdir().expect("failed to create workspace tempdir");
        let registry = workspace.path().join("registry");
        write_v2_registry(
            &registry,
            "file_format: definition_manifest/2.0\nschema_url: https://test/schemas/1.0.0\nstability: stable\n",
            full_annotated_v2_defs(),
        );

        // Config omits allow, CLI allow keeps `value`.
        let cfg_no_allow = load_test_config("[package]\noutput = \"ignored\"\n");
        let cli_only = package_to_value(&registry, Some(&cfg_no_allow), Some(&["value"]), None)
            .expect("package failed");
        assert_eq!(
            cli_only["attribute_catalog"][0]["annotations"],
            serde_json::json!({
                "value": {
                    "unbounded_size": true,
                    "internal": true,
                    "policy_exceptions": ["attr_exc"],
                }
            })
        );

        // Config omits allow, CLI deny alone still strips all.
        let deny_only = package_to_value(&registry, Some(&cfg_no_allow), None, Some(&["markdown"]))
            .expect("package failed");
        assert!(deny_only["attribute_catalog"][0]
            .get("annotations")
            .is_none());

        // Config allow narrowed strictly by CLI nested allow (cannot widen to `markdown`).
        let cfg_allow = load_test_config(
            r#"
[package.annotations]
allow = ["value", "code_generation"]
deny = ["value.internal"]
"#,
        );
        let narrowed = package_to_value(
            &registry,
            Some(&cfg_allow),
            Some(&["value.unbounded_size", "markdown"]),
            None,
        )
        .expect("package failed");
        assert_eq!(
            narrowed["attribute_catalog"][0]["annotations"],
            serde_json::json!({ "value": { "unbounded_size": true } })
        );
        assert!(narrowed["registry"]["metrics"][0]
            .get("annotations")
            .is_none());

        // CLI deny unions with config deny.
        let unioned_deny = package_to_value(
            &registry,
            Some(&cfg_allow),
            None,
            Some(&["*.policy_exceptions"]),
        )
        .expect("package failed");
        assert_eq!(
            unioned_deny["attribute_catalog"][0]["annotations"],
            serde_json::json!({ "value": { "unbounded_size": true } })
        );

        // Explicit empty config allow cannot be widened by CLI '*'.
        let cfg_empty = load_test_config(
            r#"
[package.annotations]
allow = []
"#,
        );
        let locked = package_to_value(&registry, Some(&cfg_empty), Some(&["*"]), None)
            .expect("package failed");
        let locked_json = serde_json::to_string(&locked).expect("serialize");
        assert!(!locked_json.contains("\"annotations\""));
    }

    #[test]
    fn test_package_filters_dependency_inherited_annotations() {
        let workspace = tempfile::tempdir().expect("failed to create workspace tempdir");
        let dep_dir = workspace.path().join("dep");
        let main_dir = workspace.path().join("main");
        write_v2_registry(
            &dep_dir,
            "file_format: definition_manifest/2.0\nschema_url: https://dep.example.com/schemas/1.0.0\nstability: stable\n",
            r#"
file_format: definition/2
attributes:
  - key: dep.attr
    type: string
    brief: Dep attribute
    stability: stable
    annotations:
      value:
        unbounded_size: true
      dependency_resolution:
        exclude: false
        extra: 1
      markdown:
        omit: true
"#,
        );
        write_v2_registry(
            &main_dir,
            &format!(
                "file_format: definition_manifest/2.0\nschema_url: https://main.example.com/schemas/1.0.0\nstability: stable\ndependencies:\n  - schema_url: https://dep.example.com/schemas/1.0.0\n    registry_path: {}\n",
                dep_dir.display()
            ),
            r#"
file_format: definition/2
spans:
  - type: main.span
    kind: client
    name:
      note: main span
    brief: Main span
    stability: stable
    attributes:
      - ref: dep.attr
"#,
        );

        let stripped = package_to_value(&main_dir, None, None, None).expect("package failed");
        assert_eq!(stripped["attribute_catalog"][0]["key"], "dep.attr");
        assert!(stripped["attribute_catalog"][0]
            .get("annotations")
            .is_none());

        let filtered = package_to_value(
            &main_dir,
            None,
            Some(&["value", "dependency_resolution.exclude"]),
            None,
        )
        .expect("filtered package failed");
        assert_eq!(
            filtered["attribute_catalog"][0]["annotations"],
            serde_json::json!({
                "value": { "unbounded_size": true },
                "dependency_resolution": { "exclude": false },
            })
        );
    }

    #[test]
    fn test_package_after_resolution_policy_sees_stripped_annotation() {
        let workspace = tempfile::tempdir().expect("failed to create workspace tempdir");
        let registry_dir = workspace.path().join("registry");
        let policy_path = workspace.path().join("policy.rego");
        write_v2_registry(
            &registry_dir,
            "file_format: definition_manifest/2.0\nschema_url: https://test/schemas/1.0.0\nstability: stable\n",
            full_annotated_v2_defs(),
        );
        fs::write(
            &policy_path,
            r#"
package after_resolution
import rego.v1

deny contains finding if {
    some metric in input.registry.metrics
    not metric.annotations.internal_marker
    finding := {
        "id": "missing_internal_marker",
        "message": "expected internal_marker annotation during policy evaluation",
        "level": "violation",
        "signal_type": "metric",
        "signal_name": metric.name,
    }
}
"#,
        )
        .expect("failed to write policy");

        let output = tempfile::tempdir().expect("failed to create output tempdir");
        let mut args = make_args(
            registry_dir.to_str().expect("utf8 path"),
            output.path().to_path_buf(),
            true,
            "https://test/semconv/1.0.0/resolved.yaml",
        );
        args.policy = PolicyArgs {
            policies: Some(vec![VirtualDirectoryPath::LocalFolder {
                path: policy_path.to_str().expect("utf8 path").to_owned(),
            }]),
            skip_policies: Some(false),
            ..Default::default()
        };

        let result = command(&args, None, &VirtualDirectoryLoader::new());
        assert!(
            result.is_ok(),
            "policy should have seen internal_marker: {result:?}"
        );

        let content = fs::read_to_string(output.path().join("resolved.yaml"))
            .expect("failed to read resolved.yaml");
        let resolved: serde_json::Value =
            serde_saphyr::from_str(&content).expect("resolved.yaml is not valid YAML");
        assert_eq!(resolved["registry"]["metrics"][0]["name"], "test.metric");
        assert!(!content.contains("internal_marker"));
    }

    #[test]
    fn test_package_rejects_invalid_paths_without_writing() {
        let cases: &[(&[&str], &[&str], Option<&str>)] = &[
            (&[".value"], &[], None),
            (&[], &[".bad"], None),
            (&["value | halt"], &[], None),
            (
                &[],
                &[],
                Some("[package.annotations]\nallow = [\"foo*\"]\n"),
            ),
        ];

        for (allow, deny, cfg_toml) in cases {
            let output = tempfile::tempdir().expect("failed to create output tempdir");
            let target_dir = output.path().join("never_created");
            let mut args = make_args(
                "tests/package/valid_registry/",
                target_dir.clone(),
                true,
                "https://test/semconv/1.0.0/resolved.yaml",
            );
            if !allow.is_empty() {
                args.allow_annotation = Some(allow.iter().map(|s| (*s).to_owned()).collect());
            }
            if !deny.is_empty() {
                args.deny_annotation = Some(deny.iter().map(|s| (*s).to_owned()).collect());
            }
            let cfg = cfg_toml.map(load_test_config);
            let err = command(&args, cfg.as_ref(), &VirtualDirectoryLoader::new())
                .expect_err("expected invalid annotation path error");
            assert!(
                format!("{err:?}").contains("InvalidAnnotationFilter"),
                "unexpected error: {err:?}"
            );
            assert!(!target_dir.exists(), "output dir should not be created");
        }
    }
}
