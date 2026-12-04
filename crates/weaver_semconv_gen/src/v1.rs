// SPDX-License-Identifier: Apache-2.0

//! Version 1 Schema for Markdown generation.

use serde::Serialize;
use weaver_common::{
    diagnostic::{DiagnosticMessage, DiagnosticMessages},
    result::WResult,
};
use weaver_forge::{jq::JqInput, v1::registry::ResolvedGroup, OutputProcessor};
use weaver_resolved_schema::v1::{catalog::Catalog, registry::Group, ResolvedTelemetrySchema};
use weaver_resolver::{DefaultSchemaVisitor, WeaverResolver, WeaverResolverConfig};
use weaver_semconv::registry_repo::RegistryRepo;

use crate::{parser::GenerateMarkdownArgs, Error, MarkdownSnippetGenerator};

/// State we need to generate markdown snippets from configuration.
pub struct SnippetGenerator {
    lookup: ResolvedSemconvRegistry,
    output: OutputProcessor,
}

impl SnippetGenerator {
    /// Resolve semconv registry, and make it available for rendering.
    #[deprecated]
    pub fn try_from_registry_repo(
        registry_repo: &RegistryRepo,
        output: OutputProcessor,
        diag_msgs: &mut DiagnosticMessages,
        follow_symlinks: bool,
        include_unreferenced: bool,
    ) -> Result<SnippetGenerator, Error> {
        let registry = ResolvedSemconvRegistry::try_from_registry_repo(
            registry_repo,
            diag_msgs,
            follow_symlinks,
            include_unreferenced,
        )?;
        Ok(SnippetGenerator {
            lookup: registry,
            output,
        })
    }

    /// Constructs a new SnippetGenerator for the v1 schema with the given output processor.
    #[must_use]
    pub fn new(registry: ResolvedTelemetrySchema, output: OutputProcessor) -> Self {
        Self {
            lookup: ResolvedSemconvRegistry { schema: registry },
            output,
        }
    }
}

/// The resolved Semantic Convention repository that is used to drive snippet generation.
struct ResolvedSemconvRegistry {
    schema: ResolvedTelemetrySchema,
}

impl ResolvedSemconvRegistry {
    /// Resolve semconv registry (possibly from git), and make it available for rendering.
    fn try_from_registry_repo(
        registry_repo: &RegistryRepo,
        diag_msgs: &mut DiagnosticMessages,
        follow_symlinks: bool,
        include_unreferenced: bool,
    ) -> Result<ResolvedSemconvRegistry, Error> {
        let config = WeaverResolverConfig::default()
            .with_follow_symlinks(follow_symlinks)
            .with_include_unreferenced(include_unreferenced);
        let mut resolver = WeaverResolver::new(config);
        let schema = match resolver
            .load_and_resolve_schema(registry_repo.clone(), DefaultSchemaVisitor)
        {
            WResult::Ok(bundle) => bundle.into_v1().expect("V1 schema expected"),
            WResult::OkWithNFEs(bundle, errs) => {
                diag_msgs.extend_from_vec(errs.into_iter().map(DiagnosticMessage::new).collect());
                bundle.into_v1().expect("V1 schema expected")
            }
            WResult::FatalErr(err) => return Err(err.into()),
        };
        Ok(ResolvedSemconvRegistry { schema })
    }

    fn catalog(&self) -> &Catalog {
        &self.schema.catalog
    }

    fn find_group(&self, id: &str) -> Option<&Group> {
        self.schema.registry.groups.iter().find(|g| g.id == id)
    }
}

impl MarkdownSnippetGenerator for SnippetGenerator {
    // TODO - move registry base url into state of the struct...
    fn generate_markdown_snippet(
        &self,
        args: GenerateMarkdownArgs,
        attribute_registry_base_url: Option<&str>,
    ) -> Result<String, Error> {
        // TODO - define context.
        let snippet_type = if args.is_metric_table() {
            SnippetType::MetricTable
        } else {
            SnippetType::AttributeTable
        };
        let group = self
            .lookup
            .find_group(&args.id)
            .ok_or(Error::GroupNotFound {
                id: args.id.clone(),
            })
            .and_then(|g| Ok(ResolvedGroup::try_from_resolved(g, self.lookup.catalog())?))?;
        // Context is the JSON sent to the jinja template engine.
        let context = MarkdownSnippetContext {
            group: group.clone(),
            snippet_type,
            tag_filter: args
                .tag_filters()
                .into_iter()
                .map(|s| s.to_owned())
                .collect(),
            attribute_registry_base_url: attribute_registry_base_url.map(|s| s.to_owned()),
        };
        // We automatically default to specific file for the snippet types.
        let snippet_template_file = "snippet.md.j2";
        let mut result = self.output.generate_snippet(
            &JqInput::new(&context)?,
            ".",
            snippet_template_file.to_owned(),
        )?;
        result.push('\n');
        Ok(result)
    }

    fn generate_weaver_snippet(
        &self,
        _: crate::parser::WeaverGenerateMarkdownArgs,
    ) -> Result<String, Error> {
        Err(Error::WeaverSnippetNotSupported)
    }
}

/// This struct is passed into markdown snippets for generation.
#[derive(Serialize)]
struct MarkdownSnippetContext {
    group: ResolvedGroup,
    snippet_type: SnippetType,
    tag_filter: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attribute_registry_base_url: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum SnippetType {
    AttributeTable,
    MetricTable,
}

#[cfg(test)]
mod tests {
    use crate::v1::SnippetGenerator;
    use crate::{Error, MarkdownSnippetGenerator};
    use serde_json::Value;
    use weaver_common::diagnostic::DiagnosticMessages;
    use weaver_common::vdir::VirtualDirectoryPath;
    use weaver_forge::config::{Params, WeaverConfig};
    use weaver_forge::file_loader::FileSystemFileLoader;
    use weaver_forge::{OutputProcessor, OutputTarget};
    use weaver_semconv::registry_repo::RegistryRepo;

    fn force_print_error<T>(result: Result<T, Error>) -> T {
        match result {
            Err(err) => panic!("{}", err),
            Ok(v) => v,
        }
    }

    #[test]
    fn test_template_engine() -> Result<(), Error> {
        let loader = FileSystemFileLoader::try_new("templates/registry".into(), "markdown")?;
        let config = WeaverConfig::try_from_loader(&loader)?;
        let params = {
            let mut p = Params::default();
            let _ = p
                .params
                .insert("test".to_owned(), Value::String("param".to_owned()));
            p
        };
        let output =
            OutputProcessor::from_template_config(config, loader, params, OutputTarget::Stdout)?;
        let registry_path = VirtualDirectoryPath::LocalFolder {
            path: "data".to_owned(),
        };
        let mut diag_msgs = DiagnosticMessages::empty();
        let registry_repo = RegistryRepo::try_new(None, &registry_path, &mut vec![])?;
        let generator = SnippetGenerator::try_from_registry_repo(
            &registry_repo,
            output,
            &mut diag_msgs,
            false,
            false,
        )?;
        let attribute_registry_url = "/docs/attributes-registry";
        // Now we should check a snippet.
        let test = "data/templates.md";
        println!("--- Running template engine test: {test} ---");
        force_print_error(
            generator
                .update_markdown(test, true, Some(attribute_registry_url))
                .into_result_failing_non_fatal(),
        );
        Ok(())
    }

    #[test]
    fn test_v2_to_v1_refinement_rendering() -> Result<(), Error> {
        let loader = FileSystemFileLoader::try_new("templates/registry".into(), "markdown")?;
        let config = WeaverConfig::try_from_loader(&loader)?;
        let params = Params::default();
        let output =
            OutputProcessor::from_template_config(config, loader, params, OutputTarget::Stdout)?;
        let registry_path = VirtualDirectoryPath::LocalFolder {
            path: "data_v2_to_v1".to_owned(),
        };
        let mut diag_msgs = DiagnosticMessages::empty();
        let registry_repo = RegistryRepo::try_new(None, &registry_path, &mut vec![])?;
        let generator = SnippetGenerator::try_from_registry_repo(
            &registry_repo,
            output,
            &mut diag_msgs,
            false,
            false,
        )?;
        let attribute_registry_url = "/docs/attributes-registry";
        let test = "data_v2_to_v1/templates.md";
        println!("--- Running template engine test for V2 to V1 refinements: {test} ---");
        force_print_error(
            generator
                .update_markdown(test, true, Some(attribute_registry_url))
                .into_result_failing_non_fatal(),
        );
        Ok(())
    }
}
