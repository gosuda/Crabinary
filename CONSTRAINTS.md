# Repository Constraints

This document lists the non-negotiable engineering rules for Crabinary.
Every check names its scope, its command, and the proof that a violation fails it.
See [SPEC.md](SPEC.md) for product requirements, [CONTRIBUTE.md](CONTRIBUTE.md) for workflow rules, and [REVIEW.md](REVIEW.md) for review rules.

## Repository Floor

| Rule | Scope | Requirement |
|---|---|---|
| No lint suppressions | `src/**`, `adapters/**` | Do not add `#[allow(...)]`, `#![allow(...)]`, `#[expect(...)]`, or `#![expect(...)]`. |
| No unfinished macros | `src/**`, `adapters/**` | Do not call `todo!` or `unimplemented!`. Return typed errors instead. |
| No non-test panics | Non-test `src/**`, `adapters/**` | Do not call `panic!`, `unwrap`, or `expect`. |
| No silent test drops | All Rust tests | Do not add `#[ignore]` or delete tests without an entry in the Exceptions table. |
| No secrets | Entire repository | Do not commit tokens, keys, credentials, or environment dumps. |
| Scoped compiler bootstrap | [.cargo/config.toml](.cargo/config.toml) | Set `RUSTC_BOOTSTRAP = "crabinary_rustc_1_100"`. Never set `RUSTC_BOOTSTRAP = "1"`. |
| License hygiene | Entire repository | Keep all new code Apache-2.0. Do not copy GPL-3.0 code from `.references/gccrs`. |
| No non-doc comments | `src/**`, `adapters/**` | Do not add `//` or `/* */` comments. Keep `//!`, `///`, `/*!`, and `/**` doc comments, plus `// SAFETY:` inside `adapters/`. |
| Safe core library | `crabinary` crate | Keep `unsafe_code = "forbid"` in [Cargo.toml](Cargo.toml). |
| Isolated JSON parsing | `src/**` | Import `serde` and `sonic_rs` only inside `src/lsp/`. |
| Shallow module boundaries | `src/**` | Outside `src/<module>/`, import `crate::<module>::PublicItem`. Never import private submodules. |

## Enforced Checks

| Check | Scope | Enforcement command | Violation proof | Status |
|---|---|---|---|---|
| Repository gate | Workspace and acceptance crate | `./scripts/check` | Any failed sub-check exits non-zero. | Active |
| Formatting | Workspace and acceptance crate | `cargo fmt --all -- --check` | Unformatted Rust file returns exit status 1. | Active |
| Compiler and Clippy lints | Workspace, all targets, all features | `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` | Any warning or `unwrap_used` exits non-zero. | Active |
| Unit tests | Workspace, all features | `cargo test --locked --workspace --all-features` | Any failing assertion or linker error exits non-zero. | Active |
| Static quality lint | `src`, `adapters` | `sloplint check --format json src adapters` | Gate fails on non-zero exit or `summary.findings != 0`. | Active |
| Comment and floor tokens | `src/**/*.rs`, `adapters/**/*.rs` | Token-aware Python pass inside [scripts/check](scripts/check) | Verified on temporary `// forbidden`, `#[allow(dead_code)]`, and `todo!()` file (exit 1); `// SAFETY:` and URLs inside strings passed. | Active |
| Module boundaries and JSON scope | `src/**/*.rs` | AST-free token and `use`-tree pass inside [scripts/check](scripts/check) | Verified on temporary `use crate::measurement::stats::median;`, braced `use measurement::{stats::median};`, and `use serde::Deserialize;` outside `src/lsp/` (exit 1). | Active |
| Bootstrap isolation | [.cargo/config.toml](.cargo/config.toml), `crabinary` | Regex guard in [scripts/check](scripts/check) and `RUSTC_BOOTSTRAP=crabinary_rustc_1_100 rustc --crate-name crabinary` | Compiling `#![feature(rustc_private)]` as `crabinary` failed with `E0554`. | Active |
| Formal models | `models/*.tla` | `tlc -cleanup -metadir /tmp/tlc-<name> models/<name>.tla` | Runs automatically in [scripts/check](scripts/check) for every `.tla` file present; any invariant violation exits non-zero. | Active (0 models in tree yet) |
| Acceptance test compile check | `tests/*.rs` | `cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings`, `cargo test --locked -p crabinary --tests --no-run` | Compile or lint error exits non-zero. Five tests in `tests/*.rs` remain deliberate panic stubs until Milestone 3. | Active |
| Clean workspace check time | Workspace (warm registry, fresh target directory) | `CARGO_TARGET_DIR=$(mktemp -d) cargo check --locked --workspace --offline` | Limit is `<= 15s`. Exceeding `15s` requires removing or shrinking dependencies before merge. | Measured below |
| Sysroot line coverage | `src`, `adapters` | `RUSTFLAGS="-C instrument-coverage"` with `$(rustc --print=sysroot)/lib/rustlib/x86_64-unknown-linux-gnu/bin/llvm-cov` | Target is `>= 80%` line coverage once feature modules replace initial stubs. | Pending (stubs only) |
| Zero-allocation hot paths | `adapters/rustc-1-100/tests/zero_alloc.rs` | Thread-local `#[global_allocator]` delta counter suite | Target is `0` steady-state heap allocations after scratch warmup on `p95`, `LineIndex`, `TomlDoc::parse_into`, `SealedReadLog`, binary IPC decode, and Section 9.1 workloads. | Pending (Milestone 3) |
| Specification acceptance gates | `tests/*.rs` (end-to-end toolchain and LSP) | `cargo test --locked -p crabinary --tests --no-run` (compile-checked until Milestone 3; full execution in Milestone 3) | Enforces invariants `I01` through `I13` (correctness and isolation), execution targets `R1` through `R5` (checked debug and test speed), build and storage targets `B1` through `B8` (latency, disk, CPU), and editor targets `L1` through `L8` (LSP latency and recovery) in [SPEC.md](SPEC.md). | Pending (5 panic stubs, compile-checked) |

## Baseline Measurements

All values below are measured on the reference host at initial foundation setup.
They are not acceptance verdicts for [SPEC.md](SPEC.md) targets `R1` through `R5`, `B1` through `B8`, or `L1` through `L8`.

| Metric | Measured value | Notes |
|---|---|---|
| Operating system | Linux `7.0.0-48-generic` `x86_64` | Ubuntu SMP `PREEMPT_DYNAMIC` |
| CPU | `Intel(R) Xeon(R) Gold 6138 CPU @ 2.00GHz` | 80 logical CPUs, 2 NUMA nodes |
| Filesystems | `/home` on `zfs`, `/tmp` on `tmpfs` | Matches hard-link-first materialization rules |
| Linkers | `mold 3.0.0`, `GNU ld 2.47.20260726` | Host `RUSTFLAGS` sets `-fuse-ld=mold` |
| Rust toolchain | `rustc 1.100.1 (20ddd0171 2026-11-25)` | Pinned in [rust-toolchain.toml](rust-toolchain.toml) with `clippy`, `rustfmt`, `rustc-dev`, `rust-analyzer` |
| Python interpreter | `CPython 3.15.3` | Verified via `probe_cpython` |
| Static quality linter | `sloplint 0.2.0` | 19 files scanned, 0 findings (`0` blocker, `0` critical, `0` major, `0` minor, `0` info, `0` skipped) |
| Locked external dependencies | 5 direct crates (`blake3 1.8.7`, `rustix 1.1.6`, `serde 1.0.230`, `sonic-rs 0.5.12`, `thiserror 2.0.21`) | 69 total packages in root `Cargo.lock` (67 external, 2 local); 69 in acceptance `Cargo.lock` (67 external, 2 local) |
| Clean `cargo check --locked --workspace` (with `sccache`) | `13.39s` wall (`13.35s` Cargo) | Fresh `CARGO_TARGET_DIR`, unset `CARGO_BUILD_BUILD_DIR`, limit `<= 15s` |
| Clean `cargo check --locked --workspace` (no `RUSTC_WRAPPER`) | `13.29s` wall (`13.25s` Cargo) | Fresh `CARGO_TARGET_DIR`, unset `CARGO_BUILD_BUILD_DIR`, limit `<= 15s` |
| Unit tests passing | 26 passed, 0 failed, 0 ignored | 24 in `crabinary`, 2 in `crabinary-rustc-1-100` |

## Exceptions

| Rule | Path | Rationale | Expiry | Owner |
|---|---|---|---|---|
