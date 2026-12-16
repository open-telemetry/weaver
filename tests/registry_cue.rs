// SPDX-License-Identifier: Apache-2.0

//! End-to-end coverage for the experimental local CUE input.

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const PROVIDER: &str = "https://demo.example/provider/1.0.0";

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/cue_registry")
        .join(name)
}

fn command(cwd: &Path, config: &Path, verb: &str, options: &[&str], without_path: bool) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_weaver"));
    let _ = command
        .current_dir(cwd)
        .args(["--quiet", "--config"])
        .arg(config)
        .args(["registry", verb, "--v2", "--diagnostic-format", "json"])
        .args(options);
    if without_path {
        let _ = command.env("PATH", cwd.join("missing-path"));
    }
    command.output().expect("run Weaver")
}

fn success(output: Output) {
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn rejection(output: Output, diagnostic: &str) {
    assert!(!output.status.success(), "accepted an invalid command");
    let messages = [&output.stdout[..], &output.stderr[..]].concat();
    assert!(
        String::from_utf8_lossy(&messages).contains(diagnostic),
        "{}",
        String::from_utf8_lossy(&messages)
    );
}

fn no_package(path: &Path) {
    assert!(!path.join("manifest.yaml").exists());
    assert!(!path.join("resolved.yaml").exists());
}

fn package(
    cwd: &Path,
    config: &Path,
    source: &[&str],
    target: &Path,
    without_path: bool,
) -> Output {
    let mut options = vec![
        "--skip-policies",
        "--resolved-registry-uri",
        "resolved.yaml",
        "-o",
        target.to_str().expect("UTF-8 output path"),
    ];
    options.extend_from_slice(source);
    command(cwd, config, "package", &options, without_path)
}

fn results(path: &Path) -> [Value; 2] {
    ["manifest.yaml", "resolved.yaml"].map(|name| {
        serde_saphyr::from_str(&fs::read_to_string(path.join(name)).expect("read package"))
            .expect("decode package")
    })
}

#[test]
fn yaml_works_without_cue_and_cue_requires_the_executable() {
    let work = tempfile::tempdir().expect("work directory");
    let work = work.path();
    let cfg = work.join("provider.toml");
    fs::write(&cfg, "").expect("write config");
    let yaml = fixture("provider");
    let cue = fixture("provider.cue");
    let yaml = ["-r", yaml.to_str().expect("UTF-8 fixture path")];
    let cue = ["--cue-file", cue.to_str().expect("UTF-8 fixture path")];
    success(package(work, &cfg, &yaml, &work.join("yaml"), true));
    let missing = work.join("missing");
    rejection(
        package(work, &cfg, &cue, &missing, true),
        "could not run cue from PATH",
    );
    no_package(&missing);
    rejection(
        command(work, &cfg, "check", &cue, true),
        "select --skip-policies explicitly",
    );
}

#[test]
#[ignore = "requires CUE 0.18.0 on PATH"]
fn cue_and_yaml_produce_equivalent_packages() {
    let work = tempfile::tempdir().expect("work directory");
    let work = work.path();
    let cfg = work.join("provider.toml");
    fs::write(&cfg, "").expect("write config");
    let yaml = fixture("provider");
    let cue = fixture("provider.cue");
    let yaml = ["-r", yaml.to_str().expect("UTF-8 fixture path")];
    let cue_path = cue.to_str().expect("UTF-8 fixture path");
    let cue = ["--cue-file", cue_path];
    let consumer = fixture("consumer");
    let consumer = ["-r", consumer.to_str().expect("UTF-8 fixture path")];
    let mut pairs = Vec::new();
    for (label, source) in [("yaml", yaml), ("cue", cue)] {
        let mut opts = vec!["--skip-policies"];
        opts.extend(source);
        success(command(work, &cfg, "check", &opts, false));
        let provider = work.join(label);
        success(package(work, &cfg, &source, &provider, false));
        let downstream_cfg = work.join(format!("{label}-consumer.toml"));
        fs::write(
            &downstream_cfg,
            format!(
                "[resolve.schema_url_overrides]\n\"{PROVIDER}\" = {}\n",
                serde_json::to_string(provider.to_str().expect("UTF-8 output path"))
                    .expect("quote local path")
            ),
        )
        .expect("write config");
        let downstream = work.join(format!("{label}-consumer"));
        success(package(
            work,
            &downstream_cfg,
            &consumer,
            &downstream,
            false,
        ));
        pairs.push((results(&provider), results(&downstream)));
    }
    assert_eq!(pairs[0], pairs[1]);
    let wire = &pairs[0].1[1];
    let metric = &wire["registry"]["metrics"][0];
    assert_eq!(metric["name"], "demo.orders");
    let binding = &metric["attributes"][0];
    assert_eq!(binding["requirement_level"], "required");
    let attr = &wire["attribute_catalog"][binding["base"].as_u64().expect("base") as usize];
    assert_eq!(attr["key"], "demo.order.items");
    assert_eq!(attr["type"], "int");
    for row in [metric, attr] {
        assert_eq!(
            wire["dependencies"][row["provenance"]["source"].as_u64().expect("source") as usize],
            PROVIDER
        );
    }

    // CUE files must not add fields to the internal projection.
    let injected = work.join("injected.cue");
    fs::write(
        &injected,
        "package registry\n_weaverOutput: manifest: dependencies: []\n",
    )
    .expect("write projection injection");
    let injected_out = work.join("injected-package");
    rejection(
        package(
            work,
            &cfg,
            &[
                "--cue-file",
                cue_path,
                "--cue-file",
                injected.to_str().expect("UTF-8 fixture path"),
            ],
            &injected_out,
            false,
        ),
        "_weaverOutput.manifest.dependencies: field not allowed",
    );
    no_package(&injected_out);

    let bad_cue = work.join("override.cue");
    fs::write(
        &bad_cue,
        "package registry\nregistry: metrics: \"demo.orders\": attributes: \"demo.order.items\": type: \"string\"\n",
    )
    .expect("write override");
    let bad_cue = [
        "--cue-file",
        cue_path,
        "--cue-file",
        bad_cue.to_str().expect("UTF-8 fixture path"),
    ];
    let bad_yaml = work.join("bad-yaml");
    fs::create_dir(&bad_yaml).expect("create YAML directory");
    let _ = fs::copy(
        fixture("provider/manifest.yaml"),
        bad_yaml.join("manifest.yaml"),
    )
    .expect("copy manifest");
    let model = fs::read_to_string(fixture("provider/model.yaml")).expect("read fixture");
    fs::write(
        bad_yaml.join("model.yaml"),
        model.replace(
            "- ref: demo.order.items",
            "- ref: demo.order.items\n        type: string",
        ),
    )
    .expect("write YAML override");
    let bad_yaml = ["-r", bad_yaml.to_str().expect("UTF-8 fixture path")];
    for (lane, source, expected) in [
        ("yaml", &bad_yaml[..], "unexpected properties: type"),
        ("cue", &bad_cue[..], "type: field not allowed"),
    ] {
        let mut opts = vec!["--skip-policies"];
        opts.extend(source);
        rejection(command(work, &cfg, "check", &opts, false), expected);
        let out = work.join(format!("invalid-{lane}"));
        rejection(package(work, &cfg, source, &out, false), expected);
        no_package(&out);
    }
}
