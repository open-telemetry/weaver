// SPDX-License-Identifier: Apache-2.0

//! Path-based allowlist and denylist annotation filtering compiled onto `jaq-core`.

use std::collections::{BTreeMap, HashSet};
use std::fmt::{self, Write as _};
use std::str::FromStr;

use serde_json::Value;
use weaver_semconv::YamlValue;

use crate::error::Error;
use crate::jq::{CompiledObjectFilter, MAX_JSON_DEPTH};

/// Maximum number of paths accepted in an allowlist or denylist.
const MAX_FILTER_PATHS: usize = 1024;

// Uses integer index `$i` to avoid O(D^2) `$p[1:]` array slicing.
// Exact `key` keeps empty objects (`{}`); trailing `key.*` drops empty objects.
const ALLOW_JQ_DEFS: &str = r#"
def allow_path($p; $i):
  if $i >= ($p | length) then
    .
  elif (isobject | not) then
    empty
  else
    $p[$i] as $head |
    if $head == null then
      if length > 0 then . else empty end
    elif has($head) then
      (.[$head] | allow_path($p; $i + 1)) as $v | {($head): $v}
    else
      empty
    end
  end;
def allow_paths($ps):
  . as $root | reduce ($ps[] as $p | $root | allow_path($p; 0)) as $part ({}; . * $part);
"#;

// Uses integer index `$i` to avoid O(D^2) `$p[1:]` array slicing.
// Trailing `key.*` clears the object to `{}`; parents emptied by deletion are pruned,
// while pre-existing empty objects remain intact.
const DENY_JQ_DEFS: &str = r#"
def deny_path($p; $i):
  if $i >= ($p | length) or (isobject | not) then
    .
  else
    $p[$i] as $head |
    if $head == null then
      {}
    elif has($head) then
      if ($i + 1) == ($p | length) then
        del(.[$head])
      elif (.[$head] | isobject) and ((.[$head] | length) > 0) then
        (.[$head] | deny_path($p; $i + 1)) as $v |
        if ($v | isobject) and (($v | length) == 0) then del(.[$head]) else .[$head] = $v end
      else
        .
      end
    else
      .
    end
  end;
def deny_paths($ps):
  reduce $ps[] as $p (.; deny_path($p; 0));
"#;

/// Annotation root keys that are always preserved and cannot be denied.
const BUILTIN_UNFILTERABLE_ANNOTATION_KEYS: &[&str] = &["dependency_resolution"];

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Segment {
    Key(String),
    Wildcard,
}

/// A validated dot-separated annotation path supporting a trailing `*` segment wildcard
/// and JSON-quoted literal keys (e.g. `value`, `code_generation.*`, `"com.example".flag`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct AnnotationPath {
    segments: Vec<Segment>,
}

impl AnnotationPath {
    fn root_key(&self) -> Option<&str> {
        match self.segments.first() {
            Some(Segment::Key(key)) => Some(key.as_str()),
            _ => None,
        }
    }
}

impl From<&AnnotationPath> for Value {
    fn from(path: &AnnotationPath) -> Self {
        Value::Array(
            path.segments
                .iter()
                .map(|seg| match seg {
                    Segment::Key(key) => Value::String(key.clone()),
                    Segment::Wildcard => Value::Null,
                })
                .collect(),
        )
    }
}

fn is_bare_segment_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn is_builtin_unfilterable_key(key: &str) -> bool {
    BUILTIN_UNFILTERABLE_ANNOTATION_KEYS.contains(&key)
}

fn invalid_path(path: &str, error: impl Into<String>) -> Error {
    Error::InvalidAnnotationPath {
        path: path.to_owned(),
        error: error.into(),
    }
}

fn find_closing_quote(input: &str) -> Option<usize> {
    debug_assert!(input.starts_with('"'));
    let mut escaped = false;
    for (idx, b) in input.bytes().enumerate().skip(1) {
        if escaped {
            escaped = false;
            continue;
        }
        match b {
            b'\\' => escaped = true,
            b'"' => return Some(idx),
            _ => {}
        }
    }
    None
}

fn parse_quoted_segment<'a>(input: &str, rest: &'a str) -> Result<(Segment, &'a str), Error> {
    let close_idx = find_closing_quote(rest)
        .ok_or_else(|| invalid_path(input, "unterminated quoted segment"))?;
    let quoted = &rest[..=close_idx];
    let key = serde_json::from_str::<String>(quoted)
        .map_err(|e| invalid_path(input, format!("invalid quoted segment {quoted}: {e}")))?;
    Ok((Segment::Key(key), &rest[close_idx + 1..]))
}

fn parse_bare_segment<'a>(
    input: &str,
    rest: &'a str,
    is_root: bool,
) -> Result<(Segment, &'a str), Error> {
    let (seg, remainder) = match rest.find('.') {
        Some(dot_idx) => (&rest[..dot_idx], &rest[dot_idx..]),
        None => (rest, ""),
    };
    let segment = if seg == "*" {
        if is_root {
            return Err(invalid_path(
                input,
                "wildcard '*' is not allowed at the root; specify an explicit top-level key prefix",
            ));
        }
        Segment::Wildcard
    } else if seg.contains('*') {
        return Err(invalid_path(
            input,
            "'*' wildcard must be an entire path segment; quote the segment (e.g. \"foo*\") for a literal key",
        ));
    } else if !seg.bytes().all(is_bare_segment_byte) {
        return Err(invalid_path(
            input,
            "invalid character in unquoted segment; use ASCII letters, digits, '_', '-', or quote the segment with \"...\"",
        ));
    } else {
        Segment::Key(seg.to_owned())
    };
    Ok((segment, remainder))
}

impl FromStr for AnnotationPath {
    type Err = Error;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        if input.is_empty() {
            return Err(invalid_path(input, "path must not be empty"));
        }
        if input.starts_with('.') {
            return Err(invalid_path(
                input,
                "path must not start with '.'; specify an explicit top-level key prefix (e.g. 'value')",
            ));
        }

        let mut segments = Vec::new();
        let mut rest = input;

        loop {
            if rest.starts_with('.') {
                return Err(invalid_path(input, "empty path segment (consecutive '.')"));
            }

            let (segment, after) = if rest.starts_with('"') {
                parse_quoted_segment(input, rest)?
            } else {
                parse_bare_segment(input, rest, segments.is_empty())?
            };
            segments.push(segment);

            if segments.len() > MAX_JSON_DEPTH {
                return Err(invalid_path(
                    input,
                    format!("path exceeds maximum depth of {MAX_JSON_DEPTH} segments"),
                ));
            }

            if after.is_empty() {
                break;
            }
            if matches!(segments.last(), Some(Segment::Wildcard)) {
                return Err(invalid_path(
                    input,
                    "wildcard '*' is only allowed as the final path segment",
                ));
            }
            if let Some(next) = after.strip_prefix('.') {
                if next.is_empty() {
                    return Err(invalid_path(input, "path must not end with '.'"));
                }
                rest = next;
            } else {
                return Err(invalid_path(
                    input,
                    "expected '.' or end of path after closing quote",
                ));
            }
        }

        Ok(Self { segments })
    }
}

impl fmt::Display for AnnotationPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (idx, seg) in self.segments.iter().enumerate() {
            if idx > 0 {
                f.write_char('.')?;
            }
            match seg {
                Segment::Wildcard => f.write_char('*')?,
                Segment::Key(key) => {
                    if !key.is_empty() && key.bytes().all(is_bare_segment_byte) {
                        f.write_str(key)?;
                    } else {
                        let quoted = serde_json::to_string(key).map_err(|_| fmt::Error)?;
                        f.write_str(&quoted)?;
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug)]
enum CompiledFilter {
    BuiltinOnly,
    Jq {
        allowed_roots: HashSet<String>,
        filter: CompiledObjectFilter,
    },
}

/// Compiled allowlist/denylist annotation filter backed by `jaq-core`.
#[derive(Debug)]
pub struct AnnotationFilter {
    inner: CompiledFilter,
}

fn parse_and_dedup<S: AsRef<str>>(
    paths: &[S],
    list_name: &str,
) -> Result<Vec<AnnotationPath>, Error> {
    if paths.len() > MAX_FILTER_PATHS {
        return Err(invalid_path(
            list_name,
            format!("exceeds maximum of {MAX_FILTER_PATHS} annotation filter paths"),
        ));
    }
    let mut seen = HashSet::with_capacity(paths.len());
    let mut out = Vec::with_capacity(paths.len());
    for raw in paths {
        let parsed: AnnotationPath = raw.as_ref().parse()?;
        if seen.insert(parsed.clone()) {
            out.push(parsed);
        }
    }
    Ok(out)
}

fn write_encoded_paths(out: &mut String, paths: &[AnnotationPath]) -> Result<(), Error> {
    let value = Value::Array(paths.iter().map(Value::from).collect());
    serde_json::to_string(&value)
        .map(|s| out.push_str(&s))
        .map_err(|e| Error::InternalError(format!("failed to encode annotation paths: {e}")))
}

impl AnnotationFilter {
    /// Compiles an allowlist and denylist into a pure filter.
    ///
    /// Keys in [`BUILTIN_UNFILTERABLE_ANNOTATION_KEYS`] are always preserved in full
    /// and attempting to match them in `deny` returns [`Error::UnfilterableAnnotationKey`].
    pub fn compile<S: AsRef<str>>(allow: &[S], deny: &[S]) -> Result<Self, Error> {
        let parsed_allow = parse_and_dedup(allow, "allow")?;
        let parsed_deny = parse_and_dedup(deny, "deny")?;

        for deny_path in &parsed_deny {
            if let Some(key) = deny_path
                .root_key()
                .filter(|k| is_builtin_unfilterable_key(k))
            {
                return Err(Error::UnfilterableAnnotationKey {
                    path: deny_path.to_string(),
                    key: key.to_owned(),
                });
            }
        }

        let user_allow: Vec<AnnotationPath> = parsed_allow
            .into_iter()
            .filter(|p| !p.root_key().is_some_and(is_builtin_unfilterable_key))
            .collect();

        if user_allow.is_empty() {
            return Ok(Self {
                inner: CompiledFilter::BuiltinOnly,
            });
        }

        let allowed_roots: HashSet<String> = user_allow
            .iter()
            .filter_map(|p| p.root_key().map(str::to_owned))
            .collect();

        let mut expr = String::new();
        expr.push_str(ALLOW_JQ_DEFS);
        if !parsed_deny.is_empty() {
            expr.push_str(DENY_JQ_DEFS);
        }

        expr.push_str("allow_paths(");
        write_encoded_paths(&mut expr, &user_allow)?;
        expr.push(')');
        if !parsed_deny.is_empty() {
            expr.push_str(" | deny_paths(");
            write_encoded_paths(&mut expr, &parsed_deny)?;
            expr.push(')');
        }

        let filter = CompiledObjectFilter::compile(&expr)?;
        Ok(Self {
            inner: CompiledFilter::Jq {
                allowed_roots,
                filter,
            },
        })
    }

    /// Applies this filter to `annotations` in place.
    pub fn apply_annotations(
        &self,
        annotations: &mut BTreeMap<String, YamlValue>,
    ) -> Result<(), Error> {
        match &self.inner {
            CompiledFilter::BuiltinOnly => {
                annotations.retain(|k, _| is_builtin_unfilterable_key(k));
                Ok(())
            }
            CompiledFilter::Jq {
                allowed_roots,
                filter,
            } => {
                let mut preserved = Vec::new();
                for &key in BUILTIN_UNFILTERABLE_ANNOTATION_KEYS {
                    if let Some(entry) = annotations.remove_entry(key) {
                        preserved.push(entry);
                    }
                }

                annotations.retain(|k, _| allowed_roots.contains(k));
                if !annotations.is_empty() {
                    filter.apply_annotations(annotations)?;
                }

                for (k, v) in preserved {
                    _ = annotations.insert(k, v);
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn apply_json(filter: &AnnotationFilter, input: Value) -> Value {
        let obj = input.as_object().expect("test input must be JSON object");
        let mut annotations: BTreeMap<String, YamlValue> = obj
            .iter()
            .map(|(k, v)| (k.clone(), YamlValue(v.clone())))
            .collect();
        filter
            .apply_annotations(&mut annotations)
            .expect("filter evaluation should succeed");
        let out: serde_json::Map<String, Value> =
            annotations.into_iter().map(|(k, v)| (k, v.0)).collect();
        Value::Object(out)
    }

    fn sample_annotations() -> Value {
        json!({
            "value": {
                "unbounded_size": true,
                "internal": true,
                "policy_exceptions": ["a"],
            },
            "code_generation": {
                "omit": false,
                "policy_exceptions": ["b"],
            },
            "markdown": "scalar",
            "tags": [1, 2],
            "count": 3,
            "flag": true,
            "nullable": null,
            "empty_obj": {},
            "nested_empty": {
                "empty_child": {},
            },
            "com.example": {
                "flag": true,
                "secret": "x",
            },
            "only_exc": {
                "policy_exceptions": ["c"],
            },
            "*": {
                "literal": 1,
            },
        })
    }

    #[test]
    fn parse_valid_paths_and_display_roundtrip() {
        let max_depth = vec!["a"; MAX_JSON_DEPTH].join(".");
        let cases = [
            ("value", "value"),
            ("foo_bar-2", "foo_bar-2"),
            ("a.b.c", "a.b.c"),
            ("a.*", "a.*"),
            ("a.b.*", "a.b.*"),
            ("\"com.example\".flag", "\"com.example\".flag"),
            ("\"*\"", "\"*\""),
            ("\"\"", "\"\""),
            ("\"héllo\".\"a b\"", "\"héllo\".\"a b\""),
            ("\"a\\\"b\\\\c\"", "\"a\\\"b\\\\c\""),
            ("\"\\\\(halt)\"", "\"\\\\(halt)\""),
            (max_depth.as_str(), max_depth.as_str()),
        ];

        for (raw, expected_display) in cases {
            let parsed: AnnotationPath = raw
                .parse()
                .unwrap_or_else(|e| panic!("expected `{raw}` to parse: {e}"));
            let rendered = parsed.to_string();
            assert_eq!(rendered, expected_display, "display mismatch for `{raw}`");
            let reparsed: AnnotationPath = rendered
                .parse()
                .unwrap_or_else(|e| panic!("expected `{rendered}` to reparse: {e}"));
            assert_eq!(parsed, reparsed);
        }
    }

    #[test]
    fn reject_invalid_paths() {
        let too_deep = vec!["a"; MAX_JSON_DEPTH + 1].join(".");
        let invalid = [
            ("", "must not be empty"),
            ("   ", "invalid character"),
            (".", "must not start with '.'"),
            (".value", "must not start with '.'"),
            ("value.", "must not end with '.'"),
            ("a..b", "empty path segment"),
            ("*", "not allowed at the root"),
            ("*.policy_exceptions", "not allowed at the root"),
            ("a.*.b", "only allowed as the final"),
            ("**", "entire path segment"),
            ("foo*", "entire path segment"),
            ("*bar", "entire path segment"),
            ("a|b", "invalid character"),
            ("a;b", "invalid character"),
            ("a[0]", "invalid character"),
            ("a b", "invalid character"),
            ("\"unterminated", "unterminated quoted segment"),
            ("\"a\"b", "expected '.'"),
            ("\"\\(halt)\"", "invalid quoted segment"),
            (too_deep.as_str(), "exceeds maximum depth"),
        ];

        for (raw, expected_msg) in invalid {
            let Err(err) = raw.parse::<AnnotationPath>() else {
                panic!("expected `{raw}` to be rejected");
            };
            assert!(
                matches!(err, Error::InvalidAnnotationPath { .. }),
                "unexpected error for `{raw}`: {err:?}"
            );
            assert!(
                err.to_string().contains(expected_msg),
                "for `{raw}` expected `{expected_msg}` in `{err}`"
            );
        }
    }

    #[test]
    fn reject_excessive_path_count() {
        let many: Vec<String> = (0..=MAX_FILTER_PATHS).map(|i| format!("k{i}")).collect();
        let Err(err) = AnnotationFilter::compile(&many, &[]) else {
            panic!("expected excessive allow list to be rejected");
        };
        assert!(err.to_string().contains("exceeds maximum"));
    }

    #[test]
    fn builtin_unfilterable_keys_always_kept_and_cannot_be_denied() {
        let empty: &[&str] = &[];
        let f = AnnotationFilter::compile(empty, &["markdown"]).expect("compile");
        let input = json!({
            "dependency_resolution": { "exclude": true, "extra": 1 },
            "markdown": "scalar",
            "value": { "unbounded_size": true },
        });
        assert_eq!(
            apply_json(&f, input),
            json!({
                "dependency_resolution": { "exclude": true, "extra": 1 },
            })
        );

        // Non-object dependency_resolution is still preserved as-is.
        assert_eq!(
            apply_json(&f, json!({ "dependency_resolution": null, "other": 1 })),
            json!({ "dependency_resolution": null })
        );

        // Sub-path allowlist still preserves full dependency_resolution object.
        let f_sub = AnnotationFilter::compile(&["dependency_resolution.exclude"], &[])
            .expect("compile sub-path allow");
        assert_eq!(
            apply_json(
                &f_sub,
                json!({
                    "dependency_resolution": { "exclude": false, "extra": 2 },
                    "markdown": true,
                })
            ),
            json!({ "dependency_resolution": { "exclude": false, "extra": 2 } })
        );

        for denied in [
            "dependency_resolution",
            "dependency_resolution.exclude",
            "dependency_resolution.*",
            "\"dependency_resolution\"",
            "\"dependency_resolution\".exclude",
            "\"dep\\u0065ndency_resolution\"",
        ] {
            let Err(err) = AnnotationFilter::compile(empty, &[denied]) else {
                panic!("expected denying `{denied}` to fail");
            };
            assert!(
                matches!(err, Error::UnfilterableAnnotationKey { .. }),
                "unexpected error for `{denied}`: {err:?}"
            );
        }

        let Err(err) = AnnotationFilter::compile(empty, &[".bad"]) else {
            panic!("invalid deny must fail even when allow is empty");
        };
        assert!(matches!(err, Error::InvalidAnnotationPath { .. }));
    }

    #[test]
    fn allow_semantics_missing_null_empty_and_overlap() {
        let f = AnnotationFilter::compile(
            &[
                "value.unbounded_size",
                "value.internal",
                "\"value\".\"internal\"",
                "missing.nested",
                "nullable",
                "empty_obj",
                "\"com.example\".flag",
            ],
            &[],
        )
        .expect("compile");
        assert_eq!(
            apply_json(&f, sample_annotations()),
            json!({
                "value": { "unbounded_size": true, "internal": true },
                "nullable": null,
                "empty_obj": {},
                "com.example": { "flag": true },
            })
        );

        // Parent and child overlap in either order keeps the full parent.
        let parent_first =
            AnnotationFilter::compile(&["value", "value.unbounded_size"], &[]).expect("compile");
        let child_first =
            AnnotationFilter::compile(&["value.unbounded_size", "value"], &[]).expect("compile");
        let expected = json!({
            "value": {
                "unbounded_size": true,
                "internal": true,
                "policy_exceptions": ["a"],
            }
        });
        assert_eq!(apply_json(&parent_first, sample_annotations()), expected);
        assert_eq!(apply_json(&child_first, sample_annotations()), expected);

        // Exact allow/deny overlap removes the entry.
        let exact_cancel = AnnotationFilter::compile(&["value"], &["value"]).expect("compile");
        assert_eq!(apply_json(&exact_cancel, sample_annotations()), json!({}));

        // Parent deny removes allowed child.
        let parent_deny =
            AnnotationFilter::compile(&["value.unbounded_size"], &["value"]).expect("compile");
        assert_eq!(apply_json(&parent_deny, sample_annotations()), json!({}));
    }

    #[test]
    fn runtime_special_quoted_keys() {
        let f =
            AnnotationFilter::compile(&["\"\"", "\"a\\\"b\\\\c\"", "\"com.example\".flag"], &[])
                .expect("compile");
        let input = json!({
            "": "empty_key",
            "a\"b\\c": 42,
            "com.example": { "flag": true, "drop": false },
            "other": 1,
        });
        assert_eq!(
            apply_json(&f, input),
            json!({
                "": "empty_key",
                "a\"b\\c": 42,
                "com.example": { "flag": true },
            })
        );
    }

    #[test]
    fn non_object_intermediates_never_error() {
        let f_allow = AnnotationFilter::compile(
            &[
                "markdown.sub",
                "tags.sub",
                "count.sub",
                "flag.sub",
                "nullable.sub",
                "tags.*",
                "nested_empty.empty_child.*",
            ],
            &[],
        )
        .expect("compile");
        assert_eq!(apply_json(&f_allow, sample_annotations()), json!({}));

        let f_deny = AnnotationFilter::compile(
            &[
                "value",
                "markdown",
                "tags",
                "count",
                "nullable",
                "empty_obj",
            ],
            &[
                "markdown.sub",
                "tags.sub",
                "count.sub",
                "nullable.sub",
                "empty_obj.*",
                "tags.*",
            ],
        )
        .expect("compile");
        assert_eq!(
            apply_json(&f_deny, sample_annotations()),
            json!({
                "value": {
                    "unbounded_size": true,
                    "internal": true,
                    "policy_exceptions": ["a"],
                },
                "markdown": "scalar",
                "tags": [1, 2],
                "count": 3,
                "nullable": null,
                "empty_obj": {},
            })
        );
    }

    #[test]
    fn trailing_wildcard_carveout_and_quoted_literal_star() {
        let f_carveout =
            AnnotationFilter::compile(&["code_generation.*"], &["code_generation.internal.*"])
                .expect("compile");
        assert_eq!(
            apply_json(
                &f_carveout,
                json!({
                    "code_generation": {
                        "omit": false,
                        "internal": { "debug": true },
                    },
                    "other": 1,
                })
            ),
            json!({
                "code_generation": { "omit": false },
            })
        );

        let f_lit_star = AnnotationFilter::compile(&["\"*\""], &[]).expect("compile");
        assert_eq!(
            apply_json(&f_lit_star, sample_annotations()),
            json!({ "*": { "literal": 1 } })
        );
    }

    #[test]
    fn deny_prunes_emptied_parents_without_touching_preexisting_empty_objects() {
        let f = AnnotationFilter::compile(
            &[
                "a",
                "keep_sibling",
                "empty_obj",
                "nested_empty",
                "only_exc",
                "value",
                "nullable",
                "markdown",
                "tags",
            ],
            &[
                "a.b.c",
                "keep_sibling.b.c",
                "nested_empty.empty_child.missing",
                "only_exc.policy_exceptions",
                "value.policy_exceptions",
                "nullable",
            ],
        )
        .expect("compile");
        let input = json!({
            "a": { "b": { "c": 1 } },
            "keep_sibling": { "b": { "c": 1, "d": 2 } },
            "empty_obj": {},
            "nested_empty": { "empty_child": {} },
            "only_exc": { "policy_exceptions": ["c"] },
            "value": { "policy_exceptions": ["a"], "unbounded_size": true },
            "nullable": null,
            "markdown": "scalar",
            "tags": [1, 2],
        });
        assert_eq!(
            apply_json(&f, input),
            json!({
                "keep_sibling": { "b": { "d": 2 } },
                "empty_obj": {},
                "nested_empty": { "empty_child": {} },
                "value": { "unbounded_size": true },
                "markdown": "scalar",
                "tags": [1, 2],
            })
        );
    }

    #[test]
    fn literal_jq_interpolation_sequence_is_not_executed() {
        let f = AnnotationFilter::compile(&["\"\\\\(halt)\""], &[]).expect("compile");
        let input = json!({
            "\\(halt)": { "safe": true },
            "other": 1,
        });
        assert_eq!(
            apply_json(&f, input),
            json!({ "\\(halt)": { "safe": true } })
        );
    }
}
