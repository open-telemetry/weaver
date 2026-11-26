// SPDX-License-Identifier: Apache-2.0

//! Manage command line arguments

use crate::diagnostic::DiagnosticCommand;
use crate::registry::RegistryCommand;
use crate::serve::ServeCommand;
use clap::{Args, Parser, Subcommand};
use std::path::PathBuf;
use weaver_common::vdir::{ArchiveFileLimit, ByteSizeLimit};
use weaver_common::CountLimit;

/// Command line arguments.
#[derive(Parser)]
#[command(
    author,
    version,
    about,
    long_about = None,
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct Cli {
    /// Turn debugging information on. Use twice (--debug --debug) for trace-level logs.
    #[arg(long, action = clap::ArgAction::Count, global = true)]
    pub debug: u8,

    /// Turn the quiet mode on (i.e., minimal output)
    #[arg(long, global = true)]
    pub quiet: bool,

    /// Enable the most recent validation rules for the semconv registry. It is recommended
    /// to enable this flag when checking a new registry.
    /// Note: `semantic_conventions` main branch should always enable this flag.
    #[arg(long, global = true)]
    pub future: bool,

    /// Allow git credential helpers when cloning registries from private repositories.
    /// By default, git operations are isolated and cannot access global git config
    /// or credential helpers. Enable this flag to authenticate with private registries
    /// using your system's configured git credential helpers (e.g., osxkeychain,
    /// git-credential-manager).
    #[arg(long, global = true)]
    pub allow_git_credentials: bool,

    /// Path to a `.weaver.toml` project config file. When set, skips the
    /// upward-walk discovery from the current working directory.
    #[arg(long, global = true)]
    pub config: Option<PathBuf>,

    /// Maximum size for HTTP downloads and total uncompressed archive extraction.
    /// Accepts integer bytes, unit suffixes (e.g. `512MiB`, `1GiB`, `100MB`),
    /// or `unlimited` / `0` to disable. [default: 512MiB]
    #[arg(long, global = true, value_name = "SIZE")]
    pub vdir_max_size: Option<ByteSizeLimit>,

    /// Maximum number of entries allowed when extracting `.tar.gz` or `.zip` archives.
    /// Accepts a positive integer or `unlimited` / `0` to disable. [default: 50000]
    #[arg(long, global = true, value_name = "COUNT")]
    pub vdir_max_archive_files: Option<ArchiveFileLimit>,

    /// Maximum number of output values a single `jaq` filter execution may yield.
    /// Accepts a positive integer or `unlimited` / `0` to disable. [default: 100000]
    #[arg(long, global = true, value_name = "COUNT")]
    pub template_jq_max_results: Option<CountLimit>,

    /// Maximum cumulative serialized JSON bytes a single `jaq` filter execution may yield.
    /// Accepts integer bytes, unit suffixes (e.g. `128MiB`, `1GiB`), or `unlimited` / `0` to disable. [default: 128MiB]
    #[arg(long, global = true, value_name = "SIZE")]
    pub template_jq_max_output_bytes: Option<ByteSizeLimit>,

    /// Maximum number of runtime errors collected from a `jaq` filter stream before stopping.
    /// Accepts a positive integer or `unlimited` / `0` to disable. [default: 1000]
    #[arg(long, global = true, value_name = "COUNT")]
    pub template_jq_max_errors: Option<CountLimit>,

    /// List of supported commands
    #[command(subcommand)]
    pub command: Option<Commands>,
}

/// Supported commands.
#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)]
pub enum Commands {
    /// Manage Semantic Convention Registry
    Registry(RegistryCommand),
    /// Manage Diagnostic Messages
    Diagnostic(DiagnosticCommand),
    /// Generate shell completions
    Completion(CompletionCommand),
    /// Start the API server (Experimental)
    Serve(ServeCommand),
    /// Generate markdown help documentation
    #[command(hide = true)]
    MarkdownHelp,
}

#[derive(Args)]
pub struct CompletionCommand {
    /// The shell to generate the completions for
    #[arg(value_enum)]
    pub shell: clap_complete::Shell,

    /// (Optional) The file to write the completions to. Defaults to STDOUT.
    #[arg(long, hide = true)]
    pub completion_file: Option<PathBuf>,
}
