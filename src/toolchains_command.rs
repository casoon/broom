use anyhow::Result;
use runemark::{
    ColorMode, Console, Finding, FindingGroup, Location, NextStep, Report, Tone, Verdict,
};
use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

use crate::discover::{DiscoverOptions, should_enter_entry};
use crate::report::{OutputFormat, detail_level};

pub fn run_toolchains(
    root_path: &Path,
    discover_opts: &DiscoverOptions,
    output_format: OutputFormat,
    color_mode: ColorMode,
    details: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let rustup_home = std::env::var_os("RUSTUP_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| crate::config::home_dir().map(|h| h.join(".rustup")));

    let toolchains_dir = match rustup_home {
        Some(home) => home.join("toolchains"),
        None => {
            anyhow::bail!("Could not determine $RUSTUP_HOME or $HOME directory");
        }
    };

    if !toolchains_dir.exists() {
        if output_format == OutputFormat::Tty {
            let console = Console::stdout(color_mode);
            let report = Report::new("cargo-broom toolchains", Verdict::Skipped);
            writeln!(out, "{}", report.render(console))?;
        }
        return Ok(());
    }

    // Step 1: List installed toolchains in ~/.rustup/toolchains
    let mut installed_toolchains = Vec::new();
    if let Ok(entries) = fs::read_dir(&toolchains_dir) {
        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            if path.is_dir()
                && let Some(name) = path.file_name().and_then(|n| n.to_str())
            {
                installed_toolchains.push((name.to_string(), path));
            }
        }
    }

    // Step 2: Collect referenced toolchain names from rust-toolchain[.toml] files under root_path
    let referenced_toolchains = collect_referenced_toolchains(root_path, discover_opts);

    // Step 3: Find unreferenced toolchains
    let mut unreferenced = Vec::new();
    for (name, path) in &installed_toolchains {
        let is_referenced = referenced_toolchains
            .iter()
            .any(|ref_name| toolchain_matches(name, ref_name));
        if !is_referenced {
            unreferenced.push((name.clone(), path.clone()));
        }
    }

    if output_format == OutputFormat::Json {
        let json_report = serde_json::json!({
            "root_path": root_path,
            "installed_toolchains_count": installed_toolchains.len(),
            "unreferenced_toolchains": unreferenced.iter().map(|(n, _)| n).collect::<Vec<_>>(),
        });
        writeln!(out, "{}", serde_json::to_string_pretty(&json_report)?)?;
        return Ok(());
    }

    let console = Console::stdout(color_mode);
    let title = console.paint(Tone::Title, "cargo-broom Toolchain Inspection");
    writeln!(out, "{}", title)?;

    let verdict = if unreferenced.is_empty() {
        Verdict::Passed
    } else {
        Verdict::Info
    };

    let mut report =
        Report::new("cargo-broom toolchains", verdict).with_detail_level(detail_level(details));

    if !unreferenced.is_empty() {
        let mut group = FindingGroup::new("Unreferenced rustup Toolchains");
        for (name, path) in &unreferenced {
            let finding = Finding::new(
                Tone::Info,
                format!(
                    "Toolchain `{}` is not referenced by any local project",
                    name
                ),
            )
            .with_location(Location::Artifact(path.clone()));
            group = group.add_finding(finding);
        }
        report = report.add_group(group);

        let step = NextStep::new("Uninstall unneeded toolchains using rustup")
            .with_command(format!("rustup toolchain uninstall {}", unreferenced[0].0));
        report = report.add_next_step(step);
    }

    writeln!(out, "{}", report.render(console))?;
    Ok(())
}

fn collect_referenced_toolchains(root: &Path, discover_opts: &DiscoverOptions) -> HashSet<String> {
    let mut ref_set = HashSet::new();
    let walker = WalkDir::new(root).into_iter().filter_entry(|e| {
        if e.depth() > 0 && e.file_name() == "target" {
            return false;
        }
        should_enter_entry(e, discover_opts)
    });
    for entry in walker.filter_map(|e| e.ok()) {
        let name = entry.file_name().to_string_lossy();
        if (name == "rust-toolchain" || name == "rust-toolchain.toml")
            && let Ok(content) = fs::read_to_string(entry.path())
        {
            if let Ok(toml_val) = toml::from_str::<toml::Value>(&content) {
                if let Some(channel) = toml_val
                    .get("toolchain")
                    .and_then(|t| t.get("channel"))
                    .and_then(|c| c.as_str())
                {
                    ref_set.insert(channel.to_string());
                }
            } else {
                ref_set.insert(content.trim().to_string());
            }
        }
    }
    ref_set
}

/// True when an installed rustup toolchain directory name (e.g. `1.88.0-aarch64-apple-darwin`,
/// `stable-x86_64-unknown-linux-gnu`) matches a `rust-toolchain` channel specification
/// (e.g. `1.88.0`, `stable`, `nightly-2025-01-15`). Prevents loose substring false positives
/// like `"1.8"` matching `"1.80.0-..."`.
fn toolchain_matches(installed: &str, referenced: &str) -> bool {
    let referenced = referenced.trim();
    if referenced.is_empty() {
        return false;
    }
    installed == referenced
        || installed
            .strip_prefix(referenced)
            .is_some_and(|rest| rest.starts_with('-'))
}

#[cfg(test)]
mod tests {
    use super::toolchain_matches;

    #[test]
    fn toolchain_matches_requires_exact_or_hyphen_boundary() {
        assert!(toolchain_matches("stable-aarch64-apple-darwin", "stable"));
        assert!(toolchain_matches("1.88.0-aarch64-apple-darwin", "1.88.0"));
        assert!(toolchain_matches(
            "nightly-2025-01-15-aarch64-apple-darwin",
            "nightly-2025-01-15"
        ));
        assert!(toolchain_matches("nightly-2025-01-15-x86_64", "nightly"));
        assert!(toolchain_matches("custom-toolchain", "custom-toolchain"));
        assert!(!toolchain_matches("1.80.0-aarch64-apple-darwin", "1.8"));
        assert!(!toolchain_matches("1.89.0-aarch64-apple-darwin", "1.8"));
        assert!(!toolchain_matches("stable-aarch64-apple-darwin", "tab"));
        assert!(!toolchain_matches("stable-aarch64-apple-darwin", ""));
    }
}
