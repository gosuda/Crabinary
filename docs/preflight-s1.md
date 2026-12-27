# S1 preflight

Grounding date: 2026-12-23. [Richard Feynman]
Plan: `local://crabinary-integrated-toolchain-plan.md`. [Tony Hoare]
Advisory lookup date: 2026-12-23. Advisory database: local copy of `https://github.com/RustSec/advisory-db` at `6fe4086` (2026-12-20). [Herbert Simon]

## Licence allow-list

Quoted from the Constraints row `Licences` of the approved plan:

> The licence allow-list is this fixed list of SPDX ids: `Apache-2.0`, `Apache-2.0 WITH LLVM-exception`, `MIT`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Zlib`, `Unicode-3.0`, `Unicode-DFS-2016`, `CC0-1.0`, `Unlicense`. A licence expression passes when one alternative of each `OR` and every part of each `AND` is in the list. A legacy licence string that separates ids with `/` reads as an `OR` of those ids. Any other id is a finding. A GPL licence is a finding.

## Metadata-only published graph (task 27)

Resolved with the local sparse registry index and the workspace lock constraints, with pinned versions =0.139.0 for every `cranelift-*` package, `regalloc2` 0.15.4, `gimli` 0.33.0, `object` 0.40.0 and `wasmtime-internal-core` 52.0.0. The source of every row is `registry+https://github.com/rust-lang/crates.io-index`. The checksum is the published registry checksum. Enabled features are the workspace union over normal and build edges for the x86-64 Linux target; dev-dependencies of transitive packages are excluded. The closure holds 128 external packages: 16 archives are absent from the local cache and 112 are present.

The published closure of `cranelift-codegen` 0.139.0 holds 14 `cranelift-*` packages, not 13: `cranelift-assembler-x64-meta` is a required closure member of `cranelift-assembler-x64` 0.139.0 and `cranelift-codegen-meta` 0.139.0. All 14 resolved `cranelift-*` packages are version 0.139.0 (mismatches: 0). The plan table names the other 13 explicitly and keeps the version decision; this record reports the actual closure.

### Direct crates

| crate | version | licence | selected features | cache | advisory result | checksum | requirement |
|---|---|---|---|---|---|---|---|
| `cranelift-codegen` | 0.139.0 | Apache-2.0 WITH LLVM-exception | `std, unwind, x86` | missing | not affected (RUSTSEC-2021-0067) | `6d93a0bd3f40eb6f745ca5ce7883811192af0c10e1f99216507c7eee29645e88` | D1 generator, direct |
| `cranelift-frontend` | 0.139.0 | Apache-2.0 WITH LLVM-exception | `std` | missing | no advisory | `302c86596f9a017387532b07952570576dcb303742a9cb69a511fad53a8fb83c` | D1 generator, direct |
| `cranelift-module` | 0.139.0 | Apache-2.0 WITH LLVM-exception | `std` | missing | no advisory | `24d1b19692bd84129a2460636f330793a2e157050cec08cd66285ea32884fb52` | D1 generator, direct |
| `cranelift-object` | 0.139.0 | Apache-2.0 WITH LLVM-exception | `unwind` | missing | no advisory | `a2c0cbf86b524e4f044de92a53ab6d4e0a1b1878b36f5d9aba5d2cfb9adf588e` | D1 generator, direct |
| `gimli` | 0.33.0 | MIT OR Apache-2.0 | `write` | present | no advisory | `0bf7f043f89559805f8c7cacc432749b2fa0d0a0a9ee46ce47164ed5ba7f126c` | D23 record write support |
| `object` | 0.40.0 | Apache-2.0 OR MIT | `read_core, elf, write, std` | present | no advisory | `dd229a0361b9d0d4396176e02d65897f487eebeab7caa6d443855ee152ca0b9c` | object file writing and reading |
| `target-lexicon` | 0.13.6 | Apache-2.0 WITH LLVM-exception | `default` | present | no advisory | `8c447be3a2abfa84b2d91680c56600bd6b2873866de27b36ec911be705e291da` | target description |
| `libc` | 0.2.192 | MIT OR Apache-2.0 | `default` | present | no advisory | `8cccbe505377e09edd634cc071be482879f2a2c6e8503a71693da34dba924308` | D44 loader |
| `serde` | 1.0.230 | MIT OR Apache-2.0 | `derive` | present | no advisory | `8437a8b4601ee770ce0c773480d21c760ee62f8fd64acfa662c4ab70a984f7a9` | D53 messages, S0 admitted |
| `sonic-rs` | 0.5.12 | Apache-2.0 | `default` | present | no advisory | `79a57e1ba7bd7c1b0f0901130b9a331669153e3fb16e4124a5cb2da7a36ad74d` | D53 messages, S0 admitted |
| `sha2` | 0.11.3 | MIT OR Apache-2.0 | `no default` | present | not affected (RUSTSEC-2021-0100) | `820083d430c52864bf834423fc988cbcf61685d6f9d22a765a64e3f6cfe3521c` | D43 digest, S0 admitted |
| `toml` | 1.2.3+spec-1.1.0 | MIT OR Apache-2.0 | `std, parse, serde` | present | no advisory | `26b1f26e9485c1fa43ee89fe76e9f3fb9e2e52bb227f8594b4d687496b83d073` | D53 config, S0 admitted |
| `proptest` | 1.12.0 | MIT OR Apache-2.0 | `default` | present | no advisory | `b8530004ccb15eae51c7e40009fbe317f341f804db54dc033eec1c50be28cfa0` | D57 property tests, dev, S0 admitted |

### Missing archives for owner authorization (task 2)

16 exact archives are absent from `$HOME/.cargo/registry/cache/index.crates.io-1949cf8c6b5b557f/`:

| crate | version | licence | advisory result | published checksum |
|---|---|---|---|---|
| `cranelift-assembler-x64` | 0.139.0 | Apache-2.0 WITH LLVM-exception | no advisory | `97657ff4e6e5431e1de91fcf6ba204e3671f56dd7119b09430ba80fc1a3fc47d` |
| `cranelift-assembler-x64-meta` | 0.139.0 | Apache-2.0 WITH LLVM-exception | no advisory | `30f4fee340117aebbc085d16281088681a1687730adc9469d0fd76184d7ef154` |
| `cranelift-bforest` | 0.139.0 | Apache-2.0 WITH LLVM-exception | no advisory | `0b8c4a2274eaee240b15347b39851b0618a418f30b88b16e587395510c8600ca` |
| `cranelift-bitset` | 0.139.0 | Apache-2.0 WITH LLVM-exception | no advisory | `43f40bc47fc3bdb4baf300e84af1d5f43716a5a22700ddd8e25898fde1fca001` |
| `cranelift-codegen` | 0.139.0 | Apache-2.0 WITH LLVM-exception | not affected (RUSTSEC-2021-0067) | `6d93a0bd3f40eb6f745ca5ce7883811192af0c10e1f99216507c7eee29645e88` |
| `cranelift-codegen-meta` | 0.139.0 | Apache-2.0 WITH LLVM-exception | no advisory | `5001ec4f5ddb88a41f5da5d777bcb6328636da2a91d492d4d85cdde1c893f14e` |
| `cranelift-codegen-shared` | 0.139.0 | Apache-2.0 WITH LLVM-exception | no advisory | `8d12b9d741ea6676418b1924e2d9bbe6a4e8f49cb3d37a54ca7fe9bebda5aa94` |
| `cranelift-control` | 0.139.0 | Apache-2.0 WITH LLVM-exception | no advisory | `522cbf604650d90ec75c2504213640e7434a27ec4d399cd534392377563794a5` |
| `cranelift-entity` | 0.139.0 | Apache-2.0 WITH LLVM-exception | no advisory | `154749b168a7ee52b33cf0a07993ca362f9a864c4beb97f15e0c52842bac176e` |
| `cranelift-frontend` | 0.139.0 | Apache-2.0 WITH LLVM-exception | no advisory | `302c86596f9a017387532b07952570576dcb303742a9cb69a511fad53a8fb83c` |
| `cranelift-isle` | 0.139.0 | Apache-2.0 WITH LLVM-exception | no advisory | `c5e33458103c6ba2dd35ef2532438182a25000ab4651f7ef6fdec1415d3a69e3` |
| `cranelift-module` | 0.139.0 | Apache-2.0 WITH LLVM-exception | no advisory | `24d1b19692bd84129a2460636f330793a2e157050cec08cd66285ea32884fb52` |
| `cranelift-object` | 0.139.0 | Apache-2.0 WITH LLVM-exception | no advisory | `a2c0cbf86b524e4f044de92a53ab6d4e0a1b1878b36f5d9aba5d2cfb9adf588e` |
| `cranelift-srcgen` | 0.139.0 | Apache-2.0 WITH LLVM-exception | no advisory | `41923edf9430d8aa609e4d751a06cc1892bf6b55bf49a746cef33b2618ad3faa` |
| `regalloc2` | 0.15.4 | Apache-2.0 WITH LLVM-exception | no advisory | `f96f9aafc8017a29aac9910047746450f7379d9e9bb9c7dae1cf6ff925aac4e0` |
| `wasmtime-internal-core` | 52.0.0 | Apache-2.0 WITH LLVM-exception | no advisory | `4eb4c69d7ac7005043cb32a34e46c722a95b1fd46d638e22d114af725e2318a1` |

The fetch request is the transitive closure of the 128 packages in the published graph: these 16 missing archives and the 112 cached archives needed by the closure. The earlier plan note that `object` 0.40.0, `rustc-hash` 2.1.5 and `smallvec` 1.16.7 are absent from or present in the cache was checked against the cache on 2026-12-23: `object` 0.40.0, `rustc-hash` 2.1.5 and `smallvec` 1.16.7 are present.

Owner authorization: yes, dated 2026-12-23, from the owner reply "yes, fetch" for the complete 128-package graph above and all 16 listed missing archives. [Tony Hoare, Herbert Simon]

## Fetch record (task 4)

All 16 authorized archives were fetched from `https://static.crates.io/crates/<crate>/<crate>-<version>.crate` on 2026-12-23 after the owner's dated yes. Each received archive was verified against the approved checksum before use. The 112 cached archives were verified against their approved checksums. The resolved external graph contains exactly the 128 packages below; `Cargo.lock` and the vendored manifests agree on every name, version, source and checksum.

| crate | version | verified SHA-256 |
|---|---|---|
| `cranelift-assembler-x64` | 0.139.0 | `97657ff4e6e5431e1de91fcf6ba204e3671f56dd7119b09430ba80fc1a3fc47d` |
| `cranelift-assembler-x64-meta` | 0.139.0 | `30f4fee340117aebbc085d16281088681a1687730adc9469d0fd76184d7ef154` |
| `cranelift-bforest` | 0.139.0 | `0b8c4a2274eaee240b15347b39851b0618a418f30b88b16e587395510c8600ca` |
| `cranelift-bitset` | 0.139.0 | `43f40bc47fc3bdb4baf300e84af1d5f43716a5a22700ddd8e25898fde1fca001` |
| `cranelift-codegen` | 0.139.0 | `6d93a0bd3f40eb6f745ca5ce7883811192af0c10e1f99216507c7eee29645e88` |
| `cranelift-codegen-meta` | 0.139.0 | `5001ec4f5ddb88a41f5da5d777bcb6328636da2a91d492d4d85cdde1c893f14e` |
| `cranelift-codegen-shared` | 0.139.0 | `8d12b9d741ea6676418b1924e2d9bbe6a4e8f49cb3d37a54ca7fe9bebda5aa94` |
| `cranelift-control` | 0.139.0 | `522cbf604650d90ec75c2504213640e7434a27ec4d399cd534392377563794a5` |
| `cranelift-entity` | 0.139.0 | `154749b168a7ee52b33cf0a07993ca362f9a864c4beb97f15e0c52842bac176e` |
| `cranelift-frontend` | 0.139.0 | `302c86596f9a017387532b07952570576dcb303742a9cb69a511fad53a8fb83c` |
| `cranelift-isle` | 0.139.0 | `c5e33458103c6ba2dd35ef2532438182a25000ab4651f7ef6fdec1415d3a69e3` |
| `cranelift-module` | 0.139.0 | `24d1b19692bd84129a2460636f330793a2e157050cec08cd66285ea32884fb52` |
| `cranelift-object` | 0.139.0 | `a2c0cbf86b524e4f044de92a53ab6d4e0a1b1878b36f5d9aba5d2cfb9adf588e` |
| `cranelift-srcgen` | 0.139.0 | `41923edf9430d8aa609e4d751a06cc1892bf6b55bf49a746cef33b2618ad3faa` |
| `regalloc2` | 0.15.4 | `f96f9aafc8017a29aac9910047746450f7379d9e9bb9c7dae1cf6ff925aac4e0` |
| `wasmtime-internal-core` | 52.0.0 | `4eb4c69d7ac7005043cb32a34e46c722a95b1fd46d638e22d114af725e2318a1` |

The downloaded `wasmtime-internal-core` 52.0.0 manifest declares `Apache-2.0 WITH LLVM-exception`, equal to the registry-declared licence. All D1 feature names (`std`, `unwind`, `x86`) are present in the 0.139.0 Cranelift manifests.

## Workspace resolution

The 128 rows below are the resolved external workspace dependency inventory after task 4. Every version, licence and checksum was verified against `Cargo.lock` and the staged `vendor/` manifests; the feature column is the task 27 selected-feature record.

| crate | version | licence | enabled features | cache | advisory result | checksum |
|---|---|---|---|---|---|---|
| `ahash` | 0.8.17 | MIT OR Apache-2.0 | default,runtime-rng,std | present | no advisory | `ee2b2e91eb5db869ce567ad25f44ac14e1e3d1017d9866214b4314c108909860` |
| `allocator-api2` | 0.2.22 | MIT OR Apache-2.0 | alloc | present | no advisory | `57b212daf2e827b1ccdd778b7eb48ba433e58cb0e4f27b43cd6b7a608425a014` |
| `anyhow` | 1.0.105 | MIT OR Apache-2.0 | std | present | not affected (RUSTSEC-2026-0190) | `2cb931c189b85683d69a5cfad41d4d418671e1ac413dd209f3f2fc31e3cfd902` |
| `arbitrary` | 1.5.0 | MIT OR Apache-2.0 | default | present | no advisory | `3bc62ac97cc33321f50863d514c3bc38a453947a8f9e781137e47c7401020aed` |
| `autocfg` | 1.5.2 | Apache-2.0 OR MIT | default | present | no advisory | `107d767ae7f210ff0fc54d5c3a5b82d419af40bac5d038cc0a8a85c1c9720d0c` |
| `bit-set` | 0.11.1 | Apache-2.0 OR MIT | default,std | present | no advisory | `56d87354e4229f54a44f7bf2435906a4656dba36026ab6eaca629a2c436a691c` |
| `bit-vec` | 0.10.2 | Apache-2.0 OR MIT | default,std | present | no advisory | `72503af1e72be411d74ca45cd6b309878fcb35354e252fc2a3a8bda3a97082a0` |
| `bitflags` | 2.13.2 | MIT OR Apache-2.0 | default,std | present | no advisory | `3ded4057c258ba199e2d26386d3af3780957ecaee6c4ef4041c6b4b8b97c0b06` |
| `block-buffer` | 0.12.3 | MIT OR Apache-2.0 | default | present | no advisory | `43e7eabd7bc4da18c621ff9b7b3c6709f373bc4894616cdc37a72d4cf98b5e88` |
| `borsh` | 1.9.0 | MIT OR Apache-2.0 | - | present | no advisory | `8a1f4a482976d8fcdf7c3077aace5d52caadd1a736cd79dbceeb339a934c6706` |
| `borsh-derive` | 1.9.0 | Apache-2.0 | - | present | no advisory | `b1a69e8200f49ed7aa75b19107fae0a78aaf87356cb2383f959e4933a22f44c5` |
| `bumpalo` | 3.20.4 | MIT OR Apache-2.0 | default,allocator-api2 | present | not affected (RUSTSEC-2020-0006, RUSTSEC-2022-0078) | `87a0cf66fd1eb2fb7b822cb78370d82303750809bc6ba855f3f58e517d3238db` |
| `bytes` | 1.12.2 | MIT | default,std | present | not affected (RUSTSEC-2026-0007) | `776dfebd015e2d8732c684a2c71003674ccb49457b539b9e82151ba38e96dd7c` |
| `cfg-if` | 1.0.5 | MIT OR Apache-2.0 | default | present | no advisory | `4e7648175b45a9a48536d676f68d918270699102aa8dab5496df06904c914600` |
| `cfg_aliases` | 0.2.2 | MIT | - | present | no advisory | `f079e83a288787bcd14a6aea84cee5c87a67c5a3e660c30f557a3d24761b3527` |
| `chacha20` | 0.10.2 | MIT OR Apache-2.0 | rng | present | no advisory | `65c35e4b699c7e15ccbe7ee35c005e4fc0a278d22238a2857e6ce2dadeda1b06` |
| `core_detect` | 1.0.0 | MIT/Apache-2.0 | default | present | no advisory | `7f8f80099a98041a3d1622845c271458a2d73e688351bf3cb999266764b81d48` |
| `cpufeatures` | 0.3.2 | MIT OR Apache-2.0 | default | present | no advisory | `792875f53bfca91efff5671af88fdc4e2522c9f2252002f23045316c3aaaba4f` |
| `cranelift-assembler-x64` | 0.139.0 | Apache-2.0 WITH LLVM-exception | default | missing | no advisory | `97657ff4e6e5431e1de91fcf6ba204e3671f56dd7119b09430ba80fc1a3fc47d` |
| `cranelift-assembler-x64-meta` | 0.139.0 | Apache-2.0 WITH LLVM-exception | default | missing | no advisory | `30f4fee340117aebbc085d16281088681a1687730adc9469d0fd76184d7ef154` |
| `cranelift-bforest` | 0.139.0 | Apache-2.0 WITH LLVM-exception | default | missing | no advisory | `0b8c4a2274eaee240b15347b39851b0618a418f30b88b16e587395510c8600ca` |
| `cranelift-bitset` | 0.139.0 | Apache-2.0 WITH LLVM-exception | default | missing | no advisory | `43f40bc47fc3bdb4baf300e84af1d5f43716a5a22700ddd8e25898fde1fca001` |
| `cranelift-codegen` | 0.139.0 | Apache-2.0 WITH LLVM-exception | std,unwind,x86 | missing | not affected (RUSTSEC-2021-0067) | `6d93a0bd3f40eb6f745ca5ce7883811192af0c10e1f99216507c7eee29645e88` |
| `cranelift-codegen-meta` | 0.139.0 | Apache-2.0 WITH LLVM-exception | default | missing | no advisory | `5001ec4f5ddb88a41f5da5d777bcb6328636da2a91d492d4d85cdde1c893f14e` |
| `cranelift-codegen-shared` | 0.139.0 | Apache-2.0 WITH LLVM-exception | default | missing | no advisory | `8d12b9d741ea6676418b1924e2d9bbe6a4e8f49cb3d37a54ca7fe9bebda5aa94` |
| `cranelift-control` | 0.139.0 | Apache-2.0 WITH LLVM-exception | fuzz | missing | no advisory | `522cbf604650d90ec75c2504213640e7434a27ec4d399cd534392377563794a5` |
| `cranelift-entity` | 0.139.0 | Apache-2.0 WITH LLVM-exception | default | missing | no advisory | `154749b168a7ee52b33cf0a07993ca362f9a864c4beb97f15e0c52842bac176e` |
| `cranelift-frontend` | 0.139.0 | Apache-2.0 WITH LLVM-exception | std | missing | no advisory | `302c86596f9a017387532b07952570576dcb303742a9cb69a511fad53a8fb83c` |
| `cranelift-isle` | 0.139.0 | Apache-2.0 WITH LLVM-exception | default | missing | no advisory | `c5e33458103c6ba2dd35ef2532438182a25000ab4651f7ef6fdec1415d3a69e3` |
| `cranelift-module` | 0.139.0 | Apache-2.0 WITH LLVM-exception | default,std | missing | no advisory | `24d1b19692bd84129a2460636f330793a2e157050cec08cd66285ea32884fb52` |
| `cranelift-object` | 0.139.0 | Apache-2.0 WITH LLVM-exception | unwind | missing | no advisory | `a2c0cbf86b524e4f044de92a53ab6d4e0a1b1878b36f5d9aba5d2cfb9adf588e` |
| `cranelift-srcgen` | 0.139.0 | Apache-2.0 WITH LLVM-exception | default | missing | no advisory | `41923edf9430d8aa609e4d751a06cc1892bf6b55bf49a746cef33b2618ad3faa` |
| `crc32fast` | 1.5.6 | MIT OR Apache-2.0 | std | present | no advisory | `fd9ae8fcb3ea71b0b26338b4ffb13006bb175de8fd07921089a906ce7e5e6945` |
| `crypto-common` | 0.2.2 | MIT OR Apache-2.0 | default | present | no advisory | `ce6e4c961d6cd6c9a86db418387425e8bdeaf05b3c8bc1411e6dca4c252f1453` |
| `digest` | 0.11.3 | MIT OR Apache-2.0 | default,block-api | present | no advisory | `f1dd6dbb5841937940781866fa1281a1ff7bd3bf827091440879f9994983d5c2` |
| `equivalent` | 1.0.3 | Apache-2.0 OR MIT | - | present | no advisory | `00d174d5400e5e8fd687ad1049e2f578285fa914201b1af7e8b112a4546bd826` |
| `errno` | 0.3.15 | MIT OR Apache-2.0 | - | present | no advisory | `e35d6e78f4cebb90e51d543db8fe41528851d6deeef6ef21ebd4bfdc1e784776` |
| `fastrand` | 2.5.0 | Apache-2.0 OR MIT | default,alloc,std | present | no advisory | `da7c62ceae207dd37ea5b845da6a0696c799f85e97da1ab5b7910be3c1c80223` |
| `faststr` | 0.2.34 | MIT OR Apache-2.0 | default,serde,std | present | no advisory | `1ca7d44d22004409a61c393afb3369c8f7bb74abcae49fe249ee01dcc3002113` |
| `fnv` | 1.0.7 | Apache-2.0 / MIT | default,std | present | no advisory | `3f9eec918d3f24069decb9af1554cad7c880e2da24a9afd88aca000531ab82c1` |
| `foldhash` | 0.2.0 | Zlib | - | present | no advisory | `77ce24cb58228fbb8aa041425bb1050850ac19177686ea6e0f41a70416f56fdb` |
| `futures-core` | 0.3.34 | MIT OR Apache-2.0 | - | present | no advisory | `92d699e522242e69e3003b94ecc1f960f3a5e015aa7c5d7486e65ad01dd94f5e` |
| `futures-task` | 0.3.34 | MIT OR Apache-2.0 | - | present | not affected (RUSTSEC-2020-0060, RUSTSEC-2020-0061) | `cd417de3d1d015fc3bfd2b1ea46dfc7bab72ef86f1cc7cc9c78e728b34a6d1fd` |
| `futures-util` | 0.3.34 | MIT OR Apache-2.0 | - | present | not affected (RUSTSEC-2020-0059, RUSTSEC-2020-0062) | `0d50a92467f8ba5dd6e3ee5d4bd04d73ab2e4e1c44474a0674821dfce14b79bc` |
| `getrandom` | 0.4.4 | MIT OR Apache-2.0 | default,std,sys_rng | present | no advisory | `5f75376cdd048a779756122d303fbc591883b726d51683b0d6f681990d188f3f` |
| `gimli` | 0.33.0 | MIT OR Apache-2.0 | read,read-core,std,write | present | no advisory | `0bf7f043f89559805f8c7cacc432749b2fa0d0a0a9ee46ce47164ed5ba7f126c` |
| `hashbrown` | 0.16.1 | MIT OR Apache-2.0 | - | present | not affected (RUSTSEC-2024-0402) | `841d1cc9bed7f9236f321df977030373f4a4163ae1a7dbfe1a51a2c1a51d9100` |
| `hashbrown` | 0.17.2 | MIT OR Apache-2.0 | default-hasher | present | not affected (RUSTSEC-2024-0402) | `735eaa21a6a5ffb2e84362faaeb90c05ba8e19797ca30428478cb6ea3a4921bc` |
| `heck` | 0.5.0 | MIT OR Apache-2.0 | default | present | no advisory | `2304e00983f87ffb38b55b444b5e3b60a884b5d30c0fca7d82fe33449bbe55ea` |
| `hybrid-array` | 0.4.16 | MIT OR Apache-2.0 | default | present | no advisory | `bddab54b28b8a2c2c8b5c976a5a325b3f166910cf5b0f64f0a415e9317072a89` |
| `indexmap` | 2.15.0 | Apache-2.0 OR MIT | std | present | no advisory | `79f7d9f3c5adb32b20c91a75e49ba642d67cf8a0c3df7432e685f2bfefa14b78` |
| `itoa` | 1.0.19 | MIT OR Apache-2.0 | default | present | no advisory | `3bd1574e617a9a6c1f8f8181bd7e841e1f20e4277607ef28945765188d6284d4` |
| `js-sys` | 0.3.107 | MIT OR Apache-2.0 | - | present | no advisory | `8dc09d2154098bbf4ef54eab6b117a3c24cbbffe94046b16ee6d6d4510584d3a` |
| `libc` | 0.2.192 | MIT OR Apache-2.0 | default,std | present | no advisory | `8cccbe505377e09edd634cc071be482879f2a2c6e8503a71693da34dba924308` |
| `libm` | 0.2.16 | MIT | default,arch | present | no advisory | `b6d2cec3eae94f9f509c767b45932f1ada8350c4bdb85af2fcab4a3c14807981` |
| `linux-raw-sys` | 0.12.1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | auxvec,elf,errno,general,ioctl,no_std | present | no advisory | `32a66949e030da00e8c7d4434b251670a91556f4144941d37452769c25d58a53` |
| `log` | 0.4.35 | MIT OR Apache-2.0 | - | present | no advisory | `5d15f86d12da44cd8d4ec3c73984537eb7f4cadcb9776a575a0a8a05ca11005c` |
| `memchr` | 2.8.4 | Unlicense OR MIT | alloc,std | present | no advisory | `4566d79b1fa17cb1520b5ec00f8d8865b2121b8e2e27a6ebbac504f45d86eb36` |
| `munge` | 0.4.7 | MIT | - | present | no advisory | `5e17401f259eba956ca16491461b6e8f72913a0a114e39736ce404410f915a0c` |
| `munge_macro` | 0.4.7 | MIT | - | present | no advisory | `4568f25ccbd45ab5d5603dc34318c1ec56b117531781260002151b8530a9f931` |
| `num-traits` | 0.2.19 | MIT OR Apache-2.0 | std | present | no advisory | `071dfc062690e90b734c0b2273ce72ad0ffa95f0c74596bc250dcfd960262841` |
| `object` | 0.40.0 | Apache-2.0 OR MIT | coff,elf,macho,pe,read_core,std,write,write_core,write_std,xcoff | present | no advisory | `dd229a0361b9d0d4396176e02d65897f487eebeab7caa6d443855ee152ca0b9c` |
| `once_cell` | 1.21.4 | MIT OR Apache-2.0 | alloc,race,std | present | not affected (RUSTSEC-2019-0017) | `9f7c3e4beb33f85d45ae3e3a1792185706c8e16d043238c593331cc7cd313b50` |
| `pin-project-lite` | 0.2.19 | Apache-2.0 OR MIT | - | present | no advisory | `f120c8d5021b34abd2f2ffd7ee96687cbcd6c54a3e68d86b6169f4a5cd480ffe` |
| `proc-macro-crate` | 3.5.0 | MIT OR Apache-2.0 | - | present | no advisory | `e67ba7e9b2b56446f1d419b1d807906278ffa1a658a8a5d8a39dcb1f5a78614f` |
| `proc-macro2` | 1.0.107 | MIT OR Apache-2.0 | default,proc-macro | present | no advisory | `985e7ec9bb745e6ce6535b544d84d6cd6f7ad8bd711c398938ae983b91a766d9` |
| `proptest` | 1.12.0 | MIT OR Apache-2.0 | default,bit-set,fork,std,timeout | present | no advisory | `b8530004ccb15eae51c7e40009fbe317f341f804db54dc033eec1c50be28cfa0` |
| `ptr_meta` | 0.3.2 | MIT | - | present | no advisory | `743da816b98c921cdbe8628ef7381b76f25ecf4da599fc80aca90eae7ef70cc0` |
| `ptr_meta_derive` | 0.3.2 | MIT | - | present | no advisory | `1c8d9ca532f185d5d4db7a7c9d51420b452168ea1c2b913953281bd6fe1fcbd0` |
| `quick-error` | 1.2.3 | MIT/Apache-2.0 | default | present | no advisory | `a1d01941d82fa2ab50be1e79e6714289dd7cde78eba4c074bc5a4374f650dfe0` |
| `quote` | 1.0.47 | MIT OR Apache-2.0 | default,proc-macro | present | no advisory | `1fbf4db142a473a8d80c26bbf18454ed458bf8d26c8219c331daecfdbd079001` |
| `r-efi` | 7.2.0 | MIT OR Apache-2.0 OR LGPL-2.1-or-later | - | present | no advisory | `985ede7b27e96936c369ba18787c9178af0ef38d130792fc88e936242a7071c4` |
| `rancor` | 0.1.3 | MIT | - | present | no advisory | `9b534442d0fcdb55d66f373d9cac6d33b6293a2335bc2136dbd06ce0e87d2572` |
| `rand` | 0.10.5 | MIT OR Apache-2.0 | alloc,std,sys_rng | present | no advisory | `c3c39e495a89562f371647a166266ac5e2e5e1734a9961edbf41222eab2697d7` |
| `rand_core` | 0.10.1 | MIT OR Apache-2.0 | default | present | no advisory | `63b8176103e19a2643978565ca18b50549f6101881c443590420e4dc998a3c69` |
| `rand_xorshift` | 0.5.0 | MIT OR Apache-2.0 | default | present | no advisory | `60aa6af80be32871323012e02e6e65f8a7cc7890931ae421d217ad8fe0df2ccf` |
| `ref-cast` | 1.0.27 | MIT OR Apache-2.0 | default | present | no advisory | `7e440fb4e4b4147295338efb76001ab9e4efc0e5839df2c47fc5ac2381d365c3` |
| `ref-cast-impl` | 1.0.27 | MIT OR Apache-2.0 | default | present | no advisory | `92ecd8964f8453721699a1ed72037b0db49ce2f5a5138486ee89bed6f67cdf3a` |
| `regalloc2` | 0.15.4 | Apache-2.0 WITH LLVM-exception | default,checker,std | missing | no advisory | `f96f9aafc8017a29aac9910047746450f7379d9e9bb9c7dae1cf6ff925aac4e0` |
| `regex-syntax` | 0.8.12 | MIT OR Apache-2.0 | default,std,unicode,unicode-age,unicode-bool,unicode-case,unicode-gencat,unicode-perl,unicode-script,unicode-segment | present | no advisory | `d902046e6a28a1e4c3cab97258a0ce11e994903f01c2d97a9447a0b3df85f4f6` |
| `rend` | 0.5.4 | MIT | - | present | no advisory | `663ba70707f96e871406fe10d68128412e619b06d1d47cb91c3a4c6501176240` |
| `rkyv` | 0.8.18 | MIT | - | present | not affected (RUSTSEC-2021-0054, RUSTSEC-2026-0001, RUSTSEC-2026-0122, RUSTSEC-2026-0233, RUSTSEC-2026-0234, RUSTSEC-2026-0235) | `d9776093b7ca170454ab1406954f7b7d97a57c51dc6c0642957fb2ef25c2d399` |
| `rkyv_derive` | 0.8.18 | MIT | - | present | no advisory | `1c25ef604ac7dd839d44d64648952ea23c97866f124ff671b0ed2cf3ad9bb06e` |
| `rustc-hash` | 2.1.5 | Apache-2.0 OR MIT | std | present | no advisory | `2af34bff64b5830c0d8e220b4e63492bc310b6abc7a97cd7dd4e28899b98ffbf` |
| `rustix` | 1.1.6 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | default,alloc,fs,std | present | no advisory | `e5e76742e5294153d4dde1207dbec5bdd81eef6fabdc0d2118babadabfd858aa` |
| `rustversion` | 1.0.23 | MIT OR Apache-2.0 | - | present | no advisory | `cf54715a573b99ac80df0bc206da022bcd442c974952c7b9720069370852e21f` |
| `rusty-fork` | 0.3.1 | MIT/Apache-2.0 | timeout | present | no advisory | `cc6bf79ff24e648f6da1f8d1f011e9cac26491b619e6b9280f2b47f1774e6ee2` |
| `serde` | 1.0.230 | MIT OR Apache-2.0 | default,alloc,derive,rc,std | present | no advisory | `8437a8b4601ee770ce0c773480d21c760ee62f8fd64acfa662c4ab70a984f7a9` |
| `serde_core` | 1.0.230 | MIT OR Apache-2.0 | alloc,rc,result,std | present | no advisory | `10d1b8f4d9b0d838d1d99669695e4f1624eee663c864b8082bf19e9ee97d9d28` |
| `serde_derive` | 1.0.230 | MIT OR Apache-2.0 | default | present | no advisory | `b0ae7ca74a3d1f19b1f0505dd53c9be96d8f4b54175516764124da7422cfb85e` |
| `serde_spanned` | 1.1.3 | MIT OR Apache-2.0 | alloc,serde,std | present | no advisory | `9c187e0a369471c550af028cba56d4f4fa2a489ad28151ae95a4d340a2a8b782` |
| `sha2` | 0.11.3 | MIT OR Apache-2.0 | - | present | not affected (RUSTSEC-2021-0100) | `820083d430c52864bf834423fc988cbcf61685d6f9d22a765a64e3f6cfe3521c` |
| `simdutf8` | 0.1.5 | MIT OR Apache-2.0 | default,aarch64_neon,std | present | no advisory | `e3a9fe34e3e7a50316060351f37187a3f546bce95496156754b601a5fa71b76e` |
| `slab` | 0.4.12 | MIT | - | present | not affected (RUSTSEC-2025-0047) | `0c790de23124f9ab44544d7ac05d60440adc586479ce501c1d6d7da3cd8c9cf5` |
| `smallvec` | 1.16.7 | MIT OR Apache-2.0 | default,union | present | not affected (RUSTSEC-2018-0003, RUSTSEC-2018-0018, RUSTSEC-2019-0009, RUSTSEC-2019-0012, RUSTSEC-2021-0003) | `a45c9b37f353e2af7d6d19bee9af91fb0c46dec0cdf92fa014e882ee916cb56b` |
| `sonic-number` | 0.1.3 | Apache-2.0 | default | present | no advisory | `d7c350a05f295f922fc153a3af8b443c10db70904a9291a624ddb6058c6110d0` |
| `sonic-rs` | 0.5.12 | Apache-2.0 | default | present | no advisory | `79a57e1ba7bd7c1b0f0901130b9a331669153e3fb16e4124a5cb2da7a36ad74d` |
| `sonic-simd` | 0.1.4 | Apache-2.0 | default | present | no advisory | `f99e664ecd2d85a68c87e3c7a3cfe691f647ea9e835de984aba4d54a41f817d4` |
| `stable_deref_trait` | 1.2.1 | MIT OR Apache-2.0 | - | present | no advisory | `6ce2be8dc25455e1f91df71bfa12ad37d7af1092ae736f3a6cd0e37bc7810596` |
| `syn` | 2.0.119 | MIT OR Apache-2.0 | default,clone-impls,derive,full,parsing,printing,proc-macro | present | no advisory | `872831b642d1a07999a962a351ed35b955ea2cfc8f3862091e2a240a84f17297` |
| `syn` | 3.0.10 | MIT OR Apache-2.0 | default,clone-impls,derive,parsing,printing,proc-macro | present | no advisory | `4ae9ccbea3a7b0b09443036490c8f34a8b1b760fd345e5c0dae0aac718faea79` |
| `target-lexicon` | 0.13.6 | Apache-2.0 WITH LLVM-exception | default | present | no advisory | `8c447be3a2abfa84b2d91680c56600bd6b2873866de27b36ec911be705e291da` |
| `tempfile` | 3.27.0 | MIT OR Apache-2.0 | default | present | no advisory | `32497e9a4c7b38532efcdebeef879707aa9f794296a4f0244f6f69e9bc8574bd` |
| `thiserror` | 2.0.21 | MIT OR Apache-2.0 | default,std | present | no advisory | `09e52cb86a36cede5cb101bf8908837b3e4c6e5e59fe7fd85c23fb56200d189e` |
| `thiserror-impl` | 2.0.21 | MIT OR Apache-2.0 | default | present | no advisory | `fe5197923287db20a58125f0bc85c062f7f2c892de97b18c356f9efb14b28524` |
| `tinyvec` | 1.13.3 | Zlib OR Apache-2.0 OR MIT | - | present | no advisory | `fd3ca314f692efd6c868f8408f53fe444634a845f96c028b97d35f6a1f79f0ee` |
| `toml` | 1.2.3+spec-1.1.0 | MIT OR Apache-2.0 | parse,serde,std | present | no advisory | `26b1f26e9485c1fa43ee89fe76e9f3fb9e2e52bb227f8594b4d687496b83d073` |
| `toml_datetime` | 1.1.3+spec-1.1.0 | MIT OR Apache-2.0 | alloc,serde,std | present | no advisory | `173f25c883cd2176a2d8212155638c0a60d484a9d84546d270866f40f56b6e49` |
| `toml_edit` | 0.25.22+spec-1.1.0 | MIT OR Apache-2.0 | - | present | no advisory | `6b9e2f174230a9e221833335599d494f42b5888d57ba05bad4ea1eea52708a79` |
| `toml_parser` | 1.1.7+spec-1.1.0 | MIT OR Apache-2.0 | alloc,std | present | no advisory | `0bb28d6e049a9766c3bd91a8326e6179f5b132dec87906bb97018ef7a2f3431a` |
| `toml_writer` | 1.2.0+spec-1.1.0 | MIT OR Apache-2.0 | - | present | no advisory | `009dbb7700f11c55ef83aebbe4c0e9cf1f1ac0844bd8d6f00dc38f302026e13a` |
| `typenum` | 1.20.1 | MIT OR Apache-2.0 | default,const-generics | present | no advisory | `b6f5e870be6c3b371b77fe0ee0bafb859fa4964b4404c27de1d380043c4dda20` |
| `unarray` | 0.1.4 | MIT OR Apache-2.0 | default | present | no advisory | `eaea85b334db583fe3274d12b4cd1880032beab409c0d774be044d4480ab9a94` |
| `unicode-ident` | 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 | default | present | no advisory | `a2c754d6c33795a1c324727428e5a7dedb5b06195f9890bdbcba760d3e246563` |
| `uuid` | 1.29.3 | Apache-2.0 OR MIT | - | present | no advisory | `3c14b15dffa2f4bd712103e857140aa04a4f2ff6e955c77d7eb8e53ee02a3b64` |
| `version_check` | 0.9.5 | MIT/Apache-2.0 | default | present | no advisory | `0b928f33d975fc6ad9f86c8f283853ad26bdd5b10b7f1542aa2fa15e2289105a` |
| `wait-timeout` | 0.2.1 | MIT/Apache-2.0 | default | present | no advisory | `09ac3b126d3914f9849036f826e054cbabdc8519970b8998ddaf3b5bd3c65f11` |
| `wasm-bindgen` | 0.2.130 | MIT OR Apache-2.0 | - | present | no advisory | `a0181c14ddd6c7b8b0b0132a5f1ea2f32be0d893cd3ea97b6e3b28886b8a3d1c` |
| `wasm-bindgen-macro` | 0.2.130 | MIT OR Apache-2.0 | - | present | no advisory | `6e931a02a39abdbf66966fc35902b5ed58344750a70885bed4ebb3d8eaf28ed9` |
| `wasm-bindgen-macro-support` | 0.2.130 | MIT OR Apache-2.0 | - | present | no advisory | `2ca4b54280e455bd831e33a6b8e734baf432fe63fbc35c42ac14ce67a043a53a` |
| `wasm-bindgen-shared` | 0.2.130 | MIT OR Apache-2.0 | - | present | no advisory | `3b1f9c3798725016c6ee5f2f57869ec0831e8bbc0ab0310a86e787e97f41389e` |
| `wasmtime-internal-core` | 52.0.0 | Apache-2.0 WITH LLVM-exception | default | missing | no advisory | `4eb4c69d7ac7005043cb32a34e46c722a95b1fd46d638e22d114af725e2318a1` |
| `windows-link` | 0.2.1 | MIT OR Apache-2.0 | - | present | no advisory | `f0805222e57f7521d6a62e36fa9163bc891acd422f971defe97d64e70d0a4fe5` |
| `windows-sys` | 0.61.2 | MIT OR Apache-2.0 | - | present | no advisory | `ae137229bcbd6cdf0f7b80a31df61766145077ddf49416a728b02cb3921ff3fc` |
| `winnow` | 1.0.5 | MIT | - | present | no advisory | `8c3b93199df0ab874cdf0c6a94f0a0dc3423fe41f1cafb62b8bd7b1deb277aef` |
| `zerocopy` | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT | simd | present | not affected (RUSTSEC-2023-0074) | `cba8a86aee14fc8cc6c208af60854b3d4ab7185a9a369a12c648faa2716ff42a` |
| `zerocopy-derive` | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT | default | present | no advisory | `f89bca3b96ceb3cfcb4572790402f977442270d252b9a8504ebc258760c55f94` |
| `zmij` | 1.0.23 | MIT | default | present | no advisory | `29666d0abbfad1e3dc4dcf6144730dd3a3ab225bbbdac83319345b1b44ccfc1b` |

## Task 4 verification

The 128 rows of the Workspace resolution table above are the resolved external workspace dependencies. The package set check compared pinned `cargo metadata` (7 workspace members, 135 total packages, 128 external packages), root `Cargo.lock` and the union of the S0 and S1 Workspace resolution inventories: every external key matches name and version, with no missing or extra entry. The planted missing-member check removed `crates/reference_1_100` from a copy of the root manifest and `gate scan manifests` exited 1 with `reference_1_100 of S1 is not a member at S1`.

## Check-mode preflight (task 22)

On 2026-12-23 the fixture `crates/gate/corpus/fixtures/check_host/` (library with one build script and one procedural-macro crate, each with one `asm!` block inside an `unsafe` block) was checked with pinned `cargo check -v --offline --target-dir <fresh temporary directory>` and pinned `RUSTC`. The `Running` lines of pinned `rustc` record: `check_lib` (library unit) `--emit=dep-info,metadata`; `build_script_build` (build script unit) `--emit=dep-info,link`; `probe_macro` (procedural macro unit) `--emit=dep-info,link`. Library: metadata only. Build script and procedural macro: link. These values match the pinned Cargo behavior required by D22.

## Policy freshness (task 23)

On 2026-12-23 `scripts/preflight_policy run` exited 0 and printed `policy freshness: pass`, `stderr: agree`, `metadata: changed`, `build_directory: present`. The planted control exited 1 and printed `policy freshness: unsupported`, `stderr: agree`, `metadata: unchanged`, `build_directory: present`.

## Hard-link preflight (task 26)

On 2026-12-23 `scripts/preflight_policy links` exited 0 and printed `hard links: pass`. `scripts/preflight_policy links --planted` exited 1 and printed `hard links: fail`.

## Compiler wrapper preflight (task 16)

On 2026-12-24 a scratch copy of `crates/gate/cases/policy/` with a configured wrapper in a private `CARGO_HOME/config.toml` built with pinned `cargo build --offline`; with the wrapper variables `RUSTC_WRAPPER=` and `RUSTC_WORKSPACE_WRAPPER=` set empty, `rc=0 no_marker`; with both wrapper variables unset, `rc=0 marker_present`.

On 2026-12-24 a fresh-target layer experiment with the wrapper in the scratch project's `.cargo/config.toml` and `CARGO_BUILD_RUSTC_WRAPPER`/`CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER` set: empty `RUSTC_WRAPPER`/`RUSTC_WORKSPACE_WRAPPER` gave `rc=0 no_marker`, only the CARGO_BUILD variables set gave `rc=0 marker_present`, and all four unset gave `rc=0 marker_present`.

The built `crab build --offline` on a scratch policy fixture with all four wrapper variables nonempty exited 0, printed exactly one line `crab: warning: ignored compiler wrapper: CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER,CARGO_BUILD_RUSTC_WRAPPER,RUSTC_WORKSPACE_WRAPPER,RUSTC_WRAPPER`, and left no wrapper marker file.

## Adapter export preflight (task 8)

On 2026-12-24 `scripts/build_adapter` exited 0 and produced `target/adapter/reference_1_100.so`. `nm -D --defined-only --extern-only target/adapter/reference_1_100.so` lists `T crabinary_adapter_v1`. The build of that day had SHA-256 `097cb2ad…`, and every build records its own digest beside the file in `target/adapter/reference_1_100.so.sha256`.

## Crate capability detection (task 17)

On 2026-12-24 `target/debug/gate corpus detect crates/gate/corpus/manifest.json` exited 1 with `gate: case crates/affinitypool-0.8.0.crate: generate.unknown` and detection stopped without editing the manifest.

`target/debug/gate run --no-promote --results /tmp/gf1 /tmp/gf-corpus/manifest.json generate.core` exited 2 after 40 s with `gate: generate.core: /tmp/gate-generated-1609242-0-ProductCode-1: no object of the forced launch`.

The scratch corpus was shaped with symlinks to the corpus children, one crate case `crates/cfg-if-1.0.1.crate` plus twenty generated seeds, and `population/generate.core.json` naming the 21 cases.

The output named no capability and left no diagnostic file. The same lane succeeded on `crates/gate/cases/quickstart` (exit 0, `Finished dev profile` in 14 s).

On 2026-12-24 the measured cause was that `CRABINARY_FORCE_LANE=ProductCode target/debug/crab build --manifest-path crates/gate/cases/drop_order/Cargo.toml --offline --target-dir /tmp/do-prod-target` exited 0, and its unit receipt `target/crabinary/receipts/68a05a…json` names `ReferenceCode`, so the forced attempt was answered by the reference lane and emitted no product object. That predates the dispatch in `decide`, which now rejects a forced `ProductCode` attempt that carries no gate candidate record.

The consequence is that `crates/crabinary/grants.json` is `{"rows":[]}` and `crates/crabinary/src/role/lane.rs:151-155` returns the `generate.unwind` miss for every `panic=unwind` unit without that grant, so an unforced product run sends every `panic=unwind` unit to `ReferenceCode`. The forced lane is unaffected: `crates/crabinary/src/role/lane.rs` `decide` checks `CRABINARY_RESTART` and then `CRABINARY_FORCE_LANE` before any grant rule, so a forced `ProductCode` child that carries the gate candidate record lowers with the shipped table empty.

The non-promoting run `gate run --no-promote --results /tmp/gfu /tmp/cq/manifest.json generate.unwind` on a 21-case scratch corpus exited 2 with `no object file of the forced launch (1 entries)`, the one entry being the linked `case_<seed>`, and plan line 2186 requires the role to keep the generated object files of a forced launch so `gate` reads their `.comment` with `readelf`; `crates/crabinary/src/role/staging.rs:44-58` forces `-C save-temps` on a forced launch, so the role keeps the generated objects. Reading the linked binary instead does not work because the linker merges every input `.comment`, which the unit test `a_mixed_population_closes_the_gate_and_reuses_shared_executions` reports when the same reading is applied, as `kind-fallback reference Ok candidate Fallback` for its fixture cases. The rehearsal itself reported under that reading `generated/9.rs` differing on stdout, panic and `kind-crash`, with seeds 0 to 8 equal.

## Seeded-capability population gap (task 17)

Every one of the 4096 generated seeds declares `generate.core` and `generate.unwind` plus one probe capability, and no seed declares only those two (`jq '[.cases[] | select(.path|startswith("generated/")) | select((.capabilities|length) == 2)] | length'` prints 0). Before the coroutine projection landed, the gated comparison reported `generated/1.rs` and `generated/9.rs` as candidate crashes because both declare `generate.coroutines` and the projection then rejected coroutine MIR; with the projection in place both build in the product lane and their stdout is byte-equal to the pinned rustc build.

A population filtered to cases whose declared set is the tested capability alone would hold no generated case at all, so the deferral of `generate.coroutines` (line 2162) and the requirement that each grantable capability have 20 generated cases (line 2186) cannot both hold without either an exclusion value meaning "declares a capability this stage does not implement" or the coroutine implementation.

`gate`'s no-promote mode slices every `generate.*` capability run to generated cases only (`crates/gate/src/run.rs` sets `sliced` when `mode == Mode::NoPromote` and the owner is `Generate`, and `slice` keeps `Kind::Generated` cases), so a non-promoting rehearsal never runs a crate case; the 21-case rehearsal that exited 0 with `slice 20 of 21` and no difference therefore covers the twenty generated seeds only, and the first run in which a crate case reaches the product lane is the promoting run itself.

Attempts to detect `crates/affinitypool-0.8.0.crate` failed for two environment reasons. The first reported `couldn't create a temp dir: No space left on device` while `/tmp` held 1,046,829 of 1,048,576 inodes with 223 GB free. A later run with `TMPDIR` below `$HOME` ran 27 minutes and ended with `gate: case crates/affinitypool-0.8.0.crate: threadpool_tests: signal: 9 (SIGKILL)`, which is the per-unit replay limit killing one unit of that case's test graph. A later run with a larger budget detected it.

The promoting path on a disposable 21-case candidate (`gate run --results /tmp/r3 /tmp/cq3/manifest.json generate.unwind`, with the corpus under `/tmp/cq3` and an empty `crates/crabinary/grants.json`) stopped at `replay/0: no object of the forced launch` although the unit wrote `libcfg_if-<hash>.rlib` into `replay/0` under `--emit=dep-info,metadata,link`, because `comment` treated an artifact with no `rustc version` marker as a tool error. The check now returns `Comment::Product` when the directory holds an object and none carries the marker, and keeps the tool error only for a directory with no `.o` or `.rlib`. The same run then exited 0 with no difference over the 21 cases, crate case included, while writing no grants because the manifest is not the shipped corpus.

An unsliced comparison over thirteen crate cases and twenty seeds (`gate run --results /tmp/r10 /tmp/cq4/manifest.json generate.unwind`, affinitypool absent at that point, before its detection) exited 1 with `exit-status reference 0 candidate 101` and `kind-fallback` for crossbeam-utils, itoa, jobserver, ppv-lite86 and strsim; the itoa result entry `key.case = crates/itoa-1.0.6.crate` carries `candidate.stdout = "test: miss generate.unknown"`, so the product lane stops on a construct the reference lane lowers, and detection did not surface it because detection replays each unit in the reference lane.

Eleven adapter sites were instrumented and none printed a line, but that measurement proves nothing: on lane 0 `crates/crabinary/src/role/loader.rs:105` captures the adapter's stderr and `crates/crabinary/src/role/finish.rs:289` discards it on the miss path, so an adapter print never reaches gate. The miss is set by the role at one of two calls, `crates/crabinary/src/role/callbacks.rs:252` for a required capability that `missing_capability` rejects and `crates/crabinary/src/role/callbacks.rs:261` for `generate::generate` returning an error. Neither is identified.

A file trace at the two `set_miss` branches and at `unsupported` named the producer. The role branch was `generate-error` at `crates/crabinary/src/role/callbacks.rs:258`, so `generate::generate` returned the capability. The intrinsics `assert_inhabited` and `integer_max` were missing from the lowering table and are lowered now; `integer_min` is lowered with them. Three gaps remain, each named by the trace: `simd_bitmask` and `simd_reduce_all`, which have no vector lowering, and 128-bit `mul_with_overflow`, which `crates/generate/src/lower/arith/mul.rs` refused at that point and now lowers through four 64-bit partial products with a signed correction (`36b034b2`). On a 34-case scratch corpus (fourteen crate cases and twenty seeds) `gate run --results /tmp/r19 /tmp/cq6/manifest.json generate.unwind` exited 1 with six `kind-fallback` lines and named those three constructs.

Lowering `simd_bitmask` and `simd_reduce_all` was attempted and reverted. With both entries present, `gate run --results /tmp/r20 /tmp/cq7/manifest.json generate.unwind` over the same 34 cases exited 1 with five `kind-fallback` lines and moved strsim from a compile miss to `kind-crash`, `exit_status` 1, `stdout` `lib: exit status: 1`, while its reference run passed every test. A product-built test binary that runs and fails is not proof of a wrong lowering, because a latent defect becomes reachable only once the unit compiles, and the two causes are not separated yet. The next probe runs the failing strsim test alone under the product build and reads its panic message, which names the assertion.

Restoring the pair and running the strsim case ends in a link failure, not a codegen abort. A file trace at `crates/reference_1_100/src/entry.rs:117` recorded one line, `compiler aborted with exit code ExitCode(unix_exit_status(1))`, so no panic occurred. The abort's own message was invisible because the refusal kept only the last stderr line, which is always `aborting due to 1 previous error`; `crates/gate/src/corpus/recording.rs` now prefers the first stderr line whose `"level":"error"` is not that summary. That line reads `linking with cc failed: exit status: 1`, and its detail names the real gap: `rust-lld: error: undefined symbol: core::ptr::drop_glue::<core::cell::Cell<(u64, u64)>>`, referenced from `PIN/lib/rustlib/src/rust/library/core/src/ptr/mod.rs:843`, the `drop_glue` call inside `drop_in_place`, through the thread-local lazy storage shim. The noop drop-glue branch and the SIMD reductions are committed as `c4cb37e3` and `cbbcc839`, and on the committed tree the strsim comparison reports `candidate.kind = ok`, `exit_status = 0`, and zero difference lines, so the pair is validated by a full test-suite match rather than by a count of fewer fallbacks.

The promoting run over the shipped 4,111-case population finished in 23 minutes: `gate run --results /tmp/promote crates/gate/corpus/manifest.json generate.unwind` exited 1 with 11 difference lines across affinitypool, crossbeam-utils, jobserver and ppv-lite86, and `crates/crabinary/grants.json` still held 0 rows, so no grant was written. Every one of the four reports `build_script_build: miss generate.unknown`. A one-case corpus for crossbeam-utils reproduces it. A temporary trace in `unsupported()` and in `ProjectError::capability` recorded exactly one line, `unsupported at .../core/src/ops/function.rs:250:5`, and no `project reference` line, so the lowering funnel in `crates/generate` raised the miss and projection did not. That span is the `FnOnce::call_once` frame of a closure, not the construct. A backtrace taken inside `unsupported()` gives the real frames: `unsupported`, then `<unsupported as FnOnce<()>>::call_once`, then `Option::ok_or_else`, then `Lowerer::address_of`, `Lowerer::rvalue` and `Lowerer::assign`; `place::memory` does not appear. `address_of` has exactly one `ok_or_else(unsupported)` call, at `crates/generate/src/lower/statement.rs:81`, and it rejects a missing metadata word when the address's destination is a `Repr::ScalarPair`. So the gap is metadata for a wide pointer whose place carries none, not a missing stack slot. A `subslice` change that sets the length when the parent is a sized array, applied and reverted, left that caller unchanged, so a static-array subslice is not the source of the missing metadata. A probe at that line printed the chain: dest layout `ScalarPair(Pointer, Int{64,false})`, cursor layout `Memory(Slice)`, base `LocalId(1)`, projections `Deref`, `Field(0)`, `Field(0)`. So the metadata word is lost across a dereference of a wide local followed by two field steps that end in a slice tail. Reading a `Repr::ScalarPair` local that lives in memory now loads both words and pairs them (`crates/generate/src/lower/locals.rs`), and `field()` propagates the word through a field chain that ends in a slice (`slice_tailed`). That removes the `address_of` reject, but the four-case corpus still reports every case as `fallback` with exit 101, and the four candidates now name four different misses: one `libc: miss generate.unknown`, two `build_script_build: miss generate.unknown`, and one `build_script_build: miss generate.c-variadic`. Mapped by a distinguishing test name in each reference output, the misses are `crates/jobserver-0.1.33.crate` with `libc: miss generate.unknown`, `crates/crossbeam-utils-0.8.21.crate` and `crates/ppv-lite86-0.2.21.crate` with `build_script_build: miss generate.unknown`, and `crates/affinitypool-0.8.0.crate` with `build_script_build: miss generate.c-variadic`. The promoting run over the shipped 4,111-case population after that fix printed 12 difference lines for the same four cases and left `crates/crabinary/grants.json` at 0 rows.

A second probe named the refusal behind those four cases and a fifth gap behind it. Printing the error discarded at `crates/generate/src/lower/mod.rs` `context.compile(...).map_err(|_| unsupported())` reports `Unsupported feature: Unexpected SSA-value type: i8x32` for crossbeam-utils, jobserver and ppv-lite86, so the register vector is 256 bits (`element=Int { bits: 8, signed: true } count=32`) and the vendored Cranelift x64 backend has no register class for it. A two-half representation was implemented across nine files and reverted: it reached `clippy` 0 and `scan floor` 0, and a call then failed in the wide compare path with 16-lane destination against 32-lane operands. A projector probe shows the intrinsic at that shape is `simd_shuffle`, whose lane counts legitimately differ: `dest` 8, 32 and 64 lanes with two 16-lane `i8` inputs and a matching `u32` index vector. So two gaps stand between the corpus and a passing promotion: a 256-bit register vector, which needs a chosen route (split into halves keyed on the destination width, a layout-fact capability, or a vendored Cranelift patch), and `simd_shuffle`, which now lowers for destinations of 16 lanes or fewer while a wider destination still refuses.

This round lowers `simd_shuffle` for 16 lanes; the pause and byte-shuffle intrinsics and uniform-count shifts are lowered and committed. A declaration probe shows the crossbeam-utils build script declares an `i8x64` local (512 bits) besides `i8x16`, the probe did not record the memory mark for that layout, and `vector_type` refuses such a layout when it takes the register path, so the order relative to any `i8x32` path is unmeasured; wide vectors of 129 to 512 bits lower as one to four 128-bit registers (`ada7828e`), a narrow vector computes lane by lane and splats lane by lane because the vendored x64 backend implements those ops only at 128 bits (`bd76f6c8`), the crossbeam-utils build script now compiles and fails at link with the linker's message uncaptured, and the declaration probe's i8x64 line came from that build script while the memory mark stayed unrecorded.

A completed detection run for `crates/affinitypool-0.8.0.crate` reported a different declared set from the one the manifest carried: `generate.abi-i128`, `generate.arch-sse2`, `generate.atomics`, `generate.core`, `generate.inline-asm`, `generate.tls` and `generate.unwind`, with no `generate.coroutines`. The service ran 35 minutes 32 seconds and exited 0, so the earlier timeouts were a per-run budget limit and not a defect in the case. `327594a48f` applies that set, and the five population files are regenerated by `gate corpus reference crates/gate/corpus/manifest.json generated`, which exited 0; the manifest keeps canonical bytes because the gate rejects any other form with `JSON is not canonical`.

With the corrected sets, two cases remain and each fails for a named reason. `gate run --results /tmp/cc/results /tmp/cc/manifest.json generate.unwind` over a two-case scratch corpus exited 1 with five difference lines. `jobserver` reports `rustix: crab: EffectFailed: product lowering refused allowed capability generate.inline-asm`. `affinitypool` reports `syn: signal: 9 (SIGKILL)`, which is the 60 second per-unit limit at `crates/gate/src/generate/process.rs:21` rather than a refusal.

The inline asm measured for `jobserver` is `rustix` 1.1.6 reached through `tempfile`, and `crates/gate/corpus/locks/jobserver-0.1.33.lock` holds both. `affinitypool` declares `generate.inline-asm` too, but its lock holds neither crate: its refusal names `zmij`. No lowering can accept it: `grep -rln 'InlineAsm' vendor/cranelift-codegen/src` returns nothing, so the generator cannot emit inline asm at all, and the refusal sits at projection in `crates/reference_1_100/src/project/mir/assert.rs:112`.

Selecting `rustix`'s libc backend does not work as a route. `vendor/rustix/Cargo.toml.orig:44-46` makes `libc` a non-optional dependency only under the target condition `any(rustix_use_libc, ...)`, and Cargo evaluates that condition from the target triple, not from `RUSTFLAGS`. Setting `--cfg=rustix_use_libc` would therefore select the libc backend in the crate source while leaving `libc` out of the dependency set, and `vendor/rustix/src/backend/libc/c.rs:7` re-exports `libc::*`.

No existing corpus mechanism builds these cases without their dev dependencies. `crates/gate/src/corpus/run.rs:152-168` hardcodes `cargo test --no-run`, and a crate case in `crates/gate/src/manifest.rs:37-48` rejects unknown fields, so no build-mode field exists.

Two lowering fixes landed after the previous measurement, each traced to a source line before it was written. `27f76c41c4` carries a place cursor's metadata through a field, an index and an array subslice, because `crates/generate/src/lower/statement.rs:81` needs that word for a wide-pointer destination and three projection kinds could return none while leaving the place unsized. `2c5c550d0a` supports an integer register narrower than its type, because `crates/generate/src/abi.rs` `reg_type` refused `Integer 3`, `5`, `6` and `7`, which rustc's SysV adjustment emits for odd-sized aggregates such as an `extern "C"` argument of `[u8; 3]`; the cast plan now carries the byte count and the load and store move exactly that many bytes in power-of-two chunks.

The two-case measurement at a 900 second unit limit is unchanged after both fixes. `gate run --results /tmp/cc/res10 /tmp/cc/manifest.json generate.unwind` records `cc: miss generate.unknown` for `crates/affinitypool-0.8.0.crate` and `rustix: crab: EffectFailed: product lowering refused allowed capability generate.inline-asm` for `crates/jobserver-0.1.33.crate`. So the `cc` refusal moved or comes from a different funnel than `reg_type`. A combined probe named it: no register kind or size was recorded, and the backtrace runs `generate::lower::unsupported` at `crates/generate/src/lower/mod.rs:61`, `Val::scalar` at `crates/generate/src/lower/memory.rs:91`, `Lowerer::value` at `crates/generate/src/lower/constant.rs:35`, `Lowerer::binary` at `crates/generate/src/lower/arith/mod.rs:45`, then `arithmetic_rvalue`, `rvalue` and `assign`. So a binary operation reaches a scalar operand through `Val::scalar`, and the operand is one of `Val::Pair`, `Val::Wide` or `Val::Memory`; which one is not measured yet, and the same probe printed no register pair, so the refusal is not in `reg_type`.

Two more fixes followed, each traced first. `1543c319eb` compares both words of a two-word value for equality and inequality, because `cc` reaches `crates/generate/src/lower/arith.rs` with a `Val::Pair` at layout 4 and only the low word was compared. `99b6dbf8e9` gives `Val::scalar`, `pair` and `wide` the capability to refuse with, so a wrong operand shape names `arithmetic`, `memory-access`, `call`, `return`, `scalar-constant`, `c-variadic-call` or `atomic` instead of `generate.unknown`. That change reached the 400 line module limit in `arith.rs`, which became `arith/mod.rs` with the checked-arithmetic group moved verbatim to `arith/mul.rs`.

Two owner decisions still gate the promoting run, and neither is a lowering gap. Both `jobserver` and `affinitypool` stop on `generate.inline-asm`, which the generator cannot emit: `grep -rln 'InlineAsm' vendor/cranelift-codegen/src` returns nothing. The per-unit comparison limit at `crates/gate/src/generate/process.rs:21` needs a decision too: at 60 seconds `syn` is killed before it reports anything, so the case cannot be measured without raising it for the run.

A one-case measurement at the raised limit shows what those fixes changed. `gate run --results /tmp/aff9/res /tmp/aff9/manifest.json generate.unwind` over `crates/affinitypool-0.8.0.crate` alone, with `crates/gate/src/generate/process.rs:21` at 900 seconds, exited 1 with two difference lines and recorded `zmij: crab: EffectFailed: product lowering refused allowed capability generate.inline-asm: check the effect receipt`. The `cc: miss generate.unknown` and the `syn` timeout are both gone, so `1543c319eb`, `56a00f3c9c` and `99b6dbf8e9` moved the case past two crates. It now stops on the same deferred capability as `jobserver`, so one owner decision decides both cases. The 900 second value was a local measurement only and is back to 60 seconds in the committed tree.

`jobserver` was measured the same way, because its earlier verdict predates those fixes. `gate run --results /tmp/js9/res /tmp/js9/manifest.json generate.unwind` over `crates/jobserver-0.1.33.crate` alone, with the same 900 second limit, exited 1 with two difference lines and recorded `rustix: crab: EffectFailed: product lowering refused allowed capability generate.inline-asm: check the effect receipt`. The limit is back to 60 seconds in the committed tree.

Both cases therefore stop on `generate.inline-asm`. The per-unit limit at `crates/gate/src/generate/process.rs:21` is a separate matter: at 60 seconds `syn` is killed before it reports, so a measurement of either case raises the limit locally. The naming commits `c3c68dae32` and `268d1df7cf` landed after the `affinitypool` measurement and before the `jobserver` one, and neither changes either verdict: the first names `call` or `c-variadic-call` at three ABI refusals and `memory-access` at two slot conversions, and the second renames ten projection labels to `arithmetic`, `aggregate` or `cast`. `2899075f5b` keeps the pin fixture's dependency cache, which cut the test body of `crates/crabinary/tests/build_script.rs` from about 60 seconds to about 15, the value its message records.

`7eedebff4e` and the two waves after it named the construct at every refusal site that a construct owns, so the refusal surface now matches D45. `crates/generate/src` returns `generate.unknown` from 219 sites in three forms: 41 `unsupported()`, 94 `ok_or_else(unsupported)` and 84 `ensure(...)`. D45 assigns `generate.unknown` to a construct with no table entry or no lowering, so those sites are the rule and not a gap. Eight of them refuse a legal variant of a construct the table names, because the lowering does not implement that variant: 128-bit `ctpop`, `ctlz` and `cttz` (`crates/generate/src/lower/bits.rs:101`), an `i128` cast to or from a float (`cast.rs:67`, `cast.rs:77`), a volatile float load and store (`pointer.rs:143`, `pointer.rs:153`), `simd_and`, `simd_or` and `simd_xor` on float lanes (`crates/generate/src/lower/vector/mod.rs:337`), a call to an `llvm.`-prefixed symbol (`call.rs:118`) and an intrinsic with no handler (`intrinsic.rs:105`). Naming a construct at those sites would turn a miss, which lane rule 9 says MUST NOT fail a build, into the `EffectFailed` of `crates/crabinary/src/role/callbacks/miss.rs` once that capability holds a grant. Two further sites refuse a construct with no table entry: `f16` and `f128` scalars (`types.rs:16-18`) and an internal-label relocation target (`unit.rs:339`). The remaining 209 sites are shape guards on tables that the same pass builds, and internal failures of Cranelift or the ISA; none refuses a construct. `./scripts/check` passes every row on that tree, and `gate-slice` reports its nine planted differences. The `test` row measured between 68 and 108 seconds across four runs, against its 160 second limit, the 108 second run coming after the metadata parity test joined it.

## Case receipts

The receipt-lookup fixture `crates/gate/cases/receipt_lookup/` holds `app` with a library, a binary, an integration test and a `harness = false` bench, plus two path packages named `dup`, at 0.1.0 and 0.2.0. Pinned `cargo metadata --offline --format-version 1` exits 0 and lists both identities. On `crates/gate/cases/receipt_lookup_collision/`, where both packages are 0.1.0, the same command exits 101 and prints `error: package collision in the lockfile: packages dup v0.1.0 (.../a/dup) and dup v0.1.0 (.../b/dup) are different, but only one can be written to lockfile unambiguously`, which the case requires before it runs.

`crab build --offline`, `crab test --no-run` and `crab bench --no-run`, each with `--message-format=json`, exit 0 on that fixture with an empty store and a private target directory. The output index names `dup@0.1.0` with `manifest_dir` `.../a/dup` and `dup@0.2.0` with `.../b/dup`, and the ordinary library, the library test harness, the integration test and the bench each hold a distinct unit key.

The first bench run exited 101 with `crab: ReceiptMissing: no valid unit receipt for app@0.1.0 target b`. Cargo passes `--cfg test` and no `--test` to a `harness = false` bench, so `profile_facts` recorded `test=false` while the artifact names `profile.test` true. `crates/crabinary/src/role/receipts/outputs.rs` now treats `--test`, `--cfg test` and `--cfg=test` as the test-unit forms. The bench run then exits 0 and its receipt records `test=true`.

## Cases run against S1

Role identity. `CRABINARY_ROLE=compiler target/debug/crab -vV` exits 0, its first seven lines equal `PIN/bin/rustc -vV`, and its last line is `crabinary-policy: 1ee2767d…5b0`, the value the test computes for the pinned compiler, the current adapter and an empty grant table. The value moved when the adapter changed, because the policy hashes its digest. `crab --print cfg` equals `rustc --print cfg`. Each of `-Zunstable-options`, `-Zbuild-std`, `-Zno-codegen` and `-Ztime-passes` exits 1 with the nightly refusal. No product source names `RUSTC_BOOTSTRAP`: the `manifests` row rejects any string literal that does, which is how the case's "no process holds it" clause is enforced. A parent that exports the variable does reach the driver, and that state is outside the case, whose oracle is the environment of the role's own processes.

Damaged adapter. With one byte appended to `<store>/adapter/<digest>.so` for the adapter digest of that build, the digest changed to `203a49…`; the next `crab build` exited 0 and the file's digest was back to the adapter's own digest, so the role rewrote and verified the embedded bytes. A store copy that cannot be replaced (read-only file, unwritable directory) exits 101 with `crab: StoreWriteFailed`. The control needs an executable whose declared digest disagrees with its bytes: `crates/crabinary/build.rs` now embeds the declared digest without failing, and that executable exits 101 with `crab: AdapterDamaged: adapter load failed: check the adapter and the pin`, writes `receipts/96455d….json`, and its `strace -f -e trace=openat` trace holds zero `/proc/self/fd/` opens. A matched build keeps the old guarantee at load time instead of at build time.

Test units. `crab test --message-format=json` on `crates/gate/corpus/fixtures/test_units/` exits 0. The four units hold four distinct keys: library `2a25b85a…`, its unit test `a0cae94e…`, integration test `fd334f0f…`, and the `harness = false` test target `46bcffdd…`. Each has one `outputs/` entry and one unit receipt; no request returns `ReceiptMissing`.

Two empty metadata outputs. `crab check --message-format=json` on `crates/gate/corpus/fixtures/two_bins/` runs twice over one target directory, both exit 0. Both `libalpha-8e154f47.rmeta` and `libbeta-17491e30.rmeta` are 0 bytes with the digest `e3b0c442…`, which is the fault condition. Each target keeps its own entry (`alpha` `59306317…`, `beta` `af7b3640…`) and its own receipt naming package, target and `dev` profile.

Bench under Cargo. `crab bench --no-run` exits 0 on the receipt-lookup fixture and the bench receipt records `test: true`. A recording `RUSTC` on `cargo bench --no-run` and `strace -f -e trace=execve -s 9000` on `crab bench --no-run` give the same 38 arguments for the unit of `app/benches/b.rs` after the target-directory paths are masked: no `--test`, one `--cfg test`, `-C opt-level=3` and `--emit=dep-info,link`. A harnessed bench in `crates/gate/corpus/fixtures/bench_units/` closes the listing clause: pinned `cargo bench --no-run` and `crab bench --no-run` give the same 25 arguments for the unit of `benches/h.rs` once target-directory values are masked, and both built binaries print `0 tests, 0 benchmarks` to `--bench --list` with exit status 0.

Emit kinds. The role run directly as a compiler (`CRABINARY_ROLE=compiler crab --crate-name q --edition=2024 crates/gate/cases/quickstart/src/lib.rs --crate-type lib --emit=… -o …`) exits 0 for `obj`, `asm` and `metadata,obj`, and every requested file equals pinned `rustc` byte for byte: object `1676bb1c…`, assembly `9298ab44…`, and a metadata-only unit `ca1f4df9…` on both sides at one path, in both orders. The metadata file differed until the cause was found: `24ae2dff…` for the role against `2a67855c…` for `rustc`, both 2,274 bytes, first differing byte at offset 24, a 16-byte stable crate id between the format version and the compiler version string, with the objects byte-equal so the `-C metadata` symbol hash matched. `.references/rust`, a version 1.103.0 checkout rather than the 1.100.1 pin, shows the mechanism in `rustc_driver_impl/src/lib.rs`: the driver's own `TimePassesCallbacks::config` sets `config.opts.trimmed_def_paths = true`, that field is `[TRACKED]` in `rustc_session`, and the adapter's callbacks did not set it, so `dep_tracking_hash` and the crate id differed there too. The fix rests on the measurement against the pin, not on that checkout's version. `crates/reference_1_100/src/backend.rs` now runs the stock `TimePassesCallbacks::config` before its own, so both lanes carry the same flag without naming the field. The exclusions that ruled out the other inputs stand: `-C metadata=1`, an explicit `--target`, `--sysroot` present or absent, `-o q.rmeta` against `-o q.o`, a `crab` symlink to `rustc` and a `rustc` symlink to `crab`, `RUSTC_BOOTSTRAP=1` (which moved both sides), `-Z metadata-crate-hash=no`, and a ten-flag bisect that never moved the stock digest. The fixed adapter leaves the corpus path unchanged: `gate run --no-promote` over the shipped manifest for `generate.unwind` exits 0 on its 24-case slice in 83 seconds. That slice takes generated cases only (`crates/gate/src/run.rs` filters to `Kind::Generated` before taking 24), so it never exercises a crate case, and no non-promoting or filtered-corpus run can measure the crate population without a committed row or a promotion. `crates/crabinary/tests/adapter_entry.rs` pins the parity: `role_metadata_matches_pinned_rustc` runs the role and pinned `rustc` on one source from one directory, fails without the delegation even when both files hold 2,271 bytes, and passes with it.

`check` without restart. `crab check` on `crates/gate/corpus/fixtures/check_host/` exits 0 with the same diagnostics as pinned `cargo check`, and writes no object file for the library. Each crate name appears twice in the `execve` trace because the role re-execs itself to set `GLIBC_TUNABLES` for static TLS, so the library holds one compiler-role process. The build script and the procedural macro hold one each, and the case's two starts for them need a `ProductCode` attempt, which a grant row gates.

C ABI both directions. `crates/gate/corpus/fixtures/c_abi/` holds a crate whose build script compiles `c/helper.c` with the host `cc` and archives it with `ar`. C exports `c_add` and `c_chain`, and `c_chain` calls the Rust `rust_mul`. Pinned `cargo test` and `crab test` both exit 0 with the same `test result: ok. 1 passed` lines. Both runs use `ReferenceCode` because the grant table is empty, so the case's product-lane crossing is not yet exercised.

Symbols. Pinned `llvm-nm --format=posix` on the objects of `crates/gate/corpus/fixtures/c_abi/mixed/src/lib.rs` gives equal symbol lists for the role and for pinned `rustc`, five entries each. `rust_mul` is present in both, and the control with `-C metadata=changed` changes only the two v0 names, from `_RNvCscclRSij5Aq1_5mixed…` to `_RNvCsfyGQTIlMWET_5mixed…`, while the `no_mangle` export stays equal. The clause that resolves the undefined symbols of a `ProductCode` object against the matched replay and the standard library rlibs needs a grant row.

Drop order across an unwind. `crates/gate/cases/drop_order/` builds with pinned `cargo` and with `crab`, both exit 0, and both binaries exit 0 with byte-equal standard output and equal standard error once the `thread` panic lines are set aside. The fixture triggers both an explicit divide by zero and an out-of-bounds index inside a standard library frame, with the drop log captured under `catch_unwind`.

Host artifacts. `cargo test` and `crab test` on `crates/gate/corpus/fixtures/check_host/` both exit 0 with equal `test result` lines. Pinned `llvm-nm -D` shows one `__rustc_proc_macro_decls_` export in each `libprobe_macro-*.so`, and pinned `llvm-readobj --needed-libs` gives the same dependency set apart from each library's own file name.

Line-only debug. A `-C debuginfo=2` object from the role names `lib.rs` lines 1, 2 and 3 in `readelf --debug-dump=decodedline`, holds one version 4 compile unit, and its `DW_AT_stmt_list` value 0 equals the `Offset: 0` of the first line program that `readelf --debug-dump=rawline` prints. The `-C debuginfo=0` object holds no `.debug_line` and no `.debug_info` section. Removing `.debug_aranges` and `.debug_info` from a copy drops both the section and the `DW_AT_stmt_list` entry, so the check fails as the case requires. The unit receipt states `debug: lines`. Both objects came from `ReferenceCode` runs of the role with the empty grant table, so the case's `ProductCode` clause is untested.

Quickstart. `target/debug/gate docs --quickstart crates/gate/cases/quickstart` exits 0: each extracted command runs, and the final outcome equals pinned `cargo test` on the same project. The same command on an empty directory also exits 0, because both sides fail equally, which is what the case asks for. The elapsed time and host class belong in `crates/gate/measurements/s1.toml`, which the CI host class still gates.

Output of plain Cargo. `PIN/bin/cargo build --offline` on the policy fixture, then `crab build --message-format=json` on the same target directory: request two exits 0 and reports `fresh:false` for all three units, request three exits 0 and reports `fresh:true` for all three, and all four files that request two names have a digest in a unit receipt of request two, with nothing missing.

Damaged unit receipt. After request one, replacing the first character of the policy value in `app`'s unit receipt makes request two exit 101 with `crab: ReceiptMissing: no valid unit receipt for app@0.1.0 target app: cargo clean -p app@0.1.0`, and removing that receipt file gives the same line. The printed action, unchanged and run under pinned `cargo`, exits 0, and request three then exits 0 with `app` `fresh:false` and `lib` and its build script `fresh:true`.

Compiler wrapper. With `RUSTC_WRAPPER`, then `RUSTC_WORKSPACE_WRAPPER`, then `build.rustc-wrapper` in a scratch `CARGO_HOME`, each `crab build` exits 0 and writes no marker line. The first two print one warning that names the setting and record it in `ignored_wrappers`; the third prints no warning, which the case assigns to S2. The third receipt carries no `ignored_wrappers`, which S2 owns. Plain `cargo build` under each of the three settings writes eight marker lines and exits 0.

Cases with nothing to exercise. `crates/crabinary/grants.json` is `{"rows":[]}`, so every unit runs `ReferenceCode` and the store writes no unit record: after a cold and a warm build of the policy fixture, the store holds only `adapter/`, `locks/` and `restart/`. Warm equals clean, Changed grant between requests and Revoked grant between requests read a product record or a grant row and have nothing to compare. Restart, Crash restart and `receipt_accounting` need a `ProductCode` attempt, which a grant row gates.

Ungranted capabilities and Intrinsic without a grant. The fixture `crates/gate/corpus/fixtures/capability_units/` holds a `global_asm!` unit, an `_mm_pause` unit and a `[profile.release] lto = "fat"` table. With an empty store and no grants, `crab build` on the workspace exits 0, and the `--release` run exits 0. Each unit receipt names `generate.unwind` at `ReferenceCode`, including the `global_asm!` unit and the `_mm_pause` unit; the release run records `lto` and `lto_requested` as `bitcode`. `RUSTFLAGS='-C lto=fat'` on the dev profile exits 101 from rustc with `options -C embed-bitcode=no and -C lto are incompatible`.

Both cases are grant-blocked, not defective. With an empty grant table no unit attempts `ProductCode`, so the adapter never reports a capability and the receipt names the unwind rule that decided the lane. `crates/crabinary/build.rs` embeds `grants.json`, and only `gate run` writes it, so the three clauses of these cases can be read only after the promoting run writes a `generate.unwind` row. `crates/reference_1_100/src/detect.rs` already derives lto and coverage from the finalized arguments, and `crates/reference_1_100/src/project/mod.rs:113` refuses a `global_asm` item during projection, which precedes generation.

execution_differential panic control. `crates/gate/src/compare/tests.rs` `a_changed_panic_column_is_a_difference` builds a pair whose only difference is the candidate panic column, from `x.rs 1 10` to `x.rs 1 11`, and asserts that the comparator reports exactly one difference, the `panic` line. The full case still needs the promoting run that item 1 below gates.

Mixed ABI matrix. The case needs a runner that builds one caller and one callee in the four ordered lane pairs. No such runner exists in the tree: `crates/gate/src` and `crates/crabinary/src` name no mixed-pair entry point, `--crabinary-export` appears nowhere, and the plan places the mixed-pair composition in S9 task 10 (`crates/gate/src/own_front.rs`). The case therefore needs a harness before it can be measured, and that harness is new S1 work rather than a blocked measurement.

Implementation sub-checks without a case line. `crates/store/src/tests.rs` `failed_lock_preserves_restart_bytes` and `corrupt_restart_record_is_rebuilt_with_only_the_new_entry` cover the store sub-checks of task 12, and `crates/crabinary/tests/build_script.rs` `a_changed_home_rebuilds_the_embedded_pin` covers the pin rerun of task 7. A `-C debuginfo=2` object from the role holds one FDE covering `pc=0..0x36` in `readelf --debug-dump=frames`. The planted second symbol of task 8 is checked by hand only: `nm -D` lists `T crabinary_adapter_v1` on the built adapter, and no test plants a second symbol.

## Current S1 state

Three items block the S1 exit, and none is a lowering gap. Two of them are owner authorizations in the plan's own list: "before each `gate-full` run that can write tracked grants or epochs, obtain explicit owner approval for the candidate revision or frozen candidate digest, selected capabilities and withdrawals", and, under authority rule 9, each push of a work branch.

1. The qualifying population cannot pass. Promotion rules 2 and 3 force the candidate lane and accept only zero differences; rule 9 makes every manifest case of a capability a population member; rule 11 rejects a missing case; D39 and Corpora rule 5 allow an exclusion only from the reference-only run, with one of three reasons. `affinitypool-0.8.0.crate` and `jobserver-0.1.33.crate` list `generate.inline-asm` beside `generate.core`, `generate.unwind`, `generate.abi-i128`, `generate.arch-sse2`, `generate.atomics`, `generate.tls` and `generate.c-variadic`, and a forced product role cannot emit an assembly block, so a zero-difference run is impossible for each of those capabilities while the two cases are in their populations. D47 bars implementing the assembly lowering in S1. The smallest change that closes this is the rule the plan already applies to S6 to S10: a case whose detected set holds a capability that the current stage cannot qualify stays in `manifest.json` and is outside the qualifying population of its other capabilities, and that absence is not an exclusion of D39. Applying it needs an owner amendment to D38, rules 9 and 11 and S1 task 17, plus the same filter in `Population::reconcile` (`crates/gate/src/manifest.rs`). A local measurement of either case raises the per-unit limit above the committed 60 seconds at `crates/gate/src/generate/process.rs:21`; that value stays 60 in the tree. The construct is real: `crates/gate/corpus/vendor/rustix/src/backend/linux_raw/arch/x86_64.rs` holds 14 `asm!` occurrences. The text to approve for rule 9, verbatim: "A case that declares a capability the delivery stage cannot qualify leaves the population of every other capability it declares. The case stays in the manifest with `exclusion: null`, and rule 11 applies the same filter. This filter is not an exclusion under D39." The amendment's effect is measured without a tracked write. A scratch corpus at `/tmp/s1s/` held a real `manifest.json`, a matching `population/generate.unwind.json`, and filtered journals: the 13 crate cases that remain after removing `crates/affinitypool-0.8.0.crate` and `crates/jobserver-0.1.33.crate`, plus 20 generated cases, with `crates/`, `generated/`, `locks/` and `vendor/` symlinked from the shipped corpus. `target/debug/gate run --results /tmp/s1s-res /tmp/s1s/manifest.json generate.unwind` ran in default mode, so no slice applied; it exited 0 after 7 minutes 44 seconds with 32 result files and zero difference lines, and wrote a scratch `grants.json` holding one `generate.unwind` row bound to population `07fb063b…`. `crates/crabinary/grants.json` stayed at zero rows and the tree stayed clean. The default mode writes only beside a scratch manifest, which is why the full population could be measured without the owner-authorized promoting run.

2. `crates/gate/measurements/s1.toml` needs the `depot-ubuntu-24.04` host class that the plan fixes, so it needs a push and a CI run.

3. The required-check list and the promoting `gate-full` need the owner's yes, and the promoting run needs item 1.
