// SPDX-License-Identifier: Apache-2.0

//! End-to-end CLI tests for the live-check span checks: resolution by span
//! type, and the checks that run on every span.
//!
//! The fixture registry is `tests/live_check_v2_spans/registry`. Each sample
//! in `samples.json` has its own span name, which the tests look it up by.

use assert_cmd::Command;
use serde_json::{Deserializer, Value};
use std::time::Duration;

const FIXTURE: &str = "tests/live_check_v2_spans";

/// Runs `--v2` live-check on the fixture samples and returns the JSON report
/// documents: one per sample, then the statistics.
fn run(config: Option<&str>) -> Vec<Value> {
    let mut command = Command::cargo_bin("weaver").expect("weaver binary not found");
    let _ = command
        .args(["registry", "live-check", "--v2"])
        .args(["-r", &format!("{FIXTURE}/registry")])
        .args(["--input-source", &format!("{FIXTURE}/samples.json")])
        .args(["--input-format", "json"])
        .args(["--format", "json"])
        .args(["--fail-on", "none"]);
    if let Some(config) = config {
        let _ = command.args(["--config", &format!("{FIXTURE}/{config}")]);
    }
    let out = command
        .timeout(Duration::from_secs(60))
        .output()
        .expect("failed to execute weaver binary");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Deserializer::from_slice(&out.stdout)
        .into_iter::<Value>()
        .collect::<Result<_, _>>()
        .expect("the report parses")
}

/// The span sample with this name.
fn span<'a>(report: &'a [Value], name: &str) -> &'a Value {
    report
        .iter()
        .filter_map(|document| document.get("span"))
        .find(|span| span["name"] == name)
        .unwrap_or_else(|| panic!("no span `{name}` in the report"))
}

/// The ids of a span's own findings.
fn ids(span: &Value) -> Vec<&str> {
    span["live_check_result"]["all_advice"]
        .as_array()
        .expect("the span has findings")
        .iter()
        .filter_map(|finding| finding["id"].as_str())
        .collect()
}

/// The statistics, which follow the samples.
fn statistics(report: &[Value]) -> &Value {
    report.last().expect("something was printed")
}

#[test]
fn a_typed_span_is_checked_against_its_definition_without_a_matcher() {
    let report = run(None);
    let typed = span(&report, "checkout payment");
    assert_eq!(
        typed["live_check_result"]["match_info"]["signal"],
        "shop.checkout"
    );
    assert!(ids(typed).is_empty(), "{typed}");
    assert_eq!(
        statistics(&report)["seen_registry_spans"]["shop.checkout"],
        1
    );

    let untyped = span(&report, "untyped checkout");
    assert!(untyped["live_check_result"]["match_info"]["signal"].is_null());
}

#[test]
fn a_span_type_that_is_not_in_the_registry_is_reported() {
    let report = run(None);
    let mystery = span(&report, "mystery");
    assert_eq!(ids(mystery), ["missing_span"]);
    assert!(mystery["live_check_result"]["match_info"]["signal"].is_null());
}
