# Knowledge Index

Repository guidance for coding and review, written to be useful for both
humans and machines.

**For humans**: these documents use plain language and examples rather than
rigid rules. Where something is a strong convention, it's described as such.
Where something is a matter of judgment, it's described that way too.

**For machines**: load only files relevant to the current scope — the
"Load when" column below is the signal.

## Topics

| File                  | Load when                                                                |
| --------------------- | ------------------------------------------------------------------------ |
| [wresult](wresult.md) | When handling `WResult` or creating helpful error and warning messages.  |
| [rust-style](rust-style.md) | When writing or reviewing Rust code, and determining style/best practices. |
| [coverage](coverage.md) | When checking test coverage of a change, or reading a Codecov report.     |
| [mutation-testing](mutation-testing.md) | When running `cargo mutants` on a change before a PR, or reading its results. |
| [release-workflow](release-workflow.md) | When upgrading cargo-dist, or changing `release.yml`, `dist-workspace.toml` or `.github/build-setup.yml`. |
| [schema-evolution](schema-evolution.md) | When changing the v2 schemas (definition, definition manifest, resolved registry, publication manifest, materialized registry) or reviewing such changes. |

