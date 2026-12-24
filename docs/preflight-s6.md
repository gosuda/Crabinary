# S6 preflight

Grounding date: 2026-12-24. [Richard Feynman]
Plan: `.outline/plans/crabinary-integrated-toolchain.md`, S6 tasks 1 to 2, D23, D33, D54. [Tony Hoare]

## Direct crate

| crate | version | licence | checksum | advisory result and date |
|---|---|---|---|---|
| `ra-ap-rustc_parse_format` | not selected, see below | not recorded | not recorded | not recorded |

The exact version is not selected here. S5 locks one common `ra-ap-rustc_*` version (D33): first candidate 0.186.0, then 0.192.0. S6 task 1 lists `ra-ap-rustc_parse_format` at the version S5 locked. S6 task 2 obtains owner authorization for that exact version and its Cargo-resolved transitive closure. This document claims no selected version.

## Observed local cache facts

Checked 2026-12-24, no network access:

- `$HOME/.cargo/registry/cache/index.crates.io-*/ra-ap-rustc_parse_format-0.186.0.crate`: absent.
- `$HOME/.cargo/registry/cache/index.crates.io-*/ra-ap-rustc_parse_format-0.192.0.crate`: absent.
- `$HOME/.cargo/registry/src/index.crates.io-*/ra-ap-rustc_parse_format-*` for both candidates: absent.
- Any `ra-ap-*` entry under the local registry cache or src: none found.
- `docs/preflight-s5.md`: absent at time of writing, so no S5 locked version is recorded there to copy.

These are cache-presence facts only. They do not establish published versions, licences, checksums, features, dependency closure, yanked status, or advisory results for either candidate.

## Fields requiring S5 selection or authorized lookup

The following fields are unknown until S5 locks a version and the authorized admission steps run:

- Exact version: the locked S5 version (0.186.0 or 0.192.0), per D33.
- Licence: from the published crate metadata or the downloaded manifest at that version, checked against the licence allow-list quoted in `docs/preflight-s1.md`. Not recorded here because no local archive exists to read and no network lookup was authorized for this document.
- Checksum: the published checksum for that exact version, and, if the archive is fetched, verification of the downloaded archive against it. No crate is cached, so no cache checksum exists to record.
- Advisory result and date: the RustSec advisory lookup result and date for that exact crate and version (D54). Not performed here. A lookup result from the plan grounding table for 0.192.0 does not substitute for the S6 task 1 record at the locked version.
- Transitive closure: every crate and exact version Cargo resolves for `ra-ap-rustc_parse_format` at the locked version, with licence and checksum for each. Not recorded here because the version is not locked and no metadata resolution was run for S6.
- Cache state at authorization time: to be rechecked when S6 task 1 runs, since the cache may change before then.

## Owner authorization request (S6 task 2, pending)

Authorization is pending. No fetch is authorized by this document.

When S5 has locked a version, the owner is asked to approve a fetch of:

- `ra-ap-rustc_parse_format` at the exact locked version, with the licence, checksum and advisory result and date recorded in the completed version of this table.
- The transitive closure that Cargo resolves for it, each crate likewise recorded.

The request must name each direct crate with exact version, licence and advisory lookup result and date, and the checksum of each crate already in the local registry cache (D23). It must state that the fetch also brings the transitive closure Cargo resolves. Until the owner writes yes and S6 tasks 3 to 5 run, no archive download, manifest change, vendoring, or `Cargo.lock` change for this crate is authorized.
