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
    /// Whether this project's own `.cargo/config[.toml]` explicitly sets `build.target-dir`,
    /// distinct from a target relocated solely by the global `CARGO_TARGET_DIR` env var.
    pub has_local_target_override: bool,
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

/// Returns whether `walkdir` should descend into `entry` under the given discovery options.
pub fn should_enter_entry(entry: &walkdir::DirEntry, options: &DiscoverOptions) -> bool {
    let file_name = entry.file_name().to_string_lossy();
    if !options.hidden && entry.depth() > 0 && file_name.starts_with('.') {
        return false;
    }
    for pattern in &options.skip_patterns {
        if file_name == *pattern || entry.path().ends_with(pattern) {
            return false;
        }
    }
    for pattern in &options.ignore_patterns {
        if file_name == *pattern || entry.path().ends_with(pattern) {
            return false;
        }
    }
    true
}

/// Recursively search for Rust workspaces/projects and resolve their target directories.
pub fn discover_targets(root: &Path, options: &DiscoverOptions) -> Result<Vec<ProjectTarget>> {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut manifest_paths = Vec::new();

    let walker = WalkDir::new(&root)
        .into_iter()
        .filter_entry(|e| should_enter_entry(e, options));

    for entry in walker.filter_map(|e| e.ok()) {
        if entry.file_type().is_file() && entry.file_name() == "Cargo.toml" {
            // Avoid inspecting inside a target directory
            let is_inside_target = entry.path().components().any(|c| c.as_os_str() == "target");
            if !is_inside_target {
                manifest_paths.push(entry.path().to_path_buf());
            }
        }
    }

    // Resolve each manifest's metadata in parallel using a bounded thread pool.
    // Workspace-member deduplication happens right after, and `compute_directory_stats`
    // only runs once per unique canonical target directory (crucial when dozens of repos
    // share one large global CARGO_TARGET_DIR).
    let worker_count = std::thread::available_parallelism()
        .map(|n| n.get().clamp(1, 8))
        .unwrap_or(4)
        .min(manifest_paths.len().max(1));

    let metadata_results: Vec<(PathBuf, Option<ResolvedManifest>)> =
        if manifest_paths.len() <= 1 || worker_count == 1 {
            manifest_paths
                .into_iter()
                .map(|m| {
                    let r = resolve_manifest(&m);
                    (m, r)
                })
                .collect()
        } else {
            let chunk_size = manifest_paths.len().div_ceil(worker_count);
            let chunks: Vec<&[PathBuf]> = manifest_paths.chunks(chunk_size).collect();
            let mut results = Vec::with_capacity(manifest_paths.len());
            std::thread::scope(|scope| {
                let handles: Vec<_> = chunks
                    .into_iter()
                    .map(|chunk| {
                        scope.spawn(move || {
                            chunk
                                .iter()
                                .map(|m| (m.clone(), resolve_manifest(m)))
                                .collect::<Vec<_>>()
                        })
                    })
                    .collect();
                for handle in handles {
                    if let Ok(chunk_results) = handle.join() {
                        results.extend(chunk_results);
                    }
                }
            });
            results
        };

    // Deduplicate workspace roots and aggregate owners per canonical target directory.
    let mut resolved_targets: BTreeMap<PathBuf, ProjectTarget> = BTreeMap::new();
    let mut owner_counts: BTreeMap<PathBuf, usize> = BTreeMap::new();
    let mut processed_workspace_roots: HashSet<PathBuf> = HashSet::new();
    let known_roots: HashSet<PathBuf> = metadata_results
        .iter()
        .filter_map(|(_, resolved)| resolved.as_ref())
        .map(|info| info.project_path.clone())
        .collect();

    for (manifest_path, resolved) in metadata_results {
        let Some(info) = resolved else {
            continue;
        };

        // A manifest `cargo metadata` rejects has no known workspace. Inside another
        // project it is most likely a broken member or a test fixture, so leave it alone.
        if !info.from_metadata
            && manifest_path
                .ancestors()
                .skip(2)
                .any(|dir| known_roots.contains(dir))
        {
            continue;
        }

        // Every member resolves to the same workspace root, which owns the target once,
        // wherever the member lives and in whatever order the manifests were found.
        if !processed_workspace_roots.insert(info.project_path.clone()) {
            continue;
        }

        let key = shared_target_key(&info.target_path);
        *owner_counts.entry(key.clone()).or_insert(0) += 1;
        resolved_targets
            .entry(key)
            .and_modify(|existing| {
                existing.has_local_target_override |= info.has_local_target_override;
            })
            .or_insert(ProjectTarget {
                project_path: info.project_path,
                project_name: info.project_name,
                target_path: info.target_path,
                size_bytes: 0,
                last_modified: SystemTime::UNIX_EPOCH,
                has_target_override: info.has_target_override,
                has_local_target_override: info.has_local_target_override,
                owner_count: 0, // backfilled below
            });
    }

    let mut targets: Vec<ProjectTarget> = resolved_targets
        .into_iter()
        .map(|(key, mut target)| {
            target.owner_count = owner_counts[&key];
            if target.owner_count > 1 {
                target.project_name = format!(
                    "{} (+{} more, shared target)",
                    target.project_name,
                    target.owner_count - 1
                );
            }
            target
        })
        .collect();

    // Compute directory stats once per unique target directory (in parallel when > 1).
    let stats: Vec<(u64, SystemTime)> = if targets.len() <= 1 {
        targets
            .iter()
            .map(|t| compute_directory_stats(&t.target_path))
            .collect()
    } else {
        let stat_workers = std::thread::available_parallelism()
            .map(|n| n.get().clamp(1, 8))
            .unwrap_or(4)
            .min(targets.len());
        let chunk_size = targets.len().div_ceil(stat_workers);
        let chunks: Vec<&[ProjectTarget]> = targets.chunks(chunk_size).collect();
        let mut all_stats = Vec::with_capacity(targets.len());
        std::thread::scope(|scope| {
            let handles: Vec<_> = chunks
                .into_iter()
                .map(|chunk| {
                    scope.spawn(move || {
                        chunk
                            .iter()
                            .map(|t| compute_directory_stats(&t.target_path))
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            for handle in handles {
                if let Ok(chunk_stats) = handle.join() {
                    all_stats.extend(chunk_stats);
                }
            }
        });
        all_stats
    };

    for (target, (size_bytes, last_modified)) in targets.iter_mut().zip(stats) {
        target.size_bytes = size_bytes;
        target.last_modified = last_modified;
    }

    Ok(targets)
}

struct ResolvedManifest {
    project_path: PathBuf,
    project_name: String,
    target_path: PathBuf,
    has_target_override: bool,
    has_local_target_override: bool,
    /// False when `cargo metadata` failed and the paths are guessed from the manifest.
    from_metadata: bool,
}

fn resolve_manifest(manifest_path: &Path) -> Option<ResolvedManifest> {
    let project_dir = manifest_path
        .parent()
        .unwrap_or(Path::new(""))
        .to_path_buf();

    let mut cmd = MetadataCommand::new();
    cmd.manifest_path(manifest_path);
    cmd.current_dir(&project_dir);
    cmd.no_deps();

    match cmd.exec() {
        Ok(metadata) => {
            let ws_root = metadata.workspace_root.as_std_path().to_path_buf();
            let target_dir = metadata.target_directory.as_std_path().to_path_buf();
            if !target_dir.exists() {
                return None;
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

            let has_target_override = target_dir != normalize_target_dir(&ws_root.join("target"));
            let has_local_target_override = has_local_target_dir_config(&ws_root);

            Some(ResolvedManifest {
                project_path: ws_root,
                project_name,
                target_path: target_dir,
                has_target_override,
                has_local_target_override,
                from_metadata: true,
            })
        }
        Err(_) => {
            let fallback_target = project_dir.join("target");
            if !fallback_target.exists() {
                return None;
            }
            let project_name = read_crate_name_from_manifest(manifest_path).unwrap_or_else(|| {
                project_dir
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "project".to_string())
            });
            let has_local_target_override = has_local_target_dir_config(&project_dir);
            let has_target_override =
                std::env::var_os("CARGO_TARGET_DIR").is_some() || has_local_target_override;

            Some(ResolvedManifest {
                project_path: project_dir,
                project_name,
                target_path: fallback_target,
                has_target_override,
                has_local_target_override,
                from_metadata: false,
            })
        }
    }
}

/// Returns true if `<project_dir>/.cargo/config.toml` or `.cargo/config` explicitly sets
/// `build.target-dir`.
fn has_local_target_dir_config(project_dir: &Path) -> bool {
    for rel in [".cargo/config.toml", ".cargo/config"] {
        let cfg_path = project_dir.join(rel);
        if let Ok(contents) = std::fs::read_to_string(&cfg_path)
            && let Ok(val) = toml::from_str::<toml::Value>(&contents)
            && val
                .get("build")
                .and_then(|b| b.get("target-dir"))
                .and_then(|t| t.as_str())
                .is_some()
        {
            return true;
        }
    }
    false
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
/// directory. Cargo locks per profile, so the lock files live in `<target_dir>/<profile>/`
/// and, for cross builds, `<target_dir>/<triple>/<profile>/`. Callers must skip cleaning
/// such a target instead of deleting or pruning files out from under a build that is in
/// progress.
///
/// No lock file present means no cargo process has ever built here (or it predates
/// locking), which is not itself a sign of an active build, so that case returns false.
///
/// Symlinked profile directories (`target/debug` on a RAM disk, for example) are followed,
/// because fine cleaning follows them too.
pub fn is_build_running(target_dir: &Path) -> bool {
    WalkDir::new(target_dir)
        .min_depth(1)
        .max_depth(2)
        .follow_links(true)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_dir())
        .any(|dir| {
            CARGO_LOCK_FILES
                .iter()
                .any(|name| is_locked(&dir.path().join(name)))
        })
}

/// Lock files Cargo holds in a profile directory while it runs. Newer versions split the
/// original `.cargo-lock` and add one each for intermediate and final artifacts.
const CARGO_LOCK_FILES: [&str; 3] = [".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock"];

fn is_locked(lock_path: &Path) -> bool {
    let file = match std::fs::OpenOptions::new().write(true).open(lock_path) {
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

    #[test]
    fn should_enter_entry_leaves_out_hidden_skipped_and_ignored_paths() {
        let root = unique_dir("enter_entry").join(".root");
        for dir in [".hidden", "kept", "by-name", "group/by-path"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        let entered = |options: &DiscoverOptions| {
            let mut names: Vec<String> = WalkDir::new(&root)
                .into_iter()
                .filter_entry(|e| should_enter_entry(e, options))
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        };

        let patterns = vec!["by-name".to_string(), "group/by-path".to_string()];
        let skip = DiscoverOptions {
            skip_patterns: patterns.clone(),
            ..Default::default()
        };
        let ignore = DiscoverOptions {
            ignore_patterns: patterns,
            ..Default::default()
        };
        // The root counts even when it is hidden itself.
        assert_eq!(entered(&skip), [".root", "group", "kept"]);
        assert_eq!(entered(&ignore), [".root", "group", "kept"]);

        let hidden = DiscoverOptions {
            hidden: true,
            ..skip
        };
        assert_eq!(entered(&hidden), [".hidden", ".root", "group", "kept"]);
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
        std::fs::create_dir_all(dir.join("debug")).unwrap();
        File::create(dir.join("debug").join(".cargo-lock")).unwrap();
        assert!(!is_build_running(&dir));
    }

    #[test]
    fn is_build_running_true_while_a_profile_lock_is_held() {
        for (i, lock) in [
            "debug/.cargo-lock",
            "release/.cargo-build-lock",
            "x86_64-unknown-linux-gnu/debug/.cargo-lock",
        ]
        .iter()
        .enumerate()
        {
            let dir = unique_dir(&format!("held_{i}"));
            let lock_path = dir.join(lock);
            std::fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
            let holder = File::create(&lock_path).unwrap();
            holder.lock().unwrap();

            assert!(is_build_running(&dir), "{lock}");

            holder.unlock().unwrap();
            assert!(!is_build_running(&dir), "{lock}");
        }
    }
}
