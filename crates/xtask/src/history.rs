// SPDX-License-Identifier: Apache-2.0

use crate::git::remote_tags;
use anyhow::Context;
use assert_cmd::Command;
use semver::Version;
use std::time::Duration;

const REPO_URL: &str = "https://github.com/open-telemetry/semantic-conventions";
/// Minimum supported semantic-conventions tag (v1.26.0 and v1.27.0 contain
/// non-compliant YAML 1.2 multiline quoted scalar indentation in exception.yaml).
const START_TAG: &str = "v1.28.0";
/// Minimum semantic-conventions tag checked with `--v2`.
const V2_START_TAG: &str = "v1.46.0";

fn parse_version(tag: &str) -> anyhow::Result<Version> {
    Version::parse(tag.trim_start_matches(char::is_alphabetic))
        .with_context(|| format!("The provided version `{tag}` is not a valid semver."))
}

/// Runs `weaver registry check` on a release archive; returns true on success.
#[cfg(not(tarpaulin_include))]
fn check(tag: &str, v2: bool) -> anyhow::Result<bool> {
    let label = if v2 {
        format!("{tag} --v2")
    } else {
        tag.to_owned()
    };
    let mut cmd = Command::cargo_bin("weaver").context("Failed to create the cargo command.")?;
    cmd.args(["--quiet", "registry", "check", "-r"])
        .arg(format!("{REPO_URL}/archive/refs/tags/{tag}.zip[model]"));
    if v2 {
        cmd.arg("--v2");
    }
    let output = cmd
        .timeout(Duration::from_secs(120))
        .output()
        .context("Failed to execute the weaver process.")?;

    if output.status.success() {
        println!("Success for: {label}");
        return Ok(true);
    }
    println!("Failure for: {label}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !stdout.is_empty() {
        println!("{stdout}");
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.is_empty() {
        eprintln!("{stderr}");
    }
    Ok(false)
}

/// Runs registry check on every semconv release starting from start_version,
/// and with `--v2` on releases starting from `V2_START_TAG`.
#[cfg(not(tarpaulin_include))]
pub fn run(start_version: Option<String>) -> anyhow::Result<()> {
    let start = parse_version(start_version.as_deref().unwrap_or(START_TAG))?;
    let v2_start = parse_version(V2_START_TAG)?.max(start.clone());
    let tags: Vec<_> = remote_tags(&format!("{REPO_URL}.git"))
        .context("Failed to list the semconv tags.")?
        .into_iter()
        .filter(|(version, _)| *version >= start)
        .collect();
    println!(
        "Checking versions: {:?}",
        tags.iter().map(|(_, tag)| tag).collect::<Vec<_>>()
    );

    let mut failed = false;
    for (version, tag) in &tags {
        failed |= !check(tag, false)?;
        if *version >= v2_start {
            failed |= !check(tag, true)?;
        }
    }
    if failed {
        anyhow::bail!("Some versions failed the registry check.");
    }
    Ok(())
}
