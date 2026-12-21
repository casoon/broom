use anyhow::Result;
use clap::{Args, Subcommand};
use runemark::ColorMode;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::budget_command::run_budget;
use crate::discover::DiscoverOptions;
use crate::doctor_command::run_doctor;
use crate::history_command::run_history;
use crate::inspect_command::run_inspect;
use crate::registry_command::run_registry;
use crate::report::{OutputFormat, parse_size_string};
use crate::toolchains_command::run_toolchains;

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Inspect target directories and disk usage without deleting anything
    Inspect(InspectArgs),
    /// Run broom targeting a single specific project directory
    Project(ProjectArgs),
    /// Run diagnostic checks for target directory anomalies and configuration issues
    Doctor(DoctorArgs),
    /// Scan and clean unreferenced crate versions in ~/.cargo/registry cache
    Registry(RegistryArgs),
    /// Inspect installed rustup toolchains and detect unused toolchains
    Toolchains(ToolchainsArgs),
    /// Report total target disk usage across all discovered projects against a budget
    Budget(BudgetArgs),
    /// Show per-project target size trends recorded by `--history`
    History(HistoryArgs),
}

#[derive(Debug, Args)]
pub struct InspectArgs {
    /// Target root directory to inspect (default: current directory)
    pub path: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct ProjectArgs {
    /// Path to the specific project directory
    pub path: PathBuf,
}

#[derive(Debug, Args)]
pub struct DoctorArgs {
    /// Target root directory to diagnose (default: current directory)
    pub path: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct RegistryArgs {
    /// Target root directory containing projects to analyze (default: current directory)
    pub path: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct ToolchainsArgs {
    /// Target root directory containing projects to analyze (default: current directory)
    pub path: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct BudgetArgs {
    /// Target root directory containing projects to analyze (default: current directory)
    pub path: Option<PathBuf>,

    /// Total size budget across all discovered target directories (e.g. 50GB). Without
    /// it, budget only reports current total usage.
    #[arg(long)]
    pub limit: Option<String>,
}

#[derive(Debug, Args)]
pub struct HistoryArgs {
    /// Optional root directory to filter tracked target paths (default: all tracked targets)
    pub path: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct SubcommandOptions<'a> {
    pub default_root: Option<&'a Path>,
    pub discover: &'a DiscoverOptions,
    pub output_format: OutputFormat,
    pub color_mode: ColorMode,
    pub dry_run: bool,
    pub auto_confirm: bool,
    pub details: bool,
}

impl Command {
    pub fn run(self, opts: SubcommandOptions<'_>, out: &mut dyn Write) -> Result<()> {
        let resolve_root = |path: Option<PathBuf>| -> PathBuf {
            path.or_else(|| opts.default_root.map(Path::to_path_buf))
                .unwrap_or_else(|| PathBuf::from("."))
        };
        match self {
            Command::Inspect(args) => {
                let root = resolve_root(args.path);
                run_inspect(
                    &root,
                    opts.discover,
                    opts.output_format,
                    opts.color_mode,
                    out,
                )
            }
            Command::Project(args) => {
                anyhow::bail!(
                    "project cleanup must be dispatched through the main CLI: {}",
                    args.path.display()
                )
            }
            Command::Doctor(args) => {
                let root = resolve_root(args.path);
                run_doctor(
                    &root,
                    opts.discover,
                    opts.output_format,
                    opts.color_mode,
                    opts.details,
                    out,
                )
            }
            Command::Registry(args) => {
                let root = resolve_root(args.path);
                run_registry(&root, &opts, out)
            }
            Command::Toolchains(args) => {
                let root = resolve_root(args.path);
                run_toolchains(
                    &root,
                    opts.discover,
                    opts.output_format,
                    opts.color_mode,
                    opts.details,
                    out,
                )
            }
            Command::Budget(args) => {
                let root = resolve_root(args.path);
                let limit_bytes = parse_size_string(args.limit.as_deref())?;
                run_budget(
                    &root,
                    opts.discover,
                    limit_bytes,
                    opts.output_format,
                    opts.color_mode,
                    opts.details,
                    out,
                )
            }
            Command::History(args) => run_history(
                args.path.as_deref(),
                opts.output_format,
                opts.color_mode,
                opts.details,
                out,
            ),
        }
    }
}
