# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Changed

- **Discovery:** independent projects inside a workspace directory, such as an excluded `fuzz/`
  crate, are now found and cleaned with their own target.
- **Experimental fine:** older duplicates of a fingerprint are only pruned once they exceed
  `--keep-days`, so two versions of a crate that are both in use no longer evict each other.
- **Registry:** crates with a hyphen in their version, such as pre-releases, are now recognised
  and removed when no `Cargo.lock` refers to them.

### Fixed

- **Discovery:** a workspace with members outside its directory, or whose members are found
  before its root, is no longer mistaken for a shared target and skipped.
- **Policy:** very large `--keep-days` values no longer wrap around and select recent targets.
- **Registry:** referenced crates with a hyphen in their build metadata, such as
  `toml-1.1.2+spec-1.1.0`, are no longer removed. The suggested command repeats `--hidden`,
  `--skip` and `--ignore`.
- **Registry:** cleanup stops with an error when the root cannot be scanned, holds no
  `Cargo.lock`, or one cannot be read or parsed, instead of removing the crates as
  unreferenced. A mistyped or wrong path no longer empties the registry.
- **Registry:** symlinked `Cargo.lock` files are now evaluated, and the root is scanned even if
  its name matches `--skip` or `--ignore`.
- **Reports:** `rerun_command` repeats `--config`, `--no-*` flags and an explicit default
  `--keep-days`, so it no longer cleans more than the dry run showed when a configuration file
  sets other values.
- **Safety:** targets with a running build are now actually skipped. The lock was looked up in `target/` instead of
  the profile directories, so a target could be cleaned while Cargo was building in it. Symlinked
  profile directories are checked as well.
- **Safety:** selective cleanup refuses a target directory that contains the project itself. With
  `target-dir = "."`, `--clean-doc` removed the project's own `doc/` directory.

### Security

- **Dependencies:** `serde_json` 1.0.158 resolves RUSTSEC-2026-0649, RUSTSEC-2026-0650 and
  RUSTSEC-2026-0659. cargo-broom does not use the affected features.

## [0.2.3] - 2026-12-21

### Added

- **History:** new `cargo broom history [DIR]` subcommand showing per-project target size
  trends from `history.jsonl` (sorted largest regrowth first), with TTY and JSON output.
- **Policy:** separate cache age thresholds `--keep-days-incremental` and `--keep-days-doc`
  (also configurable via `keep_days_incremental` and `keep_days_doc` in `broom.toml`).
- **CLI:** `--no-experimental-fine`, `--no-fine-only`, `--no-coarse-only`, `--no-trash`,
  `--no-history`, and `--no-hidden` flags to override boolean options set in `broom.toml`.
- **Doctor:** large target findings (`>= 10 GiB`) now include a `deps/` / `incremental/` /
  `doc/` size breakdown (also in JSON), and unparseable `Cargo.toml` manifests are reported
  as `invalid_manifest`.
- **Registry:** `cargo broom registry` now also scans and cleans unreferenced extracted source
  directories under `registry/src/<index>/<name>-<version>/` in addition to cached `.crate`
  archives, and reports `unreferenced_src_dirs_count` in JSON output.
- **Reports:** `doctor --format json` now includes the full `findings` array and
  `budget --format json` now includes `top_contributors`.

### Changed

- **Subcommands:** `inspect`, `doctor`, `budget`, `registry`, and `toolchains` now respect
  `root_path` from `broom.toml` as well as `--hidden`, `--skip`, and `--ignore` (from both CLI
  and config); `registry` and `toolchains` also skip `target/` directories while walking.
- **Performance:** `discover_targets` now runs `cargo metadata` and directory sizing in
  parallel (`std::thread::scope`, bounded to 8 workers) and computes directory stats only once
  per unique canonical target directory instead of once per sharing project. On a tree with 89
  projects sharing one ~13 GiB `CARGO_TARGET_DIR`, scan time drops from ~69s to ~5.7s.
- **Performance:** toolchain rustc hashes are resolved lazily at most once per run instead of
  once per project, and dry runs reuse the already computed Level B summary instead of walking
  the target directory twice.
- **Interactive:** candidates in `--interactive` are now sorted largest first.
- **Safety:** `is_build_running` is re-checked right before deleting or pruning a target so a
  build started after discovery or during the interactive prompt is skipped.
- **Paths:** config, history, Cargo, and rustup path lookup now share centralized helpers with
  `USERPROFILE` fallback on Windows and `XDG_CONFIG_HOME` / `XDG_STATE_HOME` support.
- **Experimental fine:** fingerprints are grouped by `(crate_name, target_kind)` instead of
  only `crate_name` so distinct target kinds (e.g. `lib` and `bin`) do not evict each other,
  and artifact matching requires a `-<hash>` segment boundary.
- **Toolchains:** `cargo broom toolchains` now matches channel names strictly (exact match or
  `-` boundary) instead of loose substring checks.
- **Pages:** the project site uses the current shared theme (0.30.4).

### Fixed

- **Doctor:** `target_override` no longer fires as a false positive when a target directory
  differs from `<project>/target` solely due to the global `CARGO_TARGET_DIR` environment
  variable; it now checks whether the project's own `.cargo/config[.toml]` explicitly sets
  `build.target-dir`.
- **Registry:** the `NextStep` command printed after `registry --dry-run` now includes the
  scanned `root_path`.
- **Windows:** `--tests-only` now checks for `*.exe` binaries with `-` in the stem instead of
  treating every extensionless file in `deps/` as executable.


## [0.2.2] - 2026-12-15

### Changed

- **Install:** releases are built with dist and ship an installer for macOS and Linux
  (`cargo-broom-installer.sh`) and one for Windows (`cargo-broom-installer.ps1`), plus Windows
  arm64 binaries. The installers verify the checksum and install into `~/.cargo/bin` instead
  of `/usr/local/bin` or `~/bin`; `CARGO_BROOM_UNMANAGED_INSTALL` replaces `INSTALL_DIR`. The
  old `install.sh` URL keeps working and runs the new installer.
  Details: [Installation](https://casoon.github.io/broom/docs/getting-started/installation/).

- **Docs:** a guide that compares cargo-broom with `cargo clean` and a `find` script, and says
  when those fit better.
  Details: [Alternatives](https://casoon.github.io/broom/docs/guides/alternatives/).
- **Pages:** the project site uses the current shared theme (0.27.0).

## [0.2.1] - 2026-12-07

### Changed

- **Install:** the crate is published to crates.io by the release workflow through
  Trusted Publishing, after approval in the `crates-io` environment, instead of from a
  local machine.
- **Docs:** a guide for running cargo-broom from AI coding agents, with instructions and
  permission rules that keep every deletion behind a confirmation.
  Details: [With AI agents](https://casoon.github.io/broom/docs/guides/ai-agents/).

## [0.2.0] - 2026-12-07

### Added

- **Install:** prebuilt binaries for macOS (aarch64, x86_64), Linux (x86_64, aarch64,
  static musl) and Windows (x86_64) are published with SHA-256 checksums and signed
  build provenance when a `v*` tag is pushed. `install.sh` downloads the matching
  binary, verifies its checksum and installs it to `/usr/local/bin` or `~/bin`.
- **Cleaning:** a target that fails only Level A's age gate but is at least `--keep-size`
  large now has its `incremental/` and `doc/` caches cleaned by default (not with
  `--coarse-only`, and only when `--keep-size` is set). Fingerprint pruning stays behind
  `--experimental-fine`.
- **Report:** targets that were scanned but left alone are listed under "Skipped" with
  their size and the reason (newer than `--keep-days`, below `--keep-size`, shared or
  overridden target, build in progress). The JSON report gains `skipped_bytes`.
- **Report:** `--details` lists every entry of a report group. Reports show the first three
  entries per group and pointed to `--details` for the rest, but the option did not
  exist.

### Changed

- **Cleaning:** the age gate ignores files that tooling rewrites on every `cargo`
  invocation (`*.d`, `.cargo-lock`, `.rustc_info.json`, `CACHEDIR.TAG`) and directory
  timestamps, so rust-analyzer's background checks no longer protect an idle target.
  Freshness is still judged per target, not per profile.
- **Report:** the suggested command after a dry run repeats the options that produced
  the reported figure (`--clean-incremental`, `--keep-days`, `--trash`, …) and the scanned
  path, instead of a fixed `cargo broom -y`. The JSON report gains `rerun_command`.
- **Contributors:** `runemark` 0.10; the project site uses the shared theme 0.23.2 and ends
  with a link to the quickstart; CLI tests no longer depend on an inherited
  `CARGO_TARGET_DIR`.

### Fixed

- **Packaging:** the launchd example no longer ships with a personal home directory; it
  moved to `examples/de.casoon.cargo-broom.plist.example` with `YOUR_USER` placeholders
  and is no longer part of the published crate.
- **Output:** colour and progress output follow the real terminal, so piped or
  redirected output stays plain even without `--color never`.
- **Discovery:** projects sharing a target directory through a relative `target-dir` in
  `.cargo/config.toml` or a relative `CARGO_TARGET_DIR` were listed once per project,
  and `inspect` and `budget` counted the shared directory's size once per project.
  Target directories are now compared by their canonical path.

## [0.1.0] - 2026-08-26

Initial release.

### Added

- Recursive project discovery across a directory tree, with target size, last
  modified time, and shared/override detection.
- Level A cleanup: removes complete `target/` directories selected by
  `--keep-days` and, optionally, `--keep-size`.
- Level B cleanup (`--experimental-fine`, opt-in): fingerprint- and duplicate-based
  pruning within an active `target/`, plus `--clean-incremental`, `--clean-doc`,
  and `--tests-only`.
- `--trash` moves Level A targets to the OS trash/recycle bin instead of deleting
  them permanently.
- Target directories locked by a running `cargo` process are skipped instead of
  racing the build.
- `inspect`, `doctor`, and `toolchains` subcommands for read-only diagnostics.
- `project` subcommand to clean a single project with the same policy and safety
  gates as a recursive run.
- `registry` subcommand to remove cached `.crate` archives not referenced by any
  `Cargo.lock` below the scanned root.
- `--interactive` selection before deletion, and `--dry-run` for a no-op preview.
- `--format json` machine-readable output for scripting and scheduled dry runs.
- `--history` opt-in trend tracking: rolling 14-day JSON Lines log of target sizes,
  surfaced as a size-over-time comparison in reports.
- `broom.toml` / `~/.config/cargo-broom/config.toml` configuration file support.

[Unreleased]: https://github.com/casoon/broom/compare/v0.2.3...HEAD
[0.2.3]: https://github.com/casoon/broom/compare/v0.2.2...v0.2.3
[0.2.2]: https://github.com/casoon/broom/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/casoon/broom/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/casoon/broom/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/casoon/broom/releases/tag/v0.1.0
