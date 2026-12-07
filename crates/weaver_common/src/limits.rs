// SPDX-License-Identifier: Apache-2.0

//! Configurable resource limit types shared across Weaver crates.

use std::borrow::Cow;
use std::fmt::{Display, Formatter};
use std::str::FromStr;
use std::time::Duration;

use schemars::{json_schema, JsonSchema, Schema, SchemaGenerator};
use serde::{de, Deserialize, Deserializer, Serialize, Serializer};

/// Default wall-clock duration limit when none is explicitly configured (30 seconds).
pub const DEFAULT_DURATION_LIMIT: Duration = Duration::from_secs(30);

/// Default maximum number of warnings propagated from dependency loading.
pub const DEFAULT_MAX_DEPENDENCY_WARNINGS: usize = 10_000;

/// Configurable duration limit (e.g. for policy or evaluation timeouts).
///
/// `None` disables the limit (unlimited). Accepts duration strings
/// (e.g. `"30s"`, `"500ms"`, `"2m"`), non-negative integer seconds, or
/// `"unlimited"` / `"none"` / `0` to disable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DurationLimit(pub Option<Duration>);

impl DurationLimit {
    /// Returns the limit as a [`Duration`], or `None` when unlimited.
    #[must_use]
    pub const fn as_duration(self) -> Option<Duration> {
        self.0
    }

    /// Returns `true` when the limit is disabled (unlimited).
    #[must_use]
    pub const fn is_unlimited(self) -> bool {
        self.0.is_none()
    }
}

impl Default for DurationLimit {
    fn default() -> Self {
        Self(Some(DEFAULT_DURATION_LIMIT))
    }
}

impl Display for DurationLimit {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            Some(d) => {
                if d.subsec_nanos() == 0 {
                    write!(f, "{}s", d.as_secs())
                } else if d.subsec_nanos().is_multiple_of(1_000_000) {
                    write!(f, "{}ms", d.as_millis())
                } else if d.subsec_nanos().is_multiple_of(1_000) {
                    write!(f, "{}us", d.as_micros())
                } else {
                    write!(f, "{}ns", d.as_nanos())
                }
            }
            None => f.write_str("unlimited"),
        }
    }
}

impl FromStr for DurationLimit {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        if trimmed.eq_ignore_ascii_case("unlimited") || trimmed.eq_ignore_ascii_case("none") {
            return Ok(Self(None));
        }

        let split_idx = trimmed
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(trimmed.len());
        let (num_part, unit_part) = trimmed.split_at(split_idx);
        if num_part.is_empty() {
            return Err(format!(
                "invalid duration limit '{s}': expected a duration (e.g. '30s', '500ms', '2m'), integer seconds, or 'unlimited'"
            ));
        }
        let value: u64 = num_part
            .parse()
            .map_err(|e| format!("invalid duration limit '{s}': {e}"))?;

        let unit = unit_part.trim().to_ascii_lowercase();
        let duration = match unit.as_str() {
            "" | "s" | "sec" | "secs" | "second" | "seconds" => Duration::from_secs(value),
            "ms" | "msec" | "msecs" | "millisecond" | "milliseconds" => {
                Duration::from_millis(value)
            }
            "us" | "µs" | "usec" | "usecs" | "microsecond" | "microseconds" => {
                Duration::from_micros(value)
            }
            "ns" | "nsec" | "nsecs" | "nanosecond" | "nanoseconds" => Duration::from_nanos(value),
            "m" | "min" | "mins" | "minute" | "minutes" => value
                .checked_mul(60)
                .map(Duration::from_secs)
                .ok_or_else(|| format!("duration limit '{s}' overflows u64"))?,
            "h" | "hr" | "hrs" | "hour" | "hours" => value
                .checked_mul(3600)
                .map(Duration::from_secs)
                .ok_or_else(|| format!("duration limit '{s}' overflows u64"))?,
            _ => {
                return Err(format!(
                    "invalid duration unit '{unit_part}' in '{s}': expected ns, us, ms, s, m, h, or empty (seconds)"
                ));
            }
        };

        if duration.is_zero() {
            Ok(Self(None))
        } else {
            Ok(Self(Some(duration)))
        }
    }
}

impl Serialize for DurationLimit {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for DurationLimit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct LimitVisitor;

        impl de::Visitor<'_> for LimitVisitor {
            type Value = DurationLimit;

            fn expecting(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
                f.write_str(
                    "a non-negative integer (seconds), a duration string (e.g. '30s', '500ms', '2m'), or 'unlimited'",
                )
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(DurationLimit(if v == 0 {
                    None
                } else {
                    Some(Duration::from_secs(v))
                }))
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                if v < 0 {
                    return Err(E::custom("duration limit cannot be negative"));
                }
                self.visit_u64(v as u64)
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                v.parse().map_err(E::custom)
            }
        }

        deserializer.deserialize_any(LimitVisitor)
    }
}

impl JsonSchema for DurationLimit {
    fn schema_name() -> Cow<'static, str> {
        "DurationLimit".into()
    }

    fn schema_id() -> Cow<'static, str> {
        concat!(module_path!(), "::DurationLimit").into()
    }

    fn json_schema(_gen: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "oneOf": [
                { "type": "integer", "minimum": 0 },
                { "type": "string" }
            ]
        })
    }
}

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

        fn expecting(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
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
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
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
    use serde::de::IntoDeserializer;

    #[test]
    fn duration_limit_default_and_accessors() {
        let default = DurationLimit::default();
        assert_eq!(default.as_duration(), Some(DEFAULT_DURATION_LIMIT));
        assert!(!default.is_unlimited());

        let unlimited = DurationLimit(None);
        assert_eq!(unlimited.as_duration(), None);
        assert!(unlimited.is_unlimited());
    }

    #[test]
    fn duration_limit_parsing_and_formatting() {
        assert_eq!(
            DurationLimit::from_str("30s").unwrap().as_duration(),
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            DurationLimit::from_str("500ms").unwrap().as_duration(),
            Some(Duration::from_millis(500))
        );
        assert_eq!(
            DurationLimit::from_str("250us").unwrap().as_duration(),
            Some(Duration::from_micros(250))
        );
        assert_eq!(
            DurationLimit::from_str("250µs").unwrap().as_duration(),
            Some(Duration::from_micros(250))
        );
        assert_eq!(
            DurationLimit::from_str("123ns").unwrap().as_duration(),
            Some(Duration::from_nanos(123))
        );
        assert_eq!(
            DurationLimit::from_str("2m").unwrap().as_duration(),
            Some(Duration::from_secs(120))
        );
        assert_eq!(
            DurationLimit::from_str("1h").unwrap().as_duration(),
            Some(Duration::from_secs(3600))
        );
        assert_eq!(
            DurationLimit::from_str("45").unwrap().as_duration(),
            Some(Duration::from_secs(45))
        );
        for raw in ["unlimited", "UNLIMITED", "none", "0", "0s", "0ms"] {
            assert_eq!(
                DurationLimit::from_str(raw).unwrap().as_duration(),
                None,
                "expected None for {raw}"
            );
        }

        // Invalid strings and overflows
        assert!(DurationLimit::from_str("").is_err());
        assert!(DurationLimit::from_str("abc").is_err());
        assert!(DurationLimit::from_str("10weeks").is_err());
        assert!(DurationLimit::from_str("999999999999999999999s").is_err());
        assert!(DurationLimit::from_str("18446744073709551615m").is_err());
        assert!(DurationLimit::from_str("18446744073709551615h").is_err());

        // Display branches: s, ms, us, ns, unlimited
        assert_eq!(
            DurationLimit(Some(Duration::from_secs(30))).to_string(),
            "30s"
        );
        assert_eq!(
            DurationLimit(Some(Duration::from_millis(500))).to_string(),
            "500ms"
        );
        assert_eq!(
            DurationLimit(Some(Duration::from_micros(250))).to_string(),
            "250us"
        );
        assert_eq!(
            DurationLimit(Some(Duration::from_nanos(123))).to_string(),
            "123ns"
        );
        assert_eq!(DurationLimit(None).to_string(), "unlimited");
    }

    #[test]
    fn duration_limit_serde_and_json_schema() {
        // Serialize
        assert_eq!(
            serde_json::to_string(&DurationLimit(Some(Duration::from_secs(10)))).unwrap(),
            "\"10s\""
        );
        assert_eq!(
            serde_json::to_string(&DurationLimit(None)).unwrap(),
            "\"unlimited\""
        );

        // Deserialize u64 (positive & zero), str, negative i64, positive i64, and invalid types
        assert_eq!(
            serde_json::from_str::<DurationLimit>("45").unwrap(),
            DurationLimit(Some(Duration::from_secs(45)))
        );
        assert_eq!(
            serde_json::from_str::<DurationLimit>("0").unwrap(),
            DurationLimit(None)
        );
        assert_eq!(
            serde_json::from_str::<DurationLimit>("\"500ms\"").unwrap(),
            DurationLimit(Some(Duration::from_millis(500)))
        );
        assert_eq!(
            DurationLimit::deserialize(12_i64.into_deserializer())
                .map_err(|e: serde_json::Error| e)
                .unwrap(),
            DurationLimit(Some(Duration::from_secs(12)))
        );
        assert!(DurationLimit::deserialize((-1_i64).into_deserializer())
            .map_err(|e: serde_json::Error| e)
            .is_err());
        assert!(serde_json::from_str::<DurationLimit>("-1").is_err());
        assert!(serde_json::from_str::<DurationLimit>("null").is_err());
        assert!(serde_json::from_str::<DurationLimit>("true").is_err());
        assert!(serde_json::from_str::<DurationLimit>("\"bad\"").is_err());

        // JsonSchema
        assert_eq!(DurationLimit::schema_name(), "DurationLimit");
        assert!(DurationLimit::schema_id().ends_with("::DurationLimit"));
        let schema = schemars::schema_for!(DurationLimit);
        let value = serde_json::to_value(schema).unwrap();
        assert!(value["oneOf"].is_array());
    }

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
