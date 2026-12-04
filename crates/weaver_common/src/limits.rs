// SPDX-License-Identifier: Apache-2.0

//! Configurable resource and execution count limits shared across crates.

use std::borrow::Cow;
use std::fmt::Display;
use std::str::FromStr;

use schemars::{json_schema, JsonSchema, Schema, SchemaGenerator};
use serde::{de, Deserialize, Deserializer, Serialize, Serializer};

/// Default maximum number of non-fatal errors propagated from dependency loading.
pub const DEFAULT_MAX_DEPENDENCY_NFES: usize = 10_000;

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
            { "type": "string" }
        ]
    })
}

/// Configurable cap on non-fatal errors propagated across dependency loading.
///
/// `None` disables the limit (unlimited). Accepts non-negative integers or
/// `"unlimited"` / `"none"` / `0` to disable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DependencyNfeLimit(pub Option<usize>);

impl DependencyNfeLimit {
    /// Returns the non-fatal error cap, or `None` when unlimited.
    #[must_use]
    pub const fn as_count(self) -> Option<usize> {
        self.0
    }
}

impl Default for DependencyNfeLimit {
    fn default() -> Self {
        Self(Some(DEFAULT_MAX_DEPENDENCY_NFES))
    }
}

impl Display for DependencyNfeLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            Some(count) => write!(f, "{count}"),
            None => f.write_str("unlimited"),
        }
    }
}

impl FromStr for DependencyNfeLimit {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        parse_count_limit(s, "dependency non-fatal error limit").map(Self)
    }
}

impl Serialize for DependencyNfeLimit {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize_count_limit(self.0, serializer)
    }
}

impl<'de> Deserialize<'de> for DependencyNfeLimit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_count_limit(deserializer, "dependency non-fatal error limit").map(Self)
    }
}

impl JsonSchema for DependencyNfeLimit {
    fn schema_name() -> Cow<'static, str> {
        "DependencyNfeLimit".into()
    }

    fn schema_id() -> Cow<'static, str> {
        concat!(module_path!(), "::DependencyNfeLimit").into()
    }

    fn json_schema(_gen: &mut SchemaGenerator) -> Schema {
        count_limit_json_schema()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dependency_nfe_limit_parsing_and_serde() {
        assert_eq!(
            DependencyNfeLimit::default().as_count(),
            Some(DEFAULT_MAX_DEPENDENCY_NFES)
        );
        assert_eq!(
            "25000".parse::<DependencyNfeLimit>().unwrap().as_count(),
            Some(25_000)
        );
        assert_eq!("0".parse::<DependencyNfeLimit>().unwrap().as_count(), None);
        assert_eq!(
            "unlimited"
                .parse::<DependencyNfeLimit>()
                .unwrap()
                .as_count(),
            None
        );
        assert_eq!(
            "NONE".parse::<DependencyNfeLimit>().unwrap().as_count(),
            None
        );
        assert!("abc".parse::<DependencyNfeLimit>().is_err());

        let from_int: DependencyNfeLimit = serde_json::from_str("42").unwrap();
        assert_eq!(from_int.as_count(), Some(42));
        let from_zero: DependencyNfeLimit = serde_json::from_str("0").unwrap();
        assert_eq!(from_zero.as_count(), None);
        let from_str_unlimited: DependencyNfeLimit = serde_json::from_str("\"unlimited\"").unwrap();
        assert_eq!(from_str_unlimited.as_count(), None);
        let negative: Result<DependencyNfeLimit, _> = serde_json::from_str("-1");
        assert!(negative.is_err());
    }
}
