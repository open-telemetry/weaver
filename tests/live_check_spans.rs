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
        4
    );

    let untyped = span(&report, "untyped checkout");
    assert!(untyped["live_check_result"]["match_info"]["signal"].is_null());
}

#[test]
fn a_span_type_that_is_not_in_the_registry_is_reported() {
    let report = run(None);
    let mystery = span(&report, "mystery");
    assert_eq!(ids(mystery), ["missing_span"]);
    assert_eq!(
        mystery["live_check_result"]["all_advice"][0]["signal_name"],
        "shop.mystery"
    );
    assert!(mystery["live_check_result"]["match_info"]["signal"].is_null());
    let statistics = statistics(&report);
    assert_eq!(statistics["seen_non_registry_spans"]["shop.mystery"], 1);
    assert!(statistics["seen_registry_spans"]["shop.mystery"].is_null());
}

#[test]
fn a_matcher_can_pick_a_refinement_of_the_span_type() {
    let report = run(Some("matchers.toml"));
    let express = span(&report, "express a");
    assert_eq!(
        express["live_check_result"]["match_info"]["signal"],
        "shop.checkout.express"
    );
    assert_eq!(ids(express), ["recommended_attribute_not_present"]);
}

/// The `(expected, actual)` of a span's `span_name_mismatch` findings.
fn name_mismatches(span: &Value) -> Vec<(&str, &str)> {
    span["live_check_result"]["all_advice"]
        .as_array()
        .expect("the span has findings")
        .iter()
        .filter(|finding| finding["id"] == "span_name_mismatch")
        .map(|finding| {
            (
                finding["context"]["expected"].as_str().expect("a string"),
                finding["context"]["actual"].as_str().expect("a string"),
            )
        })
        .collect()
}

#[test]
fn a_span_name_is_checked_against_the_name_templates() {
    let report = run(Some("matchers.toml"));
    for name in ["checkout payment", "express a", "cart 3"] {
        assert!(name_mismatches(span(&report, name)).is_empty(), "{name}");
    }
    assert_eq!(
        name_mismatches(span(&report, "checkout")),
        [("checkout confirm", "checkout")]
    );
    // The refinement's template replaces the base span's.
    assert_eq!(
        name_mismatches(span(&report, "express wrong")),
        [("express b", "express wrong")]
    );
}

#[test]
fn the_default_policies_check_the_status_of_every_span() {
    let report = run(None);
    assert_eq!(ids(span(&report, "status ok")), ["span_status_ok"]);
    let quiet = span(&report, "failed quietly");
    assert_eq!(ids(quiet), ["error_type_status_mismatch"]);
    assert_eq!(
        quiet["live_check_result"]["all_advice"][0]["context"]["status_code"],
        "unset"
    );
    assert!(ids(span(&report, "failed loudly")).is_empty());
    assert_eq!(
        ids(span(&report, "failed silently")),
        ["error_type_status_mismatch"]
    );
}
