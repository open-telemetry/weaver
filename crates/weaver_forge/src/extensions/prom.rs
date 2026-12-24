// copied from https://github.com/open-telemetry/opentelemetry-rust/blob/main/opentelemetry-prometheus/src/utils.rs
// with minor modifications
// - making functions pub(crate)
// - adding get_suffixes function that adds _total for counters
// - add get_names function that generates all possible names

use itertools::Itertools;
use std::borrow::Cow;

const NON_APPLICABLE_ON_PER_UNIT: [&str; 8] = ["1", "d", "h", "min", "s", "ms", "us", "ns"];

pub(crate) enum TranslationStrategy {
    NoTranslation,
    UnderscoreEscapingWithoutSuffixes,
    NoUTF8EscapingWithSuffixes,
    UnderscoreEscapingWithSuffixes,
}

pub(crate) fn get_names<'a>(
    name: &Cow<'a, str>,
    unit: &str,
    instrument: &str,
    translation_strategy: Option<&TranslationStrategy>,
    expand_summary_and_histogram: bool,
) -> Vec<Cow<'a, str>> {
    // all possible names when using https://github.com/open-telemetry/opentelemetry-specification/blob/main/specification/metrics/sdk_exporters/prometheus.md#configuration

    // Generate name variants based on translation strategy
    let name_variants: Vec<Cow<'a, str>> = match translation_strategy {
        None => {
            // Generate all possible name variants
            vec![
                name.clone(),                                          // NoTranslation
                sanitize_name(name), // UnderscoreEscapingWithoutSuffixes
                with_suffixes(name, unit, instrument), // NoUTF8EscapingWithSuffixes
                with_suffixes(&sanitize_name(name), unit, instrument), // UnderscoreEscapingWithSuffixes
            ]
        }
        Some(TranslationStrategy::NoTranslation) => {
            vec![name.clone()]
        }
        Some(TranslationStrategy::UnderscoreEscapingWithoutSuffixes) => {
            vec![sanitize_name(name)]
        }
        Some(TranslationStrategy::NoUTF8EscapingWithSuffixes) => {
            vec![with_suffixes(name, unit, instrument)]
        }
        Some(TranslationStrategy::UnderscoreEscapingWithSuffixes) => {
            vec![with_suffixes(&sanitize_name(name), unit, instrument)]
        }
    };

    // Deduplicate and optionally expand for histogram/summary
    name_variants
        .into_iter()
        .unique()
        .flat_map(|n| {
            if expand_summary_and_histogram {
                if instrument == "histogram" {
                    vec![
                        n.clone(), // native histogram name
                        Cow::Owned(format!("{n}_bucket")),
                        Cow::Owned(format!("{n}_count")),
                        Cow::Owned(format!("{n}_sum")),
                    ]
                } else if instrument == "summary" {
                    vec![
                        n.clone(), // for streaming quantiles
                        Cow::Owned(format!("{n}_count")),
                        Cow::Owned(format!("{n}_sum")),
                    ]
                } else {
                    vec![n]
                }
            } else {
                vec![n]
            }
        })
        .collect()
}

pub(crate) fn get_name<'a>(
    name: &Cow<'a, str>,
    unit: &str,
    instrument: &str,
    translation_strategy: &TranslationStrategy,
) -> Cow<'a, str> {
    // Generate a single name based on translation strategy
    match translation_strategy {
        TranslationStrategy::NoTranslation => name.clone(),
        TranslationStrategy::UnderscoreEscapingWithoutSuffixes => sanitize_name(name),
        TranslationStrategy::NoUTF8EscapingWithSuffixes => with_suffixes(name, unit, instrument),
        TranslationStrategy::UnderscoreEscapingWithSuffixes => {
            with_suffixes(&sanitize_name(name), unit, instrument)
        }
    }
}

fn with_suffixes<'a>(name: &Cow<'a, str>, unit: &str, instrument: &str) -> Cow<'a, str> {
    let suffixes = get_suffixes(unit, instrument);

    // The unit suffix goes before the type suffix (`<name><unit>_total`), and a
    // suffix the name already ends with is never added twice. A name that
    // already carries `_total` is final for counters: appending the unit would
    // put it after `_total`, which is not where Prometheus looks for it.
    let name_has_total = suffixes
        .last()
        .is_some_and(|s| *s == "total" && name.ends_with("_total"));
    if name_has_total {
        return name.clone();
    }

    suffixes.into_iter().fold(name.clone(), |acc, suffix| {
        // Registry authors may already use Prometheus-style names
        // (`http_requests_total`, `job_duration_seconds`). Appending a suffix
        // the name already ends with would double it.
        let suffix = format!("_{suffix}");
        if acc.ends_with(&suffix) {
            acc
        } else {
            format!("{acc}{suffix}").into()
        }
    })
}

pub(crate) fn get_suffixes(unit: &str, instrument: &str) -> Vec<Cow<'static, str>> {
    let mut suffixes = Vec::new();

    // get unit suffixes
    if let Some(unit_suffix) = get_unit_suffixes(unit) {
        suffixes.push(unit_suffix);
    }

    // add _total for counters
    if instrument == "counter" {
        suffixes.push("total".into());
    }

    suffixes
}

pub(crate) fn get_unit_suffixes(unit: &str) -> Option<Cow<'static, str>> {
    // no unit return early
    if unit.is_empty() {
        return None;
    }

    // direct match with known units
    if let Some(matched) = get_prom_units(unit) {
        return Some(Cow::Borrowed(matched));
    }

    // converting foo/bar to foo_per_bar
    // split the string by the first '/'
    // if the first part is empty, we just return the second part if it's a match with known per unit
    // e.g
    // "test/y" => "per_year"
    // "km/s" => "kilometers_per_second"
    if let Some((first, second)) = unit.split_once('/') {
        return match (
            NON_APPLICABLE_ON_PER_UNIT.contains(&first),
            get_prom_units(first),
            get_prom_per_unit(second),
        ) {
            (true, _, Some(second_part)) | (false, None, Some(second_part)) => {
                Some(Cow::Owned(format!("per_{second_part}")))
            }
            (false, Some(first_part), Some(second_part)) => {
                Some(Cow::Owned(format!("{first_part}_per_{second_part}")))
            }
            _ => None,
        };
    }

    // Unmatched units and annotations are ignored
    // e.g. "{request}"
    None
}

pub(crate) fn get_prom_units(unit: &str) -> Option<&'static str> {
    match unit {
        // Time
        "d" => Some("days"),
        "h" => Some("hours"),
        "min" => Some("minutes"),
        "s" => Some("seconds"),
        "ms" => Some("milliseconds"),
        "us" => Some("microseconds"),
        "ns" => Some("nanoseconds"),

        // Bytes
        "By" => Some("bytes"),
        "KiBy" => Some("kibibytes"),
        "MiBy" => Some("mebibytes"),
        "GiBy" => Some("gibibytes"),
        "TiBy" => Some("tebibytes"),
        "kBy" => Some("kilobytes"),
        "KBy" => Some("kilobytes"),
        "MBy" => Some("megabytes"),
        "GBy" => Some("gigabytes"),
        "TBy" => Some("terabytes"),
        "B" => Some("bytes"),
        "KB" => Some("kilobytes"),
        "MB" => Some("megabytes"),
        "GB" => Some("gigabytes"),
        "TB" => Some("terabytes"),

        // SI
        "m" => Some("meters"),
        "V" => Some("volts"),
        "A" => Some("amperes"),
        "J" => Some("joules"),
        "W" => Some("watts"),
        "g" => Some("grams"),

        // Misc
        "Cel" => Some("celsius"),
        "Hz" => Some("hertz"),
        "1" => Some("ratio"),
        "%" => Some("percent"),
        _ => None,
    }
}

fn get_prom_per_unit(unit: &str) -> Option<&'static str> {
    match unit {
        "s" => Some("second"),
        "m" => Some("minute"),
        "h" => Some("hour"),
        "d" => Some("day"),
        "w" => Some("week"),
        "mo" => Some("month"),
        "y" => Some("year"),
        _ => None,
    }
}

#[allow(clippy::ptr_arg)]
pub(crate) fn sanitize_name<'a>(s: &Cow<'a, str>) -> Cow<'a, str> {
    // prefix chars to add in case name starts with number
    let mut prefix = "";

    // Find first invalid char
    if let Some((replace_idx, _)) = s.char_indices().find(|(i, c)| {
        if *i == 0 && c.is_ascii_digit() {
            // first char is number, add prefix and replace reset of chars
            prefix = "_";
            true
        } else {
            // keep checking
            !c.is_ascii_alphanumeric() && *c != '_' && *c != ':'
        }
    }) {
        // up to `replace_idx` have been validated, convert the rest
        let (valid, rest) = s.split_at(replace_idx);
        Cow::Owned(
            prefix
                .chars()
                .chain(valid.chars())
                .chain(rest.chars().map(|c| {
                    if c.is_ascii_alphanumeric() || c == '_' || c == ':' {
                        c
                    } else {
                        '_'
                    }
                }))
                .collect(),
        )
    } else {
        s.clone() // no invalid chars found, return existing
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_sanitization() {
        let tests = vec![
            ("name€_with_3_width_rune.", "name__with_3_width_rune_"),
            ("`", "_"),
            (
                r##"! "#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWKYZ[]\^_abcdefghijklmnopqrstuvwkyz{|}~"##,
                "________________0123456789:______ABCDEFGHIJKLMNOPQRSTUVWKYZ_____abcdefghijklmnopqrstuvwkyz____",
            ),

            ("Avalid_23name", "Avalid_23name"),
            ("_Avalid_23name", "_Avalid_23name"),
            ("1valid_23name", "_1valid_23name"),
            ("avalid_23name", "avalid_23name"),
            ("Ava:lid_23name", "Ava:lid_23name"),
            ("a lid_23name", "a_lid_23name"),
            (":leading_colon", ":leading_colon"),
            ("colon:in:the:middle", "colon:in:the:middle"),
            ("naïve", "na_ve"),
            ("naïve.x", "na_ve_x"),
            ("x.naïve", "x_na_ve"),
            ("über.größe", "_ber_gr__e"),
            ("", ""),
        ];

        for (input, want) in tests {
            assert_eq!(want, sanitize_name(&input.into()), "input: {input}");
        }
    }

    #[test]
    fn test_get_unit_suffixes() {
        let test_cases = vec![
            // Direct match
            ("g", Some(Cow::Borrowed("grams"))),
            ("TiBy", Some(Cow::Borrowed("tebibytes"))),
            ("kBy", Some(Cow::Borrowed("kilobytes"))),
            ("KBy", Some(Cow::Borrowed("kilobytes"))),
            // Per unit
            ("test/y", Some(Cow::Owned("per_year".into()))),
            ("1/y", Some(Cow::Owned("per_year".into()))),
            ("m/s", Some(Cow::Owned("meters_per_second".into()))),
            // No match
            ("invalid", None),
            ("invalid/invalid", None),
            ("seconds", None),
            ("", None),
            // annotations
            ("{request}", None),
        ];
        for (unit, expected_suffix) in test_cases {
            assert_eq!(get_unit_suffixes(unit), expected_suffix);
        }
    }

    #[test]
    fn test_get_names_with_specific_translation_strategy() {
        // Test with specific translation strategies
        let name = Cow::Borrowed("http.request.duration");
        let unit = "s";
        let instrument = "histogram";

        // NoTranslation strategy
        let result = get_names(
            &name,
            unit,
            instrument,
            Some(&TranslationStrategy::NoTranslation),
            true,
        );
        assert_eq!(
            result,
            vec![
                "http.request.duration",
                "http.request.duration_bucket",
                "http.request.duration_count",
                "http.request.duration_sum",
            ]
        );

        // UnderscoreEscapingWithoutSuffixes strategy
        let result = get_names(
            &name,
            unit,
            instrument,
            Some(&TranslationStrategy::UnderscoreEscapingWithoutSuffixes),
            true,
        );
        assert_eq!(
            result,
            vec![
                "http_request_duration",
                "http_request_duration_bucket",
                "http_request_duration_count",
                "http_request_duration_sum",
            ]
        );

        // NoUTF8EscapingWithSuffixes strategy
        let result = get_names(
            &name,
            unit,
            instrument,
            Some(&TranslationStrategy::NoUTF8EscapingWithSuffixes),
            true,
        );
        assert_eq!(
            result,
            vec![
                "http.request.duration_seconds",
                "http.request.duration_seconds_bucket",
                "http.request.duration_seconds_count",
                "http.request.duration_seconds_sum",
            ]
        );

        // UnderscoreEscapingWithSuffixes strategy
        let result = get_names(
            &name,
            unit,
            instrument,
            Some(&TranslationStrategy::UnderscoreEscapingWithSuffixes),
            true,
        );
        assert_eq!(
            result,
            vec![
                "http_request_duration_seconds",
                "http_request_duration_seconds_bucket",
                "http_request_duration_seconds_count",
                "http_request_duration_seconds_sum",
            ]
        );
    }

    #[test]
    fn test_get_names_without_expansion() {
        // Test with expand_summary_and_histogram = false
        let name = Cow::Borrowed("http_request_duration");
        let unit = "s";

        // Histogram without expansion
        let result = get_names(&name, unit, "histogram", None, false);
        assert_eq!(
            result,
            vec!["http_request_duration", "http_request_duration_seconds",]
        );

        // Summary without expansion
        let result = get_names(&Cow::Borrowed("rpc_duration"), "", "summary", None, false);
        assert_eq!(result, vec!["rpc_duration"]);

        // Counter without expansion (counters don't expand anyway)
        let result = get_names(&Cow::Borrowed("http_requests"), "", "counter", None, false);
        assert_eq!(result, vec!["http_requests", "http_requests_total"]);
    }

    #[test]
    fn test_get_name_with_translation_strategies() {
        let name = Cow::Borrowed("http.request.duration");
        let unit = "s";
        let instrument = "histogram";

        assert_eq!(
            get_name(&name, unit, instrument, &TranslationStrategy::NoTranslation),
            "http.request.duration"
        );

        // UnderscoreEscapingWithoutSuffixes
        assert_eq!(
            get_name(
                &name,
                unit,
                instrument,
                &TranslationStrategy::UnderscoreEscapingWithoutSuffixes
            ),
            "http_request_duration"
        );

        // NoUTF8EscapingWithSuffixes
        assert_eq!(
            get_name(
                &name,
                unit,
                instrument,
                &TranslationStrategy::NoUTF8EscapingWithSuffixes
            ),
            "http.request.duration_seconds"
        );

        // UnderscoreEscapingWithSuffixes
        assert_eq!(
            get_name(
                &name,
                unit,
                instrument,
                &TranslationStrategy::UnderscoreEscapingWithSuffixes
            ),
            "http_request_duration_seconds"
        );
    }

    #[test]
    fn test_get_name_with_counter() {
        let name = Cow::Borrowed("http.requests");
        let unit = "";
        let instrument = "counter";

        // With suffixes strategies, should add _total
        assert_eq!(
            get_name(
                &name,
                unit,
                instrument,
                &TranslationStrategy::NoUTF8EscapingWithSuffixes
            ),
            "http.requests_total"
        );
        assert_eq!(
            get_name(
                &name,
                unit,
                instrument,
                &TranslationStrategy::UnderscoreEscapingWithSuffixes
            ),
            "http_requests_total"
        );
    }

    #[test]
    fn test_get_name_with_existing_suffixes() {
        // Names that already carry the unit or `_total` suffix must not get it twice.
        assert_eq!(
            get_name(
                &Cow::Borrowed("http_requests_total"),
                "{request}",
                "counter",
                &TranslationStrategy::UnderscoreEscapingWithSuffixes
            ),
            "http_requests_total"
        );
        assert_eq!(
            get_name(
                &Cow::Borrowed("job_duration_seconds"),
                "s",
                "histogram",
                &TranslationStrategy::UnderscoreEscapingWithSuffixes
            ),
            "job_duration_seconds"
        );
        // A partially matching name still gets the missing suffix.
        assert_eq!(
            get_name(
                &Cow::Borrowed("http_requests"),
                "",
                "counter",
                &TranslationStrategy::UnderscoreEscapingWithSuffixes
            ),
            "http_requests_total"
        );
        // A name ending in the suffix text without the separator is not a match.
        assert_eq!(
            get_name(
                &Cow::Borrowed("http_requests_total_count"),
                "",
                "counter",
                &TranslationStrategy::UnderscoreEscapingWithSuffixes
            ),
            "http_requests_total_count_total"
        );
        // The expanded histogram variants keep their suffixes single.
        assert_eq!(
            get_names(
                &Cow::Borrowed("job_duration_seconds"),
                "s",
                "histogram",
                Some(&TranslationStrategy::UnderscoreEscapingWithSuffixes),
                true
            ),
            vec![
                "job_duration_seconds",
                "job_duration_seconds_bucket",
                "job_duration_seconds_count",
                "job_duration_seconds_sum",
            ]
        );
    }

    #[test]
    fn test_counter_unit_and_total_suffix_order() {
        // Prometheus: the unit suffix comes before the type-specific `_total`,
        // and neither suffix is added twice.
        // (name, unit, instrument, expected)
        let cases = vec![
            // unit missing, `_total` missing -> both added, unit first
            ("network_bytes", "By", "counter", "network_bytes_total"),
            // unit and `_total` already present -> unchanged
            (
                "network_bytes_total",
                "By",
                "counter",
                "network_bytes_total",
            ),
            // unit present, `_total` missing -> only `_total` added
            (
                "network_bytes_bytes",
                "By",
                "counter",
                "network_bytes_bytes_total",
            ),
            // no unit, `_total` present -> unchanged
            ("http_requests_total", "", "counter", "http_requests_total"),
        ];
        for (name, unit, instrument, expected) in cases {
            assert_eq!(
                get_name(
                    &Cow::Borrowed(name),
                    unit,
                    instrument,
                    &TranslationStrategy::UnderscoreEscapingWithSuffixes
                ),
                expected,
                "name={name}, unit={unit}, instrument={instrument}"
            );
        }
    }

    #[test]
    fn test_get_names() {
        let test_cases = vec![
            // Basic counter with unit (ratio)
            // unique names: ["http_requests", "http_requests_ratio_total"]
            (
                "http_requests",
                "1",
                "counter",
                vec!["http_requests", "http_requests_ratio_total"],
            ),
            // Counter without unit
            // unique names: ["http_requests", "http_requests_total"]
            (
                "http_requests",
                "",
                "counter",
                vec!["http_requests", "http_requests_total"],
            ),
            // Histogram with unit
            // unique names: ["http_request_duration", "http_request_duration_seconds"]
            // each expands to 4 names (base, _bucket, _count, _sum)
            (
                "http_request_duration",
                "s",
                "histogram",
                vec![
                    "http_request_duration",
                    "http_request_duration_bucket",
                    "http_request_duration_count",
                    "http_request_duration_sum",
                    "http_request_duration_seconds",
                    "http_request_duration_seconds_bucket",
                    "http_request_duration_seconds_count",
                    "http_request_duration_seconds_sum",
                ],
            ),
            // Summary without unit
            // unique names: ["rpc_duration"]
            // expands to 3 names (base, _count, _sum)
            (
                "rpc_duration",
                "",
                "summary",
                vec!["rpc_duration", "rpc_duration_count", "rpc_duration_sum"],
            ),
            // Gauge with bytes unit
            // unique names: ["memory_usage", "memory_usage_bytes"]
            (
                "memory_usage",
                "By",
                "gauge",
                vec!["memory_usage", "memory_usage_bytes"],
            ),
            // Counter with per-unit
            // unique names: ["requests", "requests_per_second_total"]
            (
                "requests",
                "1/s",
                "counter",
                vec!["requests", "requests_per_second_total"],
            ),
            // Gauge with special characters (dot) and unit
            // unique names: ["http.requests", "http_requests", "http.requests_milliseconds", "http_requests_milliseconds"]
            (
                "http.requests",
                "ms",
                "gauge",
                vec![
                    "http.requests",
                    "http_requests",
                    "http.requests_milliseconds",
                    "http_requests_milliseconds",
                ],
            ),
            // Counter with dot in name and unit
            // name.into() = "http.server.requests"
            // sanitize_name(name) = "http_server_requests"
            // with_suffixes(name, "1", "counter") = "http.server.requests_ratio_total"
            // with_suffixes(sanitize, "1", "counter") = "http_server_requests_ratio_total"
            // unique: ["http.server.requests", "http_server_requests", "http.server.requests_ratio_total", "http_server_requests_ratio_total"]
            (
                "http.server.requests",
                "1",
                "counter",
                vec![
                    "http.server.requests",
                    "http_server_requests",
                    "http.server.requests_ratio_total",
                    "http_server_requests_ratio_total",
                ],
            ),
            // Histogram with dot in name
            // name.into() = "http.request.duration"
            // sanitize_name(name) = "http_request_duration"
            // with_suffixes(name, "s", "histogram") = "http.request.duration_seconds"
            // with_suffixes(sanitize, "s", "histogram") = "http_request_duration_seconds"
            // unique: ["http.request.duration", "http_request_duration", "http.request.duration_seconds", "http_request_duration_seconds"]
            // each expands to 4 names
            (
                "http.request.duration",
                "s",
                "histogram",
                vec![
                    "http.request.duration",
                    "http.request.duration_bucket",
                    "http.request.duration_count",
                    "http.request.duration_sum",
                    "http_request_duration",
                    "http_request_duration_bucket",
                    "http_request_duration_count",
                    "http_request_duration_sum",
                    "http.request.duration_seconds",
                    "http.request.duration_seconds_bucket",
                    "http.request.duration_seconds_count",
                    "http.request.duration_seconds_sum",
                    "http_request_duration_seconds",
                    "http_request_duration_seconds_bucket",
                    "http_request_duration_seconds_count",
                    "http_request_duration_seconds_sum",
                ],
            ),
        ];

        for (name, unit, instrument, expected) in test_cases {
            let result = get_names(&Cow::Borrowed(name), unit, instrument, None, true);
            assert_eq!(
                result, expected,
                "Failed for name={}, unit={}, instrument={}",
                name, unit, instrument
            );
        }
    }
}
