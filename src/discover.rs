use anyhow::Result;
use cargo_metadata::MetadataCommand;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use walkdir::WalkDir;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectTarget {
    /// Path to the workspace root directory containing Cargo.toml
    pub project_path: PathBuf,
    /// Name of the project or workspace
    pub project_name: String,
    /// Absolute path to the resolved target directory
    pub target_path: PathBuf,
    /// Size of target directory in bytes
    pub size_bytes: u64,
    /// Last real build activity: newest file mtime in the target, ignoring background
    /// tooling metadata (see `compute_directory_stats`)
    pub last_modified: SystemTime,
    /// Whether target directory location is overridden via .cargo/config.toml or CARGO_TARGET_DIR
    pub has_target_override: bool,
    /// Number of distinct projects whose target_directory resolves to this same path
    /// (e.g. multiple repos sharing one global CARGO_TARGET_DIR). Level A must not
    /// coarse-clean a target directory with owner_count > 1: deleting it based on one
    /// project's inactivity would break the other owning projects.
    pub owner_count: usize,
}

#[derive(Debug, Clone, Default)]
pub struct DiscoverOptions {
    pub hidden: bool,
    pub skip_patterns: Vec<String>,
    pub ignore_patterns: Vec<String>,
}

/// Recursively search for Rust workspaces/projects and resolve their target directories.
pub fn discover_targets(root: &Path, options: &DiscoverOptions) -> Result<Vec<ProjectTarget>> {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut manifest_paths = Vec::new();

    let walker = WalkDir::new(&root).into_iter().filter_entry(|e| {
        let file_name = e.file_name().to_string_lossy();
        if !options.hidden && e.depth() > 0 && file_name.starts_with('.') {
            return false;
        }
        for pattern in &options.skip_patterns {
            if file_name == *pattern || e.path().ends_with(pattern) {
                return false;
            }
        }
        for pattern in &options.ignore_patterns {
            if file_name == *pattern || e.path().ends_with(pattern) {
                return false;
            }
        }
        true
    });

    for entry in walker.filter_map(|e| e.ok()) {
        if entry.file_type().is_file() && entry.file_name() == "Cargo.toml" {
            // Avoid inspecting inside a target directory
            let is_inside_target = entry.path().components().any(|c| c.as_os_str() == "target");
            if !is_inside_target {
                manifest_paths.push(entry.path().to_path_buf());
            }
        }
    }

    // Group manifest paths by workspace root to call cargo_metadata once per workspace root
    let mut resolved_targets: BTreeMap<PathBuf, ProjectTarget> = BTreeMap::new();
    let mut owner_counts: BTreeMap<PathBuf, usize> = BTreeMap::new();
    let mut processed_workspace_roots: HashSet<PathBuf> = HashSet::new();

    for manifest_path in manifest_paths {
        let project_dir = manifest_path
            .parent()
            .unwrap_or(Path::new(""))
            .to_path_buf();

        // Skip if this project directory belongs to an already processed workspace root
        if processed_workspace_roots
            .iter()
            .any(|ws_root| project_dir.starts_with(ws_root) && project_dir != *ws_root)
        {
            continue;
        }

        // Run cargo metadata from project_dir
        let mut cmd = MetadataCommand::new();
        cmd.manifest_path(&manifest_path);
        cmd.current_dir(&project_dir);
        cmd.no_deps(); // Speed up metadata fetching

        match cmd.exec() {
            Ok(metadata) => {
                let ws_root = metadata.workspace_root.as_std_path().to_path_buf();
                processed_workspace_roots.insert(ws_root.clone());

                let target_dir = metadata.target_directory.as_std_path().to_path_buf();
                if !target_dir.exists() {
                    continue; // Skip if target directory doesn't exist on disk
                }
                let target_dir = normalize_target_dir(&target_dir);

                let project_name = metadata
                    .root_package()
                    .map(|p| p.name.clone())
                    .or_else(|| {
                        metadata
                            .workspace_packages()
                            .first()
                            .map(|p| p.name.clone())
                    })
                    .unwrap_or_else(|| {
                        ws_root
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| "workspace".to_string())
                    });

                let (size_bytes, last_modified) = compute_directory_stats(&target_dir);

                // A target_directory that differs from the plain <workspace_root>/target
                // default is overridden, whether via CARGO_TARGET_DIR or .cargo/config.toml.
                let has_target_override =
                    target_dir != normalize_target_dir(&ws_root.join("target"));

                let key = shared_target_key(&target_dir);
                *owner_counts.entry(key.clone()).or_insert(0) += 1;
                resolved_targets.entry(key).or_insert(ProjectTarget {
                    project_path: ws_root,
                    project_name,
                    target_path: target_dir,
                    size_bytes,
                    last_modified,
                    has_target_override,
                    owner_count: 0, // backfilled below once every manifest has been processed
                });
            }
            Err(_) => {
                // If cargo_metadata fails (e.g. invalid Cargo.toml), fallback to standard target/ subfolder check
                let fallback_target = project_dir.join("target");
                if fallback_target.exists() {
                    let project_name = read_crate_name_from_manifest(&manifest_path)
                        .unwrap_or_else(|| {
                            project_dir
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_else(|| "project".to_string())
                        });
                    let (size_bytes, last_modified) = compute_directory_stats(&fallback_target);
                    // cargo_metadata failed, so the true resolved target is unknown; fall back
                    // to the env-var/config-presence heuristic as a best-effort signal.
                    let has_target_override = check_target_override(&project_dir);

                    let key = shared_target_key(&fallback_target);
                    *owner_counts.entry(key.clone()).or_insert(0) += 1;
                    resolved_targets.entry(key).or_insert(ProjectTarget {
                        project_path: project_dir,
                        project_name,
                        target_path: fallback_target,
                        size_bytes,
                        last_modified,
                        has_target_override,
                        owner_count: 0, // backfilled below once every manifest has been processed
                    });
                }
            }
        }
    }

    let mut targets = Vec::with_capacity(resolved_targets.len());
    for (key, mut target) in resolved_targets {
        target.owner_count = owner_counts[&key];
        if target.owner_count > 1 {
            target.project_name = format!(
                "{} (+{} more, shared target)",
                target.project_name,
                target.owner_count - 1
            );
        }
        targets.push(target);
    }

    Ok(targets)
}

/// Cargo resolves a relative target directory (`build.target-dir` relative to the parent
/// of the `.cargo` directory holding the config file, `CARGO_TARGET_DIR` relative to its
/// working directory) by joining it without normalising, so two projects sharing
/// `../shared-target` report `a/../shared-target` and `b/../shared-target`. This resolves
/// `..` and symlinked ancestors but keeps the last component as is, so a symlinked
/// `target` is still recognised as one by `level_a`.
fn normalize_target_dir(path: &Path) -> PathBuf {
    match (path.parent().map(Path::canonicalize), path.file_name()) {
        (Some(Ok(parent)), Some(name)) => parent.join(name),
        _ => path.to_path_buf(),
    }
}

/// Identity of a target directory on disk: two paths that reach the same directory, even
/// through symlinks, are one (shared) target.
fn shared_target_key(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn read_crate_name_from_manifest(manifest_path: &Path) -> Option<String> {
    if let Ok(content) = std::fs::read_to_string(manifest_path)
        && let Ok(toml_val) = toml::from_str::<toml::Value>(&content)
        && let Some(pkg) = toml_val.get("package")
        && let Some(name) = pkg.get("name").and_then(|n| n.as_str())
    {
        return Some(name.to_string());
    }
    None
}

/// Files that Cargo and editor tooling rewrite on every invocation, including the
/// background `cargo check` runs of rust-analyzer: dep-info (`*.d`), the build lock,
/// the cached `rustc -vV` output and the cache-dir marker. They say nothing about
/// whether anyone is actually building here, so they must not keep a target "fresh".
fn is_background_metadata(path: &Path) -> bool {
    match path.file_name().and_then(|n| n.to_str()) {
        Some(".cargo-lock" | ".rustc_info.json" | "CACHEDIR.TAG") => true,
        Some(name) => name.ends_with(".d"),
        None => false,
    }
}

/// Recursively computes directory size in bytes and the target's last real activity: the
/// newest mtime among its files, ignoring [background tooling metadata](is_background_metadata)
/// and directory entries (a directory's mtime moves whenever any file inside is replaced).
/// A directory without any other file falls back to its own mtime.
pub fn compute_directory_stats(dir: &Path) -> (u64, SystemTime) {
    let mut total_size = 0u64;
    let mut latest_mtime = SystemTime::UNIX_EPOCH;

    for entry in WalkDir::new(dir).into_iter().filter_map(|e| e.ok()) {
        if let Ok(metadata) = entry.metadata()
            && metadata.is_file()
        {
            total_size += metadata.len();
            if is_background_metadata(entry.path()) {
                continue;
            }
            if let Ok(mtime) = metadata.modified()
                && mtime > latest_mtime
            {
                latest_mtime = mtime;
            }
        }
    }

    if latest_mtime == SystemTime::UNIX_EPOCH {
        latest_mtime = dir
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::now());
    }

    (total_size, latest_mtime)
}

/// Returns true if a `cargo build` (or any other cargo invocation) currently holds the
/// exclusive lock cargo itself uses to coordinate concurrent access to this target
/// directory (`<target_dir>/.cargo-lock`). Callers must skip cleaning such a target
/// instead of deleting or pruning files out from under a build that is in progress.
///
/// No lock file present means no cargo process has ever built here (or it predates
/// locking), which is not itself a sign of an active build, so that case returns false.
pub fn is_build_running(target_dir: &Path) -> bool {
    let lock_path = target_dir.join(".cargo-lock");
    let file = match std::fs::OpenOptions::new().write(true).open(&lock_path) {
        Ok(file) => file,
        Err(_) => return false,
    };

    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            false
        }
        Err(_) => true,
    }
}

fn check_target_override(project_dir: &Path) -> bool {
    if std::env::var_os("CARGO_TARGET_DIR").is_some() {
        return true;
    }
    let config_toml = project_dir.join(".cargo").join("config.toml");
    let config = project_dir.join(".cargo").join("config");
    config_toml.exists() || config.exists()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;

    fn unique_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "broom_discover_test_{}_{}",
            name,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn set_mtime(path: &Path, days_ago: u64) {
        let time = SystemTime::now() - std::time::Duration::from_secs(days_ago * 86400);
        filetime::set_file_mtime(path, filetime::FileTime::from_system_time(time)).unwrap();
    }

    fn age_days(mtime: SystemTime) -> u64 {
        SystemTime::now().duration_since(mtime).unwrap().as_secs() / 86400
    }

    #[test]
    fn background_metadata_does_not_refresh_a_target() {
        let dir = unique_dir("freshness_metadata");
        let deps = dir.join("debug").join("deps");
        std::fs::create_dir_all(&deps).unwrap();
        let artifact = deps.join("libfoo-1234.rlib");
        std::fs::write(&artifact, b"rlib").unwrap();
        set_mtime(&artifact, 30);
        // Written by rust-analyzer's background `cargo check` just now.
        for name in [".cargo-lock", ".rustc_info.json", "CACHEDIR.TAG"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        std::fs::write(dir.join("debug").join("foo.d"), b"x").unwrap();
        std::fs::write(deps.join("foo-1234.d"), b"x").unwrap();
        // Directory mtimes are fresh too, because files were just created in them.
        set_mtime(&artifact, 30);

        let (size, latest) = compute_directory_stats(&dir);
        assert_eq!(age_days(latest), 30);
        assert!(size >= 4 + 5, "metadata files still count towards the size");
    }

    #[test]
    fn real_build_output_still_refreshes_a_target() {
        let dir = unique_dir("freshness_real");
        let old = dir.join("old.rlib");
        let new = dir.join("new.rlib");
        std::fs::write(&old, b"a").unwrap();
        std::fs::write(&new, b"b").unwrap();
        set_mtime(&old, 30);
        set_mtime(&new, 1);

        assert_eq!(age_days(compute_directory_stats(&dir).1), 1);
    }

    #[test]
    fn target_with_only_metadata_falls_back_to_directory_mtime() {
        let dir = unique_dir("freshness_only_metadata");
        std::fs::write(dir.join(".cargo-lock"), b"").unwrap();
        std::fs::write(dir.join("a.d"), b"x").unwrap();
        set_mtime(&dir.join(".cargo-lock"), 40);
        filetime::set_file_mtime(
            &dir,
            filetime::FileTime::from_system_time(
                SystemTime::now() - std::time::Duration::from_secs(20 * 86400),
            ),
        )
        .unwrap();

        assert_eq!(age_days(compute_directory_stats(&dir).1), 20);
    }

    #[test]
    fn empty_target_uses_its_directory_mtime() {
        let dir = unique_dir("freshness_empty");
        let (size, latest) = compute_directory_stats(&dir);
        assert_eq!(size, 0);
        assert_eq!(age_days(latest), 0);
    }

    #[test]
    fn is_build_running_false_when_no_lock_file_exists() {
        let dir = unique_dir("no_lock");
        assert!(!is_build_running(&dir));
    }

    #[test]
    fn is_build_running_false_when_lock_file_is_unlocked() {
        let dir = unique_dir("unlocked");
        File::create(dir.join(".cargo-lock")).unwrap();
        assert!(!is_build_running(&dir));
    }

    #[test]
    fn is_build_running_true_while_lock_is_held() {
        let dir = unique_dir("held");
        let lock_path = dir.join(".cargo-lock");
        let holder = File::create(&lock_path).unwrap();
        holder.lock().unwrap();

        assert!(is_build_running(&dir));

        holder.unlock().unwrap();
        assert!(!is_build_running(&dir));
    }
}
