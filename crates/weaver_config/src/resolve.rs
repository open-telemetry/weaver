// SPDX-License-Identifier: Apache-2.0

//! Resolution configuration (`[resolve]` / `[resolution]` in `.weaver.toml`).
//!
//! Controls dependency resolution and schema URL overrides.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::Deserialize;
use weaver_common::limits::DependencyNfeLimit;

/// Resolution configuration — how dependencies and schema URLs are resolved.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, JsonSchema)]
#[serde(default)]
#[schemars(inline)]
pub struct ResolveConfig {
    /// Explicit overrides mapping a requested schema URL to an alternative
    /// directory, Git repository, or archive path.
    ///
    /// ```toml
    /// [resolve.schema_url_overrides]
    /// "https://opentelemetry.io/schemas/1.25.0" = "path/to/local/1.25.0"
    /// "https://opentelemetry.io/schemas/1.26.0" = "https://github.com/my-fork/semconv.git[model]"
    /// ```
    #[serde(default, alias = "overrides", alias = "dependency_overrides")]
    pub schema_url_overrides: BTreeMap<String, String>,

    /// Maximum number of non-fatal errors propagated across dependency loading.
    /// Accepts a positive integer or `"unlimited"` / `"none"` / `0` to disable.
    /// Defaults to `10000`.
    pub max_dependency_nfes: Option<DependencyNfeLimit>,
}

#[cfg(test)]
mod tests {
    use crate::WeaverConfig;

    #[test]
    fn test_parse_resolve_schema_url_overrides() {
        let toml = r#"
[resolve.schema_url_overrides]
"https://opentelemetry.io/schemas/1.25.0" = "path/to/local/1.25.0"
"https://opentelemetry.io/schemas/1.26.0" = "https://github.com/my-fork/semconv.git[model]"
"#;
        let config: WeaverConfig = toml::from_str(toml).expect("Failed to parse TOML");
        assert_eq!(config.resolve.schema_url_overrides.len(), 2);
        assert_eq!(
            config
                .resolve
                .schema_url_overrides
                .get("https://opentelemetry.io/schemas/1.25.0")
                .map(|s| s.as_str()),
            Some("path/to/local/1.25.0")
        );
        assert_eq!(
            config
                .resolve
                .schema_url_overrides
                .get("https://opentelemetry.io/schemas/1.26.0")
                .map(|s| s.as_str()),
            Some("https://github.com/my-fork/semconv.git[model]")
        );
    }

    #[test]
    fn test_parse_resolve_overrides_alias() {
        let toml = r#"
[resolve.overrides]
"https://opentelemetry.io/schemas/1.25.0" = "path/to/local/1.25.0"
"#;
        let config: WeaverConfig = toml::from_str(toml).expect("Failed to parse TOML");
        assert_eq!(
            config
                .resolve
                .schema_url_overrides
                .get("https://opentelemetry.io/schemas/1.25.0")
                .map(|s| s.as_str()),
            Some("path/to/local/1.25.0")
        );
    }

    #[test]
    fn test_parse_resolution_alias() {
        let toml = r#"
[resolution.schema_url_overrides]
"https://opentelemetry.io/schemas/1.25.0" = "path/to/local/1.25.0"
"#;
        let config: WeaverConfig = toml::from_str(toml).expect("Failed to parse TOML");
        assert_eq!(
            config
                .resolve
                .schema_url_overrides
                .get("https://opentelemetry.io/schemas/1.25.0")
                .map(|s| s.as_str()),
            Some("path/to/local/1.25.0")
        );
    }

    #[test]
    fn test_empty_resolve_config() {
        let config: WeaverConfig = toml::from_str("").expect("Failed to parse empty TOML");
        assert!(config.resolve.schema_url_overrides.is_empty());
        assert!(config.resolve.max_dependency_nfes.is_none());
    }

    #[test]
    fn test_parse_resolve_max_dependency_nfes() {
        let int_cfg: WeaverConfig = toml::from_str("[resolve]\nmax_dependency_nfes = 25000\n")
            .expect("Failed to parse integer max_dependency_nfes");
        assert_eq!(
            int_cfg
                .resolve
                .max_dependency_nfes
                .and_then(|l| l.as_count()),
            Some(25_000)
        );

        for raw in ["\"unlimited\"", "\"none\"", "0"] {
            let unlimited_cfg: WeaverConfig =
                toml::from_str(&format!("[resolve]\nmax_dependency_nfes = {raw}\n"))
                    .expect("Failed to parse unlimited max_dependency_nfes");
            assert_eq!(
                unlimited_cfg
                    .resolve
                    .max_dependency_nfes
                    .map(|l| l.as_count()),
                Some(None)
            );
        }
    }
}
