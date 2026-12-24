# S2 preflight

Grounding date: 2026-12-24. [Richard Feynman]
Plan: `.outline/plans/crabinary-integrated-toolchain.md`, S2 tasks 1-2, D23, D54. [Tony Hoare]
Scope: S2 tasks 1-2 only. No network read, no fetch, no manifest change in this record. [Tony Hoare]

## Local evidence used

- Local registry cache: `/home/alpha/.cargo/registry/cache/index.crates.io-1949cf8c6b5b557f/` and `/home/alpha/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`, read 2026-12-24.
- Local sparse-index cache: `/home/alpha/.cargo/registry/index/index.crates.io-1949cf8c6b5b557f/.cache/`, read 2026-12-24 where an entry exists.
- Local RustSec advisory database: `/home/alpha/.cargo/advisory-dbs/advisory-db-3157b0e258782691/`, git commit `e6a4960f44887d97ef7978baf51dbfcb12c89ef2` (2026-12-15), checked 2026-12-24. [Herbert Simon]
- Root `Cargo.lock` and `vendor/toml/Cargo.toml` for the `toml` row, which S0 already admitted (D53). [Claude Shannon]

A field marked `unverified locally` was not present in the local cache, local sparse-index cache, or a local manifest on 2026-12-24. It is not filled from the plan grounding table.

## Licence allow-list

Quoted from the Constraints row `Licences` of the approved plan:

> The licence allow-list is this fixed list of SPDX ids: `Apache-2.0`, `Apache-2.0 WITH LLVM-exception`, `MIT`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Zlib`, `Unicode-3.0`, `Unicode-DFS-2016`, `CC0-1.0`, `Unlicense`. A licence expression passes when one alternative of each `OR` and every part of each `AND` is in the list. A legacy licence string that separates ids with `/` reads as an `OR` of those ids. Any other id is a finding. A GPL licence is a finding.

## Task 1 grounding table

| crate | exact version | licence | cache state | checksum | advisory lookup result and date |
|---|---|---|---|---|---|
| `cargo-util-schemas` | 0.15.0 | unverified locally: no archive, extracted source, or sparse-index entry in the local cache on 2026-12-24 | absent: no `cargo-util-schemas-0.15.0.crate` in the local cache, no extracted source, no sparse-index cache entry | unverified locally: no local index checksum available | no advisory file for this package in the local database at `e6a4960f44887d97ef7978baf51dbfcb12c89ef2`; looked up 2026-12-24 |
| `cargo-platform` | 0.3.3 | MIT OR Apache-2.0 (local manifest `cargo-platform-0.3.3/Cargo.toml`) | present: `cargo-platform-0.3.3.crate` and extracted source in the local cache; sparse-index entry present, not yanked | `dd0061da739915fae12ea00e16397555ed4371a6bb285431aab930f61b0aa4ba` (sparse-index `cksum`; equal to `sha256sum` of the cached `.crate` file) | no advisory file for this package in the local database at `e6a4960f44887d97ef7978baf51dbfcb12c89ef2`; looked up 2026-12-24 |
| `rustsec` | 0.34.1 | unverified locally: no archive, extracted source, or sparse-index entry in the local cache on 2026-12-24 | absent: no `rustsec-0.34.1.crate` in the local cache, no extracted source, no sparse-index cache entry | unverified locally: no local index checksum available | not affected (RUSTSEC-2020-0051: `unaffected = [">= 0.19.0"]` in the local database); looked up 2026-12-24 |
| `toml` | 1.2.3+spec-1.1.0 | MIT OR Apache-2.0 (local manifest `toml-1.2.3+spec-1.1.0/Cargo.toml` and `vendor/toml/Cargo.toml`) | present: `toml-1.2.3+spec-1.1.0.crate` and extracted source in the local cache; sparse-index entry present, not yanked; already in root `Cargo.lock` and `vendor/` from S0 (D53), no new fetch for S2 | `26b1f26e9485c1fa43ee89fe76e9f3fb9e2e52bb227f8594b4d687496b83d073` (sparse-index `cksum`; equal to `sha256sum` of the cached `.crate` file and to the `Cargo.lock` checksum) | no advisory file for this package in the local database at `e6a4960f44887d97ef7978baf51dbfcb12c89ef2`; looked up 2026-12-24 |

Notes:

- `cargo-util-schemas` 0.15.0 is a direct dependency of `package` (D23). [David Parnas]
- `cargo-platform` 0.3.3 is a direct dependency of `package` (D23). [David Parnas]
- `rustsec` 0.34.1 is a dev dependency of `gate` only, for `crates/gate/tests/audit_agreement.rs` (D54). [Tony Hoare]
- `toml` 1.2.3+spec-1.1.0 is a new direct dependency of `package` that S0 already admitted and vendored, so S2 fetches nothing for it (D53). [Claude Shannon]

## Owner authorization request (pending)

Status: pending. No fetch has started. No owner yes is recorded in this document.

One fetch is requested for the direct crates of S2 task 1 that are absent from the local cache. The fetch also brings the transitive closure that Cargo resolves. [Tony Hoare, Herbert Simon]

| crate | exact version | licence | advisory lookup result and date | checksum where cached |
|---|---|---|---|---|
| `cargo-util-schemas` | 0.15.0 | unverified locally (see grounding table) | no advisory file in the local database at `e6a4960f44887d97ef7978baf51dbfcb12c89ef2`; 2026-12-24 | none cached; unverified locally |
| `cargo-platform` | 0.3.3 | MIT OR Apache-2.0 | no advisory file in the local database at `e6a4960f44887d97ef7978baf51dbfcb12c89ef2`; 2026-12-24 | `dd0061da739915fae12ea00e16397555ed4371a6bb285431aab930f61b0aa4ba` |
| `rustsec` | 0.34.1 | unverified locally (see grounding table) | not affected (RUSTSEC-2020-0051, unaffected from 0.19.0); 2026-12-24 | none cached; unverified locally |
| `toml` | 1.2.3+spec-1.1.0 | MIT OR Apache-2.0 | no advisory file in the local database at `e6a4960f44887d97ef7978baf51dbfcb12c89ef2`; 2026-12-24 | `26b1f26e9485c1fa43ee89fe76e9f3fb9e2e52bb227f8594b4d687496b83d073` |

The fetch also brings the transitive closure that Cargo resolves. `toml` needs no fetch: S0 admitted and vendored it, and `package` names the same admitted crate (D53). [Tony Hoare]

Before the fetch, the unverified licence and checksum fields for `cargo-util-schemas` 0.15.0 and `rustsec` 0.34.1 must be filled from the published registry record and checked against the downloaded manifests, per D23 steps 1-2 and D54. [Tony Hoare, Herbert Simon]
