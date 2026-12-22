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
fn test_package_annotation_allow_and_deny_layering() {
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
      value:
        unbounded_size: true
        internal: true
        policy_exceptions: ["a"]
      code_generation:
        omit: false
        policy_exceptions: ["b"]
      markdown:
        omit: true
"#,
    )
    .expect("failed to write defs");

    let run = |config_path: Option<&std::path::Path>, extra_args: &[&str]| {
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
            .args(extra_args)
            .timeout(std::time::Duration::from_secs(60))
            .output()
            .expect("failed to execute process");
        assert!(
            output.status.success(),
            "expected success, stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let content = std::fs::read_to_string(out.path().join("resolved.yaml"))
            .expect("failed to read resolved.yaml");
        serde_saphyr::from_str::<serde_json::Value>(&content).expect("invalid YAML")
    };

    // No config, no flags: strips all annotations.
    let default_stripped = run(None, &[]);
    assert!(default_stripped["attribute_catalog"][0]
        .get("annotations")
        .is_none());

    // No config, --deny-annotation alone: still strips all annotations.
    let cli_deny_only = run(None, &["--deny-annotation", "markdown"]);
    assert!(cli_deny_only["attribute_catalog"][0]
        .get("annotations")
        .is_none());

    // No config, repeatable --allow-annotation and --deny-annotation.
    let cli_allow_deny = run(
        None,
        &[
            "--allow-annotation",
            "value",
            "--allow-annotation",
            "code_generation",
            "--deny-annotation",
            "*.policy_exceptions",
            "--deny-annotation",
            "value.internal",
        ],
    );
    assert_eq!(
        cli_allow_deny["attribute_catalog"][0]["annotations"],
        serde_json::json!({
            "value": { "unbounded_size": true },
            "code_generation": { "omit": false },
        })
    );

    // Config allow/deny + CLI strict narrowing (cannot widen) and deny union.
    let config_path = workspace.path().join(".weaver.toml");
    std::fs::write(
        &config_path,
        r#"
[package.annotations]
allow = ["value", "code_generation"]
deny = ["value.internal"]
"#,
    )
    .expect("failed to write config");

    let from_config = run(Some(&config_path), &[]);
    assert_eq!(
        from_config["attribute_catalog"][0]["annotations"],
        serde_json::json!({
            "value": { "unbounded_size": true, "policy_exceptions": ["a"] },
            "code_generation": { "omit": false, "policy_exceptions": ["b"] },
        })
    );

    let narrowed = run(
        Some(&config_path),
        &[
            "--allow-annotation",
            "value.unbounded_size",
            "--allow-annotation",
            "markdown",
        ],
    );
    assert_eq!(
        narrowed["attribute_catalog"][0]["annotations"],
        serde_json::json!({ "value": { "unbounded_size": true } })
    );

    let deny_unioned = run(
        Some(&config_path),
        &["--deny-annotation", "*.policy_exceptions"],
    );
    assert_eq!(
        deny_unioned["attribute_catalog"][0]["annotations"],
        serde_json::json!({
            "value": { "unbounded_size": true },
            "code_generation": { "omit": false },
        })
    );

    // Explicit empty config allow cannot be widened by CLI '*'.
    let locked_config_path = workspace.path().join("locked.weaver.toml");
    std::fs::write(
        &locked_config_path,
        r#"
[package.annotations]
allow = []
"#,
    )
    .expect("failed to write locked config");
    let still_stripped = run(Some(&locked_config_path), &["--allow-annotation", "*"]);
    assert!(still_stripped["attribute_catalog"][0]
        .get("annotations")
        .is_none());
}
