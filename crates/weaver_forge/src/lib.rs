// SPDX-License-Identifier: Apache-2.0

#![doc = include_str!("../README.md")]

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt::{Debug, Display, Formatter};
use std::io::{Error as IoError, ErrorKind as IoErrorKind};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::{fmt, fs};

use minijinja::syntax::SyntaxConfig;
use minijinja::value::{from_args, Enumerator, Object};
use minijinja::{Environment, ErrorKind, State, Value};
use rayon::iter::IntoParallelIterator;
use rayon::iter::ParallelIterator;
use serde::Serialize;

use error::Error;
use error::Error::{
    ContextSerializationFailed, InvalidTemplateFile, OutputFileError, OutputPathOutsideOutputDir,
    TemplateEvaluationFailed, WriteGeneratedCodeFailed,
};
use weaver_common::error::handle_errors;
use weaver_common::log_success;

use crate::config::{ApplicationMode, AutoEscapeMode, Params, TemplateConfig, WeaverConfig};
use crate::debug::error_summary;
use crate::error::Error::{InvalidConfigFile, InvalidFilePath};
use crate::extensions::{ansi, case, code, otel, util};
use crate::file_loader::FileLoader;
use crate::filter::Filter;
use crate::jq::{execute_jq_input, JqInput};
use crate::v1::registry::{ResolvedGroup, ResolvedRegistry};
use crate::v2::registry::ForgeResolvedRegistry;

pub mod config;
pub mod debug;
pub mod error;
pub mod extensions;
pub mod file_loader;
mod filter;
mod formats;
pub mod jq;
pub mod output_processor;
pub mod v1;
pub mod v2;

pub use output_processor::{OutputProcessor, OutputTarget};

/// Name of the Weaver configuration file.
pub const WEAVER_YAML: &str = "weaver.yaml";

/// Default jq filter for the semantic convention registry.
pub const SEMCONV_JQ: &str = include_str!("../../../defaults/jq/semconv.jq");

// Definition of the Jinja syntax delimiters

/// Constant defining the start of a Jinja block.
pub const BLOCK_START: &str = "{%";

/// Constant defining the end of a Jinja block.
pub const BLOCK_END: &str = "%}";

/// Constant defining the start of a Jinja variable.
pub const VARIABLE_START: &str = "{{";

/// Constant defining the end of a Jinja variable.
pub const VARIABLE_END: &str = "}}";

/// Constant defining the start of a Jinja comment.
pub const COMMENT_START: &str = "{#";

/// Constant defining the end of a Jinja comment.
pub const COMMEND_END: &str = "#}";

/// Enumeration defining where the output of program execution should be directed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OutputDirective {
    /// Write the generated content to the standard output.
    Stdout,
    /// Write the generated content to the standard error.
    Stderr,
    /// Write the generated content to a file.
    File,
}

/// A template object accessible from the template.
#[derive(Debug, Clone)]
struct TemplateObject {
    file_name: Arc<Mutex<String>>,
}

impl TemplateObject {
    /// Get the file name of the template.
    fn file_name(&self) -> PathBuf {
        PathBuf::from(self.file_name.lock().expect("Lock poisoned").clone())
    }
}

impl Object for TemplateObject {
    fn call_method(
        self: &Arc<Self>,
        _state: &State<'_, '_>,
        name: &str,
        args: &[Value],
    ) -> Result<Value, minijinja::Error> {
        if name == "set_file_name" {
            let (file_name,): (&str,) = from_args(args)?;
            file_name.clone_into(&mut self.file_name.lock().expect("Lock poisoned"));
            Ok(Value::from(""))
        } else {
            Err(minijinja::Error::new(
                ErrorKind::UnknownMethod,
                format!("template has no method named {name}"),
            ))
        }
    }
}

/// A params object accessible from the template.
#[derive(Debug, Clone)]
struct ParamsObject {
    params: BTreeMap<String, Value>,
}

impl ParamsObject {
    /// Creates a new params object.
    pub(crate) fn new(params: BTreeMap<String, serde_json::Value>) -> Self {
        let mut new_params = BTreeMap::new();
        for (key, value) in params {
            _ = new_params.insert(key, Value::from_serialize(&value));
        }
        Self { params: new_params }
    }
}

impl Display for ParamsObject {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(&format!("{:#?}", self.params))
    }
}

impl Object for ParamsObject {
    /// Given a key, looks up the associated value.
    fn get_value(self: &Arc<Self>, key: &Value) -> Option<Value> {
        let key = key.to_string();
        self.params.get(&key).cloned()
    }

    /// Enumerates the keys of the object.
    fn enumerate(self: &Arc<Self>) -> Enumerator {
        let keys: Vec<_> = self.params.keys().map(Value::from).collect();
        Enumerator::Values(keys)
    }
}

/// Runs raw JQ filter on a context object.
pub fn run_filter_raw<T: Serialize>(context: &T, filter: &str) -> Result<serde_json::Value, Error> {
    // Create a read-only context for the filter evaluations
    let context = serde_json::to_value(context).map_err(|e| ContextSerializationFailed {
        error: e.to_string(),
    })?;
    // Apply the filter
    let filter = Filter::new(filter);
    // TODO - create real filter params
    let filter_params = BTreeMap::new();
    let filtered_context = filter.apply(&context, &filter_params)?;
    Ok(filtered_context)
}

/// Template engine for generating artifacts from a semantic convention
/// registry and telemetry schema.
pub(crate) struct TemplateEngine {
    /// File loader used by the engine.
    file_loader: Arc<dyn FileLoader + Send + Sync + 'static>,

    /// Target configuration
    target_config: WeaverConfig,

    // Global parameters for snippet generation.
    snippet_params: Params,

    /// The v2 registry under generation, when the context is one. The
    /// `lookup_entity` Jinja function reads it.
    v2_registry: Option<Arc<ForgeResolvedRegistry>>,
}

/// Global context for the template engine.
#[derive(Serialize, Debug)]
pub struct Context<'a> {
    /// The semantic convention registry.
    pub registry: &'a ResolvedRegistry,
    /// The group to generate doc or code for.
    pub group: Option<&'a ResolvedGroup>,
    /// The groups to generate doc or code for.
    pub groups: Option<Vec<&'a ResolvedGroup>>,
}

/// Global context for the template engine.
#[derive(Serialize, Debug)]
pub struct NewContext<'a> {
    /// The semantic convention registry.
    pub ctx: &'a serde_json::Value,
}

/// Convert a context into a serde_json::Value.
impl TryInto<serde_json::Value> for NewContext<'_> {
    type Error = Error;

    fn try_into(self) -> Result<serde_json::Value, Self::Error> {
        serde_json::to_value(self).map_err(|e| ContextSerializationFailed {
            error: e.to_string(),
        })
    }
}

impl TemplateEngine {
    /// Create a new template engine for the given Weaver config.
    pub(crate) fn try_new(
        mut config: WeaverConfig,
        loader: impl FileLoader + Send + Sync + 'static,
        params: Params,
    ) -> Result<Self, Error> {
        // Compute the params for each template based on:
        // - CLI-level params
        // - Top-level params in the `weaver.yaml` file
        if let Some(templates) = config.templates.as_mut() {
            for template in templates {
                let template_params = template.params.get_or_insert_with(BTreeMap::new);

                // Add CLI-level params to the template params. If a param is already defined
                // in the template params, the CLI-level param will override it.
                for (name, value) in params.params.iter() {
                    // The result of the insert method is ignored because we don't care about
                    // the previous value of the param.
                    _ = template_params.insert(name.clone(), value.clone());
                }

                // Add the params defined at the top level of the `weaver.yaml` file
                // to the local params if they are not already defined locally.
                if let Some(top_level_params) = config.params.as_ref() {
                    for (key, value) in top_level_params {
                        if !template_params.contains_key(key) {
                            // Note: The result of the insert method is ignored because we don't
                            // care about the previous value of the param.
                            _ = template_params.insert(key.clone(), value.clone());
                        }
                    }
                }
            }
        }

        // Validate template files exist
        let mut errors = Vec::new();
        if let Some(templates) = config.templates.as_ref() {
            let all_files = loader.all_files();
            for template in templates {
                // Check if any files match the template glob pattern
                let matcher = template.template.compile_matcher();
                let has_matches = all_files.iter().any(|file| matcher.is_match(file));

                if !has_matches {
                    errors.push(InvalidTemplateFile {
                        template: PathBuf::from(template.template.glob()),
                        error: format!(
                            "Template pattern '{}' did not match any files",
                            template.template.glob()
                        ),
                    });
                }
            }
        }

        if !errors.is_empty() {
            return Err(Error::CompoundError(errors));
        }

        Ok(Self {
            file_loader: Arc::new(loader),
            target_config: config,
            snippet_params: params,
            v2_registry: None,
        })
    }

    /// Gives the engine the v2 registry under generation, so a template can
    /// look up the entities that `entity_associations` names.
    pub(crate) fn set_v2_registry(&mut self, registry: Arc<ForgeResolvedRegistry>) {
        self.v2_registry = Some(registry);
    }

    /// Generate a template snippet from serializable context and a snippet identifier.
    ///
    /// # Arguments
    ///
    /// * `context` - The context to use when generating snippets.
    /// * `filter` - The jq filter expression to use.
    /// * `snippet_id` - The template to use when rendering the snippet.
    pub(crate) fn generate_snippet(
        &self,
        context: &JqInput,
        filter: &str,
        snippet_id: String,
    ) -> Result<String, Error> {
        let mut engine = self.template_engine(&AutoEscapeMode::None)?;
        // Create snippet parameters
        let mut params = self
            .target_config
            .params
            .as_ref()
            .cloned()
            .unwrap_or_default();

        for (name, value) in self.snippet_params.params.iter() {
            // The result of the insert method is ignored because we don't care about
            // the previous value of the param.
            _ = params.insert(name.clone(), value.clone());
        }
        let filter_params = Self::prepare_jq_context(&params)?;
        let filtered_context = execute_jq_input(
            context,
            filter,
            &filter_params,
            self.file_loader.root(),
            self.target_config.jq_modules.as_deref().unwrap_or_default(),
        )?;
        engine.add_global("params", Value::from_object(ParamsObject::new(params)));
        let template = engine
            .get_template(&snippet_id)
            .map_err(error::jinja_err_convert)?;
        let result = template
            .render(filtered_context)
            .map_err(error::jinja_err_convert)?;
        Ok(result)
    }

    /// Generate artifacts from a serializable context and return the rendered
    /// output as a String instead of writing to files or stdout.
    ///
    /// This is useful when the output needs to be captured (e.g., for HTTP responses).
    pub(crate) fn generate_to_string<T: Serialize>(&self, context: &T) -> Result<String, Error> {
        let files = self.file_loader.all_files();
        let tmpl_matcher = self.target_config.template_matcher()?;

        let context = serde_json::to_value(context).map_err(|e| ContextSerializationFailed {
            error: e.to_string(),
        })?;

        let mut results = Vec::new();
        for file_to_process in files {
            for template in tmpl_matcher.matches(file_to_process.clone()) {
                let yaml_params = Self::init_params(template.params.clone())?;
                let params = Self::prepare_jq_context(&yaml_params)?;

                if !self.evaluate_when(template, &context, &params)? {
                    continue;
                }

                let filter = Filter::new(template.filter.as_str());
                let filtered_result = self.apply_filter(filter, &context, &params)?;

                match template.application_mode {
                    ApplicationMode::Single => {
                        let is_empty = filtered_result.is_null()
                            || (filtered_result.is_array()
                                && filtered_result.as_array().expect("is_array").is_empty());
                        if !is_empty {
                            let (output, _) = self.render_template(
                                NewContext {
                                    ctx: &filtered_result,
                                }
                                .try_into()?,
                                &yaml_params,
                                &file_to_process,
                                None,
                                &template.auto_escape,
                            )?;
                            results.push(output);
                        }
                    }
                    ApplicationMode::Each => {
                        if let serde_json::Value::Array(values) = &filtered_result {
                            for value in values {
                                let (output, _) = self.render_template(
                                    NewContext { ctx: value }.try_into()?,
                                    &yaml_params,
                                    &file_to_process,
                                    None,
                                    &template.auto_escape,
                                )?;
                                results.push(output);
                            }
                        } else {
                            let (output, _) = self.render_template(
                                NewContext {
                                    ctx: &filtered_result,
                                }
                                .try_into()?,
                                &yaml_params,
                                &file_to_process,
                                None,
                                &template.auto_escape,
                            )?;
                            results.push(output);
                        }
                    }
                }
            }
        }

        Ok(results.join(""))
    }

    /// Generate artifacts from a serializable context and a template directory,
    /// in parallel.
    ///
    /// # Arguments
    ///
    /// * `context` - The context to use for generating the artifacts.
    /// * `output_dir` - The directory where the generated artifacts will be saved.
    ///
    /// # Returns
    ///
    /// * `Ok(())` if the artifacts were generated successfully.
    /// * `Err(error)` if an error occurred during the generation of the artifacts.
    pub(crate) fn generate<T: Serialize>(
        &self,
        context: &T,
        output_dir: &Path,
        output_directive: &OutputDirective,
    ) -> Result<(), Error> {
        let files = self.file_loader.all_files();
        let tmpl_matcher = self.target_config.template_matcher()?;

        // Serialize the context in JSON
        let context = serde_json::to_value(context).map_err(|e| ContextSerializationFailed {
            error: e.to_string(),
        })?;

        // Process each file and collect any errors.
        // The files are processed in parallel.
        let errs = files
            .into_par_iter()
            .flat_map(|file_to_process| {
                // Iterate over the all the template configurations that match the file
                // to process in parallel.
                tmpl_matcher
                    .matches(file_to_process.clone())
                    .into_par_iter()
                    .filter_map(|template| {
                        self.process_template(
                            &file_to_process,
                            template,
                            &context,
                            output_dir,
                            output_directive,
                        )
                        .err()
                    })
                    .collect::<Vec<Error>>()
            })
            .collect::<Vec<Error>>();

        handle_errors(errs)
    }

    /// Evaluate a template's optional `when` JQ expression.
    ///
    /// The expression is evaluated against the same context as the template's
    /// `filter` (the resolved registry), with the template parameters exposed as
    /// JQ variables — namespaced under `$params` (e.g. `$params.gen_readme ==
    /// true`). The expression must evaluate to a single boolean: `true` applies
    /// the template, `false` skips it. Any other output — including an empty
    /// stream (`[]`) or a non-boolean value — is a hard error, so an expression
    /// like `.groups[] | select(...)` that matches nothing is rejected rather
    /// than silently treated as truthy. Wrap such expressions in `any(...)` /
    /// `all(...)` or an explicit comparison to yield a boolean. A template
    /// without a `when` clause is always applied. A malformed or failing
    /// expression is also a hard error.
    fn evaluate_when(
        &self,
        template: &TemplateConfig,
        context: &serde_json::Value,
        params: &BTreeMap<String, serde_json::Value>,
    ) -> Result<bool, Error> {
        let Some(when) = template.when.as_deref() else {
            return Ok(true);
        };

        let result = self.apply_filter(Filter::new(when), context, params)?;
        match result {
            serde_json::Value::Bool(true) => Ok(true),
            serde_json::Value::Bool(false) => {
                log::debug!("Skipping template: `when` clause `{when}` is not met");
                Ok(false)
            }
            other => Err(Error::WhenClauseNotBoolean {
                when: when.to_owned(),
                actual: other.to_string(),
            }),
        }
    }

    fn apply_filter(
        &self,
        filter: Filter,
        context: &serde_json::Value,
        params: &BTreeMap<String, serde_json::Value>,
    ) -> Result<serde_json::Value, Error> {
        filter.apply_with_modules(
            context,
            params,
            self.file_loader.root(),
            self.target_config.jq_modules.as_deref().unwrap_or_default(),
        )
    }

    /// Process a single template file with the given template configuration,
    /// context, output directory, and output directive.
    fn process_template(
        &self,
        template_file: &Path,
        template: &TemplateConfig,
        context: &serde_json::Value,
        output_dir: &Path,
        output_directive: &OutputDirective,
    ) -> Result<(), Error> {
        log::debug!(
            "Processing template file: {template_file:#?}, output directory: {output_dir:#?}"
        );

        let yaml_params = Self::init_params(template.params.clone())?;
        let params = Self::prepare_jq_context(&yaml_params)?;

        // A template with a `when` clause is only applied when the JQ expression
        // evaluates to `true`. Evaluated before filtering so a skipped template
        // does no work.
        if !self.evaluate_when(template, context, &params)? {
            return Ok(());
        }

        let filter = Filter::new(template.filter.as_str());
        let filtered_result = self.apply_filter(filter, context, &params)?;

        match template.application_mode {
            ApplicationMode::Single => self.process_single_mode(
                &filtered_result,
                template.file_name.as_ref(),
                &yaml_params,
                template_file,
                output_dir,
                output_directive,
                &template.auto_escape,
            ),
            ApplicationMode::Each => self.process_each_mode(
                &filtered_result,
                template.file_name.as_ref(),
                &yaml_params,
                template_file,
                output_dir,
                output_directive,
                &template.auto_escape,
            ),
        }
    }

    /// Evaluate the template for each object in the context if the context is an array, otherwise
    /// evaluate the template for the context entire object.
    /// The evaluation is done in parallel.
    fn process_each_mode(
        &self,
        ctx: &serde_json::Value,
        file_path: Option<&String>,
        params: &BTreeMap<String, serde_json::Value>,
        template_file: &Path,
        output_dir: &Path,
        output_directive: &OutputDirective,
        auto_escape: &AutoEscapeMode,
    ) -> Result<(), Error> {
        match ctx {
            serde_json::Value::Array(values) => {
                // Evaluate the template for each object in the array context in parallel
                let errs = values
                    .into_par_iter()
                    .filter_map(|result| {
                        self.evaluate_template(
                            NewContext { ctx: result }.try_into().ok()?,
                            file_path,
                            params,
                            template_file,
                            output_directive,
                            output_dir,
                            auto_escape,
                        )
                        .err()
                    })
                    .collect::<Vec<Error>>();
                handle_errors(errs)
            }
            _ => self.evaluate_template(
                NewContext { ctx }.try_into()?,
                file_path,
                params,
                template_file,
                output_directive,
                output_dir,
                auto_escape,
            ),
        }
    }

    /// Evaluate the template for the entire context.
    fn process_single_mode(
        &self,
        ctx: &serde_json::Value,
        file_path: Option<&String>,
        params: &BTreeMap<String, serde_json::Value>,
        template_file: &Path,
        output_dir: &Path,
        output_directive: &OutputDirective,
        auto_escape: &AutoEscapeMode,
    ) -> Result<(), Error> {
        if ctx.is_null() || (ctx.is_array() && ctx.as_array().expect("is_array").is_empty()) {
            // Skip the template evaluation if the filtered result is null or an empty array
            return Ok(());
        }
        self.evaluate_template(
            NewContext { ctx }.try_into()?,
            file_path,
            params,
            template_file,
            output_directive,
            output_dir,
            auto_escape,
        )
    }

    /// Build a JQ context from the Weaver parameters.
    fn prepare_jq_context(
        params: &BTreeMap<String, serde_json::Value>,
    ) -> Result<BTreeMap<String, serde_json::Value>, Error> {
        Ok(params.clone())
    }

    /// Initialize a map of parameters from the template parameters.
    /// If there are template parameters then the map returned contains the entry `params`
    /// initialized with an in-memory representation of the template parameters.
    /// Otherwise, an empty map is returned if there is no template parameter.
    fn init_params(
        template_params: Option<BTreeMap<String, serde_json::Value>>,
    ) -> Result<BTreeMap<String, serde_json::Value>, Error> {
        if let Some(mut params) = template_params.clone() {
            let value =
                serde_json::to_value(template_params).map_err(|e| ContextSerializationFailed {
                    error: e.to_string(),
                })?;
            // The `params` parameter is a reserved entry within the `params` sections.
            // This parameter is automatically injected by Weaver to allow passing all parameters
            // to a JQ function or a Jinja filter without having to explicitly enumerate all the
            // parameters.
            // e.g. `semconv_grouped_attributes($params)` will pass all the parameters to the
            // `semconv_grouped_attributes` JQ function.
            if params.insert("params".to_owned(), value).is_some() {
                return Err(Error::DuplicateParamKey {
                    key: "params".to_owned(),
                    error: "The parameter `params` is a reserved parameter name".to_owned(),
                });
            }
            Ok(params)
        } else {
            Ok(BTreeMap::new())
        }
    }

    /// Set up a Jinja engine, render a template, and return the output string
    /// along with the `TemplateObject` (which may have been mutated by the
    /// template to override the file name).
    fn render_template(
        &self,
        ctx: serde_json::Value,
        params: &BTreeMap<String, serde_json::Value>,
        template_path: &Path,
        file_path_config: Option<&String>,
        auto_escape: &AutoEscapeMode,
    ) -> Result<(String, TemplateObject), Error> {
        let mut engine = self.template_engine(auto_escape)?;

        // Add the Weaver parameters to the template context
        engine.add_global(
            "params",
            Value::from_object(ParamsObject::new(params.clone())),
        );

        // Pre-determine the file path for the generated file based on the template file path
        // if defined, otherwise use the default file path based on the template file name.
        let file_path = match file_path_config {
            Some(file_path) => {
                engine
                    .render_str(file_path, ctx.clone())
                    .map_err(|e| InvalidFilePath {
                        file_path: file_path.clone(),
                        error: e.to_string(),
                    })?
            }
            None => {
                // By default, the file name is the template file name without
                // the extension ".j2"
                template_path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .trim_end_matches(".j2")
                    .to_owned()
            }
        };
        let template_object = TemplateObject {
            file_name: Arc::new(Mutex::new(file_path)),
        };
        let template_file = template_path.to_str().ok_or(InvalidTemplateFile {
            template: template_path.to_path_buf(),
            error: "".to_owned(),
        })?;

        // Add the handler to programmatically set the file name of the generated file
        // from the template.
        engine.add_global("template", Value::from_object(template_object.clone()));

        let template = engine.get_template(template_file).map_err(|e| {
            let templates = engine
                .templates()
                .map(|(name, _)| name.to_owned())
                .collect::<Vec<_>>();
            let error = format!("{e}. Available templates: {templates:?}");
            InvalidTemplateFile {
                template: template_file.into(),
                error,
            }
        })?;

        let output = template.render(ctx).map_err(|e| TemplateEvaluationFailed {
            template: template_path.to_path_buf(),
            error_id: e.to_string(),
            error: error_summary(e),
        })?;

        Ok((output, template_object))
    }

    #[allow(clippy::print_stdout)] // This is used for the OutputDirective::Stdout variant
    #[allow(clippy::print_stderr)] // This is used for the OutputDirective::Stderr variant
    fn evaluate_template(
        &self,
        ctx: serde_json::Value,
        file_path: Option<&String>,
        params: &BTreeMap<String, serde_json::Value>,
        template_path: &Path,
        output_directive: &OutputDirective,
        output_dir: &Path,
        auto_escape: &AutoEscapeMode,
    ) -> Result<(), Error> {
        let (output, template_object) =
            self.render_template(ctx, params, template_path, file_path, auto_escape)?;
        match output_directive {
            OutputDirective::Stdout => {
                println!("{output}");
            }
            OutputDirective::Stderr => {
                eprintln!("{output}");
            }
            OutputDirective::File => {
                let generated_file =
                    Self::save_generated_code(output_dir, template_object.file_name(), output)?;
                log_success(format!("Generated file {generated_file:?}"));
            }
        }
        Ok(())
    }

    /// Create a new template engine based on the target configuration.
    fn template_engine(&self, auto_escape: &AutoEscapeMode) -> Result<Environment<'_>, Error> {
        let mut env = new_bounded_jinja_env();
        // Set the auto-escape mode based on the per-template configuration.
        // Within a template, `{% autoescape false %}` blocks can selectively
        // disable escaping for sections.
        let auto_escape_mode = minijinja::AutoEscape::from(auto_escape);
        env.set_auto_escape_callback(move |_| auto_escape_mode);
        let template_syntax = self.target_config.template_syntax.clone();

        let syntax = SyntaxConfig::builder()
            .block_delimiters(
                Cow::Owned(
                    template_syntax
                        .block_start
                        .unwrap_or_else(|| BLOCK_START.to_owned()),
                ),
                Cow::Owned(
                    template_syntax
                        .block_end
                        .unwrap_or_else(|| BLOCK_END.to_owned()),
                ),
            )
            .variable_delimiters(
                Cow::Owned(
                    template_syntax
                        .variable_start
                        .unwrap_or_else(|| VARIABLE_START.to_owned()),
                ),
                Cow::Owned(
                    template_syntax
                        .variable_end
                        .unwrap_or_else(|| VARIABLE_END.to_owned()),
                ),
            )
            .comment_delimiters(
                Cow::Owned(
                    template_syntax
                        .comment_start
                        .unwrap_or_else(|| COMMENT_START.to_owned()),
                ),
                Cow::Owned(
                    template_syntax
                        .comment_end
                        .unwrap_or_else(|| COMMEND_END.to_owned()),
                ),
            )
            .build()
            .map_err(|e| InvalidConfigFile {
                config_file: PathBuf::from(OsString::from(&self.file_loader.root()))
                    .join(WEAVER_YAML),
                error: e.to_string(),
            })?;

        // Add minijinja contrib support
        minijinja_contrib::add_to_environment(&mut env);
        // Add minijinja py-compat support to improve compatibility with Python Jinja2
        env.set_unknown_method_callback(minijinja_contrib::pycompat::unknown_method_callback);

        let file_loader = self.file_loader.clone();
        env.set_loader(move |name| {
            file_loader
                .load_file(name)
                .map_err(|e| minijinja::Error::new(ErrorKind::InvalidOperation, e.to_string()))
                .map(|opt_file_content| opt_file_content.map(|file_content| file_content.content))
        });
        env.set_syntax(syntax);

        // Jinja whitespace control
        // https://docs.rs/minijinja/latest/minijinja/syntax/index.html#whitespace-control
        let whitespace_control = self.target_config.whitespace_control.clone();
        env.set_trim_blocks(whitespace_control.trim_blocks.unwrap_or_default());
        env.set_lstrip_blocks(whitespace_control.lstrip_blocks.unwrap_or_default());
        env.set_keep_trailing_newline(whitespace_control.keep_trailing_newline.unwrap_or_default());

        install_weaver_extensions(
            &mut env,
            &self.target_config,
            true,
            self.v2_registry.clone(),
        )?;

        Ok(env)
    }

    /// Save the generated code to the output directory.
    fn save_generated_code(
        output_dir: &Path,
        relative_path: PathBuf,
        generated_code: String,
    ) -> Result<PathBuf, Error> {
        let output_file_path = confine_output_path(output_dir, &relative_path)?;

        // Write the generated code to the confined output path
        fs::write(&output_file_path, generated_code).map_err(|e| WriteGeneratedCodeFailed {
            template: output_file_path.clone(),
            error: format!("{e}"),
        })?;

        Ok(output_file_path)
    }
}

fn outside_output_dir(path: &Path, output_dir: &Path) -> Error {
    OutputPathOutsideOutputDir {
        path: path.to_path_buf(),
        output_dir: output_dir.to_path_buf(),
    }
}

fn strip_output_dir_prefix<'a>(
    output_dir: &Path,
    relative_path: &'a Path,
) -> Result<&'a Path, Error> {
    if !relative_path.is_absolute() {
        return Ok(relative_path);
    }
    relative_path
        .strip_prefix(output_dir)
        .ok()
        .or_else(|| {
            output_dir
                .canonicalize()
                .ok()
                .and_then(|canon_root| relative_path.strip_prefix(&canon_root).ok())
        })
        .ok_or_else(|| outside_output_dir(relative_path, output_dir))
}

fn resolve_confined_symlink(
    path: &Path,
    canonical_root: &Path,
    output_dir: &Path,
    relative_path: &Path,
) -> Result<PathBuf, Error> {
    let attempt = || outside_output_dir(&output_dir.join(relative_path), output_dir);
    let resolved = path.canonicalize().map_err(|_| attempt())?;
    resolved
        .starts_with(canonical_root)
        .then_some(resolved)
        .ok_or_else(attempt)
}

/// Validates and resolves `relative_path` inside `output_dir`, creating missing
/// subdirectories along the confined path while allowing in-bounds `..` segments
/// and rejecting paths or symlinks that resolve outside `output_dir`.
pub(crate) fn confine_output_path(
    output_dir: &Path,
    relative_path: &Path,
) -> Result<PathBuf, Error> {
    let stripped = strip_output_dir_prefix(output_dir, relative_path)?;

    let mut normal_components = Vec::new();
    for component in stripped.components() {
        match component {
            Component::Normal(part) => normal_components.push(part),
            Component::CurDir => {}
            Component::ParentDir if normal_components.pop().is_some() => {}
            Component::ParentDir | Component::Prefix(_) | Component::RootDir => {
                return Err(outside_output_dir(relative_path, output_dir));
            }
        }
    }

    // Reject paths that stay inside output_dir but do not name a file (e.g. `""`, `.`, `a/b/..`).
    let Some((file_name, dir_components)) = stripped
        .file_name()
        .and_then(|_| normal_components.split_last())
    else {
        return Err(OutputFileError {
            path: relative_path.to_path_buf(),
            error: "Output path does not name a file".to_owned(),
        });
    };

    let map_io = |path: &Path, err: IoError| OutputFileError {
        path: path.to_path_buf(),
        error: err.to_string(),
    };
    fs::create_dir_all(output_dir).map_err(|e| map_io(output_dir, e))?;
    let canonical_root = output_dir
        .canonicalize()
        .map_err(|e| map_io(output_dir, e))?;

    let mut current = canonical_root.clone();
    for dir_component in dir_components {
        current.push(dir_component);
        current = ensure_confined_dir(&current, &canonical_root, output_dir, relative_path)?;
    }

    current.push(file_name);
    if fs::symlink_metadata(&current)
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false)
    {
        return resolve_confined_symlink(&current, &canonical_root, output_dir, relative_path);
    }

    Ok(current)
}

/// Ensures `dir` exists as a directory confined within `canonical_root`.
fn ensure_confined_dir(
    dir: &Path,
    canonical_root: &Path,
    output_dir: &Path,
    relative_path: &Path,
) -> Result<PathBuf, Error> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.file_type().is_symlink() => {
            resolve_confined_symlink(dir, canonical_root, output_dir, relative_path)
        }
        Ok(_) => Ok(dir.to_path_buf()),
        Err(e) if e.kind() == IoErrorKind::NotFound => {
            // Creates one verified directory component at a time inside the confined root.
            #[allow(clippy::create_dir)]
            if let Err(err) = fs::create_dir(dir) {
                if err.kind() != IoErrorKind::AlreadyExists {
                    return Err(OutputFileError {
                        path: dir.to_path_buf(),
                        error: err.to_string(),
                    });
                }
            }
            let resolved = dir.canonicalize().map_err(|e| OutputFileError {
                path: dir.to_path_buf(),
                error: e.to_string(),
            })?;
            resolved
                .starts_with(canonical_root)
                .then_some(resolved)
                .ok_or_else(|| outside_output_dir(&output_dir.join(relative_path), output_dir))
        }
        Err(e) => Err(OutputFileError {
            path: dir.to_path_buf(),
            error: e.to_string(),
        }),
    }
}

/// Maximum VM fuel per Jinja template render to prevent unbounded loops or macro expansion.
pub(crate) const DEFAULT_MINIJINJA_FUEL: u64 = 10_000_000;

/// Maximum call-stack depth for Jinja template recursion (macros, includes, blocks).
pub(crate) const DEFAULT_MINIJINJA_RECURSION_LIMIT: usize = 256;

/// Creates a [`minijinja::Environment`] with fuel and recursion limits configured.
pub(crate) fn new_bounded_jinja_env<'source>() -> Environment<'source> {
    let mut env = Environment::new();
    env.set_fuel(Some(DEFAULT_MINIJINJA_FUEL));
    env.set_recursion_limit(DEFAULT_MINIJINJA_RECURSION_LIMIT);
    env
}

/// Install all the Weaver extensions into the Jinja environment.
/// This includes the filters, functions, and tests.
pub(crate) fn install_weaver_extensions(
    env: &mut Environment<'_>,
    config: &WeaverConfig,
    comment_flag: bool,
    v2_registry: Option<Arc<ForgeResolvedRegistry>>,
) -> Result<(), Error> {
    code::add_filters(env, config, comment_flag)?;
    ansi::add_filters(env);
    case::add_filters(env);
    otel::add_filters(env);
    util::add_filters(env, config);
    util::add_functions(env, v2_registry);
    otel::add_tests(env);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use globset::Glob;
    use serde::Serialize;

    use weaver_common::vdir::VirtualDirectoryPath;
    use weaver_diff::diff_dir;
    use weaver_resolver::{DefaultSchemaVisitor, WeaverResolver, WeaverResolverConfig};
    use weaver_semconv::file_format::FileFormat;
    use weaver_semconv::registry_repo::RegistryRepo;
    use weaver_semconv::schema_url::SchemaUrl;

    use crate::config::{
        ApplicationMode, AutoEscapeMode, CaseConvention, Params, TemplateConfig, WeaverConfig,
    };
    use crate::debug::print_dedup_errors;
    use crate::error::Error;
    use crate::error::Error::{
        OutputFileError, OutputPathOutsideOutputDir, WriteGeneratedCodeFailed,
    };
    use crate::extensions::case::case_converter;
    use crate::file_loader::FileSystemFileLoader;
    use crate::v1::registry::ResolvedRegistry;
    use crate::v2::attribute::Attribute;
    use crate::v2::entity::{Entity, EntityAssociation, EntityRef};
    use crate::v2::event::Event;
    use crate::v2::metric::Metric;
    use crate::v2::provenance::Provenance;
    use crate::v2::registry::{
        ForgeDependency, ForgeResolvedRegistry, Refinements, Registry as V2Registry,
    };
    use crate::v2::span::Span;
    use crate::{run_filter_raw, OutputDirective, TemplateEngine};
    use std::collections::BTreeMap;
    use weaver_semconv::v2::{
        attribute::{AttributeType, PrimitiveOrArrayTypeSpec},
        metric::InstrumentSpec,
        signal_id::SignalId,
        span::{SpanKindSpec, SpanName},
        CommonFields,
    };

    fn prepare_engine(target: &str, cli_params: Params) -> TemplateEngine {
        let loader = FileSystemFileLoader::try_new("templates".into(), target)
            .expect("Failed to create file system loader");
        let config = WeaverConfig::try_from_path(format!("templates/{target}")).unwrap();
        TemplateEngine::try_new(config, loader, cli_params)
            .expect("Failed to create template engine")
    }

    fn prepare_schema(
        ignore_non_fatal_errors: bool,
    ) -> weaver_resolved_schema::v1::ResolvedTelemetrySchema {
        let schema_url: Option<SchemaUrl> = Some(
            "https://default/1.0.0"
                .try_into()
                .expect("Should be valid schema url"),
        );
        let path: VirtualDirectoryPath = "data/registry"
            .try_into()
            .expect("Invalid virtual directory path string");
        let repo = RegistryRepo::try_new(schema_url, &path, &mut vec![])
            .expect("Failed to construct repository");
        let mut resolver = WeaverResolver::new(WeaverResolverConfig::default());
        let schema = if ignore_non_fatal_errors {
            resolver
                .load_and_resolve_schema(repo, DefaultSchemaVisitor)
                .into_result_with_non_fatal()
                .expect("Failed to load and resolve the registry")
                .0
        } else {
            resolver
                .load_and_resolve_schema(repo, DefaultSchemaVisitor)
                .into_result_failing_non_fatal()
                .expect("Failed to load and resolve the registry")
        };
        schema.into_v1().unwrap()
    }

    fn prepare_test_readonly(
        target: &str,
        cli_params: Params,
        ignore_non_fatal_errors: bool,
    ) -> (TemplateEngine, ResolvedRegistry) {
        let schema = prepare_schema(ignore_non_fatal_errors);
        prepare_test_with_registry_readonly(target, cli_params, schema)
    }

    fn prepare_test_with_registry_readonly(
        target: &str,
        cli_params: Params,
        schema: weaver_resolved_schema::v1::ResolvedTelemetrySchema,
    ) -> (TemplateEngine, ResolvedRegistry) {
        let engine = prepare_engine(target, cli_params);
        let template_registry =
            ResolvedRegistry::try_from_resolved_registry(&schema.registry, schema.catalog())
                .unwrap_or_else(|e| {
                    panic!("Failed to create the context for the template evaluation: {e:?}")
                });
        (engine, template_registry)
    }

    // Note: This function is *not* safe to re-use across unit tests for the same target string.
    // This function manipulates the file system, particularly `observed_output` directory.
    // This allows you to look at the diff of a test failure and copy the observed output to
    // expected output if the diff looks good.  We cannot use random temp files, as these would
    // be cleaned up post test.
    //
    // If you are not using expected_output, do not use this function.
    fn prepare_test(
        target: &str,
        cli_params: Params,
        ignore_non_fatal_errors: bool,
    ) -> (TemplateEngine, ResolvedRegistry, PathBuf, PathBuf) {
        let (engine, template_registry) =
            prepare_test_readonly(target, cli_params, ignore_non_fatal_errors);

        fs::remove_dir_all(format!("observed_output/{target}")).unwrap_or_default();

        (
            engine,
            template_registry,
            PathBuf::from(format!("observed_output/{target}")),
            PathBuf::from(format!("expected_output/{target}")),
        )
    }

    // Note: This function is *not* safe to re-use across unit tests for the same target string.
    // This function manipulates the file system, particularly `observed_output` directory.
    // This allows you to look at the diff of a test failure and copy the observed output to
    // expected output if the diff looks good.  We cannot use random temp files, as these would
    // be cleaned up post test.
    //
    // If you are not using expected_output, do not use this function.
    fn prepare_test_with_registry(
        target: &str,
        cli_params: Params,
        schema: weaver_resolved_schema::v1::ResolvedTelemetrySchema,
    ) -> (TemplateEngine, ResolvedRegistry, PathBuf, PathBuf) {
        let (engine, template_registry) =
            prepare_test_with_registry_readonly(target, cli_params, schema);

        // Delete all the files in the observed_output/target directory
        // before generating the new files.
        fs::remove_dir_all(format!("observed_output/{target}")).unwrap_or_default();

        (
            engine,
            template_registry,
            PathBuf::from(format!("observed_output/{target}")),
            PathBuf::from(format!("expected_output/{target}")),
        )
    }

    fn prepare_test_v2_readonly(target: &str) -> (TemplateEngine, ForgeResolvedRegistry) {
        let engine = prepare_engine(target, Params::default());

        let registry = ForgeResolvedRegistry {
            schema_url: "https://example.com/1.0.0".try_into().unwrap(),
            registry: V2Registry {
                attributes: vec![],
                attribute_groups: vec![],
                metrics: vec![Metric {
                    name: SignalId::from("db.client.operation.duration".to_owned()),
                    instrument: InstrumentSpec::Histogram,
                    unit: "s".to_owned(),
                    attributes: vec![],
                    entity_associations: vec![],
                    common: CommonFields::default(),
                    provenance: Default::default(),
                }],
                spans: vec![Span {
                    r#type: SignalId::from("db.client".to_owned()),
                    kind: SpanKindSpec::Client,
                    name: SpanName {
                        note: Some("A database client span.".to_owned()),
                        ..Default::default()
                    },
                    attributes: vec![],
                    entity_associations: vec![],
                    common: CommonFields::default(),
                    provenance: Default::default(),
                    status: None,
                }],
                events: vec![Event {
                    name: SignalId::from("db.query".to_owned()),
                    attributes: vec![],
                    entity_associations: vec![],
                    common: CommonFields::default(),
                    provenance: Default::default(),
                }],
                entities: vec![Entity {
                    r#type: SignalId::from("db.client".to_owned()),
                    identity: vec![],
                    description: vec![],
                    common: CommonFields::default(),
                    provenance: Default::default(),
                }],
            },
            refinements: Refinements {
                metrics: vec![],
                spans: vec![],
                events: vec![],
                entities: vec![],
            },
            dependencies: BTreeMap::new(),
            dependency_graph: BTreeMap::new(),
        };

        (engine, registry)
    }

    // Note: This function is *not* safe to re-use across unit tests for the same target string.
    // This function manipulates the file system, particularly `observed_output` directory.
    // This allows you to look at the diff of a test failure and copy the observed output to
    // expected output if the diff looks good.  We cannot use random temp files, as these would
    // be cleaned up post test.
    //
    // If you are not using expected_output, do not use this function.
    fn prepare_test_v2(target: &str) -> (TemplateEngine, ForgeResolvedRegistry, PathBuf, PathBuf) {
        let (engine, registry) = prepare_test_v2_readonly(target);

        fs::remove_dir_all(format!("observed_output/{target}")).unwrap_or_default();

        (
            engine,
            registry,
            PathBuf::from(format!("observed_output/{target}")),
            PathBuf::from(format!("expected_output/{target}")),
        )
    }

    #[test]
    fn test_case_converter() {
        struct TestCase {
            input: &'static str,
            expected: &'static str,
            case: CaseConvention,
        }

        let test_cases = vec![
            TestCase {
                input: "ThisIsATest",
                expected: "this is a test",
                case: CaseConvention::LowerCase,
            },
            TestCase {
                input: "This is a K8S TEST",
                expected: "this is a k8s test",
                case: CaseConvention::LowerCase,
            },
            TestCase {
                input: "ThisIsATest",
                expected: "THIS IS A TEST",
                case: CaseConvention::UpperCase,
            },
            TestCase {
                input: "This is a TEST",
                expected: "THIS IS A TEST",
                case: CaseConvention::UpperCase,
            },
            TestCase {
                input: "ThisIsATest",
                expected: "This Is A Test",
                case: CaseConvention::TitleCase,
            },
            TestCase {
                input: "This is a k8s TEST",
                expected: "This Is A K8s Test",
                case: CaseConvention::TitleCase,
            },
            TestCase {
                input: "ThisIsATest",
                expected: "this_is_a_test",
                case: CaseConvention::SnakeCase,
            },
            TestCase {
                input: "This is a test",
                expected: "this_is_a_test",
                case: CaseConvention::SnakeCase,
            },
            TestCase {
                input: "ThisIsATest",
                expected: "ThisIsATest",
                case: CaseConvention::PascalCase,
            },
            TestCase {
                input: "This is a test",
                expected: "ThisIsATest",
                case: CaseConvention::PascalCase,
            },
            TestCase {
                input: "ThisIsATest",
                expected: "thisIsATest",
                case: CaseConvention::CamelCase,
            },
            TestCase {
                input: "This is a test",
                expected: "thisIsATest",
                case: CaseConvention::CamelCase,
            },
            TestCase {
                input: "ThisIsATest",
                expected: "this-is-a-test",
                case: CaseConvention::KebabCase,
            },
            TestCase {
                input: "This is a test",
                expected: "this-is-a-test",
                case: CaseConvention::KebabCase,
            },
            TestCase {
                input: "This is a k8s test",
                expected: "this-is-a-k8s-test",
                case: CaseConvention::KebabCase,
            },
            TestCase {
                input: "This is a K8S test",
                expected: "this-is-a-k8s-test",
                case: CaseConvention::KebabCase,
            },
            TestCase {
                input: "This is 2 K8S test",
                expected: "this-is-2-k8s-test",
                case: CaseConvention::KebabCase,
            },
            TestCase {
                input: "ThisIsATest",
                expected: "THIS_IS_A_TEST",
                case: CaseConvention::ScreamingSnakeCase,
            },
            TestCase {
                input: "This is a test",
                expected: "THIS_IS_A_TEST",
                case: CaseConvention::ScreamingSnakeCase,
            },
            TestCase {
                input: "ThisIsATest",
                expected: "THIS-IS-A-TEST",
                case: CaseConvention::ScreamingKebabCase,
            },
            TestCase {
                input: "This is a test",
                expected: "THIS-IS-A-TEST",
                case: CaseConvention::ScreamingKebabCase,
            },
        ];

        for test_case in test_cases {
            let result = case_converter(test_case.case)(test_case.input);
            assert_eq!(result, test_case.expected);
        }
    }

    #[test]
    fn test_template_engine() {
        // we need to first clean "observed_output/test" of previous runs
        // We ignore failures because the directory may not exist yet.
        let _ = fs::remove_dir_all("observed_output/test");

        let loader = FileSystemFileLoader::try_new("templates".into(), "test")
            .expect("Failed to create file system loader");
        let config =
            WeaverConfig::try_from_loader(&loader).expect("Failed to load `templates/weaver.yaml`");
        let mut engine = TemplateEngine::try_new(config, loader, Params::default())
            .expect("Failed to create template engine");

        // Add a template configuration for converter.md on top
        // of the default template configuration. This is useful
        // for test coverage purposes.
        let mut templates = engine.target_config.templates.unwrap_or_default();
        templates.push(TemplateConfig {
            template: Glob::new("converter.md").unwrap(),
            filter: ".".to_owned(),
            application_mode: ApplicationMode::Single,
            params: None,
            file_name: None,
            auto_escape: AutoEscapeMode::None,
            when: None,
        });
        engine.target_config.templates = Some(templates);

        let path: VirtualDirectoryPath = "data/registry"
            .try_into()
            .expect("Invalid virtual directory path string");
        let schema_url: Option<SchemaUrl> = Some(
            "https://default/1.0.0"
                .try_into()
                .expect("Should be valid schema url"),
        );
        let repo = RegistryRepo::try_new(schema_url, &path, &mut vec![])
            .expect("Failed to construct repository");
        let mut resolver = WeaverResolver::new(WeaverResolverConfig::default());
        let schema = resolver
            .load_and_resolve_schema(repo, DefaultSchemaVisitor)
            .into_result_with_non_fatal()
            .expect("Failed to load and resolve registry")
            .0
            .into_v1()
            .unwrap();

        let template_registry =
            ResolvedRegistry::try_from_resolved_registry(&schema.registry, schema.catalog())
                .unwrap_or_else(|e| {
                    panic!("Failed to create the context for the template evaluation: {e:?}")
                });

        engine
            .generate(
                &template_registry,
                Path::new("observed_output/test"),
                &OutputDirective::File,
            )
            .inspect_err(|e| {
                print_dedup_errors(e.clone());
            })
            .expect("Failed to generate registry assets");

        assert!(diff_dir("expected_output/test", "observed_output/test").unwrap());
    }

    #[test]
    fn test_when_with_modules_preserves_boolean_contract_and_errors() {
        let (mut engine, _) = prepare_test_readonly("test", Params::default(), true);
        let dir = tempfile::tempdir().unwrap();
        let module = dir.path().join("conditions.jq");
        fs::write(
            &module,
            "def condition: .enabled; def broken: error(\"condition failed\");",
        )
        .unwrap();
        engine.target_config.jq_modules = Some(vec![module]);
        let mut template = TemplateConfig {
            template: Glob::new("converter.md").unwrap(),
            filter: ".".to_owned(),
            application_mode: ApplicationMode::Single,
            params: None,
            file_name: None,
            auto_escape: AutoEscapeMode::None,
            when: Some("condition".to_owned()),
        };
        for enabled in [true, false, true] {
            assert_eq!(
                engine
                    .evaluate_when(
                        &template,
                        &serde_json::json!({"enabled": enabled}),
                        &BTreeMap::new()
                    )
                    .unwrap(),
                enabled
            );
        }
        for expression in ["empty", "true, false", "42", "null"] {
            template.when = Some(expression.to_owned());
            assert!(matches!(
                engine.evaluate_when(&template, &serde_json::json!({}), &BTreeMap::new()),
                Err(Error::WhenClauseNotBoolean { .. })
            ));
        }
        template.when = Some("broken".to_owned());
        assert!(engine
            .evaluate_when(&template, &serde_json::json!({}), &BTreeMap::new())
            .unwrap_err()
            .to_string()
            .contains("condition failed"));
    }

    #[test]
    fn test_evaluate_when() {
        use std::collections::BTreeMap;

        let (engine, registry) = prepare_test_readonly("test", Params::default(), true);
        let context = serde_json::to_value(&registry).expect("Failed to serialize registry");

        let template = |when: Option<&str>| TemplateConfig {
            template: Glob::new("converter.md").unwrap(),
            filter: ".".to_owned(),
            application_mode: ApplicationMode::Single,
            params: None,
            file_name: None,
            auto_escape: AutoEscapeMode::None,
            when: when.map(str::to_owned),
        };

        let no_params = BTreeMap::new();

        // No `when` clause -> always applied.
        assert!(engine
            .evaluate_when(&template(None), &context, &no_params)
            .unwrap());

        // Boolean constant expressions apply/skip the template.
        assert!(engine
            .evaluate_when(&template(Some("true")), &context, &no_params)
            .unwrap());
        assert!(!engine
            .evaluate_when(&template(Some("false")), &context, &no_params)
            .unwrap());

        // Non-boolean outputs are a hard error rather than being coerced.
        // `null`, an empty stream (`[]`) such as `.groups[] | select(...)`
        // matching nothing, and plain values must all be rejected.
        for expr in [
            "null",
            "1",
            "\"yes\"",
            ".groups[] | select(.id == \"nope\")",
        ] {
            assert!(
                matches!(
                    engine.evaluate_when(&template(Some(expr)), &context, &no_params),
                    Err(Error::WhenClauseNotBoolean { .. })
                ),
                "expected `when` expression `{expr}` to be rejected as non-boolean"
            );
        }

        // Expression referencing template params exposed under `$params`.
        let params = TemplateEngine::prepare_jq_context(
            &TemplateEngine::init_params(Some(BTreeMap::from([(
                "gen_readme".to_owned(),
                serde_json::Value::Bool(true),
            )])))
            .unwrap(),
        )
        .unwrap();
        assert!(engine
            .evaluate_when(&template(Some("$params.gen_readme")), &context, &params)
            .unwrap());
        assert!(!engine
            .evaluate_when(
                &template(Some("$params.gen_readme | not")),
                &context,
                &params
            )
            .unwrap());

        // A malformed expression is a hard error.
        assert!(engine
            .evaluate_when(
                &template(Some("this is not valid jq (")),
                &context,
                &no_params
            )
            .is_err());
    }

    #[test]
    fn test_generate_skips_template_when_false() {
        let (mut engine, registry) = prepare_test_readonly("test", Params::default(), true);

        // A single template gated on a constant-false `when` clause must be
        // skipped entirely, producing no output file.
        engine.target_config.templates = Some(vec![TemplateConfig {
            template: Glob::new("converter.md").unwrap(),
            filter: ".".to_owned(),
            application_mode: ApplicationMode::Single,
            params: None,
            file_name: Some("converter.md".to_owned()),
            auto_escape: AutoEscapeMode::None,
            when: Some("false".to_owned()),
        }]);

        let output = tempfile::tempdir().expect("Failed to create temp dir");
        engine
            .generate(&registry, output.path(), &OutputDirective::File)
            .expect("Failed to generate registry assets");

        assert!(
            !output.path().join("converter.md").exists(),
            "template gated on a false `when` clause must be skipped"
        );
    }

    #[test]
    fn test_generate_to_string_skips_template_when_false() {
        let (mut engine, registry) = prepare_test_readonly("test", Params::default(), true);

        let template = |when: &str| TemplateConfig {
            template: Glob::new("converter.md").unwrap(),
            filter: ".".to_owned(),
            application_mode: ApplicationMode::Single,
            params: None,
            file_name: None,
            auto_escape: AutoEscapeMode::None,
            when: Some(when.to_owned()),
        };

        // With a `when` that evaluates to `true`, string generation renders the template.
        engine.target_config.templates = Some(vec![template("true")]);
        let rendered = engine
            .generate_to_string(&registry)
            .expect("generate_to_string should succeed");
        assert!(!rendered.is_empty(), "`when: true` should render output");

        // With a `when` that evaluates to `false`, the same template is skipped
        // and produces nothing.
        engine.target_config.templates = Some(vec![template("false")]);
        let skipped = engine
            .generate_to_string(&registry)
            .expect("generate_to_string should succeed");
        assert!(skipped.is_empty(), "`when: false` should skip output");
    }

    #[test]
    fn test_whitespace_control() {
        let (engine, template_registry, observed_output, expected_output) =
            prepare_test("whitespace_control", Params::default(), true);

        engine
            .generate(
                &template_registry,
                observed_output.as_path(),
                &OutputDirective::File,
            )
            .inspect_err(|e| {
                print_dedup_errors(e.clone());
            })
            .expect("Failed to generate registry assets");

        assert!(diff_dir(expected_output, observed_output).unwrap());
    }

    #[test]
    fn test_py_compat() {
        #[derive(Serialize)]
        struct Context {
            text: String,
        }

        let loader = FileSystemFileLoader::try_new("templates".into(), "py_compat")
            .expect("Failed to create file system loader");
        let config = WeaverConfig::try_from_loader(&loader).unwrap();
        let engine = TemplateEngine::try_new(config, loader, Params::default())
            .expect("Failed to create template engine");
        let context = Context {
            text: "Hello, World!".to_owned(),
        };

        engine
            .generate(
                &context,
                Path::new("observed_output/py_compat"),
                &OutputDirective::File,
            )
            .inspect_err(|e| {
                print_dedup_errors(e.clone());
            })
            .expect("Failed to generate registry assets");

        assert!(diff_dir("expected_output/py_compat", "observed_output/py_compat").unwrap());
    }

    #[test]
    fn test_semconv_jq_functions() {
        let (engine, template_registry, observed_output, expected_output) =
            prepare_test("semconv_jq_fn", Params::default(), true);

        engine
            .generate(
                &template_registry,
                observed_output.as_path(),
                &OutputDirective::File,
            )
            .inspect_err(|e| {
                print_dedup_errors(e.clone());
            })
            .expect("Failed to generate registry assets");

        assert!(diff_dir(expected_output, observed_output).unwrap());
    }

    #[test]
    fn test_semconv_jq_functions_v2_spans() {
        let (engine, registry, observed_output, expected_output) =
            prepare_test_v2("semconv_jq_fn_v2");

        engine
            .generate(&registry, observed_output.as_path(), &OutputDirective::File)
            .inspect_err(|e| {
                print_dedup_errors(e.clone());
            })
            .expect("Failed to generate registry assets");

        assert!(diff_dir(expected_output, observed_output).unwrap());
    }

    /// A template reads the identity attributes of an entity that a dependency
    /// defines. The target's filter keeps only the spans, so the definition
    /// cannot come from the context.
    #[test]
    fn test_lookup_entity_function() {
        let target = "entity_lookup";
        let observed_output = PathBuf::from(format!("observed_output/{target}"));
        fs::remove_dir_all(&observed_output).unwrap_or_default();

        let mut engine = prepare_engine(target, Params::default());
        let registry = Arc::new(prepare_association_registry());
        engine.set_v2_registry(Arc::clone(&registry));

        engine
            .generate(
                registry.as_ref(),
                observed_output.as_path(),
                &OutputDirective::File,
            )
            .inspect_err(|e| {
                print_dedup_errors(e.clone());
            })
            .expect("Failed to generate registry assets");

        assert!(diff_dir(
            PathBuf::from(format!("expected_output/{target}")),
            observed_output
        )
        .unwrap());
    }

    /// A registry with a span that names an entity of its dependency and one of
    /// its own.
    fn prepare_association_registry() -> ForgeResolvedRegistry {
        fn identity(key: &str) -> Attribute {
            Attribute {
                key: key.to_owned(),
                r#type: AttributeType::PrimitiveOrArray(PrimitiveOrArrayTypeSpec::String),
                examples: None,
                common: CommonFields::default(),
                provenance: Default::default(),
            }
        }
        fn entity(r#type: &str, identity_keys: &[&str]) -> Entity {
            Entity {
                r#type: SignalId::from(r#type.to_owned()),
                identity: identity_keys.iter().map(|k| identity(k)).collect(),
                description: vec![],
                common: CommonFields::default(),
                provenance: Default::default(),
            }
        }
        fn dependency_entity(r#type: &str, url: &SchemaUrl) -> EntityRef {
            EntityRef {
                r#type: r#type.to_owned().into(),
                provenance: Provenance {
                    source: Some(url.clone()),
                    path: None,
                },
            }
        }
        fn empty_refinements() -> Refinements {
            Refinements {
                metrics: vec![],
                spans: vec![],
                events: vec![],
                entities: vec![],
            }
        }

        let dependency_url: SchemaUrl = "https://example.com/base/1.0.0"
            .try_into()
            .expect("Should be valid schema url");
        let dependency = ForgeDependency {
            registry: V2Registry {
                attributes: vec![],
                attribute_groups: vec![],
                metrics: vec![],
                spans: vec![],
                events: vec![],
                entities: vec![
                    entity("host", &["host.id", "host.name"]),
                    entity("container", &["container.id"]),
                ],
            },
            refinements: empty_refinements(),
        };

        ForgeResolvedRegistry {
            schema_url: "https://example.com/main/1.0.0"
                .try_into()
                .expect("Should be valid schema url"),
            registry: V2Registry {
                attributes: vec![],
                attribute_groups: vec![],
                metrics: vec![],
                spans: vec![Span {
                    r#type: SignalId::from("db.client".to_owned()),
                    kind: SpanKindSpec::Client,
                    name: SpanName {
                        note: Some("A database client span.".to_owned()),
                        ..Default::default()
                    },
                    attributes: vec![],
                    entity_associations: vec![
                        // One leaf, and one tree for the template to walk.
                        EntityAssociation::Ref(EntityRef::local("service".to_owned().into())),
                        EntityAssociation::AllOf {
                            all_of: vec![
                                EntityAssociation::Ref(EntityRef::local(
                                    "service".to_owned().into(),
                                )),
                                EntityAssociation::OneOf {
                                    one_of: vec![
                                        EntityAssociation::Ref(dependency_entity(
                                            "host",
                                            &dependency_url,
                                        )),
                                        EntityAssociation::Ref(dependency_entity(
                                            "container",
                                            &dependency_url,
                                        )),
                                    ],
                                },
                            ],
                        },
                    ],
                    common: CommonFields::default(),
                    provenance: Default::default(),
                    status: None,
                }],
                events: vec![],
                entities: vec![entity("service", &["service.name"])],
            },
            refinements: empty_refinements(),
            dependencies: BTreeMap::from([(dependency_url, dependency)]),
            dependency_graph: BTreeMap::new(),
        }
    }

    #[test]
    fn test_template_params() {
        let cli_params = Params::from_key_value_pairs(&[
            (
                "param_config",
                serde_json::Value::String("cli_value".to_owned()),
            ),
            ("shared_2", serde_json::Value::Bool(true)),
        ]);
        let (engine, template_registry, observed_output, expected_output) =
            prepare_test("template_params", cli_params, true);

        engine
            .generate(
                &template_registry,
                observed_output.as_path(),
                &OutputDirective::File,
            )
            .inspect_err(|e| {
                print_dedup_errors(e.clone());
            })
            .expect("Failed to generate registry assets");

        assert!(diff_dir(expected_output, observed_output).unwrap());
    }

    #[test]
    fn test_comment_format() {
        let path: VirtualDirectoryPath = "data/mini_registry_for_comments"
            .try_into()
            .expect("Invalid virtual directory path string");
        let schema_url: SchemaUrl = "https://default/1.0.0"
            .try_into()
            .expect("Should be valid schema url");
        let repo = RegistryRepo::try_new(Some(schema_url), &path, &mut vec![])
            .expect("Failed to construct repository");
        let mut resolver = WeaverResolver::new(WeaverResolverConfig::default());
        let schema = resolver
            .load_and_resolve_schema(repo, DefaultSchemaVisitor)
            .into_result_with_non_fatal()
            .expect("Failed to load and resolve registry")
            .0;
        let (engine, template_registry, observed_output, expected_output) =
            prepare_test_with_registry(
                "comment_format",
                Params::default(),
                schema.into_v1().unwrap(),
            );

        engine
            .generate(
                &template_registry,
                observed_output.as_path(),
                &OutputDirective::File,
            )
            .inspect_err(|e| {
                print_dedup_errors(e.clone());
            })
            .expect("Failed to generate registry assets");

        assert!(diff_dir(expected_output, observed_output).unwrap());
    }

    #[test]
    fn test_registry_markdown() {
        let (engine, template_registry, observed_output, expected_output) =
            prepare_test("registry/markdown", Params::default(), true);

        engine
            .generate(
                &template_registry,
                observed_output.as_path(),
                &OutputDirective::File,
            )
            .inspect_err(|e| {
                print_dedup_errors(e.clone());
            })
            .expect("Failed to generate registry assets");

        assert!(diff_dir(expected_output, observed_output).unwrap());
    }

    #[test]
    fn test_wrong_config() {
        let loader = FileSystemFileLoader::try_new("templates".into(), "wrong_config")
            .expect("Failed to create file system loader");
        let config = WeaverConfig::try_from_path("templates/wrong_config").unwrap();
        let result = TemplateEngine::try_new(config, loader, Params::default());
        assert!(result.is_err());
        let error = result.err().unwrap();

        let msg = format!("{error}");
        assert!(
            msg.contains("Template pattern 'does-not-exist.j2' did not match any files"),
            "Unexpected error message - {msg}"
        );
    }

    #[test]
    fn test_run_filter_raw() {
        let expected = serde_json::json!({ "one": 1 });
        let input = serde_json::json!({
            "test": expected.clone()
        });
        let result = run_filter_raw(&input, ".test").expect("failed to run raw filter `.test`");
        assert_eq!(result, expected);
    }

    #[test]
    fn test_run_filter_raw_semconv_grouped_events_v2() {
        let input = serde_json::json!({
            "registry": {
                "events": [
                    {
                        "name": "http.request",
                        "brief": "stable event",
                        "stability": "stable"
                    },
                    {
                        "name": "db.query",
                        "brief": "deprecated event",
                        "stability": "stable",
                        "deprecated": { "note": "deprecated" }
                    },
                    {
                        "name": "other.event",
                        "brief": "excluded namespace",
                        "stability": "stable"
                    }
                ]
            }
        });

        let result = run_filter_raw(
            &input,
            "semconv_grouped_events({\"v2\": true, \"exclude_deprecated\": true, \"exclude_root_namespace\": [\"other\"]})",
        )
        .expect("failed to run semconv_grouped_events for v2");

        let expected = serde_json::json!([
            {
                "root_namespace": "http",
                "events": [
                    {
                        "name": "http.request",
                        "brief": "stable event",
                        "stability": "stable",
                        "root_namespace": "http",
                        "attributes": null
                    }
                ]
            }
        ]);

        assert_eq!(result, expected);
    }

    #[test]
    fn test_run_filter_raw_semconv_grouped_metrics_v2() {
        let input = serde_json::json!({
            "registry": {
                "metrics": [
                    {
                        "name": "http.server.request.duration",
                        "brief": "stable metric",
                        "stability": "stable",
                        "instrument": "histogram",
                        "unit": "s"
                    },
                    {
                        "name": "db.client.connection.count",
                        "brief": "deprecated metric",
                        "stability": "stable",
                        "instrument": "updowncounter",
                        "unit": "{connection}",
                        "deprecated": { "note": "deprecated" }
                    },
                    {
                        "name": "other.metric",
                        "brief": "excluded namespace",
                        "stability": "stable",
                        "instrument": "counter",
                        "unit": "1"
                    }
                ]
            }
        });

        let result = run_filter_raw(
            &input,
            "semconv_grouped_metrics({\"v2\": true, \"exclude_deprecated\": true, \"exclude_root_namespace\": [\"other\"]})",
        )
        .expect("failed to run semconv_grouped_metrics for v2");

        let expected = serde_json::json!([
            {
                "root_namespace": "http",
                "metrics": [
                    {
                        "name": "http.server.request.duration",
                        "brief": "stable metric",
                        "stability": "stable",
                        "instrument": "histogram",
                        "unit": "s",
                        "root_namespace": "http",
                        "attributes": null
                    }
                ]
            }
        ]);

        assert_eq!(result, expected);
    }

    #[test]
    fn test_run_filter_raw_semconv_grouped_entities_v2() {
        let input = serde_json::json!({
            "registry": {
                "entities": [
                    {
                        "type": "host",
                        "brief": "stable entity",
                        "stability": "stable"
                    },
                    {
                        "type": "k8s.pod",
                        "brief": "deprecated entity",
                        "stability": "stable",
                        "deprecated": { "note": "deprecated" }
                    },
                    {
                        "type": "other.entity",
                        "brief": "excluded namespace",
                        "stability": "stable"
                    }
                ]
            }
        });

        let result = run_filter_raw(
            &input,
            "semconv_grouped_entities({\"v2\": true, \"exclude_deprecated\": true, \"exclude_root_namespace\": [\"other\"]})",
        )
        .expect("failed to run semconv_grouped_entities for v2");

        let expected = serde_json::json!([
            {
                "root_namespace": "host",
                "entities": [
                    {
                        "type": "host",
                        "brief": "stable entity",
                        "stability": "stable",
                        "root_namespace": "host",
                        "attributes": null
                    }
                ]
            }
        ]);

        assert_eq!(result, expected);
    }

    #[test]
    fn test_auto_escape_modes() {
        use minijinja::{AutoEscape, Environment};

        let value_with_special_chars = "<b>hello</b> & \"world\"";
        let ctx = minijinja::context! { value => value_with_special_chars };

        // AutoEscapeMode::None — no escaping regardless of template extension
        {
            let mut env = Environment::new();
            let mode = AutoEscape::None;
            env.set_auto_escape_callback(move |_| mode);

            env.add_template("schema.yaml.j2", "key: {{ value }}")
                .expect("should add template");
            let result = env
                .get_template("schema.yaml.j2")
                .expect("should get template")
                .render(&ctx)
                .expect("should render");
            assert_eq!(result, "key: <b>hello</b> & \"world\"");

            env.add_template("page.html.j2", "<p>{{ value }}</p>")
                .expect("should add template");
            let result = env
                .get_template("page.html.j2")
                .expect("should get template")
                .render(&ctx)
                .expect("should render");
            assert_eq!(result, "<p><b>hello</b> & \"world\"</p>");

            env.add_template("data.json.j2", "{ \"key\": \"{{ value }}\" }")
                .expect("should add template");
            let result = env
                .get_template("data.json.j2")
                .expect("should get template")
                .render(&ctx)
                .expect("should render");
            assert_eq!(result, "{ \"key\": \"<b>hello</b> & \"world\"\" }");
        }

        // AutoEscapeMode::Html — HTML entity escaping for all templates
        {
            let mut env = Environment::new();
            let mode = AutoEscape::Html;
            env.set_auto_escape_callback(move |_| mode);

            env.add_template("page.html.j2", "<p>{{ value }}</p>")
                .expect("should add template");
            let result = env
                .get_template("page.html.j2")
                .expect("should get template")
                .render(&ctx)
                .expect("should render");
            assert_eq!(
                result,
                "<p>&lt;b&gt;hello&lt;&#x2f;b&gt; &amp; &quot;world&quot;</p>"
            );

            // HTML escaping applies even to non-HTML template extensions
            env.add_template("output.txt.j2", "{{ value }}")
                .expect("should add template");
            let result = env
                .get_template("output.txt.j2")
                .expect("should get template")
                .render(&ctx)
                .expect("should render");
            assert_eq!(
                result,
                "&lt;b&gt;hello&lt;&#x2f;b&gt; &amp; &quot;world&quot;"
            );
        }

        // AutoEscapeMode::Json — JSON serialization for all templates
        {
            let mut env = Environment::new();
            let mode = AutoEscape::Json;
            env.set_auto_escape_callback(move |_| mode);

            env.add_template("data.json.j2", "{ \"key\": {{ value }} }")
                .expect("should add template");
            let result = env
                .get_template("data.json.j2")
                .expect("should get template")
                .render(&ctx)
                .expect("should render");
            assert_eq!(result, "{ \"key\": \"<b>hello</b> & \\\"world\\\"\" }");
        }

        // AutoEscapeMode::Html with {% autoescape false %} block override
        {
            let mut env = Environment::new();
            let mode = AutoEscape::Html;
            env.set_auto_escape_callback(move |_| mode);

            env.add_template(
                "mixed.html.j2",
                "<p>{{ value }}</p>{% autoescape false %}<raw>{{ value }}</raw>{% endautoescape %}",
            )
            .expect("should add template");
            let result = env
                .get_template("mixed.html.j2")
                .expect("should get template")
                .render(&ctx)
                .expect("should render");
            assert_eq!(
                result,
                "<p>&lt;b&gt;hello&lt;&#x2f;b&gt; &amp; &quot;world&quot;</p><raw><b>hello</b> & \"world\"</raw>"
            );
        }
    }

    fn make_v1_dep_resolution_setup(
        v1_schema_url: &str,
    ) -> (
        SchemaUrl,
        weaver_resolved_schema::v2::ResolvedTelemetrySchema,
        crate::v2::registry::tests::MockSchemaResolver,
    ) {
        use std::collections::BTreeSet;
        use weaver_resolved_schema::v2::{self, refinements, ResolvedTelemetrySchema};

        let dep_url: SchemaUrl = "https://example.com/dep-v1".try_into().unwrap();
        let v1_schema = weaver_resolved_schema::v1::ResolvedTelemetrySchema {
            file_format: FileFormat::RESOLVED_V1.to_string(),
            schema_url: v1_schema_url.to_owned(),
            registry_id: "test".to_owned(),
            registry: weaver_resolved_schema::v1::registry::Registry {
                registry_url: v1_schema_url.to_owned(),
                entity_association_origins: Default::default(),
                groups: vec![],
            },
            catalog: weaver_resolved_schema::v1::catalog::Catalog::default(),
            resource: None,
            instrumentation_library: None,
            dependencies: BTreeSet::new(),
            versions: None,
            registry_manifest: None,
        };

        let root_schema = ResolvedTelemetrySchema {
            file_format: FileFormat::RESOLVED_V2.to_string(),
            schema_url: "https://example.com/root".try_into().unwrap(),
            attribute_catalog: vec![],
            dependencies: {
                let mut deps = BTreeSet::new();
                let _ = deps.insert(dep_url.clone());
                deps
            },
            registry: v2::registry::Registry {
                attributes: vec![],
                spans: vec![],
                metrics: vec![],
                events: vec![],
                entities: vec![],
                attribute_groups: vec![],
            },
            refinements: refinements::Refinements {
                spans: vec![],
                metrics: vec![],
                events: vec![],
                entities: vec![],
            },
        };

        let mut mock_resolver = crate::v2::registry::tests::MockSchemaResolver::new();
        mock_resolver.add_resolved_schema(
            dep_url.clone(),
            weaver_resolver::WeaverResolvedSchema::V1(v1_schema),
        );

        (dep_url, root_schema, mock_resolver)
    }

    #[test]
    fn test_dependency_resolution_v1_schema_success() {
        use weaver_common::result::WResult;

        let (dep_url, root_schema, mut mock_resolver) =
            make_v1_dep_resolution_setup("https://example.com/dep-v1");

        let forge = match ForgeResolvedRegistry::try_from_resolved_schema(
            root_schema,
            &mut mock_resolver,
        ) {
            WResult::Ok(r) | WResult::OkWithNFEs(r, _) => r,
            WResult::FatalErr(e) => panic!("Conversion failed: {e:?}"),
        };

        assert_eq!(
            forge.dependencies.keys().collect::<Vec<_>>(),
            vec![&dep_url]
        );
    }

    #[test]
    fn test_dependency_resolution_v1_schema_conversion_error() {
        use weaver_common::result::WResult;

        let (_dep_url, root_schema, mut mock_resolver) =
            make_v1_dep_resolution_setup("invalid schema url with spaces");

        let result =
            ForgeResolvedRegistry::try_from_resolved_schema(root_schema, &mut mock_resolver);
        assert!(matches!(result, WResult::FatalErr(Error::SchemaError(_))));
    }

    fn render_template_from_str(template_src: &str) -> Result<String, Error> {
        let dir = tempfile::tempdir().expect("create tempdir");
        let target_dir = dir.path().join("test");
        fs::create_dir_all(&target_dir).expect("create target dir");
        fs::write(target_dir.join("test.j2"), template_src).expect("write template");

        let loader = FileSystemFileLoader::try_new(dir.path().to_path_buf(), "test")?;
        let engine = TemplateEngine::try_new(WeaverConfig::default(), loader, Params::default())?;
        let (output, _) = engine.render_template(
            serde_json::json!({}),
            &BTreeMap::new(),
            Path::new("test.j2"),
            None,
            &AutoEscapeMode::None,
        )?;
        Ok(output)
    }

    #[test]
    fn test_jinja_fuel_limit_stops_unbounded_loop() {
        // Nested range loops exceed DEFAULT_MINIJINJA_FUEL without needing recursion.
        let template =
            "{% for i in range(10000) %}{% for j in range(10000) %}x{% endfor %}{% endfor %}";
        let err = render_template_from_str(template).expect_err("expected fuel exhaustion");
        let msg = format!("{err}");
        assert!(
            msg.contains("out of fuel"),
            "expected out of fuel error, got: {msg}"
        );
    }

    #[test]
    fn test_jinja_fuel_limit_stops_exponential_macro_expansion() {
        let template = concat!(
            "{% macro expand(n) %}",
            "{% if n > 0 %}{{ expand(n - 1) }}{{ expand(n - 1) }}{% else %}x{% endif %}",
            "{% endmacro %}",
            "{{ expand(26) }}"
        );
        let err = render_template_from_str(template).expect_err("expected fuel exhaustion");
        let msg = format!("{err}");
        assert!(
            msg.contains("out of fuel"),
            "expected out of fuel error, got: {msg}"
        );
    }

    #[test]
    fn test_jinja_recursion_limit_stops_infinite_macro_recursion() {
        let template = "{% macro recurse(n) %}{{ recurse(n + 1) }}{% endmacro %}{{ recurse(0) }}";
        let err = render_template_from_str(template).expect_err("expected recursion limit");
        let msg = format!("{err}");
        assert!(
            msg.contains("recursion limit"),
            "expected recursion limit error, got: {msg}"
        );
    }

    #[test]
    fn test_jinja_normal_template_succeeds_with_limits() {
        let template = "{% macro greet(name) %}Hello {{ name }}{% endmacro %}{{ greet('world') }}";
        let out = render_template_from_str(template).expect("normal template should succeed");
        assert_eq!(out, "Hello world");
    }

    #[test]
    fn test_save_generated_code_confines_output_paths() {
        let temp = tempfile::tempdir().expect("temp dir");
        let output_dir = temp.path().join("out");
        let outside_dir = temp.path().join("outside");
        fs::create_dir_all(&outside_dir).expect("create outside dir");

        // Valid nested relative path succeeds, and reusing existing directories succeeds.
        let saved = TemplateEngine::save_generated_code(
            &output_dir,
            PathBuf::from("nested/sub/file.txt"),
            "ok".to_owned(),
        )
        .expect("nested relative path should succeed");
        assert_eq!(fs::read_to_string(&saved).expect("read saved"), "ok");
        assert!(saved.starts_with(output_dir.canonicalize().expect("canon out")));

        let reused = TemplateEngine::save_generated_code(
            &output_dir,
            PathBuf::from("nested/sub/file2.txt"),
            "ok2".to_owned(),
        )
        .expect("reusing existing nested directory should succeed");
        assert_eq!(fs::read_to_string(&reused).expect("read reused"), "ok2");

        // Absolute path is rejected and does not write outside output_dir.
        let abs_target = outside_dir.join("abs.txt");
        let abs_err =
            TemplateEngine::save_generated_code(&output_dir, abs_target.clone(), "bad".to_owned())
                .expect_err("absolute path must fail");
        assert!(matches!(abs_err, OutputPathOutsideOutputDir { .. }));
        assert!(!abs_target.exists());

        // Parent traversal is rejected and does not write outside output_dir.
        for escaping_rel in ["..", "a/../..", "nested/../../outside/trav.txt"] {
            let trav_err = TemplateEngine::save_generated_code(
                &output_dir,
                PathBuf::from(escaping_rel),
                "bad".to_owned(),
            )
            .expect_err("parent traversal must fail");
            assert!(matches!(trav_err, OutputPathOutsideOutputDir { .. }));
        }
        assert!(!outside_dir.join("trav.txt").exists());

        // Non-escaping empty, current-dir, and directory-ending `..` paths return OutputFileError without creating files.
        for non_file_rel in ["", ".", "a/b/../..", "a/b/..", "a/..", "sub/nested/.."] {
            let err = TemplateEngine::save_generated_code(
                &output_dir,
                PathBuf::from(non_file_rel),
                "bad".to_owned(),
            )
            .expect_err("empty or directory-ending path must fail");
            assert!(
                matches!(&err, OutputFileError { error, .. } if error.contains("does not name a file")),
                "expected OutputFileError for `{non_file_rel}`, got: {err:?}"
            );
        }
        assert!(!output_dir.join("a").exists());
        assert!(!output_dir.join("sub").exists());

        let abs_dir_end = TemplateEngine::save_generated_code(
            &output_dir,
            output_dir.join("a/b/.."),
            "bad".to_owned(),
        )
        .expect_err("absolute directory-ending path must fail");
        assert!(
            matches!(&abs_dir_end, OutputFileError { error, .. } if error.contains("does not name a file")),
            "expected OutputFileError for absolute directory-ending path, got: {abs_dir_end:?}"
        );
        assert!(!output_dir.join("a").exists());

        // I/O collision error cases: output_dir as file, file blocking subdir, and leaf matching dir.
        let file_as_root = temp.path().join("root_file");
        fs::write(&file_as_root, "not a dir").expect("write file_as_root");
        let root_err = TemplateEngine::save_generated_code(
            &file_as_root,
            PathBuf::from("out.txt"),
            "bad".to_owned(),
        )
        .expect_err("output_dir as regular file must fail");
        assert!(matches!(root_err, OutputFileError { .. }));

        let blocker = output_dir.join("blocker");
        fs::write(&blocker, "not a dir").expect("write blocker");
        let blocker_err = TemplateEngine::save_generated_code(
            &output_dir,
            PathBuf::from("blocker/sub/out.txt"),
            "bad".to_owned(),
        )
        .expect_err("regular file in place of parent dir must fail");
        assert!(matches!(blocker_err, OutputFileError { .. }));

        fs::create_dir_all(output_dir.join("existing_dir")).expect("create existing_dir");
        let leaf_dir_err = TemplateEngine::save_generated_code(
            &output_dir,
            PathBuf::from("existing_dir"),
            "bad".to_owned(),
        )
        .expect_err("leaf colliding with directory must fail");
        assert!(matches!(leaf_dir_err, WriteGeneratedCodeFailed { .. }));

        // In-bounds relative parent segments resolve inside output_dir without creating cancelled dirs.
        let sub_parent = TemplateEngine::save_generated_code(
            &output_dir,
            PathBuf::from("sub/../file.txt"),
            "sub_parent".to_owned(),
        )
        .expect("sub/../file.txt should succeed");
        assert_eq!(
            fs::read_to_string(&sub_parent).expect("read sub_parent"),
            "sub_parent"
        );
        assert_eq!(
            sub_parent,
            output_dir.canonicalize().expect("canon").join("file.txt")
        );
        assert!(!output_dir.join("sub").exists());

        let nested_parent = TemplateEngine::save_generated_code(
            &output_dir,
            PathBuf::from("a/b/../c/file.txt"),
            "nested_parent".to_owned(),
        )
        .expect("a/b/../c/file.txt should succeed");
        assert_eq!(
            fs::read_to_string(&nested_parent).expect("read nested_parent"),
            "nested_parent"
        );

        let double_parent = TemplateEngine::save_generated_code(
            &output_dir,
            PathBuf::from("a/b/../../top.txt"),
            "double_parent".to_owned(),
        )
        .expect("a/b/../../top.txt should succeed");
        assert_eq!(
            fs::read_to_string(&double_parent).expect("read double_parent"),
            "double_parent"
        );

        let cur_dir_parent = TemplateEngine::save_generated_code(
            &output_dir,
            PathBuf::from("./sub/../cur.txt"),
            "cur_dir_parent".to_owned(),
        )
        .expect("./sub/../cur.txt should succeed");
        assert_eq!(
            fs::read_to_string(&cur_dir_parent).expect("read cur_dir_parent"),
            "cur_dir_parent"
        );

        // Absolute paths inside output_dir succeed, while absolute paths escaping via `..` do not create output_dir.
        let abs_ok = TemplateEngine::save_generated_code(
            &output_dir,
            output_dir.join("sub/../abs_ok.txt"),
            "abs_ok".to_owned(),
        )
        .expect("absolute path inside output_dir should succeed");
        assert_eq!(fs::read_to_string(&abs_ok).expect("read abs_ok"), "abs_ok");

        let fresh_out = temp.path().join("fresh_out");
        let fresh_bad_err = TemplateEngine::save_generated_code(
            &fresh_out,
            fresh_out.join("../outside/abs_bad.txt"),
            "bad".to_owned(),
        )
        .expect_err("absolute path escaping via .. must fail");
        assert!(matches!(fresh_bad_err, OutputPathOutsideOutputDir { .. }));
        assert!(!fresh_out.exists());
        assert!(!outside_dir.join("abs_bad.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn test_save_generated_code_rejects_escaping_symlinks() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().expect("temp dir");
        let output_dir = temp.path().join("out");
        let outside_dir = temp.path().join("outside");
        fs::create_dir_all(&output_dir).expect("create output dir");
        fs::create_dir_all(&outside_dir).expect("create outside dir");

        // Internal directory and leaf symlinks confined within output_dir succeed.
        let real_dir = output_dir.join("real_dir");
        fs::create_dir_all(&real_dir).expect("create real dir");
        symlink(&real_dir, output_dir.join("int_dir_link")).expect("create internal dir symlink");
        let int_dir_saved = TemplateEngine::save_generated_code(
            &output_dir,
            PathBuf::from("int_dir_link/ok.txt"),
            "internal_dir".to_owned(),
        )
        .expect("internal dir symlink should succeed");
        assert_eq!(
            fs::read_to_string(&int_dir_saved).expect("read internal dir file"),
            "internal_dir"
        );
        assert_eq!(
            fs::read_to_string(real_dir.join("ok.txt")).expect("read real_dir file"),
            "internal_dir"
        );

        let internal_target = real_dir.join("target.txt");
        fs::write(&internal_target, "before").expect("write internal target");
        symlink(&internal_target, output_dir.join("int_leaf_link.txt"))
            .expect("create internal leaf symlink");
        let int_leaf_saved = TemplateEngine::save_generated_code(
            &output_dir,
            PathBuf::from("int_leaf_link.txt"),
            "after".to_owned(),
        )
        .expect("internal leaf symlink should succeed");
        assert_eq!(
            int_leaf_saved,
            internal_target.canonicalize().expect("canon target")
        );
        assert_eq!(
            fs::read_to_string(&internal_target).expect("read updated internal target"),
            "after"
        );

        // Symlinked subdirectory pointing outside output_dir must not create dirs or write files.
        symlink(&outside_dir, output_dir.join("dir_link")).expect("create dir symlink");
        let dir_err = TemplateEngine::save_generated_code(
            &output_dir,
            PathBuf::from("dir_link/newsub/out.txt"),
            "bad".to_owned(),
        )
        .expect_err("symlink dir escape must fail");
        assert!(matches!(dir_err, OutputPathOutsideOutputDir { .. }));
        assert!(!outside_dir.join("newsub").exists());

        // Pre-existing file symlink and dangling symlink at leaf must fail.
        let existing_outside = outside_dir.join("existing.txt");
        fs::write(&existing_outside, "original").expect("write original");
        symlink(&existing_outside, output_dir.join("leaf_link.txt")).expect("create leaf symlink");
        let leaf_err = TemplateEngine::save_generated_code(
            &output_dir,
            PathBuf::from("leaf_link.txt"),
            "overwritten".to_owned(),
        )
        .expect_err("leaf symlink must fail");
        assert!(matches!(leaf_err, OutputPathOutsideOutputDir { .. }));
        assert_eq!(
            fs::read_to_string(&existing_outside).expect("read original"),
            "original"
        );

        let dangling_target = outside_dir.join("dangling.txt");
        symlink(&dangling_target, output_dir.join("dangling_link.txt"))
            .expect("create dangling symlink");
        let dangling_err = TemplateEngine::save_generated_code(
            &output_dir,
            PathBuf::from("dangling_link.txt"),
            "created".to_owned(),
        )
        .expect_err("dangling leaf symlink must fail");
        assert!(matches!(dangling_err, OutputPathOutsideOutputDir { .. }));
        assert!(!dangling_target.exists());

        // Dangling directory symlink must fail without traversing outside output_dir.
        let dangling_dir_target = outside_dir.join("nonexistent_dir");
        symlink(&dangling_dir_target, output_dir.join("dangling_dir"))
            .expect("create dangling dir symlink");
        let dangling_dir_err = TemplateEngine::save_generated_code(
            &output_dir,
            PathBuf::from("dangling_dir/out.txt"),
            "bad".to_owned(),
        )
        .expect_err("dangling dir symlink must fail");
        assert!(matches!(
            dangling_dir_err,
            OutputPathOutsideOutputDir { .. }
        ));
        assert!(!dangling_dir_target.exists());

        // Symlinked output_dir alias with canonical absolute relative_path succeeds via canonicalize fallback.
        let real_out = temp.path().join("real_out");
        let alias_out = temp.path().join("alias_out");
        fs::create_dir_all(&real_out).expect("create real_out");
        symlink(&real_out, &alias_out).expect("create alias_out symlink");
        let canon_abs = real_out
            .canonicalize()
            .expect("canon real_out")
            .join("canon_abs.txt");
        let alias_saved =
            TemplateEngine::save_generated_code(&alias_out, canon_abs, "alias_ok".to_owned())
                .expect("canonical absolute path under symlinked output_dir should succeed");
        assert_eq!(
            fs::read_to_string(&alias_saved).expect("read alias_saved"),
            "alias_ok"
        );
    }
}
