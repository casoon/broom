use anyhow::{Context, Result};
use cargo_metadata::semver::Version;
use runemark::{Console, Finding, FindingGroup, Location, Metric, NextStep, Report, Tone, Verdict};
use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

use crate::commands::SubcommandOptions;
use crate::discover::{DiscoverOptions, should_enter_entry};
use crate::report::{OutputFormat, detail_level, format_bytes};

pub fn run_registry(
    root_path: &Path,
    opts: &SubcommandOptions<'_>,
    out: &mut dyn Write,
) -> Result<()> {
    let discover_opts = opts.discover;
    let dry_run = opts.dry_run;
    let auto_confirm = opts.auto_confirm;
    let output_format = opts.output_format;
    let color_mode = opts.color_mode;
    let details = opts.details;
    if !dry_run && !auto_confirm {
        anyhow::bail!("refusing to clean the Cargo registry without --dry-run or --yes");
    }

    let cargo_home = std::env::var_os("CARGO_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| crate::config::home_dir().map(|h| h.join(".cargo")));

    let registry_dir = match cargo_home {
        Some(home) => home.join("registry"),
        None => {
            anyhow::bail!("Could not determine $CARGO_HOME or $HOME directory");
        }
    };

    if !registry_dir.exists() {
        if output_format == OutputFormat::Tty {
            let console = Console::stdout(color_mode);
            let report = Report::new("cargo-broom registry", Verdict::Skipped);
            writeln!(out, "{}", report.render(console))?;
        }
        return Ok(());
    }

    // Step 1: Collect all (crate_name, version) pairs referenced in Cargo.lock files under root_path
    let active_crates = collect_active_lock_dependencies(root_path, discover_opts)?;

    // Step 2: Scan registry/cache subdirectories for .crate files
    let cache_dir = registry_dir.join("cache");
    let mut unreferenced_files = Vec::new();
    let mut total_reclaimable = 0u64;

    if cache_dir.exists() {
        for entry in WalkDir::new(&cache_dir).into_iter().filter_map(|e| e.ok()) {
            let path = entry.path();
            if path.is_file()
                && path.extension().and_then(|e| e.to_str()) == Some("crate")
                && let Some(file_name) = path.file_name().and_then(|n| n.to_str())
            {
                let crate_stem = &file_name[..file_name.len() - 6]; // strip .crate
                if let Some((name, version)) = split_crate_name_version(crate_stem) {
                    let is_active =
                        active_crates.contains(&(name.to_string(), version.to_string()));
                    if !is_active {
                        let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                        total_reclaimable += size;
                        unreferenced_files.push((
                            path.to_path_buf(),
                            name.to_string(),
                            version.to_string(),
                            size,
                            false,
                        ));
                    }
                }
            }
        }
    }

    // Step 3: Scan registry/src/<index>/<name>-<version>/ extracted source directories
    let src_dir = registry_dir.join("src");
    let mut unreferenced_src_dirs_count = 0usize;
    if src_dir.exists()
        && let Ok(indexes) = fs::read_dir(&src_dir)
    {
        for index_entry in indexes.filter_map(|e| e.ok()) {
            let index_path = index_entry.path();
            if !index_path.is_dir() {
                continue;
            }
            if let Ok(crates) = fs::read_dir(&index_path) {
                for crate_entry in crates.filter_map(|e| e.ok()) {
                    let path = crate_entry.path();
                    if !path.is_dir() {
                        continue;
                    }
                    let Some(dir_name) = path.file_name().and_then(|n| n.to_str()) else {
                        continue;
                    };
                    if let Some((name, version)) = split_crate_name_version(dir_name) {
                        let is_active =
                            active_crates.contains(&(name.to_string(), version.to_string()));
                        if !is_active {
                            let size = compute_dir_bytes(&path);
                            total_reclaimable += size;
                            unreferenced_src_dirs_count += 1;
                            let name = name.to_string();
                            let version = version.to_string();
                            unreferenced_files.push((path, name, version, size, true));
                        }
                    }
                }
            }
        }
    }

    let unreferenced_crates_count = unreferenced_files.len() - unreferenced_src_dirs_count;

    let mut total_reclaimed = 0;
    if !dry_run {
        for (path, _, _, size, is_dir) in &unreferenced_files {
            if *is_dir {
                fs::remove_dir_all(path).with_context(|| {
                    format!("failed to remove registry source dir {}", path.display())
                })?;
            } else {
                fs::remove_file(path).with_context(|| {
                    format!("failed to remove registry crate {}", path.display())
                })?;
            }
            total_reclaimed += size;
        }
    }
    let reported_bytes = if dry_run {
        total_reclaimable
    } else {
        total_reclaimed
    };

    if output_format == OutputFormat::Json {
        let json_report = serde_json::json!({
            "root_path": root_path,
            "dry_run": dry_run,
            "unreferenced_crates_count": unreferenced_crates_count,
            "unreferenced_src_dirs_count": unreferenced_src_dirs_count,
            "total_reclaimable_bytes": if dry_run { reported_bytes } else { 0 },
            "total_reclaimed_bytes": if dry_run { 0 } else { reported_bytes },
        });
        writeln!(out, "{}", serde_json::to_string_pretty(&json_report)?)?;
        return Ok(());
    }

    let mode_str = if dry_run { " (Dry Run)" } else { "" };
    let console = Console::stdout(color_mode);
    let title = console.paint(
        Tone::Title,
        format!("cargo-broom Registry Sweep{}", mode_str),
    );
    writeln!(out, "{}", title)?;

    let verdict = if unreferenced_files.is_empty() {
        Verdict::Passed
    } else {
        Verdict::Info
    };

    let mut report =
        Report::new("cargo-broom registry", verdict).with_detail_level(detail_level(details));
    if reported_bytes > 0 {
        let metric_label = if dry_run { "Reclaimable" } else { "Reclaimed" };
        report = report.add_metric(Metric::new(metric_label, format_bytes(reported_bytes)));
    }

    if !unreferenced_files.is_empty() {
        let mut group = FindingGroup::new("Unreferenced Registry Entries");
        for (path, name, version, size, is_dir) in &unreferenced_files {
            let label = if *is_dir { "src" } else { "cache" };
            let finding = Finding::new(
                Tone::Info,
                format!("[{label}] {name}-{version} ({})", format_bytes(*size)),
            )
            .with_location(Location::Artifact(path.clone()));
            group = group.add_finding(finding);
        }
        report = report.add_group(group);
    }

    if dry_run && total_reclaimable > 0 {
        // The discovery options decide which `Cargo.lock` files count as references.
        let mut cmd = String::from("cargo broom registry -y");
        if discover_opts.hidden {
            cmd.push_str(" --hidden");
        }
        for (flag, patterns) in [
            ("--skip", &discover_opts.skip_patterns),
            ("--ignore", &discover_opts.ignore_patterns),
        ] {
            for pattern in patterns {
                cmd.push_str(&format!(" {flag} {}", crate::shell_quote(pattern)));
            }
        }
        cmd.push_str(&format!(
            " {}",
            crate::shell_quote(&root_path.to_string_lossy())
        ));
        let step = NextStep::new(format!(
            "Run `{cmd}` to reclaim {}",
            format_bytes(total_reclaimable)
        ))
        .with_command(cmd);
        report = report.add_next_step(step);
    }

    writeln!(out, "{}", report.render(console))?;
    Ok(())
}

/// Every `Cargo.lock` that cannot be evaluated is an error: its crates would otherwise count
/// as unreferenced and be deleted. So is finding none at all, which would select every crate.
fn collect_active_lock_dependencies(
    root: &Path,
    discover_opts: &DiscoverOptions,
) -> Result<HashSet<(String, String)>> {
    let mut active = HashSet::new();
    let mut found_lockfile = false;
    // The root is always scanned, whatever its name: leaving it out would leave no references.
    let walker = WalkDir::new(root).into_iter().filter_entry(|e| {
        e.depth() == 0 || (e.file_name() != "target" && should_enter_entry(e, discover_opts))
    });
    for entry in walker {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) if err.depth() == 0 => {
                return Err(err).with_context(|| {
                    format!("cannot scan {} for Cargo.lock files", root.display())
                });
            }
            Err(_) => continue,
        };
        // Not `is_file()`: a symlinked `Cargo.lock` refers to crates as well.
        if entry.file_name() == "Cargo.lock" && !entry.file_type().is_dir() {
            found_lockfile = true;
            fs::read_to_string(entry.path())
                .map_err(anyhow::Error::from)
                .and_then(|content| parse_cargo_lock_packages(&content, &mut active))
                .with_context(|| {
                    format!(
                        "cannot tell which crates {} uses; fix it or exclude it with --skip",
                        entry.path().display()
                    )
                })?;
        }
    }
    if !found_lockfile {
        anyhow::bail!(
            "no Cargo.lock found below {}, so every crate in the registry would count as unused; \
             pass the directory that holds your projects",
            root.display()
        );
    }
    Ok(active)
}

fn parse_cargo_lock_packages(content: &str, out: &mut HashSet<(String, String)>) -> Result<()> {
    let toml_val: toml::Value = toml::from_str(content)?;
    if let Some(packages) = toml_val.get("package").and_then(|p| p.as_array()) {
        for pkg in packages {
            let name = pkg.get("name").and_then(|n| n.as_str());
            let version = pkg.get("version").and_then(|v| v.as_str());
            if let (Some(n), Some(v)) = (name, version) {
                out.insert((n.to_string(), v.to_string()));
            }
        }
    }
    Ok(())
}

fn compute_dir_bytes(dir: &Path) -> u64 {
    WalkDir::new(dir)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum()
}

/// Splits `<name>-<version>`. Both parts can contain hyphens (`sha-1-0.10.1`,
/// `toml-1.1.2+spec-1.1.0`), but a crate name never contains a dot, so only the real
/// boundary is followed by a complete semver version.
fn split_crate_name_version(stem: &str) -> Option<(&str, &str)> {
    stem.match_indices('-')
        .map(|(idx, _)| (&stem[..idx], &stem[idx + 1..]))
        .find(|(_, version)| Version::parse(version).is_ok())
}

#[cfg(test)]
mod tests {
    use super::split_crate_name_version;

    #[test]
    fn split_crate_name_version_finds_the_version_boundary() {
        for (stem, expected) in [
            ("serde-1.0.200", Some(("serde", "1.0.200"))),
            ("sha-1-0.10.1", Some(("sha-1", "0.10.1"))),
            ("toml-1.1.2+spec-1.1.0", Some(("toml", "1.1.2+spec-1.1.0"))),
            (
                "wasi-0.11.1+wasi-snapshot-preview1",
                Some(("wasi", "0.11.1+wasi-snapshot-preview1")),
            ),
            ("dugong-0.8.0-alpha.5", Some(("dugong", "0.8.0-alpha.5"))),
            ("foo-1.0.0-2", Some(("foo", "1.0.0-2"))),
            ("no-version", None),
            ("größe-1.0.0", Some(("größe", "1.0.0"))),
            ("a-ß-€", None),
        ] {
            assert_eq!(split_crate_name_version(stem), expected, "{stem}");
        }
    }
}
