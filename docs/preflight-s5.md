# S5 preflight

Status: draft. Owner authorization for the metadata-only reads in S5 task 18 is pending. No metadata network read and no crate fetch has been approved or performed for S5. [Tony Hoare]
Grounding date for the frozen plan entries below: 2026-12-22, as dated in `.outline/plans/crabinary-integrated-toolchain.md`. Local cache observations: 2026-12-24. [Richard Feynman]
Scope: S5 tasks 1, 2 and 18, decisions D33 and D54. This document selects no version and locks no candidate. [Claude Shannon]

## Candidate framing (frozen plan)

- Common-version candidates for every `ra-ap-rustc_*` crate below: 0.186.0 first (nearest before the pin, earlier on a tie), then 0.192.0 (latest on the grounding date). D33. [Tony Hoare]
- Provisional selection is S5 task 1, after task 18 metadata evidence. Locking is S5 task 9, after zero token differences against the B1 projection over the D33 lock input. Neither has run. [Tony Hoare]
- `rustc-literal-escaper` is fixed at 0.0.8. It is not a D33 candidate. No removal rule in D33 applies to it. An unavailable 0.0.8 or a required dependency of 0.0.8 stops admission for an owner decision (S5 task 18). [Claude Shannon]
- No candidate is currently named in `Removed candidates`. No removal has been observed, because no authorized metadata lookup has run. [Richard Feynman]

## Expected crates

Direct S5 crates:

| crate | role | candidate versions |
|---|---|---|
| `ra-ap-rustc_lexer` | S5 direct dependency | 0.186.0, 0.192.0 |
| `rustc-literal-escaper` | S5 direct dependency | 0.0.8 (fixed) |

Crates whose published availability at the candidate version task 18 must check, with no download authorized by that check:

| crate | role |
|---|---|
| `ra-ap-rustc_parse_format` | S6 direct dependency |
| `ra-ap-rustc_type_ir` | S7 kernel crate |
| `ra-ap-rustc_next_trait_solver` | S7 kernel crate |
| `ra-ap-rustc_abi` | S7 kernel crate |
| `ra-ap-rustc_pattern_analysis` | S7 kernel crate |
| `ra-ap-rustc_index` | S7 kernel crate |
| `ra-ap-rustc_ast_ir` | S7 kernel crate |
| `ra-ap-rustc_hashes` | S7 kernel crate |
| `ra-ap-rustc_type_ir_macros` | S7 kernel crate |
| `ra-ap-rustc_index_macros` | S7 kernel crate |

Closure crates named in the frozen plan for the lexer. Their presence in a candidate closure is unobserved until task 18 resolves it:

| crate | plan basis |
|---|---|
| `memchr` | At the pin, the lexer closure is `memchr`, `unicode-properties` and `unicode-ident` (`PC/rustc_lexer/Cargo.toml:16-19`, cited in S5 task 1). |
| `unicode-properties` | Same pin closure. |
| `unicode-ident` | Same pin closure. |
| `ra-ap-rustc_unicode` | A later revision adds `rustc_unicode` (`REF/rust/compiler/rustc_lexer/Cargo.toml:15-20`, cited in S5 task 1). It is not a direct dependency, and it is in a candidate closure only if that candidate depends on it. |

The full published dependency closure of each candidate, and the required closure of `rustc-literal-escaper` 0.0.8, are unknown until the authorized task 18 resolution runs. No transitive crate beyond the four rows above is claimed here. [Richard Feynman]

## Local cache observations (2026-12-24, no network)

Checked `$HOME/.cargo/registry/cache/index.crates.io-1949cf8c6b5b557f/`, `$HOME/.cargo/registry/src/`, and the local sparse-index cache under `$HOME/.cargo/registry/index/index.crates.io-1949cf8c6b5b557f/.cache/`.

Absent: no `.crate` file, no extracted `src/` directory, and no sparse-index cache file was found for `ra-ap-rustc_lexer`, `ra-ap-rustc_parse_format`, any of the nine S7 kernel crates, `ra-ap-rustc_unicode`, or `rustc-literal-escaper`, at any version. In particular, neither candidate version 0.186.0 nor 0.192.0 is present locally for any `ra-ap-rustc_*` crate. Cache presence is not `index: found`. No `index: found` or `index: missing` result is recorded for any crate, because no authorized lookup has run. [Claude Shannon]

Present, unrelated versions only. These are local `.crate` SHA-256 digests observed on 2026-12-24. Each digest was recomputed with `sha256sum` on the exact `.crate` path named in the table, and each exact candidate path `ra-ap-rustc_*-0.186.0.crate`, `ra-ap-rustc_*-0.192.0.crate` and `rustc-literal-escaper-0.0.8.crate` was tested directly and was absent. They prove only that these specific archives are cached. They do not prove that any version satisfies a candidate closure, a requirement, or a checksum in a published index entry:

| crate | cached versions observed | SHA-256 of each `.crate` file |
|---|---|---|
| `memchr` | 2.5.0, 2.7.2, 2.7.5, 2.7.6, 2.8.0, 2.8.3, 2.8.4 | 2.5.0 `2dffe52ecf27772e601905b7522cb4ef790d2cc203488bbd0e2fe85fcb74566d`; 2.7.2 `6c8640c5d730cb13ebd907d8d04b52f55ac9a2eec55b440c8892f40d56c76c1d`; 2.7.5 `32a282da65faaf38286cf3be983213fcf1d2e2a58700e808f83f4ea9a4804bc0`; 2.7.6 `f52b00d39961fc5b2736ea853c9cc86238e165017a493d1d5c8eac6bdc4cc273`; 2.8.0 `f8ca58f447f06ed17d5fc4043ce1b10dd205e060fb3ce5b979b8ed8e59ff3f79`; 2.8.3 `cf8baf1c55e62ffcace7a9f06f4bd9cd3f0c4beb022d3b367256b91b87513d98`; 2.8.4 `4566d79b1fa17cb1520b5ec00f8d8865b2121b8e2e27a6ebbac504f45d86eb36` |
| `unicode-properties` | 0.1.5 | `993ad287eb20e8ba755312801cfe1413e0f25d604075863acaddca10b04c1833` |
| `unicode-ident` | 1.0.8, 1.0.12, 1.0.18, 1.0.24, 1.0.27 | 1.0.8 `e5464a87b239f13a63a501f2701565754bae92d243d4bb7eb12f6d57d2269bf4`; 1.0.12 `3354b9ac3fae1ff6755cb6db53683adb661634f67557942dea4facebec0fee4b`; 1.0.18 `5a5f39404a5da50712a4c1eecf25e90dd62b613502b7e925fd4e4d19b5c96512`; 1.0.24 `e6e4313cd5fcd3dad5cafa179702e2b244f760991f45397d14d4ebf38247da75`; 1.0.27 `a2c754d6c33795a1c324727428e5a7dedb5b06195f9890bdbcba760d3e246563` |

Advisory (D54): no RustSec lookup result or date is recorded for any crate above. No local advisory database was found at `$HOME/.cargo/advisory-db` on 2026-12-24. A lookup with a refused read or a lookup failure gives `not run` and removes no candidate (D33). [Herbert Simon]

Licence: no licence is recorded for any `ra-ap-rustc_*` crate or for `rustc-literal-escaper` from observed metadata. The frozen grounding table states MIT OR Apache-2.0 for `ra-ap-rustc_*` 0.192.0 and for `rustc-literal-escaper` 0.0.8, and NG(S5) for `ra-ap-rustc_*` 0.186.0. Those are plan statements dated 2026-12-22, not observed metadata. Task 18 must record the published licence per crate and version before selection. [Richard Feynman]

## Removed candidates

None. This section is empty until an authorized task 18 lookup returns `index: missing` for a required crate, or task 9 records a token difference, per D33 and S5 tasks 2 and 9. [Tony Hoare]

## Owner authorization request: metadata-only reads (S5 task 18)

The owner is asked to approve metadata-only network reads, and nothing else. Approval of this request authorizes no crate archive download, no `cargo fetch`, no `cargo vendor`, no manifest edit, and no product implementation. A crate download needs the separate S5 task 2 authorization after selection. [Tony Hoare, Herbert Simon]

Reads requested:

1. Sparse registry index, one HTTPS GET per crate below, at `https://index.crates.io/<path>`, where `<path>` is `make_dep_path(name, false)` for the crate name. Purpose per S5 task 18: exact versions, dependency requirements, features, target conditions, checksums and yanked status. A line whose `vers` equals the exact version and whose `yanked` is `false` gives `index: found`. HTTP 404, an absent version in a valid entry, or a yanked version gives `index: missing`. [Claude Shannon]
2. Exact-version registry metadata, one HTTPS GET per crate and version at `https://crates.io/api/v1/crates/<name>/<version>`. Purpose per S5 task 18: published licence and declared minimum Rust version. [Claude Shannon]
3. The same two read kinds for each transitive dependency that the resolution in reads 1 and 2 discovers, recursively, at the versions the published requirements resolve to under default features, target conditions and workspace lock constraints, required build dependencies and enabled optional dependencies included. Each newly discovered crate name, version and URL is listed before any read outside the URLs named here, and a new owner yes is obtained before such a read (S5 task 18). [Tony Hoare]
4. RustSec advisory lookup per D54 for each crate and version under consideration, recording result and date. Local database at `--db <dir>`, else `$CARGO_HOME/advisory-db` (with `$HOME/.cargo` when `CARGO_HOME` is unset or empty), read only for the in-scope crate names. If absent, fetching `https://github.com/RustSec/advisory-db` needs its own owner yes before the lookup. [Herbert Simon]
5. OSV advisory lookup, bounded to queries for in-scope crate names and versions only, at `https://api.osv.dev/v1/query`, plus GET `https://api.osv.dev/v1/vulns/<osv-id>` only for an id returned by such a query; no other OSV endpoint and no other package. [Herbert Simon]
6. Support lookup, bounded to `https://endoflife.date/api/<product>.json` where `<product>` is the upstream project slug taken from the homepage or repository field of the version metadata read under read kind 2, and to the support page URLs returned in those same homepage/repository/documentation metadata fields only, with no site crawl; record "no published support rule" with the source checked when none is found. [Herbert Simon]

Each newly discovered batch (crate name, version, full URL) returns for a new owner yes before the read, per S5 task 18. Support and advisory reads authorize no crate download.

### Sparse index URLs

| crate | sparse index URL |
|---|---|
| `ra-ap-rustc_lexer` | `https://index.crates.io/ra/-a/ra-ap-rustc_lexer` |
| `ra-ap-rustc_parse_format` | `https://index.crates.io/ra/-a/ra-ap-rustc_parse_format` |
| `ra-ap-rustc_type_ir` | `https://index.crates.io/ra/-a/ra-ap-rustc_type_ir` |
| `ra-ap-rustc_next_trait_solver` | `https://index.crates.io/ra/-a/ra-ap-rustc_next_trait_solver` |
| `ra-ap-rustc_abi` | `https://index.crates.io/ra/-a/ra-ap-rustc_abi` |
| `ra-ap-rustc_pattern_analysis` | `https://index.crates.io/ra/-a/ra-ap-rustc_pattern_analysis` |
| `ra-ap-rustc_index` | `https://index.crates.io/ra/-a/ra-ap-rustc_index` |
| `ra-ap-rustc_ast_ir` | `https://index.crates.io/ra/-a/ra-ap-rustc_ast_ir` |
| `ra-ap-rustc_hashes` | `https://index.crates.io/ra/-a/ra-ap-rustc_hashes` |
| `ra-ap-rustc_type_ir_macros` | `https://index.crates.io/ra/-a/ra-ap-rustc_type_ir_macros` |
| `ra-ap-rustc_index_macros` | `https://index.crates.io/ra/-a/ra-ap-rustc_index_macros` |
| `ra-ap-rustc_unicode` | `https://index.crates.io/ra/-a/ra-ap-rustc_unicode` |
| `rustc-literal-escaper` | `https://index.crates.io/ru/st/rustc-literal-escaper` |
| `memchr` | `https://index.crates.io/me/mc/memchr` |
| `unicode-properties` | `https://index.crates.io/un/ic/unicode-properties` |
| `unicode-ident` | `https://index.crates.io/un/ic/unicode-ident` |

### Exact-version metadata URLs

| crate | exact-version metadata URLs |
|---|---|
| `ra-ap-rustc_lexer` | `https://crates.io/api/v1/crates/ra-ap-rustc_lexer/0.186.0`, `https://crates.io/api/v1/crates/ra-ap-rustc_lexer/0.192.0` |
| `ra-ap-rustc_parse_format` | `https://crates.io/api/v1/crates/ra-ap-rustc_parse_format/0.186.0`, `https://crates.io/api/v1/crates/ra-ap-rustc_parse_format/0.192.0` |
| `ra-ap-rustc_type_ir` | `https://crates.io/api/v1/crates/ra-ap-rustc_type_ir/0.186.0`, `https://crates.io/api/v1/crates/ra-ap-rustc_type_ir/0.192.0` |
| `ra-ap-rustc_next_trait_solver` | `https://crates.io/api/v1/crates/ra-ap-rustc_next_trait_solver/0.186.0`, `https://crates.io/api/v1/crates/ra-ap-rustc_next_trait_solver/0.192.0` |
| `ra-ap-rustc_abi` | `https://crates.io/api/v1/crates/ra-ap-rustc_abi/0.186.0`, `https://crates.io/api/v1/crates/ra-ap-rustc_abi/0.192.0` |
| `ra-ap-rustc_pattern_analysis` | `https://crates.io/api/v1/crates/ra-ap-rustc_pattern_analysis/0.186.0`, `https://crates.io/api/v1/crates/ra-ap-rustc_pattern_analysis/0.192.0` |
| `ra-ap-rustc_index` | `https://crates.io/api/v1/crates/ra-ap-rustc_index/0.186.0`, `https://crates.io/api/v1/crates/ra-ap-rustc_index/0.192.0` |
| `ra-ap-rustc_ast_ir` | `https://crates.io/api/v1/crates/ra-ap-rustc_ast_ir/0.186.0`, `https://crates.io/api/v1/crates/ra-ap-rustc_ast_ir/0.192.0` |
| `ra-ap-rustc_hashes` | `https://crates.io/api/v1/crates/ra-ap-rustc_hashes/0.186.0`, `https://crates.io/api/v1/crates/ra-ap-rustc_hashes/0.192.0` |
| `ra-ap-rustc_type_ir_macros` | `https://crates.io/api/v1/crates/ra-ap-rustc_type_ir_macros/0.186.0`, `https://crates.io/api/v1/crates/ra-ap-rustc_type_ir_macros/0.192.0` |
| `ra-ap-rustc_index_macros` | `https://crates.io/api/v1/crates/ra-ap-rustc_index_macros/0.186.0`, `https://crates.io/api/v1/crates/ra-ap-rustc_index_macros/0.192.0` |

`ra-ap-rustc_unicode` is not one of the eleven candidate crates. [Claude Shannon]

Contingent `ra-ap-rustc_unicode` exact-version metadata reads: `ra-ap-rustc_unicode` is not a candidate crate; read only if a candidate resolution includes it, and only after its exact URLs are listed in a newly discovered batch with a new owner yes. The contingent scope is `https://crates.io/api/v1/crates/ra-ap-rustc_unicode/0.186.0` and `https://crates.io/api/v1/crates/ra-ap-rustc_unicode/0.192.0`, listed as contingent scope, not as candidate-version reads approved now. [Claude Shannon]

For `rustc-literal-escaper`: `https://crates.io/api/v1/crates/rustc-literal-escaper/0.0.8`. [Claude Shannon]

For each closure crate resolved by the reads above (`memchr`, `unicode-properties`, `unicode-ident`, `ra-ap-rustc_unicode` if present, and each newly discovered transitive dependency): `https://crates.io/api/v1/crates/<name>/<resolved-version>`, with the resolved version named in the batch listing before the read, per read kind 3 above. [Tony Hoare]

The nine S7 kernel sparse index URLs are also named individually in the frozen plan fetch list for S5 task 18: `https://index.crates.io/ra/-a/ra-ap-rustc_type_ir`, `https://index.crates.io/ra/-a/ra-ap-rustc_next_trait_solver`, `https://index.crates.io/ra/-a/ra-ap-rustc_abi`, `https://index.crates.io/ra/-a/ra-ap-rustc_pattern_analysis`, `https://index.crates.io/ra/-a/ra-ap-rustc_index`, `https://index.crates.io/ra/-a/ra-ap-rustc_ast_ir`, `https://index.crates.io/ra/-a/ra-ap-rustc_hashes`, `https://index.crates.io/ra/-a/ra-ap-rustc_type_ir_macros`, `https://index.crates.io/ra/-a/ra-ap-rustc_index_macros`. [Tony Hoare]

### Effect of a refusal or a failed lookup

A refused read, a failed lookup, or an unresolved required field leaves S5 task 18 `not run`, removes no candidate, and stops selection. A confirmed `index: missing` for `ra-ap-rustc_lexer`, `ra-ap-rustc_parse_format`, or any of the nine S7 kernel crates at a candidate version removes that candidate in `Removed candidates`, with the unavailable crate, the evidence, and `S5 task 2` (D33). If every candidate is removed, S5 stops with `no candidate left: owner decision needed`. [Tony Hoare]

Owner authorization: pending. No metadata network read and no crate fetch has been approved or performed for S5 as of 2026-12-24. [Herbert Simon]
