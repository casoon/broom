use crate::discover::ProjectTarget;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone)]
pub struct LevelAOptions {
    pub keep_days: u64,
    pub keep_size_bytes: Option<u64>,
}

impl Default for LevelAOptions {
    fn default() -> Self {
        Self {
            keep_days: 14,
            keep_size_bytes: None,
        }
    }
}

/// Why Level A did or did not select a target for a full `target/` removal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoarseVerdict {
    /// Old enough and large enough: eligible for coarse cleaning.
    Eligible,
    /// Shared, overridden, symlinked or non-standard target directory: never removed
    /// as a whole, regardless of age or size.
    Protected(&'static str),
    /// Newer than `keep_days`; `idle_days` is the time since the last activity.
    TooRecent { idle_days: u64 },
    /// Older than `keep_days`, but smaller than `keep_size`.
    BelowKeepSize { size_bytes: u64, keep_bytes: u64 },
}

impl CoarseVerdict {
    /// Human-readable reason for not cleaning (`None` when eligible).
    pub fn skip_reason(&self) -> Option<String> {
        match self {
            CoarseVerdict::Eligible => None,
            CoarseVerdict::Protected(why) => Some((*why).to_string()),
            CoarseVerdict::TooRecent { idle_days } => Some(format!(
                "newer than keep-days (last activity {idle_days}d ago)"
            )),
            CoarseVerdict::BelowKeepSize {
                size_bytes,
                keep_bytes,
            } => Some(format!(
                "below keep-size ({} < {})",
                crate::report::format_bytes(*size_bytes),
                crate::report::format_bytes(*keep_bytes)
            )),
        }
    }
}

/// Evaluates a target for Level A (coarse / full target removal) and says why not.
pub fn evaluate_coarse(target: &ProjectTarget, options: &LevelAOptions) -> CoarseVerdict {
    if let Some(why) = protected_reason(target) {
        return CoarseVerdict::Protected(why);
    }

    let age_limit = crate::days(options.keep_days);
    let idle = SystemTime::now().duration_since(target.last_modified);
    // A timestamp in the future counts as fresh.
    if !matches!(idle, Ok(elapsed) if elapsed >= age_limit) {
        return CoarseVerdict::TooRecent {
            idle_days: idle.map(|d| d.as_secs() / 86400).unwrap_or(0),
        };
    }

    match options.keep_size_bytes {
        Some(keep_bytes) if target.size_bytes < keep_bytes => CoarseVerdict::BelowKeepSize {
            size_bytes: target.size_bytes,
            keep_bytes,
        },
        _ => CoarseVerdict::Eligible,
    }
}

/// Evaluates whether a target directory should undergo Level A (coarse / full target removal).
pub fn should_clean_coarse(target: &ProjectTarget, options: &LevelAOptions) -> bool {
    evaluate_coarse(target, options) == CoarseVerdict::Eligible
}

/// Performs Coarse Clean (Level A) by removing the whole target directory: permanently
/// if `use_trash` is false, or by moving it to the OS trash/recycle bin if true.
pub fn clean_coarse(target: &ProjectTarget, dry_run: bool, use_trash: bool) -> Result<u64> {
    if !is_safe_local_target(target) {
        anyhow::bail!(
            "refusing coarse clean for shared, overridden, or non-standard target directory: {}",
            target.target_path.display()
        );
    }

    if !target.target_path.exists() {
        return Ok(0);
    }

    let bytes_freed = crate::discover::compute_directory_stats(&target.target_path).0;

    if !dry_run {
        if use_trash {
            trash::delete(&target.target_path).with_context(|| {
                format!(
                    "Failed to move target dir to trash: {}",
                    target.target_path.display()
                )
            })?;
        } else {
            remove_dir_all_safe(&target.target_path).with_context(|| {
                format!(
                    "Failed to remove target dir: {}",
                    target.target_path.display()
                )
            })?;
        }
    }

    Ok(bytes_freed)
}

fn is_safe_local_target(target: &ProjectTarget) -> bool {
    protected_reason(target).is_none()
}

/// Why this target may never be removed as a whole, or `None` if it is a plain
/// `<project>/target` directory owned by a single project.
fn protected_reason(target: &ProjectTarget) -> Option<&'static str> {
    if target.owner_count != 1 {
        return Some("shared target directory");
    }
    if target.has_target_override {
        return Some("target directory override");
    }

    let expected = normalize_path(target.project_path.join("target"));
    let actual = normalize_path(target.target_path.clone());
    if actual != expected {
        return Some("non-standard target location");
    }

    match std::fs::symlink_metadata(&target.target_path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Some("target is a symlink"),
        _ => None,
    }
}

fn normalize_path(path: PathBuf) -> PathBuf {
    path.canonicalize().unwrap_or(path)
}

fn remove_dir_all_safe(path: &Path) -> Result<()> {
    if path.exists() {
        std::fs::remove_dir_all(path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;

    fn target_with(owner_count: usize, age_days: u64, size_bytes: u64) -> ProjectTarget {
        ProjectTarget {
            project_path: PathBuf::from("/tmp/dummy"),
            project_name: "dummy".to_string(),
            target_path: PathBuf::from("/tmp/dummy/target"),
            size_bytes,
            last_modified: SystemTime::now() - Duration::from_secs(age_days * 86400),
            has_target_override: false,
            has_local_target_override: false,
            owner_count,
        }
    }

    #[test]
    fn should_clean_coarse_true_for_single_owner_old_and_large_enough() {
        let target = target_with(1, 30, 100_000_000);
        let options = LevelAOptions {
            keep_days: 14,
            keep_size_bytes: Some(50_000_000),
        };
        assert!(should_clean_coarse(&target, &options));
    }

    #[test]
    fn should_clean_coarse_false_when_within_keep_days() {
        let target = target_with(1, 1, 100_000_000);
        let options = LevelAOptions {
            keep_days: 14,
            keep_size_bytes: Some(50_000_000),
        };
        assert!(!should_clean_coarse(&target, &options));
    }

    #[test]
    fn should_clean_coarse_false_for_keep_days_beyond_the_seconds_range() {
        // 213503982334602 * 86400 exceeds u64 and would wrap around to a few hours.
        let target = target_with(1, 30, 100_000_000);
        for keep_days in [213_503_982_334_602, u64::MAX] {
            let options = LevelAOptions {
                keep_days,
                keep_size_bytes: None,
            };
            assert!(!should_clean_coarse(&target, &options));
        }
    }

    #[test]
    fn should_clean_coarse_false_when_below_keep_size() {
        let target = target_with(1, 30, 10_000_000);
        let options = LevelAOptions {
            keep_days: 14,
            keep_size_bytes: Some(50_000_000),
        };
        assert!(!should_clean_coarse(&target, &options));
    }

    #[test]
    fn evaluate_coarse_reports_why_a_target_is_skipped() {
        let options = LevelAOptions {
            keep_days: 14,
            keep_size_bytes: Some(50_000_000),
        };

        let recent = evaluate_coarse(&target_with(1, 3, 100_000_000), &options);
        assert_eq!(recent, CoarseVerdict::TooRecent { idle_days: 3 });
        assert_eq!(
            recent.skip_reason().unwrap(),
            "newer than keep-days (last activity 3d ago)"
        );

        let small = evaluate_coarse(&target_with(1, 30, 1_048_576), &options);
        assert!(matches!(small, CoarseVerdict::BelowKeepSize { .. }));
        assert_eq!(
            small.skip_reason().unwrap(),
            "below keep-size (1.00 MiB < 47.68 MiB)"
        );

        let shared = evaluate_coarse(&target_with(3, 999, 100_000_000), &options);
        assert_eq!(shared.skip_reason().unwrap(), "shared target directory");

        let eligible = evaluate_coarse(&target_with(1, 30, 100_000_000), &options);
        assert_eq!(eligible.skip_reason(), None);
    }

    #[test]
    fn should_clean_coarse_false_when_target_is_shared_even_if_old_and_large() {
        // Regression test: a target_directory shared by multiple projects (e.g. one global
        // CARGO_TARGET_DIR for many repos) must never be coarse-cleaned based on a single
        // owner's age/size, since the other owners may still be actively using it.
        let target = target_with(34, 999, 100_000_000_000);
        let options = LevelAOptions {
            keep_days: 14,
            keep_size_bytes: Some(50_000_000),
        };
        assert!(!should_clean_coarse(&target, &options));
    }

    #[test]
    fn should_clean_coarse_false_when_target_is_overridden() {
        let mut target = target_with(1, 999, 100_000_000_000);
        target.has_target_override = true;
        target.target_path = PathBuf::from("/tmp/shared-target");
        let options = LevelAOptions {
            keep_days: 14,
            keep_size_bytes: None,
        };

        assert!(!should_clean_coarse(&target, &options));
        assert!(clean_coarse(&target, true, false).is_err());
    }

    #[test]
    fn clean_coarse_trash_moves_target_out_of_place_without_hard_delete() {
        let dir = std::env::temp_dir().join(format!("broom_level_a_trash_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let target_path = dir.join("target");
        std::fs::create_dir_all(&target_path).unwrap();
        std::fs::write(target_path.join("marker.txt"), b"artifact").unwrap();

        let target = ProjectTarget {
            project_path: dir.clone(),
            project_name: "dummy".to_string(),
            target_path: target_path.clone(),
            size_bytes: 8,
            last_modified: SystemTime::now() - Duration::from_secs(30 * 86400),
            has_target_override: false,
            has_local_target_override: false,
            owner_count: 1,
        };

        let freed = clean_coarse(&target, false, true).unwrap();
        assert!(freed > 0);
        assert!(
            !target_path.exists(),
            "trashed target dir must be gone from its original location"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
