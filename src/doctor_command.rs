use crate::discover::{DiscoverOptions, discover_targets, is_build_running};
use crate::report::{OutputFormat, detail_level, format_bytes};
use anyhow::Result;
use runemark::{ColorMode, Console, Finding, FindingGroup, Location, Report, Tone, Verdict};
use serde::Serialize;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
struct DoctorFinding {
    kind: &'static str,
    severity: &'static str,
    project_name: String,
    path: PathBuf,
    message: String,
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
            });
        }

        // Issue 2: Excessively large target folder (> 10 GB)
        if t.size_bytes >= 10 * 1024 * 1024 * 1024 {
            let message = format!(
                "{} target folder is unusually large ({})",
                t.project_name,
                format_bytes(t.size_bytes)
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
            });
        }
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
