// SPDX-License-Identifier: Apache-2.0

//! Minimal git helpers that avoid cloning whole repositories.

use anyhow::{bail, Context};
use semver::Version;
use std::path::Path;
use std::process::Command;

fn git(dir: Option<&Path>, args: &[&str]) -> anyhow::Result<Vec<u8>> {
    let mut cmd = Command::new("git");
    if let Some(dir) = dir {
        cmd.current_dir(dir);
    }
    let output = cmd
        .args(args)
        .output()
        .with_context(|| format!("failed to run git {}", args.join(" ")))?;
    if !output.status.success() {
        bail!(
            "git {} failed:\n{}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(output.stdout)
}

/// Lists the release (non-prerelease semver) tags of a remote repository, sorted ascending.
#[cfg(not(tarpaulin_include))]
pub fn remote_tags(url: &str) -> anyhow::Result<Vec<(Version, String)>> {
    let stdout = git(None, &["ls-remote", "--tags", "--refs", url])?;
    Ok(parse_tags(&String::from_utf8_lossy(&stdout)))
}

fn parse_tags(ls_remote: &str) -> Vec<(Version, String)> {
    let mut tags: Vec<_> = ls_remote
        .lines()
        .filter_map(|line| {
            let tag = line.split_whitespace().nth(1)?.strip_prefix("refs/tags/")?;
            let version = Version::parse(tag.trim_start_matches(char::is_alphabetic)).ok()?;
            version.pre.is_empty().then(|| (version, tag.to_owned()))
        })
        .collect();
    tags.sort();
    tags
}

/// Reads files from a remote tag with a depth-1 fetch into `work_dir`.
///
/// Missing paths return `None` instead of failing, so callers can read optional files that
/// were added in later releases alongside required ones in a single fetch.
#[cfg(not(tarpaulin_include))]
pub fn read_files_at_tag(
    url: &str,
    tag: &str,
    paths: &[&str],
    work_dir: &Path,
) -> anyhow::Result<Vec<Option<String>>> {
    let _ = std::fs::remove_dir_all(work_dir);
    std::fs::create_dir_all(work_dir)?;
    let dir = Some(work_dir);
    let _ = git(dir, &["init", "--quiet"])?;
    let _ = git(
        dir,
        &[
            "fetch",
            "--quiet",
            "--depth=1",
            url,
            &format!("refs/tags/{tag}"),
        ],
    )?;
    paths
        .iter()
        .map(
            |path| match git(dir, &["show", &format!("FETCH_HEAD:{path}")]) {
                Ok(blob) => String::from_utf8(blob)
                    .map(Some)
                    .with_context(|| format!("{path} is not valid UTF-8")),
                Err(_) => Ok(None),
            },
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_tags() {
        let out = "a\trefs/tags/v1.10.0\nb\trefs/tags/v1.9.0\nc\trefs/tags/not-a-version\nd\trefs/tags/v1.2.0-rc.1\n";
        let tags: Vec<_> = parse_tags(out).into_iter().map(|(_, t)| t).collect();
        assert_eq!(tags, ["v1.9.0", "v1.10.0"]);
    }
}
