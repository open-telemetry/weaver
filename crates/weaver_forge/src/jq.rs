// SPDX-License-Identifier: Apache-2.0

//! Library to hide details of jaq from the rest of weaver.

use std::{
    borrow::Cow,
    collections::BTreeMap,
    fmt::Write as _,
    path::{Path, PathBuf},
};

use crate::error::Error;
use jaq_core::{
    data,
    load::{self, parse::Def, Arena, File, Import, Loader},
    val::{ValR, ValX},
    Ctx, Vars,
};
use jaq_json::Val;
use serde::Serialize;
use weaver_common::jq::JqLimits;

type JqFileType = PathBuf;

/// Builtins omitted from `jaq_std` so filter evaluation remains hermetic and
/// cannot inspect host environment variables or trigger abrupt halt exceptions.
const BLOCKED_STD_BUILTINS: &[&str] = &["env", "halt", "halt_error"];

fn semconv_prelude() -> impl Iterator<Item = Def<&'static str>> {
    load::parse(crate::SEMCONV_JQ, |p| p.defs())
        .expect("BAD WEAVER BUILD - default JQ library failed to compile")
        .into_iter()
}

fn serde_to_val(v: serde_json::Value) -> Result<Val, Error> {
    serde_json::from_value(v)
        .map_err(|e| Error::InternalError(format!("failed to convert JSON value to jaq Val: {e}")))
}

struct BoundedStringWriter {
    buf: String,
    remaining: Option<usize>,
    exceeded: bool,
}

impl BoundedStringWriter {
    fn new(remaining_bytes: Option<u64>) -> Self {
        Self {
            buf: String::new(),
            remaining: remaining_bytes.map(|limit| usize::try_from(limit).unwrap_or(usize::MAX)),
            exceeded: false,
        }
    }
}

impl std::fmt::Write for BoundedStringWriter {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        if let Some(remaining) = self.remaining {
            if s.len() > remaining {
                self.exceeded = true;
                return Err(std::fmt::Error);
            }
            self.remaining = Some(remaining - s.len());
        }
        self.buf.push_str(s);
        Ok(())
    }
}

fn val_to_serde_bounded(
    v: &Val,
    filter_expr: &str,
    remaining_bytes: Option<u64>,
    max_output_bytes: Option<u64>,
) -> Result<(serde_json::Value, u64), Error> {
    let mut writer = BoundedStringWriter::new(remaining_bytes);
    if let Err(err) = write!(writer, "{v}") {
        if writer.exceeded {
            return Err(Error::FilterOutputSizeLimitExceeded {
                filter: filter_expr.to_owned(),
                max_output_bytes: max_output_bytes.unwrap_or(0),
            });
        }
        return Err(err.into());
    }
    let len = writer.buf.len() as u64;
    let json = serde_json::from_str(&writer.buf).unwrap_or(serde_json::Value::Null);
    Ok((json, len))
}

fn collect_bounded_results<I>(
    results: I,
    filter_expr: &str,
    limits: JqLimits,
) -> Result<Vec<serde_json::Value>, Error>
where
    I: Iterator<Item = Result<Val, jaq_core::Error<Val>>>,
{
    let mut errs = Vec::new();
    let mut values = Vec::new();
    let mut total_output_bytes = 0u64;
    for r in results {
        match r {
            Ok(v) => {
                if let Some(max_results) = limits.max_results {
                    if values.len() >= max_results {
                        return Err(Error::FilterResultLimitExceeded {
                            filter: filter_expr.to_owned(),
                            max_results,
                        });
                    }
                }
                let remaining = limits
                    .max_output_bytes
                    .map(|max| max.saturating_sub(total_output_bytes));
                let (json, len) =
                    val_to_serde_bounded(&v, filter_expr, remaining, limits.max_output_bytes)?;
                total_output_bytes = total_output_bytes.saturating_add(len);
                values.push(json);
            }
            Err(e) => {
                errs.push(e);
                if let Some(max_errors) = limits.max_errors {
                    if errs.len() >= max_errors {
                        break;
                    }
                }
            }
        }
    }

    if !errs.is_empty() {
        return Err(Error::FilterError {
            filter: filter_expr.to_owned(),
            details: errs
                .into_iter()
                .map(|e| FilterErrorDetail {
                    error: format!("{e}"),
                    source: None,
                })
                .collect(),
        });
    }

    Ok(values)
}

fn unwrap_filter_result(result: ValX<'_, Val>) -> ValR<Val> {
    result.map_err(|exn| {
        exn.get_err()
            .unwrap_or_else(|_| jaq_core::Error::str("halt is not supported"))
    })
}

fn prepare_jq_context(
    params: &BTreeMap<String, serde_json::Value>,
) -> Result<(Vec<String>, Vec<Val>), Error> {
    params
        .iter()
        .map(|(k, v)| Ok((format!("${k}"), serde_to_val(v.clone())?)))
        .collect::<Result<Vec<_>, _>>()
        .map(|pairs: Vec<_>| pairs.into_iter().unzip())
}

/// A JSON value converted to jq's representation once, so many filters can
/// run on it without converting it again. Cloning is cheap.
#[derive(Clone)]
pub struct JqInput(Val);

impl JqInput {
    /// Converts a serializable value to jq input.
    pub fn new<T: Serialize>(value: &T) -> Result<Self, Error> {
        let json = serde_json::to_value(value).map_err(|e| Error::ContextSerializationFailed {
            error: e.to_string(),
        })?;
        serde_to_val(json).map(Self)
    }
}

/// This is our single entry point for calling into the jaq library to run jq filters.
pub fn execute_jq(
    // The JSON input to JQ.
    input: &serde_json::Value,
    // The JQ filter to compile.
    filter_expr: &str,
    // Note: This will be exposed with `${key}` as the variable name.
    params: &BTreeMap<String, serde_json::Value>,
) -> Result<serde_json::Value, Error> {
    execute_jq_with_limits(input, filter_expr, params, JqLimits::default())
}

/// Executes a JQ filter with explicit [`JqLimits`].
pub fn execute_jq_with_limits(
    input: &serde_json::Value,
    filter_expr: &str,
    params: &BTreeMap<String, serde_json::Value>,
    limits: JqLimits,
) -> Result<serde_json::Value, Error> {
    execute_jq_with_modules_and_limits(input, filter_expr, params, Path::new("."), &[], limits)
}

/// Run a JQ filter with user-provided modules available as additional preludes.
///
/// Module paths are resolved relative to `module_base`; includes inside a
/// module are resolved relative to that module. Modules are loaded in list
/// order, so a later module takes precedence when it defines the same filter
/// as an earlier module or Weaver's built-in prelude.
pub fn execute_jq_with_modules(
    input: &serde_json::Value,
    filter_expr: &str,
    params: &BTreeMap<String, serde_json::Value>,
    module_base: &Path,
    modules: &[PathBuf],
) -> Result<serde_json::Value, Error> {
    execute_jq_with_modules_and_limits(
        input,
        filter_expr,
        params,
        module_base,
        modules,
        JqLimits::default(),
    )
}

/// Same as [`execute_jq_with_modules`], using explicit [`JqLimits`].
pub fn execute_jq_with_modules_and_limits(
    input: &serde_json::Value,
    filter_expr: &str,
    params: &BTreeMap<String, serde_json::Value>,
    module_base: &Path,
    modules: &[PathBuf],
    limits: JqLimits,
) -> Result<serde_json::Value, Error> {
    let input = JqInput(serde_to_val(input.clone())?);
    execute_jq_input_with_limits(&input, filter_expr, params, module_base, modules, limits)
}

/// Same as [`execute_jq_with_modules`], for input already converted with [`JqInput::new`].
pub fn execute_jq_input(
    input: &JqInput,
    filter_expr: &str,
    params: &BTreeMap<String, serde_json::Value>,
    module_base: &Path,
    modules: &[PathBuf],
) -> Result<serde_json::Value, Error> {
    execute_jq_input_with_limits(
        input,
        filter_expr,
        params,
        module_base,
        modules,
        JqLimits::default(),
    )
}

/// Same as [`execute_jq_input`], using explicit [`JqLimits`].
pub fn execute_jq_input_with_limits(
    input: &JqInput,
    filter_expr: &str,
    params: &BTreeMap<String, serde_json::Value>,
    module_base: &Path,
    modules: &[PathBuf],
    limits: JqLimits,
) -> Result<serde_json::Value, Error> {
    if log::log_enabled!(log::Level::Trace) {
        log::trace!(
            "Executing JQ filter: {filter_expr} with params {params:#?}, input {}",
            input.0
        );
    } else if log::log_enabled!(log::Level::Debug) {
        log::debug!("Executing JQ filter: {filter_expr} with params {params:#?}");
    }

    // Canonical module paths are never empty, so the filter has a distinct identity.
    let main_path = PathBuf::new();
    let loader = Loader::new(
        jaq_core::defs()
            .chain(jaq_std::defs().filter(|def| !BLOCKED_STD_BUILTINS.contains(&def.name)))
            .chain(jaq_json::defs())
            .chain(semconv_prelude()),
    )
    .with_read(|import: Import<'_, &str, PathBuf>| {
        if modules.is_empty() {
            return Err("module loading not supported".to_owned());
        }
        if import.parent == &main_path {
            if let Some(module) = import
                .path
                .strip_prefix("__weaver_configured_module_")
                .and_then(|index| index.parse::<usize>().ok())
                .and_then(|index| modules.get(index))
            {
                return read_module_path(module_base.join(module));
            }
            return read_module_path(module_base.join(import.path));
        }
        read_module(import)
    });
    let program_code = if modules.is_empty() {
        Cow::Borrowed(filter_expr)
    } else {
        Cow::Owned(module_includes(filter_expr, modules.len()))
    };
    let prelude_lines = modules.len();
    let arena = Arena::default();
    let program: File<&str, JqFileType> = File {
        code: &program_code,
        path: main_path.clone(),
    };

    // parse the filter
    let modules = loader
        .load(&arena, program)
        .map_err(|errs| load_errors(errs, &main_path, prelude_lines))
        .map_err(|details| filter_error(filter_expr, details))?;

    let (names, values) = prepare_jq_context(params)?;
    let funs = jaq_core::funs()
        .chain(jaq_std::funs().filter(|(name, _, _)| !BLOCKED_STD_BUILTINS.contains(name)))
        .chain(jaq_json::funs());
    #[allow(clippy::map_identity)]
    let filter = jaq_core::Compiler::default()
        .with_global_vars(names.iter().map(|s| s.as_str()))
        // Re-borrow &'static str with shorter lifetime so 'global_vars lifetime is unified.
        // This is NOT a simple identity function — it's a lifetime inference workaround.
        .with_funs(funs.map(|x| x))
        .compile(modules)
        .map_err(|errs| compile_errors(errs, &main_path, prelude_lines))
        .map_err(|details| filter_error(filter_expr, details))?;

    let ctx = Ctx::<data::JustLut<Val>>::new(&filter.lut, Vars::new(values));

    let mut values = collect_bounded_results(
        filter
            .id
            .run((ctx, input.0.clone()))
            .map(unwrap_filter_result),
        filter_expr,
        limits,
    )?;

    if log::log_enabled!(log::Level::Trace) {
        log::trace!(
            "JQ filter produced {} result(s): {}",
            values.len(),
            serde_json::Value::from(values.clone())
        );
    } else {
        log::debug!("JQ filter produced {} result(s)", values.len());
    }

    if values.len() == 1 {
        return Ok(values.pop().expect("values.len() == 1, should not happen"));
    }

    Ok(serde_json::Value::Array(values))
}

fn module_includes(filter_expr: &str, count: usize) -> String {
    (0..count)
        .map(|index| format!("include \"__weaver_configured_module_{index}\";\n"))
        .chain(std::iter::once(filter_expr.to_owned()))
        .collect()
}

fn read_module(import: Import<'_, &str, PathBuf>) -> Result<File<String, PathBuf>, String> {
    let requested_path = Path::new(import.path);
    let path = if requested_path.is_absolute() {
        requested_path.to_path_buf()
    } else {
        import
            .parent
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(requested_path)
    };
    read_module_path(path)
}

fn read_module_path(mut path: PathBuf) -> Result<File<String, PathBuf>, String> {
    _ = path.set_extension("jq");
    let path = path
        .canonicalize()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let code =
        std::fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(File { code, path })
}

// JAQ errors must be parsed and synthesized.  All of this code is adapted from `jaq/src/main.rs`.
use crate::error::{FilterErrorDetail, Location, ModuleFilterErrorDetail, Source};

fn get_source(whole: &str, part: &str) -> Option<Source> {
    let whole_start = whole.as_ptr() as usize;
    let whole_end = whole_start + whole.len();
    let part_start = part.as_ptr() as usize;
    let part_end = part_start + part.len();

    if part_start >= whole_start && part_end <= whole_end {
        let offset_start = part_start - whole_start;
        let offset_end = part_end - whole_start;

        let mut current_line = 1;
        let mut current_col = 1;

        for c in whole[..offset_start].chars() {
            if c == '\n' {
                current_line += 1;
                current_col = 1;
            } else {
                current_col += 1;
            }
        }
        let start = Location {
            line: current_line,
            col: current_col,
        };

        for c in whole[offset_start..offset_end].chars() {
            if c == '\n' {
                current_line += 1;
                current_col = 1;
            } else {
                current_col += 1;
            }
        }
        let end = Location {
            line: current_line,
            col: current_col,
        };

        Some(Source {
            start,
            end: Some(end),
        })
    } else {
        None
    }
}

fn filter_error(filter: &str, details: Vec<ModuleFilterErrorDetail>) -> Error {
    if details.iter().any(|detail| detail.file.is_some()) {
        Error::ModuleFilterError {
            filter: filter.to_owned(),
            details,
        }
    } else {
        Error::FilterError {
            filter: filter.to_owned(),
            details: details
                .into_iter()
                .map(|detail| FilterErrorDetail {
                    error: detail.error,
                    source: detail.source,
                })
                .collect(),
        }
    }
}

/// Turns loading errors from jaq into structured details.
fn load_errors(
    errs: load::Errors<&str, JqFileType>,
    main_path: &Path,
    prelude_lines: usize,
) -> Vec<ModuleFilterErrorDetail> {
    use load::Error;
    errs.into_iter()
        .flat_map(|(file, err)| {
            let code = file.code;
            let path = file.path;
            let result: Vec<ModuleFilterErrorDetail> = match err {
                Error::Io(errs) => errs.into_iter().map(report_io).collect(),
                Error::Lex(errs) => errs
                    .into_iter()
                    .map(|e| report_lex(&path, main_path, prelude_lines, code, e))
                    .collect(),
                Error::Parse(errs) => errs
                    .into_iter()
                    .map(|e| report_parse(&path, main_path, prelude_lines, code, e))
                    .collect(),
            };
            result
        })
        .collect()
}

/// Turns compile errors from jaq into structured details.
fn compile_errors(
    errs: jaq_core::compile::Errors<&str, JqFileType>,
    main_path: &Path,
    prelude_lines: usize,
) -> Vec<ModuleFilterErrorDetail> {
    errs.into_iter()
        .flat_map(|(file, errs)| {
            let code = file.code;
            let path = file.path;
            errs.into_iter()
                .map(move |e| report_compile(&path, main_path, prelude_lines, code, e))
        })
        .collect()
}

/// Turns IO errors from JQ into structured details.
fn report_io((path, error): (&str, String)) -> ModuleFilterErrorDetail {
    ModuleFilterErrorDetail {
        error: if path.starts_with("__weaver_configured_module_") {
            format!("could not load configured module: {error}")
        } else {
            format!("could not load file {path}: {error}")
        },
        file: None,
        source: None,
    }
}

/// Turns lexing errors from JQ into structured details.
fn report_lex(
    path: &Path,
    main_path: &Path,
    prelude_lines: usize,
    code: &str,
    (expected, span): load::lex::Error<&str>,
) -> ModuleFilterErrorDetail {
    ModuleFilterErrorDetail {
        error: format!("expected {}", expected.as_str()),
        file: (path != main_path).then(|| path.to_path_buf()),
        source: source_with_original_filter_lines(code, span, path == main_path, prelude_lines),
    }
}

/// Turns parsing errors from JQ into structured details.
fn report_parse(
    path: &Path,
    main_path: &Path,
    prelude_lines: usize,
    code: &str,
    (expected, span): load::parse::Error<&str>,
) -> ModuleFilterErrorDetail {
    ModuleFilterErrorDetail {
        error: format!("expected {}", expected.as_str()),
        file: (path != main_path).then(|| path.to_path_buf()),
        source: source_with_original_filter_lines(code, span, path == main_path, prelude_lines),
    }
}

/// Turns errors coming from JAQ compile phase into structured details.
fn report_compile(
    path: &Path,
    main_path: &Path,
    prelude_lines: usize,
    code: &str,
    (found, undefined): jaq_core::compile::Error<&str>,
) -> ModuleFilterErrorDetail {
    use jaq_core::compile::Undefined::Filter;
    let wnoa = |exp, got| format!("wrong number of arguments (expected {exp}, found {got})");
    let msg = match (found, undefined) {
        ("reduce", Filter(arity)) => wnoa("2", arity),
        ("foreach", Filter(arity)) => wnoa("2 or 3", arity),
        (_, undefined) => format!("undefined {}", undefined.as_str()),
    };
    ModuleFilterErrorDetail {
        error: msg,
        file: (path != main_path).then(|| path.to_path_buf()),
        source: source_with_original_filter_lines(code, found, path == main_path, prelude_lines),
    }
}

fn source_with_original_filter_lines(
    code: &str,
    part: &str,
    is_main_filter: bool,
    prelude_lines: usize,
) -> Option<Source> {
    let mut source = get_source(code, part)?;
    if is_main_filter {
        source.start.line = source.start.line.saturating_sub(prelude_lines);
        if let Some(end) = source.end.as_mut() {
            end.line = end.line.saturating_sub(prelude_lines);
        }
    }
    Some(source)
}

#[cfg(test)]
mod tests {
    use crate::error::Error;
    use jaq_json::Val;
    use miette::Diagnostic;
    use serde_json::json;
    use std::{collections::BTreeMap, fs};
    use weaver_common::jq::{JqLimits, DEFAULT_MAX_JQ_ERRORS};

    use super::{execute_jq, execute_jq_input, execute_jq_with_modules, JqInput};

    #[test]
    fn updating_filter_leaves_reused_input_unchanged() {
        let original = json!({"x": 1, "y": [1]});
        let input = JqInput::new(&original).unwrap();
        let run = |filter| execute_jq_input(&input, filter, &BTreeMap::new(), ".".as_ref(), &[]);

        assert_eq!(
            run(".x = 2 | .y += [2]").unwrap(),
            json!({"x": 2, "y": [1, 2]})
        );
        assert_eq!(run(".").unwrap(), original);
        assert_eq!(
            run(".").unwrap(),
            execute_jq(&original, ".", &BTreeMap::new()).unwrap()
        );
    }

    #[test]
    fn default_jq_execution_is_unchanged() {
        let input = json!({
            "key1": 1,
            "key2": 2,
        });
        let values = BTreeMap::new();
        let result = execute_jq(&input, ".", &values).unwrap();
        assert_eq!(input, result);
    }

    #[test]
    fn run_jq_with_context() {
        let input = json!({
            "key1": 1,
            "key2": 2,
        });
        let values = BTreeMap::from([(
            "ctx1".to_owned(),
            json!({
                "key3": 3,
            }),
        )]);
        let result = execute_jq(&input, "$ctx1", &values).unwrap();
        assert_eq!(result, values["ctx1"]);
    }

    #[test]
    fn run_jq_with_user_modules() {
        let modules_dir = tempfile::tempdir().expect("Failed to create module directory");
        fs::write(
            modules_dir.path().join("custom.jq"),
            "def custom_value: .value + 1;",
        )
        .expect("Failed to write module");

        let result = execute_jq_with_modules(
            &json!({ "value": 41 }),
            "custom_value",
            &BTreeMap::new(),
            modules_dir.path(),
            &["custom.jq".into()],
        )
        .expect("Failed to execute JQ with user module");

        assert_eq!(result, json!(42));
    }

    #[test]
    fn user_modules_resolve_nested_relative_includes() {
        let modules_dir = tempfile::tempdir().expect("Failed to create module directory");
        let nested_dir = modules_dir.path().join("nested");
        fs::create_dir_all(&nested_dir).expect("Failed to create nested module directory");
        fs::write(
            modules_dir.path().join("custom.jq"),
            "include \"nested/helper\"; def custom_value: helper;",
        )
        .expect("Failed to write module");
        fs::write(nested_dir.join("helper.jq"), "def helper: 42;")
            .expect("Failed to write nested module");

        let result = execute_jq_with_modules(
            &json!({}),
            "custom_value",
            &BTreeMap::new(),
            modules_dir.path(),
            &["custom.jq".into()],
        )
        .expect("Failed to execute JQ with nested module");

        assert_eq!(result, json!(42));
    }

    #[test]
    fn user_modules_do_not_replace_the_semconv_prelude() {
        let modules_dir = tempfile::tempdir().expect("Failed to create module directory");
        fs::write(modules_dir.path().join("custom.jq"), "def custom_value: .;")
            .expect("Failed to write module");

        let result = execute_jq_with_modules(
            &json!({ "groups": [] }),
            "custom_value | semconv_attributes",
            &BTreeMap::new(),
            modules_dir.path(),
            &["custom.jq".into()],
        )
        .expect("Failed to execute JQ with built-in and user modules");

        assert_eq!(result, json!([]));
    }

    #[test]
    fn user_modules_can_intentionally_override_the_semconv_prelude() {
        let modules_dir = tempfile::tempdir().expect("Failed to create module directory");
        fs::write(
            modules_dir.path().join("custom.jq"),
            "def semconv_attributes: 42;",
        )
        .expect("Failed to write module");

        let result = execute_jq_with_modules(
            &json!({ "groups": [] }),
            "semconv_attributes",
            &BTreeMap::new(),
            modules_dir.path(),
            &["custom.jq".into()],
        )
        .expect("Failed to execute JQ with an overridden built-in");

        assert_eq!(result, json!(42));
    }

    #[test]
    fn later_user_modules_take_precedence_on_filter_collisions() {
        let modules_dir = tempfile::tempdir().expect("Failed to create module directory");
        fs::write(modules_dir.path().join("first.jq"), "def custom_value: 1;")
            .expect("Failed to write first module");
        fs::write(modules_dir.path().join("second.jq"), "def custom_value: 2;")
            .expect("Failed to write second module");

        let result = execute_jq_with_modules(
            &json!({}),
            "custom_value",
            &BTreeMap::new(),
            modules_dir.path(),
            &["first.jq".into(), "second.jq".into()],
        )
        .expect("Failed to execute JQ with colliding modules");

        assert_eq!(result, json!(2));
    }

    #[test]
    fn reports_missing_user_module() {
        let modules_dir = tempfile::tempdir().expect("Failed to create module directory");
        let error = execute_jq_with_modules(
            &json!({}),
            ".",
            &BTreeMap::new(),
            modules_dir.path(),
            &["missing.jq".into()],
        )
        .expect_err("Missing module should fail");

        assert!(format!("{error}").contains("missing.jq"));
    }

    #[test]
    fn reports_invalid_user_module() {
        let modules_dir = tempfile::tempdir().expect("Failed to create module directory");
        let module_path = modules_dir.path().join("broken.jq");
        fs::write(&module_path, "def broken: (").expect("Failed to write module");

        let error = execute_jq_with_modules(
            &json!({}),
            ".",
            &BTreeMap::new(),
            modules_dir.path(),
            &["broken.jq".into()],
        )
        .expect_err("Invalid module should fail");

        let Error::ModuleFilterError { details, .. } = error else {
            panic!("Expected a module filter error");
        };
        assert!(details[0].error.contains("expected closing parenthesis"));
        assert_eq!(
            details[0].file,
            Some(
                module_path
                    .canonicalize()
                    .expect("Failed to canonicalize module path")
            )
        );
    }

    #[test]
    fn user_modules_do_not_shift_filter_error_locations() {
        let modules_dir = tempfile::tempdir().expect("Failed to create module directory");
        fs::write(modules_dir.path().join("custom.jq"), "def custom_value: .;")
            .expect("Failed to write module");

        let error = execute_jq_with_modules(
            &json!({}),
            "(",
            &BTreeMap::new(),
            modules_dir.path(),
            &["custom.jq".into()],
        )
        .expect_err("Invalid filter should fail");

        let Error::FilterError { details, .. } = error else {
            panic!("Expected a filter error");
        };
        assert_eq!(
            details[0].source.as_ref().map(|source| source.start.line),
            Some(1)
        );
    }

    #[test]
    fn test_lex_error() {
        let input = json!({});
        let values = BTreeMap::new();
        let error = execute_jq(&input, "(", &values).expect_err("Should have failed to lex");
        let msg = format!("{error}");
        assert!(
            msg.contains("expected closing parenthesis"),
            "Expected lex error {msg}"
        );
    }

    #[test]
    fn test_parse_error() {
        let input = json!({});
        let values = BTreeMap::new();
        let error = execute_jq(&input, "if false then .", &values)
            .expect_err("Should have failed to parse");
        let msg = format!("{error}");
        assert!(
            msg.contains("expected else or end"),
            "Expected parse error {msg}"
        );
    }

    #[test]
    fn test_compile_error() {
        let input = json!({});
        let values = BTreeMap::new();
        let error =
            execute_jq(&input, ".x | de", &values).expect_err("Should have failed to parse");
        let msg = format!("{error}");
        assert!(
            msg.contains("undefined filter"),
            "Expected compile error {msg}"
        );
    }

    #[test]
    fn test_cannot_iterate_error() {
        let input = json!(["a", "b"]);
        let values = BTreeMap::new();
        let error =
            execute_jq(&input, ".[] | unique", &values).expect_err("Should have failed to execute");
        let msg = format!("{error}");

        assert!(
            msg.contains("cannot use \"a\" as array"),
            "Expected execute error, but got {msg}"
        );
        assert!(
            msg.contains("cannot use \"b\" as array"),
            "Expected execute error, but got '{msg}'"
        );
    }

    #[test]
    fn test_report_io_error() {
        let detail = super::report_io(("test_file.jq", "permission denied".to_owned()));
        assert_eq!(
            detail.error,
            "could not load file test_file.jq: permission denied"
        );
        assert!(detail.source.is_none());
    }

    #[test]
    fn test_non_json_number_does_not_panic() {
        // "00.0" triggers Val::Num with a leading-zero string that serde_json rejects.
        // Previously this caused a panic in jaq_json 1.x via an unwrap().
        let input = json!({});
        let values = BTreeMap::new();
        let _ = execute_jq(&input, "00.0", &values);
    }

    #[test]
    fn test_hermetic_eval_rejects_env_halt_and_halt_error() {
        let input = json!({"a": 1});
        let params = BTreeMap::new();

        for expr in ["env", "halt", "halt(1)", "halt_error", "halt_error(1)"] {
            let err = execute_jq(&input, expr, &params)
                .expect_err(&format!("{expr} should be rejected in hermetic jq mode"));
            let msg = format!("{err}");
            assert!(
                msg.contains("undefined filter"),
                "expected undefined filter error for `{expr}`, got: {msg}"
            );
        }
    }

    #[test]
    fn test_safe_stdlib_builtins_remain_available() {
        let params = BTreeMap::new();

        assert_eq!(
            execute_jq(&json!([1, 2, 3]), "map(. + 1) | length", &params)
                .expect("map and length should work"),
            json!(3)
        );
        assert_eq!(
            execute_jq(&json!("weaver"), "@base64", &params).expect("@base64 should work"),
            json!("d2VhdmVy")
        );
        assert_eq!(
            execute_jq(&json!("otel-123"), "test(\"^otel-[0-9]+$\")", &params)
                .expect("regex test should work"),
            json!(true)
        );
        assert_eq!(
            execute_jq(&json!(3.7), "floor", &params).expect("floor should work"),
            json!(3)
        );
        let now_val = execute_jq(&json!(null), "now", &params).expect("now should work");
        assert!(now_val.as_f64().is_some_and(|ts| ts > 0.0));
        assert_eq!(
            execute_jq(&json!({"k": "v"}), "debug", &params).expect("debug should work"),
            json!({"k": "v"})
        );
    }

    #[test]
    fn test_unwrap_filter_result_maps_halt_to_error() {
        let input_val = super::serde_to_val(json!(42)).expect("valid val");
        let ok = super::unwrap_filter_result(Ok(input_val.clone()));
        assert_eq!(ok.expect("ok value"), input_val);

        let err =
            super::unwrap_filter_result(Err(jaq_core::Exn::from(jaq_core::Error::str("boom"))));
        assert_eq!(
            err.expect_err("error exn should remain Err").to_string(),
            "\"boom\""
        );

        let halt = super::unwrap_filter_result(Err(jaq_core::Exn::halt(5)));
        assert_eq!(
            halt.expect_err("halt exn should map to error without exiting")
                .to_string(),
            "\"halt is not supported\""
        );
    }

    #[test]
    fn test_infinite_generator_is_bounded() {
        let input = json!(1);
        let err = execute_jq(&input, "repeat(.)", &BTreeMap::new())
            .expect_err("infinite generator must fail");
        assert!(
            matches!(err, Error::FilterResultLimitExceeded { .. }),
            "expected FilterResultLimitExceeded, got: {err:?}"
        );
        let msg = format!("{err}");
        assert!(
            msg.contains("maximum allowed result count"),
            "expected result count limit error, got: {msg}"
        );
        let help = err.help().expect("expected diagnostic help").to_string();
        assert!(
            help.contains("--template-jq-max-results")
                && help.contains("[template].jq_max_results"),
            "unexpected help text: {help}"
        );
    }

    #[test]
    fn test_cartesian_product_is_bounded() {
        let input = json!({});
        let err = execute_jq(&input, "range(1000) | range(1000)", &BTreeMap::new())
            .expect_err("cartesian filter must fail");
        assert!(
            matches!(err, Error::FilterResultLimitExceeded { .. }),
            "expected FilterResultLimitExceeded, got: {err:?}"
        );
        let msg = format!("{err}");
        assert!(
            msg.contains("maximum allowed result count"),
            "expected result count limit error, got: {msg}"
        );
    }

    #[test]
    fn test_infinite_error_stream_is_bounded() {
        let input = json!(1);
        let err = execute_jq(&input, "repeat(.) | error(\"boom\")", &BTreeMap::new())
            .expect_err("infinite error stream must fail");
        let Error::FilterError { details, .. } = err else {
            panic!("expected FilterError");
        };
        assert_eq!(details.len(), DEFAULT_MAX_JQ_ERRORS);
    }

    #[test]
    fn test_output_byte_limit_is_enforced() {
        let iter = std::iter::repeat_n(Ok(Val::from("abcdefghij".to_owned())), 10);
        let limits = JqLimits {
            max_results: Some(100),
            max_output_bytes: Some(32),
            max_errors: Some(10),
        };
        let err = super::collect_bounded_results(iter, ".", limits)
            .expect_err("byte limit must reject oversized output");
        assert!(
            matches!(
                err,
                Error::FilterOutputSizeLimitExceeded {
                    max_output_bytes: 32,
                    ..
                }
            ),
            "expected FilterOutputSizeLimitExceeded, got: {err:?}"
        );
        let msg = format!("{err}");
        assert!(
            msg.contains("maximum allowed size of 32 bytes"),
            "unexpected byte limit error: {msg}"
        );
        let help = err.help().expect("expected diagnostic help").to_string();
        assert!(
            help.contains("--template-jq-max-output-bytes")
                && help.contains("[template].jq_max_output_bytes"),
            "expected actionable size limit help, got: {help}"
        );
    }

    #[test]
    fn test_custom_and_unlimited_jq_limits() {
        let params = BTreeMap::new();

        // Result count limit: custom Some(3) rejects 5 values; Some(5) and None allow them.
        let small_result_limit = JqLimits {
            max_results: Some(3),
            ..JqLimits::default()
        };
        let err =
            super::execute_jq_with_limits(&json!(null), "range(5)", &params, small_result_limit)
                .expect_err("result limit of 3 must reject 5 values");
        assert!(
            matches!(err, Error::FilterResultLimitExceeded { max_results: 3, .. }),
            "expected FilterResultLimitExceeded, got: {err:?}"
        );
        let msg = format!("{err}");
        assert!(
            msg.contains("maximum allowed result count of 3"),
            "unexpected result limit message: {msg}"
        );
        let help = err.help().expect("expected diagnostic help").to_string();
        assert!(
            help.contains("--template-jq-max-results")
                && help.contains("[template].jq_max_results"),
            "unexpected result limit help: {help}"
        );

        let exact_result_limit = JqLimits {
            max_results: Some(5),
            ..JqLimits::default()
        };
        assert_eq!(
            super::execute_jq_with_limits(&json!(null), "range(5)", &params, exact_result_limit)
                .unwrap(),
            json!([0, 1, 2, 3, 4])
        );
        assert_eq!(
            super::execute_jq_with_limits(&json!(null), "range(5)", &params, JqLimits::unlimited())
                .unwrap(),
            json!([0, 1, 2, 3, 4])
        );

        // Output byte limit: None (unlimited) succeeds past a tighter byte limit.
        let tiny_bytes = JqLimits {
            max_output_bytes: Some(8),
            ..JqLimits::default()
        };
        let byte_err =
            super::execute_jq_with_limits(&json!("hello world"), ".", &params, tiny_bytes)
                .expect_err("output byte limit of 8 must reject value");
        assert!(
            matches!(
                byte_err,
                Error::FilterOutputSizeLimitExceeded {
                    max_output_bytes: 8,
                    ..
                }
            ),
            "expected FilterOutputSizeLimitExceeded, got: {byte_err:?}"
        );
        assert_eq!(
            super::execute_jq_with_limits(
                &json!("hello world"),
                ".",
                &params,
                JqLimits::unlimited()
            )
            .unwrap(),
            json!("hello world")
        );

        // Error limit: custom Some(2) caps errors; None collects all finite errors.
        let small_error_limit = JqLimits {
            max_errors: Some(2),
            ..JqLimits::default()
        };
        let Error::FilterError { details, .. } = super::execute_jq_with_limits(
            &json!(null),
            "range(5) | error(\"boom\")",
            &params,
            small_error_limit,
        )
        .unwrap_err() else {
            panic!("expected FilterError");
        };
        assert_eq!(details.len(), 2);

        let Error::FilterError { details, .. } = super::execute_jq_with_limits(
            &json!(null),
            "range(5) | error(\"boom\")",
            &params,
            JqLimits::unlimited(),
        )
        .unwrap_err() else {
            panic!("expected FilterError");
        };
        assert_eq!(details.len(), 5);
    }

    #[test]
    fn test_val_to_serde_bounded_aborts_before_oversized_allocation() {
        let val = Val::from("abcdefghij0123456789".to_owned());

        // Fits within budget.
        let (parsed, len) = super::val_to_serde_bounded(&val, ".", Some(64), Some(64))
            .expect("value within remaining budget should succeed");
        assert_eq!(parsed, json!("abcdefghij0123456789"));
        assert_eq!(len, 22);

        // Exceeds tight remaining budget: BoundedStringWriter aborts early cleanly.
        let err = super::val_to_serde_bounded(&val, ".", Some(8), Some(32))
            .expect_err("oversized value must be aborted by bounded writer");
        assert!(
            matches!(
                err,
                Error::FilterOutputSizeLimitExceeded {
                    max_output_bytes: 32,
                    ..
                }
            ),
            "expected FilterOutputSizeLimitExceeded, got: {err:?}"
        );
        assert!(
            format!("{err}").contains("maximum allowed size of 32 bytes"),
            "unexpected bounded writer error: {err}"
        );
        let help = err.help().expect("expected diagnostic help").to_string();
        assert!(
            help.contains("--template-jq-max-output-bytes")
                && help.contains("[template].jq_max_output_bytes"),
            "unexpected bounded writer help: {help}"
        );

        // Multi-chunk value aborts mid-serialization once cumulative bytes exceed remaining.
        let arr_val =
            super::serde_to_val(json!(["aaaa", "bbbb", "cccc"])).expect("valid array val");
        let err_arr = super::val_to_serde_bounded(&arr_val, ".", Some(10), Some(10))
            .expect_err("multi-chunk value exceeding budget mid-stream must abort");
        assert!(matches!(
            err_arr,
            Error::FilterOutputSizeLimitExceeded {
                max_output_bytes: 10,
                ..
            }
        ));

        // Zero remaining budget aborts immediately.
        let err_zero = super::val_to_serde_bounded(&val, ".", Some(0), Some(16))
            .expect_err("zero remaining bytes must abort immediately");
        assert!(matches!(
            err_zero,
            Error::FilterOutputSizeLimitExceeded {
                max_output_bytes: 16,
                ..
            }
        ));

        // Unlimited budget succeeds without truncation.
        let (unlimited_parsed, unlimited_len) = super::val_to_serde_bounded(&val, ".", None, None)
            .expect("unlimited budget should succeed");
        assert_eq!(unlimited_parsed, json!("abcdefghij0123456789"));
        assert_eq!(unlimited_len, 22);
    }

    #[test]
    fn test_execute_jq_with_modules_and_limits() {
        let modules_dir = tempfile::tempdir().expect("Failed to create module directory");
        fs::write(
            modules_dir.path().join("custom.jq"),
            "def emit_n: range(.n);",
        )
        .expect("Failed to write module");

        let tight = JqLimits {
            max_results: Some(2),
            ..JqLimits::default()
        };
        let err = super::execute_jq_with_modules_and_limits(
            &json!({"n": 5}),
            "emit_n",
            &BTreeMap::new(),
            modules_dir.path(),
            &["custom.jq".into()],
            tight,
        )
        .expect_err("tight result limit must apply with modules");
        assert!(matches!(
            err,
            Error::FilterResultLimitExceeded { max_results: 2, .. }
        ));
        let help = err.help().expect("expected diagnostic help").to_string();
        assert!(
            help.contains("--template-jq-max-results")
                && help.contains("[template].jq_max_results"),
            "unexpected help text: {help}"
        );

        let ample = JqLimits {
            max_results: Some(5),
            ..JqLimits::default()
        };
        let ok = super::execute_jq_with_modules_and_limits(
            &json!({"n": 5}),
            "emit_n",
            &BTreeMap::new(),
            modules_dir.path(),
            &["custom.jq".into()],
            ample,
        )
        .expect("within limit should succeed with modules");
        assert_eq!(ok, json!([0, 1, 2, 3, 4]));
    }
}
