# S4 preflight

Grounding date: 2026-12-24. [Richard Feynman]
Plan: `.outline/plans/crabinary-integrated-toolchain.md`, S4 tasks 1-2, D23, D43, D53, D54, D57. [Tony Hoare]
Scope: S4 tasks 1-2 only. No network read, no fetch, and no manifest change in this record. New external crates admitted by S4 tasks 1-2: none. New-crate rows in the table below: 0. [Tony Hoare]

S4 task 1 implements the Session and Request machines in `crates/editor/`. S4 task 2 implements document snapshots in `crates/editor/`, using the `Snapshot<Saved>` and `Snapshot<Unsaved>` types from `crates/receipt`. [Tony Hoare]

No delivery stage admission in D23 assigns a new crate set to S4. D23 lists S0, S1, S2, S5, S6, and S7 as the stages that admit dependencies. [Tony Hoare, John Carmack] The `editor` crate first appears at S3. Its outside dependencies in the allowed-edge table are `sonic-rs` and `serde` with the feature `derive`. Its dev dependency is `proptest` when it has a property test. [David Parnas] S4 task 2 requires a property test. [Tony Hoare] The `receipt` crate names `sha2`, `sonic-rs`, and `serde` since S0. [Claude Shannon] `serde_derive` stays in the admitted closure. No manifest names `serde_derive` directly. [Claude Shannon]

This record therefore grounds the exact versions that S4 tasks 1-2 reuse. It requests no new fetch.

## Local evidence used

- Local registry cache: `/home/alpha/.cargo/registry/cache/index.crates.io-1949cf8c6b5b557f/` and `/home/alpha/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`, read 2026-12-24.
- Local sparse-index cache: `/home/alpha/.cargo/registry/index/index.crates.io-1949cf8c6b5b557f/.cache/`, read 2026-12-24.
- Local RustSec advisory database: `/home/alpha/.cargo/advisory-dbs/advisory-db-3157b0e258782691/`, git commit `e6a4960f44887d97ef7978baf51dbfcb12c89ef2` (2026-12-15), checked 2026-12-24. [Herbert Simon]
- Root `Cargo.lock` and the vendored manifests under `vendor/`, read 2026-12-24. S0 admitted each crate in the table below (D43, D53, D57). [Claude Shannon]
- `crates/receipt/Cargo.toml`, read 2026-12-24. It declares `serde` 1.0.230 with the feature `derive`, `sha2` 0.11.3 with `default-features = false`, and `sonic-rs` 0.5.12. [Claude Shannon]

A field marked `unverified locally` was not present in the local cache, local sparse-index cache, or a local manifest on 2026-12-24. It is not filled from the plan grounding table. No field in the table below has that mark.

## Licence allow-list

Quoted from the Constraints row `Licences` of the approved plan:

> The licence allow-list is this fixed list of SPDX ids: `Apache-2.0`, `Apache-2.0 WITH LLVM-exception`, `MIT`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Zlib`, `Unicode-3.0`, `Unicode-DFS-2016`, `CC0-1.0`, `Unlicense`. A licence expression passes when one alternative of each `OR` and every part of each `AND` is in the list. A legacy licence string that separates ids with `/` reads as an `OR` of those ids. Any other id is a finding. A GPL licence is a finding.

## Tasks 1-2 reused-crate table (zero new crates)

| crate | exact version | licence | cache state | checksum | advisory lookup result and date |
|---|---|---|---|---|---|
| `sonic-rs` | 0.5.12 | Apache-2.0 (local manifest `vendor/sonic-rs/Cargo.toml`) | present: `sonic-rs-0.5.12.crate` and extracted source in the local cache; sparse-index entry present, not yanked; already in root `Cargo.lock` and `vendor/` from S0 (D53) | `79a57e1ba7bd7c1b0f0901130b9a331669153e3fb16e4124a5cb2da7a36ad74d` (sparse-index `cksum`; equal to `sha256sum` of the cached `.crate` file and to the `Cargo.lock` checksum) | no advisory file for this package in the local database at `e6a4960f44887d97ef7978baf51dbfcb12c89ef2`; looked up 2026-12-24 |
| `serde` | 1.0.230 | MIT OR Apache-2.0 (local manifest `vendor/serde/Cargo.toml`) | present: `serde-1.0.230.crate` and extracted source in the local cache; sparse-index entry present, not yanked; already in root `Cargo.lock` and `vendor/` from S0 (D53) | `8437a8b4601ee770ce0c773480d21c760ee62f8fd64acfa662c4ab70a984f7a9` (sparse-index `cksum`; equal to `sha256sum` of the cached `.crate` file and to the `Cargo.lock` checksum) | no advisory file for this package in the local database at `e6a4960f44887d97ef7978baf51dbfcb12c89ef2`; looked up 2026-12-24 |
| `serde_derive` | 1.0.230 | MIT OR Apache-2.0 (local manifest `vendor/serde_derive/Cargo.toml`) | present: `serde_derive-1.0.230.crate` and extracted source in the local cache; sparse-index entry present, not yanked; closure crate from S0, already in root `Cargo.lock` and `vendor/` (D53) | `b0ae7ca74a3d1f19b1f0505dd53c9be96d8f4b54175516764124da7422cfb85e` (sparse-index `cksum`; equal to `sha256sum` of the cached `.crate` file and to the `Cargo.lock` checksum) | no advisory file for this package in the local database at `e6a4960f44887d97ef7978baf51dbfcb12c89ef2`; looked up 2026-12-24 |
| `sha2` | 0.11.3 | MIT OR Apache-2.0 (local manifest `vendor/sha2/Cargo.toml`) | present: `sha2-0.11.3.crate` and extracted source in the local cache; sparse-index entry present, not yanked; already in root `Cargo.lock` and `vendor/` from S0 (D43) | `820083d430c52864bf834423fc988cbcf61685d6f9d22a765a64e3f6cfe3521c` (sparse-index `cksum`; equal to `sha256sum` of the cached `.crate` file and to the `Cargo.lock` checksum) | not affected (RUSTSEC-2021-0100: `patched = [">= 0.9.8"]` in the local database, so 0.11.3 is in the patched range); looked up 2026-12-24 |
| `proptest` | 1.12.0 | MIT OR Apache-2.0 (local manifest `vendor/proptest/Cargo.toml`) | present: `proptest-1.12.0.crate` and extracted source in the local cache; sparse-index entry present, not yanked; already in root `Cargo.lock` and `vendor/` from S0 as a dev dependency (D57) | `b8530004ccb15eae51c7e40009fbe317f341f804db54dc033eec1c50be28cfa0` (sparse-index `cksum`; equal to `sha256sum` of the cached `.crate` file and to the `Cargo.lock` checksum) | no advisory file for this package in the local database at `e6a4960f44887d97ef7978baf51dbfcb12c89ef2`; looked up 2026-12-24 |

Notes:

- `sonic-rs` 0.5.12 and `serde` 1.0.230 with the feature `derive` are outside dependencies of `editor` and of `receipt`. [David Parnas, Claude Shannon]
- `serde_derive` 1.0.230 is in the closure of `serde`. No manifest names `serde_derive` directly. [Claude Shannon]
- `sha2` 0.11.3 is a dependency of `receipt`. S4 task 2 uses the digest type from `receipt` for snapshot digests. [Tony Hoare, Claude Shannon]
- `proptest` 1.12.0 is a dev dependency. S4 task 2 requires a property test against an independent full-text model. [Tony Hoare, Richard Feynman]
- Each licence in the table passes the allow-list quoted above. [Tony Hoare]
- Each checksum in the table agrees across the sparse-index cache, the cached `.crate` file, and the root `Cargo.lock`. [Claude Shannon]
- No required archive is absent. The exact missing crate list is empty. [Herbert Simon]

## Owner authorization request

Status: no request. No fetch has started. No owner yes is needed for the crates in the table above, because S0 admitted each crate and the local cache holds each archive. [Tony Hoare, Herbert Simon]

If the `editor` manifest at S3 declares a version other than the exact version in the table, that version needs new grounding under D23 steps 1-2 and D54 before any fetch. [Tony Hoare, Herbert Simon]
