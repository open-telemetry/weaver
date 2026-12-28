// SPDX-License-Identifier: Apache-2.0

//! Semconv registry loader and cached repository access.

use itertools::Itertools;
use lru::LruCache;
use rayon::iter::ParallelIterator;
use rayon::iter::{IntoParallelIterator, ParallelBridge};
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::fmt::{self, Display};
use std::sync::Arc;
use walkdir::{DirEntry, WalkDir};
use weaver_common::result::WResult;
use weaver_common::vdir::{explain_missing_path, VirtualDirectoryLoader, VirtualDirectoryPath};
use weaver_resolved_schema::v1::ResolvedTelemetrySchema as V1Schema;
use weaver_resolved_schema::v2::provenance::DependencyRef;
use weaver_resolved_schema::v2::ResolvedTelemetrySchema as V2Schema;
use weaver_semconv::registry_repo::{is_semantic_convention_file, RegistryRepo};
use weaver_semconv::schema_url::SchemaUrl;
use weaver_semconv::semconv::{SemConvSpecWithProvenance, Versioned};
use weaver_semconv::v2::manifest::Dependency;

use crate::graph::conflict_strategy::{DependencyVersionConflictStrategy, UseLatestMajorVersion};
use crate::{Error, WeaverResolvedSchema};

/// Maximum allowed depth for registry dependency chains.
const MAX_DEPENDENCY_DEPTH: u32 = 10;

/// Default maximum number of warnings propagated from dependency loading.
pub const DEFAULT_MAX_DEPENDENCY_WARNINGS: usize = 10_000;

/// Memoized load entry storing a shared loaded registry subtree and its non-fatal warnings.
type LoadedCache = HashMap<SchemaUrl, (Arc<LoadedSemconvRegistry>, Vec<Error>)>;

/// The semantic convention source format of a registry specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub enum SourceFormat {
    /// Pure V1 semantic convention specifications (`definition/1.x`).
    V1,
    /// Pure V2 semantic convention specifications (`definition/2.x`).
    V2,
    /// Mixed specifications containing both V1 and V2 files.
    Mixed,
}

impl Display for SourceFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::V1 => write!(f, "definition/1"),
            Self::V2 => write!(f, "definition/2"),
            Self::Mixed => write!(f, "mixed"),
        }
    }
}

/// The result of loading a semantic convention URL prior to resolution.
#[allow(clippy::large_enum_variant)]
#[derive(Clone)]
pub enum LoadedSemconvRegistry {
    /// The semconv repository was unresolved and needs to be run through resolution.
    Unresolved {
        /// The specification of this raw repository.
        repo: RegistryRepo,
        /// The raw definition schema for this repository.
        specs: Vec<SemConvSpecWithProvenance>,
        /// The dependencies of this repository, shared via `Arc` across DAG fan-in paths.
        dependencies: Vec<Arc<LoadedSemconvRegistry>>,
    },
    /// A pre-resolved OpenTelemetry V1 schema (`ResolvedTelemetrySchema`) and its direct dependencies.
    Resolved {
        /// The resolved schema.
        schema: V1Schema,
        /// The direct dependencies its manifest declares, empty when it has no
        /// manifest.
        direct_dependencies: Vec<SchemaUrl>,
    },
    /// A pre-resolved OpenTelemetry V2 schema (`v2::ResolvedTelemetrySchema`) and its direct dependencies (e.g. from published `resolved/2.0` artifacts).
    ResolvedV2 {
        /// The resolved schema.
        schema: V2Schema,
        /// The direct dependencies its manifest declares, empty when it has no
        /// manifest.
        direct_dependencies: Vec<SchemaUrl>,
    },
}

impl LoadedSemconvRegistry {
    /// Creates a loaded semconv registry from a single string.
    #[cfg(test)]
    pub fn create_from_string(spec: &str) -> Result<LoadedSemconvRegistry, Error> {
        use std::io::Write;
        use weaver_common::vdir::VirtualDirectoryPath;
        use weaver_semconv::schema_url::SchemaUrl;
        let path: VirtualDirectoryPath = "data".try_into().expect("Bad fake path for test");
        let repo =
            RegistryRepo::try_new(None, &path, &mut vec![]).map_err(|e| Error::InvalidUrl {
                url: "test string".to_owned(),
                error: format!("{e}"),
            })?;
        let mut temp_file =
            tempfile::NamedTempFile::with_suffix(".yaml").map_err(|e| Error::InvalidUrl {
                url: "test string".to_owned(),
                error: format!("Failed to create temp file: {e}"),
            })?;
        temp_file
            .write_all(spec.as_bytes())
            .map_err(|e| Error::InvalidUrl {
                url: "test string".to_owned(),
                error: format!("Failed to write to temp file: {e}"),
            })?;
        let spec_with_provenance =
            SemConvSpecWithProvenance::from_file(SchemaUrl::new_unknown(), temp_file.path())
                .into_result_failing_non_fatal()
                .map_err(|e| Error::InvalidUrl {
                    url: "test string".to_owned(),
                    error: format!("{e}"),
                })?;
        Ok(LoadedSemconvRegistry::Unresolved {
            repo,
            specs: vec![spec_with_provenance],
            dependencies: vec![],
        })
    }

    /// Returns the semantic convention source format of this registry.
    ///
    /// For unresolved registries, this is determined by inspecting the format of each spec file:
    /// - `Some(SourceFormat::V1)` if all files are `definition/1.x`
    /// - `Some(SourceFormat::V2)` if all files are `definition/2.x`
    /// - `Some(SourceFormat::Mixed)` if both V1 and V2 files are present
    /// - `None` if there are 0 spec files
    ///
    /// For pre-resolved registries, `Resolved` is `Some(SourceFormat::V1)` and `ResolvedV2` is `Some(SourceFormat::V2)`.
    #[must_use]
    pub fn source_format(&self) -> Option<SourceFormat> {
        match self {
            Self::Unresolved { specs, .. } => {
                if specs.is_empty() {
                    return None;
                }
                let mut has_v1 = false;
                let mut has_v2 = false;
                for spec in specs {
                    match spec.spec {
                        Versioned::V1(_) => has_v1 = true,
                        Versioned::V2(_) => has_v2 = true,
                    }
                }
                match (has_v1, has_v2) {
                    (true, true) => Some(SourceFormat::Mixed),
                    (false, true) => Some(SourceFormat::V2),
                    (true, false) => Some(SourceFormat::V1),
                    (false, false) => None,
                }
            }
            Self::Resolved { .. } => Some(SourceFormat::V1),
            Self::ResolvedV2 { .. } => Some(SourceFormat::V2),
        }
    }

    /// Returns `true` if the repository has not yet been resolved.
    #[must_use]
    pub fn is_unresolved(&self) -> bool {
        matches!(self, LoadedSemconvRegistry::Unresolved { .. })
    }

    /// Returns the path or schema URL string identifying this registry.
    #[must_use]
    pub fn registry_path_repr(&self) -> &str {
        match self {
            LoadedSemconvRegistry::Unresolved { repo, .. } => repo.registry_path_repr(),
            // TODO - are these correct?
            LoadedSemconvRegistry::Resolved { schema, .. } => &schema.schema_url,
            LoadedSemconvRegistry::ResolvedV2 { schema, .. } => schema.schema_url.as_str(),
        }
    }

    /// Returns the depth of the dependency chain for this loaded repository (`O(|V| + |E|)` on shared DAGs).
    #[must_use]
    pub fn dependency_depth(&self) -> u32 {
        fn depth_memo(
            node: &LoadedSemconvRegistry,
            memo: &mut HashMap<*const LoadedSemconvRegistry, u32>,
        ) -> u32 {
            let ptr: *const LoadedSemconvRegistry = node;
            if let Some(&cached) = memo.get(&ptr) {
                return cached;
            }
            let depth = match node {
                LoadedSemconvRegistry::Unresolved { dependencies, .. } => {
                    1 + dependencies
                        .iter()
                        .map(|d| depth_memo(d.as_ref(), memo))
                        .max()
                        .unwrap_or_default()
                }
                LoadedSemconvRegistry::Resolved { .. }
                | LoadedSemconvRegistry::ResolvedV2 { .. } => 1,
            };
            let _ = memo.insert(ptr, depth);
            depth
        }

        depth_memo(self, &mut HashMap::new())
    }

    /// Returns all the registry ids in this loaded registry and its dependencies.
    #[cfg(test)]
    #[must_use]
    pub fn registry_names(&self) -> Vec<String> {
        match self {
            LoadedSemconvRegistry::Unresolved {
                repo, dependencies, ..
            } => {
                let mut result = vec![repo.name().to_owned()];
                for d in dependencies {
                    result.extend(d.registry_names());
                }
                result
            }
            LoadedSemconvRegistry::Resolved { schema, .. } => vec![schema.registry_id.to_owned()],
            LoadedSemconvRegistry::ResolvedV2 { schema, .. } => {
                vec![schema.schema_url.name().to_owned()]
            }
        }
    }
}

impl Display for LoadedSemconvRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadedSemconvRegistry::Unresolved {
                repo,
                specs: _,
                dependencies,
            } => write!(
                f,
                "{} - [{}]",
                repo.schema_url(),
                dependencies.iter().map(|d| format!("{d}")).join(",")
            ),
            LoadedSemconvRegistry::Resolved { schema, .. } => write!(f, "{}", schema.schema_url),
            LoadedSemconvRegistry::ResolvedV2 { schema, .. } => write!(f, "{}", schema.schema_url),
        }
    }
}

/// Loads a semantic convention repository and its dependency graph without caching.
#[cfg(test)]
pub(crate) fn load_semconv_repository(
    registry_repo: RegistryRepo,
    follow_symlinks: bool,
    vdir_loader: &VirtualDirectoryLoader,
) -> WResult<LoadedSemconvRegistry, Error> {
    load_semconv_repository_with_cache(
        None,
        registry_repo,
        follow_symlinks,
        vdir_loader,
        &BTreeMap::new(),
        Some(weaver_semconv::DEFAULT_MAX_YAML_FILE_BYTES),
        Some(DEFAULT_MAX_DEPENDENCY_WARNINGS),
    )
}

/// Opens a dependency repository from an explicit override path and verifies its `SchemaUrl`.
pub(crate) fn open_overridden_repo(
    schema_url: &SchemaUrl,
    override_path: &VirtualDirectoryPath,
    vdir_loader: &VirtualDirectoryLoader,
    nfes: &mut Vec<weaver_semconv::Error>,
    max_yaml_file_size: Option<u64>,
) -> Result<RegistryRepo, Error> {
    let repo = RegistryRepo::try_new_with_loader_and_limit(
        Some(schema_url.clone()),
        override_path,
        nfes,
        vdir_loader,
        max_yaml_file_size,
    )
    .map_err(Error::FailToResolveDefinition)?;
    if repo.schema_url() != schema_url {
        return Err(Error::MismatchSchemaUrl {
            expected: schema_url.as_str().to_owned(),
            actual: repo.schema_url().as_str().to_owned(),
        });
    }
    Ok(repo)
}

/// Loads a semantic convention repository and its dependency graph, serving cached schemas and
/// applying URL overrides.
pub(crate) fn load_semconv_repository_with_cache(
    cache: Option<&LruCache<SchemaUrl, Arc<WeaverResolvedSchema>>>,
    registry_repo: RegistryRepo,
    follow_symlinks: bool,
    vdir_loader: &VirtualDirectoryLoader,
    schema_url_overrides: &BTreeMap<SchemaUrl, VirtualDirectoryPath>,
    max_yaml_file_size: Option<u64>,
    max_dependency_warnings: Option<usize>,
) -> WResult<LoadedSemconvRegistry, Error> {
    let mut loaded_cache = HashMap::new();
    let mut chosen_versions = HashMap::new();
    let mut dependency_chain = Vec::new();

    let mut main_dependencies = HashMap::new();
    if let Some(manifest) = registry_repo.manifest() {
        for dep in manifest.dependencies().iter() {
            let _ =
                main_dependencies.insert(dep.schema_url.name().to_owned(), dep.schema_url.clone());
        }
    }

    let mut result = load_semconv_repository_recursive(
        cache,
        registry_repo,
        follow_symlinks,
        MAX_DEPENDENCY_DEPTH,
        &mut loaded_cache,
        &mut chosen_versions,
        &mut dependency_chain,
        vdir_loader,
        schema_url_overrides,
        max_yaml_file_size,
        max_dependency_warnings,
    )
    // Unwrap or shallow-clone only the root node; dependencies remain Arc-shared.
    .map(|arc| Arc::try_unwrap(arc).unwrap_or_else(|a| (*a).clone()));

    if let WResult::Ok(_) | WResult::OkWithNFEs(_, _) = result {
        let mut warnings = vec![];
        for (name, main_url) in main_dependencies.iter() {
            if let Some(selected_url) = chosen_versions.get(name) {
                if selected_url != main_url {
                    warnings.push(Error::DependencyVersionUpgradedWarning {
                        dependency: name.clone(),
                        requested_version: main_url.version().to_owned(),
                        selected_version: selected_url.version().to_owned(),
                    });
                }
            }
        }
        if !warnings.is_empty() {
            result = result.extend_non_fatal_errors(warnings);
        }
    }
    result
}

/// Peeks the LRU cache for a pre-resolved schema matching `schema_url` without updating recency.
pub(crate) fn find_pre_resolved(
    cache: &LruCache<SchemaUrl, Arc<WeaverResolvedSchema>>,
    schema_url: &SchemaUrl,
) -> Option<Arc<WeaverResolvedSchema>> {
    cache.peek(schema_url).cloned()
}

/// Appends dependency warnings while honoring an optional cap and warning once when truncated.
fn append_bounded_warnings(
    non_fatal_errors: &mut Vec<Error>,
    incoming: Vec<Error>,
    max_dependency_warnings: Option<usize>,
    warned: &mut bool,
) {
    match max_dependency_warnings {
        Some(limit) => {
            let remaining = limit.saturating_sub(non_fatal_errors.len());
            let omitted = incoming.len().saturating_sub(remaining);
            non_fatal_errors.extend(incoming.into_iter().take(remaining));
            if omitted > 0 && !*warned {
                *warned = true;
                log::warn!(
                    "Propagated dependency warnings capped at {limit} ({omitted} omitted). \
                     Increase it with `--max-dependency-warnings <COUNT>` or `[registry].max_dependency_warnings` \
                     in `.weaver.toml` (use `unlimited` or `0` to disable)."
                );
            }
        }
        None => non_fatal_errors.extend(incoming),
    }
}

/// Recursively loads a repository and its dependencies while enforcing depth limits, cycle
/// detection, and diamond-DAG memoization.
#[allow(clippy::too_many_arguments)]
fn load_semconv_repository_recursive(
    cache: Option<&LruCache<SchemaUrl, Arc<WeaverResolvedSchema>>>,
    registry_repo: RegistryRepo,
    follow_symlinks: bool,
    max_dependency_depth: u32,
    loaded_cache: &mut LoadedCache,
    chosen_versions: &mut HashMap<String, SchemaUrl>,
    dependency_chain: &mut Vec<String>,
    vdir_loader: &VirtualDirectoryLoader,
    schema_url_overrides: &BTreeMap<SchemaUrl, VirtualDirectoryPath>,
    max_yaml_file_size: Option<u64>,
    max_dependency_warnings: Option<usize>,
) -> WResult<Arc<LoadedSemconvRegistry>, Error> {
    // Make sure we don't go past our max dependency depth.
    if max_dependency_depth == 0 {
        return WResult::FatalErr(Error::MaximumDependencyDepth {
            registry_name: registry_repo.registry_path_repr().to_owned(),
        });
    }
    let registry_name = registry_repo.name().to_owned();
    let schema_url = registry_repo.schema_url().clone();

    // Check for circular dependency in the current path
    if dependency_chain.contains(&registry_name) {
        dependency_chain.push(registry_name.clone());
        let chain_str = dependency_chain.join(" → ");
        return WResult::FatalErr(Error::CircularDependency {
            registry_name: registry_name.clone(),
            chain: chain_str,
        });
    }

    // Check for conflict across the graph
    if let Some(prev_schema_url) = chosen_versions.get(&registry_name) {
        if prev_schema_url != &schema_url {
            match UseLatestMajorVersion.resolve_conflict(prev_schema_url, &schema_url) {
                Ok(chosen) => {
                    let _ = chosen_versions.insert(registry_name.clone(), chosen);
                }
                Err(e) => return WResult::FatalErr(e),
            }
        }
    } else {
        let _ = chosen_versions.insert(registry_name.clone(), schema_url.clone());
    }

    // Reuse an already-loaded subgraph on diamond DAG paths if its depth fits the remaining budget.
    if let Some((cached, cached_nfes)) = loaded_cache.get(&schema_url) {
        if cached.dependency_depth() > max_dependency_depth {
            return WResult::FatalErr(Error::MaximumDependencyDepth {
                registry_name: registry_repo.registry_path_repr().to_owned(),
            });
        }
        return WResult::with_non_fatal_errors(Arc::clone(cached), cached_nfes.clone());
    }

    // Add current registry to dependency chain
    dependency_chain.push(registry_name.clone());

    // The manifest is the only record of the direct dependencies of a schema that
    // arrives already resolved.
    let declared_dependencies: Vec<SchemaUrl> = registry_repo
        .manifest()
        .map(|m| {
            m.dependencies()
                .iter()
                .map(|d| d.schema_url.clone())
                .collect()
        })
        .unwrap_or_default();

    // Check for pre-resolved schema in cache.
    if let Some(cache) = cache {
        if let Some(arc) = find_pre_resolved(cache, &schema_url) {
            let loaded = match &*arc {
                WeaverResolvedSchema::V1(s) => LoadedSemconvRegistry::Resolved {
                    schema: s.clone(),
                    direct_dependencies: declared_dependencies,
                },
                WeaverResolvedSchema::V2(s) => LoadedSemconvRegistry::ResolvedV2 {
                    schema: s.clone(),
                    direct_dependencies: declared_dependencies,
                },
            };
            let _ = dependency_chain.pop();
            return WResult::Ok(Arc::new(loaded));
        }
    }

    // Either load a fully resolved repository, or read in raw files.
    let res = if let Some(manifest) = registry_repo.manifest() {
        if let Some(resolved_url) = registry_repo.resolved_registry_uri() {
            let res = load_resolved_repository(
                &resolved_url,
                vdir_loader,
                declared_dependencies,
                max_yaml_file_size,
            );

            // Register dependencies of the resolved schema for conflict resolution.
            if let WResult::Ok(LoadedSemconvRegistry::ResolvedV2 { ref schema, .. })
            | WResult::OkWithNFEs(LoadedSemconvRegistry::ResolvedV2 { ref schema, .. }, _) = res
            {
                for dep in schema.dependencies.iter() {
                    let dep_name = dep.name().to_owned();
                    if let Some(prev_schema_url) = chosen_versions.get(&dep_name) {
                        if prev_schema_url != dep {
                            match UseLatestMajorVersion.resolve_conflict(prev_schema_url, dep) {
                                Ok(chosen) => {
                                    let _ = chosen_versions.insert(dep_name, chosen);
                                }
                                Err(e) => {
                                    let _ = dependency_chain.pop();
                                    return WResult::FatalErr(e);
                                }
                            }
                        }
                    } else {
                        let _ = chosen_versions.insert(dep_name, dep.clone());
                    }
                }
            }
            res.map(Arc::new)
        } else {
            // Load dependencies.
            let mut loaded_dependencies = vec![];
            let mut non_fatal_errors: Vec<Error> = vec![];
            let mut warned_limit = false;
            let mut seen_dependencies: HashMap<String, &Dependency> = HashMap::new();

            let dependencies = manifest.dependencies();
            for d in dependencies.iter() {
                let dep_name = d.schema_url.name().to_owned();
                if let Some(prev) = seen_dependencies.get(&dep_name) {
                    if let Err(e) = check_version_compatibility(prev, d) {
                        // Clean up the state of dependency_chain before erroring.
                        let _ = dependency_chain.pop();
                        return WResult::FatalErr(e);
                    }
                } else {
                    let _ = seen_dependencies.insert(dep_name, d);
                }
                let mut semconv_nfes: Vec<weaver_semconv::Error> = vec![];
                let d_repo_res =
                    if let Some(override_path) = schema_url_overrides.get(&d.schema_url) {
                        open_overridden_repo(
                            &d.schema_url,
                            override_path,
                            vdir_loader,
                            &mut semconv_nfes,
                            max_yaml_file_size,
                        )
                    } else {
                        RegistryRepo::try_new_dependency_with_loader_and_limit(
                            d,
                            &mut semconv_nfes,
                            vdir_loader,
                            max_yaml_file_size,
                        )
                        .map_err(Error::from)
                    };

                match d_repo_res {
                    Ok(d_repo) => {
                        append_bounded_warnings(
                            &mut non_fatal_errors,
                            semconv_nfes
                                .into_iter()
                                .map(Error::FailToResolveDefinition)
                                .collect(),
                            max_dependency_warnings,
                            &mut warned_limit,
                        );
                        // so we need to make sure the dependency chain only include direct dependencies of each other.
                        match load_semconv_repository_recursive(
                            cache,
                            d_repo,
                            follow_symlinks,
                            max_dependency_depth - 1,
                            loaded_cache,
                            chosen_versions,
                            dependency_chain,
                            vdir_loader,
                            schema_url_overrides,
                            max_yaml_file_size,
                            max_dependency_warnings,
                        ) {
                            WResult::Ok(d) => loaded_dependencies.push(d),
                            WResult::OkWithNFEs(d, nfes) => {
                                loaded_dependencies.push(d);
                                append_bounded_warnings(
                                    &mut non_fatal_errors,
                                    nfes,
                                    max_dependency_warnings,
                                    &mut warned_limit,
                                );
                            }
                            WResult::FatalErr(err) => {
                                let _ = dependency_chain.pop();
                                return WResult::FatalErr(err);
                            }
                        }
                    }
                    Err(err) => {
                        let _ = dependency_chain.pop();
                        return WResult::FatalErr(err);
                    }
                }
            }
            // Now load the raw repository.
            // TODO - Allow ignoring dependency warnings - https://github.com/open-telemetry/weaver/issues/1126.
            load_definition_repository(
                registry_repo,
                follow_symlinks,
                loaded_dependencies,
                max_yaml_file_size,
            )
            .extend_non_fatal_errors(non_fatal_errors)
            .map(Arc::new)
        }
    } else {
        // This is a raw repository with *no* manifest.
        // TODO - issue a warning that manifest will be required w/ 2.0 to allow publishing.
        load_definition_repository(registry_repo, follow_symlinks, vec![], max_yaml_file_size)
            .map(Arc::new)
    };
    let _ = dependency_chain.pop();
    match &res {
        WResult::Ok(loaded) => {
            let _ = loaded_cache.insert(schema_url, (Arc::clone(loaded), Vec::new()));
        }
        WResult::OkWithNFEs(loaded, nfes) => {
            let _ = loaded_cache.insert(schema_url, (Arc::clone(loaded), nfes.clone()));
        }
        WResult::FatalErr(_) => {}
    }
    res
}

/// Loads a published V2 resolved schema and validates catalog and dependency indices.
fn load_resolved_repository(
    path: &VirtualDirectoryPath,
    vdir_loader: &VirtualDirectoryLoader,
    direct_dependencies: Vec<SchemaUrl>,
    max_yaml_file_size: Option<u64>,
) -> WResult<LoadedSemconvRegistry, Error> {
    let schema: V2Schema = match from_vdir(path, vdir_loader, max_yaml_file_size) {
        Ok(resolved) => resolved,
        Err(err) => return WResult::FatalErr(err),
    };
    let warnings = removed_requirement_level_warnings(&schema, &path.to_string());

    let catalog_len = schema.attribute_catalog.len();
    let deps_len = schema.dependencies.len();

    let check_attr_ref = |idx: u32| -> Result<(), Error> {
        if idx as usize >= catalog_len {
            Err(Error::InvalidRegistryAttributeRef {
                registry_name: schema.schema_url.name().to_owned(),
                attribute_ref: idx,
            })
        } else {
            Ok(())
        }
    };

    let check_dep_ref = |dep_ref: DependencyRef| -> Result<(), Error> {
        if dep_ref.0 as usize >= deps_len {
            Err(Error::ConversionError {
                message: format!(
                    "Invalid registry: {}. DependencyRef({}) is out of bounds (dependencies count: {deps_len})",
                    schema.schema_url.name(),
                    dep_ref.0,
                ),
            })
        } else {
            Ok(())
        }
    };

    for aref in &schema.registry.attributes {
        if let Err(e) = check_attr_ref(aref.0) {
            return WResult::FatalErr(e);
        }
    }

    for group in &schema.registry.attribute_groups {
        if let Some(src) = group.provenance.source {
            if let Err(e) = check_dep_ref(src) {
                return WResult::FatalErr(e);
            }
        }
        for attr in &group.attributes {
            if let Err(e) = check_attr_ref(attr.base.0) {
                return WResult::FatalErr(e);
            }
        }
    }

    for span in &schema.registry.spans {
        if let Some(src) = span.provenance.source {
            if let Err(e) = check_dep_ref(src) {
                return WResult::FatalErr(e);
            }
        }
        for attr in &span.attributes {
            if let Err(e) = check_attr_ref(attr.base.0) {
                return WResult::FatalErr(e);
            }
        }
        for link in &span.links {
            for attr in &link.attributes {
                if let Err(e) = check_attr_ref(attr.base.0) {
                    return WResult::FatalErr(e);
                }
            }
        }
        for assoc in &span.entity_associations {
            for eref in assoc.refs() {
                if let Some(src) = eref.provenance.source {
                    if let Err(e) = check_dep_ref(src) {
                        return WResult::FatalErr(e);
                    }
                }
            }
        }
    }

    for metric in &schema.registry.metrics {
        if let Some(src) = metric.provenance.source {
            if let Err(e) = check_dep_ref(src) {
                return WResult::FatalErr(e);
            }
        }
        for attr in &metric.attributes {
            if let Err(e) = check_attr_ref(attr.base.0) {
                return WResult::FatalErr(e);
            }
        }
        for assoc in &metric.entity_associations {
            for eref in assoc.refs() {
                if let Some(src) = eref.provenance.source {
                    if let Err(e) = check_dep_ref(src) {
                        return WResult::FatalErr(e);
                    }
                }
            }
        }
    }

    for event in &schema.registry.events {
        if let Some(src) = event.provenance.source {
            if let Err(e) = check_dep_ref(src) {
                return WResult::FatalErr(e);
            }
        }
        for attr in &event.attributes {
            if let Err(e) = check_attr_ref(attr.base.0) {
                return WResult::FatalErr(e);
            }
        }
        for assoc in &event.entity_associations {
            for eref in assoc.refs() {
                if let Some(src) = eref.provenance.source {
                    if let Err(e) = check_dep_ref(src) {
                        return WResult::FatalErr(e);
                    }
                }
            }
        }
    }

    for entity in &schema.registry.entities {
        if let Some(src) = entity.provenance.source {
            if let Err(e) = check_dep_ref(src) {
                return WResult::FatalErr(e);
            }
        }
        for aref in &entity.identity {
            if let Err(e) = check_attr_ref(aref.0) {
                return WResult::FatalErr(e);
            }
        }
        for attr in &entity.description {
            if let Err(e) = check_attr_ref(attr.base.0) {
                return WResult::FatalErr(e);
            }
        }
    }

    for span_ref in &schema.refinements.spans {
        if let Some(src) = span_ref.span.provenance.source {
            if let Err(e) = check_dep_ref(src) {
                return WResult::FatalErr(e);
            }
        }
        for attr in &span_ref.span.attributes {
            if let Err(e) = check_attr_ref(attr.base.0) {
                return WResult::FatalErr(e);
            }
        }
        for link in &span_ref.span.links {
            for attr in &link.attributes {
                if let Err(e) = check_attr_ref(attr.base.0) {
                    return WResult::FatalErr(e);
                }
            }
        }
        for assoc in &span_ref.span.entity_associations {
            for eref in assoc.refs() {
                if let Some(src) = eref.provenance.source {
                    if let Err(e) = check_dep_ref(src) {
                        return WResult::FatalErr(e);
                    }
                }
            }
        }
    }

    for metric_ref in &schema.refinements.metrics {
        if let Some(src) = metric_ref.metric.provenance.source {
            if let Err(e) = check_dep_ref(src) {
                return WResult::FatalErr(e);
            }
        }
        for attr in &metric_ref.metric.attributes {
            if let Err(e) = check_attr_ref(attr.base.0) {
                return WResult::FatalErr(e);
            }
        }
        for assoc in &metric_ref.metric.entity_associations {
            for eref in assoc.refs() {
                if let Some(src) = eref.provenance.source {
                    if let Err(e) = check_dep_ref(src) {
                        return WResult::FatalErr(e);
                    }
                }
            }
        }
    }

    for event_ref in &schema.refinements.events {
        if let Some(src) = event_ref.event.provenance.source {
            if let Err(e) = check_dep_ref(src) {
                return WResult::FatalErr(e);
            }
        }
        for attr in &event_ref.event.attributes {
            if let Err(e) = check_attr_ref(attr.base.0) {
                return WResult::FatalErr(e);
            }
        }
        for assoc in &event_ref.event.entity_associations {
            for eref in assoc.refs() {
                if let Some(src) = eref.provenance.source {
                    if let Err(e) = check_dep_ref(src) {
                        return WResult::FatalErr(e);
                    }
                }
            }
        }
    }

    for entity_ref in &schema.refinements.entities {
        if let Some(src) = entity_ref.entity.provenance.source {
            if let Err(e) = check_dep_ref(src) {
                return WResult::FatalErr(e);
            }
        }
        for aref in &entity_ref.entity.identity {
            if let Err(e) = check_attr_ref(aref.0) {
                return WResult::FatalErr(e);
            }
        }
        for attr in &entity_ref.entity.description {
            if let Err(e) = check_attr_ref(attr.base.0) {
                return WResult::FatalErr(e);
            }
        }
    }

    for attr in &schema.attribute_catalog {
        if let Some(src) = attr.provenance.source {
            if let Err(e) = check_dep_ref(src) {
                return WResult::FatalErr(e);
            }
        }
    }

    let loaded = LoadedSemconvRegistry::ResolvedV2 {
        schema,
        direct_dependencies,
    };
    if warnings.is_empty() {
        WResult::Ok(loaded)
    } else {
        WResult::OkWithNFEs(loaded, warnings)
    }
}

/// Warns about signals of a published schema that still set the removed signal-level
/// `requirement_level`.
fn removed_requirement_level_warnings(schema: &V2Schema, path_or_url: &str) -> Vec<Error> {
    let registry = &schema.registry;
    let refinements = &schema.refinements;
    let signals = registry
        .metrics
        .iter()
        .map(|m| (m.requirement_level, ("metric", m.name.to_string())))
        .chain(
            registry
                .spans
                .iter()
                .map(|s| (s.requirement_level, ("span", s.r#type.to_string()))),
        )
        .chain(
            registry
                .events
                .iter()
                .map(|e| (e.requirement_level, ("event", e.name.to_string()))),
        )
        .chain(
            registry
                .entities
                .iter()
                .map(|e| (e.requirement_level, ("entity", e.r#type.to_string()))),
        )
        .chain(
            refinements
                .metrics
                .iter()
                .map(|r| (r.metric.requirement_level, ("metric", r.id.to_string()))),
        )
        .chain(
            refinements
                .spans
                .iter()
                .map(|r| (r.span.requirement_level, ("span", r.id.to_string()))),
        )
        .chain(
            refinements
                .events
                .iter()
                .map(|r| (r.event.requirement_level, ("event", r.id.to_string()))),
        )
        .chain(
            refinements
                .entities
                .iter()
                .map(|r| (r.entity.requirement_level, ("entity", r.id.to_string()))),
        );
    signals
        .filter(|(level, _)| level.is_some())
        .map(|(_, (signal_type, signal_name))| {
            Error::FailToResolveDefinition(
                weaver_semconv::Error::RemovedSignalRequirementLevelWarning {
                    path_or_url: path_or_url.to_owned(),
                    signal_type: signal_type.to_owned(),
                    signal_name,
                },
            )
        })
        .collect()
}

/// Deserializes a value from a file in the given virtual directory path, enforcing `max_yaml_file_size`.
fn from_vdir<T: DeserializeOwned>(
    f: &VirtualDirectoryPath,
    vdir_loader: &VirtualDirectoryLoader,
    max_yaml_file_size: Option<u64>,
) -> Result<T, Error> {
    let path = vdir_loader.open(f).map_err(|e| Error::InvalidUrl {
        url: f.to_string(),
        error: format!("Invalid weaver path reference: {e}"),
    })?;
    let raw_yaml = match weaver_semconv::read_bounded_yaml_file(path.path(), max_yaml_file_size) {
        Ok(content) => content,
        Err(weaver_semconv::BoundedReadError::Io(e)) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                return Err(Error::InvalidSchemaPath {
                    path: path.path().to_path_buf(),
                });
            }
            return Err(Error::ConversionError {
                message: format!("Unable to read resolved schema: {e}"),
            });
        }
        Err(weaver_semconv::BoundedReadError::TooLarge { max_bytes }) => {
            return Err(Error::FailToResolveDefinition(
                weaver_semconv::yaml_size_limit_error(
                    "Resolved schema YAML file",
                    max_bytes,
                    &f.to_string(),
                ),
            ));
        }
    };
    serde_saphyr::from_str(&raw_yaml).map_err(|e| Error::ConversionError {
        message: format!("Unable to read resolved schema: {e}"),
    })
}

/// Names the absolute path a missing relative registry path resolved to.
fn registry_not_found(path: &std::path::Path, cause: &std::io::Error) -> Error {
    Error::FailToResolveDefinition(weaver_semconv::Error::RegistryNotFound {
        path_or_url: path.display().to_string(),
        error: explain_missing_path(path, cause),
    })
}

/// Loads raw semantic convention specification files in parallel from `registry_repo`.
fn load_definition_repository(
    registry_repo: RegistryRepo,
    follow_symlinks: bool,
    dependencies: Vec<Arc<LoadedSemconvRegistry>>,
    max_yaml_file_size: Option<u64>,
) -> WResult<LoadedSemconvRegistry, Error> {
    /// Returns `true` if `entry` has a dot-prefixed file name.
    fn is_hidden(entry: &DirEntry) -> bool {
        entry
            .path()
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.starts_with('.'))
    }
    let local_path = registry_repo.path().to_path_buf();

    // Checked before the walk, which reports a missing path only as written.
    if let Err(e) = std::fs::metadata(&local_path) {
        if e.kind() == std::io::ErrorKind::NotFound {
            return WResult::FatalErr(registry_not_found(&local_path, &e));
        }
    }

    let result = WalkDir::new(local_path)
        .follow_links(follow_symlinks)
        .into_iter()
        .filter_entry(|e| !is_hidden(e))
        .par_bridge()
        .flat_map(|entry| match entry {
            Ok(entry) => {
                if !is_semantic_convention_file(entry.path()) {
                    return vec![].into_par_iter();
                }

                let mapped_path = registry_repo.map_entry_path(entry.path());
                vec![
                    SemConvSpecWithProvenance::from_file_with_mapped_path_and_limit(
                        registry_repo.schema_url().clone(),
                        entry.path(),
                        move |_| mapped_path.clone(),
                        max_yaml_file_size,
                    ),
                ]
                .into_par_iter()
            }
            Err(e) => vec![WResult::FatalErr(weaver_semconv::Error::SemConvSpecError {
                error: e.to_string(),
            })]
            .into_par_iter(),
        })
        .collect::<Vec<_>>();

    let mut non_fatal_errors = vec![];
    let mut specs = vec![];
    for r in result {
        match r {
            WResult::Ok(t) => specs.push(t),
            WResult::OkWithNFEs(t, nfes) => {
                specs.push(t);
                non_fatal_errors.extend(nfes);
            }
            WResult::FatalErr(e) => return WResult::FatalErr(Error::FailToResolveDefinition(e)),
        }
    }
    specs.sort_by(|a, b| a.provenance.path.cmp(&b.provenance.path));

    WResult::OkWithNFEs(
        LoadedSemconvRegistry::Unresolved {
            repo: registry_repo,
            specs,
            dependencies,
        },
        non_fatal_errors
            .into_iter()
            .map(Error::FailToResolveDefinition)
            .collect(),
    )
}

/// Verifies that two declarations of the same registry are both versioned and major-version
/// compatible.
fn check_version_compatibility(prev: &Dependency, dep: &Dependency) -> Result<(), Error> {
    if !prev.is_versioned() || !dep.is_versioned() {
        return Err(Error::UnversionedDependencyConflict {
            name: dep.schema_url.name().to_owned(),
        });
    }
    let _ = UseLatestMajorVersion.resolve_conflict(&prev.schema_url, &dep.schema_url)?;
    Ok(())
}

#[cfg(test)]
mod tests {

    use super::*;
    use std::env::current_dir;
    use weaver_common::{
        diagnostic::DiagnosticMessages,
        result::WResult,
        vdir::{VirtualDirectoryLoader, VirtualDirectoryPath},
    };
    use weaver_semconv::registry_repo::RegistryRepo;

    #[test]
    fn test_load_unresolved_registry_with_dependencies() -> Result<(), Error> {
        let registry_path = VirtualDirectoryPath::LocalFolder {
            path: "data/multi-registry/custom_registry".to_owned(),
        };
        let registry_repo = RegistryRepo::try_new(None, &registry_path, &mut vec![])?;
        let mut diag_msgs = DiagnosticMessages::empty();
        let loaded = load_semconv_repository(registry_repo, false, &VirtualDirectoryLoader::new())
            .capture_non_fatal_errors(&mut diag_msgs)?;
        // Assert that we've loaded the ACME repository and the dependency of OTEL.
        if let LoadedSemconvRegistry::Unresolved {
            repo,
            specs,
            dependencies,
        } = loaded
        {
            assert_eq!("acme.com/schemas", repo.name());
            assert_eq!(dependencies.len(), 1);
            assert_eq!(specs.len(), 1);
            if let [dep] = dependencies.as_slice() {
                if let LoadedSemconvRegistry::Unresolved {
                    repo: dep_repo,
                    specs: dep_specs,
                    dependencies: dep_deps,
                } = dep.as_ref()
                {
                    assert_eq!("opentelemetry.io/schemas", dep_repo.name());
                    assert_eq!(dep_deps.len(), 0);
                    assert_eq!(dep_specs.len(), 1);
                } else {
                    panic!("Failed to load unresolved registry dependency")
                }
            } else {
                panic!("Failed to load unresolved registry dependency")
            }
        } else {
            panic!("Failed to load unresolved registry")
        }
        Ok(())
    }

    #[test]
    fn test_load_registry_from_relative_paths() -> Result<(), Error> {
        let registry = "data/registry-test-1-single-attr-ref/registry";
        for (path, dir) in [
            (format!("./{registry}/."), format!("./{registry}/./")),
            (
                format!("./{registry}/../registry"),
                format!("./{registry}/../registry/"),
            ),
            (format!("{registry}/"), format!("{registry}/")),
        ] {
            let registry_repo = RegistryRepo::try_new(
                None,
                &VirtualDirectoryPath::LocalFolder { path },
                &mut vec![],
            )?;
            let loaded =
                load_semconv_repository(registry_repo, false, &VirtualDirectoryLoader::new())
                    .into_result_failing_non_fatal()?;
            let LoadedSemconvRegistry::Unresolved { specs, .. } = loaded else {
                panic!("Failed to load unresolved registry")
            };
            let mut files: Vec<_> = specs.into_iter().map(|s| s.provenance.path).collect();
            files.sort_unstable();
            assert_eq!(
                files,
                ["metrics-messaging.yaml", "registry-messaging.yaml"].map(|f| format!("{dir}{f}"))
            );
        }
        Ok(())
    }

    #[test]
    fn test_depth_limit_enforcement() -> Result<(), weaver_semconv::Error> {
        // Test that depth limit is properly enforced by using internal method
        let registry_path = VirtualDirectoryPath::LocalFolder {
            path: "data/multi-registry/app_registry/registry".to_owned(),
        };
        let registry_repo = RegistryRepo::try_new(None, &registry_path, &mut vec![])?;

        // Try with depth limit of 1 - should fail at acme->otel transition
        let mut loaded_cache = HashMap::new();
        let mut chosen_versions = HashMap::new();
        let mut dependency_chain = Vec::new();
        let result = load_semconv_repository_recursive(
            None,
            registry_repo,
            true,
            1,
            &mut loaded_cache,
            &mut chosen_versions,
            &mut dependency_chain,
            &VirtualDirectoryLoader::new(),
            &BTreeMap::new(),
            Some(weaver_semconv::DEFAULT_MAX_YAML_FILE_BYTES),
            Some(DEFAULT_MAX_DEPENDENCY_WARNINGS),
        );

        match result {
            WResult::FatalErr(fatal) => {
                let error_msg = fatal.to_string();
                assert!(
                    error_msg.contains("Maximum dependency depth reached"),
                    "Expected depth limit error, got: {error_msg}"
                );
            }
            _ => {
                panic!("Expected fatal error due to depth limit, but got success");
            }
        }

        Ok(())
    }

    #[test]
    fn test_two_unversioned_dependencies_under_the_same_name_are_fatal(
    ) -> Result<(), weaver_semconv::Error> {
        // Both dependencies are declared by `name: dep` and neither registry carries a
        // version, so they collapse onto the same placeholder schema URL. There is nothing
        // to reconcile them against, so this must fail rather than silently pick one.
        let registry_path = VirtualDirectoryPath::LocalFolder {
            path: "data/unversioned-conflict/main".to_owned(),
        };
        let registry_repo = RegistryRepo::try_new(None, &registry_path, &mut vec![])?;
        let result = load_semconv_repository(registry_repo, true, &VirtualDirectoryLoader::new());

        let WResult::FatalErr(fatal) = result else {
            panic!("Expected a fatal error for two unversioned declarations of 'dep'");
        };
        assert!(
            matches!(fatal, Error::UnversionedDependencyConflict { ref name, .. } if name == "dep"),
            "Expected an unversioned dependency conflict on 'dep', got: {fatal}"
        );

        Ok(())
    }

    #[test]
    fn test_circular_dependency_detection() -> Result<(), weaver_semconv::Error> {
        // Test circular dependency: registry_a -> registry_b -> registry_a
        let registry_path = VirtualDirectoryPath::LocalFolder {
            path: "data/circular-registry-test/registry_a".to_owned(),
        };
        let registry_repo = RegistryRepo::try_new(None, &registry_path, &mut vec![])?;
        let result = load_semconv_repository(registry_repo, true, &VirtualDirectoryLoader::new());

        match result {
            WResult::FatalErr(fatal) => {
                let error_msg = fatal.to_string();
                assert!(
                    error_msg.contains("Circular dependency detected") &&
                    error_msg.contains("registry_a") &&
                    error_msg.contains("registry_b"),
                    "Expected circular dependency error mentioning both registries, got: {error_msg}"
                );
            }
            _ => {
                panic!("Expected fatal error due to circular dependency, but got success");
            }
        }

        Ok(())
    }

    #[test]
    fn test_incompatible_version_conflict() -> Result<(), Error> {
        let registry_path = VirtualDirectoryPath::LocalFolder {
            path: "data/incompatible-version-conflict/main".to_owned(),
        };
        let registry_repo = RegistryRepo::try_new(None, &registry_path, &mut vec![])?;
        let result = load_semconv_repository(registry_repo, true, &VirtualDirectoryLoader::new());

        match result {
            WResult::FatalErr(fatal) => {
                let error_msg = fatal.to_string();
                assert!(
                    (error_msg.contains("Incompatible dependency versions")
                        || error_msg.contains("Duplicate dependency"))
                        && error_msg.contains("example.com/c")
                        && error_msg.contains("1.0.0")
                        && error_msg.contains("2.0.0"),
                    "Expected incompatible dependency error mentioning both versions, got: {error_msg}"
                );
            }
            _ => {
                panic!("Expected fatal error due to duplicate dependency, but got success");
            }
        }

        Ok(())
    }

    #[test]
    fn test_compatible_version_conflict() -> Result<(), Error> {
        let registry_path = VirtualDirectoryPath::LocalFolder {
            path: "data/compatible-version-conflict/main/registry".to_owned(),
        };
        let registry_repo = RegistryRepo::try_new(None, &registry_path, &mut vec![])?;
        let result = load_semconv_repository(registry_repo, true, &VirtualDirectoryLoader::new());

        let loaded = match result {
            WResult::Ok(l) | WResult::OkWithNFEs(l, _) => l,
            WResult::FatalErr(fatal) => {
                panic!("Expected success, but got fatal error: {fatal}");
            }
        };

        // Resolve the registry
        let mut resolver = crate::WeaverResolver::new(crate::WeaverResolverConfig::default());
        let resolved_result = resolver.resolve_loaded(loaded);
        let resolved_schema = match resolved_result {
            WResult::Ok(s) | WResult::OkWithNFEs(s, _) => {
                Arc::unwrap_or_clone(s).into_v1().unwrap()
            }
            WResult::FatalErr(fatal) => {
                panic!("Failed to resolve registry: {fatal}");
            }
        };

        // Verify that attributes in the catalog use the V1.2 definitions.
        // c.attr1 should be from V1.2 (updated)
        let (attr1, _) = resolved_schema
            .catalog
            .root_attribute("c.attr1")
            .expect("c.attr1 not found in catalog");
        assert_eq!(attr1.brief, "Attribute 1 from C v1.2 (updated)");

        // c.attr2 should be from V1.2 (new)
        let (attr2, _) = resolved_schema
            .catalog
            .root_attribute("c.attr2")
            .expect("c.attr2 not found in catalog");
        assert_eq!(attr2.brief, "Attribute 2 from C v1.2 (new)");

        Ok(())
    }

    #[test]
    fn test_source_format() {
        use crate::graph::loader::SourceFormat;
        use weaver_common::vdir::VirtualDirectoryPath;

        let v1_path = VirtualDirectoryPath::LocalFolder {
            path: "data/registry-test-1-single-attr-ref/registry".to_owned(),
        };
        let v1_repo = RegistryRepo::try_new(None, &v1_path, &mut vec![]).unwrap();
        let loaded_v1 =
            match load_semconv_repository(v1_repo.clone(), false, &VirtualDirectoryLoader::new()) {
                WResult::Ok(l) | WResult::OkWithNFEs(l, _) => l,
                WResult::FatalErr(e) => panic!("Failed to load v1 repo: {e}"),
            };
        assert_eq!(loaded_v1.source_format(), Some(SourceFormat::V1));

        let v2_path = VirtualDirectoryPath::LocalFolder {
            path: "data/registry-test-v2-1-everything/registry".to_owned(),
        };
        let v2_repo = RegistryRepo::try_new(None, &v2_path, &mut vec![]).unwrap();
        let loaded_v2 =
            match load_semconv_repository(v2_repo, false, &VirtualDirectoryLoader::new()) {
                WResult::Ok(l) | WResult::OkWithNFEs(l, _) => l,
                WResult::FatalErr(e) => panic!("Failed to load v2 repo: {e}"),
            };
        assert_eq!(loaded_v2.source_format(), Some(SourceFormat::V2));

        let mixed_path = VirtualDirectoryPath::LocalFolder {
            path: "data/registry-test-v2-3-both-version/registry".to_owned(),
        };
        let mixed_repo = RegistryRepo::try_new(None, &mixed_path, &mut vec![]).unwrap();
        let loaded_mixed =
            match load_semconv_repository(mixed_repo, false, &VirtualDirectoryLoader::new()) {
                WResult::Ok(l) | WResult::OkWithNFEs(l, _) => l,
                WResult::FatalErr(e) => panic!("Failed to load mixed repo: {e}"),
            };
        assert_eq!(loaded_mixed.source_format(), Some(SourceFormat::Mixed));

        let resolved_v1 = LoadedSemconvRegistry::Resolved {
            schema: V1Schema {
                file_format: "resolved/1.0.0".to_owned(),
                schema_url: "http://example.com/v1".to_owned(),
                registry_id: "example".to_owned(),
                registry: weaver_resolved_schema::v1::registry::Registry {
                    registry_url: "http://example.com/v1".to_owned(),
                    entity_association_origins: Default::default(),
                    groups: vec![],
                },
                catalog: weaver_resolved_schema::v1::catalog::Catalog::new(
                    vec![],
                    Default::default(),
                ),
                resource: None,
                instrumentation_library: None,
                dependencies: Default::default(),
                versions: None,
                registry_manifest: None,
            },
            direct_dependencies: vec![],
        };
        assert_eq!(resolved_v1.source_format(), Some(SourceFormat::V1));

        let resolved_v2 = LoadedSemconvRegistry::ResolvedV2 {
            schema: V2Schema {
                file_format: "resolved/2.0".to_owned(),
                schema_url: "http://example.com/v2".try_into().unwrap(),
                registry: weaver_resolved_schema::v2::registry::Registry {
                    attributes: vec![],
                    attribute_groups: vec![],
                    metrics: vec![],
                    events: vec![],
                    spans: vec![],
                    entities: vec![],
                },
                attribute_catalog: vec![],
                refinements: weaver_resolved_schema::v2::refinements::Refinements {
                    spans: vec![],
                    metrics: vec![],
                    events: vec![],
                    entities: vec![],
                },
                dependencies: Default::default(),
            },
            direct_dependencies: vec![],
        };
        assert_eq!(resolved_v2.source_format(), Some(SourceFormat::V2));

        let empty_unresolved = LoadedSemconvRegistry::Unresolved {
            repo: v1_repo,
            specs: vec![],
            dependencies: vec![],
        };
        assert_eq!(empty_unresolved.source_format(), None);
    }

    #[test]
    fn test_load_resolved_repository_accepts_newer_minor() {
        let schema = r#"{"file_format":"resolved/2.1","schema_url":"https://example.com/v2","attribute_catalog":[],
            "registry":{"attributes":[],"attribute_groups":[],"spans":[],"metrics":[],"events":[],"entities":[]},
            "refinements":{"spans":[],"metrics":[],"events":[],"entities":[]}}"#;
        let temp_dir = tempfile::tempdir().unwrap();
        let file_path = temp_dir.path().join("schema.json");
        std::fs::write(&file_path, schema).unwrap();
        let path = VirtualDirectoryPath::LocalFolder {
            path: file_path.to_str().unwrap().to_owned(),
        };
        let result = load_resolved_repository(
            &path,
            &VirtualDirectoryLoader::new(),
            vec![],
            Some(weaver_semconv::DEFAULT_MAX_YAML_FILE_BYTES),
        );
        assert!(
            !matches!(result, WResult::FatalErr(_)),
            "resolved/2.1 should load"
        );
    }

    #[test]
    fn test_load_resolved_repository_oob_link_attribute_ref_is_fatal() {
        let span = r#"{"type":"s","kind":"internal","name":{"note":"s"},"brief":"s","stability":"stable",
            "links":[{"ref":"s","attributes":[{"base":999,"requirement_level":"required"}]}]"#;
        for (spans, refinements) in [
            (format!("[{span}}}]"), "[]".to_owned()),
            ("[]".to_owned(), format!(r#"[{{"id":"r",{}}}]"#, &span[1..])),
        ] {
            let schema = format!(
                r#"{{"file_format":"resolved/2.0","schema_url":"https://example.com/v2","attribute_catalog":[],
                "registry":{{"attributes":[],"attribute_groups":[],"spans":{spans},"metrics":[],"events":[],"entities":[]}},
                "refinements":{{"spans":{refinements},"metrics":[],"events":[],"entities":[]}}}}"#
            );
            let temp_dir = tempfile::tempdir().unwrap();
            let file_path = temp_dir.path().join("schema.json");
            std::fs::write(&file_path, schema).unwrap();
            let path = VirtualDirectoryPath::LocalFolder {
                path: file_path.to_str().unwrap().to_owned(),
            };
            let loader = VirtualDirectoryLoader::new();
            match load_resolved_repository(
                &path,
                &loader,
                vec![],
                Some(weaver_semconv::DEFAULT_MAX_YAML_FILE_BYTES),
            ) {
                WResult::FatalErr(Error::InvalidRegistryAttributeRef { attribute_ref, .. }) => {
                    assert_eq!(attribute_ref, 999);
                }
                WResult::FatalErr(e) => panic!("Expected InvalidRegistryAttributeRef, got {e:?}"),
                _ => panic!("Expected FatalErr, got Ok"),
            }
        }
    }

    #[test]
    fn test_load_resolved_repository_oob_attribute_ref_is_fatal() {
        let schema_with_oob_ref = V2Schema {
            file_format: "resolved/2.0".to_owned(),
            schema_url: "https://example.com/v2".try_into().unwrap(),
            registry: weaver_resolved_schema::v2::registry::Registry {
                attributes: vec![weaver_resolved_schema::v2::attribute::AttributeRef(999)],
                attribute_groups: vec![],
                metrics: vec![],
                events: vec![],
                spans: vec![],
                entities: vec![],
            },
            attribute_catalog: vec![],
            refinements: weaver_resolved_schema::v2::refinements::Refinements {
                spans: vec![],
                metrics: vec![],
                events: vec![],
                entities: vec![],
            },
            dependencies: Default::default(),
        };

        let temp_dir = tempfile::tempdir().unwrap();
        let file_path = temp_dir.path().join("schema.json");
        std::fs::write(
            &file_path,
            serde_json::to_string(&schema_with_oob_ref).unwrap(),
        )
        .unwrap();

        let path = VirtualDirectoryPath::LocalFolder {
            path: file_path.to_str().unwrap().to_owned(),
        };
        let loader = VirtualDirectoryLoader::new();

        match load_resolved_repository(
            &path,
            &loader,
            vec![],
            Some(weaver_semconv::DEFAULT_MAX_YAML_FILE_BYTES),
        ) {
            WResult::FatalErr(Error::InvalidRegistryAttributeRef {
                registry_name,
                attribute_ref,
            }) => {
                assert_eq!(attribute_ref, 999);
                assert_eq!(registry_name, "example.com");
            }
            WResult::FatalErr(e) => panic!("Expected InvalidRegistryAttributeRef, got {e:?}"),
            _ => panic!("Expected FatalErr, got Ok"),
        }

        let dep = crate::v2::dependency::v2_dep::V2Dependency::new(Arc::new(schema_with_oob_ref));
        assert!(dep.lookup_attribute("nonexistent").unwrap().is_none());
        assert!(dep
            .lookup_signal(crate::v2::signals::SignalKind::Metric, "nonexistent")
            .is_none());
        assert!(dep.importable_spans().is_empty());
        assert!(dep.importable_metrics().is_empty());
        assert!(dep.importable_events().is_empty());
        assert!(dep.importable_entities().is_empty());
        assert!(dep.importable_attribute_groups().is_empty());
    }

    /// Returns the error reported when loading the unreadable registry at `path`.
    fn load_error(path: &str) -> Error {
        let registry_path = VirtualDirectoryPath::LocalFolder {
            path: path.to_owned(),
        };
        let registry_repo = RegistryRepo::try_new(None, &registry_path, &mut vec![])
            .expect("a registry repo does not need its local path to exist");
        let result = load_semconv_repository(registry_repo, false, &VirtualDirectoryLoader::new());
        let WResult::FatalErr(error) = result else {
            panic!("an unreadable local registry must fail to load");
        };
        error
    }

    /// Returns the `path_or_url` and `error` reported when loading the registry at `path`.
    fn not_found_error(path: &str) -> (String, String) {
        let Error::FailToResolveDefinition(weaver_semconv::Error::RegistryNotFound {
            path_or_url,
            error,
        }) = load_error(path)
        else {
            panic!("a missing local registry must be reported as not found");
        };
        (path_or_url, error)
    }

    /// Joins `relative`, written with `/`, to the working directory one segment at a time,
    /// so the separators match the platform's.
    fn in_working_dir(relative: &str) -> String {
        relative
            .split('/')
            .fold(current_dir().unwrap(), |dir, segment| dir.join(segment))
            .display()
            .to_string()
    }

    #[test]
    fn test_missing_relative_path_names_resolved_path() {
        let resolved = in_working_dir("does/not/exist");
        for path in ["./does/not/exist", "does/not/exist"] {
            let (path_or_url, error) = not_found_error(path);
            assert_eq!(path_or_url, path);
            assert!(
                error.ends_with(&format!(
                    ". The relative path was expanded to `{resolved}`."
                )),
                "{error}"
            );
        }
    }

    #[test]
    fn test_missing_dependency_path_names_resolved_path() {
        // `main` exists; the `registry_path` of its dependency does not.
        let (path_or_url, error) = not_found_error("data/dependency-not-found/main");
        assert_eq!(path_or_url, "data/dependency-not-found/non-existent");
        let resolved = in_working_dir(&path_or_url);
        assert!(error.contains(&resolved), "{error}");
    }

    #[test]
    fn test_missing_absolute_path_names_no_working_directory() {
        // Absolute and missing on every platform.
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing").display().to_string();
        let (path_or_url, error) = not_found_error(&missing);
        assert_eq!(path_or_url, missing);
        assert!(!error.contains("relative path"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn test_path_through_a_file_is_not_reported_as_not_found() {
        // A path that runs through a regular file fails with ENOTDIR, not ENOENT.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        let error = load_error(&file.join("registry").display().to_string());
        assert!(
            matches!(
                error,
                Error::FailToResolveDefinition(weaver_semconv::Error::SemConvSpecError { .. })
            ),
            "{error}"
        );
    }

    #[test]
    fn test_resolved_repository_warns_on_removed_signal_requirement_level() {
        let loader = VirtualDirectoryLoader::new();
        let path = VirtualDirectoryPath::LocalFolder {
            path: "data/inherited-ref-test/middle_published/resolved.yaml".to_owned(),
        };
        let WResult::OkWithNFEs(LoadedSemconvRegistry::ResolvedV2 { schema, .. }, warnings) =
            load_resolved_repository(&path, &loader, vec![], None)
        else {
            panic!("Expected the schema to load with warnings");
        };
        assert_eq!(schema.registry.metrics.len(), 1);
        assert_eq!(schema.registry.metrics[0].unit, "1");
        let ignored: Vec<_> = warnings
            .iter()
            .map(|w| match w {
                Error::FailToResolveDefinition(
                    weaver_semconv::Error::RemovedSignalRequirementLevelWarning {
                        signal_type,
                        signal_name,
                        ..
                    },
                ) => format!("{signal_type}:{signal_name}"),
                other => panic!("Unexpected warning: {other:?}"),
            })
            .collect();
        assert_eq!(ignored, ["metric:middle.metric", "metric:middle.metric"]);
    }

    #[test]
    fn test_resolved_repository_and_dependency_manifest_enforce_max_yaml_file_size() {
        let temp_dir = tempfile::tempdir().unwrap();

        // 1. Direct `load_resolved_repository` (`from_vdir`) rejects oversized schema under tight limit and allows `None`.
        let valid_schema = V2Schema {
            file_format: "resolved/2.0".to_owned(),
            schema_url: "https://example.com/published/1.0.0".try_into().unwrap(),
            registry: weaver_resolved_schema::v2::registry::Registry {
                attributes: vec![],
                attribute_groups: vec![],
                metrics: vec![],
                events: vec![],
                spans: vec![],
                entities: vec![],
            },
            attribute_catalog: vec![],
            refinements: weaver_resolved_schema::v2::refinements::Refinements {
                spans: vec![],
                metrics: vec![],
                events: vec![],
                entities: vec![],
            },
            dependencies: Default::default(),
        };
        let resolved_dir = temp_dir.path().join("published");
        std::fs::create_dir_all(&resolved_dir).unwrap();
        let resolved_file = resolved_dir.join("resolved.yaml");
        std::fs::write(
            &resolved_file,
            serde_json::to_string(&valid_schema).unwrap(),
        )
        .unwrap();
        std::fs::write(
            resolved_dir.join("manifest.yaml"),
            format!(
                "file_format: manifest/2.0\nschema_url: https://example.com/published/1.0.0\nresolved_registry_uri: {}\n",
                resolved_file.display()
            ),
        )
        .unwrap();

        let loader = VirtualDirectoryLoader::new();
        let resolved_vdir = VirtualDirectoryPath::LocalFolder {
            path: resolved_file.display().to_string(),
        };
        match load_resolved_repository(&resolved_vdir, &loader, vec![], Some(16)) {
            WResult::FatalErr(Error::FailToResolveDefinition(
                weaver_semconv::Error::DeserializationError { ref error, .. },
            )) => {
                assert!(error.contains("--max-yaml-file-size"), "error: {error}");
                assert!(
                    error.contains("[registry].max_yaml_file_size"),
                    "error: {error}"
                );
            }
            WResult::FatalErr(e) => panic!("Expected FatalErr(DeserializationError), got {e:?}"),
            _ => panic!("Expected FatalErr(DeserializationError), got Ok"),
        }
        assert!(matches!(
            load_resolved_repository(&resolved_vdir, &loader, vec![], None),
            WResult::Ok(LoadedSemconvRegistry::ResolvedV2 { .. })
        ));

        // 2. Through `load_semconv_repository_with_cache`: a publication manifest pointing to `resolved.yaml`
        //    succeeds when `max_yaml_file_size` covers the manifest vs schema, rejects `resolved.yaml`
        //    under manifest-sized bound, and succeeds under `None`.
        let root_dir = temp_dir.path().join("root");
        std::fs::create_dir_all(&root_dir).unwrap();
        std::fs::write(
            root_dir.join("manifest.yaml"),
            format!(
                "file_format: definition_manifest/2.0\nschema_url: https://example.com/root/1.0.0\ndependencies:\n  - schema_url: https://example.com/published/1.0.0\n    registry_path: {}\n",
                resolved_dir.display()
            ),
        )
        .unwrap();
        let root_vdir = VirtualDirectoryPath::LocalFolder {
            path: root_dir.display().to_string(),
        };
        let root_repo = RegistryRepo::try_new_with_loader_and_limit(
            None,
            &root_vdir,
            &mut vec![],
            &loader,
            None,
        )
        .unwrap();

        // Tight 32-byte limit rejects dependency manifest before even reading `resolved.yaml`.
        let Err(dep_manifest_err) = load_semconv_repository_with_cache(
            None,
            root_repo.clone(),
            false,
            &loader,
            &BTreeMap::new(),
            Some(32),
            Some(DEFAULT_MAX_DEPENDENCY_WARNINGS),
        )
        .into_result_failing_non_fatal() else {
            panic!("tight limit should reject dependency manifest");
        };
        assert!(
            dep_manifest_err
                .to_string()
                .contains("--max-yaml-file-size"),
            "error: {dep_manifest_err}"
        );

        // Exact manifest byte size allows dependency manifest (~140B) but rejects `resolved.yaml` (>220B).
        let dep_manifest_len = std::fs::metadata(resolved_dir.join("manifest.yaml"))
            .unwrap()
            .len();
        assert!(dep_manifest_len < std::fs::metadata(&resolved_file).unwrap().len());
        let Err(dep_resolved_err) = load_semconv_repository_with_cache(
            None,
            root_repo.clone(),
            false,
            &loader,
            &BTreeMap::new(),
            Some(dep_manifest_len),
            Some(DEFAULT_MAX_DEPENDENCY_WARNINGS),
        )
        .into_result_failing_non_fatal() else {
            panic!("manifest-sized limit should still reject larger published resolved.yaml");
        };
        assert!(
            dep_resolved_err
                .to_string()
                .contains("--max-yaml-file-size"),
            "error: {dep_resolved_err}"
        );

        // Unlimited (`None`) loads both dependency manifest and `resolved.yaml` cleanly.
        assert!(load_semconv_repository_with_cache(
            None,
            root_repo,
            false,
            &loader,
            &BTreeMap::new(),
            None,
            Some(DEFAULT_MAX_DEPENDENCY_WARNINGS),
        )
        .into_result_failing_non_fatal()
        .is_ok());
    }

    fn write_test_registry(
        root: &std::path::Path,
        name: &str,
        deps: &[(&str, &std::path::Path)],
    ) -> std::path::PathBuf {
        let reg_dir = root.join(name);
        std::fs::create_dir_all(&reg_dir).expect("create reg dir");
        let mut manifest = format!(
            "file_format: \"definition_manifest/2.0\"\nschema_url: \"https://example.com/{name}/1.0.0\"\n"
        );
        if !deps.is_empty() {
            manifest.push_str("dependencies:\n");
            for (dep_name, dep_path) in deps {
                manifest.push_str(&format!(
                    "  - schema_url: \"https://example.com/{dep_name}/1.0.0\"\n    registry_path: '{}'\n",
                    dep_path.display()
                ));
            }
        }
        std::fs::write(reg_dir.join("manifest.yaml"), manifest).expect("write manifest");
        std::fs::write(
            reg_dir.join("model.yaml"),
            format!(
                "file_format: \"definition/2\"\nattributes:\n  - key: {name}.attr\n    type: string\n    brief: {name}\n    stability: stable\n"
            ),
        )
        .expect("write model");
        reg_dir
    }

    #[test]
    fn test_newer_definition_minor_emits_warning_per_ignored_item() {
        let tmp = tempfile::tempdir().expect("create tempdir");
        // The loader skips dot-prefixed directories, which includes the temp dir itself.
        let dir = tmp.path().join("registry");
        std::fs::create_dir_all(&dir).expect("create registry dir");
        let future_attr = |key: &str| {
            format!("file_format: definition/2.1\nattributes:\n  - key: {key}\n    type: string\n    brief: b\n    stability: stable\n    future: x\n")
        };
        std::fs::write(
            dir.as_path().join("manifest.yaml"),
            "file_format: definition_manifest/2.1\nschema_url: https://example.com/r/1.0.0\nfuture: x\n",
        )
        .expect("write manifest");
        std::fs::write(dir.as_path().join("a.yaml"), future_attr("a")).expect("write a");
        std::fs::write(dir.as_path().join("b.yaml"), future_attr("b")).expect("write b");

        let mut manifest_nfes = vec![];
        let repo = RegistryRepo::try_new(
            None,
            &VirtualDirectoryPath::LocalFolder {
                path: dir.as_path().to_string_lossy().into_owned(),
            },
            &mut manifest_nfes,
        )
        .expect("create repo");
        assert!(matches!(
            manifest_nfes.as_slice(),
            [weaver_semconv::Error::IgnoredNewerFormatContent {
                file_format,
                detail,
                ..
            }] if file_format == "definition_manifest/2.1" && detail == "future"
        ));
        let (_, nfes) = load_definition_repository(repo, false, vec![], None)
            .into_result_with_non_fatal()
            .expect("registry loads");
        let formats: Vec<&str> = nfes
            .iter()
            .map(|e| match e {
                Error::FailToResolveDefinition(
                    weaver_semconv::Error::IgnoredNewerFormatContent { file_format, .. },
                ) => file_format.as_str(),
                other => panic!("unexpected warning: {other:?}"),
            })
            .collect();
        assert_eq!(formats, vec!["definition/2.1", "definition/2.1"]);
    }

    #[test]
    fn test_diamond_dag_is_memoized_during_loading() {
        let dir = tempfile::tempdir().expect("create tempdir");
        // Build a 3-way diamond DAG of depth 8 (23 nodes, 3^7 = 2,187 paths).
        let leaf = write_test_registry(dir.path(), "leaf", &[]);
        let mut prev_layer = vec![("leaf".to_owned(), leaf)];
        for level in (1..=7).rev() {
            let mut layer = Vec::with_capacity(3);
            let deps_ref: Vec<(&str, &std::path::Path)> = prev_layer
                .iter()
                .map(|(n, p)| (n.as_str(), p.as_path()))
                .collect();
            for branch in 0..3 {
                let name = format!("l{level}_b{branch}");
                let path = write_test_registry(dir.path(), &name, &deps_ref);
                layer.push((name, path));
            }
            prev_layer = layer;
        }
        let root_deps: Vec<(&str, &std::path::Path)> = prev_layer
            .iter()
            .map(|(n, p)| (n.as_str(), p.as_path()))
            .collect();
        let root_path = write_test_registry(dir.path(), "root", &root_deps);

        let repo = RegistryRepo::try_new(
            None,
            &VirtualDirectoryPath::LocalFolder {
                path: root_path.to_string_lossy().into_owned(),
            },
            &mut vec![],
        )
        .expect("create root repo");

        let mut loaded_cache = HashMap::new();
        let mut chosen_versions = HashMap::new();
        let mut dependency_chain = Vec::new();
        let (loaded, nfes) = load_semconv_repository_recursive(
            None,
            repo,
            false,
            MAX_DEPENDENCY_DEPTH,
            &mut loaded_cache,
            &mut chosen_versions,
            &mut dependency_chain,
            &VirtualDirectoryLoader::new(),
            &BTreeMap::new(),
            Some(weaver_semconv::DEFAULT_MAX_YAML_FILE_BYTES),
            Some(DEFAULT_MAX_DEPENDENCY_WARNINGS),
        )
        .into_result_with_non_fatal()
        .expect("diamond DAG within MAX_DEPENDENCY_DEPTH must load");
        assert_eq!(loaded.dependency_depth(), 9);
        assert_eq!(loaded_cache.len(), 23);
        assert!(nfes.len() <= DEFAULT_MAX_DEPENDENCY_WARNINGS);

        // Verify shared fan-out paths reuse the exact same `Arc` allocations (`Arc::ptr_eq`)
        // without deep-cloning subtrees.
        let LoadedSemconvRegistry::Unresolved {
            dependencies: root_deps,
            ..
        } = loaded.as_ref()
        else {
            panic!("expected unresolved root");
        };
        assert_eq!(root_deps.len(), 3);
        let LoadedSemconvRegistry::Unresolved {
            dependencies: b0_deps,
            ..
        } = root_deps[0].as_ref()
        else {
            panic!("expected unresolved branch 0");
        };
        for branch in &root_deps[1..] {
            let LoadedSemconvRegistry::Unresolved {
                dependencies: branch_deps,
                ..
            } = branch.as_ref()
            else {
                panic!("expected unresolved branch");
            };
            assert_eq!(branch_deps.len(), 3);
            for (a, b) in b0_deps.iter().zip(branch_deps.iter()) {
                assert!(
                    Arc::ptr_eq(a, b),
                    "shared diamond dependency should reuse the same Arc subtree"
                );
            }
        }

        // Count unique Arc pointers reachable from root; must match the 23 distinct DAG nodes.
        let mut unique_nodes = std::collections::HashSet::new();
        let mut stack: Vec<*const LoadedSemconvRegistry> = vec![Arc::as_ptr(&loaded)];
        let mut stack_refs: Vec<&LoadedSemconvRegistry> = vec![loaded.as_ref()];
        while let Some(node) = stack_refs.pop() {
            let ptr = stack.pop().unwrap();
            if !unique_nodes.insert(ptr) {
                continue;
            }
            if let LoadedSemconvRegistry::Unresolved { dependencies, .. } = node {
                for dep in dependencies {
                    stack.push(Arc::as_ptr(dep));
                    stack_refs.push(dep.as_ref());
                }
            }
        }
        assert_eq!(unique_nodes.len(), 23);
    }

    #[test]
    fn test_memoized_subgraph_still_enforces_max_dependency_depth() {
        let dir = tempfile::tempdir().expect("create tempdir");
        // Shared chain of depth 6: s5 -> s4 -> s3 -> s2 -> s1 -> s0.
        let mut prev_name = "s0".to_owned();
        let mut prev_path = write_test_registry(dir.path(), &prev_name, &[]);
        for i in 1..=5 {
            let name = format!("s{i}");
            let path = write_test_registry(dir.path(), &name, &[(&prev_name, &prev_path)]);
            prev_name = name;
            prev_path = path;
        }
        let shared_name = prev_name;
        let shared_path = prev_path;

        // Branch 1 reaches shared directly (depth 1 + 1 + 6 = 8 <= 10, succeeds and caches s5).
        let short_path = write_test_registry(
            dir.path(),
            "short",
            &[(shared_name.as_str(), shared_path.as_path())],
        );

        // Branch 2 reaches shared after 4 extra hops (depth 1 + 4 + 6 = 11 > 10, must fail).
        let mut deep_name = shared_name;
        let mut deep_path = shared_path;
        for i in 1..=4 {
            let name = format!("d{i}");
            let path = write_test_registry(dir.path(), &name, &[(&deep_name, &deep_path)]);
            deep_name = name;
            deep_path = path;
        }

        let root_path = write_test_registry(
            dir.path(),
            "root",
            &[
                ("short", short_path.as_path()),
                (deep_name.as_str(), deep_path.as_path()),
            ],
        );

        let repo = RegistryRepo::try_new(
            None,
            &VirtualDirectoryPath::LocalFolder {
                path: root_path.to_string_lossy().into_owned(),
            },
            &mut vec![],
        )
        .expect("create root repo");

        let res = load_semconv_repository(repo, false, &VirtualDirectoryLoader::new());
        assert!(
            matches!(res, WResult::FatalErr(Error::MaximumDependencyDepth { .. })),
            "expected MaximumDependencyDepth on deep diamond branch"
        );
    }

    #[test]
    fn test_dependency_warning_limit_default_custom_and_unlimited() {
        let dir = tempfile::tempdir().expect("create tempdir");
        let mut dep_paths = Vec::new();
        for i in 0..3 {
            let name = format!("warn_dep_{i}");
            let reg_dir = dir.path().join(&name);
            std::fs::create_dir_all(&reg_dir).expect("create dep dir");
            std::fs::write(
                reg_dir.join("manifest.yaml"),
                format!(
                    "file_format: \"definition_manifest/2.0\"\nschema_url: \"https://example.com/{name}/1.0.0\"\n"
                ),
            )
            .expect("write manifest");
            // Each dependency sets `requirement_level` on an entity and on its identity attribute,
            // producing two warnings.
            std::fs::write(
                reg_dir.join("model.yaml"),
                format!(
                    "file_format: \"definition/2\"\nattributes:\n  - key: {name}.id\n    type: string\n    brief: id\n    stability: stable\nentities:\n  - type: {name}.entity\n    brief: entity\n    stability: stable\n    requirement_level: required\n    identity:\n      - ref: {name}.id\n        requirement_level: required\n"
                ),
            )
            .expect("write model");
            dep_paths.push((name, reg_dir));
        }
        let dep_refs: Vec<(&str, &std::path::Path)> = dep_paths
            .iter()
            .map(|(n, p)| (n.as_str(), p.as_path()))
            .collect();
        let root_path = write_test_registry(dir.path(), "root", &dep_refs);
        // Root's own warning must survive the dependency warning cap.
        std::fs::write(
            root_path.join("root_warning.yaml"),
            "file_format: \"definition/2\"\nentities:\n  - type: root.entity\n    brief: entity\n    stability: stable\n    requirement_level: required\n    identity:\n      - ref: root.attr\n",
        )
        .expect("write root warning model");

        let load_with_limit = |limit: Option<usize>| {
            let repo = RegistryRepo::try_new(
                None,
                &VirtualDirectoryPath::LocalFolder {
                    path: root_path.to_string_lossy().into_owned(),
                },
                &mut vec![],
            )
            .expect("create root repo");
            let mut loaded_cache = HashMap::new();
            let mut chosen_versions = HashMap::new();
            let mut dependency_chain = Vec::new();
            load_semconv_repository_recursive(
                None,
                repo,
                false,
                MAX_DEPENDENCY_DEPTH,
                &mut loaded_cache,
                &mut chosen_versions,
                &mut dependency_chain,
                &VirtualDirectoryLoader::new(),
                &BTreeMap::new(),
                Some(weaver_semconv::DEFAULT_MAX_YAML_FILE_BYTES),
                limit,
            )
            .into_result_with_non_fatal()
            .expect("root with warnings should succeed")
            .1
        };

        // Unlimited (`None`) keeps every warning from root and all 3 dependencies.
        let unlimited_warnings = load_with_limit(None);
        let unlimited_dep_warnings = unlimited_warnings
            .iter()
            .filter(|e| e.to_string().contains("warn_dep_"))
            .count();
        assert!(
            unlimited_dep_warnings >= 6,
            "expected at least 6 dependency warnings without limit, got {unlimited_dep_warnings}"
        );

        // Default (`Some(DEFAULT_MAX_DEPENDENCY_WARNINGS)`) keeps all warnings since < 10_000.
        let default_warnings = load_with_limit(Some(DEFAULT_MAX_DEPENDENCY_WARNINGS));
        assert_eq!(default_warnings.len(), unlimited_warnings.len());

        // Custom bound (`Some(2)`) truncates propagated dependency warnings to 2 while keeping root's own warning.
        let custom_warnings = load_with_limit(Some(2));
        let custom_dep_warnings = custom_warnings
            .iter()
            .filter(|e| e.to_string().contains("warn_dep_"))
            .count();
        assert_eq!(
            custom_dep_warnings, 2,
            "expected 2 dep warnings, got: {custom_warnings:?}"
        );
        assert_eq!(custom_warnings.len(), 3);
    }
}
