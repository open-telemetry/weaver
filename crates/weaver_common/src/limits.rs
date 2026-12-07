// SPDX-License-Identifier: Apache-2.0

//! Configurable resource and execution count limits shared across crates.

use std::borrow::Cow;
use std::fmt::Display;
use std::str::FromStr;

use schemars::{json_schema, JsonSchema, Schema, SchemaGenerator};
use serde::{de, Deserialize, Deserializer, Serialize, Serializer};

/// Default maximum number of warnings propagated from dependency loading.
pub const DEFAULT_MAX_DEPENDENCY_WARNINGS: usize = 10_000;

/// Parses a non-negative count limit string (`"unlimited"`, `"none"`, `"0"` -> `None`; positive integer -> `Some(n)`).
pub(crate) fn parse_count_limit(s: &str, label: &str) -> Result<Option<usize>, String> {
    let trimmed = s.trim();
    if trimmed.eq_ignore_ascii_case("unlimited") || trimmed.eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    let count: usize = trimmed.parse().map_err(|_| {
        format!("invalid {label} '{s}': expected a non-negative integer or 'unlimited'")
    })?;
    Ok((count != 0).then_some(count))
}

fn serialize_count_limit<S: Serializer>(
    value: Option<usize>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match value {
        Some(count) => match u64::try_from(count) {
            Ok(v) => serializer.serialize_u64(v),
            Err(_) => serializer.serialize_str(&count.to_string()),
        },
        None => serializer.serialize_str("unlimited"),
    }
}

fn deserialize_count_limit<'de, D: Deserializer<'de>>(
    deserializer: D,
    label: &'static str,
) -> Result<Option<usize>, D::Error> {
    struct CountVisitor {
        label: &'static str,
    }

    impl de::Visitor<'_> for CountVisitor {
        type Value = Option<usize>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a non-negative integer or 'unlimited'")
        }

        fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
            if v == 0 {
                return Ok(None);
            }
            let count = usize::try_from(v)
                .map_err(|_| E::custom(format!("{} exceeds usize::MAX", self.label)))?;
            Ok(Some(count))
        }

        fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
            if v < 0 {
                return Err(E::custom(format!("{} cannot be negative", self.label)));
            }
            self.visit_u64(v as u64)
        }

        fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
            parse_count_limit(v, self.label).map_err(E::custom)
        }
    }

    deserializer.deserialize_any(CountVisitor { label })
}

fn count_limit_json_schema() -> Schema {
    json_schema!({
        "oneOf": [
            { "type": "integer", "minimum": 0 },
            { "type": "string", "enum": ["unlimited", "none"] }
        ]
    })
}

/// Configurable cap on warnings propagated across dependency loading.
///
/// `None` disables the limit (unlimited). Accepts non-negative integers or
/// `"unlimited"` / `"none"` / `0` to disable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DependencyWarningLimit(pub Option<usize>);

impl DependencyWarningLimit {
    /// Returns the dependency warning cap, or `None` when unlimited.
    #[must_use]
    pub const fn as_count(self) -> Option<usize> {
        self.0
    }
}

impl Default for DependencyWarningLimit {
    fn default() -> Self {
        Self(Some(DEFAULT_MAX_DEPENDENCY_WARNINGS))
    }
}

impl Display for DependencyWarningLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            Some(count) => write!(f, "{count}"),
            None => f.write_str("unlimited"),
        }
    }
}

impl FromStr for DependencyWarningLimit {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        parse_count_limit(s, "dependency warning limit").map(Self)
    }
}

impl Serialize for DependencyWarningLimit {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize_count_limit(self.0, serializer)
    }
}

impl<'de> Deserialize<'de> for DependencyWarningLimit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_count_limit(deserializer, "dependency warning limit").map(Self)
    }
}

impl JsonSchema for DependencyWarningLimit {
    fn schema_name() -> Cow<'static, str> {
        "DependencyWarningLimit".into()
    }

    fn schema_id() -> Cow<'static, str> {
        concat!(module_path!(), "::DependencyWarningLimit").into()
    }

    fn json_schema(_gen: &mut SchemaGenerator) -> Schema {
        count_limit_json_schema()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dependency_warning_limit_parsing_and_serde() {
        assert_eq!(
            DependencyWarningLimit::default().as_count(),
            Some(DEFAULT_MAX_DEPENDENCY_WARNINGS)
        );
        assert_eq!(
            DependencyWarningLimit(Some(42)).to_string(),
            "42".to_owned()
        );
        assert_eq!(
            DependencyWarningLimit(None).to_string(),
            "unlimited".to_owned()
        );

        assert_eq!(
            "25000"
                .parse::<DependencyWarningLimit>()
                .unwrap()
                .as_count(),
            Some(25_000)
        );
        assert_eq!(
            "0".parse::<DependencyWarningLimit>().unwrap().as_count(),
            None
        );
        assert_eq!(
            "unlimited"
                .parse::<DependencyWarningLimit>()
                .unwrap()
                .as_count(),
            None
        );
        assert_eq!(
            "UnLiMiTeD"
                .parse::<DependencyWarningLimit>()
                .unwrap()
                .as_count(),
            None
        );
        assert_eq!(
            "NONE".parse::<DependencyWarningLimit>().unwrap().as_count(),
            None
        );
        assert!("abc".parse::<DependencyWarningLimit>().is_err());
        assert!("-1".parse::<DependencyWarningLimit>().is_err());

        assert_eq!(
            serde_json::to_value(DependencyWarningLimit(Some(42))).unwrap(),
            serde_json::json!(42)
        );
        assert_eq!(
            serde_json::to_value(DependencyWarningLimit(None)).unwrap(),
            serde_json::json!("unlimited")
        );

        let from_int: DependencyWarningLimit = serde_json::from_str("42").unwrap();
        assert_eq!(from_int.as_count(), Some(42));
        let from_zero: DependencyWarningLimit = serde_json::from_str("0").unwrap();
        assert_eq!(from_zero.as_count(), None);
        let from_str_unlimited: DependencyWarningLimit =
            serde_json::from_str("\"unlimited\"").unwrap();
        assert_eq!(from_str_unlimited.as_count(), None);
        let from_str_none: DependencyWarningLimit = serde_json::from_str("\"none\"").unwrap();
        assert_eq!(from_str_none.as_count(), None);

        assert!(serde_json::from_str::<DependencyWarningLimit>("-1").is_err());
        assert!(serde_json::from_str::<DependencyWarningLimit>("true").is_err());
        assert!(serde_json::from_str::<DependencyWarningLimit>("null").is_err());

        let schema = schemars::schema_for!(DependencyWarningLimit);
        let schema_json = serde_json::to_value(&schema).unwrap();
        assert_eq!(
            schema_json["oneOf"][1]["enum"],
            serde_json::json!(["unlimited", "none"])
        );
        assert_eq!(
            DependencyWarningLimit::schema_name(),
            "DependencyWarningLimit"
        );
        assert!(DependencyWarningLimit::schema_id().ends_with("::DependencyWarningLimit"));
    }
}
