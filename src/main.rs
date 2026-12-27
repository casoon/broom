use anyhow::{Context, Result};
use clap::{Parser, ValueEnum};
use runemark::ColorMode;
use std::env;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use broom::commands::{Command, SubcommandOptions};
use broom::config::BroomConfig;
use broom::discover::DiscoverOptions;
use broom::report::{OutputFormat, parse_size_string};
use broom::{BroomRunnerOptions, DEFAULT_KEEP_DAYS, run_broom, shell_quote};

#[derive(Debug, Copy, Clone, PartialEq, Eq, ValueEnum)]
pub enum CliOutputFormat {
    Tty,
    Json,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, ValueEnum)]
pub enum CliColorChoice {
    Auto,
    Always,
    Never,
}

#[derive(Debug, Parser)]
#[command(
    name = "cargo-broom",
    version,
    about = "Conservative Cargo build-artifact cleaner for one or many projects",
    long_about = "cargo-broom safely reclaims regenerable Rust build artifacts with explicit confirmation, protected local-target cleanup, and optional experimental fingerprint pruning."
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Target root directory to scan (default: current directory)
    pub path: Option<PathBuf>,

    /// Days of inactivity before a target directory qualifies for coarse Level A clean
    #[arg(long, global = true)]
    pub keep_days: Option<u64>,

    /// Minimum age in days before `target/*/incremental` caches are cleaned
    #[arg(long, global = true)]
    pub keep_days_incremental: Option<u64>,

    /// Minimum age in days before `target/doc` directories are cleaned
    #[arg(long, global = true)]
    pub keep_days_doc: Option<u64>,

    /// Minimum target size threshold (e.g. 50MB, 1GB)
    #[arg(long, global = true)]
    pub keep_size: Option<String>,

    /// Enable experimental Cargo fingerprint pruning
    #[arg(long, global = true, conflicts_with_all = ["coarse_only", "no_experimental_fine"])]
    pub experimental_fine: bool,

    /// Disable experimental Cargo fingerprint pruning (overrides broom.toml)
    #[arg(long, global = true)]
    pub no_experimental_fine: bool,

    /// Only perform selected fine cleanup operations (never delete full target/)
    #[arg(long, global = true, conflicts_with_all = ["coarse_only", "no_fine_only"])]
    pub fine_only: bool,

    /// Allow full target/ removal (overrides `fine_only = true` in broom.toml)
    #[arg(long, global = true)]
    pub no_fine_only: bool,

    /// Only perform coarse target/ directory removal (disable fingerprint sweep)
    #[arg(
        long,
        global = true,
        conflicts_with_all = [
            "fine_only",
            "experimental_fine",
            "tests_only",
            "clean_incremental",
            "clean_doc",
            "no_coarse_only"
        ]
    )]
    pub coarse_only: bool,

    /// Allow fine cleanup operations (overrides `coarse_only = true` in broom.toml)
    #[arg(long, global = true)]
    pub no_coarse_only: bool,

    /// Keep fingerprints built with these rustup toolchains (e.g. `stable`, `1.88.0`);
    /// prune fingerprints built with any other toolchain. Repeatable.
    #[arg(long, global = true, requires = "experimental_fine")]
    pub toolchains: Vec<String>,

    /// Keep fingerprints built with any currently installed rustup toolchain instead
    /// of a specific --toolchains list
    #[arg(long, global = true, requires = "experimental_fine")]
    pub installed: bool,

    /// Target compiled test binaries in deps/ specifically
    #[arg(long, global = true, requires = "experimental_fine")]
    pub tests_only: bool,

    /// Clean target/*/incremental build caches aggressively
    #[arg(long, global = true)]
    pub clean_incremental: bool,

    /// Clean target/doc generated documentation directories
    #[arg(long, global = true)]
    pub clean_doc: bool,

    /// Move Level A (coarse) target directories to the OS trash/recycle bin instead of
    /// deleting them permanently
    #[arg(long, global = true, conflicts_with = "no_trash")]
    pub trash: bool,

    /// Permanently delete Level A targets (overrides `trash = true` in broom.toml)
    #[arg(long, global = true)]
    pub no_trash: bool,

    /// Track resulting target sizes in ~/.local/state/cargo-broom/history.jsonl (14-day
    /// rolling log) and report growth/shrink trend since each target's oldest entry
    #[arg(long, global = true, conflicts_with = "no_history")]
    pub history: bool,

    /// Do not record target sizes in the history log (overrides `history = true` in broom.toml)
    #[arg(long, global = true)]
    pub no_history: bool,

    /// Calculate reclaimable disk space without deleting any files
    #[arg(long, global = true)]
    pub dry_run: bool,

    /// Interactively select target directories to clean
    #[arg(short = 'i', long, global = true)]
    pub interactive: bool,

    /// Automatically confirm deletion without prompting
    #[arg(short = 'y', long, global = true)]
    pub yes: bool,

    /// Output format (tty or json)
    #[arg(long, value_enum, default_value_t = CliOutputFormat::Tty, global = true)]
    pub format: CliOutputFormat,

    /// Color mode (auto, always, never)
    #[arg(long, value_enum, default_value_t = CliColorChoice::Auto, global = true)]
    pub color: CliColorChoice,

    /// Show every finding in a report instead of the first few per group
    #[arg(long, global = true)]
    pub details: bool,

    /// Explicit path to configuration file (broom.toml)
    #[arg(long, global = true)]
    pub config: Option<PathBuf>,

    /// Include hidden directories (starting with .)
    #[arg(long, global = true, conflicts_with = "no_hidden")]
    pub hidden: bool,

    /// Exclude hidden directories (overrides `hidden = true` in broom.toml)
    #[arg(long, global = true)]
    pub no_hidden: bool,

    /// Ignore directory patterns
    #[arg(long, global = true)]
    pub ignore: Vec<String>,

    /// Skip directory patterns
    #[arg(long, global = true)]
    pub skip: Vec<String>,
}

fn main() -> ExitCode {
    let mut args: Vec<String> = env::args().collect();
    if args.len() > 1 && args[1] == "broom" {
        args.remove(1);
    }

    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(err) => {
            err.exit();
        }
    };

    let mut stdout = std::io::stdout();
    match run(cli, &mut stdout) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("Error: {err}");
            ExitCode::FAILURE
        }
    }
}

pub fn run(mut cli: Cli, out: &mut dyn Write) -> Result<()> {
    let config = BroomConfig::load(cli.config.as_deref())?;
    let rerun_args = rerun_args(&cli);

    let output_format = match cli.format {
        CliOutputFormat::Tty => OutputFormat::Tty,
        CliOutputFormat::Json => OutputFormat::Json,
    };

    let color_mode = match cli.color {
        CliColorChoice::Auto => ColorMode::Auto,
        CliColorChoice::Always => ColorMode::Always,
        CliColorChoice::Never => ColorMode::Never,
    };

    let hidden = resolve_bool(cli.hidden, cli.no_hidden, config.hidden);

    let mut ignore = cli.ignore;
    if let Some(cfg_ignore) = config.ignore {
        ignore.extend(cfg_ignore);
    }

    let mut skip = cli.skip;
    if let Some(cfg_skip) = config.skip {
        skip.extend(cfg_skip);
    }

    let config_root = config.root_path.map(expand_tilde).transpose()?;

    let project_path = match cli.command.take() {
        Some(Command::Project(args)) => Some(args.path),
        Some(subcommand) => {
            let discover = DiscoverOptions {
                hidden,
                skip_patterns: skip,
                ignore_patterns: ignore,
            };
            let opts = SubcommandOptions {
                default_root: config_root.as_deref(),
                discover: &discover,
                output_format,
                color_mode,
                dry_run: cli.dry_run,
                auto_confirm: cli.yes,
                details: cli.details,
            };
            return subcommand.run(opts, out);
        }
        None => None,
    };

    let root_path = project_path
        .or(cli.path)
        .or(config_root)
        .unwrap_or_else(|| PathBuf::from("."));
    let root_path = expand_tilde(root_path)?;

    let keep_days = cli
        .keep_days
        .or(config.keep_days)
        .unwrap_or(DEFAULT_KEEP_DAYS);
    let keep_days_incremental = cli.keep_days_incremental.or(config.keep_days_incremental);
    let keep_days_doc = cli.keep_days_doc.or(config.keep_days_doc);
    let config_keep_size = config
        .keep_size_mb
        .map(|mb| {
            mb.checked_mul(1024 * 1024)
                .context("keep_size_mb is too large")
        })
        .transpose()?;
    let keep_size_bytes = parse_size_string(cli.keep_size.as_deref())?.or(config_keep_size);

    let experimental_fine = resolve_bool(
        cli.experimental_fine,
        cli.no_experimental_fine,
        config.experimental_fine,
    );
    let fine_only = resolve_bool(cli.fine_only, cli.no_fine_only, config.fine_only);
    let coarse_only = resolve_bool(cli.coarse_only, cli.no_coarse_only, config.coarse_only);
    let trash = resolve_bool(cli.trash, cli.no_trash, config.trash);
    let history = resolve_bool(cli.history, cli.no_history, config.history);

    let opts = BroomRunnerOptions {
        root_path,
        dry_run: cli.dry_run,
        interactive: cli.interactive,
        auto_confirm: cli.yes,
        keep_days,
        keep_days_incremental,
        keep_days_doc,
        keep_size_bytes,
        experimental_fine,
        fine_only,
        coarse_only,
        toolchains: cli.toolchains,
        installed: cli.installed,
        tests_only: cli.tests_only,
        clean_incremental: cli.clean_incremental,
        clean_doc: cli.clean_doc,
        trash,
        history,
        hidden,
        skip,
        ignore,
        output_format,
        color_mode,
        details: cli.details,
        rerun_args,
    };

    run_broom(opts, out)
}

/// The arguments a rerun has to repeat so that it resolves the configuration the same way.
fn rerun_args(cli: &Cli) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(config) = &cli.config {
        args.push(format!(
            "--config {}",
            shell_quote(&config.to_string_lossy())
        ));
    }
    if cli.keep_days == Some(DEFAULT_KEEP_DAYS) {
        args.push(format!("--keep-days {DEFAULT_KEEP_DAYS}"));
    }
    let overrides = [
        (cli.no_experimental_fine, "--no-experimental-fine"),
        (cli.no_fine_only, "--no-fine-only"),
        (cli.no_coarse_only, "--no-coarse-only"),
        (cli.no_trash, "--no-trash"),
        (cli.no_history, "--no-history"),
        (cli.no_hidden, "--no-hidden"),
    ];
    args.extend(
        overrides
            .iter()
            .filter(|(on, _)| *on)
            .map(|(_, flag)| flag.to_string()),
    );
    args
}

fn resolve_bool(enable: bool, disable: bool, config_value: Option<bool>) -> bool {
    if enable {
        true
    } else if disable {
        false
    } else {
        config_value.unwrap_or(false)
    }
}

fn expand_tilde(path: PathBuf) -> Result<PathBuf> {
    let Some(path_str) = path.to_str() else {
        return Ok(path);
    };
    if path_str == "~" {
        return broom::config::home_dir().context("cannot expand `~`: HOME/USERPROFILE is not set");
    }
    if let Some(rest) = path_str.strip_prefix("~/") {
        let home =
            broom::config::home_dir().context("cannot expand `~`: HOME/USERPROFILE is not set")?;
        return Ok(home.join(rest));
    }
    Ok(path)
}
