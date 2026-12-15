---
title: Installation
description: Install cargo-broom from a prebuilt binary, crates.io, straight from the Git repository, or from a local checkout. Cargo then runs it as `cargo broom`.
order: 1
---

## Prebuilt binary

macOS and Linux (aarch64 and x86_64):

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/casoon/broom/releases/latest/download/cargo-broom-installer.sh | sh
```

Windows (x64 and arm64), in PowerShell:

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/casoon/broom/releases/latest/download/cargo-broom-installer.ps1 | iex"
```

The installer downloads the release archive for your platform, verifies its SHA-256 checksum
and installs `cargo-broom` into `~/.cargo/bin`, next to Cargo itself. If that directory is not
on `PATH` yet, it adds it. `CARGO_BROOM_UNMANAGED_INSTALL=<dir>` installs into another
directory and leaves `PATH` alone. To pin a release, replace `latest/download` in the URL with
`download/v0.3.0`. All archives are attached to each
[GitHub release](https://github.com/casoon/broom/releases).

To verify a download by hand:

```sh
shasum -a 256 -c cargo-broom-aarch64-apple-darwin.tar.gz.sha256
gh attestation verify cargo-broom-aarch64-apple-darwin.tar.gz --repo casoon/broom
```

## From crates.io

```sh
cargo install cargo-broom
```

The crate is published as `cargo-broom`. The similarly named crate `broom` on crates.io is an
unrelated project.

## From the repository

```sh
cargo install --git https://github.com/casoon/broom
```

## From a checkout

```sh
git clone https://github.com/casoon/broom.git
cd broom
cargo install --path .
```

## Requirements

cargo-broom needs Rust 1.89 or newer. It uses `std::fs::File::try_lock` to detect a build that
is still running before it touches that build's target directory.

It calls `cargo metadata` to resolve each project's real target directory, so `cargo` must be
on the `PATH` when it runs. That matters for scheduled jobs, where `PATH` is often minimal.

CI runs formatting, Clippy and the test suite on Linux, macOS and Windows.

## Verify the install

```sh
cargo broom --version
# cargo-broom 0.2.0
```

Cargo finds any binary named `cargo-<name>` on the `PATH` and runs it as `cargo <name>`, so
both `cargo broom` and `cargo-broom` work.

## Next steps

Continue with the [Quickstart](../quickstart/) for a first dry run.
