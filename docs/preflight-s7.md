# S7 dependency preflight

Status: owner authorization **pending**. No fetch, manifest, vendor or selection has been made. This document records only local observations made on 2026-12-24 without network access.

## Scope (S7 tasks 1-2, D33, D54)

S7 admits the nine `ra-ap-rustc_*` kernel crates of D14, declared in `typing` with `default-features = false` and no added features, built on the stable compiler with `RUSTC_BOOTSTRAP` unset. Every kernel crate uses the one common version locked by S5 under D33: first candidate `0.186.0`, then `0.192.0`. The S5-locked version is not recorded in any local file inspected for this preflight, so the selected version below is **not claimed**.

The nine crates are:

| crate | observed local cache (`~/.cargo/registry/cache/`, `src/`) | version to fetch (S5-locked, D33) | licence `0.186.0` | licence `0.192.0` | dated RustSec advisory `0.186.0` (D54) | dated RustSec advisory `0.192.0` (D54) | checksum (cached crates only, D23) | requirement |
|---|---|---|---|---|---|---|---|---|
| `ra-ap-rustc_type_ir` | absent (no `.crate` archive and no extracted source found) | pending S5 lock: `0.186.0` first, then `0.192.0` | NG(S5): not grounded, to be recorded at fetch time | MIT OR Apache-2.0 (dated grounding, plan Stack, 2026-12-22) | pending: exact-version D54 lookup not run, authorization-dependent | none (RustSec, OSV, dated grounding 2026-12-22); exact-version D54 lookup still pending | not applicable (absent) | `typing` kernel over published `rustc_type_ir` (D14) |
| `ra-ap-rustc_next_trait_solver` | absent | pending S5 lock: `0.186.0` first, then `0.192.0` | NG(S5): not grounded, to be recorded at fetch time | MIT OR Apache-2.0 (dated grounding, plan Stack, 2026-12-22) | pending: exact-version D54 lookup not run, authorization-dependent | none (RustSec, OSV, dated grounding 2026-12-22); exact-version D54 lookup still pending | not applicable (absent) | `typing` kernel over published `rustc_next_trait_solver` (D14) |
| `ra-ap-rustc_abi` | absent | pending S5 lock: `0.186.0` first, then `0.192.0` | NG(S5): not grounded, to be recorded at fetch time | MIT OR Apache-2.0 (dated grounding, plan Stack, 2026-12-22) | pending: exact-version D54 lookup not run, authorization-dependent | none (RustSec, OSV, dated grounding 2026-12-22); exact-version D54 lookup still pending | not applicable (absent) | `typing` layout calculator kernel (D14) |
| `ra-ap-rustc_pattern_analysis` | absent | pending S5 lock: `0.186.0` first, then `0.192.0` | NG(S5): not grounded, to be recorded at fetch time | MIT OR Apache-2.0 (dated grounding, plan Stack, 2026-12-22) | pending: exact-version D54 lookup not run, authorization-dependent | none (RustSec, OSV, dated grounding 2026-12-22); exact-version D54 lookup still pending | not applicable (absent) | `typing` pattern-analysis kernel (D14) |
| `ra-ap-rustc_index` | absent | pending S5 lock: `0.186.0` first, then `0.192.0` | NG(S5): not grounded, to be recorded at fetch time | MIT OR Apache-2.0 (dated grounding, plan Stack, 2026-12-22) | pending: exact-version D54 lookup not run, authorization-dependent | none (RustSec, OSV, dated grounding 2026-12-22); exact-version D54 lookup still pending | not applicable (absent) | `typing` kernel (D14) |
| `ra-ap-rustc_ast_ir` | absent | pending S5 lock: `0.186.0` first, then `0.192.0` | NG(S5): not grounded, to be recorded at fetch time | MIT OR Apache-2.0 (dated grounding, plan Stack, 2026-12-22) | pending: exact-version D54 lookup not run, authorization-dependent | none (RustSec, OSV, dated grounding 2026-12-22); exact-version D54 lookup still pending | not applicable (absent) | `typing` kernel (D14) |
| `ra-ap-rustc_hashes` | absent | pending S5 lock: `0.186.0` first, then `0.192.0` | NG(S5): not grounded, to be recorded at fetch time | MIT OR Apache-2.0 (dated grounding, plan Stack, 2026-12-22) | pending: exact-version D54 lookup not run, authorization-dependent | none (RustSec, OSV, dated grounding 2026-12-22); exact-version D54 lookup still pending | not applicable (absent) | `typing` kernel (D14) |
| `ra-ap-rustc_type_ir_macros` | absent | pending S5 lock: `0.186.0` first, then `0.192.0` | NG(S5): not grounded, to be recorded at fetch time | MIT OR Apache-2.0 (dated grounding, plan Stack, 2026-12-22) | pending: exact-version D54 lookup not run, authorization-dependent | none (RustSec, OSV, dated grounding 2026-12-22); exact-version D54 lookup still pending | not applicable (absent) | `typing` kernel (D14) |
| `ra-ap-rustc_index_macros` | absent | pending S5 lock: `0.186.0` first, then `0.192.0` | NG(S5): not grounded, to be recorded at fetch time | MIT OR Apache-2.0 (dated grounding, plan Stack, 2026-12-22) | pending: exact-version D54 lookup not run, authorization-dependent | none (RustSec, OSV, dated grounding 2026-12-22); exact-version D54 lookup still pending | not applicable (absent) | `typing` kernel (D14) |

Grounding note (plan, "Stack grounded on 2026-12-22", front-end kernel crates): for `0.192.0` the dated lookups record licence MIT OR Apache-2.0, no declared minimum Rust version, and no RustSec/OSV advisory. For `0.186.0` every field is `NG(S5)`: S5 task 18 grounds it before selection. Those grounding fields are planning evidence only; they do not replace the S7 admission record, which must carry the exact version, licence, checksum (for cached crates) and dated advisory result per crate and version.

## Stop rule (D33)

If any of the nine kernel crates lacks the S5-locked version, S7 stops with the typed stop `kernel version missing: owner decision needed`. The locked version changes only through a new owner-approved recovery plan. S5 and S6 files, grants and receipts stay unchanged.

## Owner authorization request (pending)

The owner is asked to approve, before any download:

- the fetch of the nine crates above at the exact S5-locked version (first candidate `0.186.0`, then `0.192.0`), each with `default-features = false` and no added features, together with the transitive closure that Cargo resolves;
- the fetch of the RustSec advisory database if no local copy exists, before the first advisory lookup (D54), so each crate and version gets a dated lookup result recorded here before admission.

The fetch also brings the transitive closure that Cargo resolves. Each resolved crate will be recorded here with version, licence and checksum, and `Cargo.lock` will hold the same version and checksum. A resolved crate with a licence outside the allow-list, or with an advisory, stops S7 and needs a new owner decision.

**Owner authorization: pending.** No crate archive has been downloaded for S7, no manifest or lockfile has been changed, and no version has been selected.
