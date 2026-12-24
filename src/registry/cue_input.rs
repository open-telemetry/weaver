// SPDX-License-Identifier: Apache-2.0

//! Convert one local CUE registry to the existing V2 resolver input.

use super::Error;
use serde::Deserialize;
use std::fmt::Display;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tempfile::TempDir;
use weaver_common::diagnostic::DiagnosticMessages;

const SCHEMA: &str = include_str!("cue_input.cue");
const MAX_INPUT_FILES: usize = 32;
const MAX_INPUT_BYTES: usize = 4 * 1024 * 1024;

fn cue_error(error: impl Display) -> DiagnosticMessages {
    Error::Config {
        error: format!("CUE registry: {error}"),
    }
    .into()
}

pub(super) fn guard(
    v2: bool,
    skip_policies: bool,
    has_registry_path: bool,
) -> Result<(), DiagnosticMessages> {
    if !v2 {
        return Err(cue_error("select --v2 with --cue-file"));
    }
    if has_registry_path {
        return Err(cue_error(
            "CUE files and a registry path are mutually exclusive",
        ));
    }
    if !skip_policies {
        return Err(cue_error(
            "use YAML for policy checks, or select --skip-policies explicitly",
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
struct RegistryFiles {
    manifest: serde_json::Value,
    definition: serde_json::Value,
}

fn run_cue(dir: &Path, args: &[&str]) -> Result<Vec<u8>, DiagnosticMessages> {
    let output = Command::new("cue")
        .current_dir(dir)
        .env("CUE_REGISTRY", "none")
        .env("CUE_CACHE_DIR", dir.join("cache"))
        .stdin(Stdio::null())
        .args(args)
        .output()
        .map_err(|error| cue_error(format!("could not run cue from PATH: {error}")))?;
    if !output.status.success() {
        return Err(cue_error(String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(output.stdout)
}

pub(super) fn materialize(files: &[PathBuf]) -> Result<TempDir, DiagnosticMessages> {
    if files.is_empty() || files.len() > MAX_INPUT_FILES {
        return Err(cue_error(format!(
            "provide between 1 and {MAX_INPUT_FILES} CUE files"
        )));
    }
    let work = tempfile::tempdir().map_err(cue_error)?;
    let source = work.path().join("input");
    fs::create_dir(&source).map_err(cue_error)?;
    fs::write(source.join("schema.cue"), SCHEMA).map_err(cue_error)?;

    let mut names = vec!["schema.cue".to_owned()];
    let mut remaining = MAX_INPUT_BYTES;
    for (index, path) in files.iter().enumerate() {
        if path.extension().is_none_or(|extension| extension != "cue")
            || !fs::symlink_metadata(path).map_err(cue_error)?.is_file()
        {
            return Err(cue_error(format!(
                "not a regular CUE file: {}",
                path.display()
            )));
        }
        let file = fs::File::open(path).map_err(cue_error)?;
        let mut bytes = Vec::new();
        let _ = file
            .take((remaining + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(cue_error)?;
        if bytes.len() > remaining {
            return Err(cue_error(format!(
                "CUE files exceed {MAX_INPUT_BYTES} bytes"
            )));
        }
        remaining -= bytes.len();
        let name = format!("source_{index}.cue");
        fs::write(source.join(&name), bytes).map_err(cue_error)?;
        names.push(name);
    }

    let version = run_cue(&source, &["version"])?;
    if !version.starts_with(b"cue version v0.18.0\n")
        && !version.starts_with(b"cue version v0.18.0\r\n")
    {
        return Err(cue_error("install CUE 0.18.0 and put it on PATH"));
    }

    let mut vet = vec!["vet", "-c"];
    vet.extend(names.iter().map(String::as_str));
    let _ = run_cue(&source, &vet)?;

    let mut export = vec!["export", "--out", "json", "-e", "_weaverOutput"];
    export.extend(names.iter().map(String::as_str));
    let result: RegistryFiles =
        serde_json::from_slice(&run_cue(&source, &export)?).map_err(cue_error)?;

    // The stock resolver ignores directory names that start with a dot.
    let registry = tempfile::Builder::new()
        .prefix("weaver-cue-registry-")
        .tempdir()
        .map_err(cue_error)?;
    for (name, value) in [
        ("manifest.yaml", result.manifest),
        ("model.yaml", result.definition),
    ] {
        let yaml = serde_saphyr::to_string(&value).map_err(cue_error)?;
        fs::write(registry.path().join(name), yaml).map_err(cue_error)?;
    }
    Ok(registry)
}
