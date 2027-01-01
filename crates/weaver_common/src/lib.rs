// SPDX-License-Identifier: Apache-2.0

#![doc = include_str!("../README.md")]

pub mod diagnostic;
pub mod error;
pub mod http_auth;
pub mod limits;
pub mod ordered_float;
pub mod result;
#[cfg(all(test, feature = "remote"))]
pub mod test;
pub mod vdir;

pub use limits::{CountLimit, DurationLimit};

use crate::diagnostic::{DiagnosticMessage, DiagnosticMessages};
use crate::error::{format_errors, WeaverError};
use crate::Error::CompoundError;
use miette::Diagnostic;
use serde::{Serialize, Serializer};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// All the errors emitted by this crate.
#[derive(thiserror::Error, Debug, Clone, PartialEq, Serialize, Diagnostic)]
#[non_exhaustive]
pub enum Error {
    /// Home directory not found.
    #[error("Home directory not found")]
    HomeDirNotFound,

    /// Cache directory not created.
    #[error("Cache directory not created: {message}")]
    CacheDirNotCreated {
        /// The error message
        message: String,
    },

    /// Git repo not created.
    #[error("Git repo `{repo_url}` not created: {message}")]
    GitRepoNotCreated {
        /// The git repo URL
        repo_url: String,
        /// The error message
        message: String,
    },

    /// A git error occurred.
    #[error("Git error occurred while cloning `{repo_url}`: {message}")]
    GitError {
        /// The git repo URL
        repo_url: String,
        /// The error message
        message: String,
    },

    /// The specified virtual directory requires a disabled Cargo feature.
    #[error("Virtual directory `{path}` requires feature `{feature}`")]
    FeatureRequired {
        /// The virtual directory path
        path: String,
        /// The feature that must be enabled
        feature: &'static str,
    },

    /// An invalid registry path.
    #[error("The registry path `{path}` is invalid: {error}")]
    InvalidRegistryPath {
        /// The registry path
        path: String,
        /// The error message
        error: String,
    },

    /// A virtual directory error.
    #[error("Virtual directory `{path}` is invalid: {error}")]
    InvalidVirtualDirectory {
        /// The virtual directory path
        path: String,
        /// The error message
        error: String,
    },

    /// An invalid registry archive.
    #[error("The registry archive `{archive}` is invalid: {error}")]
    InvalidRegistryArchive {
        /// The registry archive path
        archive: String,
        /// The error message
        error: String,
    },

    /// A remote file download failed.
    #[error("Failed to download remote file `{url}`: {error}")]
    RemoteFileDownloadFailed {
        /// The URL that was being downloaded
        url: String,
        /// The error message
        error: String,
    },

    /// An invalid registry archive.
    #[error("This archive `{archive}` is not supported. Supported formats are: .tar.gz, .zip")]
    UnsupportedRegistryArchive {
        /// The registry archive path
        archive: String,
    },

    /// A container for multiple errors.
    #[error("{:?}", format_errors(.0))]
    CompoundError(#[related] Vec<Error>),
}

impl WeaverError<Error> for Error {
    fn compound(errors: Vec<Error>) -> Error {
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

/// A logger implementation for the standard Rust `log` crate that can be used in tests.
/// This logger tracks warning and error counts and is thread-safe.
#[derive(Default, Clone)]
pub struct TestLog {
    warn_count: Arc<AtomicUsize>,
    error_count: Arc<AtomicUsize>,
}

impl TestLog {
    /// Creates a new test logger.
    #[must_use]
    pub fn new() -> Self {
        let testlog = TestLog {
            warn_count: Arc::new(AtomicUsize::new(0)),
            error_count: Arc::new(AtomicUsize::new(0)),
        };
        log::set_max_level(log::LevelFilter::Info);
        log::set_boxed_logger(Box::new(testlog.clone())).expect("Failed to set logger");
        testlog
    }

    /// Returns the number of warning messages logged.
    #[must_use]
    pub fn warn_count(&self) -> usize {
        self.warn_count.load(Ordering::Relaxed)
    }

    /// Returns the number of error messages logged.
    #[must_use]
    pub fn error_count(&self) -> usize {
        self.error_count.load(Ordering::Relaxed)
    }
}

impl log::Log for TestLog {
    fn enabled(&self, _metadata: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        match record.level() {
            log::Level::Warn => {
                _ = self.warn_count.fetch_add(1, Ordering::Relaxed);
            }
            log::Level::Error => {
                _ = self.error_count.fetch_add(1, Ordering::Relaxed);
            }
            _ => {}
        }

        // Print the log message to stderr
        std::io::stderr()
            .write_fmt(format_args!("{} - {}\n", record.level(), record.args()))
            .expect("Failed to write log message");
    }

    fn flush(&self) {}
}

/// A stored log record with all relevant information
#[derive(Debug, Clone)]
pub struct StoredRecord {
    /// The level of the log record
    pub level: log::Level,
    /// The target of the log record
    pub target: String,
    /// The message of the log record
    pub message: String,
}

/// A logger implementation for the standard Rust `log` crate that stores records in memory.
/// This logger keeps all logs in a vector for later inspection and is thread-safe.
#[derive(Default, Clone)]
pub struct MemLog {
    records: Arc<Mutex<Vec<StoredRecord>>>,
}

impl MemLog {
    /// Creates a new memory logger.
    #[must_use]
    pub fn new() -> Self {
        let memlog = MemLog {
            records: Arc::new(Mutex::new(Vec::new())),
        };
        log::set_max_level(log::LevelFilter::Info);
        log::set_boxed_logger(Box::new(memlog.clone())).expect("Failed to set logger");
        memlog
    }

    /// Returns all stored log records.
    #[must_use]
    pub fn records(&self) -> Vec<StoredRecord> {
        self.records.lock().expect("Failed to lock records").clone()
    }

    /// Returns the number of warning messages logged.
    #[must_use]
    pub fn warn_count(&self) -> usize {
        self.records
            .lock()
            .expect("Failed to lock records")
            .iter()
            .filter(|record| record.level == log::Level::Warn)
            .count()
    }

    /// Returns the number of error messages logged.
    #[must_use]
    pub fn error_count(&self) -> usize {
        self.records
            .lock()
            .expect("Failed to lock records")
            .iter()
            .filter(|record| record.level == log::Level::Error)
            .count()
    }
}

impl log::Log for MemLog {
    fn enabled(&self, _metadata: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        let stored_record = StoredRecord {
            level: record.level(),
            target: record.target().to_owned(),
            message: record.args().to_string(),
        };

        self.records
            .lock()
            .expect("Failed to lock records")
            .push(stored_record);
    }

    fn flush(&self) {}
}

/// Adds some success flare to text
pub fn success_flare<T: std::fmt::Display>(message: T) -> String {
    format!("\x1b[32m✔\x1b[0m {message}")
}
/// Logs a success message as info
pub fn log_success<T: std::fmt::Display>(message: T) {
    log::info!("{}", success_flare(message));
}

/// Adds some error flare to text
pub fn error_flare<T: std::fmt::Display>(message: T) -> String {
    format!("\x1b[31m✖\x1b[0m {message}")
}
/// Logs an error message as error
pub fn log_error<T: std::fmt::Display>(message: T) {
    log::error!("{}", error_flare(message));
}

/// Adds some info flare to text
pub fn info_flare<T: std::fmt::Display>(message: T) -> String {
    format!("\x1b[36mℹ\x1b[0m {message}")
}
/// Logs an info message as info
pub fn log_info<T: std::fmt::Display>(message: T) {
    log::info!("{}", info_flare(message));
}

/// Adds some warning flare to text
pub fn warn_flare<T: std::fmt::Display>(message: T) -> String {
    format!("\x1b[33m⚠\x1b[0m {message}")
}
/// Logs a warning message as warn
pub fn log_warn<T: std::fmt::Display>(message: T) {
    log::warn!("{}", warn_flare(message));
}

/// Types of path strings we can support.
pub enum PathType {
    /// A URL path, like http://server/
    URL,
    /// A relative path, like ../some-file
    RelativePath,
    /// An absolute path, like /my/file/location
    AbsolutePath,
    /// Weaver-special.  A reference to a file
    /// in a git repo or other.
    WeaverPath,
}

/// Returns the type of path we're dealing with.
#[must_use]
pub fn get_path_type(input: &str) -> PathType {
    match url::Url::parse(input) {
        Ok(_) => PathType::URL,
        Err(url::ParseError::RelativeUrlWithoutBase) => {
            let test_path = Path::new(input);
            if test_path.is_absolute() {
                PathType::AbsolutePath
            } else {
                PathType::RelativePath
            }
        }
        // TODO - we can learn more from error, we may be able
        // to determine if this is a git-relative path or
        // in-archive file reference.
        Err(_) => PathType::WeaverPath,
    }
}

/// Normalizes a filesystem path to use forward-slash (`/`) separators across platforms.
#[must_use]
pub fn normalize_path_separators<P: AsRef<Path>>(path: P) -> String {
    path.as_ref().to_string_lossy().replace('\\', "/")
}

/// Maps `entry_path` relative to `local_root` onto `base_repr`, normalizing path separators to `/`.
#[must_use]
pub fn map_relative_path<P: AsRef<Path>, Q: AsRef<Path>>(
    base_repr: &str,
    local_root: P,
    entry_path: Q,
) -> String {
    let base = base_repr.replace('\\', "/");
    let base = base.trim_end_matches('/');
    match entry_path.as_ref().strip_prefix(local_root.as_ref()) {
        Ok(rel) => {
            let rel_str = normalize_path_separators(rel);
            let rel_str = rel_str.trim_start_matches('/');
            if rel_str.is_empty() {
                base.to_owned()
            } else if base.is_empty() {
                rel_str.to_owned()
            } else {
                format!("{base}/{rel_str}")
            }
        }
        Err(_) => normalize_path_separators(entry_path),
    }
}

/// Serializes a filesystem path with forward-slash (`/`) separators for cross-platform consistency.
pub fn serialize_normalized_path<S: Serializer>(
    path: &Path,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&normalize_path_separators(path))
}

#[cfg(test)]
mod flare_tests {
    use super::*;

    #[test]
    fn test_flare_output() {
        assert_eq!(success_flare("ok"), "\x1b[32m✔\x1b[0m ok");
        assert_eq!(error_flare("bad"), "\x1b[31m✖\x1b[0m bad");
        assert_eq!(info_flare("note"), "\x1b[36mℹ\x1b[0m note");
        assert_eq!(warn_flare("careful"), "\x1b[33m⚠\x1b[0m careful");
    }
}

#[cfg(test)]
mod path_tests {
    use super::*;

    #[test]
    fn test_map_relative_path_normalizes_separators() {
        assert_eq!(
            map_relative_path(
                r"data\registry-test\registry\",
                Path::new("local/root"),
                Path::new("local/root/sub/metrics.yaml"),
            ),
            "data/registry-test/registry/sub/metrics.yaml"
        );
        assert_eq!(
            map_relative_path(
                "https://github.com/org/repo.git[model]/",
                Path::new("/tmp/clone/model"),
                Path::new("/tmp/clone/model/http/spans.yaml"),
            ),
            "https://github.com/org/repo.git[model]/http/spans.yaml"
        );
    }
}
