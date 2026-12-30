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
fn test_package_stable_drops_unstable_items() {
    let output_dir = tempfile::tempdir().expect("failed to create tempdir");

    let mut cmd = Command::cargo_bin("weaver").unwrap();
    let result = cmd
        .arg("--quiet")
        .arg("registry")
        .arg("package")
        .arg("--v2")
        .arg("--stable")
        .arg("-r")
        .arg("tests/package/stable_registry/")
        .arg("-o")
        .arg(output_dir.path())
        .arg("--resolved-registry-uri")
        .arg("https://test/semconv/1.0.0/resolved.yaml")
        .timeout(std::time::Duration::from_secs(60))
        .output()
        .expect("failed to execute process");

    assert!(
        result.status.success(),
        "expected success, stderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );

    let resolved = std::fs::read_to_string(output_dir.path().join("resolved.yaml"))
        .expect("failed to read resolved.yaml");
    assert!(resolved.contains("test.stable.metric"), "{resolved}");
    assert!(resolved.contains("stable_member"), "{resolved}");
    assert!(!resolved.contains("test.dev"), "{resolved}");
    assert!(!resolved.contains("dev_member"), "{resolved}");
}

#[test]
fn test_package_stable_runs_policies_on_unfiltered_registry() {
    let output_dir = tempfile::tempdir().expect("failed to create tempdir");

    let mut cmd = Command::cargo_bin("weaver").unwrap();
    let result = cmd
        .arg("--quiet")
        .arg("registry")
        .arg("package")
        .arg("--v2")
        .arg("--stable")
        .arg("-r")
        .arg("tests/package/stable_registry/")
        .arg("-p")
        .arg("tests/package/stable_policies/")
        .arg("-o")
        .arg(output_dir.path())
        .arg("--resolved-registry-uri")
        .arg("https://test/semconv/1.0.0/resolved.yaml")
        .timeout(std::time::Duration::from_secs(60))
        .output()
        .expect("failed to execute process");

    assert!(!result.status.success());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("metric_development_attribute"), "{stderr}");
}
