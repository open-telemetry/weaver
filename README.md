# OpenTelemetry Weaver

<p align="left">
  <img src="docs/images/weaver-logo.svg" alt="OpenTelemetry Weaver" width="200" height="100" align="left" style="margin-right: 20px;">
</p>

### Observability by Design

_Treat your telemetry like a public API_

&nbsp;

[![build](https://github.com/open-telemetry/weaver/actions/workflows/ci.yml/badge.svg)](https://github.com/open-telemetry/weaver/actions/workflows/ci.yml)
[![codecov](https://codecov.io/gh/open-telemetry/weaver/graph/badge.svg?token=tmWKFoMT2G)](https://codecov.io/gh/open-telemetry/weaver)
[![build](https://github.com/open-telemetry/weaver/actions/workflows/audit.yml/badge.svg)](https://github.com/open-telemetry/weaver/actions/workflows/audit.yml)
[![License](https://img.shields.io/badge/License-Apache_2.0-blue.svg)](https://opensource.org/licenses/Apache-2.0)
[![Slack](https://img.shields.io/badge/Slack-%23otel--weaver-purple)](https://cloud-native.slack.com/archives/C0697EXNTL3)
[![OpenSSF Best Practices](https://www.bestpractices.dev/projects/12876/badge)](https://www.bestpractices.dev/projects/12876)
[![OpenSSF Scorecard](https://api.securityscorecards.dev/projects/github.com/open-telemetry/weaver/badge)](https://securityscorecards.dev/viewer/?uri=github.com/open-telemetry/weaver)

OpenTelemetry Weaver helps teams build observability by design, enabling consistent, type-safe, and automated telemetry through semantic conventions. With Weaver, you can define, validate, and evolve your telemetry schemas, ensuring reliability and clarity across your systems.

## What is Observability by Design?

Have you ever experienced:

- Broken alerts after a deployment because metric names changed?
- Complex, hard-to-understand queries due to inconsistent naming?
- Teams struggling to interpret unclear or undocumented signals?
- Missing critical instrumentation discovered only in production?

**Observability by Design** solves these problems by treating your observability signals (metrics, traces, logs) as a first-class public API that requires the same quality standards as your code.

An introduction to Weaver and Observability by Design is presented in the official blog post: [Observability by Design: Unlocking Consistency with OpenTelemetry Weaver](https://opentelemetry.io/blog/2025/otel-weaver/)

## Install

**Pre-built binaries:**

Linux, Windows and Mac installers on the [releases](https://github.com/open-telemetry/weaver/releases) page.

**[mise](https://mise.jdx.dev):**

```bash
mise use -g github:open-telemetry/weaver
```

**Docker:**

```bash
docker pull otel/weaver
# or from GitHub Container Registry
docker pull ghcr.io/open-telemetry/weaver
```

**From source:**

```bash
git clone https://github.com/open-telemetry/weaver.git
cd weaver
cargo build --release
```

The CLI uses Rustls with the `ring` crypto provider by default. Custom builds
can select exactly one provider after disabling default features:

| Feature | Provider | Notes |
| --- | --- | --- |
| `crypto-ring` | ring | Default; works on all supported platforms |
| `crypto-aws-lc` | AWS-LC | AWS-LC-backed Rustls provider |
| `crypto-openssl` | OpenSSL | Uses the platform OpenSSL installation |
| `crypto-openssl-vendored` | OpenSSL | Builds and statically links OpenSSL |
| `crypto-symcrypt` | SymCrypt | Requires the system SymCrypt shared library; Linux and Windows only |

For example:

```bash
cargo build --release --no-default-features --features remote,archives,crypto-aws-lc
```

Remote registry fetching (HTTP(S) and Git) and archive extraction are
enabled by default. To build the CLI for local directories only, disable the
default features:

```bash
cargo build --release --no-default-features
```

Enable `archives` to read local ZIP and tar.gz archives, and `remote` to fetch
Git repositories and HTTP(S) files. Remote archives require both features.
Select a `crypto-*` provider as well if HTTPS is needed. These switches gate
virtual-directory fetching and extraction, not the CLI's other network
services (such as the OTLP live-check receiver).

Weaver's reusable crates do not select a process-wide crypto provider. An
application embedding those crates is responsible for installing one before
making TLS connections.

### GitHub Actions

| Action | Purpose |
| --- | --- |
| [`setup-weaver`](.github/actions/setup-weaver/README.md) | Install weaver in a CI workflow |
| [`weaver-live-check-start`](.github/actions/weaver-live-check-start/README.md) | Start a weaver live-check session (OTLP receiver for runtime validation) |
| [`weaver-live-check-stop`](.github/actions/weaver-live-check-stop/README.md) | Stop the session, collect findings, optionally fail on severity threshold |

See [opentelemetry-weaver-examples](https://github.com/open-telemetry/opentelemetry-weaver-examples) for general CI workflow examples. For live-check CI examples, see:

- [opentelemetry-rust-contrib: tower instrumentation](https://github.com/open-telemetry/opentelemetry-rust-contrib/blob/main/.github/workflows/weaver-live-check-tower.yml)
- [opentelemetry-rust-contrib: actix instrumentation](https://github.com/open-telemetry/opentelemetry-rust-contrib/blob/main/.github/workflows/weaver-live-check-actix.yml)
- [otel-arrow: df-engine internal observability](https://github.com/open-telemetry/otel-arrow/blob/main/.github/workflows/df-engine-internal-observability.yml)

## Usage

Weaver provides a _set of tools_ for working with **schematized telemetry**.

- **[Registry](./docs/registry.md)**: The schema definition
  - [**Validation**](./docs/validate.md): Lint syntax, semantics and custom rules
  - **Resolving**: Consolidate the registry and its dependencies into a single artifact
  - [**Comparing**](docs/schema-changes.md): Compute the differences between two versions of a registry
- [**Code generation**](./docs/codegen.md): Produce (non-)code artifacts from the schema using templates
  - e.g. Go code, Markdown documentation, etc.
- Working with real telemetry
  - [**Live-checking**](/crates/weaver_live_check/README.md) of emitted telemetry against a schema
  - **Emitting** example telemetry based on a schema

Further reading:

- [Weaver Architecture](docs/architecture.md): A document detailing the architecture of the project.
- [Application Telemetry Schema OTEP](https://github.com/open-telemetry/opentelemetry-specification/blob/main/oteps/0243-app-telemetry-schema-vision-roadmap.md): A vision and roadmap for the concept of Application Telemetry Schema.

## Examples and How-Tos

- [Weaver Examples](https://github.com/open-telemetry/opentelemetry-weaver-examples) - Official OTel project showcasing weaver use cases through runnable examples.
- [O11y by design](https://github.com/jsuereth/o11y-by-design/) - from the CNCF 2025 presentation
- [Define your own telemetry schema](docs/define-your-own-telemetry-schema.md) - A guide on how to define your own
  telemetry schema using semantic conventions.

## Media

- [OpenTelemetry Weaver - Observability by Design](https://www.youtube.com/watch?v=BJt6LyJEYD0) - CNCF presentation introducing Weaver's core concepts
- [OpenTelemetry Semantic Conventions and How to Avoid Broken Observability](https://www.youtube.com/watch?v=Vd6MheRkHss) - SRECON Americas 2025 presentation
- [Observability by Design: Unlocking Consistency with OpenTelemetry Weaver](https://opentelemetry.io/blog/2025/otel-weaver/) - official blog post on opentelemetry.io
- [Presentation slides from the Semantic Convention SIG meeting on October 23, 2023](https://docs.google.com/presentation/d/1nxt5VFlC1mUjZ8eecUYK4e4SxThpIVj1IRnIcodMsNI/edit?usp=sharing).

## Main Commands

| Command                                                                          | Description                                                                                               |
| -------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------- |
| [weaver registry check](docs/usage.md#weaver-registry-check)                     | Validates a semantic convention registry                                                                  |
| [weaver registry resolve](docs/usage.md#weaver-registry-resolve)                 | Resolves a semantic convention registry                                                                   |
| [weaver registry diff](docs/usage.md#weaver-registry-diff)                       | Generate a diff between two versions of a semantic convention registry                                    |
| [weaver registry generate](docs/usage.md#weaver-registry-generate)               | Generates artifacts from a semantic convention registry                                                   |
| [weaver registry update-markdown](docs/usage.md#weaver-registry-update-markdown) | Update markdown files that contain markers indicating the templates used to update the specified sections |
| [weaver registry live-check](docs/usage.md#weaver-registry-live-check)           | Check the conformance level of an OTLP stream against a semantic convention registry                      |
| [weaver registry emit](docs/usage.md#weaver-registry-emit)                       | Emits a semantic convention registry as example signals to your OTLP receiver                             |
| [weaver registry mcp](docs/usage.md#weaver-registry-mcp)                         | Run an MCP server for LLM integration                                                                     |
| [weaver completion](docs/usage.md#weaver-completion)                             | Generate shell completions                                                                                |

## Getting Help

- **Documentation**: [docs/](docs/)
- **Issues**: [GitHub Issues](https://github.com/open-telemetry/weaver/issues)
- **Roadmap**: [Github Project](https://github.com/orgs/open-telemetry/projects/74)
- **Discussions**: [OpenTelemetry Slack #weaver](https://cloud-native.slack.com/archives/C0697EXNTL3)

## Contributing

We welcome contributions! See [CONTRIBUTING.md](CONTRIBUTING.md) for guidelines.

## License

Apache License 2.0 - see [LICENSE](LICENSE) for details.

---

_Stop treating observability as an afterthought. Start building it by design._
