use anyhow::Result;
use runemark::{
    ColorMode, Console, Finding, FindingGroup, Location, Metric, Report, Tone, Trend, Verdict,
};
use serde::Serialize;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::history::{HistoryEntry, RETENTION_DAYS, history_file_path, load_entries};
use crate::report::{OutputFormat, detail_level, format_bytes};

#[derive(Debug, Clone, Serialize)]
pub struct TargetHistorySummary {
    pub target_path: PathBuf,
    pub project_name: String,
    pub samples: usize,
    pub oldest_timestamp_unix: u64,
    pub latest_timestamp_unix: u64,
    pub oldest_size_bytes: u64,
    pub latest_size_bytes: u64,
    pub delta_bytes: i64,
}

/// Reports per-project target size history from the rolling `--history` JSONL log.
pub fn run_history(
    filter_root: Option<&Path>,
    output_format: OutputFormat,
    color_mode: ColorMode,
    details: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let Some(history_path) = history_file_path() else {
        anyhow::bail!("Could not determine state or home directory for history log");
    };
    run_history_at(
        &history_path,
        filter_root,
        output_format,
        color_mode,
        details,
        out,
    )
}

/// Testable core of [`run_history`] with an explicit JSONL log path.
pub fn run_history_at(
    history_path: &Path,
    filter_root: Option<&Path>,
    output_format: OutputFormat,
    color_mode: ColorMode,
    details: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let entries = load_entries(history_path);
    let canonical_root =
        filter_root.map(|root| root.canonicalize().unwrap_or_else(|_| root.to_path_buf()));

    let mut grouped: BTreeMap<PathBuf, Vec<HistoryEntry>> = BTreeMap::new();
    for entry in entries {
        if let Some(ref root) = canonical_root {
            let entry_canonical = entry
                .target_path
                .canonicalize()
                .unwrap_or_else(|_| entry.target_path.clone());
            if !entry_canonical.starts_with(root) && !entry.target_path.starts_with(root) {
                continue;
            }
        }
        grouped
            .entry(entry.target_path.clone())
            .or_default()
            .push(entry);
    }

    let mut targets: Vec<TargetHistorySummary> = grouped
        .into_iter()
        .map(|(target_path, mut rows)| {
            rows.sort_by_key(|e| e.timestamp_unix);
            let oldest = &rows[0];
            let latest = &rows[rows.len() - 1];
            let delta_bytes = latest.size_bytes as i64 - oldest.size_bytes as i64;
            TargetHistorySummary {
                target_path,
                project_name: latest.project_name.clone(),
                samples: rows.len(),
                oldest_timestamp_unix: oldest.timestamp_unix,
                latest_timestamp_unix: latest.timestamp_unix,
                oldest_size_bytes: oldest.size_bytes,
                latest_size_bytes: latest.size_bytes,
                delta_bytes,
            }
        })
        .collect();

    // Sort biggest regrowers first; break ties by current size descending.
    targets.sort_by(|a, b| {
        b.delta_bytes
            .cmp(&a.delta_bytes)
            .then_with(|| b.latest_size_bytes.cmp(&a.latest_size_bytes))
    });

    let total_oldest: u64 = targets.iter().map(|t| t.oldest_size_bytes).sum();
    let total_latest: u64 = targets.iter().map(|t| t.latest_size_bytes).sum();
    let total_delta = total_latest as i64 - total_oldest as i64;

    if output_format == OutputFormat::Json {
        let json = serde_json::json!({
            "history_file": history_path,
            "retention_days": RETENTION_DAYS,
            "tracked_targets": targets.len(),
            "oldest_total_bytes": total_oldest,
            "latest_total_bytes": total_latest,
            "delta_bytes": total_delta,
            "targets": targets,
        });
        writeln!(out, "{}", serde_json::to_string_pretty(&json)?)?;
        return Ok(());
    }

    let console = Console::stdout(color_mode);
    let title = console.paint(Tone::Title, "cargo-broom History");
    writeln!(out, "{title}")?;

    if targets.is_empty() {
        let report = Report::new("cargo-broom history", Verdict::Skipped)
            .with_detail_level(detail_level(details));
        writeln!(out, "{}", report.render(console))?;
        writeln!(
            out,
            "{}",
            console.paint(
                Tone::Muted,
                format!(
                    "No history entries found in {} (enable with `--history` on a non-dry run).",
                    history_path.display()
                )
            )
        )?;
        return Ok(());
    }

    let verdict = if total_delta > 0 {
        Verdict::Warning
    } else {
        Verdict::Passed
    };
    let (trend_dir, sign) = if total_delta <= 0 {
        (Trend::Positive, "-")
    } else {
        (Trend::Negative, "+")
    };

    let mut report = Report::new("cargo-broom history", verdict)
        .with_detail_level(detail_level(details))
        .add_metric(Metric::new("Tracked targets", targets.len().to_string()))
        .add_metric(
            Metric::new("Current total", format_bytes(total_latest)).with_trend(
                trend_dir,
                format!(
                    "{sign}{} over {RETENTION_DAYS}d",
                    format_bytes(total_delta.unsigned_abs())
                ),
            ),
        );

    let mut group = FindingGroup::new("Per-target trend");
    for t in &targets {
        let (tone, delta_sign) = if t.delta_bytes > 0 {
            (Tone::Warning, "+")
        } else {
            (Tone::Info, "-")
        };
        let msg = format!(
            "{}: {} -> {} ({delta_sign}{}, {} {})",
            t.project_name,
            format_bytes(t.oldest_size_bytes),
            format_bytes(t.latest_size_bytes),
            format_bytes(t.delta_bytes.unsigned_abs()),
            t.samples,
            if t.samples == 1 { "sample" } else { "samples" }
        );
        group = group.add_finding(
            Finding::new(tone, msg).with_location(Location::Artifact(t.target_path.clone())),
        );
    }
    report = report.add_group(group);

    writeln!(out, "{}", report.render(console))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::append_and_prune;

    #[test]
    fn run_history_at_reports_per_target_growth_sorted_largest_delta_first() {
        let dir = std::env::temp_dir().join(format!("broom_hist_cmd_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("history.jsonl");

        let now = 1_700_000_000u64;
        let entries = vec![
            HistoryEntry {
                timestamp_unix: now - 86_400,
                target_path: PathBuf::from("/repos/shrunk/target"),
                project_name: "shrunk".into(),
                size_bytes: 500,
            },
            HistoryEntry {
                timestamp_unix: now,
                target_path: PathBuf::from("/repos/shrunk/target"),
                project_name: "shrunk".into(),
                size_bytes: 200,
            },
            HistoryEntry {
                timestamp_unix: now - 86_400,
                target_path: PathBuf::from("/repos/grew/target"),
                project_name: "grew".into(),
                size_bytes: 100,
            },
            HistoryEntry {
                timestamp_unix: now,
                target_path: PathBuf::from("/repos/grew/target"),
                project_name: "grew".into(),
                size_bytes: 900,
            },
        ];
        append_and_prune(&path, &[], &entries, now).unwrap();

        let mut out = Vec::new();
        run_history_at(
            &path,
            Some(Path::new("/repos")),
            OutputFormat::Json,
            ColorMode::Never,
            false,
            &mut out,
        )
        .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(json["tracked_targets"], 2);
        assert_eq!(json["delta_bytes"], 500);
        let targets = json["targets"].as_array().unwrap();
        assert_eq!(targets[0]["project_name"], "grew");
        assert_eq!(targets[0]["delta_bytes"], 800);
        assert_eq!(targets[1]["project_name"], "shrunk");
        assert_eq!(targets[1]["delta_bytes"], -300);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
