// SPDX-License-Identifier: Apache-2.0

//! # Weaver Configuration (weaver.yaml)
//!
//! This module defines the `WeaverConfig` structure, which is used to represent and manage the
//! configuration for the Weaver CLI. The configuration is primarily sourced from `weaver.yaml`
//! files, which can be found in various directories, including the user's home directory. This
//! structure supports loading, merging, and overriding configurations from multiple files. The
//! configuration options include text mappings, template settings, whitespace control, comment
//! settings, and more.
//!
//! ## Configuration Resolution
//!
//! Configurations are loaded and merged in the following order of precedence:
//!
//! 1. The `<path>/weaver.yaml` file
//! 2. Any `weaver.yaml` files found in parent directories of the specified path
//! 3. The `$HOME/.weaver/weaver.yaml` file
//!
//! Note: (1) overrides (2), which overrides (3)

#![allow(rustdoc::invalid_html_tags)]

use std::collections::{BTreeMap, HashMap};
use std::fmt::{Display, Formatter};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use convert_case::{Boundary, Converter, Pattern};
use dirs::home_dir;
use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use weaver_common::{
    jq::{JqLimits, JqOverrides},
    vdir::ByteSizeLimit,
    CountLimit,
};

use crate::error::Error;
use crate::error::Error::InvalidConfigFile;
use crate::file_loader::{FileContent, FileLoader};
use crate::formats::html::HtmlRenderOptions;
use crate::formats::markdown::MarkdownRenderOptions;
use crate::formats::WordWrapConfig;
use crate::WEAVER_YAML;

/// Weaver configuration.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct WeaverConfig {
    /// Type mapping for target specific types (OTel types -> Target language types).
    /// Deprecated: Use `text_maps` instead.
    pub(crate) type_mapping: Option<HashMap<String, String>>,
    /// Configuration of the `text_map` filter. This maps specific terms or phrases
    /// from one context to another, typically used in code generation.
    pub(crate) text_maps: Option<HashMap<String, HashMap<String, String>>>,
    /// Configuration for the template syntax, allowing for the
    /// definition of custom block and variable delimiters.
    #[serde(default)]
    pub(crate) template_syntax: TemplateSyntax,
    /// Configuration controlling whitespace behavior in template rendering.
    #[serde(default)]
    pub(crate) whitespace_control: WhitespaceControl,

    /// Configuration for comment formatting across various languages or styles.
    #[serde(default)]
    pub(crate) comment_formats: Option<HashMap<String, CommentFormat>>,
    /// The default format to use for comments if none is specified in the `comment`
    /// filter.
    pub(crate) default_comment_format: Option<String>,

    /// Parameters for the templates.
    /// These parameters can be overridden by parameters passed to the CLI.
    /// Note: We use a `BTreeMap` to ensure that the parameters are sorted by key
    /// when serialized to YAML. This is useful for testing purposes.
    pub(crate) params: Option<BTreeMap<String, Value>>,

    /// Configuration for the templates.
    pub(crate) templates: Option<Vec<TemplateConfig>>,

    /// List of acronyms to be considered as unmodifiable words in the case
    /// conversion.
    pub(crate) acronyms: Option<Vec<String>>,
    /// JQ modules added to Weaver's built-in filter prelude.
    pub(crate) jq_modules: Option<Vec<PathBuf>>,
    /// Maximum number of output values a single `jaq` filter execution may yield.
    #[serde(default)]
    pub(crate) jq_max_results: Option<CountLimit>,
    /// Maximum cumulative serialized JSON bytes a single `jaq` filter execution may yield.
    #[serde(default)]
    pub(crate) jq_max_output_bytes: Option<ByteSizeLimit>,
    /// Maximum number of runtime errors collected from a `jaq` filter stream before stopping.
    #[serde(default)]
    pub(crate) jq_max_errors: Option<CountLimit>,
}

/// Case convention for naming of functions and structs.
#[derive(Deserialize, Clone, Debug)]
#[allow(clippy::enum_variant_names)]
pub enum CaseConvention {
    /// Lower case convention (e.g. lowercase).
    #[serde(rename = "lowercase")]
    LowerCase,
    /// Upper case convention (e.g. UPPERCASE).
    #[serde(rename = "UPPERCASE")]
    UpperCase,
    /// Title case convention (e.g. Title Case).
    #[serde(rename = "TitleCase")]
    TitleCase,
    /// Pascal case convention (e.g. PascalCase).
    #[serde(rename = "PascalCase")]
    PascalCase,
    /// Camel case convention (e.g. camelCase).
    #[serde(rename = "camelCase")]
    CamelCase,
    /// Snake case convention (e.g. snake_case).
    #[serde(rename = "snake_case")]
    SnakeCase,
    /// Screaming snake case convention (e.g. SCREAMING_SNAKE_CASE).
    #[serde(rename = "SCREAMING_SNAKE_CASE")]
    ScreamingSnakeCase,
    /// Kebab case convention (e.g. kebab-case).
    #[serde(rename = "kebab-case")]
    KebabCase,
    /// Screaming kebab case convention (e.g. SCREAMING-KEBAB-CASE).
    #[serde(rename = "SCREAMING-KEBAB-CASE")]
    ScreamingKebabCase,
}

/// Parameters defined in the command line via the `--params` argument.
#[derive(Deserialize, Debug, Clone, Default)]
pub struct Params {
    /// Parameters for the templates.
    #[serde(default)]
    pub params: HashMap<String, Value>,
}

impl Params {
    /// Create a new `Params` struct from a slice of key-value pairs.
    #[must_use]
    pub fn from_key_value_pairs(params: &[(&str, Value)]) -> Self {
        Params {
            params: params
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.to_owned()))
                .collect(),
        }
    }
}

/// Application mode defining how to apply a template on the result of a
/// filter applied on a registry.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
#[serde(rename_all = "snake_case")]
pub enum ApplicationMode {
    /// Apply the template to the output of the filter as a whole.
    Single,
    /// Apply the template to each item of the list returned by the filter.
    Each,
}

/// Auto-escape mode for a template's output.
/// `none` (default): no escaping.
/// `html`: escape `<`, `>`, `&`, `"`, `'`, `/` for HTML/XML.
/// `json`: serialize values as JSON (suitable for JSON/YAML embedding).
///
/// This mirrors `minijinja::AutoEscape` but adds serde support for
/// deserialization from `weaver.yaml`.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AutoEscapeMode {
    #[default]
    None,
    Html,
    Json,
}

impl From<&AutoEscapeMode> for minijinja::AutoEscape {
    fn from(mode: &AutoEscapeMode) -> Self {
        match mode {
            AutoEscapeMode::None => minijinja::AutoEscape::None,
            AutoEscapeMode::Html => minijinja::AutoEscape::Html,
            AutoEscapeMode::Json => minijinja::AutoEscape::Json,
        }
    }
}

/// A template configuration.
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "snake_case")]
pub(crate) struct TemplateConfig {
    /// The template pattern used to identify when this template configuration
    /// must be applied to a specific template file.
    #[serde(alias = "pattern")] // Alias for backward compatibility.
    pub(crate) template: Glob,
    /// The filter to apply to the registry before applying the template.
    /// Applying a filter to a registry will return a list of elements from the
    /// registry that satisfy the filter.
    /// By default, the filter is set to "." which means that the whole registry
    /// is returned.
    #[serde(default = "default_filter")]
    pub(crate) filter: String,
    /// The mode to apply the template.
    /// `single`: Apply the template to the output of the filter as a whole.
    /// `each`: Apply the template to each item of the list returned by the filter.
    pub(crate) application_mode: ApplicationMode,
    /// Parameters for the current template. All the parameters defined here will
    /// override the parameters defined in the `params` section of the configuration.
    /// These parameters can be overridden by parameters passed to the CLI.
    /// Note: We use a `BTreeMap` to ensure that the parameters are sorted by key
    /// when serialized to YAML. This is useful for testing purposes.
    pub(crate) params: Option<BTreeMap<String, Value>>,
    /// An optional file name defining where to write the output of the template.
    /// This name is relative to the output directory.
    /// The default value of this path is the same as the input file path.
    /// This file path can be a Jinja expression referencing the parameters.
    pub(crate) file_name: Option<String>,
    /// Auto-escape mode for this template's output.
    /// `none` (default): no escaping.
    /// `html`: escape `<`, `>`, `&`, `"`, `'`, `/` for HTML/XML.
    /// `json`: serialize values as JSON (suitable for JSON/YAML embedding).
    /// Within a template, `{% autoescape false %}` blocks can selectively
    /// disable escaping for sections.
    #[serde(default)]
    pub(crate) auto_escape: AutoEscapeMode,
    /// An optional JQ expression gating whether this template is applied.
    /// Like `filter`, it is evaluated against the resolved registry, with the
    /// template parameters exposed as JQ variables under `$params` (e.g.
    /// `$params.gen_readme == true`). It must evaluate to a single boolean:
    /// `true` applies the template, `false` skips it. Any other output — a
    /// non-boolean value or an empty stream (e.g. `.groups[] | select(...)`
    /// matching nothing) — is an error, so use `any(...)`/`all(...)` or an
    /// explicit comparison to produce a boolean. When absent, the template is
    /// always applied.
    pub(crate) when: Option<String>,
}

fn default_filter() -> String {
    ".".to_owned()
}

/// A template matcher.
pub struct TemplateMatcher<'a> {
    templates: &'a [TemplateConfig],
    glob_set: GlobSet,
}

impl<'a> TemplateMatcher<'a> {
    pub(crate) fn matches<P: AsRef<Path>>(&self, path: P) -> Vec<&'a TemplateConfig> {
        self.glob_set
            .matches(path)
            .into_iter()
            .map(|i| &self.templates[i])
            .collect()
    }
}

/// Syntax configuration for the template engine.
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct TemplateSyntax {
    /// The start of a block.
    pub block_start: Option<String>,
    /// The end of a block.
    pub block_end: Option<String>,
    /// The start of a variable.
    pub variable_start: Option<String>,
    /// The end of a variable.
    pub variable_end: Option<String>,
    /// The start of a comment.
    pub comment_start: Option<String>,
    /// The end of a comment.
    pub comment_end: Option<String>,
}

impl TemplateSyntax {
    /// Override the current `TemplateSyntax` with the `TemplateSyntax` passed as argument.
    /// The merge is done in place. The `TemplateSyntax` passed as argument will be consumed and
    /// used to override the current `TemplateSyntax`.
    pub fn override_with(&mut self, other: TemplateSyntax) {
        if other.block_start.is_some() {
            self.block_start = other.block_start;
        }
        if other.block_end.is_some() {
            self.block_end = other.block_end;
        }
        if other.variable_start.is_some() {
            self.variable_start = other.variable_start;
        }
        if other.variable_end.is_some() {
            self.variable_end = other.variable_end;
        }
        if other.comment_start.is_some() {
            self.comment_start = other.comment_start;
        }
        if other.comment_end.is_some() {
            self.comment_end = other.comment_end;
        }
    }
}

/// Whitespace control configuration for the template engine.
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct WhitespaceControl {
    /// Configures the behavior of the first newline after a block.
    /// See <https://docs.rs/minijinja/latest/minijinja/struct.Environment.html#method.set_trim_blocks>
    pub trim_blocks: Option<bool>,
    /// Configures the behavior of leading spaces and tabs from the start of a line to a block.
    /// See <https://docs.rs/minijinja/latest/minijinja/struct.Environment.html#method.set_lstrip_blocks>
    pub lstrip_blocks: Option<bool>,
    /// Configures whether trailing newline are preserved when rendering templates.
    /// See <https://docs.rs/minijinja/latest/minijinja/struct.Environment.html#method.set_keep_trailing_newline>
    pub keep_trailing_newline: Option<bool>,
}

impl WhitespaceControl {
    /// Override the current `WhitespaceControl` with the `WhitespaceControl` passed as argument.
    /// The merge is done in place. The `WhitespaceControl` passed as argument will be consumed and
    /// used to override the current `WhitespaceControl`.
    pub fn override_with(&mut self, other: WhitespaceControl) {
        if other.trim_blocks.is_some() {
            self.trim_blocks = other.trim_blocks;
        }
        if other.lstrip_blocks.is_some() {
            self.lstrip_blocks = other.lstrip_blocks;
        }
        if other.keep_trailing_newline.is_some() {
            self.keep_trailing_newline = other.keep_trailing_newline;
        }
    }
}

/// The different supported formats for rendering comments.
#[derive(Deserialize, Serialize, Debug, Clone)]
#[serde(tag = "format")]
#[serde(rename_all = "snake_case")]
pub enum RenderFormat {
    /// Markdown format.
    Markdown(MarkdownRenderOptions),
    /// HTML format.
    Html(HtmlRenderOptions),
}

impl Default for RenderFormat {
    fn default() -> Self {
        RenderFormat::Markdown(MarkdownRenderOptions::default())
    }
}

/// Used to set a default value for a boolean field in a struct.
#[must_use]
pub const fn default_bool<const V: bool>() -> bool {
    V
}

/// Configuration for the comment format. This configuration is used
/// by the comment filter to format comments.
#[derive(Deserialize, Serialize, Debug, Clone, Default)]
#[serde(rename_all = "snake_case")]
pub struct CommentFormat {
    /// Options for a specific format
    #[serde(flatten)]
    pub(crate) format: RenderFormat,

    /// A comment header (e.g. in Java `/**`).
    pub(crate) header: Option<String>,
    /// A comment prefix (e.g. in Java ` * `).
    pub(crate) prefix: Option<String>,
    /// A comment footer (e.g. in Java ` */`).
    pub(crate) footer: Option<String>,
    /// The type of indentation to use for the comment (space by default).
    #[serde(default)]
    pub(crate) indent_type: IndentType,

    /// Flag to trim the comment content.
    #[serde(default = "default_bool::<true>")]
    pub trim: bool,
    /// Flag to remove trailing dots from the comment content.
    #[serde(default = "default_bool::<false>")]
    pub remove_trailing_dots: bool,
    /// Flag to enforce trailing dots on the comment content.
    #[serde(default = "default_bool::<false>")]
    pub enforce_trailing_dots: bool,

    /// Configuration of word-wrapping behavior for comments.
    #[serde(default)]
    pub word_wrap: WordWrapConfig,
}

/// The type of indentation to use for the comment.
#[derive(Deserialize, Serialize, Debug, Clone, Default)]
pub enum IndentType {
    /// Use spaces for indentation.
    #[default]
    Space,
    /// Use tabs for indentation.
    Tab,
}

impl Display for IndentType {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            IndentType::Space => write!(f, "space"),
            IndentType::Tab => write!(f, "tab"),
        }
    }
}

impl Default for CaseConvention {
    /// Default case convention is PascalCase
    fn default() -> Self {
        CaseConvention::PascalCase
    }
}

impl CaseConvention {
    pub(crate) fn convert(&self, text: &str) -> String {
        // The converters are cached to avoid re-creating them for each conversion.
        // We use a `OnceLock` to ensure that the converters are created only once and
        // are thread-safe.
        static LOWER_CASE: OnceLock<Converter> = OnceLock::new();
        static UPPER_CASE: OnceLock<Converter> = OnceLock::new();
        static CAMEL_CASE: OnceLock<Converter> = OnceLock::new();
        static TITLE_CASE: OnceLock<Converter> = OnceLock::new();
        static KEBAB_CASE: OnceLock<Converter> = OnceLock::new();
        static SCREAMING_KEBAB_CASE: OnceLock<Converter> = OnceLock::new();
        static PASCAL_CASE: OnceLock<Converter> = OnceLock::new();
        static SNAKE_CASE: OnceLock<Converter> = OnceLock::new();
        static SCREAMING_SNAKE_CASE: OnceLock<Converter> = OnceLock::new();

        fn new_converter<T: ToString>(pattern: Pattern, delim: T) -> Converter {
            // For all case converters, we do not consider digits
            // as boundaries.
            Converter::new()
                .remove_boundary(Boundary::DigitLower)
                .remove_boundary(Boundary::DigitUpper)
                .remove_boundary(Boundary::UpperDigit)
                .remove_boundary(Boundary::LowerDigit)
                .set_pattern(pattern)
                .set_delimiter(delim)
        }

        let text = text.replace('.', "_");
        match self {
            CaseConvention::LowerCase => LOWER_CASE
                .get_or_init(|| {
                    new_converter(Pattern::Lowercase, " ").add_boundary(Boundary::Space)
                })
                .convert(&text),
            CaseConvention::UpperCase => UPPER_CASE
                .get_or_init(|| {
                    new_converter(Pattern::Uppercase, " ").add_boundary(Boundary::Space)
                })
                .convert(&text),
            CaseConvention::TitleCase => TITLE_CASE
                .get_or_init(|| new_converter(Pattern::Capital, " ").add_boundary(Boundary::Space))
                .convert(&text),
            CaseConvention::PascalCase => PASCAL_CASE
                .get_or_init(|| {
                    new_converter(Pattern::Capital, "").add_boundary(Boundary::LowerUpper)
                })
                .convert(&text),
            CaseConvention::CamelCase => CAMEL_CASE
                .get_or_init(|| {
                    new_converter(Pattern::Camel, "").add_boundary(Boundary::LowerUpper)
                })
                .convert(&text),
            CaseConvention::SnakeCase => SNAKE_CASE
                .get_or_init(|| {
                    new_converter(Pattern::Lowercase, "_").add_boundary(Boundary::Underscore)
                })
                .convert(&text),
            CaseConvention::ScreamingSnakeCase => SCREAMING_SNAKE_CASE
                .get_or_init(|| {
                    new_converter(Pattern::Uppercase, "_").add_boundary(Boundary::Underscore)
                })
                .convert(&text),
            CaseConvention::KebabCase => KEBAB_CASE
                .get_or_init(|| {
                    new_converter(Pattern::Lowercase, "-").add_boundary(Boundary::Hyphen)
                })
                .convert(&text),
            CaseConvention::ScreamingKebabCase => SCREAMING_KEBAB_CASE
                .get_or_init(|| {
                    new_converter(Pattern::Uppercase, "-").add_boundary(Boundary::Hyphen)
                })
                .convert(&text),
        }
    }
}

impl Default for WeaverConfig {
    fn default() -> Self {
        Self {
            type_mapping: None,
            text_maps: None,
            template_syntax: TemplateSyntax {
                block_start: Some("{%".to_owned()),
                block_end: Some("%}".to_owned()),
                variable_start: Some("{{".to_owned()),
                variable_end: Some("}}".to_owned()),
                comment_start: Some("{#".to_owned()),
                comment_end: Some("#}".to_owned()),
            },
            whitespace_control: Default::default(),
            comment_formats: None,
            default_comment_format: None,
            params: None,
            templates: None,
            acronyms: None,
            jq_modules: None,
            jq_max_results: None,
            jq_max_output_bytes: None,
            jq_max_errors: None,
        }
    }
}

impl WeaverConfig {
    /// Attempts to load and build a `WeaverConfig` from configuration files found in the specified
    /// path. Configuration files are loaded in the following order of precedence:
    ///
    /// 1. The `<path>/weaver.yaml` file.
    /// 2. Any `weaver.yaml` files found in parent directories of the specified path, up to the root
    ///    directory.
    /// 3. The `$HOME/.weaver/weaver.yaml` file.
    pub fn try_from_path<P: AsRef<Path>>(path: P) -> Result<Self, Error> {
        let configs = Self::collect_from_path(path);
        Self::resolve_from(&configs)
    }

    /// Attempts to load all the configuration files and build a unique `WeaverConfig` from the
    /// specified configuration files. The last files in the list will override the first ones.
    ///
    /// This method can fail if any of the configuration content is not a valid YAML file or if the
    /// configuration content can't be deserialized into a `WeaverConfig` struct.
    pub fn try_from_config_files<P: AsRef<Path>>(config_files: &[P]) -> Result<Self, Error> {
        let mut configs = Vec::new();
        for config in config_files {
            configs.push(FileContent::try_from_path(config)?);
        }
        WeaverConfig::resolve_from(&configs)
    }

    /// Attempts to load and build a `weaver.yaml` file from the specified file loader. This
    /// constructor is only initializing the configuration from a single weaver.yaml file found
    /// in the loader. If no file is found, the default configuration is returned.
    pub fn try_from_loader(
        loader: &(impl FileLoader + Send + Sync + 'static),
    ) -> Result<Self, Error> {
        log::debug!(
            "Searching for Weaver configuration from {} at {:?}",
            WEAVER_YAML,
            loader.root().display()
        );
        match loader.load_file(WEAVER_YAML)? {
            Some(config) => Self::resolve_from(&[config]),
            None => Ok(WeaverConfig::default()),
        }
    }

    /// Builds the Weaver configuration from a collection of configurations passed in parameter.
    /// The first configuration in the slice is loaded, then if present, the second configuration
    /// overrides the first one, and so on. This process is named "configuration resolution".
    ///
    /// This method can fail if any of the configuration content is not a valid YAML file or if the
    /// configuration content can't be deserialized into a `WeaverConfig` struct.
    fn resolve_from(configs: &[FileContent]) -> Result<WeaverConfig, Error> {
        if configs.is_empty() {
            log::debug!("No configuration file found. Using default config.");
            return Ok(WeaverConfig::default());
        }

        // The default configuration is used as a base for the resolution.
        let mut config = WeaverConfig::default();

        // Each configuration is loaded and merged into the current configuration.
        for conf in configs {
            let mut weaver_config: WeaverConfig =
                serde_saphyr::from_str(&conf.content).map_err(|e| InvalidConfigFile {
                    config_file: conf.path.clone(),
                    error: e.to_string(),
                })?;
            weaver_config.resolve_jq_modules(&conf.path);
            log::debug!("Loaded Weaver configuration from {}", conf.path.display());
            config.override_with(weaver_config);
        }

        log::trace!("Using the following Weaver configuration: {config:#?}");
        Ok(config)
    }

    fn collect_from_path<P: AsRef<Path>>(path: P) -> Vec<FileContent> {
        let mut file_contents = Vec::new();

        // Detect all the weaver.yaml files in the path and parent folder.
        let mut current_path = path.as_ref();
        loop {
            if let Ok(file_content) = FileContent::try_from_path(current_path.join("weaver.yaml")) {
                file_contents.push(file_content);
            }

            if let Some(parent) = current_path.parent() {
                current_path = parent;
            } else {
                break;
            }
        }

        // Add the configuration from the home directory.
        if let Some(home_dir) = home_dir() {
            if let Ok(file_content) =
                FileContent::try_from_path(home_dir.join(".weaver/weaver.yaml"))
            {
                file_contents.push(file_content);
            }
        }

        file_contents.reverse();
        file_contents
    }

    /// Return a template matcher for the target configuration.
    pub fn template_matcher(&self) -> Result<TemplateMatcher<'_>, Error> {
        if let Some(templates) = &self.templates {
            let mut builder = GlobSetBuilder::new();

            for template in templates.iter() {
                _ = builder.add(template.template.clone());
            }

            builder
                .build()
                .map_err(|e| Error::InvalidTemplatePattern {
                    error: e.to_string(),
                })
                .map(|glob_set| TemplateMatcher {
                    templates,
                    glob_set,
                })
        } else {
            Ok(TemplateMatcher {
                templates: &[],
                glob_set: GlobSet::empty(),
            })
        }
    }

    /// Override the current `WeaverConfig` with the `WeaverConfig` passed as argument.
    /// The merge is done in place. The `WeaverConfig` passed as argument will be consumed and used
    /// to override the current `WeaverConfig`.
    pub fn override_with(&mut self, child: WeaverConfig) {
        if child.type_mapping.is_some() {
            self.type_mapping = child.type_mapping;
        }
        if child.text_maps.is_some() {
            self.text_maps = child.text_maps;
        }
        self.template_syntax.override_with(child.template_syntax);
        self.whitespace_control
            .override_with(child.whitespace_control);

        // If the `comment_formats` are defined in the child configuration, they override the
        // parent configuration.
        if child.comment_formats.is_some() {
            self.comment_formats = child.comment_formats;
        }
        if child.default_comment_format.is_some() {
            self.default_comment_format = child.default_comment_format;
        }

        if let Some(other_params) = child.params {
            // `params` are merged in an additive way. For example, if a parameter is defined in
            // the `params` section of a template, then the final `params` section for this template
            // will include both the `params` inherited from the file-level configuration and the
            // `params` defined in the template configuration.
            // If the override is a parameter set to null, then this parameter is removed from the
            // final `params` section.
            for (key, value) in other_params {
                if value.is_null() {
                    // If the value is null, the key is removed from the parameters.
                    if let Some(params) = &mut self.params {
                        // We don't need to do anything with the previous value, so we can ignore
                        // the result of the remove operation.
                        _ = params.remove(&key);
                    }
                } else {
                    // If the key is already defined, the value is overridden. So no need to check if
                    // the key is already present.
                    _ = self
                        .params
                        .get_or_insert_with(BTreeMap::new)
                        .insert(key, value);
                }
            }
        }
        if child.templates.is_some() {
            self.templates = child.templates;
        }
        if child.acronyms.is_some() {
            self.acronyms = child.acronyms;
        }
        self.merge_jq_modules(child.jq_modules);
        self.apply_jq_overrides(JqOverrides {
            max_results: child.jq_max_results,
            max_output_bytes: child.jq_max_output_bytes,
            max_errors: child.jq_max_errors,
        });
    }

    /// Applies explicit [`JqOverrides`] (e.g. from `.weaver.toml` `[template]` or CLI flags)
    /// on top of this template package configuration.
    pub fn apply_jq_overrides(&mut self, overrides: JqOverrides) {
        if overrides.max_results.is_some() {
            self.jq_max_results = overrides.max_results;
        }
        if overrides.max_output_bytes.is_some() {
            self.jq_max_output_bytes = overrides.max_output_bytes;
        }
        if overrides.max_errors.is_some() {
            self.jq_max_errors = overrides.max_errors;
        }
    }

    /// Resolves the effective [`JqLimits`] for template filter evaluation.
    #[must_use]
    pub fn jq_limits(&self) -> JqLimits {
        let mut limits = JqLimits::default();
        limits.apply_overrides(JqOverrides {
            max_results: self.jq_max_results,
            max_output_bytes: self.jq_max_output_bytes,
            max_errors: self.jq_max_errors,
        });
        limits
    }

    /// Merge additional acronyms from a higher-precedence source, such as the
    /// project-level `.weaver.toml` `[template]` section, into the template
    /// package's own acronyms (from `weaver.yaml`).
    ///
    /// On a case-insensitive collision the toml file wins.
    pub fn merge_acronyms(&mut self, acronyms: Option<Vec<String>>) {
        let Some(incoming) = acronyms else {
            return;
        };
        let mut merged = self.acronyms.take().unwrap_or_default();
        for acronym in incoming {
            let acronym_lower = acronym.to_lowercase();
            match merged
                .iter_mut()
                .find(|existing| existing.to_lowercase() == acronym_lower)
            {
                Some(existing) => *existing = acronym,
                None => merged.push(acronym),
            }
        }
        self.acronyms = Some(merged);
    }

    /// Merge additional `text_maps` from a higher-precedence source, such as the
    /// project-level `.weaver.toml` `[template]` section, into the template
    /// package's own `text_maps` (from `weaver.yaml`).
    ///
    /// On a name conflict the incoming (toml) map replaces the yaml.
    pub fn merge_text_maps(&mut self, text_maps: Option<HashMap<String, HashMap<String, String>>>) {
        let Some(incoming) = text_maps else {
            return;
        };
        self.text_maps
            .get_or_insert_with(HashMap::new)
            .extend(incoming);
    }

    /// Append JQ modules from a higher-precedence configuration source.
    ///
    /// Modules keep their declaration order. Later modules therefore take
    /// precedence when they define the same filter.
    pub fn merge_jq_modules(&mut self, jq_modules: Option<Vec<PathBuf>>) {
        let Some(incoming) = jq_modules else {
            return;
        };
        self.jq_modules
            .get_or_insert_with(Vec::new)
            .extend(incoming);
    }

    fn resolve_jq_modules(&mut self, config_path: &Path) {
        let Some(jq_modules) = self.jq_modules.as_mut() else {
            return;
        };
        let base = config_path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let base = base.canonicalize().unwrap_or_else(|_| base.to_path_buf());
        for module in jq_modules {
            if module.is_relative() {
                *module = base.join(&*module);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crate::config::{ApplicationMode, WeaverConfig};
    use crate::file_loader::FileContent;

    #[test]
    fn test_type_mapping_override_with() {
        // If defined in both, the local configuration should override the parent configuration.
        let mut parent: WeaverConfig =
            serde_saphyr::from_str("type_mapping: {a: \"b\", c: \"d\"}").unwrap();
        let local: WeaverConfig = serde_saphyr::from_str("type_mapping: {a: \"e\"}").unwrap();
        parent.override_with(local);
        assert_eq!(
            parent.type_mapping,
            Some([("a".to_owned(), "e".to_owned())].iter().cloned().collect())
        );
        let mut parent: WeaverConfig = WeaverConfig::default();
        let local: WeaverConfig = serde_saphyr::from_str("type_mapping: {a: \"e\"}").unwrap();
        parent.override_with(local);
        assert_eq!(
            parent.type_mapping,
            Some([("a".to_owned(), "e".to_owned())].iter().cloned().collect())
        );
        let mut parent: WeaverConfig =
            serde_saphyr::from_str("type_mapping: {a: \"b\", c: \"d\"}").unwrap();
        let local = WeaverConfig::default();
        parent.override_with(local);
        assert_eq!(
            parent.type_mapping,
            Some(
                [
                    ("a".to_owned(), "b".to_owned()),
                    ("c".to_owned(), "d".to_owned())
                ]
                .iter()
                .cloned()
                .collect()
            )
        );
    }

    #[test]
    fn test_text_maps_override_with() {
        // If defined in both, the local configuration should override the parent configuration.
        let mut parent: WeaverConfig =
            serde_saphyr::from_str("text_maps: {a: {b: \"c\"}, d: {e: \"f\"}}").unwrap();
        let local: WeaverConfig = serde_saphyr::from_str("text_maps: {a: {b: \"g\"}}").unwrap();
        parent.override_with(local);
        assert_eq!(
            parent.text_maps,
            Some(
                [(
                    "a".to_owned(),
                    [("b".to_owned(), "g".to_owned())].iter().cloned().collect()
                )]
                .iter()
                .cloned()
                .collect()
            )
        );
        let mut parent: WeaverConfig = WeaverConfig::default();
        let local: WeaverConfig = serde_saphyr::from_str("text_maps: {a: {b: \"g\"}}").unwrap();
        parent.override_with(local);
        assert_eq!(
            parent.text_maps,
            Some(
                [(
                    "a".to_owned(),
                    [("b".to_owned(), "g".to_owned())].iter().cloned().collect()
                )]
                .iter()
                .cloned()
                .collect()
            )
        );
        let mut parent: WeaverConfig =
            serde_saphyr::from_str("text_maps: {a: {b: \"c\"}, d: {e: \"f\"}}").unwrap();
        let local = WeaverConfig::default();
        parent.override_with(local);
        assert_eq!(
            parent.text_maps,
            Some(
                [
                    (
                        "a".to_owned(),
                        [("b".to_owned(), "c".to_owned())].iter().cloned().collect()
                    ),
                    (
                        "d".to_owned(),
                        [("e".to_owned(), "f".to_owned())].iter().cloned().collect()
                    )
                ]
                .iter()
                .cloned()
                .collect()
            )
        );
    }

    #[test]
    fn test_template_syntax_override_with() {
        // If defined in both, the local configuration should override the parent configuration.
        let mut parent: WeaverConfig = serde_saphyr::from_str(
            "template_syntax: {block_start: \"{{\", block_end: \"}}\", variable_start: \"#\"}",
        )
        .unwrap();
        let local: WeaverConfig =
            serde_saphyr::from_str("template_syntax: {block_start: \"[[\", block_end: \"]]\"}")
                .unwrap();
        parent.override_with(local);
        assert_eq!(parent.template_syntax.block_start, Some("[[".to_owned()));
        assert_eq!(parent.template_syntax.block_end, Some("]]".to_owned()));
        assert_eq!(parent.template_syntax.variable_start, Some("#".to_owned()));
        let mut parent: WeaverConfig = WeaverConfig::default();
        let local: WeaverConfig =
            serde_saphyr::from_str("template_syntax: {block_start: \"[[\", block_end: \"]]\"}")
                .unwrap();
        parent.override_with(local);
        assert_eq!(parent.template_syntax.block_start, Some("[[".to_owned()));
        assert_eq!(parent.template_syntax.block_end, Some("]]".to_owned()));
        assert_eq!(parent.template_syntax.variable_start, Some("{{".to_owned()));
    }

    #[test]
    fn test_whitespace_control_override_with() {
        // If defined in both, the local configuration should override the parent configuration.
        let mut parent: WeaverConfig =
            serde_saphyr::from_str("whitespace_control: {trim_blocks: true, lstrip_blocks: true}")
                .unwrap();
        let local: WeaverConfig =
            serde_saphyr::from_str("whitespace_control: {lstrip_blocks: false}").unwrap();
        parent.override_with(local);
        assert_eq!(parent.whitespace_control.trim_blocks, Some(true));
        assert_eq!(parent.whitespace_control.lstrip_blocks, Some(false));
        assert_eq!(parent.whitespace_control.keep_trailing_newline, None);
        let mut parent: WeaverConfig = WeaverConfig::default();
        let local: WeaverConfig = serde_saphyr::from_str("whitespace_control: {trim_blocks: true, lstrip_blocks: true, keep_trailing_newline: true}").unwrap();
        parent.override_with(local);
        assert_eq!(parent.whitespace_control.trim_blocks, Some(true));
        assert_eq!(parent.whitespace_control.lstrip_blocks, Some(true));
        assert_eq!(parent.whitespace_control.keep_trailing_newline, Some(true));
        let mut parent: WeaverConfig =
            serde_saphyr::from_str("whitespace_control: {trim_blocks: true, lstrip_blocks: true}")
                .unwrap();
        let local = WeaverConfig::default();
        parent.override_with(local);
        assert_eq!(parent.whitespace_control.trim_blocks, Some(true));
        assert_eq!(parent.whitespace_control.lstrip_blocks, Some(true));
        assert_eq!(parent.whitespace_control.keep_trailing_newline, None);
    }

    #[test]
    fn test_params_override_with() {
        // If defined in both, the local configuration should override the parent configuration.
        let mut parent: WeaverConfig = serde_saphyr::from_str("params: {a: 1, b: 2}").unwrap();
        let local: WeaverConfig = serde_saphyr::from_str("params: {a: 3}").unwrap();
        parent.override_with(local);
        assert_eq!(
            parent.params,
            Some(
                [("a".to_owned(), 3.into()), ("b".to_owned(), 2.into())]
                    .iter()
                    .cloned()
                    .collect()
            )
        );
        let mut parent: WeaverConfig = WeaverConfig::default();
        let local: WeaverConfig = serde_saphyr::from_str("params: {a: 3}").unwrap();
        parent.override_with(local);
        assert_eq!(
            parent.params,
            Some([("a".to_owned(), 3.into())].iter().cloned().collect())
        );
        let mut parent: WeaverConfig = serde_saphyr::from_str("params: {a: 1, b: 2}").unwrap();
        let local = WeaverConfig::default();
        parent.override_with(local);
        assert_eq!(
            parent.params,
            Some(
                [("a".to_owned(), 1.into()), ("b".to_owned(), 2.into())]
                    .iter()
                    .cloned()
                    .collect()
            )
        );
        let mut parent: WeaverConfig = serde_saphyr::from_str("params: {a: 1, b: 2}").unwrap();
        let local: WeaverConfig = serde_saphyr::from_str("params: {}").unwrap();
        parent.override_with(local);
        assert_eq!(
            parent.params,
            Some(
                [("a".to_owned(), 1.into()), ("b".to_owned(), 2.into())]
                    .iter()
                    .cloned()
                    .collect()
            )
        );
        let mut parent: WeaverConfig = serde_saphyr::from_str("params: {a: 1, b: 2}").unwrap();
        let local: WeaverConfig = serde_saphyr::from_str(r#"params: {b: Null}"#).unwrap();
        parent.override_with(local);
        assert_eq!(
            parent.params,
            Some([("a".to_owned(), 1.into())].iter().cloned().collect())
        );
    }

    #[test]
    fn test_templates_override_with() {
        // If defined in both, the local configuration should override the parent configuration.
        let mut parent: WeaverConfig = serde_saphyr::from_str(
            "templates: [{template: \"**/parent.md\", filter: \".\", application_mode: \"single\"}]",
        )
        .unwrap();
        let local: WeaverConfig = serde_saphyr::from_str(
            "templates: [{template: \"**/local.md\", filter: \".\", application_mode: \"each\"}]",
        )
        .unwrap();
        parent.override_with(local);
        assert!(parent.templates.is_some());
        let templates = parent.templates.unwrap();
        assert_eq!(templates.len(), 1);
        assert_eq!(templates[0].template.to_string(), "**/local.md");
        assert_eq!(templates[0].filter, ".");
        assert_eq!(templates[0].application_mode, ApplicationMode::Each);
        let mut parent: WeaverConfig = WeaverConfig::default();
        let local: WeaverConfig = serde_saphyr::from_str(
            "templates: [{template: \"**/local.md\", filter: \".\", application_mode: \"each\"}]",
        )
        .unwrap();
        parent.override_with(local);
        assert!(parent.templates.is_some());
        let templates = parent.templates.unwrap();
        assert_eq!(templates.len(), 1);
        assert_eq!(templates[0].template.to_string(), "**/local.md");
        assert_eq!(templates[0].filter, ".");
        assert_eq!(templates[0].application_mode, ApplicationMode::Each);
        let mut parent: WeaverConfig = serde_saphyr::from_str(
            "templates: [{template: \"**/parent.md\", filter: \".\", application_mode: \"single\"}]",
        )
        .unwrap();
        let local = WeaverConfig::default();
        parent.override_with(local);
        assert!(parent.templates.is_some());
        let templates = parent.templates.unwrap();
        assert_eq!(templates.len(), 1);
        assert_eq!(templates[0].template.to_string(), "**/parent.md");
        assert_eq!(templates[0].filter, ".");
        assert_eq!(templates[0].application_mode, ApplicationMode::Single);
        let mut parent: WeaverConfig = serde_saphyr::from_str(
            "templates: [{template: \"**/parent.md\", filter: \".\", application_mode: \"single\"}]",
        )
        .unwrap();
        let local: WeaverConfig = serde_saphyr::from_str("templates: []").unwrap();
        parent.override_with(local);
        assert!(parent.templates.is_some());
        let templates = parent.templates.unwrap();
        assert_eq!(templates.len(), 0);
    }

    #[test]
    fn test_acronyms_override_with() {
        // If defined in both, the local configuration should override the parent configuration.
        let mut parent: WeaverConfig =
            serde_saphyr::from_str("acronyms: ['iOS', 'API', 'URL']").unwrap();
        let local: WeaverConfig = serde_saphyr::from_str("acronyms: ['iOS']").unwrap();
        parent.override_with(local);
        assert_eq!(parent.acronyms, Some(vec!["iOS".to_owned()]));
        let mut parent = WeaverConfig::default();
        let local: WeaverConfig =
            serde_saphyr::from_str("acronyms: ['iOS', 'API', 'URL']").unwrap();
        parent.override_with(local);
        assert_eq!(
            parent.acronyms,
            Some(vec!["iOS".to_owned(), "API".to_owned(), "URL".to_owned()])
        );
        let mut parent: WeaverConfig =
            serde_saphyr::from_str("acronyms: ['iOS', 'API', 'URL']").unwrap();
        let local = WeaverConfig::default();
        parent.override_with(local);
        assert_eq!(
            parent.acronyms,
            Some(vec!["iOS".to_owned(), "API".to_owned(), "URL".to_owned()])
        );
        let mut parent: WeaverConfig =
            serde_saphyr::from_str("acronyms: ['iOS', 'API', 'URL']").unwrap();
        let local: WeaverConfig = serde_saphyr::from_str("acronyms: []").unwrap();
        parent.override_with(local);
        assert_eq!(parent.acronyms, Some(vec![]));
    }

    #[test]
    fn test_jq_modules_override_with() {
        let mut parent: WeaverConfig =
            serde_saphyr::from_str("jq_modules: ['jq/common.jq']").unwrap();
        let child: WeaverConfig = serde_saphyr::from_str("jq_modules: ['jq/rust.jq']").unwrap();
        parent.override_with(child);

        assert_eq!(
            parent.jq_modules,
            Some(vec![
                PathBuf::from("jq/common.jq"),
                PathBuf::from("jq/rust.jq"),
            ])
        );
    }

    #[test]
    fn test_load_resolves_jq_modules_from_each_config_file() {
        let dir = tempfile::tempdir().expect("Failed to create temp dir");
        let parent_dir = dir.path().join("parent");
        let child_dir = parent_dir.join("child");
        std::fs::create_dir_all(&child_dir).expect("Failed to create config directories");
        let parent_config = parent_dir.join("weaver.yaml");
        let child_config = child_dir.join("weaver.yaml");
        std::fs::write(&parent_config, "jq_modules: ['jq/parent.jq']")
            .expect("Failed to write parent config");
        std::fs::write(&child_config, "jq_modules: ['jq/child.jq']")
            .expect("Failed to write child config");

        let config = WeaverConfig::try_from_config_files(&[parent_config, child_config])
            .expect("Failed to load template configs");
        assert_eq!(
            config.jq_modules,
            Some(vec![
                parent_dir
                    .canonicalize()
                    .expect("Failed to canonicalize parent directory")
                    .join("jq/parent.jq"),
                child_dir
                    .canonicalize()
                    .expect("Failed to canonicalize child directory")
                    .join("jq/child.jq"),
            ])
        );
    }

    #[test]
    fn test_merge_acronyms() {
        // Project acronyms are unioned with the package's, project ones appended.
        let mut config: WeaverConfig =
            serde_saphyr::from_str("acronyms: ['iOS', 'API', 'URL']").unwrap();
        config.merge_acronyms(Some(vec!["HTTP".to_owned(), "SDK".to_owned()]));
        assert_eq!(
            config.acronyms,
            Some(vec![
                "iOS".to_owned(),
                "API".to_owned(),
                "URL".to_owned(),
                "HTTP".to_owned(),
                "SDK".to_owned(),
            ])
        );

        // No project acronyms (None) keeps the package's acronyms untouched.
        let mut config: WeaverConfig =
            serde_saphyr::from_str("acronyms: ['iOS', 'API', 'URL']").unwrap();
        config.merge_acronyms(None);
        assert_eq!(
            config.acronyms,
            Some(vec!["iOS".to_owned(), "API".to_owned(), "URL".to_owned()])
        );

        // An empty project list adds nothing, leaving the package list intact.
        let mut config: WeaverConfig =
            serde_saphyr::from_str("acronyms: ['iOS', 'API', 'URL']").unwrap();
        config.merge_acronyms(Some(vec![]));
        assert_eq!(
            config.acronyms,
            Some(vec!["iOS".to_owned(), "API".to_owned(), "URL".to_owned()])
        );

        // Merging into a config with no package acronyms yields the project list.
        let mut config = WeaverConfig::default();
        config.merge_acronyms(Some(vec!["API".to_owned()]));
        assert_eq!(config.acronyms, Some(vec!["API".to_owned()]));

        // On a case-insensitive collision the project casing wins, in place.
        let mut config: WeaverConfig = serde_saphyr::from_str("acronyms: ['api', 'URL']").unwrap();
        config.merge_acronyms(Some(vec!["API".to_owned(), "SDK".to_owned()]));
        assert_eq!(
            config.acronyms,
            Some(vec!["API".to_owned(), "URL".to_owned(), "SDK".to_owned()])
        );
    }

    #[test]
    fn test_merge_text_maps() {
        use std::collections::HashMap;

        fn map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect()
        }

        // No incoming (None) leaves the package's text_maps untouched.
        let mut config: WeaverConfig =
            serde_saphyr::from_str("text_maps: {type_mapping: {int: int64}}").unwrap();
        config.merge_text_maps(None);
        assert_eq!(
            config.text_maps,
            Some([("type_mapping".to_owned(), map(&[("int", "int64")]))].into())
        );

        // A named map only the project defines is added; the package's other
        // named maps are kept.
        let mut config: WeaverConfig =
            serde_saphyr::from_str("text_maps: {type_mapping: {int: int64}}").unwrap();
        config.merge_text_maps(Some(
            [("namespace_mapping".to_owned(), map(&[("CICD", "CI/CD")]))].into(),
        ));
        assert_eq!(
            config.text_maps,
            Some(
                [
                    ("type_mapping".to_owned(), map(&[("int", "int64")])),
                    ("namespace_mapping".to_owned(), map(&[("CICD", "CI/CD")])),
                ]
                .into()
            )
        );

        // On a name conflict the project's map replaces the package's wholesale
        // (inner entries are not merged: `str` is dropped).
        let mut config: WeaverConfig =
            serde_saphyr::from_str("text_maps: {type_mapping: {int: int64, str: string}}").unwrap();
        config.merge_text_maps(Some(
            [("type_mapping".to_owned(), map(&[("int", "i64")]))].into(),
        ));
        assert_eq!(
            config.text_maps,
            Some([("type_mapping".to_owned(), map(&[("int", "i64")]))].into())
        );

        // Merging into a config with no text_maps yields the project's maps.
        let mut config = WeaverConfig::default();
        config.merge_text_maps(Some(
            [("namespace_mapping".to_owned(), map(&[("CICD", "CI/CD")]))].into(),
        ));
        assert_eq!(
            config.text_maps,
            Some([("namespace_mapping".to_owned(), map(&[("CICD", "CI/CD")]))].into())
        );
    }

    #[test]
    fn test_try_new() -> Result<(), Box<dyn std::error::Error>> {
        let configs = vec![
            FileContent::try_from_path("templates/registry/weaver.yaml").unwrap(),
            FileContent::try_from_path("templates/registry/xyz/weaver.yaml").unwrap(),
        ];
        let config =
            WeaverConfig::resolve_from(&configs).expect("Failed to load the Weaver configuration");

        assert!(config.text_maps.is_none());

        assert_eq!(config.template_syntax.block_start, Some(">".to_owned()));
        assert_eq!(config.template_syntax.block_end, Some("<<".to_owned()));
        assert_eq!(config.template_syntax.variable_start, Some("{{".to_owned()));
        assert_eq!(config.template_syntax.variable_end, Some("}}".to_owned()));
        assert_eq!(config.template_syntax.comment_start, Some("{#".to_owned()));
        assert_eq!(config.template_syntax.comment_end, Some("#}".to_owned()));

        assert_eq!(config.whitespace_control.trim_blocks, Some(true));
        assert_eq!(config.whitespace_control.lstrip_blocks, Some(false));
        assert_eq!(config.whitespace_control.keep_trailing_newline, Some(true));

        assert!(config.params.is_none());
        assert!(config.templates.is_none());
        assert!(config.acronyms.is_none());

        Ok(())
    }

    #[test]
    fn test_jq_limits_override_and_resolve() {
        let mut base = WeaverConfig::default();
        assert_eq!(base.jq_limits(), weaver_common::jq::JqLimits::default());

        let child: WeaverConfig = serde_saphyr::from_str(
            "jq_max_results: 500\njq_max_output_bytes: '64MiB'\njq_max_errors: 25\n",
        )
        .unwrap();
        base.override_with(child);
        assert_eq!(base.jq_limits().max_results, Some(500));
        assert_eq!(base.jq_limits().max_output_bytes, Some(64 * 1024 * 1024));
        assert_eq!(base.jq_limits().max_errors, Some(25));

        base.apply_jq_overrides(weaver_common::jq::JqOverrides {
            max_results: Some("unlimited".parse().unwrap()),
            max_output_bytes: None,
            max_errors: Some("0".parse().unwrap()),
        });
        assert_eq!(base.jq_limits().max_results, None);
        assert_eq!(base.jq_limits().max_output_bytes, Some(64 * 1024 * 1024));
        assert_eq!(base.jq_limits().max_errors, None);
    }
}
