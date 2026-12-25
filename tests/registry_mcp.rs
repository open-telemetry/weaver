// SPDX-License-Identifier: Apache-2.0

//! Test the registry mcp command.

use std::process::Output;

use assert_cmd::Command;

/// A registry whose only entity has no identity attributes, so loading it for v2
/// produces an `EntityConvertedToAttributeGroup` warning.
const REGISTRY: &str = "crates/weaver_resolver/data/v2-entity-without-identity/local";
const WARNING: &str = "Entity `entity.legacy` has no identity attributes";

/// Starts `weaver registry mcp`, completes the MCP handshake and closes stdin,
/// which stops the server.
fn run_mcp(extra_args: &[&str]) -> Output {
    let handshake = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"0"}}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        "\n",
    );
    let mut cmd = Command::cargo_bin("weaver").expect("weaver binary not found");
    let output = cmd
        .arg("registry")
        .arg("mcp")
        .arg("-r")
        .arg(REGISTRY)
        .args(extra_args)
        .write_stdin(handshake)
        .timeout(std::time::Duration::from_secs(60))
        .output()
        .expect("failed to execute process");
    assert!(
        output.status.success(),
        "Process did not exit successfully. Stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

/// Checks that stdout only carries JSON-RPC messages.
fn assert_stdout_is_json_rpc(output: &Output) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.trim().is_empty(), "expected an initialize response");
    for line in stdout.lines() {
        let message: serde_json::Value = serde_json::from_str(line)
            .unwrap_or_else(|e| panic!("stdout line is not JSON ({e}): {line}"));
        assert_eq!(message["jsonrpc"], "2.0", "unexpected stdout line: {line}");
    }
}

/// This test doesn't count for the coverage report as it runs a separate process.
#[test]
fn test_mcp_reports_loading_warnings_on_stderr() {
    let output = run_mcp(&[]);

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(WARNING),
        "expected the loading warning on stderr, got: {stderr}"
    );
    assert_stdout_is_json_rpc(&output);
}

/// Stdout carries the MCP protocol, so `--diagnostic-stdout` must not send
/// diagnostics there.
#[test]
fn test_mcp_keeps_diagnostics_off_stdout() {
    let output = run_mcp(&["--diagnostic-stdout"]);

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(WARNING),
        "expected the loading warning on stderr, got: {stderr}"
    );
    assert_stdout_is_json_rpc(&output);
}
