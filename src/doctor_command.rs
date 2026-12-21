use crate::discover::{DiscoverOptions, discover_targets, is_build_running, should_enter_entry};
use crate::report::{OutputFormat, detail_level, format_bytes};
use anyhow::Result;
use runemark::{ColorMode, Console, Finding, FindingGroup, Location, Report, Tone, Verdict};
use serde::Serialize;
use std::io::Write;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Debug, Clone, Serialize)]
struct TargetSizeBreakdown {
    deps_bytes: u64,
    incremental_bytes: u64,
    doc_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
struct DoctorFinding {
    kind: &'static str,
    severity: &'static str,
    project_name: String,
    path: PathBuf,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    breakdown: Option<TargetSizeBreakdown>,
}

pub fn run_doctor(
    root_path: &Path,
    discover_opts: &DiscoverOptions,
    output_format: OutputFormat,
    color_mode: ColorMode,
    details: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let targets = discover_targets(root_path, discover_opts)?;

    let mut findings = Vec::new();
    let mut group = FindingGroup::new("Target Configuration Diagnostics");

    let global_target_var = std::env::var_os("CARGO_TARGET_DIR");

    for t in &targets {
        // Issue 1: CARGO_TARGET_DIR is set globally, and project also defines a local
        // `build.target-dir` override in `.cargo/config[.toml]`.
        if global_target_var.is_some() && t.has_local_target_override {
            let message = format!(
                "{} has local `.cargo/config.toml` override despite global $CARGO_TARGET_DIR",
                t.project_name
            );
            let finding = Finding::new(Tone::Warning, &message)
                .with_location(Location::Artifact(t.project_path.clone()));
            group = group.add_finding(finding);
            findings.push(DoctorFinding {
                kind: "target_override",
                severity: "warning",
                project_name: t.project_name.clone(),
                path: t.project_path.clone(),
                message,
                breakdown: None,
            });
        }

        // Issue 2: Excessively large target folder (> 10 GB), with subdir breakdown
        if t.size_bytes >= 10 * 1024 * 1024 * 1024 {
            let breakdown = target_size_breakdown(&t.target_path);
            let message = format!(
                "{} target folder is unusually large ({}) — deps: {}, incremental: {}, doc: {}",
                t.project_name,
                format_bytes(t.size_bytes),
                format_bytes(breakdown.deps_bytes),
                format_bytes(breakdown.incremental_bytes),
                format_bytes(breakdown.doc_bytes),
            );
            let finding = Finding::new(Tone::Warning, &message)
                .with_location(Location::Artifact(t.target_path.clone()));
            group = group.add_finding(finding);
            findings.push(DoctorFinding {
                kind: "large_target",
                severity: "warning",
                project_name: t.project_name.clone(),
                path: t.target_path.clone(),
                message,
                breakdown: Some(breakdown),
            });
        }

        // Issue 3: a build currently holds this target's lock
        if is_build_running(&t.target_path) {
            let message = format!(
                "{} has a build in progress (target directory is locked)",
                t.project_name
            );
            let finding = Finding::new(Tone::Info, &message)
                .with_location(Location::Artifact(t.target_path.clone()));
            group = group.add_finding(finding);
            findings.push(DoctorFinding {
                kind: "build_in_progress",
                severity: "info",
                project_name: t.project_name.clone(),
                path: t.target_path.clone(),
                message,
                breakdown: None,
            });
        }
    }

    // Issue 4: unparseable Cargo.toml manifests (silently skipped/fallen back during discovery)
    for (manifest_path, err_msg) in find_unparseable_manifests(root_path, discover_opts) {
        let project_name = manifest_path
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "unknown".to_string());
        let message = format!("{project_name} has invalid Cargo.toml ({err_msg})");
        let finding = Finding::new(Tone::Warning, &message)
            .with_location(Location::Artifact(manifest_path.clone()));
        group = group.add_finding(finding);
        findings.push(DoctorFinding {
            kind: "invalid_manifest",
            severity: "warning",
            project_name,
            path: manifest_path,
            message,
            breakdown: None,
        });
    }

    let findings_count = findings.len();

    if output_format == OutputFormat::Json {
        let report_json = serde_json::json!({
            "root_path": root_path,
            "total_projects": targets.len(),
            "diagnostics_findings": findings_count,
            "findings": findings,
        });
        writeln!(out, "{}", serde_json::to_string_pretty(&report_json)?)?;
        return Ok(());
    }

    let verdict = if findings_count > 0 {
        Verdict::Warning
    } else {
        Verdict::Passed
    };
    let mut report =
        Report::new("cargo-broom doctor", verdict).with_detail_level(detail_level(details));

    if findings_count > 0 {
        report = report.add_group(group);
    }

    let console = Console::stdout(color_mode);
    writeln!(out, "{}", report.render(console))?;
    Ok(())
}

fn dir_size_bytes(dir: &Path) -> u64 {
    if !dir.exists() {
        return 0;
    }
    WalkDir::new(dir)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum()
}

fn target_size_breakdown(target_dir: &Path) -> TargetSizeBreakdown {
    let doc_bytes = dir_size_bytes(&target_dir.join("doc"));
    let mut deps_bytes = 0u64;
    let mut incremental_bytes = 0u64;
    for profile in crate::level_b::find_profile_dirs(target_dir) {
        deps_bytes += dir_size_bytes(&profile.join("deps"));
        incremental_bytes += dir_size_bytes(&profile.join("incremental"));
    }
    TargetSizeBreakdown {
        deps_bytes,
        incremental_bytes,
        doc_bytes,
    }
}

fn find_unparseable_manifests(
    root: &Path,
    discover_opts: &DiscoverOptions,
) -> Vec<(PathBuf, String)> {
    let mut invalid = Vec::new();
    let walker = WalkDir::new(root).into_iter().filter_entry(|e| {
        if e.depth() > 0 && e.file_name() == "target" {
            return false;
        }
        should_enter_entry(e, discover_opts)
    });
    for entry in walker.filter_map(|e| e.ok()) {
        if entry.file_type().is_file() && entry.file_name() == "Cargo.toml" {
            match std::fs::read_to_string(entry.path()) {
                Ok(content) => {
                    if let Err(err) = toml::from_str::<toml::Value>(&content) {
                        invalid.push((entry.path().to_path_buf(), err.message().to_string()));
                    }
                }
                Err(err) => {
                    invalid.push((entry.path().to_path_buf(), err.to_string()));
                }
            }
        }
    }
    invalid
}
