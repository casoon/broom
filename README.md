# cargo-broom

**Website and documentation:** [casoon.github.io/broom](https://casoon.github.io/broom/)

`cargo-broom` finds Cargo build artifacts across one project or an entire directory
tree and removes regenerable data without turning a routine cleanup into a risky
filesystem operation.

The current `0.2.3` codebase is a safety-first alpha. Conservative target cleanup,
inspection, JSON reporting, and selective cache cleanup are available. Cargo
fingerprint pruning remains experimental and is disabled by default.

<p align="center">
  <img src=".github/readme/demo.svg" alt="cargo broom inspect lists two target directories with their sizes; cargo broom --dry-run then reports which one a cleanup would remove and how much space it would reclaim." width="864">
</p>

## Why cargo-broom?

`cargo clean` works well for one known project. It does not answer which of dozens
of local projects occupy the most space, which targets have gone cold, or what a
scheduled cleanup would remove. `cargo-broom` adds recursive discovery, age and
size policies, dry runs, interactive selection, and machine-readable reports.

## Quick start

Install a prebuilt binary on macOS or Linux (arm64 and x86_64):

```bash
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/casoon/broom/releases/latest/download/cargo-broom-installer.sh | sh
```

On Windows (x64 and arm64), in PowerShell:

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/casoon/broom/releases/latest/download/cargo-broom-installer.ps1 | iex"
```

Both installers verify the SHA-256 checksum and put `cargo-broom` into `~/.cargo/bin`, next to
Cargo itself, adding that directory to `PATH` if it is missing. Set
`CARGO_BROOM_UNMANAGED_INSTALL=<dir>` to install into another directory without touching
`PATH`. To pin a release, replace `latest/download` with `download/v0.2.3`.

Or build from source:

```bash
cargo install cargo-broom
# or from a checkout
git clone https://github.com/casoon/broom.git
cd broom
cargo install --path .
```

Official binaries come only from the GitHub releases of `casoon/broom`, built there
by the release workflow, never on a developer machine. To verify a download by hand,
check the hash and the signed build provenance:

```bash
shasum -a 256 -c cargo-broom-aarch64-apple-darwin.tar.gz.sha256
gh attestation verify cargo-broom-aarch64-apple-darwin.tar.gz --repo casoon/broom
```

Inspect first. Neither command modifies files:

```bash
cargo broom inspect ~/GitHub
cargo broom --dry-run ~/GitHub
```

Run a confirmed cleanup after reviewing the dry run:

```bash
cargo broom --yes --keep-days 14 --keep-size 50MB ~/GitHub
```

Calling `cargo broom` without `--dry-run`, `--interactive`, or `--yes` fails before
the project scan begins.

## Safety guarantees

- Project cleanup requires `--interactive` or `--yes`; registry cleanup requires
  `--yes`.
- Whole-target cleanup is limited to a standard local `<workspace>/target`.
- Shared targets, configured target overrides, symlinked targets, and targets
  outside the workspace are never removed wholesale.
- A fingerprint parser error skips fine cleanup for that project. It never falls
  back to deleting the complete target.
- Staleness is judged by `mtime`, not `atime`. `atime` is unreliable on
  `noatime`/`relatime` mounts (common on CI runners and some macOS setups), where it
  is not updated on every read or only coarsely, so recently-scanned-but-unused
  artifacts look falsely "recent". `mtime` is written on every actual Cargo build
  and does not have this problem. Files that tooling rewrites on every `cargo`
  invocation, including rust-analyzer's background `cargo check` (`*.d` dep-info,
  `.cargo-lock`, `.rustc_info.json`, `CACHEDIR.TAG`), are ignored, so they cannot
  keep an otherwise idle target "fresh". Freshness is still judged per target
  directory, not per profile: any real build output in `debug/` protects a stale
  `release/` next to it.
- A target directory currently locked by a running `cargo` process is skipped
  entirely, at both cleanup levels, instead of racing the build.
- Filesystem deletion errors are reported and produce a failing exit status.
- Fingerprint pruning requires the explicit `--experimental-fine` opt-in.
- `--trash` moves Level A targets to the OS trash/recycle bin instead of deleting
  them permanently.

All removed data is generated Cargo output. Deletion can still cause rebuilds, so
use `--dry-run` before enabling an automated job.

## Cleanup modes

| Mode | Selection | What it removes |
| --- | --- | --- |
| Default / Level A | Target is at least `--keep-days` old and, when supplied, at least `--keep-size` large | Complete standard local `target/` |
| Default cache fallback | Target fails only the age gate but is at least `--keep-size` large (needs `--keep-size`; not with `--coarse-only`) | `target/*/incremental` and `target/doc` |
| `--coarse-only` | Same policy as Level A; fine operations are rejected | Complete standard local `target/` |
| `--clean-incremental` | Targets not selected for Level A | `target/*/incremental` caches |
| `--clean-doc` | Targets not selected for Level A | Generated `target/doc` output |
| `--experimental-fine` | Targets not selected for Level A | Fingerprints and matching hashed artifacts selected by experimental age and duplicate heuristics |
| `--toolchains <LIST>` | Modifier for `--experimental-fine` | Also prunes fingerprints built with a rustc other than the named toolchain(s) |
| `--installed` | Modifier for `--experimental-fine` | Same, but keeps any currently `rustup`-installed toolchain instead of a specific list |
| `--fine-only` | Disables Level A | Only explicitly requested fine operations |
| `--trash` | Modifier for Level A, any policy above | Moves the target to the OS trash/recycle bin instead of deleting it permanently |

Examples:

```bash
# Conservative whole-target cleanup only
cargo broom --yes --coarse-only --keep-days 14 --keep-size 50MB ~/GitHub

# Same, but recoverable: goes to the trash instead of a permanent delete
cargo broom --yes --coarse-only --trash --keep-days 14 --keep-size 50MB ~/GitHub

# Level A for cold projects; incremental caches and docs for the rest
cargo broom --yes --clean-incremental --clean-doc ~/GitHub

# Review experimental fingerprint pruning
cargo broom --dry-run --experimental-fine ~/GitHub

# Also prune fingerprints from toolchains rustup no longer has installed
cargo broom --dry-run --experimental-fine --installed ~/GitHub

# Never remove a complete target
cargo broom --yes --fine-only --clean-incremental --clean-doc ~/GitHub
```

`--fine-only` requires `--experimental-fine`, `--clean-incremental`, or
`--clean-doc`. `--tests-only`, `--toolchains`, and `--installed` require
`--experimental-fine`. Conflicting mode combinations are rejected by the CLI.

`--experimental-fine` validates each fingerprint entry against its own JSON file
(the `rustc` hash Cargo records there) rather than trusting the `.fingerprint/`
directory naming pattern alone; an entry with no parseable fingerprint JSON marks
the whole project unsupported for fine cleanup instead of guessing (see Safety
guarantees above).

## Commands

### Inspect and diagnose

```bash
cargo broom inspect [DIR]
cargo broom doctor [DIR]
cargo broom toolchains [DIR]
cargo broom budget [DIR] --limit 50GB
```

- `inspect` lists discovered targets and their disk usage without applying cleanup
  policies.
- `doctor` reports target overrides, unusually large targets, and target lock
  findings.
- `toolchains` reports installed rustup toolchains that are not referenced by a
  `rust-toolchain` file below `DIR`. It does not uninstall anything.
- `budget` reports total target disk usage across all discovered projects and, with
  `--limit`, flags when that total exceeds the budget together with the largest
  contributors. This is a whole-tree budget, unlike `--keep-size`, which is a
  per-project Level A threshold. Analysis only; it never deletes anything.

### Clean one project

`project` uses the same policy and safety gates as a recursive run:

```bash
cargo broom project ./my-crate --dry-run
cargo broom project ./my-crate --yes --coarse-only --keep-days 14
```

### Clean the Cargo registry cache

```bash
cargo broom registry ~/GitHub --dry-run
cargo broom registry ~/GitHub --yes
```

The registry command scans `Cargo.lock` files below `DIR` and removes cached
`.crate` archives (`registry/cache`) and extracted source directories (`registry/src`)
whose name and version are not referenced there. Projects outside `DIR` are not
considered. Cached archives and sources can be downloaded again by Cargo, but a dry run
over the broadest relevant project root is recommended.

## Interactive and JSON output

Use `--interactive` to select proposed targets before deletion:

```bash
cargo broom --interactive ~/GitHub
```

Use JSON for scripts, reports, or scheduled dry runs:

```bash
cargo broom --dry-run --format json ~/GitHub
cargo broom inspect --format json ~/GitHub
cargo broom registry --dry-run --format json ~/GitHub
```

Errors produce a non-zero exit status. JSON reports are written to stdout; process
errors are written to stderr.

## History tracking

`--history` (or `history = true` in `broom.toml`) is an opt-in, off-by-default flag
that appends each target's resulting size to a rolling 14-day JSON Lines log at
`$XDG_STATE_HOME/cargo-broom/history.jsonl` (default `~/.local/state/cargo-broom/history.jsonl`),
one line per target per run. Entries
older than 14 days are pruned automatically; dry runs are never recorded, since they
do not reach the sizes they report.

```bash
cargo broom --yes --history ~/GitHub
```

Once a target has at least one prior entry, the report gains a `History` metric
comparing the current size against that target's oldest still-retained entry —
answering "is this growing back despite regular cleanup?" instead of only showing
the current run's numbers. The same data is available under `history_trend` in
`--format json` output for scripting.

## Configuration

The first applicable configuration source is used in this order:

1. the file passed through `--config`;
2. `./broom.toml`;
3. `$XDG_CONFIG_HOME/cargo-broom/config.toml` (default `~/.config/cargo-broom/config.toml`).

An explicit file is not merged with the local or global file. Scalar CLI values
take precedence; `ignore` and `skip` lists are combined. Invalid files and unknown
keys are errors instead of being silently ignored. `~` is expanded in `root_path`.

```toml
root_path = "~/GitHub"
keep_days = 14
keep_size_mb = 50

# Keep experimental pruning disabled for unattended runs.
experimental_fine = false
fine_only = false
coarse_only = false
trash = false
history = false

hidden = false
ignore = ["archived-repo"]
skip = ["node_modules"]
```

Confirmation is intentionally not configurable. An unattended destructive run
must include `--yes` in the command itself.

## Scheduled cleanup

Start by logging dry-run output for several runs:

```bash
cargo broom --dry-run --format json ~/GitHub
```

After reviewing the policy, an explicit command is suitable for cron or launchd:

```bash
cargo broom --yes --keep-days 14 --keep-size 50MB \
  --clean-incremental --clean-doc --history --color never ~/GitHub
```

Level A only removes a target directory once nothing inside it has been touched
for `keep_days`, and background tooling defeats that: rust-analyzer runs
`cargo check` whenever a project is open in an editor, which refreshes `deps/`,
`*.d` and `incremental/` continuously. When a target fails only the age gate but is
at least `--keep-size` large, `cargo-broom` therefore falls back to cleaning its
`incremental/` and `doc/` directories, which Cargo regenerates on demand. Without
`--keep-size` there is no fallback; pass `--clean-incremental` and `--clean-doc` to
clean those directories for every target not selected for Level A. Targets that are
left alone are listed under "Skipped" with their size and the reason.

Leave `--experimental-fine` out of an unattended job. Fingerprint pruning is
marked experimental and belongs in a reviewed dry run first.

`--color never` keeps ANSI escapes out of the log file, and `--history` records
each target's size in `~/.local/state/cargo-broom/history.jsonl` so growth is
visible across runs.

### Interval

Every two days suits a machine with many active Rust checkouts better than a
weekly job. Incremental caches regrow within hours of a build, so a longer
interval mostly means carrying more of them for longer, at no benefit — the run
itself is cheap.

On macOS, prefer `StartCalendarInterval` on odd days of the month over
`StartInterval`:

```xml
<key>StartCalendarInterval</key>
<array>
    <dict><key>Day</key><integer>1</integer><key>Hour</key><integer>3</integer><key>Minute</key><integer>0</integer></dict>
    <dict><key>Day</key><integer>3</integer><key>Hour</key><integer>3</integer><key>Minute</key><integer>0</integer></dict>
    <!-- 5, 7, 9, … 29 -->
</array>
```

`StartInterval` with `172800` is exactly 48 hours, but its timer restarts on every
reboot and login, so on a machine that restarts often the job may never fire. Odd
days of the month survive reboots and keep a fixed time of day. The trade-off is
the month boundary: the 29th to the 1st is two or three days instead of two.

Pair it with `LowPriorityIO` and `Nice`, since the scan walks every target
directory under the root:

```xml
<key>LowPriorityIO</key>
<true/>
<key>Nice</key>
<integer>10</integer>
```

On Linux, a systemd timer with `OnCalendar=*-*-1/2 03:00:00` and
`Persistent=true` gives the same behaviour, including catch-up after downtime.

The example `examples/de.casoon.cargo-broom.plist.example` implements the above.
Replace every `YOUR_USER` (executable, scan root, log paths) before loading it:

```bash
cp examples/de.casoon.cargo-broom.plist.example ~/Library/LaunchAgents/de.casoon.cargo-broom.plist
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/de.casoon.cargo-broom.plist
```

## CI build caches

`cargo-broom` targets a developer machine with many long-lived local checkouts,
cleaned up periodically by age and size. It is not a fit for a `target/` directory
persisted across CI runs (e.g. via `actions/cache`): that cache grows for a
different reason — every dependency bump leaves behind fingerprints from the
previous `Cargo.lock` state — and calls for cache-key-based or content-addressed
invalidation instead of an age heuristic. For that case, prefer a tool built for it:

- **[`Swatinem/rust-cache`](https://github.com/Swatinem/rust-cache)** — GitHub
  Action that keys the cache on `Cargo.lock` plus toolchain version and prunes
  known-safe-to-drop paths (`incremental/`, final binaries) before saving. The
  default choice for GitHub Actions.
- **[`sccache`](https://github.com/mozilla/sccache) with a remote backend** (S3,
  GCS, or the GitHub Actions cache backend) — content-addressed compiler cache, so
  entries are looked up by input hash rather than file age; sidesteps staleness
  entirely.
- **[`cargo-chef`](https://github.com/LukeMathWalker/cargo-chef)** — for
  Docker-based pipelines, separates dependency compilation from application
  compilation into distinct, correctly invalidated Docker layers.
- **Registry-only caching** — cache just `~/.cargo/registry` and `~/.cargo/git`
  and skip `target/` altogether. Simpler, and often enough when CI runners are
  fast and dependency compilation dominates build time.

## Development

The project requires Rust 1.89 or newer (for `std::fs::File::try_lock`, used to detect
an in-progress build before cleaning its target directory).

```bash
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-targets
cargo package
```

CI runs formatting, Clippy, and tests on Linux, macOS, and Windows. The package uses
the published `runemark` dependency and does not require a sibling repository.

## License

MIT

The rustc-version hashing in `--toolchains`/`--installed` (`src/level_b.rs`) is
ported from [`cargo-sweep`](https://github.com/holmgr/cargo-sweep) (MIT), which
mirrors Cargo's own internal fingerprint hash.
