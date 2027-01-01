# Contributing to the OpenTelemetry Weaver project

The Weaver project is a part of the [Semantic Conventions (General) SiG](https://github.com/open-telemetry/community/?tab=readme-ov-file#specification-sigs). This group meets weekly on Mondays at 8 AM Pacific Time. The meeting is subject to change depending on contributors' availability. Check the OpenTelemetry community calendar for specific dates and for Zoom meeting links. "OTel Semconv" is the name of meeting for this group.

Meeting notes are available as a public Google doc. If you have trouble accessing the doc, please get in touch on Slack.

The meeting is open for all to join. We invite everyone to join our meeting, regardless of your experience level. Whether you're a seasoned OpenTelemetry developer, just starting your journey, or simply curious about the work we do, you're more than welcome to participate!

Additionally, Weaver has its own CNCF slack channel at [#otel-weaver](https://cloud-native.slack.com/archives/C0697EXNTL3).

## Our Development Process

For an overview of the project architecture and crate descriptions, see [docs/architecture.md](docs/architecture.md).
For a guide on making schema changes, see [docs/developer-guide.md](docs/developer-guide.md).

### How to build and test a change

Run `cargo xtask validate` to check the structure of the project.

Run `cargo test --all` to run the tests. Alternatively, use
[`cargo-nextest`](https://nexte.st/) for faster and better-formatted test output:

You can install it with:

```bash
cargo install cargo-nextest --locked
```

and run all tests with:

```bash
cargo nextest run --all
```

to run tests related to specific package, use `-p {package}`

```bash
cargo nextest run -p {package}
```

See [docs/architecture.md](docs/architecture.md) for the full list of packages and their descriptions.

Run `cargo build` to build a local binary for any additional tests. The resulting binary will be placed in `./target/debug/weaver` (or `./target/release/weaver` for `cargo build --release`).

NOTE: Because the binary embeds `ui/dist` at compile time, you will need to run `pnpm install --frozen-lockfile && pnpm build` in the `ui` directory prior to running `cargo` commands on a fresh checkout (see [ui/README.md](ui/README.md)).

**When making changes to CLI commands or options, regenerate the CLI documentation by running:**

```bash
cargo run -- --quiet markdown-help > docs/usage.md
```

**When making changes to schema definitions, manifests, diff, policy findings, live-check advice inputs, or `.weaver.toml` config, regenerate the CI-checked JSON schema files by running:**

```bash
cargo run -- --quiet registry json-schema -j semconv-definition-v2 -o ./schemas/semconv.schema.v2.json
cargo run -- --quiet registry json-schema -j resolved-registry-v2 -o ./schemas/semconv.resolved.v2.json
cargo run -- --quiet registry json-schema -j materialized-registry-v2 -o ./schemas/semconv.materialized.v2.json
cargo run -- --quiet registry json-schema -j diff-v2 -o ./schemas/semconv.diff.v2.json
cargo run -- --quiet registry json-schema -j policy-finding -o ./schemas/policy.finding.json
cargo run -- --quiet registry json-schema -j live-check-advice-input-v2 -o ./schemas/live-check.advice-input.v2.json
cargo run -- --quiet registry json-schema -j publication-manifest-v2 -o ./schemas/publication-manifest.v2.json
cargo run -- --quiet registry json-schema -j definition-manifest-v2 -o ./schemas/definition-manifest.v2.json
cargo run -- --quiet registry json-schema -j weaver-config -o ./schemas/weaver-config.json
```

When modifying V2 schemas or manifests, also run `cargo build && cargo xtask schema-compat` to check backwards compatibility against the latest release (mirroring CI).

**When a change alters resolved output, update the resolver's golden V2 snapshots.**
`weaver_resolver` compares every fixture's resolved V2 schema semantically against an
`expected-schema.yaml` file. See
[Golden V2 snapshots](crates/weaver_resolver/README.md#golden-v2-snapshots) for how they
work and how to regenerate them.

**Run `just` before any push to pre-validate all the steps performed by CI.**

### Checking downstream repositories

The `Downstream Check` workflow runs nightly against the repositories that consume
Weaver, so that breaking changes surface before they are released.

Repositories, the ref to check out and the checks to run in each of them are
declared in [downstream-check.yaml](downstream-check.yaml) - the only place they
are listed, for both the workflow and local runs. Only weaver-driven
checks are listed there - linting, link checking and language tooling are left
to those repositories' own CI.

To run it against your working tree:

```bash
just downstream-check
```

Pass one or more `<url>[@<ref>]` to run a subset. The repositories are checked out under `target/downstream/`. Repositories that
only run Weaver as a container (semantic-conventions) require Docker, and the
image is built from this repository's `Dockerfile`. `WEAVER_BIN` and
`WEAVER_IMAGE` can be set to reuse a prebuilt binary or image.

The run ends with a summary of every check; on GitHub it is also written to the
job summary, so a failing nightly says which repo and check broke without
opening the logs. A failing nightly also opens (or comments on) an issue
labeled `downstream-check`, which is closed again once the run is green.

### How to send Pull Request

TODO - add any special care/comments we want for clean repo.

### How to Receive Comments

- If the PR is not ready for review, please put `[WIP]` in the title or mark it as draft.
- Make sure CLA is signed and all required CI checks are clear.
- Submit small, focused PRs addressing a single concern/issue.
- Make sure the PR title reflects the contribution.
- Write a summary that helps understand the change.
- For user-facing changes (features, bug fixes, CLI/config changes, or breaking changes), add a short entry under `# Unreleased` in [CHANGELOG.md](CHANGELOG.md) linking to the PR, and mark breaking changes clearly.
- Include usage examples in the summary, where applicable.
- Include benchmarks (before/after) in the summary, for contributions that are performance enhancements.

### How to Get PRs Merged

A PR is considered to be ready to merge when:

- It has received approval from at least two Approvers. / Maintainers (of different companies).
- Major feedback is resolved.

Any Maintainer can merge the PR once it is ready to merge. Note, that some PRs may not be merged immediately if the repo is in the process of a release and the maintainers decided to defer the PR to the next release train. Also, maintainers may decide to wait for more than one approval for certain PRs, particularly ones that are affecting multiple areas, or topics that may warrant more discussion.

### How to suggest semantic convention schema changes

Before introducing any non-trivial schema changes, we recommend discussing them in the
[semantic-conventions](https://github.com/open-telemetry/semantic-conventions) repo.

Changes affecting semantic conventions schema should be reflected in the formal schema definition and require approval from @open-telemetry/specs-semconv-approvers.

Semantic conventions schemas are formally defined in [semconv.schema.json](./schemas/semconv.schema.json) (V1) and [semconv.schema.v2.json](./schemas/semconv.schema.v2.json) (V2),
with human-readable documentation available in [semconv-syntax.md](./schemas/semconv-syntax.md) (V1) and [semconv-syntax.v2.md](./schemas/semconv-syntax.v2.md) (V2).

### Creating a New Release for the Weaver Project

To create a new release for the Weaver project, follow these steps. This process ensures that the release is properly
versioned, documented, and published using our CI/CD pipeline.

#### 1. Prepare a Pull Request

Before creating a release tag, you need to prepare a Pull Request (PR) with the following updates:

1. **Update Versions**: Bump the version numbers for all crates in the project.
2. **Update CHANGELOG.md**: Move the entries under `# Unreleased` in `CHANGELOG.md` into a new release heading (for example, `# [X.Y.Z] - YYYY-MM-DD`) and verify that every entry includes its PR link.

##### Steps:

1. **Checkout a new branch**:

   ```bash
   git checkout -b prepare-release-vX.Y.Z
   ```

2. **Update the version numbers**: Update the `Cargo.toml` files in each crate to reflect the new version.

3. **Update CHANGELOG.md**: Move the entries from `# Unreleased` into a new `# [X.Y.Z] - YYYY-MM-DD` section (leaving `# Unreleased` empty at the top) and verify PR links and formatting.

4. **Commit your changes**:

   ```bash
   git add .
   git commit -m "Prepare release vX.Y.Z"
   ```

5. **Push your branch**:

   ```bash
   git push origin prepare-release-vX.Y.Z
   ```

6. **Open a Pull Request**: Go to the GitHub repository and open a PR from your branch. Request reviews and wait for
   approval.

#### 2. Merge the PR

Once the PR is reviewed and approved, merge it into the `main` branch.

#### 3. Create and Push a Signed Tag

After merging the PR, create a signed tag for the new release.

##### Steps:

1. **Checkout the `main` branch**:

   ```bash
   git checkout main
   git pull origin main
   ```

2. **Create a signed tag**:

   ```bash
   git tag -s vX.Y.Z -m "Release vX.Y.Z"
   ```

   Replace `X.Y.Z` with the new version number. You will be prompted to enter your GPG passphrase to sign the tag.

3. **Push the tag to the upstream repository**:
   ```bash
   git push upstream vX.Y.Z
   ```

#### Upgrading cargo-dist

`.github/workflows/release.yml` is generated by `cargo-dist` and then hand-edited for security
fixes, so an upgrade needs a regenerate-and-merge. Follow
[docs/knowledge/release-workflow.md](docs/knowledge/release-workflow.md).

#### 4. Monitor the CI/CD Process

After pushing the tag, the GitHub Actions workflow configured in
[`.github/workflows/release.yml`](https://github.com/open-telemetry/weaver/blob/main/.github/workflows/release.yml) will
automatically detect the new tag. This workflow uses `cargo-dist` to create the release and its artifacts.

##### Steps:

1. **Check the Actions Tab**: Go to the "Actions" tab in the GitHub repository to monitor the CI/CD process. Four workflows should be triggered:
   - **CI**
   - **Release**
   - **Spelling**
   - **Weaver Docker Generator**

2. **Ensure All Workflows Complete Successfully**: Wait for all four workflows to complete. Each workflow should finish without errors.

#### 5. Verify and Update Release Description

Once all workflows are successful:

1. **Check the Release List**: Go to the "Releases" section of the Weaver project on GitHub.
2. **Update the Release Description**: Edit the release description to ensure it is complete and informative. At this
   time, we do not have an automation for generating a detailed release description, so this step needs to be done manually.

#### 6. Announce the Release

The final step is to announce the new release:

1. **Post in the Slack Channel**: Inform the team and the community about the new release by posting an announcement in
   the relevant Slack channel. Include a summary of the key changes and a link to the release notes.

### Repository background

The OpenTelemetry Weaver was initially developed in the
`github.com/f5/otel-weaver` repository.

## Approvers and Maintainers

For github groups see the [codeowners](CODEOWNERS) file.

### Maintainers

- [Jeremy Blythe](https://github.com/jerbly) Evertz
- [Josh Suereth](https://github.com/jsuereth) Google LLC
- [Laurent Quérel](https://github.com/lquerel) F5 Networks
- [Liudmila Molkova](https://github.com/lmolkova), Google

For more information about the maintainer role, see the [community repository](https://github.com/open-telemetry/community/blob/main/guides/contributor/membership.md#maintainer).

### Approvers

For more information about the approver role, see the [community repository](https://github.com/open-telemetry/community/blob/main/guides/contributor/membership.md#approver).
