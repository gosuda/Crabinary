# S8 preflight

Grounding date: 2026-12-24. [Richard Feynman]
Plan: `.outline/plans/crabinary-integrated-toolchain.md`, S8 tasks 1-2 and task 12, D23, D54, D57. [Tony Hoare]
Scope: S8 tasks 1-2 only. No network read, no fetch, and no manifest change in this record. [Tony Hoare]

## Finding

S8 tasks 1 and 2 name no external crate. Task 1 lowers B3 to the analysis form in `crates/body/src/build/`. Task 2 reads that form in `crates/body/src/borrow/`. Neither task declares a dependency.

S8 task 12 runs before task 1. It adds `crates/body` to the workspace and declares the allowed edges of `body`. The allowed-edge table lists no outside dependency for `body` except the dev dependency `proptest` (D57). [David Parnas]

D23 lists the delivery stages that admit a dependency: S0, S1, S2, S5, S6, and S7. S8 is not in that list. S8 therefore admits no new external crate and needs no D23 admission task. [Tony Hoare]

The internal edges of `body` are `syntax`, `resolve`, `typing`, and `instance`. These are workspace crates. They need no registry grounding in this record. [David Parnas]

## Local evidence used

- Local registry cache: `/home/alpha/.cargo/registry/cache/index.crates.io-1949cf8c6b5b557f/` and `/home/alpha/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`, read 2026-12-24.
- Local sparse-index cache: `/home/alpha/.cargo/registry/index/index.crates.io-1949cf8c6b5b557f/.cache/pr/op/proptest`, read 2026-12-24.
- Local RustSec advisory database: `/home/alpha/.cargo/advisory-dbs/advisory-db-3157b0e258782691/`, git commit `e6a4960f44887d97ef7978baf51dbfcb12c89ef2`, checked 2026-12-24. [Herbert Simon]
- Root `Cargo.lock` and `vendor/proptest/Cargo.toml` for the `proptest` row. S0 already admitted this crate (D57). [Claude Shannon]

A field marked `unverified locally` was not present in the local cache, the local sparse-index cache, or a local manifest on 2026-12-24. It is not filled from the plan grounding table.

## Licence allow-list

Quoted from the Constraints row `Licences` of the approved plan:

> The licence allow-list is this fixed list of SPDX ids: `Apache-2.0`, `Apache-2.0 WITH LLVM-exception`, `MIT`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Zlib`, `Unicode-3.0`, `Unicode-DFS-2016`, `CC0-1.0`, `Unlicense`. A licence expression passes when one alternative of each `OR` and every part of each `AND` is in the list. A legacy licence string that separates ids with `/` reads as an `OR` of those ids. Any other id is a finding. A GPL licence is a finding.

## Grounding table (no crate required by tasks 1-2)

S8 tasks 1 and 2 need no external crate. The table lists the one external crate that the `body` manifest may declare under S8 task 12, for completeness of the stage record.

| crate | exact version | licence | cache state | checksum | advisory lookup result and date |
|---|---|---|---|---|---|
| `proptest` | 1.12.0 | MIT OR Apache-2.0 (local manifest `proptest-1.12.0/Cargo.toml` and `vendor/proptest/Cargo.toml`) | present: `proptest-1.12.0.crate` and extracted source in the local cache; sparse-index entry present, version 1.12.0 not yanked; already in root `Cargo.lock` and `vendor/` from S0 (D57), so S8 fetches nothing for it | `b8530004ccb15eae51c7e40009fbe317f341f804db54dc033eec1c50be28cfa0` (equal to `sha256sum` of the cached `.crate` file and to the `Cargo.lock` checksum) | no advisory file for this package in the local database at `e6a4960f44887d97ef7978baf51dbfcb12c89ef2`; looked up 2026-12-24 |

Notes:

- `proptest` is a dev dependency only. A crate names it only when the crate has a property test (D57). S8 tasks 1 and 2 state no property test, so `body` declares `proptest` only if a later S8 task adds one. [Tony Hoare]
- No other outside dependency is listed for `body` in the allowed-edge table. [David Parnas]
- No field in this table is unverified locally. Every field comes from the local cache, the local sparse-index cache, the local advisory database, the root `Cargo.lock`, or `vendor/` on 2026-12-24.

## Owner authorization request

Status: none required. No fetch has started. No owner yes is recorded in this document, and none is needed for S8 tasks 1 and 2.

No required archive is absent. The one crate in the table is present in the local cache, already admitted at S0, and already vendored. S8 admits no new crate under D23, so no fetch request arises from this record. [Tony Hoare, Herbert Simon]

If a later S8 task proposes an outside dependency outside the allowed-edge table, that proposal stops S8 tasks 1 and 2 work on the affected task. It needs a plan change and a new owner decision before any selection, lookup, or fetch. [Richard Feynman]
