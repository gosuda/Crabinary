# S10 preflight

Grounding date: 2026-12-24. [Richard Feynman]
Plan: `.outline/plans/crabinary-integrated-toolchain.md`, S10 tasks 1-2, D23, D54. [Tony Hoare]
Scope: S10 tasks 1-2 only. No network read, no fetch, and no manifest change in this record. [Tony Hoare]

## Local evidence used

- Local registry cache: `/home/alpha/.cargo/registry/cache/index.crates.io-1949cf8c6b5b557f/` and `/home/alpha/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`, read 2026-12-24.
- Local sparse-index cache: `/home/alpha/.cargo/registry/index/index.crates.io-1949cf8c6b5b557f/.cache/`, read 2026-12-24 where an entry exists.
- Local RustSec advisory database: `/home/alpha/.cargo/advisory-dbs/advisory-db-3157b0e258782691/`, git commit `e6a4960f44887d97ef7978baf51dbfcb12c89ef2` (2026-12-15), checked 2026-12-24. [Herbert Simon]
- Root `Cargo.lock` and `vendor/`, read 2026-12-24.

A field marked `unverified locally` was not present in the local cache, the local sparse-index cache, or a local manifest on 2026-12-24. It is not filled from the plan grounding table. No field in the table below is marked `unverified locally`.

## Licence allow-list

Quoted from the Constraints row `Licences` of the approved plan:

> The licence allow-list is this fixed list of SPDX ids: `Apache-2.0`, `Apache-2.0 WITH LLVM-exception`, `MIT`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Zlib`, `Unicode-3.0`, `Unicode-DFS-2016`, `CC0-1.0`, `Unlicense`. A licence expression passes when one alternative of each `OR` and every part of each `AND` is in the list. A legacy licence string that separates ids with `/` reads as an `OR` of those ids. Any other id is a finding. A GPL licence is a finding.

## Finding for S10 tasks 1-2

S10 tasks 1-2 require no new external crate.

- S10 task 1 creates the `format`, `lint` and `doc` crates as minimal compiling stubs, then prints B1 trees in the pinned style. [Kenya Hara]
- S10 task 2 adds lint level resolution and the five lints of the S10 capability list. It decides them from B1, B2 and B3 facts only. [Tony Hoare]
- The crate table lists `lint`, `doc`, `format` with `own front crates` as the workspace dependency and `dev: proptest` (D57) as the only outside dependency. It lists no normal outside dependency for these crates. [Dieter Rams]
- D23 lists the delivery stages that admit dependencies as S0, S1, S2, S5, S6 and S7. D23 states that S3 admits none. S10 is not listed as a stage that admits a dependency. [Tony Hoare]

No normal external crate is required by S10 tasks 1-2. The table below grounds only `proptest` 1.12.0, the dev dependency that the crate table lists for `lint`, `doc` and `format`. It applies only if one of those crates has a property test (D57). S0 already admitted that version with its closure (D23, D57).

## Task 1-2 grounding table

| crate | exact version | licence | cache state | checksum | advisory lookup result and date |
|---|---|---|---|---|---|
| `proptest` | 1.12.0 | MIT OR Apache-2.0 (local manifest `proptest-1.12.0/Cargo.toml` and `vendor/proptest/Cargo.toml`) | present: `proptest-1.12.0.crate` and extracted source in the local cache; already in root `Cargo.lock` and `vendor/` from S0 (D57), so no new fetch for S10 | `b8530004ccb15eae51c7e40009fbe317f341f804db54dc033eec1c50be28cfa0` (equal to `sha256sum` of the cached `.crate` file and to the `Cargo.lock` checksum) | no advisory file for this package in the local database at `e6a4960f44887d97ef7978baf51dbfcb12c89ef2`; looked up 2026-12-24 |

Notes:

- `proptest` is grounded as a conditional dev dependency only. It is not a normal dependency of tasks 1-2.
- No other installed crate is missing for tasks 1-2. The exact list of missing required archives is empty. [Tony Hoare]

## Owner authorization request

Status: none pending. No fetch has started. No owner yes is recorded in this document, and none is needed for tasks 1-2, because no required archive is absent.

If a later S10 task adds an outside dependency, the five D23 admission steps apply before any manifest change: select the version and record the advisory lookup, obtain the owner authorization for the fetch, write the manifests, fetch and vendor the admitted set, and prove the offline build. [Tony Hoare, Herbert Simon]
