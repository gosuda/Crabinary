# S9 preflight

Grounding date: 2026-12-24. [Richard Feynman]
Plan: `.outline/plans/crabinary-integrated-toolchain.md`, S9 tasks 1 to 2, D23, D54. [Tony Hoare]
Scope: S9 tasks 1 to 2 only. No network read, no fetch, no manifest change in this record. [Tony Hoare]

## Local evidence used

- Local registry cache: `/home/alpha/.cargo/registry/cache/index.crates.io-1949cf8c6b5b557f/` and `/home/alpha/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`, read 2026-12-24.
- Local sparse-index cache: `/home/alpha/.cargo/registry/index/index.crates.io-1949cf8c6b5b557f/.cache/`, read 2026-12-24 where an entry exists.
- Local RustSec advisory database: `/home/alpha/.cargo/advisory-dbs/advisory-db-3157b0e258782691/`, git commit `e6a4960f44887d97ef7978baf51dbfcb12c89ef2` (2026-12-15), checked 2026-12-24. [Herbert Simon]
- Root `Cargo.lock` and `vendor/`, and the manifests of `crates/receipt`, `crates/instance`, `crates/reference_1_100`, and `crates/store` in the current tree, read 2026-12-24.

A field marked `unverified locally` was not present in the local cache, local sparse-index cache, or a local manifest on 2026-12-24. It is not filled from the plan grounding table.

## Licence allow-list

Quoted from the Constraints row `Licences` of the approved plan:

> The licence allow-list is this fixed list of SPDX ids: `Apache-2.0`, `Apache-2.0 WITH LLVM-exception`, `MIT`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Zlib`, `Unicode-3.0`, `Unicode-DFS-2016`, `CC0-1.0`, `Unlicense`. A licence expression passes when one alternative of each `OR` and every part of each `AND` is in the list. A legacy licence string that separates ids with `/` reads as an `OR` of those ids. Any other id is a finding. A GPL licence is a finding.

## Scope of tasks 1 to 2

S9 task 1 writes `crates/derive/src/item.rs`. It writes signature records and body records through the codec of `receipt`. It passes item digests and read chains to `derive` as data. `derive` must not link `body` (D56). [Herbert Simon, David Parnas]

S9 task 2 writes `crates/reference_1_100/src/project_b4.rs`. It writes item facts and polymorphic checked bodies for a `ReferenceFront` unit. The coordinator passes `--crabinary-export` with the file name `unit-export.json`. [Claude Shannon]

Neither task names a new direct external crate. D23 lists admission stages S0, S1, S2, S5, S6, and S7. S9 is not an admission stage. The allowed-edge table gives `derive` the workspace edges to `store` and `effect`, and the dev dependency `proptest` only where a property test exists. It gives `reference_1_100` no outside dependency. It gives `instance` and `store` no outside dependency, with the dev dependency `proptest` only where a property test exists. [David Parnas, Tony Hoare]

On 2026-12-24 the tree holds `receipt`, `instance`, `reference_1_100`, and `store`. It does not hold `derive`, `effect`, `syntax`, `resolve`, `typing`, or `body`. Those are workspace crates from earlier delivery stages, not registry archives. Their absence is not a fetch item for S9 tasks 1 to 2.

## Task 1 to 2 grounding table

Rows are the external crates that the workspace crates in scope name in the current tree, plus `libc` for the allowed `derive` to `effect` edge. All rows were admitted at S0 or S1. No row is a new S9 admission.

| crate | exact version | licence | cache state | checksum | advisory lookup result and date |
|---|---|---|---|---|---|
| `sha2` | 0.11.3 | MIT OR Apache-2.0 (local manifest `sha2-0.11.3/Cargo.toml`) | present: `sha2-0.11.3.crate` and extracted source in the local cache; sparse-index entry present; already in root `Cargo.lock` and `vendor/` from S0 (D43) | `820083d430c52864bf834423fc988cbcf61685d6f9d22a765a64e3f6cfe3521c` (`sha256sum` of the cached `.crate` file) | not affected: RUSTSEC-2021-0100 in the local database has `patched = [">= 0.9.8"]`; looked up 2026-12-24 |
| `sonic-rs` | 0.5.12 | Apache-2.0 (local manifest `sonic-rs-0.5.12/Cargo.toml`) | present: `sonic-rs-0.5.12.crate` and extracted source in the local cache; sparse-index entry present; already in root `Cargo.lock` and `vendor/` from S0 (D53) | `79a57e1ba7bd7c1b0f0901130b9a331669153e3fb16e4124a5cb2da7a36ad74d` (`sha256sum` of the cached `.crate` file) | no advisory file for this package in the local database at `e6a4960f44887d97ef7978baf51dbfcb12c89ef2`; looked up 2026-12-24 |
| `serde` | 1.0.230 | MIT OR Apache-2.0 (local manifest `serde-1.0.230/Cargo.toml`) | present: `serde-1.0.230.crate` and extracted source in the local cache; sparse-index entry present; already in root `Cargo.lock` and `vendor/` from S0 (D53) | `8437a8b4601ee770ce0c773480d21c760ee62f8fd64acfa662c4ab70a984f7a9` (`sha256sum` of the cached `.crate` file) | no advisory file for this package in the local database at `e6a4960f44887d97ef7978baf51dbfcb12c89ef2`; looked up 2026-12-24 |
| `serde_derive` | 1.0.230 | unverified locally: no licence line was read from a local manifest in this record | present: `serde_derive-1.0.230.crate` in the local cache; already in root `Cargo.lock` and `vendor/` from S0 as the closure of `serde` with feature `derive` (D53) | `b0ae7ca74a3d1f19b1f0505dd53c9be96d8f4b54175516764124da7422cfb85e` (`sha256sum` of the cached `.crate` file) | no advisory file for this package in the local database at `e6a4960f44887d97ef7978baf51dbfcb12c89ef2`; looked up 2026-12-24 |
| `proptest` | 1.12.0 | MIT OR Apache-2.0 (local manifest `proptest-1.12.0/Cargo.toml`) | present: `proptest-1.12.0.crate` and extracted source in the local cache; sparse-index entry present; already in root `Cargo.lock` and `vendor/` from S0 (D57). It is a dev dependency only where a crate has a property test. | `b8530004ccb15eae51c7e40009fbe317f341f804db54dc033eec1c50be28cfa0` (`sha256sum` of the cached `.crate` file and the root `Cargo.lock` checksum) | no advisory file for this package in the local database at `e6a4960f44887d97ef7978baf51dbfcb12c89ef2`; looked up 2026-12-24 |
| `libc` | 0.2.192 | MIT OR Apache-2.0 (local manifest `libc-0.2.192/Cargo.toml`) | present: `libc-0.2.192.crate` and extracted source in the local cache; sparse-index entry present; already in root `Cargo.lock` and `vendor/` from S0 (D43) and S1 (D44). `effect` names it under the allowed edges. `derive` and `effect` do not exist in the tree on 2026-12-24, so no local manifest confirms the edge yet. | `8cccbe505377e09edd634cc071be482879f2a2c6e8503a71693da34dba924308` (`sha256sum` of the cached `.crate` file and the root `Cargo.lock` checksum) | no advisory file for this package in the local database at `e6a4960f44887d97ef7978baf51dbfcb12c89ef2`; looked up 2026-12-24 |

Notes:

- `receipt` names `sha2`, `sonic-rs`, and `serde` with feature `derive` in the current tree. S9 task 1 writes `unit-export.json` through the codec of `receipt`. [Claude Shannon]
- `instance` names `receipt` and, as a dev dependency, `proptest` in the current tree. `reference_1_100` names `instance` and `receipt` and no outside crate in the current tree. S9 task 2 writes `project_b4.rs` in `reference_1_100`. [David Parnas]
- `store` names `receipt` and, as a dev dependency, `proptest` in the current tree. The allowed-edge table gives `derive` the workspace edges to `store` and `effect`. [David Parnas]
- `serde_derive` is in the authorized S0 closure and in the lockfile. No manifest names it directly (D53). [Claude Shannon]
- The licence of `serde_derive` 1.0.230 is marked `unverified locally` in the table. This record read no local manifest line for that crate. The field must be filled from a local manifest or a published registry record before any new admission that names that crate directly. Tasks 1 to 2 name no such admission. [Tony Hoare, Herbert Simon]

## Owner authorization request (pending)

Status: no fetch is requested for S9 tasks 1 to 2. No owner yes is recorded in this document. No fetch has started.

No required archive is absent for tasks 1 to 2. The crates in the grounding table are present in the local cache, in the root `Cargo.lock`, and in `vendor/`. The absent items on 2026-12-24 are the workspace crates `derive`, `effect`, `syntax`, `resolve`, `typing`, and `body`. A workspace crate is not fetched from a registry. Tasks 1 to 2 cannot build in the current tree until the delivery stages that create those crates have run. [Herbert Simon, Tony Hoare]

If a later S9 task adds a manifest edge that needs an external crate outside the grounding table, admission must run again under D23 steps 1 to 5, with a dated RustSec lookup under D54 for each crate and version, before any fetch. [Tony Hoare, Herbert Simon]
