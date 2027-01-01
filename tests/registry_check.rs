// SPDX-License-Identifier: Apache-2.0

//! Test the registry check command.

use assert_cmd::Command;

/// This test checks the CLI interface for the registry check command.
/// This test doesn't count for the coverage report as it runs a separate process.
#[test]
fn test_cli_interface() {
    // Test OTel official semantic convention registry.
    // This test requires internet access to fetch the registry.
    // This registry should always be valid!
    let mut cmd = Command::cargo_bin("weaver").unwrap();
    let output = cmd
        .arg("registry")
        .arg("check")
        .timeout(std::time::Duration::from_secs(60))
        .output()
        .expect("failed to execute process");

    assert!(output.status.success());

    // Test a local semantic convention registry.
    // There are policy violations in this registry.
    // This test should fail with a non-zero exit code and display the policy violations.
    let mut cmd = Command::cargo_bin("weaver").unwrap();
    let output = cmd
        .arg("--quiet")
        .arg("registry")
        .arg("check")
        .arg("-r")
        .arg("crates/weaver_codegen_test/semconv_registry/")
        .arg("--skip-policies=false")
        .arg("--diagnostic-format")
        .arg("json")
        .arg("--diagnostic-stdout")
        .timeout(std::time::Duration::from_secs(60))
        .output()
        .expect("failed to execute process");

    assert!(!output.status.success());

    // We should be able to parse the JSON output from stdout.
    let stdout = String::from_utf8(output.stdout).expect("Invalid UTF-8");
    let json_value: Vec<serde_json::Value> = serde_json::from_str(&stdout).expect("Invalid JSON");
    // We expect 31 policy violations.
    // - 2 legacy template examples format
    // - 3 missing stability on enum members
    // - 13 violations before resolution
    // - 3 violations for metrics after resolution
    // - 9 violations for http after resolution
    // - 1 deprecated string note
    assert_eq!(json_value.len(), 31);
}

#[test]
fn test_published_v2_registry_check() {
    let mut cmd = Command::cargo_bin("weaver").unwrap();
    let result = cmd
        .arg("registry")
        .arg("check")
        .arg("--v2")
        .arg("-r")
        .arg("tests/published_v2_registry/")
        .timeout(std::time::Duration::from_secs(60))
        .output()
        .expect("failed to execute process");

    assert!(
        result.status.success(),
        "expected success, stderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn test_local_archive_without_writable_home() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home-is-a-file");
    std::fs::write(&home, "").unwrap();
    let scratch = tmp.path().join("scratch");
    std::fs::create_dir(&scratch).unwrap();

    let output = Command::cargo_bin("weaver")
        .unwrap()
        .args(["registry", "check", "--skip-policies=true", "-r"])
        .arg("test_data/semantic-conventions-1.26.0.zip[model]")
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("TMPDIR", &scratch)
        .env("TMP", &scratch)
        .env("TEMP", &scratch)
        .timeout(std::time::Duration::from_secs(60))
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(std::fs::read_dir(&scratch).unwrap().count(), 0);
}
