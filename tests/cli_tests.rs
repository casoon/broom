use broom::commands::{Command, DoctorArgs, InspectArgs, RegistryArgs, ToolchainsArgs};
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

    let opts = DiscoverOptions::default();
    let targets = discover_targets(&ws, &opts).unwrap();
    let target = &targets[0];

    let level_b_opts = LevelBOptions {
        keep_days: 14,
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

    let mut out_inspect = Vec::new();
    let inspect_cmd = Command::Inspect(InspectArgs {
        path: Some(ws.clone()),
    });
    inspect_cmd
        .run(
            OutputFormat::Tty,
            ColorMode::Never,
            true,
            false,
            false,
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
            OutputFormat::Tty,
            ColorMode::Never,
            true,
            false,
            false,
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

    let mut out_reg = Vec::new();
    let reg_cmd = Command::Registry(RegistryArgs {
        path: Some(ws.clone()),
    });
    reg_cmd
        .run(
            OutputFormat::Tty,
            ColorMode::Never,
            true,
            false,
            false,
            &mut out_reg,
        )
        .unwrap();
    let reg_output = String::from_utf8(out_reg).unwrap();
    assert!(reg_output.contains("cargo-broom Registry Sweep"));

    let mut out_tc = Vec::new();
    let tc_cmd = Command::Toolchains(ToolchainsArgs {
        path: Some(ws.clone()),
    });
    tc_cmd
        .run(
            OutputFormat::Tty,
            ColorMode::Never,
            true,
            false,
            false,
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
    let lock_path = ws.join("target").join(".cargo-lock");
    let holder = fs::File::create(&lock_path).unwrap();
    holder.lock().unwrap();

    let mut out = Vec::new();
    let opts = BroomRunnerOptions {
        root_path: ws.clone(),
        dry_run: false,
        interactive: false,
        auto_confirm: true,
        keep_days: 0,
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

    let output = cargo_broom_command()
        .env("CARGO_HOME", &cargo_home)
        .args(["registry"])
        .arg(&ws)
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert!(crate_file.exists());
    assert!(String::from_utf8_lossy(&output.stderr).contains("without --dry-run or --yes"));

    let dry_run = cargo_broom_command()
        .env("CARGO_HOME", &cargo_home)
        .args(["registry"])
        .arg(&ws)
        .arg("--dry-run")
        .output()
        .unwrap();
    assert!(dry_run.status.success());
    assert!(crate_file.exists());

    let confirmed = cargo_broom_command()
        .env("CARGO_HOME", &cargo_home)
        .args(["registry"])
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
    let path = ws.display().to_string();
    let path = if path.contains('\\') {
        format!("'{path}'")
    } else {
        path
    };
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
