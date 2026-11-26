// SPDX-License-Identifier: Apache-2.0

//! Configurable bounds for `jaq` filter evaluation.

use crate::limits::CountLimit;
use crate::vdir::ByteSizeLimit;

/// Default maximum number of output values a single `jaq` filter execution may yield.
pub const DEFAULT_MAX_JQ_RESULTS: usize = 100_000;

/// Default maximum cumulative serialized JSON bytes a single `jaq` filter execution may yield (128 MiB).
pub const DEFAULT_MAX_JQ_OUTPUT_BYTES: u64 = 128 * 1024 * 1024;

/// Default maximum number of runtime errors collected from a `jaq` filter stream before stopping.
pub const DEFAULT_MAX_JQ_ERRORS: usize = 1_000;

/// Optional overrides for [`JqLimits`] where `None` leaves the base setting unchanged.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JqOverrides {
    /// Override for maximum result count (`Some(CountLimit(None))` sets unlimited).
    pub max_results: Option<CountLimit>,
    /// Override for maximum output bytes (`Some(ByteSizeLimit(None))` sets unlimited).
    pub max_output_bytes: Option<ByteSizeLimit>,
    /// Override for maximum error count (`Some(CountLimit(None))` sets unlimited).
    pub max_errors: Option<CountLimit>,
}

/// Limits enforced when executing a `jaq` filter.
///
/// Any `None` field disables that specific bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JqLimits {
    /// Maximum number of output values a single filter execution may yield.
    pub max_results: Option<usize>,
    /// Maximum cumulative serialized JSON bytes a single filter execution may yield.
    pub max_output_bytes: Option<u64>,
    /// Maximum number of runtime errors collected from a filter stream before stopping.
    pub max_errors: Option<usize>,
}

impl JqLimits {
    /// Returns limits with all bounds disabled (`None`).
    #[must_use]
    pub const fn unlimited() -> Self {
        Self {
            max_results: None,
            max_output_bytes: None,
            max_errors: None,
        }
    }

    /// Applies explicit overrides on top of these limits.
    pub fn apply_overrides(&mut self, overrides: JqOverrides) {
        if let Some(max_results) = overrides.max_results {
            self.max_results = max_results.as_count();
        }
        if let Some(max_output_bytes) = overrides.max_output_bytes {
            self.max_output_bytes = max_output_bytes.as_bytes();
        }
        if let Some(max_errors) = overrides.max_errors {
            self.max_errors = max_errors.as_count();
        }
    }
}

impl Default for JqLimits {
    fn default() -> Self {
        Self {
            max_results: Some(DEFAULT_MAX_JQ_RESULTS),
            max_output_bytes: Some(DEFAULT_MAX_JQ_OUTPUT_BYTES),
            max_errors: Some(DEFAULT_MAX_JQ_ERRORS),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_jq_limits_defaults_and_overrides() {
        let mut limits = JqLimits::default();
        assert_eq!(limits.max_results, Some(DEFAULT_MAX_JQ_RESULTS));
        assert_eq!(limits.max_output_bytes, Some(DEFAULT_MAX_JQ_OUTPUT_BYTES));
        assert_eq!(limits.max_errors, Some(DEFAULT_MAX_JQ_ERRORS));

        limits.apply_overrides(JqOverrides {
            max_results: Some("50".parse().unwrap()),
            max_output_bytes: Some("unlimited".parse().unwrap()),
            max_errors: None,
        });
        assert_eq!(limits.max_results, Some(50));
        assert_eq!(limits.max_output_bytes, None);
        assert_eq!(limits.max_errors, Some(DEFAULT_MAX_JQ_ERRORS));

        assert_eq!(
            JqLimits::unlimited(),
            JqLimits {
                max_results: None,
                max_output_bytes: None,
                max_errors: None,
            }
        );
    }
}
