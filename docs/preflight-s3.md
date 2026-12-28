# S3 preflight

Grounding date: 2026-12-24. [Richard Feynman]
Plan: `.outline/plans/crabinary-integrated-toolchain.md`, S3 entry gate, S3 tasks 1 to 2, D23, D54. [Tony Hoare]
Scope: S3 tasks 1 to 2 only. No network read, no fetch, and no manifest change are recorded here. [Tony Hoare]

S3 task 1 adds transform switches in `crates/receipt` and in `crates/instance`. S3 task 2 adds inline hints and a variable table in `crates/reference_1_100` and `crates/instance`. Neither task names a new external crate. [Claude Shannon, Tony Hoare]

The S3 entry gate states that S3 adds no dependency, so the five D23 admission tasks do not apply to S3. [Herbert Simon]

## Local evidence used

- Local registry cache: `/home/alpha/.cargo/registry/cache/index.crates.io-1949cf8c6b5b557f/` and `/home/alpha/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`, read 2026-12-24.
- Local sparse-index cache: `/home/alpha/.cargo/registry/index/index.crates.io-1949cf8c6b5b557f/.cache/`, read 2026-12-24 where an entry exists.
- Local RustSec advisory database: `/home/alpha/.cargo/advisory-dbs/advisory-db-3157b0e258782691/`, git commit `e6a4960f44887d97ef7978baf51dbfcb12c89ef2` (2026-12-15), checked 2026-12-24. [Herbert Simon]
- Root `Cargo.lock` and `vendor/`, read 2026-12-24 to confirm no S3 task 1 to 2 crate is missing from the admitted set. [Claude Shannon]

A field marked `unverified locally` was not present in the local cache, the local sparse-index cache, or a local manifest on 2026-12-24. It is not filled from the plan grounding table.

## Licence allow-list

Quoted from the Constraints row `Licences` of the approved plan:

> The licence allow-list is this fixed list of SPDX ids: `Apache-2.0`, `Apache-2.0 WITH LLVM-exception`, `MIT`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Zlib`, `Unicode-3.0`, `Unicode-DFS-2016`, `CC0-1.0`, `Unlicense`. A licence expression passes when one alternative of each `OR` and every part of each `AND` is in the list. A legacy licence string that separates ids with `/` reads as an `OR` of those ids. Any other id is a finding. A GPL licence is a finding.

## Task 1 to 2 grounding table

| crate | exact version | licence | cache state | checksum | advisory lookup result and date |
|---|---|---|---|---|---|
| (no rows) | | | | | |

Notes:

- S3 tasks 1 to 2 name workspace files only and no external crate; no crate is required, absent, or unverified for them; conditional later S3 work is out of scope for this record. [Claude Shannon]

## Owner authorization request

Status: none needed for S3 tasks 1 to 2. No required archive is absent because no external crate is required by S3 tasks 1 to 2. No owner yes is recorded in this document, and no fetch is requested. [Tony Hoare]

No fetch has started. [Tony Hoare]
