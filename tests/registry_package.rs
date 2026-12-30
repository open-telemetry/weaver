// SPDX-License-Identifier: Apache-2.0

//! Test the registry package command.

use assert_cmd::Command;

#[test]
fn test_package_valid_registry() {
    let output_dir = tempfile::tempdir().expect("failed to create tempdir");

    let mut cmd = Command::cargo_bin("weaver").unwrap();
    let result = cmd
        .arg("--quiet")
        .arg("registry")
        .arg("package")
        .arg("--v2")
        .arg("-r")
        .arg("tests/package/valid_registry/")
        .arg("-o")
        .arg(output_dir.path())
        .arg("--resolved-schema-uri")
        .arg("https://test/semconv/1.0.0/resolved.yaml")
        .timeout(std::time::Duration::from_secs(60))
        .output()
        .expect("failed to execute process");

    assert!(
        result.status.success(),
        "expected success, stderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );

    assert!(
        output_dir.path().join("resolved.yaml").exists(),
        "resolved.yaml not written"
    );
    assert!(
        output_dir.path().join("manifest.yaml").exists(),
        "manifest.yaml not written"
    );
}

#[test]
fn test_package_annotation_allow_and_deny_config() {
    let workspace = tempfile::tempdir().expect("failed to create tempdir");
    let registry_dir = workspace.path().join("registry");
    let model_dir = registry_dir.join("model");
    std::fs::create_dir_all(&model_dir).expect("failed to create model dir");
    std::fs::write(
        registry_dir.join("manifest.yaml"),
        "file_format: definition_manifest/2.0\nschema_url: https://test/schemas/1.0.0\nstability: stable\n",
    )
    .expect("failed to write manifest");
    std::fs::write(
        model_dir.join("defs.yaml"),
        r#"
file_format: definition/2
attributes:
  - key: test.attr
    type: string
    brief: Test attribute
    stability: stable
    annotations:
      dependency_resolution:
        exclude: false
      value:
        unbounded_size: true
        internal: true
        policy_exceptions: ["a"]
      code_generation:
        omit: false
        internal:
          debug: true
      markdown:
        omit: true
"#,
    )
    .expect("failed to write defs");

    let run = |config_path: Option<&std::path::Path>| {
        let out = tempfile::tempdir().expect("failed to create output dir");
        let mut cmd = Command::cargo_bin("weaver").unwrap();
        let _ = cmd.arg("--quiet");
        if let Some(cfg) = config_path {
            let _ = cmd.arg("--config").arg(cfg);
        }
        let output = cmd
            .arg("registry")
            .arg("package")
            .arg("--v2")
            .arg("-r")
            .arg(&registry_dir)
            .arg("-o")
            .arg(out.path())
            .arg("--skip-policies")
            .arg("--resolved-registry-uri")
            .arg("https://test/semconv/1.0.0/resolved.yaml")
            .timeout(std::time::Duration::from_secs(60))
            .output()
            .expect("failed to execute process");
        (output, out)
    };

    let read_resolved = |out_path: &std::path::Path| -> serde_json::Value {
        let content =
            std::fs::read_to_string(out_path.join("resolved.yaml")).expect("read resolved.yaml");
        serde_saphyr::from_str(&content).expect("invalid YAML")
    };

    // No config: strips everything except built-in unfilterable dependency_resolution.
    let (res, out_default) = run(None);
    assert!(
        res.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&res.stderr)
    );
    let default_yaml = read_resolved(out_default.path());
    assert_eq!(
        default_yaml["attribute_catalog"][0]["annotations"],
        serde_json::json!({ "dependency_resolution": { "exclude": false } })
    );

    // Config allow/deny with trailing wildcard carveout.
    let config_path = workspace.path().join(".weaver.toml");
    std::fs::write(
        &config_path,
        r#"
[package.annotations]
allow = ["value", "code_generation.*"]
deny = ["value.internal", "value.policy_exceptions", "code_generation.internal.*"]
"#,
    )
    .expect("failed to write config");
    let (res, out_cfg) = run(Some(&config_path));
    assert!(
        res.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&res.stderr)
    );
    let cfg_yaml = read_resolved(out_cfg.path());
    assert_eq!(
        cfg_yaml["attribute_catalog"][0]["annotations"],
        serde_json::json!({
            "dependency_resolution": { "exclude": false },
            "value": { "unbounded_size": true },
            "code_generation": { "omit": false },
        })
    );

    // Denying built-in unfilterable dependency_resolution fails with a clear message.
    let bad_config_path = workspace.path().join("bad.weaver.toml");
    std::fs::write(
        &bad_config_path,
        r#"
[package.annotations]
deny = ["dependency_resolution.exclude"]
"#,
    )
    .expect("failed to write bad config");
    let (bad_res, _bad_out) = run(Some(&bad_config_path));
    assert!(
        !bad_res.status.success(),
        "expected failure when denying dependency_resolution"
    );
    let stderr = String::from_utf8_lossy(&bad_res.stderr);
    assert!(
        stderr.contains("unfilterable annotation key"),
        "unexpected stderr: {stderr}"
    );
}
