// SPDX-License-Identifier: Apache-2.0

//! Library to hide details of jaq from the rest of weaver.

use std::{
    borrow::Cow,
    collections::BTreeMap,
    fmt,
    path::{Path, PathBuf},
};

use crate::error::Error;
use jaq_core::{
    data,
    load::{self, parse::Def, Arena, File, Import, Loader},
    val::{ValR, ValX},
    Ctx, Vars,
};
use jaq_json::{Map, Num, Val};
use serde::Serialize;
use weaver_semconv::YamlValue;

type JqFileType = PathBuf;

/// Builtins omitted from `jaq_std` so filter evaluation remains hermetic and
/// cannot inspect host environment variables or trigger abrupt halt exceptions.
const BLOCKED_STD_BUILTINS: &[&str] = &["env", "halt", "halt_error"];

/// Additional non-deterministic or side-effecting builtins omitted from pure
/// object filters (such as published-schema annotation projection).
const PURE_BLOCKED_STD_BUILTINS: &[&str] = &[
    "env",
    "halt",
    "halt_error",
    "now",
    "localtime",
    "strflocaltime",
    "debug",
    "debug_empty",
    "stderr",
    "stderr_empty",
];

/// Maximum JSON nesting depth accepted when converting annotations to or from jaq values.
const MAX_JSON_DEPTH: usize = 128;

fn semconv_prelude() -> impl Iterator<Item = Def<&'static str>> {
    load::parse(crate::SEMCONV_JQ, |p| p.defs())
        .expect("BAD WEAVER BUILD - default JQ library failed to compile")
        .into_iter()
}

fn serde_to_val(v: serde_json::Value) -> Result<Val, Error> {
    serde_json::from_value(v)
        .map_err(|e| Error::InternalError(format!("failed to convert JSON value to jaq Val: {e}")))
}

fn val_to_serde(v: Val) -> serde_json::Value {
    serde_json::from_str(&v.to_string()).unwrap_or(serde_json::Value::Null)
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

/// A compiled, pure, deterministic jq filter that transforms one JSON object into one JSON object.
pub struct CompiledObjectFilter {
    expr: String,
    filter: jaq_core::Filter<data::JustLut<Val>>,
}

impl fmt::Debug for CompiledObjectFilter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompiledObjectFilter")
            .field("expr", &self.expr)
            .finish()
    }
}

impl CompiledObjectFilter {
    /// Compiles `filter_expr` without module loading, template preludes, or side-effecting builtins.
    pub fn compile(filter_expr: &str) -> Result<Self, Error> {
        if filter_expr.trim().is_empty() {
            return Err(single_filter_error(
                filter_expr,
                "filter expression must not be empty (use `{}` to strip all annotations or `.` to keep all)".to_owned(),
            ));
        }

        let main_path = PathBuf::new();
        let loader = Loader::new(
            jaq_core::defs()
                .chain(jaq_std::defs().filter(|def| !PURE_BLOCKED_STD_BUILTINS.contains(&def.name)))
                .chain(jaq_json::defs()),
        );
        let arena = Arena::default();
        let program: File<&str, JqFileType> = File {
            code: filter_expr,
            path: main_path.clone(),
        };

        let modules = loader
            .load(&arena, program)
            .map_err(|errs| load_errors(errs, &main_path, 0))
            .map_err(|details| filter_error(filter_expr, details))?;
        load::import(&modules, |_| {
            Err("data imports are not supported".to_owned())
        })
        .map_err(|errs| load_errors(errs, &main_path, 0))
        .map_err(|details| filter_error(filter_expr, details))?;

        let funs = jaq_core::funs()
            .chain(jaq_std::funs().filter(|(name, _, _)| !PURE_BLOCKED_STD_BUILTINS.contains(name)))
            .chain(jaq_json::funs());
        let filter = jaq_core::Compiler::default()
            .with_funs(funs)
            .compile(modules)
            .map_err(|errs| compile_errors(errs, &main_path, 0))
            .map_err(|details| filter_error(filter_expr, details))?;

        Ok(Self {
            expr: filter_expr.to_owned(),
            filter,
        })
    }

    /// Returns the source expression that was compiled.
    #[must_use]
    pub fn expr(&self) -> &str {
        &self.expr
    }

    /// Evaluates the filter on `annotations` and replaces it with the single returned JSON object.
    pub fn apply_annotations(
        &self,
        annotations: &mut BTreeMap<String, YamlValue>,
    ) -> Result<(), Error> {
        let input =
            annotations_to_val(annotations).map_err(|e| single_filter_error(&self.expr, e))?;
        let ctx = Ctx::<data::JustLut<Val>>::new(&self.filter.lut, Vars::new([]));
        let mut outputs = self.filter.id.run((ctx, input)).map(unwrap_filter_result);

        let first = match outputs.next() {
            None => {
                return Err(single_filter_error(
                    &self.expr,
                    "filter produced no output; expected a single JSON object".to_owned(),
                ));
            }
            Some(Err(e)) => return Err(single_filter_error(&self.expr, format!("{e}"))),
            Some(Ok(val)) => val,
        };

        // Pull at most a second item so infinite streams fail fast instead of hanging.
        match outputs.next() {
            None => {}
            Some(Err(e)) => return Err(single_filter_error(&self.expr, format!("{e}"))),
            Some(Ok(_)) => {
                return Err(single_filter_error(
                    &self.expr,
                    "filter produced multiple outputs; expected a single JSON object".to_owned(),
                ));
            }
        }

        let Val::Obj(obj) = first else {
            return Err(single_filter_error(
                &self.expr,
                format!(
                    "filter must return a JSON object, got {}",
                    val_type_name(&first)
                ),
            ));
        };

        *annotations =
            try_obj_to_annotations(&obj).map_err(|e| single_filter_error(&self.expr, e))?;
        Ok(())
    }
}

fn single_filter_error(filter: &str, error: String) -> Error {
    Error::FilterError {
        filter: filter.to_owned(),
        details: vec![FilterErrorDetail {
            error,
            source: None,
        }],
    }
}

fn val_type_name(val: &Val) -> &'static str {
    match val {
        Val::Null => "null",
        Val::Bool(_) => "boolean",
        Val::Num(_) => "number",
        Val::BStr(_) => "byte string",
        Val::TStr(_) => "string",
        Val::Arr(_) => "array",
        Val::Obj(_) => "object",
    }
}

fn annotations_to_val(annotations: &BTreeMap<String, YamlValue>) -> Result<Val, String> {
    annotations
        .iter()
        .map(|(k, v)| Ok((Val::from(k.clone()), serde_value_to_val(&v.0, 1)?)))
        .collect::<Result<Map, String>>()
        .map(Val::obj)
}

fn serde_value_to_val(value: &serde_json::Value, depth: usize) -> Result<Val, String> {
    if depth > MAX_JSON_DEPTH {
        return Err(format!(
            "JSON nesting depth exceeds limit of {MAX_JSON_DEPTH}"
        ));
    }
    match value {
        serde_json::Value::Null => Ok(Val::Null),
        serde_json::Value::Bool(b) => Ok(Val::Bool(*b)),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(Val::Num(Num::from_integral(i)))
            } else if let Some(u) = n.as_u64() {
                Ok(Val::Num(Num::from_integral(u)))
            } else if let Some(f) = n.as_f64() {
                Ok(Val::Num(Num::Float(f)))
            } else {
                Err(format!("unsupported JSON number: {n}"))
            }
        }
        serde_json::Value::String(s) => Ok(Val::from(s.clone())),
        serde_json::Value::Array(arr) => arr
            .iter()
            .map(|item| serde_value_to_val(item, depth + 1))
            .collect(),
        serde_json::Value::Object(obj) => obj
            .iter()
            .map(|(k, v)| Ok((Val::from(k.clone()), serde_value_to_val(v, depth + 1)?)))
            .collect::<Result<Map, String>>()
            .map(Val::obj),
    }
}

fn try_key_to_string(key: &Val) -> Result<String, String> {
    match key {
        Val::TStr(bytes) => std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|e| format!("invalid UTF-8 object key: {e}")),
        other => Err(format!(
            "object key must be a string, got {}",
            val_type_name(other)
        )),
    }
}

fn try_num_to_serde(num: &Num) -> Result<serde_json::Number, String> {
    match num {
        Num::Int(i) => Ok(serde_json::Number::from(*i as i64)),
        Num::BigInt(bi) => {
            let s = bi.to_string();
            if let Ok(i) = s.parse::<i64>() {
                Ok(serde_json::Number::from(i))
            } else if let Ok(u) = s.parse::<u64>() {
                Ok(serde_json::Number::from(u))
            } else {
                Err(format!("integer {s} is out of JSON range"))
            }
        }
        Num::Float(f) => serde_json::Number::from_f64(*f)
            .ok_or_else(|| format!("non-finite float {f} is not valid JSON")),
        Num::Dec(s) => serde_json::from_str::<serde_json::Number>(s)
            .map_err(|e| format!("number {s} is not valid JSON: {e}")),
    }
}

fn try_obj_to_annotations(obj: &Map) -> Result<BTreeMap<String, YamlValue>, String> {
    let mut out = BTreeMap::new();
    for (k, v) in obj.iter() {
        let key = try_key_to_string(k)?;
        let value = try_val_to_serde(v, 1)?;
        _ = out.insert(key, YamlValue(value));
    }
    Ok(out)
}

fn try_val_to_serde(val: &Val, depth: usize) -> Result<serde_json::Value, String> {
    if depth > MAX_JSON_DEPTH {
        return Err(format!(
            "JSON nesting depth exceeds limit of {MAX_JSON_DEPTH}"
        ));
    }
    match val {
        Val::Null => Ok(serde_json::Value::Null),
        Val::Bool(b) => Ok(serde_json::Value::Bool(*b)),
        Val::Num(n) => try_num_to_serde(n).map(serde_json::Value::Number),
        Val::BStr(_) => Err("byte string is not valid JSON".to_owned()),
        Val::TStr(bytes) => std::str::from_utf8(bytes)
            .map(|s| serde_json::Value::String(s.to_owned()))
            .map_err(|e| format!("invalid UTF-8 string: {e}")),
        Val::Arr(arr) => arr
            .iter()
            .map(|item| try_val_to_serde(item, depth + 1))
            .collect::<Result<Vec<_>, _>>()
            .map(serde_json::Value::Array),
        Val::Obj(obj) => {
            let mut map = serde_json::Map::with_capacity(obj.len());
            for (k, v) in obj.iter() {
                let key = try_key_to_string(k)?;
                let value = try_val_to_serde(v, depth + 1)?;
                _ = map.insert(key, value);
            }
            Ok(serde_json::Value::Object(map))
        }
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
    execute_jq_with_modules(input, filter_expr, params, Path::new("."), &[])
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
    let input = JqInput(serde_to_val(input.clone())?);
    execute_jq_input(&input, filter_expr, params, module_base, modules)
}

/// Same as [`execute_jq_with_modules`], for input already converted with [`JqInput::new`].
pub fn execute_jq_input(
    input: &JqInput,
    filter_expr: &str,
    params: &BTreeMap<String, serde_json::Value>,
    module_base: &Path,
    modules: &[PathBuf],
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

    // Bundle Results
    let mut errs = Vec::new();
    let mut values = Vec::new();
    for r in filter
        .id
        .run((ctx, input.0.clone()))
        .map(unwrap_filter_result)
    {
        match r {
            Ok(v) => values.push(val_to_serde(v)),
            Err(e) => errs.push(e),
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
    use serde_json::json;
    use std::{collections::BTreeMap, fs};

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

    fn make_annotations(value: serde_json::Value) -> BTreeMap<String, weaver_semconv::YamlValue> {
        let serde_json::Value::Object(map) = value else {
            panic!("expected JSON object");
        };
        map.into_iter()
            .map(|(k, v)| (k, weaver_semconv::YamlValue(v)))
            .collect()
    }

    fn apply(expr: &str, input: serde_json::Value) -> Result<serde_json::Value, Error> {
        let filter = super::CompiledObjectFilter::compile(expr)?;
        let mut annotations = make_annotations(input);
        filter.apply_annotations(&mut annotations)?;
        Ok(serde_json::Value::Object(
            annotations.into_iter().map(|(k, v)| (k, v.0)).collect(),
        ))
    }

    #[test]
    fn compiled_object_filter_supports_common_annotation_idioms() {
        let input = json!({
            "value": { "unbounded_size": true, "format": "uuid" },
            "code_generation": { "exclude": true },
            "markdown": { "omit_enum_table": true },
            "enum_fallback": "other",
            "naming_conventions": { "policy_exceptions": ["legacy"] }
        });

        assert_eq!(apply("{}", input.clone()).expect("strip all"), json!({}));
        assert_eq!(apply(".", input.clone()).expect("keep all"), input);
        assert_eq!(
            apply(r#"with_entries(select(.key == "value"))"#, input.clone())
                .expect("exact key allowlist"),
            json!({ "value": { "unbounded_size": true, "format": "uuid" } })
        );
        assert_eq!(
            apply(
                r#"with_entries(select(.key | startswith("value")))"#,
                json!({ "value": 1, "value_extra": 2, "markdown": 3 })
            )
            .expect("prefix allowlist"),
            json!({ "value": 1, "value_extra": 2 })
        );
        assert_eq!(
            apply(
                r#"with_entries(select(.key | test("^(value|code_generation)$")))"#,
                input.clone()
            )
            .expect("regex allowlist"),
            json!({
                "value": { "unbounded_size": true, "format": "uuid" },
                "code_generation": { "exclude": true }
            })
        );
        assert_eq!(
            apply(
                "pick((.value.unbounded_size?, .code_generation?) | values)",
                input.clone()
            )
            .expect("nested pick"),
            json!({
                "value": { "unbounded_size": true },
                "code_generation": { "exclude": true }
            })
        );
        assert_eq!(
            apply(
                "pick((.value.unbounded_size?, .code_generation?) | values)",
                json!({ "markdown": true })
            )
            .expect("pick with missing keys"),
            json!({})
        );
        assert_eq!(
            apply(
                "pick((.value.unbounded_size?, .code_generation?) | values)",
                json!({ "value": "scalar" })
            )
            .expect("pick with non-object value"),
            json!({})
        );
        assert_eq!(
            apply(
                "del(.markdown, .enum_fallback, .naming_conventions.policy_exceptions)",
                input
            )
            .expect("del denylist"),
            json!({
                "value": { "unbounded_size": true, "format": "uuid" },
                "code_generation": { "exclude": true },
                "naming_conventions": {}
            })
        );
        assert_eq!(
            apply("{import: 1, include: 2}", json!({})).expect("object keys named import/include"),
            json!({ "import": 1, "include": 2 })
        );
    }

    #[test]
    fn compiled_object_filter_reuses_compiled_filter_and_round_trips_json_types() {
        let filter =
            super::CompiledObjectFilter::compile(r#"with_entries(select(.key != "drop"))"#)
                .expect("compile filter");
        assert_eq!(filter.expr(), r#"with_entries(select(.key != "drop"))"#);

        let mut first = make_annotations(json!({
            "null_val": null,
            "bool_val": false,
            "neg_int": -42,
            "max_u64": u64::MAX,
            "float_val": 3.5,
            "str_val": "héllo 🌍",
            "arr_val": [1, "two", true, null],
            "nested": { "k": "v" },
            "drop": "secret"
        }));
        filter.apply_annotations(&mut first).expect("first apply");
        assert!(!first.contains_key("drop"));
        assert_eq!(first["null_val"].0, json!(null));
        assert_eq!(first["bool_val"].0, json!(false));
        assert_eq!(first["neg_int"].0, json!(-42));
        assert_eq!(first["max_u64"].0, json!(u64::MAX));
        assert_eq!(first["float_val"].0, json!(3.5));
        assert_eq!(first["str_val"].0, json!("héllo 🌍"));
        assert_eq!(first["arr_val"].0, json!([1, "two", true, null]));
        assert_eq!(first["nested"].0, json!({ "k": "v" }));

        let mut second = make_annotations(json!({ "keep": 1, "drop": 2 }));
        filter.apply_annotations(&mut second).expect("second apply");
        assert_eq!(second.len(), 1);
        assert_eq!(second["keep"].0, json!(1));
    }

    #[test]
    fn compiled_object_filter_rejects_empty_and_blocked_or_import_expressions() {
        for expr in ["", "   \n\t  "] {
            let err = super::CompiledObjectFilter::compile(expr)
                .expect_err("empty expression should fail");
            assert!(
                format!("{err}").contains("must not be empty"),
                "unexpected error for {expr:?}: {err}"
            );
        }

        for expr in [
            "env",
            "halt",
            "halt(1)",
            "halt_error",
            "halt_error(1)",
            "now",
            "localtime",
            r#"strflocaltime("%Y")"#,
            "debug",
            r#"debug("x")"#,
            "stderr",
            "semconv_attributes",
        ] {
            let err = super::CompiledObjectFilter::compile(expr)
                .expect_err(&format!("{expr} should be rejected"));
            assert!(
                format!("{err}").contains("undefined filter"),
                "unexpected error for `{expr}`: {err}"
            );
        }

        for expr in [
            r#"include "foo"; ."#,
            r#"import "foo" as f; ."#,
            r#"import "foo" as $x; $x"#,
            r#"import "foo" as $x; {}"#,
            r#"module {}; import "foo" as $x; {}"#,
        ] {
            let err = super::CompiledObjectFilter::compile(expr)
                .expect_err(&format!("import expression `{expr}` should be rejected"));
            assert!(
                format!("{err}").contains("not supported"),
                "unexpected error for `{expr}`: {err}"
            );
        }
    }

    #[test]
    fn compiled_object_filter_rejects_invalid_output_cardinality_types_and_values() {
        for (expr, expected) in [
            ("repeat({})", "multiple outputs"),
            ("., .", "multiple outputs"),
            ("empty", "no output"),
            ("select(false)", "no output"),
            ("null", "got null"),
            ("true", "got boolean"),
            ("42", "got number"),
            (r#""str""#, "got string"),
            ("[]", "got array"),
            (r#"{"a": (1 / 0)}"#, "non-finite"),
            (r#"{"a": (0 / 0)}"#, "non-finite"),
            (r#"{"a": ("x" | tobytes)}"#, "byte string"),
            (r#"{(1): "a"}"#, "object key must be a string"),
            (r#"{"a": 00.0}"#, "not valid JSON"),
            (
                "reduce range(200) as $_ ({}; {a: .})",
                "nesting depth exceeds limit",
            ),
        ] {
            let err = apply(expr, json!({"a": 1}))
                .expect_err(&format!("expression `{expr}` should fail"));
            let msg = format!("{err}");
            assert!(
                msg.contains(expected),
                "expected error containing `{expected}` for `{expr}`, got: {msg}"
            );
        }
    }
}
