// SPDX-License-Identifier: Apache-2.0

//! Package a semantic convention registry.

use std::env;
use std::fs;
use std::io::{BufWriter, Write as _};
use std::path::{Path, PathBuf};

use clap::Args;
use log::{info, warn};
use serde::Serialize;
use weaver_common::log_success;

use weaver_common::diagnostic::{DiagnosticMessage, DiagnosticMessages};
use weaver_common::vdir::VirtualDirectoryLoader;
use weaver_config::{WeaverCommand, WeaverConfig};
use weaver_forge::annotation_filter::AnnotationFilter;
use weaver_macros::weaver_command;
use weaver_semconv::registry_repo::RegistryRepo;
use weaver_semconv::v2::manifest::{PublicationRegistryManifest, RegistryManifest};

use crate::registry::{load_config, Error, PolicyArgs, RegistryArgs};
use crate::weaver::{Resolved, WeaverEngine};
use crate::{DiagnosticArgs, ExitDirectives};

/// Package a resolved registry for publication (produces `resolved.yaml` and `manifest.yaml`).
#[weaver_command(
    section = "package",
    config_type = "::weaver_config::PackageConfig",
    extra_config_only = "annotations_allow,annotations_deny"
)]
#[derive(Debug, Args, WeaverCommand)]
pub struct RegistryPackageArgs {
    /// Parameters to specify the semantic convention registry
    #[command(flatten)]
    #[shared(registry)]
    registry: RegistryArgs,

    /// Path to the directory where the package will be written.
    #[arg(short, long)]
    #[config(default = "output")]
    output: Option<PathBuf>,

    /// URI where the resolved registry artifact will eventually be published.
    /// This value is embedded in the publication manifest as `resolved_registry_uri`.
    #[arg(long, alias = "resolved-schema-uri")]
    #[config]
    resolved_registry_uri: Option<String>,

    /// Policy parameters
    #[command(flatten)]
    #[shared(policy)]
    policy: PolicyArgs,

    /// Parameters to specify the diagnostic format.
    #[command(flatten)]
    #[shared(diagnostic)]
    pub diagnostic: DiagnosticArgs,
}

fn write_yaml(path: &Path, data: &impl Serialize) -> Result<(), DiagnosticMessages> {
    let file = fs::File::create(path).map_err(|e| Error::OutputWrite {
        path: path.to_path_buf(),
        error: e.to_string(),
    })?;
    let mut writer = BufWriter::new(file);
    serde_saphyr::to_io_writer(&mut writer, data).map_err(|e| Error::OutputWrite {
        path: path.to_path_buf(),
        error: e.to_string(),
    })?;
    writer.flush().map_err(|e| Error::OutputWrite {
        path: path.to_path_buf(),
        error: e.to_string(),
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
    let allow = &cmd_config.config.annotations.allow;
    let deny = &cmd_config.config.annotations.deny;
    if env::args().any(|a| a == "--resolved-schema-uri" || a.starts_with("--resolved-schema-uri="))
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

    let annotation_filter =
        AnnotationFilter::compile(allow, deny).map_err(|error| Error::InvalidAnnotationFilter {
            target: None,
            error: Box::new(error),
        })?;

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
        Resolved::V2(v) => v,
        Resolved::V1(v) => v.try_into()?,
    };
    resolved_v2.check_after_resolution_policy(&mut diag_msgs)?;

    if diag_msgs.has_error() {
        return Err(diag_msgs);
    }

    let mut resolved_schema = resolved_v2.into_resolved_schema();
    resolved_schema
        .transform_annotations(|target, annotations| {
            annotation_filter
                .apply_annotations(annotations)
                .map_err(|error| Error::InvalidAnnotationFilter {
                    target: Some(target.to_string()),
                    error: Box::new(error),
                })
        })
        .map_err(DiagnosticMessages::from)?;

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
    ) -> Result<serde_json::Value, DiagnosticMessages> {
        let output = tempfile::tempdir().expect("failed to create output tempdir");
        let args = make_args(
            registry_dir.to_str().expect("utf8 tempdir path"),
            output.path().to_path_buf(),
            true,
            "https://test/semconv/1.0.0/resolved.yaml",
        );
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
    fn test_package_strips_non_builtin_annotations_by_default() {
        let workspace = tempfile::tempdir().expect("failed to create workspace tempdir");
        let registry = workspace.path().join("registry");
        write_v2_registry(
            &registry,
            "file_format: definition_manifest/2.0\nschema_url: https://test/schemas/1.0.0\nstability: stable\n",
            full_annotated_v2_defs(),
        );

        let resolved = package_to_value(&registry, None).expect("package failed");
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
allow = ["value.*", "code_generation.*", "\"com.example\".flag"]
deny = ["value.policy_exceptions", "code_generation.policy_exceptions"]
"#,
        );
        let resolved = package_to_value(&registry, Some(&cfg)).expect("package failed");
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

        let default_packaged = package_to_value(&main_dir, None).expect("package failed");
        assert_eq!(default_packaged["attribute_catalog"][0]["key"], "dep.attr");
        assert_eq!(
            default_packaged["attribute_catalog"][0]["annotations"],
            serde_json::json!({
                "dependency_resolution": { "exclude": false, "extra": 1 },
            })
        );

        let cfg = load_test_config(
            r#"
[package.annotations]
allow = ["value"]
"#,
        );
        let filtered = package_to_value(&main_dir, Some(&cfg)).expect("filtered package failed");
        assert_eq!(
            filtered["attribute_catalog"][0]["annotations"],
            serde_json::json!({
                "value": { "unbounded_size": true },
                "dependency_resolution": { "exclude": false, "extra": 1 },
            })
        );
    }

    #[test]
    fn test_package_preserves_dependency_resolution_for_dependents() {
        let workspace = tempfile::tempdir().expect("failed to create workspace tempdir");
        let base_dir = workspace.path().join("base");
        let packaged_dir = workspace.path().join("packaged");
        let consumer_dir = workspace.path().join("consumer");

        write_v2_registry(
            &base_dir,
            "file_format: definition_manifest/2.0\nschema_url: https://base.example.com/schemas/1.0.0\nstability: stable\n",
            r#"
file_format: definition/2
attributes:
  - key: base.public
    type: string
    brief: Public attribute
    stability: stable
    annotations:
      markdown:
        omit: true
  - key: base.internal
    type: string
    brief: Internal attribute
    stability: stable
    annotations:
      dependency_resolution:
        exclude: true
      markdown:
        omit: true
"#,
        );

        let pkg_args = make_args(
            base_dir.to_str().expect("utf8 path"),
            packaged_dir.clone(),
            true,
            "resolved.yaml",
        );
        let _ = command(&pkg_args, None, &VirtualDirectoryLoader::new()).expect("package failed");

        let packaged_content =
            fs::read_to_string(packaged_dir.join("resolved.yaml")).expect("read resolved.yaml");
        let packaged_yaml: serde_json::Value =
            serde_saphyr::from_str(&packaged_content).expect("valid yaml");
        let catalog = packaged_yaml["attribute_catalog"]
            .as_array()
            .expect("attribute_catalog array");
        let pub_attr = catalog
            .iter()
            .find(|a| a["key"] == "base.public")
            .expect("base.public");
        assert!(pub_attr.get("annotations").is_none());
        let internal_attr = catalog
            .iter()
            .find(|a| a["key"] == "base.internal")
            .expect("base.internal");
        assert_eq!(
            internal_attr["annotations"],
            serde_json::json!({ "dependency_resolution": { "exclude": true } })
        );

        // Consumer referencing the public attribute succeeds; internal attribute stays hidden.
        write_v2_registry(
            &consumer_dir,
            &format!(
                "file_format: definition_manifest/2.0\nschema_url: https://consumer.example.com/schemas/1.0.0\nstability: stable\ndependencies:\n  - schema_url: https://base.example.com/schemas/1.0.0\n    registry_path: {}\n",
                packaged_dir.display()
            ),
            r#"
file_format: definition/2
spans:
  - type: consumer.span
    kind: client
    name:
      note: consumer span
    brief: Consumer span
    stability: stable
    attributes:
      - ref: base.public
"#,
        );
        let consumer_ok = package_to_value(&consumer_dir, None).expect("consumer package failed");
        assert_eq!(
            consumer_ok["attribute_catalog"].as_array().unwrap().len(),
            1
        );
        assert_eq!(consumer_ok["attribute_catalog"][0]["key"], "base.public");

        // Consumer referencing the excluded attribute fails resolution.
        write_v2_registry(
            &consumer_dir,
            &format!(
                "file_format: definition_manifest/2.0\nschema_url: https://consumer.example.com/schemas/1.0.0\nstability: stable\ndependencies:\n  - schema_url: https://base.example.com/schemas/1.0.0\n    registry_path: {}\n",
                packaged_dir.display()
            ),
            r#"
file_format: definition/2
spans:
  - type: consumer.span
    kind: client
    name:
      note: consumer span
    brief: Consumer span
    stability: stable
    attributes:
      - ref: base.internal
"#,
        );
        let consumer_err = package_to_value(&consumer_dir, None)
            .expect_err("excluded attribute must not be resolvable by dependent");
        assert!(
            format!("{consumer_err:?}").contains("base.internal"),
            "unexpected error: {consumer_err:?}"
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
        let cases = [
            (
                "[package.annotations]\nallow = [\".value\"]\n",
                "must not start with '.'",
            ),
            (
                "[package.annotations]\ndeny = [\".bad\"]\n",
                "must not start with '.'",
            ),
            (
                "[package.annotations]\nallow = [\"value | halt\"]\n",
                "invalid character",
            ),
            (
                "[package.annotations]\nallow = [\"foo*\"]\n",
                "entire path segment",
            ),
            (
                "[package.annotations]\nallow = [\"*\"]\n",
                "not allowed at the root",
            ),
            (
                "[package.annotations]\nallow = [\"*.policy_exceptions\"]\n",
                "not allowed at the root",
            ),
            (
                "[package.annotations]\ndeny = [\"dependency_resolution\"]\n",
                "unfilterable annotation key",
            ),
            (
                "[package.annotations]\ndeny = [\"dependency_resolution.exclude\"]\n",
                "unfilterable annotation key",
            ),
        ];

        for (cfg_toml, expected_msg) in cases {
            let output = tempfile::tempdir().expect("failed to create output tempdir");
            let target_dir = output.path().join("never_created");
            let args = make_args(
                "tests/package/valid_registry/",
                target_dir.clone(),
                true,
                "https://test/semconv/1.0.0/resolved.yaml",
            );
            let cfg = load_test_config(cfg_toml);
            let Err(err) = command(&args, Some(&cfg), &VirtualDirectoryLoader::new()) else {
                panic!("expected invalid annotation error for {cfg_toml}");
            };
            let debug_msg = format!("{err:?}");
            assert!(
                debug_msg.contains("InvalidAnnotationFilter") && debug_msg.contains(expected_msg),
                "expected `{expected_msg}` in error for {cfg_toml}: {debug_msg}"
            );
            assert!(!target_dir.exists(), "output dir should not be created");
        }
    }
}
