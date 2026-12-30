// SPDX-License-Identifier: Apache-2.0

//! Error types and utilities.

use std::{path::PathBuf, str::FromStr};

use miette::Diagnostic;
use serde::Serialize;
use weaver_common::diagnostic::{DiagnosticMessage, DiagnosticMessages};

use weaver_common::error::WeaverError;

use crate::error::Error::CompoundError;

/// A 1-based line and column position for marking errors in source code.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Location {
    /// The 1-based line number.
    pub line: usize,
    /// The 1-based column number.
    pub col: usize,
}

/// A parsed span representing the location of a source code token.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Source {
    /// The starting coordinates.
    pub start: Location,
    /// The optional ending coordinates.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<Location>,
}

/// A structured container defining a syntax error.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct FilterErrorDetail {
    /// The detailed string reason for failure.
    pub error: String,
    /// The span data marking the failed position.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
}

impl std::fmt::Display for FilterErrorDetail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.source {
            Some(src) => write!(f, "{}:{}: {}", src.start.line, src.start.col, self.error),
            None => write!(f, "{}", self.error),
        }
    }
}

/// A JQ module diagnostic with an optional source file.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ModuleFilterErrorDetail {
    /// The detailed string reason for failure.
    pub error: String,
    /// Source file containing the error, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<PathBuf>,
    /// The span data marking the failed position.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
}

impl std::fmt::Display for ModuleFilterErrorDetail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.file, &self.source) {
            (Some(file), Some(src)) => write!(
                f,
                "{}:{}:{}: {}",
                file.display(),
                src.start.line,
                src.start.col,
                self.error
            ),
            (Some(file), None) => write!(f, "{}: {}", file.display(), self.error),
            (None, Some(src)) => write!(f, "{}:{}: {}", src.start.line, src.start.col, self.error),
            (None, None) => write!(f, "{}", self.error),
        }
    }
}

// A helper for `thiserror` to format the vector of details
fn format_details(details: &[impl std::fmt::Display]) -> String {
    details
        .iter()
        .map(|d| d.to_string())
        .collect::<Vec<_>>()
        .join(",\n")
}

/// Errors emitted by this crate.
#[derive(thiserror::Error, Debug, Clone, Diagnostic, Serialize)]
#[non_exhaustive]
pub enum Error {
    /// Invalid config file.
    #[error("Invalid config file `{config_file}`: {error}")]
    #[diagnostic(
        help("Please check the syntax of the weaver.yaml file."),
        url("https://github.com/open-telemetry/weaver/blob/main/docs/weaver-config.md")
    )]
    InvalidConfigFile {
        /// Config file.
        config_file: PathBuf,
        /// Error message.
        error: String,
    },

    /// Target not found.
    #[error("Target `{target}` not found in `{root_path}`. Error: {error}")]
    #[diagnostic(
        help("Please check the subdirectories of the template path for the target."),
        url("https://github.com/open-telemetry/weaver/blob/main/crates/weaver_forge/README.md")
    )]
    TargetNotSupported {
        /// Root path.
        root_path: String,
        /// Target name.
        target: String,
        /// Error message.
        error: String,
    },

    /// Invalid template directory.
    #[error("Invalid template directory {template_dir}: {error}")]
    InvalidTemplateDir {
        /// Template directory.
        template_dir: PathBuf,
        /// Error message.
        error: String,
    },

    /// Invalid telemetry schema.
    #[error("Invalid telemetry schema {schema}: {error}")]
    InvalidTelemetrySchema {
        /// Schema file.
        schema: PathBuf,
        /// Error message.
        error: String,
    },

    /// Invalid file path.
    #[error("A `file_path` must be a valid Jinja expression (file_path: '{file_path}'): {error}")]
    InvalidFilePath {
        /// File path.
        file_path: String,
        /// Error message.
        error: String,
    },

    /// Invalid template file.
    #[error("Invalid template file '{template}': {error}")]
    InvalidTemplateFile {
        /// Template path.
        template: PathBuf,
        /// Error message.
        error: String,
    },

    /// Invalid code snippet.
    #[error("Invalid {mode} code snippet: {error}")]
    InvalidCodeSnippet {
        /// Comment format.
        format: String,
        /// Snippet mode.
        mode: String,
        /// Error message.
        error: String,
    },

    /// Comment format not found in the configuration.
    #[error(
        "Comment format `{format}` not found in the configuration. Available formats: {formats:?}"
    )]
    CommentFormatNotFound {
        /// Comment format.
        format: String,
        /// Available formats.
        formats: Vec<String>,
    },

    /// Error loading a file content from the file loader.
    #[error("Error loading the file '{file}': {error}")]
    FileLoaderError {
        /// File path.
        file: PathBuf,
        /// Error message.
        error: String,
    },

    /// Template engine error.
    #[error("Template engine error -> {error}")]
    TemplateEngineError {
        /// Error message.
        error: String,
    },

    /// Template evaluation failed.
    #[error("Template evaluation error -> {error}")]
    TemplateEvaluationFailed {
        /// Template path.
        template: PathBuf,
        /// Error id used to deduplicate the error.
        error_id: String,
        /// Error message.
        error: String,
    },

    /// Invalid template directory.
    #[error("Invalid template directory: {0}")]
    InvalidTemplateDirectory(PathBuf),

    /// Template file name undefined.
    #[error("File name undefined in the template `{template}`. To resolve this, use the function `config(file_name = <file_name, filter, or expression>)` to set the file name."
    )]
    TemplateFileNameUndefined {
        /// Template path.
        template: PathBuf,
    },

    /// Write generated code failed.
    #[error("Writing of the generated code {template} failed: {error}")]
    WriteGeneratedCodeFailed {
        /// Template path.
        template: PathBuf,
        /// Error message.
        error: String,
    },

    /// Output path escapes the configured output directory.
    #[error("Output path `{path}` escapes output directory `{output_dir}`")]
    #[diagnostic(help(
        "Use a path that resolves within the output directory without escaping via `..` or external symlinks."
    ))]
    OutputPathOutsideOutputDir {
        /// Attempted output file path.
        path: PathBuf,
        /// Configured output directory.
        output_dir: PathBuf,
    },

    /// Attribute reference of a v2 signal or attribute group not found in the catalog.
    #[error(
        "Attribute reference {attr_ref} ({signal_type}: {signal_name}) not found in the catalog"
    )]
    SignalAttributeNotFound {
        /// The kind of definition (a signal type or `attribute_group`).
        signal_type: String,
        /// The name of the definition.
        signal_name: String,
        /// Attribute reference.
        attr_ref: u32,
    },

    /// Attribute reference not found in the catalog.
    #[error("Attribute reference {attr_ref} (group: {group_id}) not found in the catalog")]
    AttributeNotFound {
        /// Group id.
        group_id: String,
        /// Attribute reference.
        attr_ref: u32,
    },

    /// An entity reference that no registry answers.
    #[error("Entity `{entity_type}` was not found in {}", match .registry {
        Some(url) => format!("registry `{url}`"),
        None => "this registry".to_owned(),
    })]
    EntityNotFound {
        /// The entity type, or refinement id, that the reference names.
        entity_type: String,
        /// The registry the reference points at, if it is not this one.
        registry: Option<String>,
    },

    /// Filter error.
    #[error("Filter '{filter}' failed: {}", format_details(.details))]
    FilterError {
        /// Filter that caused the error.
        filter: String,
        /// Structured syntax errors
        details: Vec<FilterErrorDetail>,
    },

    /// A filter failed while loading or compiling a configured JQ module.
    #[error("Filter '{filter}' failed: {}", format_details(.details))]
    ModuleFilterError {
        /// Filter that caused the error.
        filter: String,
        /// Diagnostics with module source locations.
        details: Vec<ModuleFilterErrorDetail>,
    },

    /// A template's `when` clause did not evaluate to a single boolean.
    #[error(
        "The `when` clause `{when}` must evaluate to a single boolean (`true` or `false`), but it produced `{actual}`. \
         Wrap the expression so it yields a boolean, e.g. use `any(...)`/`all(...)` or an explicit comparison \
         (`.groups | any(.id == \"foo\")` instead of `.groups[] | select(.id == \"foo\")`)."
    )]
    WhenClauseNotBoolean {
        /// The `when` expression that was evaluated.
        when: String,
        /// The JSON value the expression produced, for diagnostics.
        actual: String,
    },

    /// Import JQ package error.
    #[error("Import JQ package '{package}' failed: {error}")]
    ImportError {
        /// Package that caused the error.
        package: String,
        /// Error message.
        error: String,
    },

    /// Invalid template pattern.
    #[error("Invalid template pattern: {error}")]
    InvalidTemplatePattern {
        /// Error message.
        error: String,
    },

    /// The serialization of the context failed.
    #[error("The serialization of the context failed: {error}")]
    ContextSerializationFailed {
        /// Error message.
        error: String,
    },

    /// Duplicate parameter key.
    #[error("Duplicate parameter key '{key}': {error}")]
    DuplicateParamKey {
        /// The duplicate key.
        key: String,
        /// Error message.
        error: String,
    },

    /// Invalid case convention.
    #[error("`{case}` is not a valid case convention. Valid case conventions are: lower_case, upper_case, title_case, snake_case, kebab_case, camel_case, pascal_case, screaming_snake_case, and screaming_kebab_case.")]
    InvalidCaseConvention {
        /// The invalid case
        case: String,
    },

    /// Invalid Markdown text.
    #[error("Invalid Markdown content: {error}")]
    InvalidMarkdown {
        /// Error message.
        error: String,
    },

    /// Failed to serialize data.
    #[error("Serialization failed: {error}")]
    SerializationError {
        /// Error message.
        error: String,
    },

    /// Output file operation failed.
    #[error("Output file `{path}` failed: {error}")]
    OutputFileError {
        /// File path.
        path: PathBuf,
        /// Error message.
        error: String,
    },

    /// Invalid annotation filter path syntax.
    #[error("Invalid annotation path `{path}`: {error}")]
    #[diagnostic(help(
        "Use dot-separated segments with an optional trailing `*` wildcard (e.g. `value`, `code_generation.*`), or JSON-quoted literal keys (e.g. `\"com.example\".flag`)."
    ))]
    InvalidAnnotationPath {
        /// The rejected path string.
        path: String,
        /// The validation error message.
        error: String,
    },

    /// Attempted to deny a built-in unfilterable annotation key.
    #[error("Cannot deny built-in unfilterable annotation key `{key}` (matched by `{path}`)")]
    #[diagnostic(help(
        "Remove `{path}` from `[package.annotations].deny`; `{key}` is required for dependency resolution and is always preserved."
    ))]
    UnfilterableAnnotationKey {
        /// The path expression from the denylist.
        path: String,
        /// The protected root annotation key.
        key: String,
    },

    /// An internal logic error that should not occur in normal operation.
    #[error("Internal error: {0}")]
    InternalError(String),

    /// Warning emitted when a dependency schema is not present in an offline cache
    /// and must be omitted from the materialized dependency map.
    #[error(
        "Dependency `{schema_url}` is not available in the schema cache and will be omitted from materialized dependencies"
    )]
    #[diagnostic(severity(warning))]
    MissingDependencyWarning {
        /// The missing dependency's schema URL.
        schema_url: String,
    },

    /// Resolver error.
    #[error("Resolver error: {0}")]
    ResolverError(#[from] weaver_resolver::Error),

    /// Schema error.
    #[error("Schema error: {0}")]
    SchemaError(#[from] weaver_resolved_schema::error::Error),

    /// A generic container for multiple errors.
    #[error("Errors:\n{0:#?}")]
    CompoundError(Vec<Error>),
}

impl WeaverError<Error> for Error {
    fn compound(errors: Vec<Error>) -> Error {
        Self::compound_error(errors)
    }
}

impl From<Error> for DiagnosticMessages {
    fn from(error: Error) -> Self {
        DiagnosticMessages::new(match error {
            CompoundError(errors) => errors
                .into_iter()
                .flat_map(|e| {
                    let diag_msgs: DiagnosticMessages = e.into();
                    diag_msgs.into_inner()
                })
                .collect(),
            _ => vec![DiagnosticMessage::new(error)],
        })
    }
}

impl From<std::fmt::Error> for Error {
    fn from(_: std::fmt::Error) -> Self {
        Self::TemplateEngineError {
            error: "Unexpected string formatting error".to_owned(),
        }
    }
}

#[must_use]
pub(crate) fn jinja_err_convert(e: minijinja::Error) -> Error {
    Error::WriteGeneratedCodeFailed {
        template: PathBuf::from_str(e.template_source().unwrap_or(""))
            .expect("Template source should be path"),
        error: format!("{e}"),
    }
}

impl Error {
    /// Creates a compound error from a list of errors.
    /// Note: All compound errors are flattened.
    #[must_use]
    pub fn compound_error(errors: Vec<Self>) -> Self {
        CompoundError(
            errors
                .into_iter()
                .flat_map(|e| match e {
                    CompoundError(errors) => errors,
                    e => vec![e],
                })
                .collect(),
        )
    }
}
