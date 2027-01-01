// SPDX-License-Identifier: Apache-2.0

//! Provides a mechanism to represent and access content from various sources as a unified
//! "virtual directory".
//!
//! This module handles resolving paths that can point to:
//! - A local filesystem directory.
//! - A local archive file (`.tar.gz` or `.zip`).
//! - A remote archive file (`.tar.gz` or `.zip`) accessible via HTTP(S).
//! - A remote individual file accessible via HTTP(S) (e.g. a published registry manifest).
//! - A Git repository accessible via HTTP(S).
//!
//! It handles the fetching, extraction, and temporary storage management transparently.
//!
//! # HTTP Authentication
//!
//! Remote downloads support per-URL Bearer-token authentication via an
//! [`HttpAuthResolver`] built from `[[auth]]` entries in `.weaver.toml` and
//! passed to [`VirtualDirectoryLoader::with_auth`].
//! A matching rule adds `Authorization: Bearer <token>` and `User-Agent: weaver` headers.
//!
//! GitHub browser-style release-asset URLs
//! (`https://github.com/{owner}/{repo}/releases/download/{tag}/{file}`) are
//! transparently resolved to their API asset URLs, since the browser URLs do
//! not accept Bearer auth. Release metadata is cached per release so multiple
//! assets from one release cost a single API call.
//!
//! # String Format
//!
//! The format allows specifying the source, an optional Git refspec, and an optional sub-folder:
//! `source[@refspec][\[sub_folder]]`
//!
//! - `source`: Can be a local path (`/path/to/dir`, `./archive.zip`) or a URL (`https://...`).
//! - `@refspec`: (Optional) For Git repositories, specifies a tag, branch, or commit hash.
//! - `[sub_folder]`: (Optional) Specifies a directory *within* the source (archive or Git repo)
//!   that should become the root of the virtual directory.
//!
//! # Examples
//!
//! - Local folder: `/path/to/my/files`
//! - Local archive: `data.tar.gz`
//! - Local archive with sub-folder: `data.zip[specific_dir]`
//! - Git repo (default branch): `https://github.com/user/repo.git`
//! - Git repo (tag `v1.0`, sub-folder `schemas`): `https://github.com/user/repo.git@v1.0[schemas]`
//! - Git repo without `.git` suffix (inferred from `@refspec` or `[sub_folder]`):
//!   `https://github.com/user/repo@v1.0[schemas]`
//! - Remote archive: `https://example.com/archive.tar.gz`
//! - Remote archive with sub-folder: `https://example.com/archive.zip[data/files]`
//! - Remote file: `https://example.com/registry/manifest.yaml`
//! - GitHub release asset: `https://github.com/org/repo/releases/download/v1.0.0/manifest.yaml`
//!
//! # Disambiguating HTTP(S) URLs
//!
//! An HTTP(S) `source` is classified as follows (in order):
//! 1. `.zip` or `.tar.gz` suffix → remote archive (may carry a `[sub_folder]`).
//! 2. `.git` suffix, or presence of `@refspec` or `[sub_folder]` → Git repo. Once
//!    archives are ruled out, a `@refspec` or `[sub_folder]` is a reliable signal
//!    of a Git repo, so the `.git` suffix is not required.
//! 3. Otherwise → remote file.

use crate::http_auth::HttpAuthResolver;
use crate::vdir::VirtualDirectoryPath::{
    GitRepo, LocalArchive, LocalFolder, RemoteArchive, RemoteFile,
};
use crate::Error;
#[cfg(feature = "remote")]
use crate::Error::{GitError, RemoteFileDownloadFailed};
#[cfg(feature = "archives")]
use crate::Error::{InvalidRegistryArchive, UnsupportedRegistryArchive};
#[cfg(feature = "remote")]
use gix::clone::PrepareFetch;
#[cfg(feature = "remote")]
use gix::create::Kind;
#[cfg(feature = "remote")]
use gix::remote::fetch::Shallow;
#[cfg(feature = "remote")]
use gix::{create, open, progress};
use once_cell::sync::Lazy;
use regex::Regex;
use schemars::{json_schema, JsonSchema, Schema, SchemaGenerator};
use serde::{de, Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;
#[cfg(feature = "remote")]
use std::collections::HashMap;
use std::fmt::Display;
#[cfg(any(feature = "remote", feature = "archives"))]
use std::fs::{create_dir_all, File};
#[cfg(any(feature = "remote", feature = "archives"))]
use std::io;
#[cfg(feature = "remote")]
use std::num::NonZeroU32;
use std::path::{absolute, Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
#[cfg(feature = "remote")]
use std::sync::Mutex;
use tempfile::TempDir;
#[cfg(feature = "remote")]
use ureq::config::{Config, RedirectAuthHeaders};
#[cfg(feature = "remote")]
use ureq::tls::{RootCerts, TlsConfig};
#[cfg(feature = "remote")]
use ureq::Agent;
#[cfg(feature = "remote")]
use url::Url;

/// When true, git clone operations use `open::Options::default()` which reads
/// global/system git config and enables credential helpers for private repos.
/// When false (default), uses `open::Options::isolated()` for hermetic clones.
static ALLOW_GIT_CREDENTIALS: AtomicBool = AtomicBool::new(false);

/// Enable git credential helper support for clone operations.
/// When enabled, git operations will read global/system git config,
/// allowing credential helpers (e.g., osxkeychain, git-credential-manager)
/// to authenticate with private repositories.
pub fn enable_git_credentials() {
    ALLOW_GIT_CREDENTIALS.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Returns true if git credential helper support is enabled.
#[must_use]
pub fn is_git_credentials_enabled() -> bool {
    ALLOW_GIT_CREDENTIALS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Returns `cause` for a missing local `path`, followed, when `path` is relative, by the
/// absolute path it was expanded to.
#[must_use]
pub fn explain_missing_path(path: &Path, cause: impl Display) -> String {
    // `absolute` also resolves a Windows drive-relative path such as `C:dir`.
    match absolute(path) {
        Ok(resolved) if path.is_relative() => {
            let resolved = resolved.display();
            format!("{cause}. The relative path was expanded to `{resolved}`.")
        }
        _ => cause.to_string(),
    }
}

/// Default maximum size in bytes for HTTP downloads and total uncompressed archive extraction (512 MiB).
pub const DEFAULT_MAX_VDIR_SIZE_BYTES: u64 = 512 * 1024 * 1024;

/// Default maximum number of entries allowed when extracting a `.tar.gz` or `.zip` archive.
pub const DEFAULT_MAX_ARCHIVE_FILES: usize = 50_000;

#[cfg(any(feature = "remote", feature = "archives"))]
const SIZE_LIMIT_HINT: &str =
    "Increase it with `--vdir-max-size <SIZE>` or `[vdir].max_size` in `.weaver.toml` (use `unlimited` or `0` to disable)";

#[cfg(feature = "archives")]
const ARCHIVE_FILES_LIMIT_HINT: &str =
    "Increase it with `--vdir-max-archive-files <COUNT>` or `[vdir].max_archive_files` in `.weaver.toml` (use `unlimited` or `0` to disable)";

/// Configurable byte-size limit for HTTP downloads and archive extraction.
///
/// `None` disables the limit (unlimited). Accepts integer bytes, size strings
/// with units (`B`, `K`/`KiB`, `KB`, `M`/`MiB`, `MB`, `G`/`GiB`, `GB`, `T`/`TiB`, `TB`),
/// or `"unlimited"` / `"none"` / `0` to disable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteSizeLimit(pub Option<u64>);

impl ByteSizeLimit {
    /// Returns the limit in bytes, or `None` when unlimited.
    #[must_use]
    pub const fn as_bytes(self) -> Option<u64> {
        self.0
    }
}

impl Default for ByteSizeLimit {
    fn default() -> Self {
        Self(Some(DEFAULT_MAX_VDIR_SIZE_BYTES))
    }
}

impl Display for ByteSizeLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            Some(bytes) => write!(f, "{bytes}"),
            None => f.write_str("unlimited"),
        }
    }
}

impl FromStr for ByteSizeLimit {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        if trimmed.eq_ignore_ascii_case("unlimited") || trimmed.eq_ignore_ascii_case("none") {
            return Ok(Self(None));
        }

        let split_idx = trimmed
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(trimmed.len());
        let (num_part, unit_part) = trimmed.split_at(split_idx);
        if num_part.is_empty() {
            return Err(format!(
                "invalid size limit '{s}': expected a non-negative integer, byte size (e.g. '512MiB', '1GiB'), or 'unlimited'"
            ));
        }
        let value: u64 = num_part
            .parse()
            .map_err(|e| format!("invalid size limit '{s}': {e}"))?;

        let unit = unit_part.trim().to_ascii_lowercase();
        let multiplier: u64 = match unit.as_str() {
            "" | "b" => 1,
            "k" | "kib" => 1024,
            "kb" => 1000,
            "m" | "mib" => 1024 * 1024,
            "mb" => 1000 * 1000,
            "g" | "gib" => 1024 * 1024 * 1024,
            "gb" => 1000 * 1000 * 1000,
            "t" | "tib" => 1024 * 1024 * 1024 * 1024,
            "tb" => 1000 * 1000 * 1000 * 1000,
            _ => {
                return Err(format!(
                    "invalid size unit '{unit_part}' in '{s}': expected B, KB, KiB, MB, MiB, GB, GiB, TB, or TiB"
                ));
            }
        };

        let bytes = value
            .checked_mul(multiplier)
            .ok_or_else(|| format!("size limit '{s}' overflows u64"))?;
        if bytes == 0 {
            Ok(Self(None))
        } else {
            Ok(Self(Some(bytes)))
        }
    }
}

impl Serialize for ByteSizeLimit {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Some(bytes) => serializer.serialize_u64(bytes),
            None => serializer.serialize_str("unlimited"),
        }
    }
}

impl<'de> Deserialize<'de> for ByteSizeLimit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct LimitVisitor;

        impl de::Visitor<'_> for LimitVisitor {
            type Value = ByteSizeLimit;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(
                    "a non-negative integer, a byte-size string (e.g. '512MiB'), or 'unlimited'",
                )
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(ByteSizeLimit(if v == 0 { None } else { Some(v) }))
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                if v < 0 {
                    return Err(E::custom("size limit cannot be negative"));
                }
                self.visit_u64(v as u64)
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                v.parse().map_err(E::custom)
            }
        }

        deserializer.deserialize_any(LimitVisitor)
    }
}

impl JsonSchema for ByteSizeLimit {
    fn schema_name() -> Cow<'static, str> {
        "ByteSizeLimit".into()
    }

    fn schema_id() -> Cow<'static, str> {
        concat!(module_path!(), "::ByteSizeLimit").into()
    }

    fn json_schema(_gen: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "oneOf": [
                { "type": "integer", "minimum": 0 },
                { "type": "string" }
            ]
        })
    }
}

/// Configurable entry-count limit for `.tar.gz` and `.zip` archive extraction.
///
/// `None` disables the limit (unlimited). Accepts non-negative integers or
/// `"unlimited"` / `"none"` / `0` to disable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArchiveFileLimit(pub Option<usize>);

impl ArchiveFileLimit {
    /// Returns the limit in entry count, or `None` when unlimited.
    #[must_use]
    pub const fn as_count(self) -> Option<usize> {
        self.0
    }
}

impl Default for ArchiveFileLimit {
    fn default() -> Self {
        Self(Some(DEFAULT_MAX_ARCHIVE_FILES))
    }
}

impl Display for ArchiveFileLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            Some(count) => write!(f, "{count}"),
            None => f.write_str("unlimited"),
        }
    }
}

impl FromStr for ArchiveFileLimit {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        if trimmed.eq_ignore_ascii_case("unlimited") || trimmed.eq_ignore_ascii_case("none") {
            return Ok(Self(None));
        }
        let count: usize = trimmed.parse().map_err(|_| {
            format!(
                "invalid archive file count limit '{s}': expected a non-negative integer or 'unlimited'"
            )
        })?;
        if count == 0 {
            Ok(Self(None))
        } else {
            Ok(Self(Some(count)))
        }
    }
}

impl Serialize for ArchiveFileLimit {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Some(count) => match u64::try_from(count) {
                Ok(v) => serializer.serialize_u64(v),
                Err(_) => serializer.serialize_str(&count.to_string()),
            },
            None => serializer.serialize_str("unlimited"),
        }
    }
}

impl<'de> Deserialize<'de> for ArchiveFileLimit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct CountVisitor;

        impl de::Visitor<'_> for CountVisitor {
            type Value = ArchiveFileLimit;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a non-negative integer or 'unlimited'")
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                if v == 0 {
                    return Ok(ArchiveFileLimit(None));
                }
                let count = usize::try_from(v)
                    .map_err(|_| E::custom("archive file count limit exceeds usize::MAX"))?;
                Ok(ArchiveFileLimit(Some(count)))
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                if v < 0 {
                    return Err(E::custom("archive file count limit cannot be negative"));
                }
                self.visit_u64(v as u64)
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                v.parse().map_err(E::custom)
            }
        }

        deserializer.deserialize_any(CountVisitor)
    }
}

impl JsonSchema for ArchiveFileLimit {
    fn schema_name() -> Cow<'static, str> {
        "ArchiveFileLimit".into()
    }

    fn schema_id() -> Cow<'static, str> {
        concat!(module_path!(), "::ArchiveFileLimit").into()
    }

    fn json_schema(_gen: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "oneOf": [
                { "type": "integer", "minimum": 0 },
                { "type": "string" }
            ]
        })
    }
}

/// Resource limits enforced when downloading remote files or extracting archives via [`VirtualDirectory`].
///
/// A `None` limit disables that bound (unlimited).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VdirLimits {
    /// Maximum size in bytes for HTTP downloads and total uncompressed archive extraction.
    pub max_size_bytes: Option<u64>,
    /// Maximum number of entries allowed when extracting `.tar.gz` or `.zip` archives.
    pub max_archive_files: Option<usize>,
}

impl Default for VdirLimits {
    fn default() -> Self {
        Self {
            max_size_bytes: Some(DEFAULT_MAX_VDIR_SIZE_BYTES),
            max_archive_files: Some(DEFAULT_MAX_ARCHIVE_FILES),
        }
    }
}

/// Loader for resolving [`VirtualDirectoryPath`] values with explicit HTTP
/// authentication and resource limits.
#[derive(Debug, Default, Clone)]
pub struct VirtualDirectoryLoader {
    auth: HttpAuthResolver,
    limits: VdirLimits,
}

impl VirtualDirectoryLoader {
    /// Create a loader with empty HTTP credentials and default [`VdirLimits`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Configure the [`HttpAuthResolver`] used for remote HTTP fetches.
    #[must_use]
    pub fn with_auth(mut self, auth: HttpAuthResolver) -> Self {
        self.auth = auth;
        self
    }

    /// Configure the [`VdirLimits`] enforced on downloads and archive extraction.
    #[must_use]
    pub fn with_limits(mut self, limits: VdirLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Return the configured [`HttpAuthResolver`].
    #[must_use]
    pub fn auth(&self) -> &HttpAuthResolver {
        &self.auth
    }

    /// Return the configured [`VdirLimits`].
    #[must_use]
    pub fn limits(&self) -> VdirLimits {
        self.limits
    }

    /// Resolve a [`VirtualDirectoryPath`] using this loader's auth and limits.
    pub fn open(&self, vdir_path: &VirtualDirectoryPath) -> Result<VirtualDirectory, Error> {
        let vdir_path_repr = vdir_path.to_string();
        match vdir_path {
            LocalFolder { path } => Ok(VirtualDirectory {
                vdir_path: vdir_path_repr,
                path: path.into(),
                tmp_dir: Arc::new(None),
            }),
            #[cfg(feature = "remote")]
            GitRepo {
                url,
                sub_folder,
                refspec,
            } => Self::try_from_git_url(url, sub_folder, refspec, vdir_path_repr),
            #[cfg(feature = "archives")]
            LocalArchive { path, sub_folder } => {
                // Create a temporary directory for the virtual directory that will be deleted
                // when the `VirtualDirectory` goes out of scope.
                let tmp_dir = Self::create_tmp_repo()?;
                Self::try_from_local_archive(
                    path,
                    sub_folder.as_ref(),
                    tmp_dir,
                    vdir_path_repr,
                    self.limits,
                )
            }
            #[cfg(all(feature = "remote", feature = "archives"))]
            RemoteArchive { url, sub_folder } => {
                // Create a temporary directory for the virtual directory that will be deleted
                // when the `VirtualDirectory` goes out of scope.
                let tmp_dir = Self::create_tmp_repo()?;
                self.try_from_remote_archive(url, sub_folder.as_ref(), tmp_dir, vdir_path_repr)
            }
            #[cfg(feature = "remote")]
            RemoteFile { url } => {
                let tmp_dir = Self::create_tmp_repo()?;
                self.try_from_remote_file(url, tmp_dir, vdir_path_repr)
            }
            #[cfg(not(feature = "remote"))]
            GitRepo { .. } | RemoteArchive { .. } | RemoteFile { .. } => {
                Err(Error::FeatureRequired {
                    path: vdir_path_repr,
                    feature: "remote",
                })
            }
            #[cfg(not(feature = "archives"))]
            LocalArchive { .. } => Err(Error::FeatureRequired {
                path: vdir_path_repr,
                feature: "archives",
            }),
            #[cfg(all(feature = "remote", not(feature = "archives")))]
            RemoteArchive { .. } => Err(Error::FeatureRequired {
                path: vdir_path_repr,
                feature: "archives",
            }),
        }
    }

    /// Resolve an optional [`VirtualDirectoryPath`] using this loader's auth and limits.
    pub fn open_opt(
        &self,
        vdir_path: Option<&VirtualDirectoryPath>,
    ) -> Result<Option<VirtualDirectory>, Error> {
        vdir_path.map(|p| self.open(p)).transpose()
    }
}

/// Shared ureq [`Agent`] configured for authenticated HTTP downloads.
///
/// Uses `RedirectAuthHeaders::SameHost` so that the `Authorization` header
/// is preserved across same-host redirects (needed for GitHub API asset
/// downloads that redirect within `*.github.com`) but stripped on
/// cross-origin redirects. The agent is shared so that connection pooling
/// benefits multiple downloads in the same run.
#[cfg(feature = "remote")]
static HTTP_AGENT: Lazy<Agent> = Lazy::new(|| {
    Config::builder()
        .max_redirects(10)
        .redirect_auth_headers(RedirectAuthHeaders::SameHost)
        .tls_config(
            TlsConfig::builder()
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into()
});

/// Attach User-Agent and, if the resolver yields a token for `url`, a Bearer
/// `Authorization` header. `url` must be the original user-supplied URL, not
/// the GitHub-API-normalized one, so rules keyed on `https://github.com/...`
/// still match when the download hits `https://api.github.com/...`.
#[cfg(feature = "remote")]
fn attach_auth<B>(
    request: ureq::RequestBuilder<B>,
    auth: &HttpAuthResolver,
    url: &str,
) -> ureq::RequestBuilder<B> {
    let request = request.header("User-Agent", "weaver");
    match auth.resolve(url) {
        Some(token) => request.header("Authorization", &format!("Bearer {token}")),
        None => request,
    }
}

/// Maximum size of a GitHub release API JSON response read into memory (10 MiB).
#[cfg(feature = "remote")]
const MAX_GITHUB_API_RESPONSE_BYTES: u64 = 10 * 1024 * 1024;

/// Download `url` into `save_path`. GitHub browser-style release URLs are
/// transparently normalized to API asset URLs so Bearer auth works for private
/// repos.
#[cfg(feature = "remote")]
fn download_to_file_with_limit(
    url: &str,
    save_path: &Path,
    auth: &HttpAuthResolver,
    max_bytes: Option<u64>,
    map_err: impl Fn(String) -> Error,
) -> Result<(), Error> {
    use std::io::Read;

    let resolved_url = normalize_github_url(url, auth)?;

    let mut request = attach_auth(HTTP_AGENT.get(&resolved_url), auth, url);
    // For GitHub API asset downloads, `Accept: application/octet-stream`
    // triggers the redirect to the actual file content.
    if resolved_url.starts_with("https://api.github.com/") {
        request = request.header("Accept", "application/octet-stream");
    }
    let response = request.call().map_err(|e| map_err(e.to_string()))?;

    if let (Some(limit), Some(content_length)) = (max_bytes, response.body().content_length()) {
        if content_length > limit {
            return Err(map_err(format!(
                "Download size ({content_length} bytes) exceeds maximum allowed limit ({limit} bytes). {SIZE_LIMIT_HINT}"
            )));
        }
    }

    let mut file = File::create(save_path).map_err(|e| map_err(e.to_string()))?;
    let mut reader = response.into_body().into_reader();
    if let Some(limit) = max_bytes {
        let mut limited = reader.take(limit.saturating_add(1));
        let copied = io::copy(&mut limited, &mut file).map_err(|e| map_err(e.to_string()))?;
        if copied > limit {
            drop(file);
            _ = std::fs::remove_file(save_path);
            return Err(map_err(format!(
                "Download exceeds maximum allowed size limit ({limit} bytes). {SIZE_LIMIT_HINT}"
            )));
        }
    } else {
        _ = io::copy(&mut reader, &mut file).map_err(|e| map_err(e.to_string()))?;
    }
    Ok(())
}

/// Cache for GitHub release API responses, keyed by `(owner, repo, tag)`.
/// Avoids duplicate API calls when multiple files are downloaded from the same release
/// (e.g. manifest.yaml then resolved.yaml).
#[cfg(feature = "remote")]
static GITHUB_RELEASE_CACHE: Lazy<Mutex<HashMap<String, serde_json::Value>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

/// If `url` is a GitHub browser-style release asset URL, resolve it to the
/// API asset URL (which accepts Bearer token auth). Any other URL is returned
/// unchanged. Release metadata is cached so that downloading multiple assets
/// from the same release only makes one API call.
///
/// Browser form: `https://github.com/{owner}/{repo}/releases/download/{tag}/{filename}`
/// API form:     `https://api.github.com/repos/{owner}/{repo}/releases/assets/{id}`
#[cfg(feature = "remote")]
fn normalize_github_url(url: &str, auth: &HttpAuthResolver) -> Result<String, Error> {
    normalize_github_url_with_api_base(url, "https://api.github.com", auth)
}

/// Variant of [`normalize_github_url`] with a configurable API base URL for testing.
/// The `api_base` must not end with a trailing slash.
#[cfg(feature = "remote")]
fn normalize_github_url_with_api_base(
    url: &str,
    api_base: &str,
    auth: &HttpAuthResolver,
) -> Result<String, Error> {
    let Some((owner, repo, tag, filename)) = parse_github_release_url(url) else {
        return Ok(url.to_owned());
    };
    let err = |msg: String| RemoteFileDownloadFailed {
        url: url.to_owned(),
        error: msg,
    };

    let cache_key = format!("{owner}/{repo}/{tag}");
    let release = {
        let cache = GITHUB_RELEASE_CACHE
            .lock()
            .expect("GitHub release cache lock poisoned");
        cache.get(&cache_key).cloned()
    };
    let release = if let Some(cached) = release {
        cached
    } else {
        let api_url = format!("{api_base}/repos/{owner}/{repo}/releases/tags/{tag}");
        // Match auth against the original browser-style URL so users can key
        // `[[auth]]` rules on `https://github.com/owner/repo/...`.
        let req = attach_auth(
            HTTP_AGENT
                .get(&api_url)
                .header("Accept", "application/vnd.github+json"),
            auth,
            url,
        );
        let body: String = req
            .call()
            .map_err(|e| err(format!("GitHub API request failed: {e}")))?
            .into_body()
            .with_config()
            .limit(MAX_GITHUB_API_RESPONSE_BYTES)
            .read_to_string()
            .map_err(|e| err(format!("Failed to read GitHub API response: {e}")))?;
        let parsed: serde_json::Value = serde_json::from_str(&body)
            .map_err(|e| err(format!("Failed to parse GitHub API response: {e}")))?;
        _ = GITHUB_RELEASE_CACHE
            .lock()
            .expect("GitHub release cache lock poisoned")
            .insert(cache_key, parsed.clone());
        parsed
    };

    find_asset_url(&release, filename, tag, url)
}

/// Parse a GitHub browser-style release asset URL into its components.
/// Returns `None` if the URL does not match the expected pattern.
#[cfg(feature = "remote")]
fn parse_github_release_url(url: &str) -> Option<(&str, &str, &str, &str)> {
    let rest = url.strip_prefix("https://github.com/")?;
    let parts: Vec<&str> = rest.splitn(6, '/').collect();
    if parts.len() != 6 || parts[2] != "releases" || parts[3] != "download" {
        return None;
    }
    Some((parts[0], parts[1], parts[4], parts[5]))
}

/// Find the API asset URL for `filename` within a GitHub release JSON response.
#[cfg(feature = "remote")]
fn find_asset_url(
    release: &serde_json::Value,
    filename: &str,
    tag: &str,
    url: &str,
) -> Result<String, Error> {
    let err = |msg: String| RemoteFileDownloadFailed {
        url: url.to_owned(),
        error: msg,
    };
    let assets = release["assets"]
        .as_array()
        .ok_or_else(|| err("GitHub release has no assets".to_owned()))?;

    let asset = assets
        .iter()
        .find(|a| a["name"].as_str() == Some(filename))
        .ok_or_else(|| err(format!("Asset '{filename}' not found in release '{tag}'")))?;

    asset["url"]
        .as_str()
        .map(|s| s.to_owned())
        .ok_or_else(|| err("Asset missing 'url' field".to_owned()))
}

/// Optional `Read` adapter: bounded when `Some(limit)`, passthrough when `None`.
#[cfg(feature = "archives")]
enum MaybeBoundedReader<R> {
    Bounded(BoundedReader<R>),
    Unbounded(R),
}

#[cfg(feature = "archives")]
impl<R: io::Read> io::Read for MaybeBoundedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Bounded(r) => r.read(buf),
            Self::Unbounded(r) => r.read(buf),
        }
    }
}

/// A `Read` adapter that rejects streams exceeding `limit` bytes.
#[cfg(feature = "archives")]
struct BoundedReader<R> {
    inner: R,
    limit: u64,
    read_bytes: u64,
}

#[cfg(feature = "archives")]
impl<R> BoundedReader<R> {
    fn new(inner: R, limit: u64) -> Self {
        Self {
            inner,
            limit,
            read_bytes: 0,
        }
    }
}

#[cfg(feature = "archives")]
impl<R: io::Read> io::Read for BoundedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let remaining = self.limit.saturating_sub(self.read_bytes);
        if remaining == 0 {
            let mut probe = [0u8; 1];
            loop {
                match self.inner.read(&mut probe) {
                    Ok(0) => return Ok(0),
                    Ok(_) => {
                        return Err(io::Error::other(format!(
                            "Archive exceeds maximum uncompressed size limit ({} bytes). {SIZE_LIMIT_HINT}",
                            self.limit
                        )));
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) => return Err(e),
                }
            }
        }
        let max_read = remaining.min(buf.len() as u64) as usize;
        let n = self.inner.read(&mut buf[..max_read])?;
        self.read_bytes = self.read_bytes.saturating_add(n as u64);
        Ok(n)
    }
}

#[cfg(feature = "archives")]
fn format_error_chain(err: &dyn std::error::Error) -> String {
    let mut msg = err.to_string();
    let mut current = err.source();
    while let Some(source) = current {
        msg.push_str(": ");
        msg.push_str(&source.to_string());
        current = source.source();
    }
    msg
}

/// The extension for a tar gz archive.
#[cfg(feature = "archives")]
const TAR_GZ_EXT: &str = ".tar.gz";
/// The extension for a zip archive.
#[cfg(feature = "archives")]
const ZIP_EXT: &str = ".zip";

/// Returns `true` if `s` is a full-length hex object id (commit SHA).
///
/// Delegates to [`gix::ObjectId::from_hex`] so it accepts exactly the hash
/// kinds gix is actually built with (currently SHA-1, i.e. 40 hex chars; it
/// will pick up SHA-256 automatically if/when that feature is enabled).
///
///  Note that a branch or tag whose name is itself a full-length hex string is
/// indistinguishable from an object id and will be treated as a SHA.
#[cfg(feature = "remote")]
fn is_commit_sha(s: &str) -> bool {
    gix::ObjectId::from_hex(s.as_bytes()).is_ok()
}

/// Regex to parse a virtual directory path string.
///
/// Supports the following general format: `source[@refspec][\[sub_folder]]`
/// - `source`: The main path or URL.
/// - `refspec`: Optional Git refspec (tag, branch, commit).
/// - `sub_folder`: Optional path within the source (for archives/repos).
///
/// Examples:
/// - `source`
/// - `source@tag`
/// - `source\[sub_folder]`
/// - `source@tag\[sub_folder]`
static REGISTRY_REGEX: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^(?P<source>.+?)(?:@(?P<refspec>.+?))?(?:\[(?P<sub_folder>.+?)])?$")
        .expect("Invalid regex")
});

/// Represents a virtual path pointing to a directory-like resource.
///
/// Supported formats include:
/// - **Local directories** (`/path/to/directory`)
/// - **Local archives** (`/path/to/archive.zip` or `/path/to/archive.tar.gz`)
/// - **Remote archives** (`https://example.com/archive.zip` or `.tar.gz`)
/// - **Git repositories** (`https://github.com/user/repo.git`)
///
/// Paths may optionally specify:
/// - A sub-folder within the archive or repository via `[sub_folder]`
/// - A specific Git refspec (branch, tag, or commit) via `@refspec`
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(try_from = "String")]
#[serde(into = "String")]
#[schemars(with = "String")]
pub enum VirtualDirectoryPath {
    /// A virtual directory representing a local folder.
    LocalFolder {
        /// Path to a local folder
        path: String,
    },
    /// A virtual directory representing a local archive.
    LocalArchive {
        /// Path to a local archive
        path: String,
        /// Sub-folder within the archive containing the content of interest.
        sub_folder: Option<String>,
    },
    /// A virtual directory representing a remote archive containing the content of interest.
    RemoteArchive {
        /// URL of the remote archive
        url: String,

        /// Sub-folder within the archive containing the content of interest.
        sub_folder: Option<String>,
    },
    /// A virtual directory representing a git repository containing the content of interest.
    GitRepo {
        /// The URL of the Git repository to clone (supports HTTP(S) URLs).
        url: String,

        /// Specific tag, branch, or commit hash to checkout.
        refspec: Option<String>,

        /// Optional sub-folder path within the cloned repository to use as the root directory.
        /// If omitted, the repository root is used.
        sub_folder: Option<String>,
    },
    /// A virtual directory representing a single remote file accessible via HTTP(S).
    /// Used for downloading individual files such as published registry manifests.
    RemoteFile {
        /// URL of the remote file
        url: String,
    },
}

// Helper to allow mapping an Option<String> via a function that works with empty strings.
// Empty is replaced with None and vice versa.
fn map_option<F: FnOnce(String) -> String>(opt: Option<String>, f: F) -> Option<String> {
    let result = f(opt.unwrap_or_default());
    if result.is_empty() {
        None
    } else {
        Some(result)
    }
}

impl VirtualDirectoryPath {
    /// Converts a virtual directory path by manipulating the "sub folder".
    ///
    /// Returning an empty string means no sub_folder will be used in resulting path.
    ///
    /// Sub folder will be modified as follows:
    ///
    /// - LocalFolder: will see the entire path
    /// - others: will see the path inside the archive or empty string if none.
    pub fn map_sub_folder<F: FnOnce(String) -> String>(self, f: F) -> VirtualDirectoryPath {
        match self {
            LocalFolder { path } => LocalFolder { path: f(path) },
            LocalArchive { path, sub_folder } => LocalArchive {
                path,
                sub_folder: map_option(sub_folder, f),
            },
            RemoteArchive { url, sub_folder } => RemoteArchive {
                url,
                sub_folder: map_option(sub_folder, f),
            },
            GitRepo {
                url,
                refspec,
                sub_folder,
            } => GitRepo {
                url,
                refspec,
                sub_folder: map_option(sub_folder, f),
            },
            RemoteFile { url } => RemoteFile { url: f(url) },
        }
    }
}

/// Enables parsing a [`VirtualDirectoryPath`] from a string representation.
///
/// This implementation allows easy deserialization from strings (e.g. configuration files, command-line arguments).
///
/// # Errors
///
/// Returns [`Error::InvalidRegistryPath`] if the provided string does not match any valid format.
impl TryFrom<String> for VirtualDirectoryPath {
    type Error = Error;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

/// Enables parsing a [`VirtualDirectoryPath`] from a string representation.
///
/// This implementation allows easy deserialization from strings (e.g. configuration files, command-line arguments).
///
/// # Errors
///
/// Returns [`Error::InvalidRegistryPath`] if the provided string does not match any valid format.
impl TryFrom<&str> for VirtualDirectoryPath {
    type Error = Error;

    fn try_from(s: &str) -> Result<Self, Self::Error> {
        s.parse()
    }
}

/// Implement `From<VirtualDirectoryPath>` for String, so that it can be serialized to a
/// string via serde.
impl From<VirtualDirectoryPath> for String {
    fn from(path: VirtualDirectoryPath) -> Self {
        path.to_string()
    }
}

/// Implement the `FromStr` trait for `VirtualDirectoryPath`, allowing parsing from a string.
///
/// This enables using the path string directly, e.g. as a command-line argument.
/// See the module documentation or `REGISTRY_REGEX` comment for the expected string format.
impl FromStr for VirtualDirectoryPath {
    type Err = Error;

    /// Parses a string representation into a `VirtualDirectoryPath`.
    ///
    /// # Errors
    ///
    /// Returns `Error::InvalidRegistryPath` if the string does not conform to the expected
    /// format `source[@refspec][\[sub_folder]]`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let captures = REGISTRY_REGEX
            .captures(s)
            .ok_or(Error::InvalidRegistryPath {
                path: s.to_owned(),
                error: "Invalid registry path".to_owned(),
            })?;
        let source = captures
            .name("source")
            .ok_or(Error::InvalidRegistryPath {
                path: s.to_owned(),
                error: "Invalid virtual directory path. No local path or URL found".to_owned(),
            })?
            .as_str();
        let refspec = captures.name("refspec").map(|m| m.as_str().to_owned());
        let sub_folder = captures.name("sub_folder").map(|m| m.as_str().to_owned());

        if source.starts_with("http://") || source.starts_with("https://") {
            if source.ends_with(".zip") || source.ends_with(".tar.gz") {
                Ok(Self::RemoteArchive {
                    url: source.to_owned(),
                    sub_folder,
                })
            } else if source.ends_with(".git") || refspec.is_some() || sub_folder.is_some() {
                // Archives (`.zip` / `.tar.gz`) are already handled above. Of the
                // remaining HTTP(S) sources, only a Git repo can meaningfully carry
                // a `@refspec` or a `[sub_folder]`, so their presence classifies the
                // URL as `GitRepo` even when the `.git` suffix is omitted.
                Ok(Self::GitRepo {
                    url: source.to_owned(),
                    refspec,
                    sub_folder,
                })
            } else {
                Ok(Self::RemoteFile {
                    url: source.to_owned(),
                })
            }
        } else if source.ends_with(".zip") || source.ends_with(".tar.gz") {
            Ok(Self::LocalArchive {
                path: source.to_owned(),
                sub_folder,
            })
        } else {
            Ok(Self::LocalFolder {
                path: source.to_owned(),
            })
        }
    }
}

/// Implement the `Display` trait for `VirtualDirectoryPath`, so that it can be printed
/// to the console.
impl Display for VirtualDirectoryPath {
    /// Format the `VirtualDirectoryPath` as a string.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LocalFolder { path } => write!(f, "{path}"),
            LocalArchive { path, sub_folder } => {
                if let Some(sub_folder) = sub_folder {
                    write!(f, "{path}[{sub_folder}]")
                } else {
                    write!(f, "{path}")
                }
            }
            RemoteArchive { url, sub_folder } => {
                if let Some(sub_folder) = sub_folder {
                    write!(f, "{url}[{sub_folder}]")
                } else {
                    write!(f, "{url}")
                }
            }
            GitRepo {
                url,
                refspec,
                sub_folder,
            } => match (refspec, sub_folder) {
                (Some(refspec), Some(folder)) => write!(f, "{url}@{refspec}[{folder}]"),
                (Some(refspec), None) => write!(f, "{url}@{refspec}"),
                (None, Some(folder)) => write!(f, "{url}[{folder}]"),
                (None, None) => write!(f, "{url}"),
            },
            RemoteFile { url } => write!(f, "{url}"),
        }
    }
}

/// Represents a resolved virtual directory, providing access to its content on the local filesystem.
///
/// This struct is created from a [`VirtualDirectoryPath`]. Depending on the source type,
/// it might involve:
/// - Simply pointing to an existing local directory.
/// - Cloning a Git repository into a temporary cache directory.
/// - Downloading and extracting an archive into a temporary cache directory.
///
/// Temporary directories are managed and automatically cleaned up when this struct goes out of scope.
#[derive(Default, Debug, Clone)]
pub struct VirtualDirectory {
    /// The original string representation used to create this virtual directory.
    vdir_path: String,

    /// The actual path on the local filesystem where the virtual directory's content resides.
    /// This might be the original path (for `LocalFolder`) or a path within a temporary cache directory.
    path: PathBuf,

    /// Holds the `TempDir` instance, ensuring the temporary directory (if created)
    /// persists for the lifetime of `VirtualDirectory` and is cleaned up afterwards.
    #[allow(dead_code)]
    tmp_dir: Arc<Option<TempDir>>,
}

/// Errors returned by the individual gix calls in [`VirtualDirectoryLoader::checkout_sha`].
///
/// This exists purely so those calls can use `?` directly (via the `#[from]`
/// conversions below) instead of being wrapped in a closure. It is private to
/// this module and gets converted into [`Error::GitError`] — adding the repo URL
/// as context — at the single call site.
#[cfg(feature = "remote")]
#[derive(thiserror::Error, Debug)]
enum CheckoutError {
    #[error("repository has no worktree")]
    NoWorktree,
    #[error(transparent)]
    Git(#[from] gix::Error),
    #[error(transparent)]
    OpenObjectStore(#[from] io::Error),
}
impl VirtualDirectoryLoader {
    /// Clones a Git repository from the specified URL into a temporary directory.
    ///
    /// Performs a shallow clone (depth=1) to optimize disk usage and clone speed.
    /// Optionally selects a sub-folder within the repository as the virtual directory root.
    ///
    /// # Errors
    ///
    /// Returns [`Error::GitError`] if:
    /// - The repository URL is invalid or inaccessible.
    /// - The sub-folder does not exist within the cloned repository.
    #[cfg(feature = "remote")]
    fn try_from_git_url(
        url: &str,
        sub_folder: &Option<String>,
        refspec: &Option<String>,
        vdir_path: String,
    ) -> Result<VirtualDirectory, Error> {
        let tmp_dir = Self::create_tmp_repo()?;
        let tmp_path = tmp_dir.path().to_path_buf();

        // Clones the repo into the temporary directory.
        // Use shallow clone to save time and space when no specific refspec is given.
        // When a refspec is provided, we skip shallow clone because gix's shallow+single-branch
        // code path assumes the ref is a branch (refs/heads/), which breaks for tags (refs/tags/).
        // See upstream issue: https://github.com/GitoxideLabs/gitoxide/issues/2554
        let prepare = PrepareFetch::new(
            url,
            tmp_path.clone(),
            Kind::WithWorktree,
            create::Options {
                destination_must_be_empty: Some(true),
                fs_capabilities: None,
                object_hash: None,
            },
            if is_git_credentials_enabled() {
                open::Options::default()
            } else {
                open::Options::isolated()
            },
        )
        .map_err(|e| GitError {
            repo_url: url.to_owned(),
            message: e.to_string(),
        })?;

        // Determine whether the refspec is a commit SHA. `with_ref_name` only
        // accepts symbolic refs (branches/tags) and panics on raw object IDs.
        let is_sha = refspec.as_ref().is_some_and(|r| is_commit_sha(r));

        let mut fetch = if refspec.is_none() {
            prepare.with_shallow(Shallow::DepthAtRemote(
                NonZeroU32::new(1).expect("1 is not zero"),
            ))
        } else {
            prepare
        }
        // Only pass the refspec to `with_ref_name` when it is a symbolic ref.
        // Commit SHAs are handled via `checkout_sha` after fetching.
        .with_ref_name(if is_sha { None } else { refspec.as_ref() })
        .map_err(|e| GitError {
            repo_url: url.to_owned(),
            message: e.to_string(),
        })?;

        let (mut checkout, _outcome) = fetch
            .fetch_then_checkout(progress::Discard, &AtomicBool::new(false))
            .map_err(|e| GitError {
                repo_url: url.to_owned(),
                message: e.to_string(),
            })?;

        if is_sha {
            // For commit SHAs we skip `main_worktree()` (which would checkout
            // the default branch) and instead checkout the requested commit
            // directly using gix APIs.
            let sha = refspec.as_ref().expect("is_sha implies Some");
            let repo = checkout.persist();
            Self::checkout_sha(&repo, sha).map_err(|e| GitError {
                repo_url: url.to_owned(),
                message: format!("failed to checkout commit {sha}: {e}"),
            })?;
        } else {
            // Call purely for its side effect: `main_worktree` checks out the
            // default branch onto disk at `tmp_path`, which is what the returned
            // `VirtualDirectory` points at. We don't need the resulting
            // `Repository` — and dropping it is safe: `main_worktree` mutates `checkout`
            // disarming its delete-clone-on-drop guard, so the worktree files
            // persist. Temp-dir will be cleaned up separately.
            let _ = checkout
                .main_worktree(progress::Discard, &AtomicBool::new(false))
                .map_err(|e| GitError {
                    repo_url: url.to_owned(),
                    message: e.to_string(),
                })?;
        }

        // Determines the final path to the repo taking into account the sub_folder.
        let path = if let Some(sub_folder) = sub_folder {
            let path_to_repo = tmp_path.join(sub_folder);

            // Checks the existence of the path in the repo.
            // If the path doesn't exist, returns an error.
            if !path_to_repo.exists() {
                return Err(GitError {
                    repo_url: url.to_owned(),
                    message: format!("Path `{sub_folder}` not found in repo"),
                });
            }

            path_to_repo
        } else {
            tmp_path
        };

        Ok(VirtualDirectory {
            vdir_path,
            path,
            tmp_dir: Arc::new(Some(tmp_dir)),
        })
    }

    /// Checkout a specific commit SHA in a cloned repository using gix APIs.
    ///
    /// Resolves `sha` to a tree, builds an index, and writes the worktree.
    /// This avoids the `main_worktree()` path which can only checkout HEAD or
    /// a symbolic ref.
    // The gix error types wrapped by `CheckoutError` are large; boxing them would
    // break the `#[from]`/`?` conversions this helper relies on, so allow the lint.
    #[allow(clippy::result_large_err)]
    #[cfg(feature = "remote")]
    fn checkout_sha(repo: &gix::Repository, sha: &str) -> Result<(), CheckoutError> {
        let workdir = repo.workdir().ok_or(CheckoutError::NoWorktree)?;
        let id = gix::ObjectId::from_hex(sha.as_bytes())?;
        let tree_id = repo.find_object(id)?.peel_to_tree()?.id;
        let mut index = repo.index_from_tree(&tree_id)?;

        let mut opts =
            repo.checkout_options(gix::worktree::stack::state::attributes::Source::IdMapping)?;
        opts.destination_is_initially_empty = true;

        let _outcome = gix::worktree::state::checkout(
            &mut index,
            workdir,
            repo.objects.clone().into_arc()?,
            &progress::Discard,
            &progress::Discard,
            &AtomicBool::new(false),
            opts,
        )?;

        index.write(Default::default())?;
        Ok(())
    }

    /// Create a new `VirtualDirectory` from a local archive.
    /// The archive can be in `.tar.gz` or `.zip` format.
    /// The sub_folder is used to filter the entries inside the archive to unpack.
    /// The temporary directory is created in the `.weaver/vdir_cache`.
    /// The temporary directory is deleted when the `VirtualDirectory` goes out of scope.
    ///
    /// Arguments:
    /// - `archive_filename`: The path to the archive file.
    /// - `sub_folder`: The sub-folder to unpack inside the archive.
    /// - `target_dir`: The temporary target directory where the archive will be unpacked.
    /// - `vdir_path`: The virtual directory path representation (for debug purposes).
    #[cfg(feature = "archives")]
    fn try_from_local_archive(
        archive_filename: &str,
        sub_folder: Option<&String>,
        target_dir: TempDir,
        vdir_path: String,
        limits: VdirLimits,
    ) -> Result<VirtualDirectory, Error> {
        let archive_path = Path::new(archive_filename);
        // Any other error, such as a denied permission, is left for `File::open` to report.
        if let Ok(false) = archive_path.try_exists() {
            return Err(InvalidRegistryArchive {
                archive: archive_filename.to_owned(),
                error: explain_missing_path(archive_path, "This archive file doesn't exist"),
            });
        }
        let archive_file = File::open(archive_path).map_err(|e| InvalidRegistryArchive {
            archive: archive_filename.to_owned(),
            error: e.to_string(),
        })?;
        let target_path_buf = target_dir.path().to_path_buf();

        // Process the supported formats (i.e.: `.tar.gz`, and `.zip`)
        if archive_filename.ends_with(TAR_GZ_EXT) {
            Self::unpack_tar_gz_with_limits(
                archive_filename,
                archive_file,
                &target_path_buf,
                sub_folder,
                limits.max_archive_files,
                limits.max_size_bytes,
            )?;
        } else if archive_filename.ends_with(ZIP_EXT) {
            Self::unpack_zip_with_limits(
                archive_filename,
                archive_file,
                &target_path_buf,
                sub_folder,
                limits.max_archive_files,
                limits.max_size_bytes,
            )?;
        } else {
            return Err(UnsupportedRegistryArchive {
                archive: archive_filename.to_owned(),
            });
        };

        Ok(VirtualDirectory {
            vdir_path,
            path: target_path_buf,
            tmp_dir: Arc::new(Some(target_dir)),
        })
    }

    #[cfg(feature = "archives")]
    fn unpack_tar_gz_with_limits(
        archive_filename: &str,
        archive_file: File,
        target_path: &Path,
        sub_folder: Option<&String>,
        max_files: Option<usize>,
        max_uncompressed_bytes: Option<u64>,
    ) -> Result<(), Error> {
        let gz = flate2::read::GzDecoder::new(archive_file);
        let tar_file = match max_uncompressed_bytes {
            Some(limit) => MaybeBoundedReader::Bounded(BoundedReader::new(gz, limit)),
            None => MaybeBoundedReader::Unbounded(gz),
        };
        let mut archive = tar::Archive::new(tar_file);
        let mut entry_count: usize = 0;
        let mut unpacked_bytes: u64 = 0;

        for entry in archive.entries().map_err(|e| InvalidRegistryArchive {
            archive: archive_filename.to_owned(),
            error: format_error_chain(&e),
        })? {
            entry_count = entry_count.saturating_add(1);
            if let Some(limit) = max_files {
                if entry_count > limit {
                    return Err(InvalidRegistryArchive {
                        archive: archive_filename.to_owned(),
                        error: format!(
                            "Archive exceeds maximum entry count ({limit}). {ARCHIVE_FILES_LIMIT_HINT}"
                        ),
                    });
                }
            }

            let mut entry = entry.map_err(|e| InvalidRegistryArchive {
                archive: archive_filename.to_owned(),
                error: format_error_chain(&e),
            })?;

            let entry_type = entry.header().entry_type();
            if entry_type.is_symlink() || entry_type.is_hard_link() {
                continue;
            }

            let path = entry.path().map_err(|e| InvalidRegistryArchive {
                archive: archive_filename.to_owned(),
                error: format_error_chain(&e),
            })?;

            if let Some(valid_entry_path) = Self::path_to_unpack(&path, sub_folder, target_path) {
                let entry_size = entry.header().size().map_err(|e| InvalidRegistryArchive {
                    archive: archive_filename.to_owned(),
                    error: format_error_chain(&e),
                })?;
                if let Some(limit) = max_uncompressed_bytes {
                    if entry_size > limit.saturating_sub(unpacked_bytes) {
                        return Err(InvalidRegistryArchive {
                            archive: archive_filename.to_owned(),
                            error: format!(
                                "Archive exceeds maximum uncompressed size limit ({limit} bytes). {SIZE_LIMIT_HINT}"
                            ),
                        });
                    }
                }

                Self::create_parent_dirs(&valid_entry_path, archive_filename)?;
                // Unpack returns an Unpacked type containing the file descriptor to the
                // unpacked file. The file descriptor is ignored as we don't have any use for it.
                _ = entry
                    .unpack(valid_entry_path)
                    .map_err(|e| InvalidRegistryArchive {
                        archive: archive_filename.to_owned(),
                        error: format_error_chain(&e),
                    })?;
                unpacked_bytes = unpacked_bytes.saturating_add(entry_size);
            }
        }
        Ok(())
    }

    /// Extracts the contents of a `.zip` archive into the specified directory.
    ///
    /// - Skips the top-level directory present in the archive (typically the archive's own folder).
    /// - If a sub-folder is provided, only extracts files within this sub-folder.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidRegistryArchive`] if extraction fails due to I/O issues,
    /// invalid archive contents, or exceeding archive entry/size limits.
    #[cfg(test)]
    #[cfg(feature = "archives")]
    fn unpack_zip(
        archive_filename: &str,
        archive_file: File,
        tmp_path: &Path,
        sub_folder: Option<&String>,
    ) -> Result<(), Error> {
        let limits = VdirLimits::default();
        Self::unpack_zip_with_limits(
            archive_filename,
            archive_file,
            tmp_path,
            sub_folder,
            limits.max_archive_files,
            limits.max_size_bytes,
        )
    }

    #[cfg(feature = "archives")]
    fn unpack_zip_with_limits(
        archive_filename: &str,
        archive_file: File,
        tmp_path: &Path,
        sub_folder: Option<&String>,
        max_files: Option<usize>,
        max_uncompressed_bytes: Option<u64>,
    ) -> Result<(), Error> {
        let mut archive =
            zip::ZipArchive::new(archive_file).map_err(|e| InvalidRegistryArchive {
                archive: archive_filename.to_owned(),
                error: e.to_string(),
            })?;

        if let Some(limit) = max_files {
            if archive.len() > limit {
                return Err(InvalidRegistryArchive {
                    archive: archive_filename.to_owned(),
                    error: format!(
                        "Archive exceeds maximum entry count ({limit}). {ARCHIVE_FILES_LIMIT_HINT}"
                    ),
                });
            }
        }

        let mut total_uncompressed: u64 = 0;

        for i in 0..archive.len() {
            // Header checks are opt-in; reject ZIP cloaking (CVE-2026-115905) before writing.
            let mut entry = archive
                .by_index_with_options(
                    i,
                    zip::read::ZipReadOptions::new().enforce_header_consistency(true),
                )
                .map_err(|e| InvalidRegistryArchive {
                    archive: archive_filename.to_owned(),
                    error: e.to_string(),
                })?;

            if entry.is_symlink() {
                continue;
            }

            if entry.enclosed_name().is_some() {
                // Preserve the unnormalized path so path_to_unpack can reject `..` components.
                let entry_name = entry.name().map_err(|e| InvalidRegistryArchive {
                    archive: archive_filename.to_owned(),
                    error: e.to_string(),
                })?;
                let raw_path = PathBuf::from(entry_name.as_ref());
                if let Some(valid_entry_path) =
                    Self::path_to_unpack(&raw_path, sub_folder, tmp_path)
                {
                    if entry.is_dir() {
                        Self::create_parent_dirs(&valid_entry_path, archive_filename)?;
                        create_dir_all(&valid_entry_path).map_err(|e| InvalidRegistryArchive {
                            archive: archive_filename.to_owned(),
                            error: e.to_string(),
                        })?;
                    } else {
                        let mut reader = if let Some(limit) = max_uncompressed_bytes {
                            let remaining = limit.saturating_sub(total_uncompressed);
                            if entry.size() > remaining {
                                return Err(InvalidRegistryArchive {
                                    archive: archive_filename.to_owned(),
                                    error: format!(
                                        "Archive exceeds maximum uncompressed size limit ({limit} bytes). {SIZE_LIMIT_HINT}"
                                    ),
                                });
                            }
                            MaybeBoundedReader::Bounded(BoundedReader::new(&mut entry, remaining))
                        } else {
                            MaybeBoundedReader::Unbounded(&mut entry)
                        };
                        Self::create_parent_dirs(&valid_entry_path, archive_filename)?;
                        let mut outfile = File::create(&valid_entry_path).map_err(|e| {
                            InvalidRegistryArchive {
                                archive: archive_filename.to_owned(),
                                error: e.to_string(),
                            }
                        })?;
                        let copied = io::copy(&mut reader, &mut outfile).map_err(|e| {
                            InvalidRegistryArchive {
                                archive: archive_filename.to_owned(),
                                error: e.to_string(),
                            }
                        })?;
                        total_uncompressed = total_uncompressed.saturating_add(copied);
                    }
                }
            }
        }
        Ok(())
    }

    /// Calculates the final destination path for an archive entry based on filtering rules.
    ///
    /// This function:
    /// 1. Rejects entries containing parent directory traversal (`..`), root directory (`/`),
    ///    or platform prefix components.
    /// 2. Strips the first component of the `entry_path` (the archive's root folder).
    /// 3. If `sub_folder` is `Some` and non-empty:
    ///    - Filters out entries not starting with `sub_folder` (after stripping the root).
    ///    - Strips the `sub_folder` component itself from the path.
    /// 4. Joins the remaining components onto the `target_path`.
    ///
    /// Returns `Some(PathBuf)` with the calculated target path if the entry should be unpacked,
    /// or `None` if the entry should be skipped (e.g. outside the `sub_folder` or unsafe path).
    ///
    /// # Arguments
    ///
    /// * `entry_path` - The path of the entry *inside* the archive.
    /// * `sub_folder` - Optional sub-folder filter.
    /// * `target_path` - The base directory where content is being unpacked.
    #[cfg(feature = "archives")]
    fn path_to_unpack(
        entry_path: &Path,
        sub_folder: Option<&String>,
        target_path: &Path,
    ) -> Option<PathBuf> {
        use std::path::Component;

        if entry_path.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        }) {
            return None;
        }

        let mut components = entry_path.components();

        // Skip the first component, i.e. the top-level directory in the archive that
        // corresponds to the initial directory archived.
        _ = components.next()?;

        // If a sub-folder is specified, skip entries not in the sub-folder.
        if let Some(sub_folder) = sub_folder {
            if !sub_folder.trim().is_empty() {
                // Skip any entry that is not in the sub-folder.
                // If the entry is in the sub-folder, the sub-folder component is skipped.
                let component = components.next()?;
                if component.as_os_str() != sub_folder.as_str() {
                    return None; // Skip entries not in the sub-folder
                }
            }
        }

        let rel_path = components.as_path();
        if rel_path.as_os_str().is_empty() {
            return None;
        }
        Some(target_path.join(rel_path))
    }

    /// Creates parent directories for the given path.
    #[cfg(feature = "archives")]
    fn create_parent_dirs(new_path: &Path, archive_filename: &str) -> Result<(), Error> {
        if let Some(parent) = new_path.parent() {
            create_dir_all(parent).map_err(|e| InvalidRegistryArchive {
                archive: archive_filename.to_owned(),
                error: e.to_string(),
            })?;
        }
        Ok(())
    }

    /// Create a new [`VirtualDirectory`] from a remote archive.
    ///
    /// The archive can be in `.tar.gz` or `.zip` format.
    /// The sub_folder is used to filter the entries inside the archive to unpack.
    /// The temporary directory is created in the `.weaver/vdir_cache`.
    /// The temporary directory is deleted when the [`VirtualDirectory`] goes out of scope.
    ///
    /// GitHub browser-style release archive URLs are automatically normalized to API
    /// asset URLs so that Bearer token auth works for private repositories.
    ///
    /// Arguments:
    /// - `id`: The unique identifier for the registry.
    /// - `url`: The URL of the archive.
    /// - `sub_folder`: The sub-folder to unpack inside the archive.
    /// - `target_dir`: The temporary target directory where the archive will be unpacked.
    /// - `vdir_path`: The virtual directory path representation (for debug purposes).
    #[cfg(all(feature = "remote", feature = "archives"))]
    fn try_from_remote_archive(
        &self,
        url: &str,
        sub_folder: Option<&String>,
        target_dir: TempDir,
        vdir_path: String,
    ) -> Result<VirtualDirectory, Error> {
        let tmp_path = target_dir.path().to_path_buf();
        let err = |msg: String| InvalidRegistryArchive {
            archive: url.to_owned(),
            error: msg,
        };

        // Use the original URL for the filename, not the (possibly GitHub-API-normalized)
        // download URL, so the archive extension is preserved for `try_from_local_archive`.
        let parsed_url = Url::parse(url).map_err(|e| err(e.to_string()))?;
        let file_name = parsed_url
            .path_segments()
            .and_then(|mut segments| segments.next_back())
            .filter(|name| !name.is_empty())
            .ok_or_else(|| err("Failed to extract file name from URL".to_owned()))?;

        let save_path = tmp_path.join(file_name);
        download_to_file_with_limit(url, &save_path, &self.auth, self.limits.max_size_bytes, err)?;

        Self::try_from_local_archive(
            save_path.to_str().unwrap_or_default(),
            sub_folder,
            target_dir,
            vdir_path,
            self.limits,
        )
    }

    /// Downloads a single remote file via HTTP(S) into a temporary directory.
    ///
    /// GitHub browser-style release URLs are automatically normalized to API
    /// URLs so that Bearer token auth works for private repositories.
    ///
    /// The resulting `VirtualDirectory` path points to the downloaded file itself,
    /// enabling callers such as `RegistryRepo::try_new` to treat it as a manifest.
    #[cfg(feature = "remote")]
    fn try_from_remote_file(
        &self,
        url: &str,
        target_dir: TempDir,
        vdir_path: String,
    ) -> Result<VirtualDirectory, Error> {
        let tmp_path = target_dir.path().to_path_buf();
        let err = |msg: String| RemoteFileDownloadFailed {
            url: url.to_owned(),
            error: msg,
        };

        // Use the original URL for the filename (not the resolved API URL, which
        // has an opaque numeric asset ID).
        let parsed_url = Url::parse(url).map_err(|e| err(e.to_string()))?;
        let file_name = parsed_url
            .path_segments()
            .and_then(|mut segments| segments.next_back())
            .filter(|name| !name.is_empty())
            .unwrap_or("downloaded_file");

        let save_path = tmp_path.join(file_name);
        download_to_file_with_limit(url, &save_path, &self.auth, self.limits.max_size_bytes, err)?;

        Ok(VirtualDirectory {
            vdir_path,
            path: save_path,
            tmp_dir: Arc::new(Some(target_dir)),
        })
    }

    /// Creates and returns a new temporary directory within `.weaver/vdir_cache`.
    ///
    /// The created directory and its contents are automatically deleted when dropped.
    ///
    /// # Errors
    ///
    /// Returns [`Error::HomeDirNotFound`] if the user's home directory cannot be determined.
    /// Returns [`Error::CacheDirNotCreated`] if the temporary directory cannot be created due to permission or filesystem errors.
    #[cfg(any(feature = "remote", feature = "archives"))]
    fn create_tmp_repo() -> Result<TempDir, Error> {
        let home = std::env::home_dir().ok_or(Error::HomeDirNotFound)?;
        let cache_path = home.join(".weaver/vdir_cache");

        create_dir_all(cache_path.as_path()).map_err(|e| Error::CacheDirNotCreated {
            message: e.to_string(),
        })?;

        let tmp_dir = tempfile::Builder::new()
            .prefix("repo")
            .tempdir_in(cache_path.as_path())
            .map_err(|e| Error::CacheDirNotCreated {
                message: e.to_string(),
            })?;
        Ok(tmp_dir)
    }
}

impl VirtualDirectory {
    /// Returns the local filesystem path to the resolved virtual directory content.
    #[must_use]
    pub fn path(&self) -> &Path {
        self.path.as_path()
    }

    /// Returns the local filesystem path as a `PathBuf`.
    #[must_use]
    pub fn path_buf(&self) -> PathBuf {
        self.path.clone()
    }

    /// Returns the local filesystem path as a string slice.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidVirtualDirectory`] if the path is not valid UTF-8.
    pub fn path_str(&self) -> Result<&str, Error> {
        self.path
            .to_str()
            .ok_or_else(|| Error::InvalidVirtualDirectory {
                path: self.vdir_path.clone(),
                error: "resolved path is not valid UTF-8".to_owned(),
            })
    }

    /// Returns the original string representation that was used to create this `VirtualDirectory`.
    #[must_use]
    pub fn vdir_path_str(&self) -> &str {
        &self.vdir_path
    }

    /// Returns the original `VirtualDirectoryRef` that was used to create this `VirtualDirectory`.
    #[must_use]
    pub fn vdir_path(&self) -> VirtualDirectoryPath {
        self.vdir_path_str()
            .try_into()
            .expect("VirtualDirectory should not have invalid `vdir_path`.")
    }

    /// Maps a local entry path inside this virtual directory onto its logical representation
    /// with forward-slash (`/`) separators.
    #[must_use]
    pub fn map_local_path<P: AsRef<Path>>(&self, entry_path: P) -> String {
        crate::map_relative_path(&self.vdir_path, &self.path, entry_path)
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "remote")]
    use crate::test::ServeStaticFiles;
    use crate::vdir::{VirtualDirectory, VirtualDirectoryLoader, VirtualDirectoryPath};
    #[cfg(feature = "remote")]
    use crate::Error::GitError;
    #[cfg(feature = "archives")]
    use crate::Error::InvalidRegistryArchive;
    use crate::Error::InvalidVirtualDirectory;
    #[cfg(feature = "archives")]
    use std::env::current_dir;
    use std::path::{Path, PathBuf};

    #[test]
    #[cfg(not(feature = "remote"))]
    fn test_remote_paths_require_remote_feature() {
        for path in [
            "https://example.invalid/registry.git",
            "https://example.invalid/registry.zip",
            "https://example.invalid/manifest.yaml",
        ] {
            let vdir: VirtualDirectoryPath = path.parse().unwrap();
            let err = VirtualDirectoryLoader::new().open(&vdir).unwrap_err();
            assert_eq!(
                err,
                crate::Error::FeatureRequired {
                    path: path.to_owned(),
                    feature: "remote",
                }
            );
            assert!(err.to_string().contains("requires feature `remote`"));
        }
    }

    #[test]
    #[cfg(not(feature = "archives"))]
    fn test_archive_paths_require_archives_feature() {
        let mut paths = vec!["missing.zip", "missing.tar.gz"];
        if cfg!(feature = "remote") {
            paths.extend([
                "https://example.invalid/registry.zip",
                "https://example.invalid/registry.tar.gz",
            ]);
        }
        for path in paths {
            let vdir: VirtualDirectoryPath = path.parse().unwrap();
            let err = VirtualDirectoryLoader::new().open(&vdir).unwrap_err();
            assert_eq!(
                err,
                crate::Error::FeatureRequired {
                    path: path.to_owned(),
                    feature: "archives",
                }
            );
            assert!(err.to_string().contains("requires feature `archives`"));
        }
    }

    #[test]
    fn test_optional_virtual_directory() {
        let loader = VirtualDirectoryLoader::default();
        assert!(loader.open_opt(None).unwrap().is_none());

        let vdir_path = VirtualDirectoryPath::LocalFolder {
            path: "path/to/registry".to_owned(),
        };
        let vdir = loader.open_opt(Some(&vdir_path)).unwrap().unwrap();

        assert_eq!(vdir.path(), Path::new("path/to/registry"));
        assert_eq!(vdir.path_buf(), PathBuf::from("path/to/registry"));
        assert_eq!(vdir.path_str().unwrap(), "path/to/registry");
    }

    /// Returns the `error` reported for the missing local archive at `path`.
    #[cfg(feature = "archives")]
    fn missing_archive_error(path: &str) -> String {
        let vdir_path = VirtualDirectoryPath::LocalArchive {
            path: path.to_owned(),
            sub_folder: None,
        };
        let Err(InvalidRegistryArchive { archive, error }) =
            VirtualDirectoryLoader::new().open(&vdir_path)
        else {
            panic!("a missing local archive must be reported as invalid");
        };
        assert_eq!(archive, path);
        error
    }

    #[test]
    #[cfg(feature = "archives")]
    fn test_missing_relative_archive_names_resolved_path() {
        // Joined one segment at a time, so the separators match the platform's.
        let resolved = ["does", "not", "exist.zip"]
            .iter()
            .fold(current_dir().unwrap(), |dir, segment| dir.join(segment))
            .display()
            .to_string();
        let error = missing_archive_error("does/not/exist.zip");
        assert_eq!(
            error,
            format!(
                "This archive file doesn't exist. The relative path was expanded to `{resolved}`."
            )
        );
    }

    #[test]
    #[cfg(feature = "archives")]
    fn test_missing_absolute_archive_names_no_working_directory() {
        // Absolute and missing on every platform.
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.zip").display().to_string();
        assert_eq!(
            missing_archive_error(&missing),
            "This archive file doesn't exist"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_non_utf8_virtual_directory_path() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        use std::sync::Arc;

        let vdir = VirtualDirectory {
            vdir_path: "invalid-path".to_owned(),
            path: PathBuf::from(OsString::from_vec(vec![0xff])),
            tmp_dir: Arc::new(None),
        };

        assert!(matches!(
            vdir.path_str(),
            Err(InvalidVirtualDirectory { path, error })
                if path == "invalid-path" && error == "resolved path is not valid UTF-8"
        ));
    }

    #[test]
    fn test_virtual_directory_path() {
        // Local folder
        let registry_path_str = "path/to/registry";
        let registry_path: VirtualDirectoryPath = registry_path_str.parse().unwrap();
        if let VirtualDirectoryPath::LocalFolder { path } = &registry_path {
            assert_eq!(path, registry_path_str);
        } else {
            panic!("Expected LocalFolder, got something else");
        }
        assert_eq!(registry_path.to_string(), registry_path_str);

        // Local archive (zip)
        let registry_path_str = "http://example.com/registry.zip";
        let registry_path: VirtualDirectoryPath = registry_path_str.parse().unwrap();
        if let VirtualDirectoryPath::RemoteArchive { url, sub_folder } = &registry_path {
            assert_eq!(url, registry_path_str);
            assert_eq!(*sub_folder, None);
        } else {
            panic!("Expected RemoteArchive, got something else");
        }
        assert_eq!(registry_path.to_string(), registry_path_str);

        // Local archive with sub-folder (zip)
        let registry_path_str = "http://example.com/registry.zip[model]";
        let registry_path: VirtualDirectoryPath = registry_path_str.parse().unwrap();
        if let VirtualDirectoryPath::RemoteArchive { url, sub_folder } = &registry_path {
            assert_eq!(url, "http://example.com/registry.zip");
            assert_eq!(*sub_folder, Some("model".to_owned()));
        } else {
            panic!("Expected RemoteArchive, got something else");
        }
        assert_eq!(registry_path.to_string(), registry_path_str);

        // Local archive (tar.gz)
        let registry_path_str = "http://example.com/registry.tar.gz";
        let registry_path: VirtualDirectoryPath = registry_path_str.parse().unwrap();
        if let VirtualDirectoryPath::RemoteArchive { url, sub_folder } = &registry_path {
            assert_eq!(url, registry_path_str);
            assert_eq!(*sub_folder, None);
        } else {
            panic!("Expected RemoteArchive, got something else");
        }
        assert_eq!(registry_path.to_string(), registry_path_str);

        // Local archive with sub-folder (tar.gz)
        let registry_path_str = "http://example.com/registry.tar.gz[model]";
        let registry_path: VirtualDirectoryPath = registry_path_str.parse().unwrap();
        if let VirtualDirectoryPath::RemoteArchive { url, sub_folder } = &registry_path {
            assert_eq!(url, "http://example.com/registry.tar.gz");
            assert_eq!(*sub_folder, Some("model".to_owned()));
        } else {
            panic!("Expected RemoteArchive, got something else");
        }
        assert_eq!(registry_path.to_string(), registry_path_str);

        // Git repository
        let registry_path_str = "http://example.com/registry.git";
        let registry_path: VirtualDirectoryPath = registry_path_str.parse().unwrap();
        if let VirtualDirectoryPath::GitRepo {
            url,
            refspec,
            sub_folder,
        } = &registry_path
        {
            assert_eq!(url, registry_path_str);
            assert_eq!(*refspec, None);
            assert_eq!(*sub_folder, None);
        } else {
            panic!("Expected GitRepo, got something else");
        }
        assert_eq!(registry_path.to_string(), registry_path_str);

        // Git repository with sub-folder
        let registry_path_str = "http://example.com/registry.git[model]";
        let registry_path: VirtualDirectoryPath = registry_path_str.parse().unwrap();
        if let VirtualDirectoryPath::GitRepo {
            url,
            refspec,
            sub_folder,
        } = &registry_path
        {
            assert_eq!(url, "http://example.com/registry.git");
            assert_eq!(*refspec, None);
            assert_eq!(*sub_folder, Some("model".to_owned()));
        } else {
            panic!("Expected GitRepo, got something else");
        }
        assert_eq!(registry_path.to_string(), registry_path_str);

        // Git repository with tag
        let registry_path_str = "http://example.com/registry.git@v1.0.0";
        let registry_path: VirtualDirectoryPath = registry_path_str.parse().unwrap();
        if let VirtualDirectoryPath::GitRepo {
            url,
            refspec,
            sub_folder,
        } = &registry_path
        {
            assert_eq!(url, "http://example.com/registry.git");
            assert_eq!(*refspec, Some("v1.0.0".to_owned()));
            assert_eq!(*sub_folder, None);
        } else {
            panic!("Expected GitRepo, got something else");
        }
        assert_eq!(registry_path.to_string(), registry_path_str);

        // Git repository with tag and sub-folder
        let registry_path_str = "http://example.com/registry.git@v1.0.0[model]";
        let registry_path: VirtualDirectoryPath = registry_path_str.parse().unwrap();
        if let VirtualDirectoryPath::GitRepo {
            url,
            refspec,
            sub_folder,
        } = &registry_path
        {
            assert_eq!(url, "http://example.com/registry.git");
            assert_eq!(*refspec, Some("v1.0.0".to_owned()));
            assert_eq!(*sub_folder, Some("model".to_owned()));
        } else {
            panic!("Expected GitRepo, got something else");
        }
        assert_eq!(registry_path.to_string(), registry_path_str);
    }

    fn count_yaml_files(repo_path: &Path) -> usize {
        let count = walkdir::WalkDir::new(repo_path)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "yaml"))
            .count();
        count
    }

    #[cfg(feature = "remote")]
    fn install_test_crypto_provider() {
        // This test binary is the TLS-using application, so it owns provider
        // selection just as the Weaver and xtask binaries do.
        let _ = rustls::crypto::ring::default_provider().install_default();
    }

    #[test]
    fn test_semconv_registry_local_repo() {
        // A virtual directory created from a local folder.
        let vdir_path = VirtualDirectoryPath::LocalFolder {
            path: "../../crates/weaver_codegen_test/semconv_registry".to_owned(),
        };
        let repo = VirtualDirectoryLoader::default().open(&vdir_path).unwrap();
        let repo_path = repo.path().to_path_buf();
        assert!(repo_path.exists());
        assert!(
            count_yaml_files(&repo_path) > 0,
            "There should be at least one `.yaml` file in the repo"
        );
        // Simulate a virtual directory going out of scope.
        drop(repo);
        // The local folder should not be deleted.
        assert!(repo_path.exists());
    }

    #[cfg(any(feature = "remote", feature = "archives"))]
    fn check_archive(vdir_path: VirtualDirectoryPath, file_to_check: Option<&str>) {
        check_archive_with_auth(
            vdir_path,
            file_to_check,
            &crate::http_auth::HttpAuthResolver::empty(),
        );
    }

    #[cfg(any(feature = "remote", feature = "archives"))]
    fn check_archive_with_auth(
        vdir_path: VirtualDirectoryPath,
        file_to_check: Option<&str>,
        auth: &crate::http_auth::HttpAuthResolver,
    ) {
        let repo = VirtualDirectoryLoader::new()
            .with_auth(auth.clone())
            .open(&vdir_path)
            .unwrap();
        let repo_path = repo.path().to_path_buf();
        // At this point, the repo should be cloned into a temporary directory.
        assert!(repo_path.exists());
        assert!(
            count_yaml_files(&repo_path) > 0,
            "There should be at least one `.yaml` file in the repo"
        );
        if let Some(file_to_check) = file_to_check {
            let file_path = repo_path.join(file_to_check);
            assert!(file_path.exists());
        }
        // Simulate a virtual directory going out of scope.
        drop(repo);
        // The temporary directory should be deleted automatically.
        assert!(!repo_path.exists());
    }

    #[test]
    #[cfg(feature = "remote")]
    fn test_semconv_registry_git_repo() {
        install_test_crypto_provider();
        let registry_path = VirtualDirectoryPath::GitRepo {
            // This git repo is expected to be available.
            url: "https://github.com/open-telemetry/semantic-conventions.git".to_owned(),
            sub_folder: Some("model".to_owned()),
            refspec: Some(String::from("v1.26.0")),
        };
        check_archive(registry_path, Some("general.yaml"));
    }

    #[test]
    #[cfg(feature = "remote")]
    fn test_semconv_registry_git_repo_with_commit_sha() {
        install_test_crypto_provider();
        // Regression test for the panic that occurred when a refspec is a raw
        // commit SHA (rather than a branch/tag): `with_ref_name` panics on object
        // IDs, so SHAs must go through the `checkout_sha` path instead.
        //
        // `9adff43…` is the commit tagged `v1.26.0`, an ancestor of the default
        // branch, so a full clone fetches it and `checkout_sha` can resolve it.
        let registry_path = VirtualDirectoryPath::GitRepo {
            url: "https://github.com/open-telemetry/semantic-conventions.git".to_owned(),
            sub_folder: Some("model".to_owned()),
            refspec: Some(String::from("9adff435c76ea3b8cba89babefc832d3dd3c1ab9")),
        };
        check_archive(registry_path, Some("general.yaml"));
    }

    #[test]
    #[cfg(feature = "remote")]
    fn test_semconv_registry_git_repo_with_nonexistent_commit_sha() {
        install_test_crypto_provider();
        // A well-formed SHA that does not exist in the repo must fail gracefully
        // (a `GitError`, not a panic) when `checkout_sha` cannot resolve it.
        let url = "https://github.com/open-telemetry/semantic-conventions.git".to_owned();
        let registry_path = VirtualDirectoryPath::GitRepo {
            url: url.clone(),
            sub_folder: Some("model".to_owned()),
            refspec: Some(String::from("0000000000000000000000000000000000000000")),
        };
        let repo = VirtualDirectoryLoader::default().open(&registry_path);
        assert!(matches!(repo, Err(GitError { repo_url, .. }) if repo_url == url));
    }

    #[test]
    #[cfg(feature = "remote")]
    fn test_semconv_registry_git_repo_with_invalid_refspec() {
        install_test_crypto_provider();
        // This git repo is expected to be available.
        let url = "https://github.com/open-telemetry/semantic-conventions.git".to_owned();
        let registry_path = VirtualDirectoryPath::GitRepo {
            url: url.clone(),
            sub_folder: Some("model".to_owned()),
            refspec: Some(String::from("invalid")),
        };
        let repo = VirtualDirectoryLoader::default().open(&registry_path);
        assert!(repo.is_err());
        assert!(matches!(repo, Err(GitError { repo_url, .. }) if repo_url == url ));
    }

    #[test]
    #[cfg(feature = "archives")]
    fn test_semconv_registry_local_tar_gz_archive() {
        let registry_path = "../../test_data/semantic-conventions-1.26.0.tar.gz[model]"
            .parse::<VirtualDirectoryPath>()
            .unwrap();
        check_archive(registry_path, Some("general.yaml"));
    }

    #[test]
    #[cfg(feature = "archives")]
    fn test_semconv_registry_local_zip_archive() {
        let registry_path = "../../test_data/semantic-conventions-1.26.0.zip[model]"
            .parse::<VirtualDirectoryPath>()
            .unwrap();
        check_archive(registry_path, Some("general.yaml"));
    }

    #[test]
    #[cfg(feature = "archives")]
    fn test_zip_archive_rejects_inconsistent_headers_before_writing() {
        use crate::Error::InvalidRegistryArchive;
        use std::fs::{read, write, File};
        use std::io::{Cursor, Write};
        use zip::write::SimpleFileOptions;
        use zip::{CompressionMethod, ZipWriter};

        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .start_file(
                "registry/safe.yaml",
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
            )
            .unwrap();
        writer.write_all(b"untrusted content").unwrap();
        let mut archive_bytes = writer.finish().unwrap().into_inner();

        // Reproduce ZIP cloaking by changing only the central directory filename.
        let central_header = archive_bytes
            .windows(4)
            .position(|bytes| bytes == b"PK\x01\x02")
            .unwrap();
        let filename_start = central_header + 46;
        archive_bytes[filename_start..filename_start + b"registry/evil.yaml".len()]
            .copy_from_slice(b"registry/evil.yaml");

        let archive_dir = tempfile::tempdir().unwrap();
        let archive_path = archive_dir.path().join("inconsistent.zip");
        write(&archive_path, archive_bytes).unwrap();

        let output_dir = tempfile::tempdir().unwrap();
        let existing_file = output_dir.path().join("evil.yaml");
        write(&existing_file, b"existing content").unwrap();

        let result = VirtualDirectoryLoader::unpack_zip(
            "inconsistent.zip",
            File::open(archive_path).unwrap(),
            output_dir.path(),
            None,
        );

        assert!(matches!(result, Err(InvalidRegistryArchive { .. })));
        assert_eq!(read(existing_file).unwrap(), b"existing content");
        assert!(!output_dir.path().join("safe.yaml").exists());
    }

    #[test]
    #[cfg(all(feature = "remote", feature = "archives"))]
    fn test_semconv_registry_remote_tar_gz_archive() {
        let server = ServeStaticFiles::from("tests/test_data").unwrap();
        let registry_path = format!(
            "{}[model]",
            server.relative_path_to_url("semconv_registry_v1.26.0.tar.gz")
        )
        .parse::<VirtualDirectoryPath>()
        .unwrap();
        check_archive(registry_path, Some("general.yaml"));
    }

    #[test]
    #[cfg(all(feature = "remote", feature = "archives"))]
    fn test_semconv_registry_remote_zip_archive() {
        let server = ServeStaticFiles::from("tests/test_data").unwrap();
        let registry_path = format!(
            "{}[model]",
            server.relative_path_to_url("semconv_registry_v1.26.0.zip")
        )
        .parse::<VirtualDirectoryPath>()
        .unwrap();
        check_archive(registry_path, Some("general.yaml"));
    }

    #[test]
    fn test_git_credentials_flag() {
        use super::{enable_git_credentials, is_git_credentials_enabled, ALLOW_GIT_CREDENTIALS};

        // Reset to known state (tests may run in any order)
        ALLOW_GIT_CREDENTIALS.store(false, std::sync::atomic::Ordering::Relaxed);

        assert!(!is_git_credentials_enabled());
        enable_git_credentials();
        assert!(is_git_credentials_enabled());

        // Reset for other tests
        ALLOW_GIT_CREDENTIALS.store(false, std::sync::atomic::Ordering::Relaxed);
    }

    /// Tests that remote archive downloads work with and without Bearer auth.
    #[test]
    #[cfg(all(feature = "remote", feature = "archives"))]
    fn test_remote_archive_auth() {
        use crate::http_auth::{AuthMatchRule, HttpAuthResolver, TokenSource};
        use crate::test::ServeStaticFilesWithAuth;

        let token = "secret-test-token";
        let server = ServeStaticFilesWithAuth::from("tests/test_data", token)
            .expect("failed to start auth server");
        let url = server.relative_path_to_url("semconv_registry_v1.26.0.tar.gz");
        let registry_path = format!("{url}[model]")
            .parse::<VirtualDirectoryPath>()
            .expect("failed to parse registry path");

        // No rule matches → no auth → server rejects.
        let result = VirtualDirectoryLoader::new()
            .with_auth(HttpAuthResolver::empty())
            .open(&registry_path);
        assert!(
            result.is_err(),
            "expected error when no auth resolver rule matches"
        );

        // Rule matches and materializes the correct token → download succeeds.
        let resolver = HttpAuthResolver::new(vec![AuthMatchRule {
            url_prefix: server.base_url(),
            name: None,
            source: TokenSource::Token(token.to_owned()),
        }]);
        check_archive_with_auth(registry_path, Some("general.yaml"), &resolver);
    }

    #[test]
    fn test_remote_file_parsing() {
        // A URL without .git, .zip, or .tar.gz suffix should be parsed as RemoteFile
        let path_str = "https://example.com/registry/manifest.yaml";
        let path: VirtualDirectoryPath = path_str.parse().expect("failed to parse");
        assert!(
            matches!(&path, VirtualDirectoryPath::RemoteFile { url } if url == path_str),
            "Expected RemoteFile, got {path:?}"
        );
        assert_eq!(path.to_string(), path_str);

        // GitHub API release asset URL
        let path_str = "https://api.github.com/repos/org/repo/releases/assets/12345678";
        let path: VirtualDirectoryPath = path_str.parse().expect("failed to parse");
        assert!(
            matches!(&path, VirtualDirectoryPath::RemoteFile { url } if url == path_str),
            "Expected RemoteFile, got {path:?}"
        );

        // .git suffix should still be GitRepo
        let path_str = "https://github.com/org/repo.git";
        let path: VirtualDirectoryPath = path_str.parse().expect("failed to parse");
        assert!(
            matches!(&path, VirtualDirectoryPath::GitRepo { .. }),
            "Expected GitRepo, got {path:?}"
        );

        // A `@refspec` without `.git` is still a git repo.
        let path: VirtualDirectoryPath = "https://github.com/org/repo@v1.0.0"
            .parse()
            .expect("failed to parse");
        assert!(
            matches!(
                &path,
                VirtualDirectoryPath::GitRepo { url, refspec: Some(r), sub_folder: None }
                    if url == "https://github.com/org/repo" && r == "v1.0.0"
            ),
            "Expected GitRepo with refspec, got {path:?}"
        );

        // A `[sub_folder]` without `.git` is still a git repo.
        let path: VirtualDirectoryPath = "https://github.com/org/repo[model]"
            .parse()
            .expect("failed to parse");
        assert!(
            matches!(
                &path,
                VirtualDirectoryPath::GitRepo { url, refspec: None, sub_folder: Some(s) }
                    if url == "https://github.com/org/repo" && s == "model"
            ),
            "Expected GitRepo with sub_folder, got {path:?}"
        );

        // Both refspec and sub_folder, no `.git` — still a git repo.
        let path: VirtualDirectoryPath = "https://github.com/org/repo@v1.0.0[model]"
            .parse()
            .expect("failed to parse");
        assert!(
            matches!(
                &path,
                VirtualDirectoryPath::GitRepo { url, refspec: Some(r), sub_folder: Some(s) }
                    if url == "https://github.com/org/repo" && r == "v1.0.0" && s == "model"
            ),
            "Expected GitRepo with refspec and sub_folder, got {path:?}"
        );
    }

    #[test]
    #[cfg(feature = "remote")]
    fn test_remote_file_download() {
        let server = ServeStaticFiles::from("tests/test_data").expect("failed to start server");
        let url = server.relative_path_to_url("file_a.yaml");
        let vdir_path = VirtualDirectoryPath::RemoteFile { url };
        let vdir = VirtualDirectoryLoader::default()
            .open(&vdir_path)
            .expect("failed to download remote file");
        let content = std::fs::read_to_string(vdir.path()).expect("failed to read downloaded file");
        assert_eq!(content, "file: A");
    }

    #[test]
    #[cfg(feature = "remote")]
    fn test_parse_github_release_url() {
        use super::parse_github_release_url;

        // Canonical browser-style release asset URL.
        assert_eq!(
            parse_github_release_url(
                "https://github.com/owner/repo/releases/download/v1.0.0/manifest.yaml"
            ),
            Some(("owner", "repo", "v1.0.0", "manifest.yaml"))
        );

        // Filename containing a slash is preserved intact (splitn keeps the tail).
        assert_eq!(
            parse_github_release_url("https://github.com/o/r/releases/download/tag/sub/file.yaml"),
            Some(("o", "r", "tag", "sub/file.yaml"))
        );

        // Non-GitHub host passes through.
        assert_eq!(
            parse_github_release_url("https://example.com/owner/repo/releases/download/v1/f"),
            None
        );

        // GitHub URL that isn't a release asset download.
        assert_eq!(
            parse_github_release_url("https://github.com/owner/repo/blob/main/README.md"),
            None
        );

        // Too few path segments.
        assert_eq!(
            parse_github_release_url("https://github.com/owner/repo/releases/download/v1"),
            None
        );

        // Already-resolved API URL passes through (not a browser URL).
        assert_eq!(
            parse_github_release_url(
                "https://api.github.com/repos/owner/repo/releases/assets/12345"
            ),
            None
        );
    }

    #[test]
    #[cfg(feature = "remote")]
    fn test_normalize_github_url_passthrough() {
        use super::normalize_github_url;
        use crate::http_auth::HttpAuthResolver;

        let auth = HttpAuthResolver::empty();
        // Non-matching URLs must not trigger network calls and must come back unchanged.
        for url in [
            "https://example.com/file.yaml",
            "https://github.com/owner/repo/blob/main/README.md",
            "https://api.github.com/repos/owner/repo/releases/assets/12345",
            "http://127.0.0.1:8080/manifest.yaml",
        ] {
            assert_eq!(
                normalize_github_url(url, &auth).expect("should pass through"),
                url
            );
        }
    }

    #[test]
    #[cfg(feature = "remote")]
    fn test_normalize_github_url_resolves_asset() {
        use super::normalize_github_url_with_api_base;
        use crate::http_auth::HttpAuthResolver;
        use crate::test::{MockGitHubApi, MockRelease};

        let api = MockGitHubApi::start(vec![MockRelease {
            owner: "owner_a".to_owned(),
            repo: "repo_a".to_owned(),
            tag: "v1.0.0".to_owned(),
            assets: vec![
                ("manifest.yaml".to_owned(), b"manifest body".to_vec()),
                ("resolved.yaml".to_owned(), b"resolved body".to_vec()),
            ],
        }])
        .expect("mock API failed to start");

        let browser_url =
            "https://github.com/owner_a/repo_a/releases/download/v1.0.0/manifest.yaml";
        let auth = HttpAuthResolver::empty();
        let resolved = normalize_github_url_with_api_base(browser_url, &api.base_url(), &auth)
            .expect("normalize should succeed");
        assert_eq!(resolved, format!("{}/assets/manifest.yaml", api.base_url()));
    }

    #[test]
    #[cfg(feature = "remote")]
    fn test_normalize_github_url_caches_release() {
        use super::normalize_github_url_with_api_base;
        use crate::http_auth::HttpAuthResolver;
        use crate::test::{MockGitHubApi, MockRelease};

        let api = MockGitHubApi::start(vec![MockRelease {
            owner: "owner_b".to_owned(),
            repo: "repo_b".to_owned(),
            tag: "v2.0.0".to_owned(),
            assets: vec![
                ("manifest.yaml".to_owned(), b"m".to_vec()),
                ("resolved.yaml".to_owned(), b"r".to_vec()),
            ],
        }])
        .expect("mock API failed to start");

        let auth = HttpAuthResolver::empty();
        // Two different assets from the same release should hit the tags endpoint once.
        for filename in ["manifest.yaml", "resolved.yaml"] {
            let url =
                format!("https://github.com/owner_b/repo_b/releases/download/v2.0.0/{filename}");
            _ = normalize_github_url_with_api_base(&url, &api.base_url(), &auth)
                .expect("normalize should succeed");
        }
        assert_eq!(
            api.request_count(),
            1,
            "release metadata should be cached across asset lookups"
        );
    }

    #[test]
    #[cfg(feature = "remote")]
    fn test_normalize_github_url_missing_asset() {
        use super::normalize_github_url_with_api_base;
        use crate::http_auth::HttpAuthResolver;
        use crate::test::{MockGitHubApi, MockRelease};
        use crate::Error::RemoteFileDownloadFailed;

        let api = MockGitHubApi::start(vec![MockRelease {
            owner: "owner_c".to_owned(),
            repo: "repo_c".to_owned(),
            tag: "v3.0.0".to_owned(),
            assets: vec![("manifest.yaml".to_owned(), b"m".to_vec())],
        }])
        .expect("mock API failed to start");

        let browser_url = "https://github.com/owner_c/repo_c/releases/download/v3.0.0/missing.yaml";
        let auth = HttpAuthResolver::empty();
        let err = normalize_github_url_with_api_base(browser_url, &api.base_url(), &auth)
            .expect_err("missing asset should error");
        assert!(
            matches!(&err, RemoteFileDownloadFailed { error, .. } if error.contains("missing.yaml")),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    #[cfg(feature = "remote")]
    fn test_normalize_github_url_api_404() {
        use super::normalize_github_url_with_api_base;
        use crate::http_auth::HttpAuthResolver;
        use crate::test::{MockGitHubApi, MockRelease};
        use crate::Error::RemoteFileDownloadFailed;

        // Mock serves a release for a different tag, so the requested tag 404s.
        let api = MockGitHubApi::start(vec![MockRelease {
            owner: "owner_d".to_owned(),
            repo: "repo_d".to_owned(),
            tag: "v4.0.0".to_owned(),
            assets: vec![("manifest.yaml".to_owned(), b"m".to_vec())],
        }])
        .expect("mock API failed to start");

        let browser_url =
            "https://github.com/owner_d/repo_d/releases/download/nonexistent/manifest.yaml";
        let auth = HttpAuthResolver::empty();
        let err = normalize_github_url_with_api_base(browser_url, &api.base_url(), &auth)
            .expect_err("unknown tag should error");
        assert!(
            matches!(&err, RemoteFileDownloadFailed { error, .. } if error.contains("GitHub API request failed")),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    #[cfg(feature = "remote")]
    fn test_find_asset_url() {
        use super::find_asset_url;
        use crate::Error::RemoteFileDownloadFailed;

        let release = serde_json::json!({
            "assets": [
                { "name": "manifest.yaml", "url": "https://api.github.com/a/1" },
                { "name": "resolved.yaml", "url": "https://api.github.com/a/2" },
            ]
        });

        assert_eq!(
            find_asset_url(&release, "manifest.yaml", "v1", "orig").expect("found"),
            "https://api.github.com/a/1"
        );

        // Asset missing.
        let err = find_asset_url(&release, "missing.yaml", "v1", "orig").expect_err("not found");
        assert!(
            matches!(&err, RemoteFileDownloadFailed { error, .. } if error.contains("missing.yaml") && error.contains("v1"))
        );

        // Release has no `assets` array.
        let empty = serde_json::json!({});
        let err = find_asset_url(&empty, "manifest.yaml", "v1", "orig").expect_err("no assets");
        assert!(
            matches!(&err, RemoteFileDownloadFailed { error, .. } if error.contains("no assets"))
        );

        // Asset entry missing `url`.
        let no_url = serde_json::json!({ "assets": [{ "name": "manifest.yaml" }] });
        let err = find_asset_url(&no_url, "manifest.yaml", "v1", "orig").expect_err("missing url");
        assert!(matches!(&err, RemoteFileDownloadFailed { error, .. } if error.contains("'url'")));
    }

    #[test]
    #[cfg(feature = "remote")]
    fn test_is_commit_sha() {
        use super::is_commit_sha;

        // Valid SHA-1 (40 hex chars)
        assert!(is_commit_sha("d84341cf20a1fef1a833ef44d318c41a770e6e64"));
        assert!(is_commit_sha("0000000000000000000000000000000000000000"));
        assert!(is_commit_sha("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"));
        // 64 hex chars (SHA-256). gix is built with the `sha1` feature only.
        // If gix gains SHA-256 support this should flip.
        assert!(!is_commit_sha(
            "d84341cf20a1fef1a833ef44d318c41a770e6e64d84341cf20a1fef1a833ef44"
        ));

        // Too short / too long
        assert!(!is_commit_sha("d84341cf"));
        assert!(!is_commit_sha("d84341cf20a1fef1a833ef44d318c41a770e6e6")); // 39 chars
        assert!(!is_commit_sha("d84341cf20a1fef1a833ef44d318c41a770e6e640")); // 41 chars

        // Non-hex characters
        assert!(!is_commit_sha("g84341cf20a1fef1a833ef44d318c41a770e6e64"));

        // Symbolic refs
        assert!(!is_commit_sha("main"));
        assert!(!is_commit_sha("v1.0.0"));
        assert!(!is_commit_sha("refs/heads/main"));
    }

    #[test]
    #[cfg(feature = "archives")]
    fn test_tar_gz_skips_badly_behaved_entries() {
        use flate2::write::GzEncoder;
        use flate2::Compression;
        use std::fs::File;

        fn append_raw_tar_entry(
            builder: &mut tar::Builder<GzEncoder<File>>,
            raw_path: &[u8],
            entry_type: tar::EntryType,
            link_target: Option<&[u8]>,
            data: &[u8],
        ) {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_entry_type(entry_type);
            header.set_mode(0o644);
            // Write raw_path directly into the tar header name field (bytes 0..100)
            // to bypass tar::Header::set_path's client-side `..` validation.
            let name_field = &mut header.as_mut_bytes()[..100];
            name_field.fill(0);
            name_field[..raw_path.len()].copy_from_slice(raw_path);
            if let Some(target) = link_target {
                let link_field = &mut header.as_mut_bytes()[157..257];
                link_field.fill(0);
                link_field[..target.len()].copy_from_slice(target);
            }
            header.set_cksum();
            builder
                .append(&header, data)
                .expect("failed to append raw tar entry");
        }

        let tmp_dir = tempfile::tempdir().expect("failed to create temp dir");
        let archive_path = tmp_dir.path().join("badly_behaved.tar.gz");
        {
            let file = File::create(&archive_path).expect("failed to create tar.gz");
            let enc = GzEncoder::new(file, Compression::default());
            let mut builder = tar::Builder::new(enc);

            // 1. Well-behaved file inside the top-level archive folder.
            append_raw_tar_entry(
                &mut builder,
                b"archive-root/good.yaml",
                tar::EntryType::Regular,
                None,
                b"file: good\n",
            );

            // 2. Parent directory traversal attempting to escape the unpack dir.
            append_raw_tar_entry(
                &mut builder,
                b"archive-root/../escaped.yaml",
                tar::EntryType::Regular,
                None,
                b"file: escaped\n",
            );

            // 3. Parent directory traversal staying within the unpack dir.
            append_raw_tar_entry(
                &mut builder,
                b"archive-root/sub/../dotdot_inside.yaml",
                tar::EntryType::Regular,
                None,
                b"file: dotdot_inside\n",
            );

            // 4. Absolute / root path entry.
            append_raw_tar_entry(
                &mut builder,
                b"/archive-root/root_path.yaml",
                tar::EntryType::Regular,
                None,
                b"file: root_path\n",
            );

            // 5. Symbolic link entry.
            append_raw_tar_entry(
                &mut builder,
                b"archive-root/symlink.yaml",
                tar::EntryType::Symlink,
                Some(b"good.yaml"),
                b"",
            );

            // 6. Hard link entry.
            append_raw_tar_entry(
                &mut builder,
                b"archive-root/hardlink.yaml",
                tar::EntryType::Link,
                Some(b"archive-root/good.yaml"),
                b"",
            );

            builder.finish().expect("failed to finish tar builder");
        }

        let vdir_path: VirtualDirectoryPath = archive_path
            .to_str()
            .expect("valid utf-8 path")
            .parse()
            .expect("failed to parse archive vdir path");

        if let Some(home) = std::env::home_dir() {
            _ = std::fs::remove_file(home.join(".weaver/vdir_cache/escaped.yaml"));
        }

        let vdir = VirtualDirectoryLoader::default()
            .open(&vdir_path)
            .expect("failed to unpack archive");
        let unpacked_root = vdir.path();

        // The well-behaved file must exist.
        assert!(
            unpacked_root.join("good.yaml").exists(),
            "expected good.yaml to be unpacked"
        );

        // None of the badly-behaved entries may exist inside or outside the unpacked root.
        assert!(
            !unpacked_root
                .parent()
                .expect("unpacked root has parent")
                .join("escaped.yaml")
                .exists(),
            "parent traversal entry must not escape unpacked root"
        );
        assert!(
            !unpacked_root.join("escaped.yaml").exists(),
            "escaped.yaml must not exist in unpacked root"
        );
        assert!(
            !unpacked_root.join("dotdot_inside.yaml").exists(),
            "`..` entry must be skipped even if it resolves inside unpacked root"
        );
        assert!(
            !unpacked_root.join("root_path.yaml").exists(),
            "root path entry must be skipped"
        );
        assert!(
            !unpacked_root
                .join("archive-root")
                .join("root_path.yaml")
                .exists(),
            "root path entry must not treat `/` as the stripped top-level folder"
        );
        assert!(
            !unpacked_root.join("symlink.yaml").exists()
                && unpacked_root
                    .join("symlink.yaml")
                    .symlink_metadata()
                    .is_err(),
            "symlink entry must be skipped"
        );
        assert!(
            !unpacked_root.join("hardlink.yaml").exists()
                && unpacked_root
                    .join("hardlink.yaml")
                    .symlink_metadata()
                    .is_err(),
            "hardlink entry must be skipped"
        );
    }

    #[test]
    #[cfg(feature = "archives")]
    fn test_zip_archive_enforces_uncompressed_byte_limit() {
        use crate::Error::InvalidRegistryArchive;
        use std::fs::File;
        use std::io::Write;
        use zip::write::SimpleFileOptions;
        use zip::{CompressionMethod, ZipWriter};

        let tmp_dir = tempfile::tempdir().unwrap();
        let archive_path = tmp_dir.path().join("bounded.zip");
        {
            let file = File::create(&archive_path).unwrap();
            let mut writer = ZipWriter::new(file);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            writer.start_file("root/a.yaml", opts).unwrap();
            writer.write_all(&[b'a'; 64]).unwrap();
            writer.start_file("root/b.yaml", opts).unwrap();
            writer.write_all(&[b'b'; 64]).unwrap();
            _ = writer.finish().unwrap();
        }

        // Exact limit succeeds.
        let out_ok = tempfile::tempdir().unwrap();
        VirtualDirectoryLoader::unpack_zip_with_limits(
            "bounded.zip",
            File::open(&archive_path).unwrap(),
            out_ok.path(),
            None,
            Some(10),
            Some(128),
        )
        .expect("exact byte limit should succeed");
        assert!(out_ok.path().join("a.yaml").exists());
        assert!(out_ok.path().join("b.yaml").exists());

        // Unlimited mode (`None`) succeeds without byte or entry cap.
        let out_unlimited = tempfile::tempdir().unwrap();
        VirtualDirectoryLoader::unpack_zip_with_limits(
            "bounded.zip",
            File::open(&archive_path).unwrap(),
            out_unlimited.path(),
            None,
            None,
            None,
        )
        .expect("unlimited zip extraction should succeed");
        assert!(out_unlimited.path().join("a.yaml").exists());
        assert!(out_unlimited.path().join("b.yaml").exists());

        // One byte under fails with actionable hint.
        let out_err = tempfile::tempdir().unwrap();
        let err = VirtualDirectoryLoader::unpack_zip_with_limits(
            "bounded.zip",
            File::open(&archive_path).unwrap(),
            out_err.path(),
            None,
            Some(10),
            Some(127),
        )
        .expect_err("exceeding byte limit should fail");
        assert!(
            matches!(&err, InvalidRegistryArchive { error, .. } if error.contains("uncompressed size limit") && error.contains("--vdir-max-size")),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    #[cfg(feature = "archives")]
    fn test_zip_archive_enforces_file_count_limit() {
        use crate::Error::InvalidRegistryArchive;
        use std::fs::File;
        use std::io::Write;
        use zip::write::SimpleFileOptions;
        use zip::ZipWriter;

        let tmp_dir = tempfile::tempdir().unwrap();
        let archive_path = tmp_dir.path().join("many.zip");
        {
            let file = File::create(&archive_path).unwrap();
            let mut writer = ZipWriter::new(file);
            for i in 0..3 {
                writer
                    .start_file(format!("root/f{i}.yaml"), SimpleFileOptions::default())
                    .unwrap();
                writer.write_all(b"k: v\n").unwrap();
            }
            _ = writer.finish().unwrap();
        }

        let out_ok = tempfile::tempdir().unwrap();
        VirtualDirectoryLoader::unpack_zip_with_limits(
            "many.zip",
            File::open(&archive_path).unwrap(),
            out_ok.path(),
            None,
            Some(3),
            Some(1024),
        )
        .expect("exact entry count limit should succeed");

        let out_unlimited = tempfile::tempdir().unwrap();
        VirtualDirectoryLoader::unpack_zip_with_limits(
            "many.zip",
            File::open(&archive_path).unwrap(),
            out_unlimited.path(),
            None,
            None,
            None,
        )
        .expect("unlimited entry count should succeed");

        let out_err = tempfile::tempdir().unwrap();
        let err = VirtualDirectoryLoader::unpack_zip_with_limits(
            "many.zip",
            File::open(&archive_path).unwrap(),
            out_err.path(),
            None,
            Some(2),
            Some(1024),
        )
        .expect_err("exceeding entry count limit should fail");
        assert!(
            matches!(&err, InvalidRegistryArchive { error, .. } if error.contains("maximum entry count") && error.contains("--vdir-max-archive-files")),
            "unexpected error: {err:?}"
        );
    }

    /// Every entry is opened before the sub-folder filter runs, so an unsupported
    /// compression method anywhere in the archive breaks loading any sub-folder.
    #[test]
    #[cfg(feature = "archives")]
    fn test_zip_sub_folder_with_mixed_compression_methods() {
        use std::fs::File;
        use std::io::Write;
        use zip::write::SimpleFileOptions;
        use zip::{CompressionMethod, ZipWriter};

        let tmp_dir = tempfile::tempdir().unwrap();
        let archive_path = tmp_dir.path().join("bundle.zip");
        {
            let file = File::create(&archive_path).unwrap();
            let mut writer = ZipWriter::new(file);
            let deflated =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            writer.start_file("root/model/a.yaml", deflated).unwrap();
            writer.write_all(b"k: v\n").unwrap();
            for (name, method) in [
                ("root/docs/bzip2.md", CompressionMethod::Bzip2),
                ("root/docs/xz.md", CompressionMethod::Xz),
                ("root/docs/zstd.md", CompressionMethod::Zstd),
            ] {
                writer
                    .start_file(
                        name,
                        SimpleFileOptions::default().compression_method(method),
                    )
                    .unwrap();
                writer.write_all(b"# doc\n").unwrap();
            }
            _ = writer.finish().unwrap();
        }

        let out = tempfile::tempdir().unwrap();
        VirtualDirectoryLoader::unpack_zip_with_limits(
            "bundle.zip",
            File::open(&archive_path).unwrap(),
            out.path(),
            Some(&"model".to_owned()),
            None,
            None,
        )
        .expect("sub-folder should load despite other compression methods in the archive");
        assert!(out.path().join("a.yaml").exists());
        assert!(!out.path().join("bzip2.md").exists());
    }

    #[test]
    #[cfg(feature = "archives")]
    fn test_tar_gz_enforces_uncompressed_byte_limit() {
        use crate::Error::InvalidRegistryArchive;
        use flate2::write::GzEncoder;
        use flate2::Compression;
        use std::fs::File;

        let tmp_dir = tempfile::tempdir().unwrap();
        let archive_path = tmp_dir.path().join("bounded.tar.gz");
        {
            let file = File::create(&archive_path).unwrap();
            let enc = GzEncoder::new(file, Compression::default());
            let mut builder = tar::Builder::new(enc);
            let data = vec![b'x'; 2048];
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, "root/big.yaml", data.as_slice())
                .unwrap();
            builder.finish().unwrap();
        }

        // Exact tar stream size (512 header + 2048 data + 1024 EOF = 3584 bytes) succeeds.
        let out_ok = tempfile::tempdir().unwrap();
        VirtualDirectoryLoader::unpack_tar_gz_with_limits(
            "bounded.tar.gz",
            File::open(&archive_path).unwrap(),
            out_ok.path(),
            None,
            Some(10),
            Some(3584),
        )
        .expect("exact tar stream byte limit should succeed");
        assert!(out_ok.path().join("big.yaml").exists());

        // Unlimited mode (`None`) succeeds.
        let out_unlimited = tempfile::tempdir().unwrap();
        VirtualDirectoryLoader::unpack_tar_gz_with_limits(
            "bounded.tar.gz",
            File::open(&archive_path).unwrap(),
            out_unlimited.path(),
            None,
            None,
            None,
        )
        .expect("unlimited tar.gz extraction should succeed");
        assert!(out_unlimited.path().join("big.yaml").exists());

        // Tighter limit rejects via BoundedReader when tar headers + payload exceed limit.
        let out_err = tempfile::tempdir().unwrap();
        let err = VirtualDirectoryLoader::unpack_tar_gz_with_limits(
            "bounded.tar.gz",
            File::open(&archive_path).unwrap(),
            out_err.path(),
            None,
            Some(10),
            Some(2048),
        )
        .expect_err("exceeding tar stream byte limit should fail");
        assert!(
            matches!(&err, InvalidRegistryArchive { error, .. } if error.contains("uncompressed size limit") && error.contains("--vdir-max-size")),
            "unexpected error: {err:?}"
        );

        // Even tighter limit triggers the upfront entry size check before writing.
        let out_fast_fail = tempfile::tempdir().unwrap();
        let err_fast = VirtualDirectoryLoader::unpack_tar_gz_with_limits(
            "bounded.tar.gz",
            File::open(&archive_path).unwrap(),
            out_fast_fail.path(),
            None,
            Some(10),
            Some(1024),
        )
        .expect_err("entry larger than limit should fail");
        assert!(
            matches!(&err_fast, InvalidRegistryArchive { error, .. } if error.contains("uncompressed size limit") && error.contains("--vdir-max-size")),
            "unexpected error: {err_fast:?}"
        );
        assert!(!out_fast_fail.path().join("big.yaml").exists());
    }

    #[test]
    #[cfg(feature = "archives")]
    fn test_tar_gz_enforces_file_count_limit() {
        use crate::Error::InvalidRegistryArchive;
        use flate2::write::GzEncoder;
        use flate2::Compression;
        use std::fs::File;

        let tmp_dir = tempfile::tempdir().unwrap();
        let archive_path = tmp_dir.path().join("many.tar.gz");
        {
            let file = File::create(&archive_path).unwrap();
            let enc = GzEncoder::new(file, Compression::default());
            let mut builder = tar::Builder::new(enc);
            for i in 0..3 {
                let data = b"k: v\n";
                let mut header = tar::Header::new_gnu();
                header.set_size(data.len() as u64);
                header.set_mode(0o644);
                header.set_cksum();
                builder
                    .append_data(&mut header, format!("root/f{i}.yaml"), &data[..])
                    .unwrap();
            }
            builder.finish().unwrap();
        }

        let out_ok = tempfile::tempdir().unwrap();
        VirtualDirectoryLoader::unpack_tar_gz_with_limits(
            "many.tar.gz",
            File::open(&archive_path).unwrap(),
            out_ok.path(),
            None,
            Some(3),
            Some(64 * 1024),
        )
        .expect("exact entry count limit should succeed");

        let out_unlimited = tempfile::tempdir().unwrap();
        VirtualDirectoryLoader::unpack_tar_gz_with_limits(
            "many.tar.gz",
            File::open(&archive_path).unwrap(),
            out_unlimited.path(),
            None,
            None,
            None,
        )
        .expect("unlimited tar.gz entry count should succeed");

        let out_err = tempfile::tempdir().unwrap();
        let err = VirtualDirectoryLoader::unpack_tar_gz_with_limits(
            "many.tar.gz",
            File::open(&archive_path).unwrap(),
            out_err.path(),
            None,
            Some(2),
            Some(64 * 1024),
        )
        .expect_err("exceeding entry count limit should fail");
        assert!(
            matches!(&err, InvalidRegistryArchive { error, .. } if error.contains("maximum entry count") && error.contains("--vdir-max-archive-files")),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    #[cfg(feature = "remote")]
    fn test_http_download_enforces_size_limit_with_content_length_and_chunked() {
        use super::download_to_file_with_limit;
        use crate::http_auth::HttpAuthResolver;
        use crate::Error::RemoteFileDownloadFailed;
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let port = listener.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            for stream in listener.incoming().take(6) {
                let mut stream = stream.expect("accept");
                let mut buf = [0u8; 1024];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                if req.starts_with("GET /fixed ") {
                    let body = b"0123456789abcdef"; // 16 bytes
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    stream.write_all(resp.as_bytes()).unwrap();
                    stream.write_all(body).unwrap();
                } else {
                    // Chunked response with no Content-Length (16 bytes total).
                    let resp = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n\
                                8\r\n01234567\r\n8\r\n89abcdef\r\n0\r\n\r\n";
                    stream.write_all(resp.as_bytes()).unwrap();
                }
            }
        });

        let tmp_dir = tempfile::tempdir().unwrap();
        let auth = HttpAuthResolver::empty();
        let make_err = |url: &str| {
            let u = url.to_owned();
            move |error: String| RemoteFileDownloadFailed {
                url: u.clone(),
                error,
            }
        };

        // 1. Fixed Content-Length at exact limit succeeds.
        let fixed_url = format!("http://127.0.0.1:{port}/fixed");
        let fixed_ok = tmp_dir.path().join("fixed_ok.bin");
        download_to_file_with_limit(&fixed_url, &fixed_ok, &auth, Some(16), make_err(&fixed_url))
            .expect("exact Content-Length limit should succeed");
        assert_eq!(std::fs::read(&fixed_ok).unwrap(), b"0123456789abcdef");

        // 2. Fixed Content-Length exceeding limit fails fast before creating file.
        let fixed_err = tmp_dir.path().join("fixed_err.bin");
        let err = download_to_file_with_limit(
            &fixed_url,
            &fixed_err,
            &auth,
            Some(15),
            make_err(&fixed_url),
        )
        .expect_err("Content-Length exceeding limit should fail");
        assert!(
            matches!(&err, RemoteFileDownloadFailed { error, .. } if error.contains("exceeds maximum allowed") && error.contains("--vdir-max-size")),
            "unexpected error: {err:?}"
        );
        assert!(!fixed_err.exists());

        // 3. Fixed Content-Length with unlimited (`None`) succeeds.
        let fixed_unlimited = tmp_dir.path().join("fixed_unlimited.bin");
        download_to_file_with_limit(
            &fixed_url,
            &fixed_unlimited,
            &auth,
            None,
            make_err(&fixed_url),
        )
        .expect("unlimited Content-Length download should succeed");
        assert_eq!(
            std::fs::read(&fixed_unlimited).unwrap(),
            b"0123456789abcdef"
        );

        // 4. Chunked body at exact limit succeeds.
        let chunked_url = format!("http://127.0.0.1:{port}/chunked");
        let chunked_ok = tmp_dir.path().join("chunked_ok.bin");
        download_to_file_with_limit(
            &chunked_url,
            &chunked_ok,
            &auth,
            Some(16),
            make_err(&chunked_url),
        )
        .expect("exact chunked limit should succeed");
        assert_eq!(std::fs::read(&chunked_ok).unwrap(), b"0123456789abcdef");

        // 5. Chunked body exceeding limit fails and cleans up partial file.
        let chunked_err = tmp_dir.path().join("chunked_err.bin");
        let err = download_to_file_with_limit(
            &chunked_url,
            &chunked_err,
            &auth,
            Some(15),
            make_err(&chunked_url),
        )
        .expect_err("chunked body exceeding limit should fail");
        assert!(
            matches!(&err, RemoteFileDownloadFailed { error, .. } if error.contains("exceeds maximum allowed") && error.contains("--vdir-max-size")),
            "unexpected error: {err:?}"
        );
        assert!(!chunked_err.exists());

        // 6. Chunked body with unlimited (`None`) succeeds.
        let chunked_unlimited = tmp_dir.path().join("chunked_unlimited.bin");
        download_to_file_with_limit(
            &chunked_url,
            &chunked_unlimited,
            &auth,
            None,
            make_err(&chunked_url),
        )
        .expect("unlimited chunked download should succeed");
        assert_eq!(
            std::fs::read(&chunked_unlimited).unwrap(),
            b"0123456789abcdef"
        );

        handle.join().unwrap();
    }

    #[test]
    fn test_limit_types_and_unified_vdir_limits() {
        use super::{
            ArchiveFileLimit, ByteSizeLimit, VdirLimits, DEFAULT_MAX_ARCHIVE_FILES,
            DEFAULT_MAX_VDIR_SIZE_BYTES,
        };

        let defaults = VdirLimits::default();
        assert_eq!(defaults.max_size_bytes, Some(DEFAULT_MAX_VDIR_SIZE_BYTES));
        assert_eq!(defaults.max_archive_files, Some(DEFAULT_MAX_ARCHIVE_FILES));

        // ByteSizeLimit parsing
        assert_eq!(
            "512".parse::<ByteSizeLimit>().unwrap().as_bytes(),
            Some(512)
        );
        assert_eq!(
            "512MiB".parse::<ByteSizeLimit>().unwrap().as_bytes(),
            Some(512 * 1024 * 1024)
        );
        assert_eq!(
            "2GiB".parse::<ByteSizeLimit>().unwrap().as_bytes(),
            Some(2 * 1024 * 1024 * 1024)
        );
        assert_eq!(
            "10MB".parse::<ByteSizeLimit>().unwrap().as_bytes(),
            Some(10_000_000)
        );
        assert_eq!(
            "unlimited".parse::<ByteSizeLimit>().unwrap().as_bytes(),
            None
        );
        assert_eq!(
            "UNLIMITED".parse::<ByteSizeLimit>().unwrap().as_bytes(),
            None
        );
        assert_eq!("none".parse::<ByteSizeLimit>().unwrap().as_bytes(), None);
        assert_eq!("0".parse::<ByteSizeLimit>().unwrap().as_bytes(), None);
        assert_eq!("0MiB".parse::<ByteSizeLimit>().unwrap().as_bytes(), None);
        assert!("invalid".parse::<ByteSizeLimit>().is_err());
        assert!("10XB".parse::<ByteSizeLimit>().is_err());
        assert!("-1".parse::<ByteSizeLimit>().is_err());

        // ArchiveFileLimit parsing
        assert_eq!(
            "50000".parse::<ArchiveFileLimit>().unwrap().as_count(),
            Some(50_000)
        );
        assert_eq!(
            "unlimited".parse::<ArchiveFileLimit>().unwrap().as_count(),
            None
        );
        assert_eq!("NONE".parse::<ArchiveFileLimit>().unwrap().as_count(), None);
        assert_eq!("0".parse::<ArchiveFileLimit>().unwrap().as_count(), None);
        assert!("abc".parse::<ArchiveFileLimit>().is_err());
        assert!("-5".parse::<ArchiveFileLimit>().is_err());
    }

    #[test]
    #[cfg(all(feature = "remote", feature = "archives"))]
    fn test_unified_vdir_limits_for_remote_archives() {
        use super::VdirLimits;
        use crate::http_auth::HttpAuthResolver;

        // Verify unified size limit enforces both HTTP download and archive extraction.
        let server = ServeStaticFiles::from("tests/test_data").unwrap();
        let remote_zip: VirtualDirectoryPath = format!(
            "{}[model]",
            server.relative_path_to_url("semconv_registry_v1.26.0.zip")
        )
        .parse()
        .unwrap();
        let too_small = VdirLimits {
            max_size_bytes: Some(1024),
            max_archive_files: Some(50_000),
        };
        let small_loader = VirtualDirectoryLoader::new().with_limits(too_small);
        assert_eq!(small_loader.limits(), too_small);
        assert!(small_loader.open(&remote_zip).is_err());
        assert!(small_loader.open_opt(None).unwrap().is_none());
        assert!(small_loader.open_opt(Some(&remote_zip)).is_err());

        let unlimited = VdirLimits {
            max_size_bytes: None,
            max_archive_files: None,
        };
        let unlimited_loader = VirtualDirectoryLoader::new()
            .with_auth(HttpAuthResolver::empty())
            .with_limits(unlimited);
        assert_eq!(unlimited_loader.limits(), unlimited);
        assert!(unlimited_loader.open(&remote_zip).is_ok());
        assert!(unlimited_loader
            .open_opt(Some(&remote_zip))
            .unwrap()
            .is_some());

        // Custom file count limit through VirtualDirectoryLoader
        let too_few_files = VdirLimits {
            max_size_bytes: None,
            max_archive_files: Some(1),
        };
        assert!(VirtualDirectoryLoader::new()
            .with_limits(too_few_files)
            .open(&remote_zip)
            .is_err());
    }
}
