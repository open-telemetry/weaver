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

/// Configurable non-negative item count limit (e.g. for result, error, or entry bounds).
///
/// `None` disables the limit (unlimited). Accepts positive integers,
/// or `"unlimited"` / `"none"` / `0` to disable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CountLimit(pub Option<usize>);

impl CountLimit {
    /// Returns the limit count, or `None` when unlimited.
    #[must_use]
    pub const fn as_count(self) -> Option<usize> {
        self.0
    }

    /// Returns `true` when the limit is disabled (unlimited).
    #[must_use]
    pub const fn is_unlimited(self) -> bool {
        self.0.is_none()
    }
}

impl Display for CountLimit {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            Some(count) => write!(f, "{count}"),
            None => f.write_str("unlimited"),
        }
    }
}

impl FromStr for CountLimit {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        if trimmed.eq_ignore_ascii_case("unlimited") || trimmed.eq_ignore_ascii_case("none") {
            return Ok(Self(None));
        }

        let count: usize = trimmed.parse().map_err(|_| {
            format!("invalid count limit '{s}': expected a non-negative integer or 'unlimited'")
        })?;
        Ok(Self(if count == 0 { None } else { Some(count) }))
    }
}

impl Serialize for CountLimit {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Some(count) => match u64::try_from(count) {
                Ok(n) => serializer.serialize_u64(n),
                Err(_) => serializer.serialize_str(&count.to_string()),
            },
            None => serializer.serialize_str("unlimited"),
        }
    }
}

impl<'de> Deserialize<'de> for CountLimit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct LimitVisitor;

        impl de::Visitor<'_> for LimitVisitor {
            type Value = CountLimit;

            fn expecting(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
                f.write_str("a non-negative integer or 'unlimited'")
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                let count =
                    usize::try_from(v).map_err(|_| E::custom("count limit overflows usize"))?;
                Ok(CountLimit(if count == 0 { None } else { Some(count) }))
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                if v < 0 {
                    return Err(E::custom("count limit cannot be negative"));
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

impl JsonSchema for CountLimit {
    fn schema_name() -> Cow<'static, str> {
        "CountLimit".into()
    }

    fn schema_id() -> Cow<'static, str> {
        concat!(module_path!(), "::CountLimit").into()
    }

    fn json_schema(_gen: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "oneOf": [
                { "type": "integer", "minimum": 0 },
                { "type": "string", "enum": ["unlimited", "none"] }
            ]
        })
    }
}

/// Configurable byte-size limit (e.g. for downloads, archives, queries, or filter outputs).
///
/// `None` disables the limit (unlimited). Accepts integer bytes, size strings
/// with units (`B`, `K`/`KiB`, `KB`, `M`/`MiB`, `MB`, `G`/`GiB`, `GB`, `T`/`TiB`, `TB`),
/// or `"unlimited"` / `"none"` / `0` to disable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteSizeLimit(pub Option<u64>);

impl ByteSizeLimit {
    /// Returns the limit in bytes, or `None` when unlimited.
    #[must_use]
    pub const fn as_bytes(self) -> Option<u64> {
        self.0
    }

    /// Returns `true` when the limit is disabled (unlimited).
    #[must_use]
    pub const fn is_unlimited(self) -> bool {
        self.0.is_none()
    }
}

impl Default for ByteSizeLimit {
    fn default() -> Self {
        Self(Some(crate::vdir::DEFAULT_MAX_VDIR_SIZE_BYTES))
    }
}

impl Display for ByteSizeLimit {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            Some(bytes) => write!(f, "{bytes}"),
            None => f.write_str("unlimited"),
        }
    }
}

impl FromStr for ByteSizeLimit {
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
                "invalid size limit '{s}': expected a non-negative integer, byte size (e.g. '512MiB', '1GiB'), or 'unlimited'"
            ));
        }
        let value: u64 = num_part
            .parse()
            .map_err(|e| format!("invalid size limit '{s}': {e}"))?;

        let unit = unit_part.trim().to_ascii_lowercase();
        let multiplier: u64 = match unit.as_str() {
            "" | "b" => 1,
            "k" | "kib" => 1024,
            "kb" => 1000,
            "m" | "mib" => 1024 * 1024,
            "mb" => 1000 * 1000,
            "g" | "gib" => 1024 * 1024 * 1024,
            "gb" => 1000 * 1000 * 1000,
            "t" | "tib" => 1024 * 1024 * 1024 * 1024,
            "tb" => 1000 * 1000 * 1000 * 1000,
            _ => {
                return Err(format!(
                    "invalid size unit '{unit_part}' in '{s}': expected B, KB, KiB, MB, MiB, GB, GiB, TB, or TiB"
                ));
            }
        };

        let bytes = value
            .checked_mul(multiplier)
            .ok_or_else(|| format!("size limit '{s}' overflows u64"))?;
        if bytes == 0 {
            Ok(Self(None))
        } else {
            Ok(Self(Some(bytes)))
        }
    }
}

impl Serialize for ByteSizeLimit {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Some(bytes) => serializer.serialize_u64(bytes),
            None => serializer.serialize_str("unlimited"),
        }
    }
}

impl<'de> Deserialize<'de> for ByteSizeLimit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct LimitVisitor;

        impl de::Visitor<'_> for LimitVisitor {
            type Value = ByteSizeLimit;

            fn expecting(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
                f.write_str(
                    "a non-negative integer, a byte-size string (e.g. '512MiB'), or 'unlimited'",
                )
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(ByteSizeLimit(if v == 0 { None } else { Some(v) }))
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                if v < 0 {
                    return Err(E::custom("size limit cannot be negative"));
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

impl JsonSchema for ByteSizeLimit {
    fn schema_name() -> Cow<'static, str> {
        "ByteSizeLimit".into()
    }

    fn schema_id() -> Cow<'static, str> {
        concat!(module_path!(), "::ByteSizeLimit").into()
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
    fn count_limit_accessors_and_display() {
        let limited = CountLimit(Some(42));
        assert_eq!(limited.as_count(), Some(42));
        assert!(!limited.is_unlimited());
        assert_eq!(limited.to_string(), "42");

        let unlimited = CountLimit(None);
        assert_eq!(unlimited.as_count(), None);
        assert!(unlimited.is_unlimited());
        assert_eq!(unlimited.to_string(), "unlimited");
    }

    #[test]
    fn count_limit_from_str() {
        assert_eq!("42".parse::<CountLimit>().unwrap().as_count(), Some(42));
        assert_eq!(
            "  100  ".parse::<CountLimit>().unwrap().as_count(),
            Some(100)
        );
        for raw in ["unlimited", "UNLIMITED", "none", "None", "0", " 0 "] {
            assert_eq!(
                raw.parse::<CountLimit>().unwrap().as_count(),
                None,
                "expected None for {raw}"
            );
        }

        assert!("".parse::<CountLimit>().is_err());
        assert!("abc".parse::<CountLimit>().is_err());
        assert!("-1".parse::<CountLimit>().is_err());
        assert!("999999999999999999999999999999"
            .parse::<CountLimit>()
            .is_err());
    }

    #[test]
    fn count_limit_serde_and_json_schema() {
        // Serialize
        let int_val = CountLimit(Some(2500));
        assert_eq!(serde_json::to_string(&int_val).unwrap(), "2500");
        assert_eq!(
            serde_json::to_string(&CountLimit(None)).unwrap(),
            "\"unlimited\""
        );

        // Deserialize u64 (positive & zero), i64 (positive & negative), str, and invalid types
        assert_eq!(
            serde_json::from_str::<CountLimit>("2500").unwrap(),
            CountLimit(Some(2500))
        );
        assert_eq!(
            serde_json::from_str::<CountLimit>("0").unwrap(),
            CountLimit(None)
        );
        assert_eq!(
            serde_json::from_str::<CountLimit>("\"unlimited\"").unwrap(),
            CountLimit(None)
        );
        assert_eq!(
            serde_json::from_str::<CountLimit>("\"NONE\"").unwrap(),
            CountLimit(None)
        );
        assert_eq!(
            serde_json::from_str::<CountLimit>("\"123\"").unwrap(),
            CountLimit(Some(123))
        );
        assert_eq!(
            CountLimit::deserialize(12_i64.into_deserializer())
                .map_err(|e: serde_json::Error| e)
                .unwrap(),
            CountLimit(Some(12))
        );
        assert_eq!(
            CountLimit::deserialize(0_i64.into_deserializer())
                .map_err(|e: serde_json::Error| e)
                .unwrap(),
            CountLimit(None)
        );
        assert!(CountLimit::deserialize((-1_i64).into_deserializer())
            .map_err(|e: serde_json::Error| e)
            .is_err());
        assert!(serde_json::from_str::<CountLimit>("-1").is_err());
        assert!(serde_json::from_str::<CountLimit>("null").is_err());
        assert!(serde_json::from_str::<CountLimit>("true").is_err());
        assert!(serde_json::from_str::<CountLimit>("\"bad\"").is_err());

        // JsonSchema
        assert_eq!(CountLimit::schema_name(), "CountLimit");
        assert!(CountLimit::schema_id().ends_with("::CountLimit"));
        let schema = schemars::schema_for!(CountLimit);
        let value = serde_json::to_value(schema).unwrap();
        assert_eq!(
            value["oneOf"],
            serde_json::json!([
                { "type": "integer", "minimum": 0 },
                { "type": "string", "enum": ["unlimited", "none"] }
            ])
        );
    }

    #[test]
    fn byte_size_limit_default_accessors_and_display() {
        let default = ByteSizeLimit::default();
        assert_eq!(
            default.as_bytes(),
            Some(crate::vdir::DEFAULT_MAX_VDIR_SIZE_BYTES)
        );
        assert!(!default.is_unlimited());
        assert_eq!(
            default.to_string(),
            crate::vdir::DEFAULT_MAX_VDIR_SIZE_BYTES.to_string()
        );

        let unlimited = ByteSizeLimit(None);
        assert_eq!(unlimited.as_bytes(), None);
        assert!(unlimited.is_unlimited());
        assert_eq!(unlimited.to_string(), "unlimited");
    }

    #[test]
    fn byte_size_limit_from_str() {
        assert_eq!(
            "512".parse::<ByteSizeLimit>().unwrap().as_bytes(),
            Some(512)
        );
        assert_eq!(
            "512B".parse::<ByteSizeLimit>().unwrap().as_bytes(),
            Some(512)
        );
        assert_eq!(
            "4KiB".parse::<ByteSizeLimit>().unwrap().as_bytes(),
            Some(4 * 1024)
        );
        assert_eq!(
            "4KB".parse::<ByteSizeLimit>().unwrap().as_bytes(),
            Some(4_000)
        );
        assert_eq!(
            "512MiB".parse::<ByteSizeLimit>().unwrap().as_bytes(),
            Some(512 * 1024 * 1024)
        );
        assert_eq!(
            "10MB".parse::<ByteSizeLimit>().unwrap().as_bytes(),
            Some(10_000_000)
        );
        assert_eq!(
            "2GiB".parse::<ByteSizeLimit>().unwrap().as_bytes(),
            Some(2 * 1024 * 1024 * 1024)
        );
        assert_eq!(
            "2GB".parse::<ByteSizeLimit>().unwrap().as_bytes(),
            Some(2_000_000_000)
        );
        assert_eq!(
            "1TiB".parse::<ByteSizeLimit>().unwrap().as_bytes(),
            Some(1024 * 1024 * 1024 * 1024)
        );
        assert_eq!(
            "1TB".parse::<ByteSizeLimit>().unwrap().as_bytes(),
            Some(1_000_000_000_000)
        );

        for raw in ["unlimited", "UNLIMITED", "none", "None", "0", "0MiB"] {
            assert_eq!(
                raw.parse::<ByteSizeLimit>().unwrap().as_bytes(),
                None,
                "expected None for {raw}"
            );
        }

        assert!("".parse::<ByteSizeLimit>().is_err());
        assert!("invalid".parse::<ByteSizeLimit>().is_err());
        assert!("10XB".parse::<ByteSizeLimit>().is_err());
        assert!("-1".parse::<ByteSizeLimit>().is_err());
        assert!("999999999999999999999999".parse::<ByteSizeLimit>().is_err());
        assert!("18446744073709551615MiB".parse::<ByteSizeLimit>().is_err());
    }

    #[test]
    fn byte_size_limit_serde_and_json_schema() {
        assert_eq!(
            serde_json::to_string(&ByteSizeLimit(Some(4096))).unwrap(),
            "4096"
        );
        assert_eq!(
            serde_json::to_string(&ByteSizeLimit(None)).unwrap(),
            "\"unlimited\""
        );

        assert_eq!(
            serde_json::from_str::<ByteSizeLimit>("4096").unwrap(),
            ByteSizeLimit(Some(4096))
        );
        assert_eq!(
            serde_json::from_str::<ByteSizeLimit>("0").unwrap(),
            ByteSizeLimit(None)
        );
        assert_eq!(
            serde_json::from_str::<ByteSizeLimit>("\"64MiB\"").unwrap(),
            ByteSizeLimit(Some(64 * 1024 * 1024))
        );
        assert_eq!(
            serde_json::from_str::<ByteSizeLimit>("\"unlimited\"").unwrap(),
            ByteSizeLimit(None)
        );
        assert_eq!(
            ByteSizeLimit::deserialize(2048_i64.into_deserializer())
                .map_err(|e: serde_json::Error| e)
                .unwrap(),
            ByteSizeLimit(Some(2048))
        );
        assert!(ByteSizeLimit::deserialize((-1_i64).into_deserializer())
            .map_err(|e: serde_json::Error| e)
            .is_err());
        assert!(serde_json::from_str::<ByteSizeLimit>("-1").is_err());
        assert!(serde_json::from_str::<ByteSizeLimit>("null").is_err());
        assert!(serde_json::from_str::<ByteSizeLimit>("true").is_err());
        assert!(serde_json::from_str::<ByteSizeLimit>("\"bad\"").is_err());

        assert_eq!(ByteSizeLimit::schema_name(), "ByteSizeLimit");
        assert!(ByteSizeLimit::schema_id().ends_with("::ByteSizeLimit"));
        let schema = schemars::schema_for!(ByteSizeLimit);
        let value = serde_json::to_value(schema).unwrap();
        assert!(value["oneOf"].is_array());
    }
}
