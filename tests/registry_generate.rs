// SPDX-License-Identifier: Apache-2.0

//! Test the registry generate command.

use assert_cmd::Command;
use std::fs;
use std::path::Path;

/// This test checks the CLI interface for the registry generate command.
/// This test doesn't count for the coverage report as it runs a separate process.
#[test]
fn test_cli_interface() {
    let mut cmd = Command::cargo_bin("weaver").unwrap();
    let output = cmd
        .arg("registry")
        .arg("generate")
        .timeout(std::time::Duration::from_secs(60))
        .output()
        .expect("failed to execute process");

    // The target and the output directory are not provided, so the command should fail.
    assert!(!output.status.success());

    // Test a local semantic convention registry.
    // There are policy violations in this registry.
    // This test should fail with a non-zero exit code and display the policy violations.
    let mut cmd = Command::cargo_bin("weaver").unwrap();
    let output = cmd
        .arg("--quiet")
        .arg("registry")
        .arg("generate")
        .arg("-r")
        .arg("crates/weaver_codegen_test/semconv_registry/")
        .arg("-t")
        .arg("crates/weaver_codegen_test/templates/")
        .arg("--skip-policies=false")
        .arg("--diagnostic-format")
        .arg("json")
        .arg("--diagnostic-stdout")
        .arg("true")
        .arg("rust")
        .arg("output/")
        .timeout(std::time::Duration::from_secs(60))
        .output()
        .expect("failed to execute process");

    assert!(!output.status.success());

    // We should be able to parse the JSON output from stdout.
    let stdout = String::from_utf8(output.stdout).expect("Invalid UTF-8");
    let json_value: Vec<serde_json::Value> = serde_json::from_str(&stdout).expect("Invalid JSON");
    // We expect 31 policy violations.
    assert_eq!(json_value.len(), 31);
}

/// End-to-end check that the project-level `[template]` section of a discovered
/// `.weaver.toml` is merged into the template package's own `weaver.yaml`
/// acronyms, with the project winning on case-insensitive conflicts.
///
/// The command runs with its working directory set to the temp project so the
/// `.weaver.toml` is found by the upward-walk discovery (not the `--config`
/// flag, which collides with `generate`'s own `-c`).
#[test]
fn test_generate_merges_template_acronyms_from_weaver_toml() {
    let registry = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("crates")
        .join("weaver_codegen_test")
        .join("semconv_registry");

    let project = tempfile::tempdir().expect("Failed to create temp dir");
    let proj = project.path();

    // Project config: add gRPC/SDK and re-case the package's `iOS` as `IOS`.
    fs::write(
        proj.join(".weaver.toml"),
        "[template]\nacronyms = [\"gRPC\", \"SDK\", \"IOS\"]\n",
    )
    .expect("Failed to write .weaver.toml");

    // Minimal template package with its own acronyms and a template that
    // exercises the `acronym` filter on a fixed string.
    let tdir = proj.join("templates").join("registry").join("tgt");
    fs::create_dir_all(&tdir).expect("Failed to create template dir");
    fs::write(
        tdir.join("weaver.yaml"),
        "acronyms: [\"iOS\", \"API\", \"URL\"]\n\
         templates:\n\
         \x20 - template: \"out.md\"\n\
         \x20   filter: \".\"\n\
         \x20   application_mode: single\n",
    )
    .expect("Failed to write weaver.yaml");
    fs::write(
        tdir.join("out.md"),
        "{{ \"api url ios grpc sdk http\" | acronym }}\n",
    )
    .expect("Failed to write template");

    let mut cmd = Command::cargo_bin("weaver").unwrap();
    let output = cmd
        .current_dir(proj)
        .arg("--quiet")
        .arg("registry")
        .arg("generate")
        .arg("-r")
        .arg(&registry)
        .arg("-t")
        .arg("templates")
        .arg("--skip-policies")
        .arg("tgt")
        .arg("out")
        .timeout(std::time::Duration::from_secs(60))
        .output()
        .expect("failed to execute process");

    assert!(
        output.status.success(),
        "generate failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let generated =
        fs::read_to_string(proj.join("out").join("out.md")).expect("Failed to read generated file");
    // Package acronyms (API, URL) survive, the project's (gRPC, SDK) are added,
    // and the project's `IOS` wins the case-insensitive collision with `iOS`.
    assert_eq!(generated.trim(), "API URL IOS gRPC SDK http");
}

#[test]
fn test_generate_merges_template_text_maps_from_weaver_toml() {
    let registry = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("crates")
        .join("weaver_codegen_test")
        .join("semconv_registry");

    let project = tempfile::tempdir().expect("Failed to create temp dir");
    let proj = project.path();

    // Project config overrides only the `namespace_mapping` map.
    fs::write(
        proj.join(".weaver.toml"),
        "[template.text_maps.namespace_mapping]\nCICD = \"CI/CD\"\n",
    )
    .expect("Failed to write .weaver.toml");

    // Package declares two named maps and a template exercising `map_text`.
    let tdir = proj.join("templates").join("registry").join("tgt");
    fs::create_dir_all(&tdir).expect("Failed to create template dir");
    fs::write(
        tdir.join("weaver.yaml"),
        r#"text_maps:
  type_mapping:
    int: int64
  namespace_mapping:
    CICD: WRONG
    EXTRA: kept
templates:
  - template: "out.md"
    filter: "."
    application_mode: single
"#,
    )
    .expect("Failed to write weaver.yaml");
    fs::write(
        tdir.join("out.md"),
        "{{ \"CICD\" | map_text(\"namespace_mapping\") }}\n\
         {{ \"EXTRA\" | map_text(\"namespace_mapping\", \"dropped\") }}\n\
         {{ \"int\" | map_text(\"type_mapping\") }}\n",
    )
    .expect("Failed to write template");

    let mut cmd = Command::cargo_bin("weaver").unwrap();
    let output = cmd
        .current_dir(proj)
        .arg("--quiet")
        .arg("registry")
        .arg("generate")
        .arg("-r")
        .arg(&registry)
        .arg("-t")
        .arg("templates")
        .arg("--skip-policies")
        .arg("tgt")
        .arg("out")
        .timeout(std::time::Duration::from_secs(60))
        .output()
        .expect("failed to execute process");

    assert!(
        output.status.success(),
        "generate failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let generated =
        fs::read_to_string(proj.join("out").join("out.md")).expect("Failed to read generated file");
    let lines: Vec<&str> = generated.lines().collect();
    // `namespace_mapping` is replaced wholesale by the project map: `CICD`
    // resolves to the project's value, and the package-only `EXTRA` entry is
    // gone (falls back to the default). The package-only `type_mapping` survives.
    assert_eq!(lines[0], "CI/CD");
    assert_eq!(lines[1], "dropped");
    assert_eq!(lines[2], "int64");
}

#[test]
fn test_generate_loads_jq_modules_from_template_package() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("registry_generate")
        .join("jq_modules");
    let project = tempfile::tempdir().expect("Failed to create temp dir");
    // Stop project-config discovery before it reaches the temporary directory's ancestors.
    fs::write(project.path().join(".weaver.toml"), "").expect("Failed to write project config");

    for enabled in [false, true] {
        let out_dir = project
            .path()
            .join(if enabled { "enabled" } else { "disabled" });
        let mut cmd = Command::cargo_bin("weaver").unwrap();
        let output = cmd
            .current_dir(project.path())
            .arg("--quiet")
            .arg("registry")
            .arg("generate")
            .arg("-r")
            .arg(fixture.join("model"))
            .arg("-t")
            .arg(fixture.join("templates"))
            .arg("--skip-policies")
            .arg("-D")
            .arg(format!("generate_public_attributes={enabled}"))
            .arg("jq_modules")
            .arg(&out_dir)
            .timeout(std::time::Duration::from_secs(60))
            .output()
            .expect("failed to execute process");

        assert!(
            output.status.success(),
            "generate failed (enabled={enabled}):\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );

        let generated = out_dir.join("attributes.md");
        if enabled {
            let content = fs::read_to_string(generated).expect("Failed to read generated output");
            assert_eq!(
                content.lines().collect::<Vec<_>>(),
                vec!["public.alpha", "public.beta"]
            );
        } else {
            assert!(
                !generated.exists(),
                "attributes.md should be skipped when the module's `when` function returns false"
            );
        }
    }
}

/// End-to-end check that `.weaver.toml` appends JQ modules after the template
/// package's modules without replacing Weaver's built-in JQ prelude.
#[test]
fn test_generate_loads_jq_modules_from_weaver_toml() {
    let registry = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("crates")
        .join("weaver_codegen_test")
        .join("semconv_registry");

    let project = tempfile::tempdir().expect("Failed to create temp dir");
    let proj = project.path();
    fs::create_dir_all(proj.join("jq")).expect("Failed to create module directory");
    fs::write(
        proj.join("jq").join("custom.jq"),
        "def custom_filter: semconv_attributes | 42;\ndef include_output: true;",
    )
    .expect("Failed to write JQ module");
    fs::write(
        proj.join(".weaver.toml"),
        "[template]\njq_modules = [\"jq/custom.jq\"]\n",
    )
    .expect("Failed to write .weaver.toml");

    let tdir = proj.join("templates").join("registry").join("tgt");
    fs::create_dir_all(&tdir).expect("Failed to create template dir");
    fs::create_dir_all(tdir.join("jq")).expect("Failed to create package module directory");
    fs::write(tdir.join("jq").join("package.jq"), "def custom_filter: 1;")
        .expect("Failed to write package JQ module");
    fs::write(
        tdir.join("weaver.yaml"),
        "jq_modules:\n  - jq/package.jq\ntemplates:\n  - template: \"out.md\"\n    filter: custom_filter\n    application_mode: single\n    when: include_output\n",
    )
    .expect("Failed to write weaver.yaml");
    fs::write(tdir.join("out.md"), "{{ ctx }}\n").expect("Failed to write template");

    let mut cmd = Command::cargo_bin("weaver").unwrap();
    let output = cmd
        .current_dir(proj.join("templates"))
        .arg("--quiet")
        .arg("registry")
        .arg("generate")
        .arg("-r")
        .arg(&registry)
        .arg("-t")
        .arg(".")
        .arg("--skip-policies")
        .arg("tgt")
        .arg("../out")
        .timeout(std::time::Duration::from_secs(60))
        .output()
        .expect("failed to execute process");

    assert!(
        output.status.success(),
        "generate failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_to_string(proj.join("out").join("out.md"))
            .expect("Failed to read generated output")
            .trim(),
        "42"
    );
}

#[test]
fn test_generate_reports_invalid_jq_module_source() {
    let registry = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("crates")
        .join("weaver_codegen_test")
        .join("semconv_registry");

    let project = tempfile::tempdir().expect("Failed to create temp dir");
    let proj = project.path();
    let module = proj.join("jq").join("broken.jq");
    fs::create_dir_all(module.parent().expect("Module must have a parent"))
        .expect("Failed to create module directory");
    fs::write(&module, "def broken: unknown_filter;").expect("Failed to write JQ module");
    fs::write(
        proj.join(".weaver.toml"),
        "[template]\njq_modules = [\"jq/broken.jq\"]\n",
    )
    .expect("Failed to write .weaver.toml");

    let tdir = proj.join("templates").join("registry").join("tgt");
    fs::create_dir_all(&tdir).expect("Failed to create template directory");
    fs::write(
        tdir.join("weaver.yaml"),
        "templates:\n  - template: \"out.md\"\n    filter: \".\"\n    application_mode: single\n",
    )
    .expect("Failed to write template config");
    fs::write(tdir.join("out.md"), "{{ ctx }}\n").expect("Failed to write template");

    let mut cmd = Command::cargo_bin("weaver").unwrap();
    let output = cmd
        .current_dir(proj.join("templates"))
        .arg("--quiet")
        .arg("registry")
        .arg("generate")
        .arg("-r")
        .arg(&registry)
        .arg("-t")
        .arg(".")
        .arg("--skip-policies")
        .args(["--diagnostic-format", "json", "--diagnostic-stdout", "true"])
        .arg("tgt")
        .arg("../out")
        .timeout(std::time::Duration::from_secs(60))
        .output()
        .expect("failed to execute process");

    assert!(!output.status.success());
    let diagnostics: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("Expected JSON diagnostics");
    let message = diagnostics[0]["diagnostic"]["message"]
        .as_str()
        .expect("Expected diagnostic message");
    assert!(message.contains("broken.jq:1:13"), "message: {message}");
    assert!(message.contains("undefined filter"), "message: {message}");
}

/// End-to-end check that a template `when` clause (a JQ expression over the
/// template params under `$params`) gates whether the template is applied. The
/// unconditional template is always generated; the conditional one appears only
/// when the param flips the `when` expression to true.
#[test]
fn test_generate_template_when_gates_output() {
    let registry = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("crates")
        .join("weaver_codegen_test")
        .join("semconv_registry");

    // Two templates: `always.md` (no `when`) and `readme.md` gated on the
    // `gen_readme` param, defaulting to false at the top level.
    let templates = tempfile::tempdir().expect("Failed to create temp dir");
    let tdir = templates.path().join("registry").join("tgt");
    fs::create_dir_all(&tdir).expect("Failed to create template dir");
    fs::write(
        tdir.join("weaver.yaml"),
        r#"params:
  gen_readme: false
templates:
  - template: "always.md"
    filter: "."
    application_mode: single
  - template: "readme.md"
    filter: "."
    application_mode: single
    when: "$params.gen_readme == true"
"#,
    )
    .expect("Failed to write weaver.yaml");
    fs::write(tdir.join("always.md"), "always\n").expect("Failed to write template");
    fs::write(tdir.join("readme.md"), "readme\n").expect("Failed to write template");

    let templates_path = templates.path().to_str().unwrap();

    let registry = registry.to_str().unwrap();

    let run = |out_dir: &Path, extra: &[&str]| {
        let out = out_dir.to_str().unwrap();
        let mut args: Vec<&str> = vec![
            "--quiet",
            "registry",
            "generate",
            "-r",
            registry,
            "-t",
            templates_path,
            "--skip-policies",
        ];
        args.extend_from_slice(extra);
        args.push("tgt");
        args.push(out);
        let mut cmd = Command::cargo_bin("weaver").unwrap();
        let output = cmd
            .args(&args)
            .timeout(std::time::Duration::from_secs(60))
            .output()
            .expect("failed to execute process");
        assert!(
            output.status.success(),
            "generate failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };

    // Default: gen_readme is false, so the conditional template is skipped.
    let off = templates.path().join("out_off");
    run(&off, &[]);
    assert!(
        off.join("always.md").exists(),
        "always.md should be generated"
    );
    assert!(
        !off.join("readme.md").exists(),
        "readme.md should be skipped when the `when` clause is false"
    );

    // Flip the flag via a CLI param: the conditional template is now applied.
    let on = templates.path().join("out_on");
    run(&on, &["-D", "gen_readme=true"]);
    assert!(
        on.join("always.md").exists(),
        "always.md should be generated"
    );
    assert!(
        on.join("readme.md").exists(),
        "readme.md should be generated when the `when` clause is true"
    );
}

#[test]
fn test_generate_builtin_matches_resolve_for_v1_and_v2() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let cases = [
        (
            manifest_dir.join("crates/weaver_codegen_test/semconv_registry"),
            false,
        ),
        (manifest_dir.join("tests/v2_forge/model"), true),
    ];

    for (registry, v2) in cases {
        for format in ["json", "yaml"] {
            let v2_args: &[&str] = if v2 { &["--v2"] } else { &[] };
            let resolve_out = Command::cargo_bin("weaver")
                .unwrap()
                .arg("--quiet")
                .arg("registry")
                .arg("resolve")
                .arg("--format")
                .arg(format)
                .arg("-r")
                .arg(&registry)
                .arg("--skip-policies")
                .args(v2_args)
                .timeout(std::time::Duration::from_secs(60))
                .output()
                .expect("failed to execute resolve");
            assert!(
                resolve_out.status.success(),
                "resolve failed (v2={v2}, format={format}): {}",
                String::from_utf8_lossy(&resolve_out.stderr)
            );

            let workdir = tempfile::tempdir().expect("temp dir");
            let gen_stdout = Command::cargo_bin("weaver")
                .unwrap()
                .current_dir(workdir.path())
                .arg("--quiet")
                .arg("registry")
                .arg("generate")
                .arg("--stdout")
                .arg(format)
                .arg("-r")
                .arg(&registry)
                .arg("--skip-policies")
                .args(v2_args)
                .timeout(std::time::Duration::from_secs(60))
                .output()
                .expect("failed to execute generate");
            assert!(
                gen_stdout.status.success(),
                "generate stdout failed (v2={v2}, format={format}): {}",
                String::from_utf8_lossy(&gen_stdout.stderr)
            );
            assert_eq!(
                gen_stdout.stdout, resolve_out.stdout,
                "stdout mismatch for v2={v2}, format={format}"
            );
            assert_eq!(
                fs::read_dir(workdir.path()).expect("read dir").count(),
                0,
                "expected no files created for stdout output (v2={v2}, format={format})"
            );

            let out_dir = workdir.path().join("out");
            let gen_dir_out = Command::cargo_bin("weaver")
                .unwrap()
                .current_dir(workdir.path())
                .arg("--quiet")
                .arg("registry")
                .arg("generate")
                .arg(format)
                .arg("-r")
                .arg(&registry)
                .arg("--skip-policies")
                .args(v2_args)
                .arg(&out_dir)
                .timeout(std::time::Duration::from_secs(60))
                .output()
                .expect("failed to execute generate to dir");
            assert!(
                gen_dir_out.status.success(),
                "generate dir failed (v2={v2}, format={format}): {}",
                String::from_utf8_lossy(&gen_dir_out.stderr)
            );

            let file_path = out_dir.join(format!("resolved_registry.{format}"));
            let file_bytes = fs::read(&file_path)
                .unwrap_or_else(|e| panic!("failed to read {}: {e}", file_path.display()));
            // Builtin stdout adds a trailing newline for json/yaml; compare trimmed bytes.
            assert_eq!(
                String::from_utf8_lossy(&file_bytes).trim_end(),
                String::from_utf8_lossy(&resolve_out.stdout).trim_end(),
                "file mismatch for v2={v2}, format={format}"
            );
        }
    }
}

#[test]
fn test_generate_builtin_stdout_overrides_config_output() {
    let registry = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/v2_forge/model");
    let project = tempfile::tempdir().expect("temp dir");
    fs::write(
        project.path().join(".weaver.toml"),
        "[generate]\ntemplates = \"missing_templates\"\noutput = \"config_out\"\n",
    )
    .expect("write .weaver.toml");

    let mut cmd = Command::cargo_bin("weaver").unwrap();
    let output = cmd
        .current_dir(project.path())
        .arg("--quiet")
        .arg("registry")
        .arg("generate")
        .arg("--v2")
        .arg("--stdout")
        .arg("json")
        .arg("-r")
        .arg(&registry)
        .arg("--skip-policies")
        .timeout(std::time::Duration::from_secs(60))
        .output()
        .expect("failed to execute generate");

    assert!(
        output.status.success(),
        "generate failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let _: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("expected valid JSON on stdout");
    assert!(
        !project.path().join("config_out").exists(),
        "config output dir must not be created with --stdout"
    );

    _ = Command::cargo_bin("weaver")
        .unwrap()
        .current_dir(project.path())
        .args(["--quiet", "registry", "generate", "--v2", "json", "-r"])
        .arg(&registry)
        .arg("--skip-policies")
        .assert()
        .success()
        .stdout("");
    assert!(project
        .path()
        .join("config_out/resolved_registry.json")
        .is_file());
}

#[test]
fn test_generate_builtin_target_prefers_local_templates() {
    let registry = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/v2_forge/model");
    let project = tempfile::tempdir().expect("temp dir");
    let templates = project.path().join("templates/registry/json");
    fs::create_dir_all(&templates).expect("create templates");
    fs::write(
        templates.join("weaver.yaml"),
        "templates:\n  - template: '*.txt'\n    filter: '.'\n    application_mode: single\n",
    )
    .expect("write weaver.yaml");
    fs::write(templates.join("first.txt"), "{{ params.message }}").expect("write template");
    fs::write(templates.join("second.txt"), "second").expect("write template");

    _ = Command::cargo_bin("weaver")
        .unwrap()
        .current_dir(project.path())
        .args(["--quiet", "registry", "generate", "--v2", "-r"])
        .arg(&registry)
        .args(["--skip-policies", "-D", "message=custom", "json"])
        .assert()
        .success();
    let output = project.path().join("output");
    assert_eq!(
        fs::read_to_string(output.join("first.txt")).unwrap().trim(),
        "custom"
    );
    assert!(output.join("second.txt").is_file());
    assert!(!output.join("resolved_registry.json").exists());

    let result = Command::cargo_bin("weaver")
        .unwrap()
        .current_dir(project.path())
        .args(["--quiet", "registry", "generate", "--v2", "-r"])
        .arg(&registry)
        .args(["--skip-policies", "json", "--stdout"])
        .output()
        .expect("run generate");
    assert!(!result.status.success());
    assert!(result.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("requires a built-in json or yaml target")
    );
}

#[test]
fn test_generate_stdout_conflicts() {
    let registry = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/v2_forge/model");
    let project = tempfile::tempdir().expect("temp dir");
    let cases = [
        (vec!["json", "out", "--stdout"], "cannot be used with"),
        (
            vec!["json", "--stdout", "--diagnostic-stdout=true"],
            "cannot be used with diagnostic stdout",
        ),
        (
            vec!["jsonl", "--stdout"],
            "requires a built-in json or yaml target",
        ),
        (
            vec!["markdown", "--stdout"],
            "requires a built-in json or yaml target",
        ),
        (vec!["--format", "json"], "unexpected argument"),
    ];
    for (args, expected_error) in cases {
        let result = Command::cargo_bin("weaver")
            .unwrap()
            .current_dir(project.path())
            .args(["--quiet", "registry", "generate", "--v2", "-r"])
            .arg(&registry)
            .arg("--skip-policies")
            .args(args)
            .output()
            .expect("run generate");
        assert!(!result.status.success());
        let diagnostic = format!(
            "{}{}",
            String::from_utf8_lossy(&result.stderr),
            String::from_utf8_lossy(&result.stdout)
        );
        assert!(
            diagnostic.contains(expected_error),
            "unexpected error: {diagnostic}"
        );
    }
    assert!(!project.path().join("output").exists());
    assert!(!project.path().join("out").exists());

    fs::write(
        project.path().join(".weaver.toml"),
        "[diagnostics]\nstdout = true\n",
    )
    .expect("write config");
    let result = Command::cargo_bin("weaver")
        .unwrap()
        .current_dir(project.path())
        .args(["--quiet", "registry", "generate", "--v2", "-r"])
        .arg(&registry)
        .args(["--skip-policies", "json", "--stdout"])
        .output()
        .expect("run generate");
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stdout).contains("cannot be used with diagnostic stdout")
    );
}
