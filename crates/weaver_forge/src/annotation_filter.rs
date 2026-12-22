// SPDX-License-Identifier: Apache-2.0

//! Path-based allowlist and denylist annotation filtering compiled onto `jaq-core`.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::str::FromStr;

use weaver_semconv::YamlValue;

use crate::error::Error;
use crate::jq::CompiledObjectFilter;

/// Maximum number of segments allowed in an annotation path (matches `MAX_JSON_DEPTH`).
const MAX_PATH_SEGMENTS: usize = 128;

const ALLOW_JQ_DEFS: &str = r#"
def allow_path($p):
  if ($p | length) == 0 then
    .
  elif (isobject | not) then
    empty
  else
    $p[0] as $head | $p[1:] as $tail |
    if $head == null then
      if ($tail | length) == 0 then
        if length > 0 then . else empty end
      else
        [to_entries[] | .key as $k | (.value | allow_path($tail)) as $v | {key: $k, value: $v}]
        | if length > 0 then from_entries else empty end
      end
    elif has($head) then
      (.[$head] | allow_path($tail)) as $v | {($head): $v}
    else
      empty
    end
  end;
def allow_paths($ps):
  . as $root | reduce ($ps[] as $p | $root | allow_path($p)) as $part ({}; . * $part);
"#;

const DENY_JQ_DEFS: &str = r#"
def deny_path($p):
  if ($p | length) == 0 or (isobject | not) then
    .
  else
    $p[0] as $head | $p[1:] as $tail |
    if $head == null then
      if ($tail | length) == 0 then
        {}
      else
        [to_entries[] |
          if (.value | isobject) and ((.value | length) > 0) then
            (.value | deny_path($tail)) as $v |
            if ($v | isobject) and (($v | length) == 0) then empty else {key: .key, value: $v} end
          else
            .
          end
        ] | from_entries
      end
    elif has($head) then
      if ($tail | length) == 0 then
        del(.[$head])
      elif (.[$head] | isobject) and ((.[$head] | length) > 0) then
        (.[$head] | deny_path($tail)) as $v |
        if ($v | isobject) and (($v | length) == 0) then del(.[$head]) else .[$head] = $v end
      else
        .
      end
    else
      .
    end
  end;
def deny_paths($ps):
  reduce $ps[] as $p (.; deny_path($p));
"#;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Segment {
    Key(String),
    Wildcard,
}

/// A validated dot-separated annotation path supporting `*` segment wildcards and
/// JSON-quoted literal keys (e.g. `value`, `*.policy_exceptions`, `"com.example".flag`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AnnotationPath {
    segments: Vec<Segment>,
}

impl AnnotationPath {
    fn is_root_wildcard(&self) -> bool {
        self.segments.len() == 1 && self.segments[0] == Segment::Wildcard
    }

    fn to_json_value(&self) -> serde_json::Value {
        serde_json::Value::Array(
            self.segments
                .iter()
                .map(|seg| match seg {
                    Segment::Key(key) => serde_json::Value::String(key.clone()),
                    Segment::Wildcard => serde_json::Value::Null,
                })
                .collect(),
        )
    }
}

fn is_bare_segment_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn invalid_path(path: &str, error: impl Into<String>) -> Error {
    Error::InvalidAnnotationPath {
        path: path.to_owned(),
        error: error.into(),
    }
}

fn find_closing_quote(input: &str) -> Option<usize> {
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

impl FromStr for AnnotationPath {
    type Err = Error;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        if input.is_empty() {
            return Err(invalid_path(input, "path must not be empty"));
        }
        if input == "." {
            return Err(invalid_path(
                input,
                "path must not start with '.' (use '*' to match all annotations)",
            ));
        }
        if input.starts_with('.') {
            return Err(invalid_path(
                input,
                "path must not start with '.' (omit the leading dot, e.g. 'value')",
            ));
        }

        let mut segments = Vec::new();
        let mut rest = input;

        loop {
            if rest.starts_with('.') {
                return Err(invalid_path(input, "empty path segment (consecutive '.')"));
            }

            let after = if rest.starts_with('"') {
                let close_idx = find_closing_quote(rest)
                    .ok_or_else(|| invalid_path(input, "unterminated quoted segment"))?;
                let quoted = &rest[..=close_idx];
                let key = serde_json::from_str::<String>(quoted).map_err(|e| {
                    invalid_path(input, format!("invalid quoted segment {quoted}: {e}"))
                })?;
                segments.push(Segment::Key(key));
                &rest[close_idx + 1..]
            } else {
                let (seg, remainder) = match rest.find('.') {
                    Some(dot_idx) => (&rest[..dot_idx], &rest[dot_idx..]),
                    None => (rest, ""),
                };
                if seg.is_empty() {
                    return Err(invalid_path(input, "empty path segment (consecutive '.')"));
                }
                if seg == "*" {
                    segments.push(Segment::Wildcard);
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
                    segments.push(Segment::Key(seg.to_owned()));
                }
                remainder
            };

            if segments.len() > MAX_PATH_SEGMENTS {
                return Err(invalid_path(
                    input,
                    format!("path exceeds maximum depth of {MAX_PATH_SEGMENTS} segments"),
                ));
            }

            if after.is_empty() {
                break;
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
                f.write_str(".")?;
            }
            match seg {
                Segment::Wildcard => f.write_str("*")?,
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
enum FilterMode {
    StripAll,
    KeepAll,
    Jq(CompiledObjectFilter),
}

/// Compiled allowlist/denylist annotation filter backed by `jaq-core`.
#[derive(Debug)]
pub struct AnnotationFilter {
    mode: FilterMode,
}

fn parse_and_dedup<S: AsRef<str>>(paths: &[S]) -> Result<Vec<AnnotationPath>, Error> {
    let mut seen = HashSet::with_capacity(paths.len());
    let mut out = Vec::with_capacity(paths.len());
    for raw in paths {
        let parsed = AnnotationPath::from_str(raw.as_ref())?;
        if seen.insert(parsed.clone()) {
            out.push(parsed);
        }
    }
    Ok(out)
}

fn encode_paths(paths: &[AnnotationPath]) -> Result<String, Error> {
    let value = serde_json::Value::Array(paths.iter().map(AnnotationPath::to_json_value).collect());
    serde_json::to_string(&value)
        .map_err(|e| Error::InternalError(format!("failed to encode annotation paths: {e}")))
}

impl AnnotationFilter {
    /// Compiles sequential allowlist layers followed by a denylist into a pure filter.
    ///
    /// All paths in every layer and in `deny` are validated before applying fast paths.
    /// An empty `allow_layers` slice or any empty allow layer strips all annotations.
    pub fn compile<S: AsRef<str>>(allow_layers: &[&[S]], deny: &[S]) -> Result<Self, Error> {
        let parsed_allow: Vec<Vec<AnnotationPath>> = allow_layers
            .iter()
            .map(|layer| parse_and_dedup(layer))
            .collect::<Result<Vec<_>, _>>()?;
        let parsed_deny = parse_and_dedup(deny)?;

        if parsed_allow.is_empty()
            || parsed_allow.iter().any(Vec::is_empty)
            || parsed_deny.iter().any(AnnotationPath::is_root_wildcard)
        {
            return Ok(Self {
                mode: FilterMode::StripAll,
            });
        }

        let effective_allow: Vec<&[AnnotationPath]> = parsed_allow
            .iter()
            .filter(|layer| !layer.iter().any(AnnotationPath::is_root_wildcard))
            .map(Vec::as_slice)
            .collect();

        if effective_allow.is_empty() && parsed_deny.is_empty() {
            return Ok(Self {
                mode: FilterMode::KeepAll,
            });
        }

        let mut expr = String::new();
        if !effective_allow.is_empty() {
            expr.push_str(ALLOW_JQ_DEFS);
        }
        if !parsed_deny.is_empty() {
            expr.push_str(DENY_JQ_DEFS);
        }

        let mut stages =
            Vec::with_capacity(effective_allow.len() + usize::from(!parsed_deny.is_empty()));
        for layer in &effective_allow {
            stages.push(format!("allow_paths({})", encode_paths(layer)?));
        }
        if !parsed_deny.is_empty() {
            stages.push(format!("deny_paths({})", encode_paths(&parsed_deny)?));
        }
        expr.push_str(&stages.join(" | "));

        let compiled = CompiledObjectFilter::compile(&expr)?;
        Ok(Self {
            mode: FilterMode::Jq(compiled),
        })
    }

    /// Returns `true` when this filter unconditionally removes all annotations.
    #[must_use]
    pub fn is_strip_all(&self) -> bool {
        matches!(self.mode, FilterMode::StripAll)
    }

    /// Returns `true` when this filter unconditionally leaves all annotations unchanged.
    #[must_use]
    pub fn is_keep_all(&self) -> bool {
        matches!(self.mode, FilterMode::KeepAll)
    }

    /// Applies this filter to `annotations` in place.
    pub fn apply_annotations(
        &self,
        annotations: &mut BTreeMap<String, YamlValue>,
    ) -> Result<(), Error> {
        match &self.mode {
            FilterMode::StripAll => {
                annotations.clear();
                Ok(())
            }
            FilterMode::KeepAll => Ok(()),
            FilterMode::Jq(filter) => filter.apply_annotations(annotations),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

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
        let cases = [
            ("value", "value"),
            ("foo_bar-2", "foo_bar-2"),
            ("a.b.c", "a.b.c"),
            ("*", "*"),
            ("*.policy_exceptions", "*.policy_exceptions"),
            ("a.*", "a.*"),
            ("a.*.b", "a.*.b"),
            ("\"com.example\".flag", "\"com.example\".flag"),
            ("\"*\"", "\"*\""),
            ("\"\"", "\"\""),
            ("\"héllo\".\"a b\"", "\"héllo\".\"a b\""),
            ("\"a\\\"b\\\\c\"", "\"a\\\"b\\\\c\""),
            ("\"\\\\(halt)\"", "\"\\\\(halt)\""),
        ];

        for (raw, expected_display) in cases {
            let parsed = AnnotationPath::from_str(raw)
                .unwrap_or_else(|e| panic!("expected `{raw}` to parse: {e}"));
            let rendered = parsed.to_string();
            assert_eq!(rendered, expected_display, "display mismatch for `{raw}`");
            let reparsed = AnnotationPath::from_str(&rendered)
                .unwrap_or_else(|e| panic!("expected `{rendered}` to reparse: {e}"));
            assert_eq!(parsed, reparsed);
        }
    }

    #[test]
    fn reject_invalid_paths() {
        let too_deep = vec!["a"; MAX_PATH_SEGMENTS + 1].join(".");
        let invalid = [
            "",
            "   ",
            ".",
            ".value",
            "value.",
            "a..b",
            "**",
            "foo*",
            "*bar",
            "a|b",
            "a;b",
            "a[0]",
            "a b",
            "\"unterminated",
            "\"a\"b",
            "\"\\(halt)\"",
            too_deep.as_str(),
        ];

        for raw in invalid {
            let err = AnnotationPath::from_str(raw)
                .expect_err(&format!("expected `{raw}` to be rejected"));
            assert!(
                matches!(err, Error::InvalidAnnotationPath { .. }),
                "unexpected error for `{raw}`: {err:?}"
            );
        }
    }

    #[test]
    fn fast_paths_and_eager_deny_validation() {
        let empty_layers: &[&[&str]] = &[];
        let f = AnnotationFilter::compile(empty_layers, &["markdown"]).expect("compile");
        assert!(f.is_strip_all());
        assert_eq!(apply_json(&f, sample_annotations()), json!({}));

        let err = AnnotationFilter::compile(empty_layers, &[".bad"])
            .expect_err("invalid deny must fail even when allow is empty");
        assert!(matches!(err, Error::InvalidAnnotationPath { .. }));

        let f_empty_allow =
            AnnotationFilter::compile(&[&[][..], &["*"][..]], &[]).expect("compile");
        assert!(f_empty_allow.is_strip_all());

        let f_keep = AnnotationFilter::compile(&[&["*"][..]], &[]).expect("compile");
        assert!(f_keep.is_keep_all());
        assert_eq!(
            apply_json(&f_keep, sample_annotations()),
            sample_annotations()
        );

        let f_deny_all = AnnotationFilter::compile(&[&["*"][..]], &["*"]).expect("compile");
        assert!(f_deny_all.is_strip_all());
        assert_eq!(apply_json(&f_deny_all, sample_annotations()), json!({}));
    }

    #[test]
    fn allow_semantics_missing_null_empty_and_overlap() {
        let f = AnnotationFilter::compile(
            &[&[
                "value.unbounded_size",
                "value.internal",
                "missing.nested",
                "nullable",
                "empty_obj",
                "\"com.example\".flag",
            ][..]],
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
            AnnotationFilter::compile(&[&["value", "value.unbounded_size"][..]], &[])
                .expect("compile");
        let child_first = AnnotationFilter::compile(&[&["value.unbounded_size", "value"][..]], &[])
            .expect("compile");
        let expected = json!({
            "value": {
                "unbounded_size": true,
                "internal": true,
                "policy_exceptions": ["a"],
            }
        });
        assert_eq!(apply_json(&parent_first, sample_annotations()), expected);
        assert_eq!(apply_json(&child_first, sample_annotations()), expected);
    }

    #[test]
    fn non_object_intermediates_never_error() {
        let f_allow = AnnotationFilter::compile(
            &[&[
                "markdown.sub",
                "tags.sub",
                "count.sub",
                "flag.sub",
                "nullable.sub",
                "*.unbounded_size",
                "tags.*",
                "nested_empty.empty_child.*",
            ][..]],
            &[],
        )
        .expect("compile");
        assert_eq!(
            apply_json(&f_allow, sample_annotations()),
            json!({
                "value": { "unbounded_size": true }
            })
        );

        let f_deny = AnnotationFilter::compile(
            &[&["*"][..]],
            &["markdown.sub", "tags.sub", "count.sub", "nullable.sub"],
        )
        .expect("compile");
        assert_eq!(
            apply_json(&f_deny, sample_annotations()),
            sample_annotations()
        );
    }

    #[test]
    fn wildcards_and_quoted_literal_star() {
        let f_wild = AnnotationFilter::compile(&[&["*.policy_exceptions"][..]], &[]).expect("c");
        assert_eq!(
            apply_json(&f_wild, sample_annotations()),
            json!({
                "value": { "policy_exceptions": ["a"] },
                "code_generation": { "policy_exceptions": ["b"] },
                "only_exc": { "policy_exceptions": ["c"] },
            })
        );

        let f_lit_star = AnnotationFilter::compile(&[&["\"*\""][..]], &[]).expect("c");
        assert_eq!(
            apply_json(&f_lit_star, sample_annotations()),
            json!({ "*": { "literal": 1 } })
        );

        let f_nested_wild = AnnotationFilter::compile(&[&["a.*.keep"][..]], &[]).expect("c");
        assert_eq!(
            apply_json(
                &f_nested_wild,
                json!({
                    "a": {
                        "x": { "keep": 1, "drop": 2 },
                        "y": { "drop": 3 },
                        "z": "scalar",
                    }
                })
            ),
            json!({ "a": { "x": { "keep": 1 } } })
        );
    }

    #[test]
    fn multi_layer_narrowing() {
        let cases: &[(&[&[&str]], Value)] = &[
            (
                &[&["value", "code_generation"], &["value"]],
                json!({
                    "value": {
                        "unbounded_size": true,
                        "internal": true,
                        "policy_exceptions": ["a"],
                    }
                }),
            ),
            (
                &[&["value"], &["value.unbounded_size"]],
                json!({ "value": { "unbounded_size": true } }),
            ),
            (
                &[&["value.unbounded_size"], &["value"]],
                json!({ "value": { "unbounded_size": true } }),
            ),
            (
                &[&["*.policy_exceptions"], &["value"]],
                json!({ "value": { "policy_exceptions": ["a"] } }),
            ),
            (&[&["value"], &["markdown"]], json!({})),
            (
                &[&["*"], &["value.unbounded_size"]],
                json!({ "value": { "unbounded_size": true } }),
            ),
            (
                &[&["value.unbounded_size"], &["*"]],
                json!({ "value": { "unbounded_size": true } }),
            ),
        ];

        for (layers, expected) in cases {
            let f = AnnotationFilter::compile(layers, &[]).expect("compile");
            assert_eq!(
                apply_json(&f, sample_annotations()),
                *expected,
                "mismatch for layers {layers:?}"
            );
        }
    }

    #[test]
    fn deny_prunes_emptied_parents_without_touching_preexisting_empty_objects() {
        let f = AnnotationFilter::compile(
            &[&["*"][..]],
            &[
                "*.policy_exceptions",
                "a.b.c",
                "keep_sibling.b.c",
                "nested_empty.empty_child.missing",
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
        let f = AnnotationFilter::compile(&[&["\"\\\\(halt)\""][..]], &[]).expect("compile");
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
