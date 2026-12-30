use broom::commands::{Command, DoctorArgs, InspectArgs, SubcommandOptions, ToolchainsArgs};
use broom::discover::{DiscoverOptions, discover_targets};
use broom::level_a::{LevelAOptions, clean_coarse, should_clean_coarse};
use broom::level_b::{LevelBOptions, clean_fine};
use broom::report::OutputFormat;
use broom::{BroomRunnerOptions, run_broom};
use runemark::ColorMode;
use std::fs;
use std::path::PathBuf;
use std::process::Command as ProcessCommand;

/// In-process tests call `cargo metadata` themselves, which honours a `CARGO_TARGET_DIR`
/// inherited from the developer's shell and would mark every target as overridden.
/// Clear it once, before any test touches the environment; every test calls this first.
fn isolate_env() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // SAFETY: every test calls this before doing anything else, and `Once` blocks
        // concurrent callers until the variable is removed, so no other thread is
        // reading or writing the environment at this point.
        unsafe { std::env::remove_var("CARGO_TARGET_DIR") };
    });
}

fn create_temp_workspace(name: &str) -> PathBuf {
    let temp_dir = std::env::temp_dir().join(format!("broom_test_{}_{}", name, std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    let manifest = r#"[package]
name = "dummy-pkg"
version = "0.1.0"
edition = "2021"
"#;
    fs::write(temp_dir.join("Cargo.toml"), manifest).unwrap();

    let lock = r#"
[[package]]
name = "dummy-pkg"
version = "0.1.0"

[[package]]
name = "serde"
version = "1.0.200"
"#;
    fs::write(temp_dir.join("Cargo.lock"), lock).unwrap();

    let target_dir = temp_dir.join("target");
    let debug_dir = target_dir.join("debug");
    let fp_dir = debug_dir
        .join(".fingerprint")
        .join("dummy-pkg-1234567890abcdef");
    let deps_dir = debug_dir.join("deps");

    fs::create_dir_all(&fp_dir).unwrap();
    fs::create_dir_all(&deps_dir).unwrap();

    fs::write(fp_dir.join("invokation-12345"), "fp contents").unwrap();
    // Real Cargo fingerprint dirs carry a `<kind>-<crate>.json` file with a `rustc`
    // field; broom::level_b now requires one to accept the entry as valid.
    fs::write(fp_dir.join("lib-dummy-pkg.json"), r#"{"rustc":42}"#).unwrap();
    fs::write(
        deps_dir.join("libdummy_pkg-1234567890abcdef.rlib"),
        "rlib binary bytes",
    )
    .unwrap();

    temp_dir
}

fn cargo_broom_command() -> ProcessCommand {
    let mut command = ProcessCommand::new(env!("CARGO_BIN_EXE_cargo-broom"));
    command.env_remove("CARGO_TARGET_DIR");
    command
}

/// `cargo broom registry` on a temporary Cargo home. `HOME` points there as well, so that
/// a broken `CARGO_HOME` lookup cannot reach the real registry.
fn registry_command(cargo_home: &std::path::Path) -> ProcessCommand {
    let mut command = cargo_broom_command();
    command
        .env("CARGO_HOME", cargo_home)
        .env("HOME", cargo_home)
        .env("USERPROFILE", cargo_home)
        .arg("registry");
    command
}

#[test]
fn test_discover_targets() {
    isolate_env();
    let ws = create_temp_workspace("discover");
    let opts = DiscoverOptions::default();
    let targets = discover_targets(&ws, &opts).unwrap();
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].project_name, "dummy-pkg");
    assert_eq!(targets[0].owner_count, 1);
    let _ = fs::remove_dir_all(ws);
}

/// Regression test for a global CARGO_TARGET_DIR scenario: multiple distinct projects whose
/// target_directory resolves to the exact same physical path (via .cargo/config.toml
/// target-dir here, equivalent to a shared CARGO_TARGET_DIR env var) must collapse into a
/// single ProjectTarget with owner_count reflecting all owners, not silently drop all but one.
#[test]
fn test_discover_targets_shared_target_dir_tracks_all_owners() {
    isolate_env();
    let parent =
        std::env::temp_dir().join(format!("broom_test_shared_parent_{}", std::process::id()));
    let _ = fs::remove_dir_all(&parent);
    fs::create_dir_all(&parent).unwrap();

    let shared_target = parent.join("shared_target");
    fs::create_dir_all(&shared_target).unwrap();

    for name in ["proj-a", "proj-b"] {
        let proj_dir = parent.join(name);
        fs::create_dir_all(proj_dir.join(".cargo")).unwrap();
        fs::create_dir_all(proj_dir.join("src")).unwrap();
        fs::write(
            proj_dir.join("Cargo.toml"),
            format!(
                "[package]\nname = \"{}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
                name
            ),
        )
        .unwrap();
        // A real crate target is required, otherwise `cargo metadata` errors out and
        // discover_targets falls back to the (config-oblivious) <project_dir>/target guess,
        // which would never exercise the shared target-dir path this test is verifying.
        fs::write(proj_dir.join("src").join("lib.rs"), "").unwrap();
        fs::write(
            proj_dir.join(".cargo").join("config.toml"),
            format!("[build]\ntarget-dir = '{}'\n", shared_target.display()),
        )
        .unwrap();
    }

    let opts = DiscoverOptions::default();
    let targets = discover_targets(&parent, &opts).unwrap();

    assert_eq!(
        targets.len(),
        1,
        "both projects resolve to the same physical target dir, so exactly one ProjectTarget must represent it"
    );
    assert_eq!(targets[0].owner_count, 2);
    assert!(targets[0].has_target_override);
    assert!(targets[0].project_name.contains("+1 more"));

    let _ = fs::remove_dir_all(&parent);
}

#[test]
fn test_level_a_coarse_cleaning() {
    isolate_env();
    let ws = create_temp_workspace("level_a");
    let opts = DiscoverOptions::default();
    let targets = discover_targets(&ws, &opts).unwrap();
    let target = &targets[0];

    let level_a_opts = LevelAOptions {
        keep_days: 0, // 0 days means immediately eligible for coarse clean
        keep_size_bytes: None,
    };

    assert!(should_clean_coarse(target, &level_a_opts));

    let freed = clean_coarse(target, false, false).unwrap();
    assert!(freed > 0);
    assert!(!target.target_path.exists());

    let _ = fs::remove_dir_all(ws);
}

#[test]
fn test_level_b_fine_cleaning() {
    isolate_env();
    let ws = create_temp_workspace("level_b");

    // Add a second older fingerprint for the same crate to simulate stale artifacts
    let debug_dir = ws.join("target").join("debug");
    let old_fp_dir = debug_dir
        .join(".fingerprint")
        .join("dummy-pkg-0000000000000000");
    let deps_dir = debug_dir.join("deps");
    fs::create_dir_all(&old_fp_dir).unwrap();
    fs::write(old_fp_dir.join("invokation-00000"), "old fp contents").unwrap();
    fs::write(old_fp_dir.join("lib-dummy-pkg.json"), r#"{"rustc":42}"#).unwrap();
    fs::write(
        deps_dir.join("libdummy_pkg-0000000000000000.rlib"),
        "old rlib binary bytes",
    )
    .unwrap();
    let old = filetime::FileTime::from_system_time(
        std::time::SystemTime::now() - std::time::Duration::from_secs(30 * 86400),
    );
    for path in [
        old_fp_dir.join("invokation-00000"),
        old_fp_dir.join("lib-dummy-pkg.json"),
        old_fp_dir,
    ] {
        filetime::set_file_mtime(path, old).unwrap();
    }

    let opts = DiscoverOptions::default();
    let targets = discover_targets(&ws, &opts).unwrap();
    let target = &targets[0];

    let level_b_opts = LevelBOptions {
        keep_days: 14,
        keep_days_incremental: None,
        keep_days_doc: None,
        toolchains: Vec::new(),
        installed: false,
        experimental_fingerprints: true,
        tests_only: false,
        clean_incremental: false,
        clean_doc: false,
    };

    let summary = clean_fine(target, &level_b_opts, false).unwrap();
    assert_eq!(summary.total_fingerprints, 2);
    assert_eq!(summary.stale_fingerprints, 1);
    assert!(summary.reclaimed_bytes > 0);

    let _ = fs::remove_dir_all(ws);
}

#[test]
fn test_clean_incremental_and_doc() {
    isolate_env();
    let ws = create_temp_workspace("inc_doc");
    let target_dir = ws.join("target");
    let debug_dir = target_dir.join("debug");
    let inc_dir = debug_dir.join("incremental");
    let doc_dir = target_dir.join("doc");

    fs::create_dir_all(&inc_dir).unwrap();
    fs::create_dir_all(&doc_dir).unwrap();

    fs::write(inc_dir.join("cache.bin"), "incremental build cache").unwrap();
    fs::write(doc_dir.join("index.html"), "<h1>Rustdoc</h1>").unwrap();

    let opts = DiscoverOptions::default();
    let targets = discover_targets(&ws, &opts).unwrap();
    let target = &targets[0];

    let level_b_opts = LevelBOptions {
        keep_days: 14,
        keep_days_incremental: None,
        keep_days_doc: None,
        toolchains: Vec::new(),
        installed: false,
        experimental_fingerprints: false,
        tests_only: false,
        clean_incremental: true,
        clean_doc: true,
    };

    let summary = clean_fine(target, &level_b_opts, false).unwrap();
    assert!(summary.reclaimed_bytes > 0);
    assert!(!inc_dir.exists());
    assert!(!doc_dir.exists());

    let _ = fs::remove_dir_all(ws);
}

#[test]
fn test_command_inspect_and_doctor() {
    isolate_env();
    let ws = create_temp_workspace("cmd");
    let discover = DiscoverOptions::default();

    let mut out_inspect = Vec::new();
    let inspect_cmd = Command::Inspect(InspectArgs {
        path: Some(ws.clone()),
    });
    inspect_cmd
        .run(
            SubcommandOptions {
                default_root: None,
                discover: &discover,
                output_format: OutputFormat::Tty,
                color_mode: ColorMode::Never,
                dry_run: true,
                auto_confirm: false,
                details: false,
            },
            &mut out_inspect,
        )
        .unwrap();
    let inspect_output = String::from_utf8(out_inspect).unwrap();
    assert!(inspect_output.contains("cargo-broom Inspect"));
    assert!(inspect_output.contains("dummy-pkg"));

    let mut out_doctor = Vec::new();
    let doctor_cmd = Command::Doctor(DoctorArgs {
        path: Some(ws.clone()),
    });
    doctor_cmd
        .run(
            SubcommandOptions {
                default_root: None,
                discover: &discover,
                output_format: OutputFormat::Tty,
                color_mode: ColorMode::Never,
                dry_run: true,
                auto_confirm: false,
                details: false,
            },
            &mut out_doctor,
        )
        .unwrap();
    let doctor_output = String::from_utf8(out_doctor).unwrap();
    assert!(doctor_output.contains("cargo-broom doctor"));

    let _ = fs::remove_dir_all(ws);
}

#[test]
fn test_command_registry_and_toolchains() {
    isolate_env();
    let ws = create_temp_workspace("reg_tc");
    let discover = DiscoverOptions::default();

    let cargo_home = ws.join("cargo-home");
    fs::create_dir_all(cargo_home.join("registry")).unwrap();
    let reg_output = registry_command(&cargo_home)
        .arg(&ws)
        .arg("--dry-run")
        .output()
        .unwrap();
    let reg_output = String::from_utf8(reg_output.stdout).unwrap();
    assert!(reg_output.contains("cargo-broom Registry Sweep"));

    let mut out_tc = Vec::new();
    let tc_cmd = Command::Toolchains(ToolchainsArgs {
        path: Some(ws.clone()),
    });
    tc_cmd
        .run(
            SubcommandOptions {
                default_root: None,
                discover: &discover,
                output_format: OutputFormat::Tty,
                color_mode: ColorMode::Never,
                dry_run: true,
                auto_confirm: false,
                details: false,
            },
            &mut out_tc,
        )
        .unwrap();
    let tc_output = String::from_utf8(out_tc).unwrap();
    assert!(tc_output.contains("cargo-broom Toolchain Inspection"));

    let _ = fs::remove_dir_all(ws);
}

#[test]
fn test_run_broom_dry_run_json() {
    isolate_env();
    let ws = create_temp_workspace("dry_run_json");
    let mut out = Vec::new();

    let opts = BroomRunnerOptions {
        root_path: ws.clone(),
        dry_run: true,
        interactive: false,
        auto_confirm: true,
        keep_days: 14,
        keep_days_incremental: None,
        keep_days_doc: None,
        keep_size_bytes: None,
        experimental_fine: false,
        fine_only: false,
        coarse_only: false,
        toolchains: Vec::new(),
        installed: false,
        tests_only: false,
        clean_incremental: false,
        clean_doc: false,
        trash: false,
        history: false,
        hidden: false,
        skip: Vec::new(),
        ignore: Vec::new(),
        output_format: OutputFormat::Json,
        color_mode: ColorMode::Never,
        details: false,
        rerun_args: Vec::new(),
    };

    run_broom(opts, &mut out).unwrap();
    let json_output = String::from_utf8(out).unwrap();
    let json_val: serde_json::Value = serde_json::from_str(&json_output).unwrap();

    assert_eq!(json_val["dry_run"], true);
    assert_eq!(json_val["total_projects_scanned"], 1);

    let _ = fs::remove_dir_all(ws);
}

/// Regression test: a target directory whose `.cargo-lock` is held by a running `cargo`
/// process must be skipped entirely, even when it is otherwise eligible for an immediate
/// coarse clean (`keep_days: 0`) and the run is non-interactive/auto-confirmed.
#[test]
fn test_run_broom_skips_target_with_active_build_lock() {
    isolate_env();
    let ws = create_temp_workspace("locked_target");
    let lock_path = ws.join("target").join("debug").join(".cargo-lock");
    let holder = fs::File::create(&lock_path).unwrap();
    holder.lock().unwrap();

    let mut out = Vec::new();
    let opts = BroomRunnerOptions {
        root_path: ws.clone(),
        dry_run: false,
        interactive: false,
        auto_confirm: true,
        keep_days: 0,
        keep_days_incremental: None,
        keep_days_doc: None,
        keep_size_bytes: None,
        experimental_fine: false,
        fine_only: false,
        coarse_only: false,
        toolchains: Vec::new(),
        installed: false,
        tests_only: false,
        clean_incremental: false,
        clean_doc: false,
        trash: false,
        history: false,
        hidden: false,
        skip: Vec::new(),
        ignore: Vec::new(),
        output_format: OutputFormat::Json,
        color_mode: ColorMode::Never,
        details: false,
        rerun_args: Vec::new(),
    };

    run_broom(opts, &mut out).unwrap();
    let json_val: serde_json::Value = serde_json::from_slice(&out).unwrap();

    assert_eq!(json_val["coarse_cleaned_count"], 0);
    assert_eq!(json_val["skipped_count"], 1);
    assert!(
        ws.join("target").exists(),
        "locked target dir must not be deleted"
    );

    holder.unlock().unwrap();
    let _ = fs::remove_dir_all(ws);
}

#[test]
fn cli_refuses_unconfirmed_cleanup() {
    isolate_env();
    let ws = create_temp_workspace("cli_unconfirmed");
    let output = cargo_broom_command().arg(&ws).output().unwrap();

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("refusing to delete"));
    assert!(ws.join("target").exists());

    let _ = fs::remove_dir_all(ws);
}

#[test]
fn cli_yes_allows_standard_coarse_cleanup() {
    isolate_env();
    let ws = create_temp_workspace("cli_confirmed");
    let output = cargo_broom_command()
        .args(["--yes", "--coarse-only", "--keep-days", "0"])
        .arg(&ws)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!ws.join("target").exists());

    let _ = fs::remove_dir_all(ws);
}

#[test]
fn cli_project_runs_cleanup_for_exact_project() {
    isolate_env();
    let ws = create_temp_workspace("cli_project");
    let output = cargo_broom_command()
        .args(["project"])
        .arg(&ws)
        .args(["--yes", "--coarse-only", "--keep-days", "0"])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!ws.join("target").exists());

    let _ = fs::remove_dir_all(ws);
}

#[test]
fn cli_never_coarse_cleans_overridden_target() {
    isolate_env();
    let ws = create_temp_workspace("cli_override");
    let shared_target = ws.join("shared-target");
    fs::rename(ws.join("target"), &shared_target).unwrap();
    fs::create_dir_all(ws.join("src")).unwrap();
    fs::write(ws.join("src/lib.rs"), "").unwrap();
    fs::create_dir_all(ws.join(".cargo")).unwrap();
    fs::write(
        ws.join(".cargo/config.toml"),
        format!("[build]\ntarget-dir = '{}'\n", shared_target.display()),
    )
    .unwrap();

    let output = cargo_broom_command()
        .args(["--yes", "--coarse-only", "--keep-days", "0"])
        .arg(&ws)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(shared_target.exists());

    let _ = fs::remove_dir_all(ws);
}

#[test]
fn cli_fingerprint_parse_error_never_falls_back_to_coarse() {
    isolate_env();
    let ws = create_temp_workspace("cli_bad_fingerprint");
    fs::create_dir_all(ws.join("target/debug/.fingerprint/unsupported-layout")).unwrap();

    let output = cargo_broom_command()
        .args(["--yes", "--experimental-fine", "--keep-days", "999"])
        .arg(&ws)
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert!(ws.join("target").exists());
    assert!(String::from_utf8_lossy(&output.stderr).contains("could not be cleaned"));

    let _ = fs::remove_dir_all(ws);
}

#[test]
fn cli_registry_refuses_unconfirmed_cleanup() {
    isolate_env();
    let ws = create_temp_workspace("cli_registry_guard");
    let cargo_home = ws.join("cargo-home");
    let crate_file = cargo_home
        .join("registry/cache/index.example")
        .join("unused-1.0.0.crate");
    fs::create_dir_all(crate_file.parent().unwrap()).unwrap();
    fs::write(&crate_file, "crate archive").unwrap();

    let output = registry_command(&cargo_home).arg(&ws).output().unwrap();

    assert!(!output.status.success());
    assert!(crate_file.exists());
    assert!(String::from_utf8_lossy(&output.stderr).contains("without --dry-run or --yes"));

    let dry_run = registry_command(&cargo_home)
        .arg(&ws)
        .arg("--dry-run")
        .output()
        .unwrap();
    assert!(dry_run.status.success());
    assert!(crate_file.exists());

    let confirmed = registry_command(&cargo_home)
        .arg(&ws)
        .arg("--yes")
        .output()
        .unwrap();
    assert!(
        confirmed.status.success(),
        "{}",
        String::from_utf8_lossy(&confirmed.stderr)
    );
    assert!(!crate_file.exists());

    let _ = fs::remove_dir_all(ws);
}

#[test]
fn cli_does_not_prune_fingerprints_without_experimental_opt_in() {
    isolate_env();
    let ws = create_temp_workspace("cli_no_experimental_fine");
    let fingerprint = ws.join("target/debug/.fingerprint/dummy-pkg-1234567890abcdef");

    let output = cargo_broom_command()
        .args(["--yes", "--keep-days", "999"])
        .arg(&ws)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(fingerprint.exists());

    let _ = fs::remove_dir_all(ws);
}

#[test]
fn cli_rejects_invalid_config_and_conflicting_modes() {
    isolate_env();
    let ws = create_temp_workspace("cli_invalid_config");
    let config = ws.join("invalid.toml");
    fs::write(&config, "keep_dayz = 7\n").unwrap();

    let invalid_config = cargo_broom_command()
        .args(["--dry-run", "--config"])
        .arg(&config)
        .arg(&ws)
        .output()
        .unwrap();
    assert!(!invalid_config.status.success());
    assert!(String::from_utf8_lossy(&invalid_config.stderr).contains("Failed to parse"));

    let conflicting = cargo_broom_command()
        .args(["--dry-run", "--coarse-only", "--clean-doc"])
        .arg(&ws)
        .output()
        .unwrap();
    assert!(!conflicting.status.success());

    let _ = fs::remove_dir_all(ws);
}

/// A minimal crate `cargo metadata` accepts, optionally with a `.cargo/config.toml`.
fn create_crate(dir: &std::path::Path, name: &str, cargo_config: Option<&str>) {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
    )
    .unwrap();
    fs::write(dir.join("src/lib.rs"), "").unwrap();
    if let Some(config) = cargo_config {
        fs::create_dir_all(dir.join(".cargo")).unwrap();
        fs::write(dir.join(".cargo/config.toml"), config).unwrap();
    }
}

fn create_temp_parent(name: &str) -> PathBuf {
    let parent = std::env::temp_dir().join(format!("broom_test_{}_{}", name, std::process::id()));
    let _ = fs::remove_dir_all(&parent);
    fs::create_dir_all(&parent).unwrap();
    parent
}

/// Regression test: a relative `target-dir` in `.cargo/config.toml` is resolved by Cargo
/// against each project's own directory (`proj-a/../shared-target`,
/// `proj-b/../shared-target`). Both must still be recognised as one shared target,
/// listed once and counted once.
#[test]
fn test_discover_targets_relative_config_target_dir_is_shared() {
    isolate_env();
    let parent = create_temp_parent("relative_config_target");
    let shared_target = parent.join("shared-target");
    fs::create_dir_all(&shared_target).unwrap();
    fs::write(shared_target.join("artifact"), vec![0u8; 1000]).unwrap();

    for name in ["proj-a", "proj-b"] {
        create_crate(
            &parent.join(name),
            name,
            Some("[build]\ntarget-dir = \"../shared-target\"\n"),
        );
    }

    let targets = discover_targets(&parent, &DiscoverOptions::default()).unwrap();

    assert_eq!(targets.len(), 1, "{targets:#?}");
    assert_eq!(targets[0].owner_count, 2);
    assert!(targets[0].has_target_override);
    assert_eq!(
        targets[0].target_path,
        shared_target.canonicalize().unwrap()
    );
    assert_eq!(targets[0].size_bytes, 1000);

    let _ = fs::remove_dir_all(&parent);
}

/// Regression test: a relative `CARGO_TARGET_DIR` is resolved by Cargo against the
/// directory it runs in, so it has the same per-project `..` problem as a relative
/// config `target-dir`.
#[test]
fn cli_inspect_relative_cargo_target_dir_is_shared() {
    isolate_env();
    let parent = create_temp_parent("relative_env_target");
    let shared_target = parent.join("env-target");
    fs::create_dir_all(&shared_target).unwrap();
    fs::write(shared_target.join("artifact"), vec![0u8; 1000]).unwrap();
    for name in ["proj-a", "proj-b"] {
        create_crate(&parent.join(name), name, None);
    }

    let output = cargo_broom_command()
        .env("CARGO_TARGET_DIR", "../env-target")
        .args(["inspect", "--format", "json"])
        .arg(&parent)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let targets: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let targets = targets.as_array().unwrap();
    assert_eq!(targets.len(), 1, "{targets:#?}");
    assert_eq!(targets[0]["owner_count"], 2);
    assert_eq!(targets[0]["size_bytes"], 1000);

    let _ = fs::remove_dir_all(&parent);
}

/// Regression test: runemark cuts a finding group short with "use --details to view
/// all", so `--details` must exist and show every entry.
#[test]
fn cli_details_shows_every_finding() {
    isolate_env();
    let parent = create_temp_parent("budget_details");
    let names = ["alpha", "bravo", "charlie", "delta"];
    for name in names {
        let dir = parent.join(name);
        create_crate(&dir, name, None);
        fs::create_dir_all(dir.join("target")).unwrap();
        fs::write(dir.join("target/artifact"), "build output").unwrap();
    }

    let budget = |extra: &[&str]| {
        let output = cargo_broom_command()
            .args(["budget", "--limit", "1B", "--color", "never"])
            .args(extra)
            .arg(&parent)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };

    let compact = budget(&[]);
    assert!(compact.contains("1 more finding(s) (use --details to view all)"));

    let detailed = budget(&["--details"]);
    for name in names {
        assert!(detailed.contains(name), "{name} missing:\n{detailed}");
    }
    assert!(!detailed.contains("more finding(s)"), "{detailed}");

    let _ = fs::remove_dir_all(&parent);
}

fn dry_run_opts(root: PathBuf, format: OutputFormat) -> BroomRunnerOptions {
    BroomRunnerOptions {
        root_path: root,
        dry_run: true,
        interactive: false,
        auto_confirm: false,
        keep_days: 14,
        keep_days_incremental: None,
        keep_days_doc: None,
        keep_size_bytes: None,
        experimental_fine: false,
        fine_only: false,
        coarse_only: false,
        toolchains: Vec::new(),
        installed: false,
        tests_only: false,
        clean_incremental: false,
        clean_doc: false,
        trash: false,
        history: false,
        hidden: false,
        skip: Vec::new(),
        ignore: Vec::new(),
        output_format: format,
        color_mode: ColorMode::Never,
        details: false,
        rerun_args: Vec::new(),
    }
}

/// A run that cleans nothing must say what it left alone and why, instead of looking
/// like a run over an already-clean tree.
#[test]
fn skipped_targets_are_reported_with_reason_and_size() {
    isolate_env();
    let ws = create_temp_workspace("skipped_report");

    let mut json = Vec::new();
    run_broom(dry_run_opts(ws.clone(), OutputFormat::Json), &mut json).unwrap();
    let json: serde_json::Value = serde_json::from_slice(&json).unwrap();
    assert_eq!(json["skipped_count"], 1);
    assert!(json["skipped_bytes"].as_u64().unwrap() > 0);
    let result = &json["results"][0];
    assert_eq!(result["level"], "Skipped");
    assert!(
        result["details"]
            .as_str()
            .unwrap()
            .contains("newer than keep-days"),
        "{result}"
    );

    let mut tty = Vec::new();
    run_broom(dry_run_opts(ws.clone(), OutputFormat::Tty), &mut tty).unwrap();
    let tty = String::from_utf8(tty).unwrap();
    assert!(tty.contains("Skipped (1 target,"), "{tty}");
    assert!(tty.contains("newer than keep-days"), "{tty}");

    let _ = fs::remove_dir_all(ws);
}

/// The suggested command must carry the options that produced the reported figure,
/// plus the scanned path, so running it reproduces the number printed above it.
#[test]
fn next_step_command_reproduces_active_flags_and_path() {
    isolate_env();
    let ws = create_temp_workspace("next_step_command");
    let mut opts = dry_run_opts(ws.clone(), OutputFormat::Tty);
    opts.keep_days = 0;
    opts.keep_size_bytes = Some(1);
    opts.clean_doc = true;
    opts.trash = true;

    // Windows paths contain backslashes, so the command quotes them.
    let path = broom::shell_quote(&ws.to_string_lossy());
    let expected =
        format!("cargo broom -y --keep-days 0 --keep-size 1B --clean-doc --trash {path}");
    let mut out = Vec::new();
    run_broom(opts, &mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(out.contains(&expected), "{out}");

    let _ = fs::remove_dir_all(ws);
}

#[test]
fn rerun_command_quotes_unusual_paths_and_patterns() {
    let mut opts = dry_run_opts(PathBuf::from("/tmp/my projects"), OutputFormat::Tty);
    opts.skip = vec!["node modules".to_string()];
    assert_eq!(
        broom::rerun_command(&opts),
        "cargo broom -y --skip 'node modules' '/tmp/my projects'"
    );
}

/// Overrides of a configuration file are invisible in the resolved options, so the
/// suggested command has to repeat them or it would clean more than the dry run showed.
#[test]
fn cli_rerun_command_repeats_config_overrides() {
    isolate_env();
    let ws = create_temp_workspace("rerun_overrides");
    let config = ws.join("broom.toml");
    fs::write(&config, "keep_days = 0\nexperimental_fine = true\n").unwrap();

    let output = cargo_broom_command()
        .args(["--dry-run", "--format", "json", "--keep-days", "14"])
        .args(["--no-experimental-fine", "--config"])
        .arg(&config)
        .arg(&ws)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["total_reclaimed_bytes"], 0);
    assert_eq!(
        json["rerun_command"],
        format!(
            "cargo broom -y --config {} --keep-days 14 --no-experimental-fine {}",
            broom::shell_quote(&config.to_string_lossy()),
            broom::shell_quote(&ws.to_string_lossy())
        )
    );

    let _ = fs::remove_dir_all(ws);
}

/// A workspace owns its target once, even when its members live outside its directory.
#[test]
fn test_discover_targets_counts_a_workspace_with_outside_members_once() {
    isolate_env();
    let parent = create_temp_parent("outside_members");
    let ws = parent.join("ws");
    fs::create_dir_all(ws.join("target")).unwrap();
    fs::write(
        ws.join("Cargo.toml"),
        "[workspace]\nmembers = [\"../a\", \"../b\"]\nresolver = \"2\"\n",
    )
    .unwrap();
    for name in ["a", "b"] {
        create_crate(&parent.join(name), name, None);
        let manifest = parent.join(name).join("Cargo.toml");
        let content = fs::read_to_string(&manifest).unwrap();
        fs::write(
            &manifest,
            content.replace("[package]\n", "[package]\nworkspace = \"../ws\"\n"),
        )
        .unwrap();
    }

    let targets = discover_targets(&parent, &DiscoverOptions::default()).unwrap();
    assert_eq!(targets.len(), 1, "{targets:#?}");
    assert_eq!(targets[0].owner_count, 1);

    let _ = fs::remove_dir_all(&parent);
}

/// An independent project inside a workspace directory (e.g. `fuzz/`) has its own target.
/// A nested manifest Cargo rejects stays out: its `target` may not be build output at all.
#[test]
fn test_discover_targets_finds_nested_independent_projects() {
    isolate_env();
    let root = create_temp_workspace("nested_projects");
    let fuzz = root.join("fuzz");
    create_crate(&fuzz, "fuzzy", None);
    let manifest = fs::read_to_string(fuzz.join("Cargo.toml")).unwrap();
    fs::write(fuzz.join("Cargo.toml"), manifest + "\n[workspace]\n").unwrap();
    fs::create_dir_all(fuzz.join("target")).unwrap();
    let broken = root.join("tests").join("broken");
    fs::create_dir_all(broken.join("target")).unwrap();
    fs::write(broken.join("Cargo.toml"), "not a manifest").unwrap();

    let targets = discover_targets(&root, &DiscoverOptions::default()).unwrap();
    let names: Vec<_> = targets.iter().map(|t| t.project_name.as_str()).collect();
    assert_eq!(names, ["fuzzy", "dummy-pkg"]);
    assert!(targets.iter().all(|t| t.owner_count == 1));

    let _ = fs::remove_dir_all(&root);
}

fn workspace_with_caches(name: &str) -> PathBuf {
    let ws = create_temp_workspace(name);
    let debug_dir = ws.join("target").join("debug");
    fs::create_dir_all(debug_dir.join("incremental")).unwrap();
    fs::create_dir_all(ws.join("target").join("doc")).unwrap();
    fs::write(
        debug_dir.join("incremental").join("cache.bin"),
        vec![0u8; 4096],
    )
    .unwrap();
    fs::write(
        ws.join("target").join("doc").join("index.html"),
        vec![0u8; 4096],
    )
    .unwrap();
    ws
}

/// A target that fails only the age gate but exceeds `--keep-size` loses its
/// `incremental/` and `doc/` caches by default, and nothing else.
#[test]
fn default_run_falls_back_to_incremental_and_doc_when_size_exceeded() {
    isolate_env();
    let ws = workspace_with_caches("fallback_caches");
    let mut opts = dry_run_opts(ws.clone(), OutputFormat::Json);
    opts.dry_run = false;
    opts.auto_confirm = true;
    opts.keep_size_bytes = Some(1024);

    let mut out = Vec::new();
    run_broom(opts, &mut out).unwrap();
    let json: serde_json::Value = serde_json::from_slice(&out).unwrap();

    assert_eq!(json["fine_cleaned_count"], 1, "{json}");
    assert!(json["total_reclaimed_bytes"].as_u64().unwrap() >= 8192);
    assert!(!ws.join("target/debug/incremental").exists());
    assert!(!ws.join("target/doc").exists());
    assert!(ws.join("target/debug/deps").exists(), "deps must stay");
    assert!(ws.join("target/debug/.fingerprint").exists());

    let _ = fs::remove_dir_all(ws);
}

#[test]
fn no_cache_fallback_without_keep_size_below_it_or_with_coarse_only() {
    isolate_env();
    for (label, keep_size, coarse_only) in [
        ("none", None, false),
        ("above", Some(u64::MAX), false),
        ("coarse_only", Some(1), true),
    ] {
        let ws = workspace_with_caches(&format!("no_fallback_{label}"));
        let mut opts = dry_run_opts(ws.clone(), OutputFormat::Json);
        opts.dry_run = false;
        opts.auto_confirm = true;
        opts.keep_size_bytes = keep_size;
        opts.coarse_only = coarse_only;

        let mut out = Vec::new();
        run_broom(opts, &mut out).unwrap();
        assert!(ws.join("target/debug/incremental").exists(), "{label}");
        assert!(ws.join("target/doc").exists(), "{label}");

        let _ = fs::remove_dir_all(ws);
    }
}

#[test]
fn cli_inspect_respects_skip_and_config_root_path() {
    isolate_env();
    let parent = create_temp_parent("subcmd_filters");
    for name in ["keep-me", "skip-me"] {
        let dir = parent.join(name);
        create_crate(&dir, name, None);
        fs::create_dir_all(dir.join("target")).unwrap();
        fs::write(dir.join("target/artifact"), "data").unwrap();
    }

    let config_path = parent.join("broom.toml");
    fs::write(
        &config_path,
        format!(
            "root_path = '{}'\nskip = ['skip-me']\n",
            parent.display().to_string().replace('\\', "\\\\")
        ),
    )
    .unwrap();

    let output = cargo_broom_command()
        .args(["inspect", "--format", "json", "--config"])
        .arg(&config_path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let targets: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let targets = targets.as_array().unwrap();
    assert_eq!(targets.len(), 1, "{targets:#?}");
    assert_eq!(targets[0]["project_name"], "keep-me");

    let _ = fs::remove_dir_all(&parent);
}

#[test]
fn cli_budget_and_doctor_json_include_detailed_entries() {
    isolate_env();
    let parent = create_temp_parent("json_parity");
    for (name, size) in [("small-crate", 100usize), ("big-crate", 5000)] {
        let dir = parent.join(name);
        create_crate(&dir, name, None);
        fs::create_dir_all(dir.join("target")).unwrap();
        fs::write(dir.join("target/artifact"), vec![0u8; size]).unwrap();
    }

    let budget_out = cargo_broom_command()
        .args(["budget", "--limit", "1KB", "--format", "json"])
        .arg(&parent)
        .output()
        .unwrap();
    assert!(
        budget_out.status.success(),
        "{}",
        String::from_utf8_lossy(&budget_out.stderr)
    );
    let budget: serde_json::Value = serde_json::from_slice(&budget_out.stdout).unwrap();
    let contributors = budget["top_contributors"].as_array().unwrap();
    assert_eq!(contributors.len(), 2, "{budget:#?}");
    assert_eq!(contributors[0]["project_name"], "big-crate");
    assert_eq!(contributors[0]["size_bytes"], 5000);
    assert_eq!(contributors[1]["project_name"], "small-crate");

    // Global CARGO_TARGET_DIR alone must NOT trigger a false-positive local config override finding.
    let global_target = parent.join("global-target");
    fs::create_dir_all(&global_target).unwrap();

    let doctor_clean = cargo_broom_command()
        .env("CARGO_TARGET_DIR", &global_target)
        .args(["doctor", "--format", "json"])
        .arg(&parent)
        .output()
        .unwrap();
    assert!(
        doctor_clean.status.success(),
        "{}",
        String::from_utf8_lossy(&doctor_clean.stderr)
    );
    let doctor_clean_json: serde_json::Value =
        serde_json::from_slice(&doctor_clean.stdout).unwrap();
    assert_eq!(
        doctor_clean_json["diagnostics_findings"], 0,
        "global CARGO_TARGET_DIR alone should not warn: {doctor_clean_json:#?}"
    );

    // An actual local `.cargo/config.toml` `[build].target-dir` alongside global CARGO_TARGET_DIR
    // MUST still be reported.
    let override_target = parent.join("override-target");
    fs::create_dir_all(&override_target).unwrap();
    create_crate(
        &parent.join("overridden"),
        "overridden",
        Some("[build]\ntarget-dir = \"../override-target\"\n"),
    );

    let doctor_out = cargo_broom_command()
        .env("CARGO_TARGET_DIR", &global_target)
        .args(["doctor", "--format", "json"])
        .arg(&parent)
        .output()
        .unwrap();
    assert!(
        doctor_out.status.success(),
        "{}",
        String::from_utf8_lossy(&doctor_out.stderr)
    );
    let doctor: serde_json::Value = serde_json::from_slice(&doctor_out.stdout).unwrap();
    assert_eq!(doctor["diagnostics_findings"], 1, "{doctor:#?}");
    let findings = doctor["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["kind"], "target_override");
    assert_eq!(findings[0]["severity"], "warning");

    let _ = fs::remove_dir_all(&parent);
}

#[test]
fn cli_registry_next_step_includes_root_path() {
    isolate_env();
    let parent = create_temp_parent("reg_next_step");
    let cargo_home = parent.join("cargo-home");
    let cache_dir = cargo_home.join("registry/cache/index.crates.io-test");
    fs::create_dir_all(&cache_dir).unwrap();
    fs::write(cache_dir.join("unused-pkg-1.0.0.crate"), b"fake crate").unwrap();

    let scan_root = parent.join("projects");
    fs::create_dir_all(&scan_root).unwrap();
    fs::write(scan_root.join("Cargo.lock"), "version = 4\n").unwrap();

    let output = registry_command(&cargo_home)
        .args(["--dry-run", "--color", "never"])
        .arg(&scan_root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains(&format!(
            "cargo broom registry -y {}",
            broom::shell_quote(&scan_root.to_string_lossy())
        )),
        "{stdout}"
    );

    let _ = fs::remove_dir_all(&parent);
}

#[test]
fn cli_registry_cleans_unreferenced_cache_and_src_only() {
    isolate_env();
    let parent = create_temp_parent("reg_cache_and_src");
    let cargo_home = parent.join("cargo-home");
    let cache_dir = cargo_home.join("registry/cache/index.crates.io-test");
    let src_dir = cargo_home.join("registry/src/index.crates.io-test");
    fs::create_dir_all(&cache_dir).unwrap();
    fs::create_dir_all(src_dir.join("active-pkg-1.0.0")).unwrap();
    fs::create_dir_all(src_dir.join("unused-pkg-2.0.0")).unwrap();

    fs::write(cache_dir.join("active-pkg-1.0.0.crate"), b"keep").unwrap();
    fs::write(cache_dir.join("unused-pkg-2.0.0.crate"), b"drop-cache").unwrap();
    fs::write(src_dir.join("active-pkg-1.0.0/lib.rs"), b"keep").unwrap();
    fs::write(src_dir.join("unused-pkg-2.0.0/lib.rs"), b"drop-src").unwrap();

    let scan_root = parent.join("projects");
    fs::create_dir_all(&scan_root).unwrap();
    fs::write(
        scan_root.join("Cargo.lock"),
        "[[package]]\nname = \"active-pkg\"\nversion = \"1.0.0\"\n",
    )
    .unwrap();

    let dry_run = registry_command(&cargo_home)
        .args(["--dry-run", "--format", "json"])
        .arg(&scan_root)
        .output()
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&dry_run.stdout).unwrap();
    assert_eq!(json["total_reclaimable_bytes"], 18);

    let output = registry_command(&cargo_home)
        .args(["-y", "--format", "json"])
        .arg(&scan_root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["unreferenced_crates_count"], 1, "{json:#?}");
    assert_eq!(json["unreferenced_src_dirs_count"], 1, "{json:#?}");
    assert_eq!(json["total_reclaimed_bytes"], 18);

    assert!(cache_dir.join("active-pkg-1.0.0.crate").exists());
    assert!(src_dir.join("active-pkg-1.0.0").exists());
    assert!(!cache_dir.join("unused-pkg-2.0.0.crate").exists());
    assert!(!src_dir.join("unused-pkg-2.0.0").exists());

    let _ = fs::remove_dir_all(&parent);
}

/// A Cargo home whose registry holds `used-pkg` 1.0.0 as an archive and as extracted sources.
fn registry_with_used_pkg(parent: &std::path::Path) -> (PathBuf, PathBuf, PathBuf) {
    let cargo_home = parent.join("cargo-home");
    let archive = cargo_home.join("registry/cache/index.crates.io-test/used-pkg-1.0.0.crate");
    let sources = cargo_home.join("registry/src/index.crates.io-test/used-pkg-1.0.0");
    fs::create_dir_all(archive.parent().unwrap()).unwrap();
    fs::create_dir_all(&sources).unwrap();
    fs::write(&archive, b"archive").unwrap();
    fs::write(sources.join("lib.rs"), b"sources").unwrap();
    (cargo_home, archive, sources)
}

/// Regression test: with a mistyped root no `Cargo.lock` was found, so every crate counted
/// as unreferenced and the whole registry was removed.
#[test]
fn cli_registry_refuses_a_root_it_cannot_scan() {
    isolate_env();
    let parent = create_temp_parent("reg_missing_root");
    let (cargo_home, archive, sources) = registry_with_used_pkg(&parent);

    let output = registry_command(&cargo_home)
        .arg("-y")
        .arg(parent.join("typo"))
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot scan"));
    assert!(archive.exists());
    assert!(sources.exists());

    let _ = fs::remove_dir_all(&parent);
}

/// Without any `Cargo.lock` every crate would count as unreferenced, so nothing is removed,
/// whether there is none or `--skip` leaves out the only one.
#[test]
fn cli_registry_refuses_a_root_without_a_lockfile() {
    isolate_env();
    let parent = create_temp_parent("reg_no_lock");
    let (cargo_home, archive, sources) = registry_with_used_pkg(&parent);
    let root = parent.join("projects");
    fs::create_dir_all(root.join("only")).unwrap();

    let refuses = |args: &[&str]| {
        let output = registry_command(&cargo_home)
            .args(args)
            .arg(&root)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("no Cargo.lock found"),
            "{args:?}"
        );
        assert!(archive.exists(), "{args:?}");
        assert!(sources.exists(), "{args:?}");
    };
    refuses(&["-y"]);
    refuses(&["--dry-run"]);

    fs::write(root.join("only/Cargo.lock"), "version = 4\n").unwrap();
    refuses(&["-y", "--skip", "only"]);

    let _ = fs::remove_dir_all(&parent);
}

/// Regression test: a `Cargo.lock` with conflict markers was ignored, so the crates it
/// refers to were removed.
#[test]
fn cli_registry_refuses_an_unparseable_lockfile_unless_skipped() {
    isolate_env();
    let parent = create_temp_parent("reg_broken_lock");
    let (cargo_home, archive, sources) = registry_with_used_pkg(&parent);
    let project = parent.join("projects/conflicted");
    fs::create_dir_all(&project).unwrap();
    fs::write(parent.join("projects/Cargo.lock"), "version = 4\n").unwrap();
    fs::write(
        project.join("Cargo.lock"),
        "<<<<<<< HEAD\n[[package]]\nname = \"used-pkg\"\nversion = \"1.0.0\"\n=======\n",
    )
    .unwrap();

    let refused = registry_command(&cargo_home)
        .arg("-y")
        .arg(parent.join("projects"))
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("conflicted"));
    assert!(archive.exists());
    assert!(sources.exists());

    let skipped = registry_command(&cargo_home)
        .args(["-y", "--skip", "conflicted"])
        .arg(parent.join("projects"))
        .output()
        .unwrap();
    assert!(skipped.status.success());
    assert!(!archive.exists());

    let _ = fs::remove_dir_all(&parent);
}

/// Regression test: a symlinked `Cargo.lock` was ignored, so the crates it refers to were
/// removed.
#[cfg(unix)]
#[test]
fn cli_registry_keeps_crates_of_a_symlinked_lockfile() {
    isolate_env();
    let parent = create_temp_parent("reg_symlinked_lock");
    let (cargo_home, archive, sources) = registry_with_used_pkg(&parent);
    let project = parent.join("projects/linked");
    fs::create_dir_all(&project).unwrap();
    fs::write(
        parent.join("shared.lock"),
        "[[package]]\nname = \"used-pkg\"\nversion = \"1.0.0\"\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(parent.join("shared.lock"), project.join("Cargo.lock")).unwrap();

    let output = registry_command(&cargo_home)
        .arg("-y")
        .arg(parent.join("projects"))
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(archive.exists());
    assert!(sources.exists());

    let _ = fs::remove_dir_all(&parent);
}

/// Regression test: a skip pattern or a `target` directory name that matched the scanned root
/// itself left no `Cargo.lock` to scan, so every crate was removed.
#[test]
fn cli_registry_scans_the_root_whatever_its_name() {
    isolate_env();
    let parent = create_temp_parent("reg_root_name");
    let (cargo_home, archive, sources) = registry_with_used_pkg(&parent);

    for name in ["code", "target"] {
        let root = parent.join(name);
        fs::create_dir_all(root.join("target/package")).unwrap();
        fs::write(
            root.join("Cargo.lock"),
            "[[package]]\nname = \"used-pkg\"\nversion = \"1.0.0\"\n",
        )
        .unwrap();
        // Build output below the root is not scanned.
        fs::write(root.join("target/package/Cargo.lock"), "not a lockfile").unwrap();

        let output = registry_command(&cargo_home)
            .args(["-y", "--skip", "code"])
            .arg(&root)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(archive.exists(), "{name}");
        assert!(sources.exists(), "{name}");
    }

    let _ = fs::remove_dir_all(&parent);
}

/// When `cargo metadata` rejects a manifest, the target directory is only guessed. An
/// override from either source must still protect it.
#[test]
fn cli_never_coarse_cleans_an_overridden_target_of_a_broken_manifest() {
    isolate_env();
    for (name, config, env_target) in [
        ("broken_env", None, Some("elsewhere")),
        (
            "broken_config",
            Some("[build]\ntarget-dir = \"elsewhere\"\n"),
            None,
        ),
    ] {
        let project = create_temp_parent(name);
        create_crate(&project, "broken", config);
        fs::write(project.join("Cargo.toml"), "[package\n").unwrap();
        fs::create_dir_all(project.join("target")).unwrap();
        fs::write(project.join("target/artifact"), "artifact").unwrap();

        let mut command = cargo_broom_command();
        if let Some(dir) = env_target {
            command.env("CARGO_TARGET_DIR", project.join(dir));
        }
        let output = command
            .args(["--yes", "--keep-days", "0"])
            .arg(&project)
            .output()
            .unwrap();

        assert!(output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("target directory override"),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(project.join("target/artifact").exists(), "{name}");
        let _ = fs::remove_dir_all(&project);
    }
}

/// Regression test: with `target-dir = "."` the project directory is the target directory,
/// and `--clean-doc` removed the project's own `doc/`.
#[test]
fn cli_never_cleans_a_target_that_contains_the_project() {
    isolate_env();
    let project = create_temp_parent("target_is_project");
    create_crate(&project, "in-place", Some("[build]\ntarget-dir = \".\"\n"));
    fs::create_dir_all(project.join("doc")).unwrap();
    fs::write(project.join("doc/guide.md"), "handwritten").unwrap();

    let output = cargo_broom_command()
        .args(["--yes", "--clean-doc"])
        .arg(&project)
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("contains the project itself"),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(project.join("doc/guide.md").exists());

    let _ = fs::remove_dir_all(&project);
}

/// Regression test: the lock of a running build was not found when `target/debug` is a
/// symlink, while fine cleaning followed it and removed files under the build.
#[cfg(unix)]
#[test]
fn cli_skips_a_running_build_in_a_symlinked_profile() {
    isolate_env();
    let parent = create_temp_parent("symlinked_profile");
    let project = parent.join("project");
    create_crate(&project, "linked-profile", None);
    let profile = parent.join("ramdisk/debug");
    fs::create_dir_all(profile.join("incremental")).unwrap();
    fs::write(profile.join("incremental/cache.bin"), b"cache").unwrap();
    fs::create_dir_all(project.join("target")).unwrap();
    std::os::unix::fs::symlink(&profile, project.join("target/debug")).unwrap();
    let build = fs::File::create(profile.join(".cargo-lock")).unwrap();
    build.lock().unwrap();

    let output = cargo_broom_command()
        .args(["--yes", "--fine-only", "--clean-incremental"])
        .arg(&project)
        .output()
        .unwrap();

    assert!(output.status.success());
    assert!(profile.join("incremental/cache.bin").exists());

    build.unlock().unwrap();
    let _ = fs::remove_dir_all(&parent);
}

#[test]
fn cli_no_flags_override_broom_toml_booleans() {
    isolate_env();
    let ws = create_temp_workspace("no_flags_override");
    let config = ws.join("broom.toml");
    fs::write(
        &config,
        "coarse_only = true\nhistory = true\ntrash = true\n",
    )
    .unwrap();

    // Without `--no-coarse-only`, `run_broom` rejects `--clean-doc` combined with
    // `coarse_only = true` from broom.toml.
    let rejected = cargo_broom_command()
        .args(["--dry-run", "--clean-doc", "--config"])
        .arg(&config)
        .arg(&ws)
        .output()
        .unwrap();
    assert!(!rejected.status.success());

    // With `--no-coarse-only --no-history --no-trash`, the run succeeds.
    let allowed = cargo_broom_command()
        .args([
            "--dry-run",
            "--clean-doc",
            "--no-coarse-only",
            "--no-history",
            "--no-trash",
            "--config",
        ])
        .arg(&config)
        .arg(&ws)
        .output()
        .unwrap();
    assert!(
        allowed.status.success(),
        "{}",
        String::from_utf8_lossy(&allowed.stderr)
    );

    let _ = fs::remove_dir_all(ws);
}

#[test]
fn cli_cache_specific_keep_days_protects_recent_incremental_and_doc() {
    isolate_env();
    let ws = workspace_with_caches("cache_keep_days");
    let mut opts = dry_run_opts(ws.clone(), OutputFormat::Json);
    opts.dry_run = false;
    opts.auto_confirm = true;
    opts.clean_incremental = true;
    opts.clean_doc = true;
    opts.keep_days_incremental = Some(7);
    opts.keep_days_doc = Some(7);

    let mut out = Vec::new();
    run_broom(opts, &mut out).unwrap();
    // Both caches were just created (0d old < 7d threshold), so they must stay.
    assert!(ws.join("target/debug/incremental").exists());
    assert!(ws.join("target/doc").exists());

    // Now set threshold to 0 days -> both caches are cleaned.
    let mut opts = dry_run_opts(ws.clone(), OutputFormat::Json);
    opts.dry_run = false;
    opts.auto_confirm = true;
    opts.clean_incremental = true;
    opts.clean_doc = true;
    opts.keep_days_incremental = Some(0);
    opts.keep_days_doc = Some(0);

    let mut out = Vec::new();
    run_broom(opts, &mut out).unwrap();
    assert!(!ws.join("target/debug/incremental").exists());
    assert!(!ws.join("target/doc").exists());

    let _ = fs::remove_dir_all(ws);
}

#[test]
fn cli_doctor_reports_invalid_cargo_toml() {
    isolate_env();
    let parent = create_temp_parent("doctor_invalid_manifest");
    let broken = parent.join("broken");
    fs::create_dir_all(&broken).unwrap();
    fs::write(broken.join("Cargo.toml"), "[package\nname = \"broken\"").unwrap();

    let output = cargo_broom_command()
        .args(["doctor", "--format", "json"])
        .arg(&parent)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let findings = json["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{json:#?}");
    assert_eq!(findings[0]["kind"], "invalid_manifest");
    assert_eq!(findings[0]["severity"], "warning");

    let _ = fs::remove_dir_all(&parent);
}
