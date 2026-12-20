// SPDX-License-Identifier: Apache-2.0

//! End-to-end CLI tests for `weaver registry live-check`.
//!
//! Drives the compiled `weaver` binary against the bundled live-check model
//! registry and the `attributes.txt` fixture (which deliberately contains
//! findings at multiple severity levels), and asserts that the process exit
//! code respects the `--fail-on` threshold.

use assert_cmd::Command;
use serde_json::{Deserializer, Value};
use std::process::Output;
use std::time::Duration;
use weaver_test_support::reserve_test_port;

const REGISTRY: &str = "crates/weaver_live_check/model";
const INPUT: &str = "crates/weaver_live_check/data/attributes.txt";
const V1_REGISTRY: &str = "crates/weaver_live_check/data/model/metrics";
/// Self-contained v2 registry for the `--v2` matcher tests. It has no
/// dependencies, so upstream semantic conventions cannot break these tests.
const V2_REGISTRY: &str = "tests/live_check_v2";

fn run_live_check(extra_args: &[&str]) -> Output {
    run_live_check_on(REGISTRY, extra_args)
}

fn run_live_check_on(registry: &str, extra_args: &[&str]) -> Output {
    run_live_check_with(registry, INPUT, "text", extra_args)
}

fn run_live_check_with(
    registry: &str,
    input: &str,
    input_format: &str,
    extra_args: &[&str],
) -> Output {
    let mut cmd = Command::cargo_bin("weaver").expect("weaver binary not found");
    cmd.arg("registry")
        .arg("live-check")
        .arg("-r")
        .arg(registry)
        .arg("--input-source")
        .arg(input)
        .arg("--input-format")
        .arg(input_format)
        .arg("--output")
        .arg("none")
        .args(extra_args)
        .timeout(Duration::from_secs(60))
        .output()
        .expect("failed to execute weaver binary")
}

fn exit_code(out: &Output) -> i32 {
    out.status.code().expect("process terminated by signal")
}

/// Default `--fail-on` is `violation`.
#[test]
fn fail_on_default_is_violation() {
    let out = run_live_check(&[]);
    assert_eq!(
        exit_code(&out),
        1,
        "default (violation) must fail when input contains a violation"
    );
}

/// `--fail-on=violation` exits 1 when at least one violation is recorded.
#[test]
fn fail_on_violation_exits_one() {
    let out = run_live_check(&["--fail-on", "violation"]);
    assert_eq!(exit_code(&out), 1);
}

/// Lower thresholds still exit 1 for input that contains a violation, because
/// the gate matches at-or-above the chosen severity.
#[test]
fn fail_on_improvement_exits_one_for_violation_input() {
    let out = run_live_check(&["--fail-on", "improvement"]);
    assert_eq!(exit_code(&out), 1);
}

#[test]
fn fail_on_information_exits_one_for_violation_input() {
    let out = run_live_check(&["--fail-on", "information"]);
    assert_eq!(exit_code(&out), 1);
}

/// `--fail-on=none` disables the severity gate entirely.
#[test]
fn fail_on_none_exits_zero() {
    let out = run_live_check(&["--fail-on", "none"]);
    assert_eq!(
        exit_code(&out),
        0,
        "--fail-on=none must never produce a non-zero exit from findings"
    );
}

/// Unknown values are rejected by clap before any work is done.
#[test]
fn fail_on_invalid_value_is_rejected() {
    let out = run_live_check(&["--fail-on", "bogus"]);
    assert_ne!(exit_code(&out), 0);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("invalid fail-on level") || stderr.contains("invalid value 'bogus'"),
        "expected a clap parse error, got stderr: {stderr}"
    );
}

#[test]
fn no_stats_with_default_threshold_exits_one() {
    let out = run_live_check(&["--no-stats"]);
    assert_eq!(exit_code(&out), 1);
}

#[test]
fn no_stats_with_violation_threshold_exits_one() {
    let out = run_live_check(&["--no-stats", "--fail-on", "violation"]);
    assert_eq!(exit_code(&out), 1);
}

#[test]
fn no_stats_with_none_threshold_exits_zero() {
    let out = run_live_check(&["--no-stats", "--fail-on", "none"]);
    assert_eq!(exit_code(&out), 0);
}

/// Advice policies and data can be loaded from a virtual directory archive (`.zip` with `[sub_folder]`).
#[test]
fn live_check_archive_advice_policies_and_data() {
    use std::fs::File;
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    let temp_dir = tempfile::tempdir().expect("Failed to create temp dir");
    let archive_path = temp_dir.path().join("bundle.zip");

    let rego_content = r#"
        package live_check_advice

        import rego.v1

        make_advice(advice_type, advice_level, advice_context, message) := {
            "type": "advice",
            "advice_type": advice_type,
            "advice_level": advice_level,
            "advice_context": advice_context,
            "message": message,
        }

        deny contains make_advice(advice_type, advice_level, advice_context, message) if {
            input.sample.attribute
            input.sample.attribute.name == "task.id"
            data.settings.enabled == true
            advice_type := "custom_archive_violation"
            advice_level := "violation"
            advice_context := {"attribute_key": input.sample.attribute.name}
            message := "Custom violation triggered from archive policy and data"
        }
    "#;

    let json_content = r#"
        {
            "enabled": true
        }
    "#;

    let zip_file = File::create(&archive_path).expect("Failed to create archive file");
    let mut zip = ZipWriter::new(zip_file);
    let options = SimpleFileOptions::default();

    // VirtualDirectory unpack logic automatically strips the single top-level root folder
    // ("bundle/"), so subfolder selectors "[policies]" and "[data]" match directly.
    zip.start_file("bundle/policies/custom.rego", options)
        .expect("Failed to add rego to zip");
    zip.write_all(rego_content.as_bytes())
        .expect("Failed to write rego");

    zip.start_file("bundle/data/settings.json", options)
        .expect("Failed to add json to zip");
    zip.write_all(json_content.as_bytes())
        .expect("Failed to write json");

    let _ = zip.finish().expect("Failed to finish zip archive");

    let archive_str = archive_path.to_str().expect("valid utf8 path");
    let policies_arg = format!("{}[policies]", archive_str);
    let data_arg = format!("{}[data]", archive_str);

    let out = run_live_check(&[
        "--advice-policies",
        &policies_arg,
        "--advice-data",
        &data_arg,
        "--fail-on",
        "violation",
    ]);

    assert_eq!(
        exit_code(&out),
        1,
        "custom advice finding from archive should trigger violation failure"
    );
}

/// Writes a policy to `dir` that gives every attribute an `advice_type` finding.
fn write_advice_policy(dir: &std::path::Path, advice_type: &str) {
    let rego = format!(
        r#"
        package live_check_advice

        import rego.v1

        deny contains {{
            "type": "advice",
            "advice_type": "{advice_type}",
            "advice_level": "information",
            "advice_context": {{}},
            "message": "{advice_type}",
        }} if {{
            input.sample.attribute
        }}
    "#
    );
    std::fs::write(dir.join("custom.rego"), rego).expect("write policy");
}

/// Runs live-check on one attribute without a namespace and returns the JSON report.
fn run_with_advice_policies(advice_policies: &[&str]) -> Output {
    let dir = tempfile::tempdir().expect("temp dir");
    let input = dir.path().join("attributes.txt");
    std::fs::write(&input, "nonamespace\n").expect("write input");
    Command::cargo_bin("weaver")
        .expect("weaver binary not found")
        .args(["registry", "live-check", "-r", REGISTRY])
        .args(["--input-source", input.to_str().expect("utf-8 path")])
        .args(["--input-format", "text", "--format", "json"])
        .args(["--fail-on", "none"])
        .args(
            advice_policies
                .iter()
                .flat_map(|policies| ["--advice-policies", policies]),
        )
        .timeout(Duration::from_secs(60))
        .output()
        .expect("failed to execute weaver binary")
}

#[test]
fn advice_policies_can_be_passed_more_than_once() {
    let first = tempfile::tempdir().expect("temp dir");
    let second = tempfile::tempdir().expect("temp dir");
    write_advice_policy(first.path(), "first_custom");
    write_advice_policy(second.path(), "second_custom");

    let out = run_with_advice_policies(&[
        first.path().to_str().expect("utf-8 path"),
        second.path().to_str().expect("utf-8 path"),
    ]);

    assert_eq!(exit_code(&out), 0);
    let report = String::from_utf8_lossy(&out.stdout);
    assert!(report.contains("first_custom"), "{report}");
    assert!(report.contains("second_custom"), "{report}");
    assert!(!report.contains("missing_namespace"), "{report}");
}

#[test]
fn builtin_advice_policies_can_be_kept_with_custom_ones() {
    let custom = tempfile::tempdir().expect("temp dir");
    write_advice_policy(custom.path(), "first_custom");

    let out = run_with_advice_policies(&[
        "builtin://otel.rego",
        custom.path().to_str().expect("utf-8 path"),
    ]);

    assert_eq!(exit_code(&out), 0);
    let report = String::from_utf8_lossy(&out.stdout);
    assert!(report.contains("first_custom"), "{report}");
    assert!(report.contains("missing_namespace"), "{report}");
}

#[test]
fn unknown_builtin_advice_policies_fail_at_startup() {
    let out = run_with_advice_policies(&["builtin://unknown.rego"]);

    assert_ne!(exit_code(&out), 0);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("Unknown built-in advice policies"),
        "{stderr}"
    );
}

/// Writes a `.weaver.toml` holding one matcher and runs live-check against it.
fn run_with_matcher(matcher: &str) -> (Output, tempfile::TempDir) {
    run_with_matcher_on(V2_REGISTRY, &["--v2"], matcher)
}

fn run_with_matcher_on(
    registry: &str,
    extra_args: &[&str],
    matcher: &str,
) -> (Output, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("temp dir");
    let config = dir.path().join(".weaver.toml");
    std::fs::write(&config, format!("[[\"live-check\".matchers]]\n{matcher}\n"))
        .expect("write config");
    let mut args = vec!["--config", config.to_str().expect("utf-8 path")];
    args.extend_from_slice(extra_args);
    let out = run_live_check_on(registry, &args);
    (out, dir)
}

fn combined(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// A `when` that does not compile stops the run, naming the matcher.
#[test]
fn a_matcher_that_does_not_compile_fails_startup() {
    let (out, _dir) = run_with_matcher(
        r#"id = "myapp.broken"
sample_type = "span"
when = 'attributes['"#,
    );
    assert_ne!(exit_code(&out), 0);
    let output = combined(&out);
    assert!(output.contains("myapp.broken"), "got: {output}");
}

/// A `when` that compiles but would fail on a sample, such as one that reads
/// a variable its sample type does not have, or has a pattern that is not a
/// valid regex, is not a startup error. It is reported per sample.
#[test]
fn a_matcher_that_would_fail_on_a_sample_does_not_fail_startup() {
    for when in [r#"unit == "s""#, r#"name.matches("^(?<=cart)payment$")"#] {
        let (out, _dir) = run_with_matcher_on(
            V2_REGISTRY,
            &["--v2", "--fail-on", "none"],
            &format!(
                r#"id = "myapp.checkout"
sample_type = "span"
when = '{when}'"#
            ),
        );
        assert_eq!(exit_code(&out), 0, "{when}: {}", combined(&out));
    }
}

/// A matcher that compiles and resolves lets the run finish.
#[test]
fn a_valid_matcher_does_not_change_the_run() {
    let (out, _dir) = run_with_matcher_on(
        V2_REGISTRY,
        &["--v2", "--fail-on", "none"],
        r#"id = "myapp.checkout"
sample_type = "span"
when = '"myapp.checkout.id" in attributes'"#,
    );
    assert_eq!(exit_code(&out), 0, "got: {}", combined(&out));
}

/// A `signal` that is not in the registry stops the run.
#[test]
fn a_matcher_naming_an_unknown_signal_fails_startup() {
    let (out, _dir) = run_with_matcher(
        r#"id = "myapp.checkout"
sample_type = "span"
signal = "myapp.absent""#,
    );
    assert_ne!(exit_code(&out), 0);
    let output = combined(&out);
    assert!(
        output.contains("myapp.absent") && output.contains("span or span refinement"),
        "got: {output}"
    );
}

/// Matchers need a v2 registry. Without matchers, v1 behavior is unchanged.
#[test]
fn a_matcher_against_a_v1_registry_fails_startup() {
    let (out, _dir) = run_with_matcher_on(
        V1_REGISTRY,
        &[],
        r#"id = "myapp.checkout"
sample_type = "span""#,
    );
    assert_ne!(exit_code(&out), 0);
    let output = combined(&out);
    assert!(output.contains("v2 registry"), "got: {output}");
}

#[test]
fn a_v1_registry_without_matchers_still_runs() {
    let out = run_live_check_on(V1_REGISTRY, &["--fail-on", "none"]);
    assert_eq!(exit_code(&out), 0, "got: {}", combined(&out));
}

/// Four attributes and a metric. `COVERAGE_INPUT` holds `http.request.method`
/// and `url.path`.
const COVERAGE_REGISTRY: &str = "tests/live_check_coverage";
const COVERAGE_INPUT: &str = "crates/weaver_live_check/data/coverage_attributes.txt";

/// Writes a `.weaver.toml` holding the `coverage` section and runs live-check
/// against it.
fn run_with_coverage(coverage: &str, extra_args: &[&str]) -> (Output, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("temp dir");
    let config = dir.path().join(".weaver.toml");
    std::fs::write(&config, format!("[\"live-check\".coverage]\n{coverage}\n"))
        .expect("write config");
    let mut args = vec![
        "--v2",
        "--search-all-attributes",
        "--config",
        config.to_str().expect("utf-8 path"),
    ];
    args.extend_from_slice(extra_args);
    (
        run_live_check_with(COVERAGE_REGISTRY, COVERAGE_INPUT, "text", &args),
        dir,
    )
}

#[test]
fn coverage_below_the_threshold_fails_and_lists_the_unseen_names() {
    let (out, _dir) = run_with_coverage("", &["--fail-on-coverage-below", "0.5"]);
    assert_eq!(exit_code(&out), 1);
    let output = combined(&out);
    assert!(
        output.contains("0.400 is below 0.5") && output.contains("http.server.duration"),
        "got: {output}"
    );
}

#[test]
fn coverage_at_the_threshold_passes() {
    let (out, _dir) = run_with_coverage("", &["--fail-on-coverage-below", "0.4"]);
    assert_eq!(exit_code(&out), 0, "got: {}", combined(&out));
}

#[test]
fn the_coverage_scope_sets_what_the_threshold_counts() {
    let (out, _dir) = run_with_coverage(
        r#"include = ["http.*", "url.*"]
exclude = ["http.response.*", "http.server.*"]
fail_below = 1.0"#,
        &[],
    );
    assert_eq!(exit_code(&out), 0, "got: {}", combined(&out));
}

#[test]
fn the_coverage_flag_overrides_the_config_threshold() {
    let (out, _dir) = run_with_coverage("fail_below = 1.0", &["--fail-on-coverage-below", "0.1"]);
    assert_eq!(exit_code(&out), 0, "got: {}", combined(&out));
}

/// `V2_REGISTRY` declares one attribute and the span `myapp.checkout`.
/// `SPAN_INPUT` holds one span carrying that attribute.
fn run_span_coverage(config: &str) -> (Output, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join(".weaver.toml");
    std::fs::write(&path, config).expect("write config");
    let args = [
        "--v2",
        "--fail-on",
        "none",
        "--fail-on-coverage-below",
        "1.0",
        "--config",
        path.to_str().expect("utf-8 path"),
    ];
    (
        run_live_check_with(V2_REGISTRY, SPAN_INPUT, "json", &args),
        dir,
    )
}

#[test]
fn a_span_that_no_matcher_names_is_not_covered() {
    let (out, _dir) = run_span_coverage("");
    assert_eq!(exit_code(&out), 1);
    let output = combined(&out);
    assert!(output.contains("Not seen: myapp.checkout"), "got: {output}");
}

#[test]
fn a_matched_span_is_covered() {
    let (out, _dir) = run_span_coverage(
        r#"[["live-check".matchers]]
id = "myapp.checkout"
sample_type = "span"
signal = "myapp.checkout""#,
    );
    assert_eq!(exit_code(&out), 0, "got: {}", combined(&out));
}

#[test]
fn a_coverage_threshold_without_statistics_fails_startup() {
    let (out, _dir) = run_with_coverage("fail_below = 0.5", &["--no-stats"]);
    assert_ne!(exit_code(&out), 0);
    let output = combined(&out);
    assert!(output.contains("needs statistics"), "got: {output}");
}

#[test]
fn coverage_settings_against_a_v1_registry_fail_startup() {
    let out = run_live_check_on(V1_REGISTRY, &["--fail-on-coverage-below", "0.5"]);
    assert_ne!(exit_code(&out), 0);
    let output = combined(&out);
    assert!(output.contains("v2 registry"), "got: {output}");
}

/// One span sample, for the matcher tests.
const SPAN_INPUT: &str = "crates/weaver_live_check/data/matcher_span.json";
/// Two spans, only one of which carries `myapp.checkout.id`.
const MIXED_SPAN_INPUT: &str = "crates/weaver_live_check/data/matcher_spans_mixed.json";

fn run_with_matcher_on_spans(matcher: &str) -> (Output, tempfile::TempDir) {
    run_with_matcher_on_input(matcher, SPAN_INPUT)
}

fn run_with_matcher_on_input(matcher: &str, input: &str) -> (Output, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("temp dir");
    let config = dir.path().join(".weaver.toml");
    std::fs::write(&config, format!("[[\"live-check\".matchers]]\n{matcher}\n"))
        .expect("write config");
    let mut cmd = Command::cargo_bin("weaver").expect("weaver binary not found");
    let out = cmd
        .arg("registry")
        .arg("live-check")
        .args(["-r", V2_REGISTRY, "--v2"])
        .args(["--input-source", input])
        .args(["--input-format", "json"])
        .args(["--format", "json"])
        .args(["--fail-on", "none"])
        .args(["--config", config.to_str().expect("utf-8 path")])
        .timeout(Duration::from_secs(60))
        .output()
        .expect("failed to execute weaver binary");
    (out, dir)
}

/// A span that no matcher claims is reported, which shows a gap in the matchers.
#[test]
fn a_span_that_matches_no_matcher_says_nothing_applied() {
    let (out, _dir) = run_with_matcher_on_spans(
        r#"id = "myapp.never"
sample_type = "span"
when = 'name == "no-such-span"'"#,
    );
    let output = combined(&out);
    assert!(output.contains("\"unmatched\": true"), "got: {output}");
}

/// Without matchers, the report is unchanged.
#[test]
fn no_matchers_reports_no_match_problem() {
    let out = Command::cargo_bin("weaver")
        .expect("weaver binary not found")
        .arg("registry")
        .arg("live-check")
        .args(["-r", V2_REGISTRY, "--v2"])
        .args(["--input-source", SPAN_INPUT])
        .args(["--input-format", "json"])
        .args(["--format", "json"])
        .args(["--fail-on", "none"])
        .timeout(Duration::from_secs(60))
        .output()
        .expect("failed to execute weaver binary");
    let output = combined(&out);
    assert!(!output.contains("\"unmatched\": true"), "got: {output}");
}

/// A matcher that applies to no sample is reported, so unused config is visible.
#[test]
fn a_matcher_that_applies_to_nothing_warns() {
    let (out, _dir) = run_with_matcher_on_spans(
        r#"id = "myapp.never"
sample_type = "span"
when = 'name == "no-such-span"'"#,
    );
    let output = combined(&out);
    assert!(
        output.contains("Matcher `myapp.never` applied to no samples."),
        "got: {output}"
    );
}

#[test]
fn the_statistics_count_what_each_matcher_matched() {
    let (out, _dir) = run_with_matcher_on_spans(
        r#"id = "myapp.checkout"
sample_type = "span"
when = '"myapp.checkout.id" in attributes'"#,
    );
    let output = combined(&out);
    assert!(!output.contains("applied to no samples"), "got: {output}");
    let statistics = statistics(&out);
    let matchers = &statistics["matchers"];
    assert_eq!(matchers[0]["id"], "myapp.checkout", "got: {output}");
    assert_eq!(matchers[0]["matched"], 1, "got: {output}");
    assert_eq!(matchers[0]["errors"], 0, "got: {output}");
}

/// A `when` that errors is reported once per matcher, with a count.
#[test]
fn a_when_that_errors_at_runtime_warns_once_with_a_count() {
    let (out, _dir) = run_with_matcher_on_spans(
        r#"id = "myapp.errors"
sample_type = "span"
when = 'instrumentation_scope.name == "nope"'"#,
    );
    let output = combined(&out);
    assert!(
        output.contains("myapp.errors") && output.contains("errored on 1 sample"),
        "got: {output}"
    );
    // The matcher errored, so it matched nothing and the span is unmatched.
    assert!(output.contains("\"unmatched\": true"), "got: {output}");
}

/// In CEL, an absent key is an error, not `false`. A `when` that indexes an
/// optional attribute matches some samples and errors on others.
#[test]
fn a_matcher_that_both_matches_and_errors_reports_only_the_error_count() {
    let (out, _dir) = run_with_matcher_on_input(
        r#"id = "myapp.optional"
sample_type = "span"
when = 'attributes["myapp.checkout.id"] == "abc"'"#,
        MIXED_SPAN_INPUT,
    );
    let output = combined(&out);
    assert!(
        output.contains("Matcher `myapp.optional` errored on 1 sample(s)."),
        "got: {output}"
    );
    assert!(
        !output.contains("matched none"),
        "the report says it matched one: {output}"
    );
    assert!(!output.contains("applied to no samples"), "got: {output}");
}

/// Renders the ansi template, which `run_live_check_on` mutes, and removes the
/// color escapes so a label can be matched.
fn run_ansi(extra_args: &[&str]) -> String {
    let mut cmd = Command::cargo_bin("weaver").expect("weaver binary not found");
    let out = cmd
        .arg("registry")
        .arg("live-check")
        .args(["-r", V1_REGISTRY])
        .args(["--input-source", INPUT, "--input-format", "text"])
        .args(["--format", "ansi", "--fail-on", "none"])
        .args(extra_args)
        .timeout(Duration::from_secs(60))
        .output()
        .expect("failed to execute weaver binary");
    strip_ansi(&combined(&out))
}

/// The text with the color escapes removed.
fn strip_ansi(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(character) = chars.next() {
        if character == '\u{1b}' {
            for escaped in chars.by_ref() {
                if escaped == 'm' {
                    break;
                }
            }
        } else {
            plain.push(character);
        }
    }
    plain
}

/// The ansi output labels a finding with its level by default.
#[test]
fn the_ansi_output_labels_a_finding_with_its_level() {
    let output = run_ansi(&[]);
    assert!(output.contains("[violation]"), "got: {output}");
    assert!(!output.contains("[missing_attribute]"), "got: {output}");
}

/// `--param show_finding_id=true` labels it with the finding id instead.
#[test]
fn a_param_switches_the_ansi_label_to_the_finding_id() {
    let output = run_ansi(&["-D", "show_finding_id=true"]);
    assert!(output.contains("[missing_attribute]"), "got: {output}");
    assert!(!output.contains("[violation]"), "got: {output}");
}

/// Runs live-check on an OTLP listener with `--emit-otlp-logs`. Endpoint
/// variables from the caller's environment are cleared, then `envs` are set.
/// A run that starts stops after one second without exports.
fn run_emitting_live_check(
    grpc_port: u16,
    admin_port: u16,
    extra_args: &[&str],
    envs: &[(&str, &str)],
) -> Output {
    let mut cmd = Command::cargo_bin("weaver").expect("weaver binary not found");
    cmd.args([
        "registry",
        "live-check",
        "-r",
        REGISTRY,
        "--input-source",
        "otlp",
    ])
    .args(["--otlp-grpc-port", &grpc_port.to_string()])
    .args(["--otlp-http-port", "0"])
    .args(["--admin-port", &admin_port.to_string()])
    .args([
        "--inactivity-timeout",
        "1",
        "--output",
        "none",
        "--fail-on",
        "none",
    ])
    .arg("--emit-otlp-logs")
    .args(extra_args)
    .env_remove("OTEL_EXPORTER_OTLP_LOGS_ENDPOINT")
    .env_remove("OTEL_EXPORTER_OTLP_ENDPOINT")
    .envs(envs.iter().copied())
    .timeout(Duration::from_secs(60))
    .output()
    .expect("failed to execute weaver binary")
}

#[test]
fn emitting_findings_to_the_own_listener_fails_startup() {
    let port = reserve_test_port();
    let endpoint = format!("http://localhost:{port}");
    let out = run_emitting_live_check(
        port,
        reserve_test_port(),
        &["--otlp-logs-endpoint", &endpoint],
        &[],
    );
    assert_ne!(exit_code(&out), 0);
    assert!(
        combined(&out).contains("own OTLP listener"),
        "{}",
        combined(&out)
    );
}

/// The admin port serves the full router, so it accepts OTLP too.
#[test]
fn emitting_findings_to_the_admin_port_fails_startup() {
    let admin_port = reserve_test_port();
    let endpoint = format!("http://localhost:{admin_port}");
    let out = run_emitting_live_check(
        reserve_test_port(),
        admin_port,
        &["--otlp-logs-endpoint", &endpoint],
        &[],
    );
    assert_ne!(exit_code(&out), 0);
    assert!(
        combined(&out).contains(&format!("own OTLP listener on 127.0.0.1:{admin_port}")),
        "{}",
        combined(&out)
    );
}

#[test]
fn the_loop_check_sees_the_endpoint_variable() {
    let port = reserve_test_port();
    let endpoint = format!("http://127.0.0.1:{port}");
    let out = run_emitting_live_check(
        port,
        reserve_test_port(),
        &[],
        &[("OTEL_EXPORTER_OTLP_ENDPOINT", &endpoint)],
    );
    assert_ne!(exit_code(&out), 0);
    assert!(
        combined(&out).contains("own OTLP listener"),
        "{}",
        combined(&out)
    );
}

#[test]
fn the_logs_endpoint_variable_is_used_and_logged() {
    let port = reserve_test_port();
    let endpoint = format!("http://127.0.0.1:{}", reserve_test_port());
    let out = run_emitting_live_check(
        port,
        reserve_test_port(),
        &[],
        &[
            ("OTEL_EXPORTER_OTLP_LOGS_ENDPOINT", &endpoint),
            // The signal variable wins, so this loop is never reached.
            (
                "OTEL_EXPORTER_OTLP_ENDPOINT",
                &format!("http://127.0.0.1:{port}"),
            ),
        ],
    );
    assert_eq!(exit_code(&out), 0, "{}", combined(&out));
    assert!(
        combined(&out).contains(&format!("Emitting findings as OTLP logs to {endpoint}")),
        "{}",
        combined(&out)
    );
}

/// A registry with two refinements each of the metric, event and span of its
/// dependency, with matchers and samples to check against them.
const REFINEMENTS: &str = "tests/live_check_v2_refinement";

/// Matchers that pick the `lenient` refinement of each signal.
const REFINEMENT_MATCHERS: &str = "matchers.toml";

/// A matcher that names the base span.
const BASE_SPAN_MATCHER: &str = "base_span_matcher.toml";

/// The statistics of a streamed JSON report, which follow a document per
/// sample.
fn statistics(out: &Output) -> Value {
    Deserializer::from_slice(&out.stdout)
        .into_iter::<Value>()
        .last()
        .expect("something was printed")
        .expect("the statistics parse")
}

/// Runs `--v2` live-check on a registry under the refinements fixtures, with
/// an optional config.
fn live_check_fixture(
    registry: &str,
    config: Option<&str>,
    input: &str,
    extra_args: &[&str],
) -> Output {
    let mut command = Command::cargo_bin("weaver").expect("weaver binary not found");
    let _ = command
        .args(["registry", "live-check", "--v2"])
        .args(["-r", &format!("{REFINEMENTS}/{registry}")])
        .args(["--input-source", &format!("{REFINEMENTS}/{input}")])
        .args(["--input-format", "json"]);
    if let Some(config) = config {
        let _ = command.args(["--config", &format!("{REFINEMENTS}/{config}")]);
    }
    command
        .args(extra_args)
        .timeout(Duration::from_secs(60))
        .output()
        .expect("failed to execute weaver binary")
}

/// Runs live-check on the refinements registry.
fn refinement_live_check(config: &str, input: &str, extra_args: &[&str]) -> Output {
    live_check_fixture("registry", Some(config), input, extra_args)
}

/// Runs live-check on the refinements registry with ansi output labelled by
/// finding id, with the colors removed.
fn run_refinement_check(config: &str, input: &str, extra_args: &[&str]) -> (i32, String) {
    let mut args = vec!["--format", "ansi", "-D", "show_finding_id=true"];
    args.extend_from_slice(extra_args);
    let out = refinement_live_check(config, input, &args);
    (exit_code(&out), strip_ansi(&combined(&out)))
}

#[test]
fn a_matcher_can_name_a_refinement() {
    let (code, output) = run_refinement_check(REFINEMENT_MATCHERS, "samples.json", &[]);
    assert_eq!(code, 0, "got: {output}");
    assert_eq!(
        output
            .matches("[conditionally_required_attribute_not_present] Conditionally required attribute 'myapp.host'")
            .count(),
        3,
        "got: {output}"
    );
    assert!(
        !output.contains("[required_attribute_not_present]"),
        "got: {output}"
    );
    for (matcher, refinement) in [
        ("lenient.metric", "lenient.request.duration"),
        ("lenient.event", "lenient.request.failed"),
        ("lenient.span", "lenient.request"),
    ] {
        assert!(
            output.contains(&format!("{matcher} -> signal: {refinement}\n")),
            "{refinement}, got: {output}"
        );
    }
}

#[test]
fn a_refined_signal_is_checked_against_its_base_by_default() {
    let (code, output) = run_refinement_check(BASE_SPAN_MATCHER, "samples.json", &[]);
    assert_eq!(code, 1, "got: {output}");
    assert_eq!(
        output
            .matches("[required_attribute_not_present] Required attribute 'myapp.host'")
            .count(),
        3,
        "got: {output}"
    );
}

/// Runs live-check on samples that carry `myapp.host`, with a policy that
/// reports whether it received the base or the `lenient` definitions.
fn run_refinement_policy(config: &str) -> String {
    let policy = format!("{REFINEMENTS}/policies");
    let (_, output) = run_refinement_check(
        config,
        "samples_with_host.json",
        &["--advice-policies", &policy],
    );
    output
}

#[test]
fn advice_policies_receive_the_refinement_a_matcher_names() {
    let output = run_refinement_policy(REFINEMENT_MATCHERS);
    for signal in [
        "myapp.request.duration",
        "myapp.request.failed",
        "myapp.request",
    ] {
        assert!(
            output.contains(&format!("[refined_group] {signal}\n")),
            "{signal}, got: {output}"
        );
    }
    assert_eq!(
        output.matches("[refined_attribute] Refined host.").count(),
        3,
        "got: {output}"
    );
    assert!(!output.contains("[base_"), "got: {output}");
}

#[test]
fn advice_policies_receive_the_base_signal_by_default() {
    let output = run_refinement_policy(BASE_SPAN_MATCHER);
    for signal in [
        "myapp.request.duration",
        "myapp.request.failed",
        "myapp.request",
    ] {
        assert!(
            output.contains(&format!("[base_group] {signal}\n")),
            "{signal}, got: {output}"
        );
    }
    assert_eq!(
        output.matches("[base_attribute] The host.").count(),
        3,
        "got: {output}"
    );
    assert!(!output.contains("[refined_"), "got: {output}");
}

/// The statistics of a JSON report on the refinements registry.
fn refinement_statistics(config: &str, input: &str) -> Value {
    statistics(&refinement_live_check(config, input, &["--format", "json"]))
}

#[test]
fn coverage_counts_refinements_and_their_base() {
    let statistics = refinement_statistics(REFINEMENT_MATCHERS, "samples.json");
    for (kind, base, matched, other) in [
        (
            "seen_registry_metrics",
            "myapp.request.duration",
            "lenient.request.duration",
            "other.request.duration",
        ),
        (
            "seen_registry_events",
            "myapp.request.failed",
            "lenient.request.failed",
            "other.request.failed",
        ),
        (
            "seen_registry_spans",
            "myapp.request",
            "lenient.request",
            "other.request",
        ),
    ] {
        let seen = &statistics[kind];
        assert_eq!(seen[base], 1, "{kind}: {seen}");
        assert_eq!(seen[matched], 1, "{kind}: {seen}");
        assert_eq!(seen[other], 0, "{kind}: {seen}");
    }
}

#[test]
fn refinements_are_unseen_by_default() {
    let statistics = refinement_statistics(BASE_SPAN_MATCHER, "samples.json");
    assert_eq!(
        statistics["seen_registry_metrics"]["myapp.request.duration"],
        1
    );
    for (kind, refinement) in [
        ("seen_registry_metrics", "lenient.request.duration"),
        ("seen_registry_events", "lenient.request.failed"),
        ("seen_registry_spans", "lenient.request"),
    ] {
        assert_eq!(statistics[kind][refinement], 0, "{kind}: {statistics}");
    }
}

#[test]
fn an_unmatched_sample_named_like_a_refinement_is_not_registry_coverage() {
    let statistics =
        refinement_statistics(BASE_SPAN_MATCHER, "samples_named_like_refinements.json");
    for (kind, non_registry, refinement) in [
        (
            "seen_registry_metrics",
            "seen_non_registry_metrics",
            "lenient.request.duration",
        ),
        (
            "seen_registry_events",
            "seen_non_registry_events",
            "lenient.request.failed",
        ),
    ] {
        assert_eq!(statistics[kind][refinement], 0, "{kind}: {statistics}");
        assert_eq!(
            statistics[non_registry][refinement], 1,
            "{non_registry}: {statistics}"
        );
    }
}

/// The prefix is optional in the resolver.
#[test]
fn a_matcher_can_name_a_refinement_with_its_kind_prefix() {
    let (code, output) = run_refinement_check("prefixed_matchers.toml", "samples.json", &[]);
    assert_eq!(code, 0, "got: {output}");
    for (matcher, refinement) in [
        ("prefixed.metric", "lenient.request.duration"),
        ("prefixed.event", "lenient.request.failed"),
        ("prefixed.span", "lenient.request"),
    ] {
        assert!(
            output.contains(&format!("{matcher} -> signal: {refinement}\n")),
            "{refinement}, got: {output}"
        );
    }
    assert_eq!(
        output
            .matches("[conditionally_required_attribute_not_present]")
            .count(),
        3,
        "got: {output}"
    );
}

/// The registry refines signals of its dependency without importing them; one
/// metric refinement has the base metric's name as its id.
const UNIMPORTED: &str = "unimported";

#[test]
fn a_matcher_can_name_a_refinement_whose_id_is_its_base_name() {
    let out = live_check_fixture(
        UNIMPORTED,
        Some("unimported_base_matcher.toml"),
        "samples.json",
        &["--format", "json"],
    );
    let statistics = statistics(&out);
    assert_eq!(
        statistics["seen_registry_metrics"]["myapp.request.duration"], 1,
        "{statistics}"
    );
    assert_eq!(
        statistics["seen_non_registry_metrics"],
        serde_json::json!({}),
        "{statistics}"
    );
}

#[test]
fn a_refinement_of_an_unimported_signal_is_not_non_registry_coverage() {
    let out = live_check_fixture(
        UNIMPORTED,
        Some(REFINEMENT_MATCHERS),
        "samples.json",
        &["--format", "json"],
    );
    let statistics = statistics(&out);
    for (kind, non_registry, refinement) in [
        (
            "seen_registry_metrics",
            "seen_non_registry_metrics",
            "lenient.request.duration",
        ),
        (
            "seen_registry_events",
            "seen_non_registry_events",
            "lenient.request.failed",
        ),
    ] {
        assert_eq!(statistics[kind][refinement], 1, "{kind}: {statistics}");
        assert_eq!(
            statistics[non_registry],
            serde_json::json!({}),
            "{non_registry}: {statistics}"
        );
    }
    assert_eq!(
        statistics["seen_registry_spans"]["lenient.request"], 1,
        "{statistics}"
    );
}

/// In `v1_collision`, the v1 group `metric.b` refines metric `a` and converts
/// to a refinement with the id `b`, the name of another metric.
#[test]
fn a_v1_refinement_id_does_not_replace_a_metric_with_that_name() {
    let out = live_check_fixture(
        "v1_collision",
        None,
        "v1_collision_samples.json",
        &["--format", "ansi", "-D", "show_finding_id=true"],
    );
    let output = strip_ansi(&combined(&out));
    assert_eq!(exit_code(&out), 0, "got: {output}");
    assert!(
        !output.contains("[unexpected_attribute]") && !output.contains("[missing_attribute]"),
        "got: {output}"
    );
}

/// In `v1_span_chain`, span `c` refines `b`, which refines span `a`.
#[test]
fn a_v1_span_refinement_chain_counts_toward_its_root_span() {
    let out = live_check_fixture(
        "v1_span_chain",
        Some("v1_span_chain_matcher.toml"),
        "v1_span_chain_samples.json",
        &["--format", "json"],
    );
    let seen = &statistics(&out)["seen_registry_spans"];
    assert_eq!(seen["c"], 1, "{seen}");
    assert_eq!(seen["b"], 0, "{seen}");
    assert_eq!(seen["a"], 1, "{seen}");
}
