# S0 preflight

## Licence allow-list

Quoted from the Constraints row `Licences` of the approved plan:

> The licence allow-list is this fixed list of SPDX ids: `Apache-2.0`, `Apache-2.0 WITH LLVM-exception`, `MIT`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Zlib`, `Unicode-3.0`, `Unicode-DFS-2016`, `CC0-1.0`, `Unlicense`. A licence expression passes when one alternative of each `OR` and every part of each `AND` is in the list. A legacy licence string that separates ids with `/` reads as an `OR` of those ids. Any other id is a finding. A GPL licence is a finding. S0 task 29 copies this list unchanged to `CONSTRAINTS.md`. An admission before that file exists uses this list, and its preflight document quotes it. `gate scan manifests` parses each vendored manifest with `toml` (D53) and reads its `license` key. Own code is Apache-2.0. Nobody copies from GPL sources (gccrs, GCC): review checks this, and no scan proves it.

## Selection

Lookup date: 2026-12-22. Advisory database: local copy of `https://github.com/RustSec/advisory-db` at `e6a4960f44887d97ef7978baf51dbfcb12c89ef2` (2026-12-15).

| direct crate | version | licence | advisory result | SHA-256 in the local registry cache | requirement |
|---|---|---|---|---|---|
| `sha2` | 0.11.3 | MIT OR Apache-2.0 | not affected (RUSTSEC-2021-0100) | `820083d430c52864bf834423fc988cbcf61685d6f9d22a765a64e3f6cfe3521c` | D43: the one digest type of `receipt`, SHA-256 |
| `sonic-rs` | 0.5.12 | Apache-2.0 | no advisory | `79a57e1ba7bd7c1b0f0901130b9a331669153e3fb16e4124a5cb2da7a36ad74d` | D53: JSON |
| `serde` | 1.0.230 | MIT OR Apache-2.0 | no advisory | `8437a8b4601ee770ce0c773480d21c760ee62f8fd64acfa662c4ab70a984f7a9` | D53: serialization |
| `serde_derive` | 1.0.230 | MIT OR Apache-2.0 | no advisory | `b0ae7ca74a3d1f19b1f0505dd53c9be96d8f4b54175516764124da7422cfb85e` | D53: derive, reached through `serde` |
| `toml` | 1.2.3+spec-1.1.0 | MIT OR Apache-2.0 | no advisory | `26b1f26e9485c1fa43ee89fe76e9f3fb9e2e52bb227f8594b4d687496b83d073` | D53: TOML in `gate` |
| `proptest` | 1.12.0 | MIT OR Apache-2.0 | no advisory | `b8530004ccb15eae51c7e40009fbe317f341f804db54dc033eec1c50be28cfa0` | D57: property tests, dev only |

`toml` and `sha2` use `default-features = false`; `toml` adds `std`, `parse` and `serde`.

## Fetch authorization

The owner answered `yes, fetch` on 2026-12-22 to the one fetch of the S0 set: `sha2` 0.11.3, `sonic-rs` 0.5.12, `serde` 1.0.230, `serde_derive` 1.0.230, `toml` 1.2.3+spec-1.1.0 and the dev dependency `proptest` 1.12.0, each with its Cargo-resolved closure. Admission used no network: all 97 locked archives came from the local registry cache, matched the checksums below, and resolved in an isolated directory with a private `CARGO_HOME` and no network namespace route.

## Workspace resolution

Resolved offline with pinned Cargo 1.100.1: 97 crates, all in the local registry cache with matching checksums. 39 are built on x86-64 Linux, 21 more for tests only, and the rest are locked for other targets or optional features.

| crate | version | licence | advisory result | used | SHA-256 |
|---|---|---|---|---|---|
| `ahash` | 0.8.17 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `ee2b2e91eb5db869ce567ad25f44ac14e1e3d1017d9866214b4314c108909860` |
| `autocfg` | 1.5.2 | Apache-2.0 OR MIT | no advisory | tests only | `107d767ae7f210ff0fc54d5c3a5b82d419af40bac5d038cc0a8a85c1c9720d0c` |
| `bit-set` | 0.11.1 | Apache-2.0 OR MIT | no advisory | tests only | `56d87354e4229f54a44f7bf2435906a4656dba36026ab6eaca629a2c436a691c` |
| `bit-vec` | 0.10.2 | Apache-2.0 OR MIT | no advisory | tests only | `72503af1e72be411d74ca45cd6b309878fcb35354e252fc2a3a8bda3a97082a0` |
| `bitflags` | 2.13.2 | MIT OR Apache-2.0 | no advisory | tests only | `3ded4057c258ba199e2d26386d3af3780957ecaee6c4ef4041c6b4b8b97c0b06` |
| `block-buffer` | 0.12.3 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `43e7eabd7bc4da18c621ff9b7b3c6709f373bc4894616cdc37a72d4cf98b5e88` |
| `borsh` | 1.9.0 | MIT OR Apache-2.0 | not affected (RUSTSEC-2023-0033) | locked, not built on x86-64 Linux | `8a1f4a482976d8fcdf7c3077aace5d52caadd1a736cd79dbceeb339a934c6706` |
| `borsh-derive` | 1.9.0 | Apache-2.0 | no advisory | locked, not built on x86-64 Linux | `b1a69e8200f49ed7aa75b19107fae0a78aaf87356cb2383f959e4933a22f44c5` |
| `bumpalo` | 3.20.4 | MIT OR Apache-2.0 | not affected (RUSTSEC-2022-0078, RUSTSEC-2020-0006) | x86-64 Linux build | `87a0cf66fd1eb2fb7b822cb78370d82303750809bc6ba855f3f58e517d3238db` |
| `bytes` | 1.12.2 | MIT | not affected (RUSTSEC-2026-0007) | x86-64 Linux build | `776dfebd015e2d8732c684a2c71003674ccb49457b539b9e82151ba38e96dd7c` |
| `cfg_aliases` | 0.2.2 | MIT | no advisory | locked, not built on x86-64 Linux | `f079e83a288787bcd14a6aea84cee5c87a67c5a3e660c30f557a3d24761b3527` |
| `cfg-if` | 1.0.5 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `4e7648175b45a9a48536d676f68d918270699102aa8dab5496df06904c914600` |
| `chacha20` | 0.10.2 | MIT OR Apache-2.0 | not affected (RUSTSEC-2019-0029) | tests only | `65c35e4b699c7e15ccbe7ee35c005e4fc0a278d22238a2857e6ce2dadeda1b06` |
| `core_detect` | 1.0.0 | MIT/Apache-2.0 | no advisory | tests only | `7f8f80099a98041a3d1622845c271458a2d73e688351bf3cb999266764b81d48` |
| `cpufeatures` | 0.3.2 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `792875f53bfca91efff5671af88fdc4e2522c9f2252002f23045316c3aaaba4f` |
| `crypto-common` | 0.2.2 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `ce6e4c961d6cd6c9a86db418387425e8bdeaf05b3c8bc1411e6dca4c252f1453` |
| `digest` | 0.11.3 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `f1dd6dbb5841937940781866fa1281a1ff7bd3bf827091440879f9994983d5c2` |
| `equivalent` | 1.0.3 | Apache-2.0 OR MIT | no advisory | locked, not built on x86-64 Linux | `00d174d5400e5e8fd687ad1049e2f578285fa914201b1af7e8b112a4546bd826` |
| `errno` | 0.3.15 | MIT OR Apache-2.0 | no advisory | locked, not built on x86-64 Linux | `e35d6e78f4cebb90e51d543db8fe41528851d6deeef6ef21ebd4bfdc1e784776` |
| `fastrand` | 2.5.0 | Apache-2.0 OR MIT | no advisory | tests only | `da7c62ceae207dd37ea5b845da6a0696c799f85e97da1ab5b7910be3c1c80223` |
| `faststr` | 0.2.34 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `1ca7d44d22004409a61c393afb3369c8f7bb74abcae49fe249ee01dcc3002113` |
| `fnv` | 1.0.7 | Apache-2.0 / MIT | no advisory | tests only | `3f9eec918d3f24069decb9af1554cad7c880e2da24a9afd88aca000531ab82c1` |
| `futures-core` | 0.3.34 | MIT OR Apache-2.0 | no advisory | locked, not built on x86-64 Linux | `92d699e522242e69e3003b94ecc1f960f3a5e015aa7c5d7486e65ad01dd94f5e` |
| `futures-task` | 0.3.34 | MIT OR Apache-2.0 | not affected (RUSTSEC-2020-0060, RUSTSEC-2020-0061) | locked, not built on x86-64 Linux | `cd417de3d1d015fc3bfd2b1ea46dfc7bab72ef86f1cc7cc9c78e728b34a6d1fd` |
| `futures-util` | 0.3.34 | MIT OR Apache-2.0 | not affected (RUSTSEC-2020-0062, RUSTSEC-2020-0059) | locked, not built on x86-64 Linux | `0d50a92467f8ba5dd6e3ee5d4bd04d73ab2e4e1c44474a0674821dfce14b79bc` |
| `getrandom` | 0.4.4 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `5f75376cdd048a779756122d303fbc591883b726d51683b0d6f681990d188f3f` |
| `hashbrown` | 0.17.2 | MIT OR Apache-2.0 | not affected (RUSTSEC-2024-0402) | locked, not built on x86-64 Linux | `735eaa21a6a5ffb2e84362faaeb90c05ba8e19797ca30428478cb6ea3a4921bc` |
| `hybrid-array` | 0.4.16 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `bddab54b28b8a2c2c8b5c976a5a325b3f166910cf5b0f64f0a415e9317072a89` |
| `indexmap` | 2.15.0 | Apache-2.0 OR MIT | no advisory | locked, not built on x86-64 Linux | `79f7d9f3c5adb32b20c91a75e49ba642d67cf8a0c3df7432e685f2bfefa14b78` |
| `itoa` | 1.0.19 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `3bd1574e617a9a6c1f8f8181bd7e841e1f20e4277607ef28945765188d6284d4` |
| `js-sys` | 0.3.107 | MIT OR Apache-2.0 | no advisory | locked, not built on x86-64 Linux | `8dc09d2154098bbf4ef54eab6b117a3c24cbbffe94046b16ee6d6d4510584d3a` |
| `libc` | 0.2.192 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `8cccbe505377e09edd634cc071be482879f2a2c6e8503a71693da34dba924308` |
| `linux-raw-sys` | 0.12.1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | no advisory | tests only | `32a66949e030da00e8c7d4434b251670a91556f4144941d37452769c25d58a53` |
| `memchr` | 2.8.4 | Unlicense OR MIT | no advisory | locked, not built on x86-64 Linux | `4566d79b1fa17cb1520b5ec00f8d8865b2121b8e2e27a6ebbac504f45d86eb36` |
| `munge` | 0.4.7 | MIT | no advisory | locked, not built on x86-64 Linux | `5e17401f259eba956ca16491461b6e8f72913a0a114e39736ce404410f915a0c` |
| `munge_macro` | 0.4.7 | MIT | no advisory | locked, not built on x86-64 Linux | `4568f25ccbd45ab5d5603dc34318c1ec56b117531781260002151b8530a9f931` |
| `num-traits` | 0.2.19 | MIT OR Apache-2.0 | no advisory | tests only | `071dfc062690e90b734c0b2273ce72ad0ffa95f0c74596bc250dcfd960262841` |
| `once_cell` | 1.21.4 | MIT OR Apache-2.0 | not affected (RUSTSEC-2019-0017) | x86-64 Linux build | `9f7c3e4beb33f85d45ae3e3a1792185706c8e16d043238c593331cc7cd313b50` |
| `pin-project-lite` | 0.2.19 | Apache-2.0 OR MIT | no advisory | locked, not built on x86-64 Linux | `f120c8d5021b34abd2f2ffd7ee96687cbcd6c54a3e68d86b6169f4a5cd480ffe` |
| `proc-macro-crate` | 3.5.0 | MIT OR Apache-2.0 | no advisory | locked, not built on x86-64 Linux | `e67ba7e9b2b56446f1d419b1d807906278ffa1a658a8a5d8a39dcb1f5a78614f` |
| `proc-macro2` | 1.0.107 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `985e7ec9bb745e6ce6535b544d84d6cd6f7ad8bd711c398938ae983b91a766d9` |
| `proptest` | 1.12.0 | MIT OR Apache-2.0 | no advisory | tests only | `b8530004ccb15eae51c7e40009fbe317f341f804db54dc033eec1c50be28cfa0` |
| `ptr_meta` | 0.3.2 | MIT | no advisory | locked, not built on x86-64 Linux | `743da816b98c921cdbe8628ef7381b76f25ecf4da599fc80aca90eae7ef70cc0` |
| `ptr_meta_derive` | 0.3.2 | MIT | no advisory | locked, not built on x86-64 Linux | `1c8d9ca532f185d5d4db7a7c9d51420b452168ea1c2b913953281bd6fe1fcbd0` |
| `quick-error` | 1.2.3 | MIT/Apache-2.0 | no advisory | tests only | `a1d01941d82fa2ab50be1e79e6714289dd7cde78eba4c074bc5a4374f650dfe0` |
| `quote` | 1.0.47 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `1fbf4db142a473a8d80c26bbf18454ed458bf8d26c8219c331daecfdbd079001` |
| `r-efi` | 7.2.0 | MIT OR Apache-2.0 OR LGPL-2.1-or-later | no advisory | locked, not built on x86-64 Linux | `985ede7b27e96936c369ba18787c9178af0ef38d130792fc88e936242a7071c4` |
| `rancor` | 0.1.3 | MIT | no advisory | locked, not built on x86-64 Linux | `9b534442d0fcdb55d66f373d9cac6d33b6293a2335bc2136dbd06ce0e87d2572` |
| `rand` | 0.10.5 | MIT OR Apache-2.0 | not affected (RUSTSEC-2026-0097) | tests only | `c3c39e495a89562f371647a166266ac5e2e5e1734a9961edbf41222eab2697d7` |
| `rand_core` | 0.10.1 | MIT OR Apache-2.0 | not affected (RUSTSEC-2021-0023, RUSTSEC-2019-0035) | tests only | `63b8176103e19a2643978565ca18b50549f6101881c443590420e4dc998a3c69` |
| `rand_xorshift` | 0.5.0 | MIT OR Apache-2.0 | no advisory | tests only | `60aa6af80be32871323012e02e6e65f8a7cc7890931ae421d217ad8fe0df2ccf` |
| `ref-cast` | 1.0.27 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `7e440fb4e4b4147295338efb76001ab9e4efc0e5839df2c47fc5ac2381d365c3` |
| `ref-cast-impl` | 1.0.27 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `92ecd8964f8453721699a1ed72037b0db49ce2f5a5138486ee89bed6f67cdf3a` |
| `regex-syntax` | 0.8.12 | MIT OR Apache-2.0 | no advisory | tests only | `d902046e6a28a1e4c3cab97258a0ce11e994903f01c2d97a9447a0b3df85f4f6` |
| `rend` | 0.5.4 | MIT | no advisory | locked, not built on x86-64 Linux | `663ba70707f96e871406fe10d68128412e619b06d1d47cb91c3a4c6501176240` |
| `rkyv` | 0.8.18 | MIT | not affected (RUSTSEC-2026-0122, RUSTSEC-2026-0233, RUSTSEC-2026-0001, RUSTSEC-2021-0054, RUSTSEC-2026-0235, RUSTSEC-2026-0234) | locked, not built on x86-64 Linux | `d9776093b7ca170454ab1406954f7b7d97a57c51dc6c0642957fb2ef25c2d399` |
| `rkyv_derive` | 0.8.18 | MIT | no advisory | locked, not built on x86-64 Linux | `1c25ef604ac7dd839d44d64648952ea23c97866f124ff671b0ed2cf3ad9bb06e` |
| `rustix` | 1.1.6 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | not affected (RUSTSEC-2026-0486) | tests only | `e5e76742e5294153d4dde1207dbec5bdd81eef6fabdc0d2118babadabfd858aa` |
| `rustversion` | 1.0.23 | MIT OR Apache-2.0 | no advisory | locked, not built on x86-64 Linux | `cf54715a573b99ac80df0bc206da022bcd442c974952c7b9720069370852e21f` |
| `rusty-fork` | 0.3.1 | MIT/Apache-2.0 | no advisory | tests only | `cc6bf79ff24e648f6da1f8d1f011e9cac26491b619e6b9280f2b47f1774e6ee2` |
| `serde` | 1.0.230 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `8437a8b4601ee770ce0c773480d21c760ee62f8fd64acfa662c4ab70a984f7a9` |
| `serde_core` | 1.0.230 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `10d1b8f4d9b0d838d1d99669695e4f1624eee663c864b8082bf19e9ee97d9d28` |
| `serde_derive` | 1.0.230 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `b0ae7ca74a3d1f19b1f0505dd53c9be96d8f4b54175516764124da7422cfb85e` |
| `serde_spanned` | 1.1.3 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `9c187e0a369471c550af028cba56d4f4fa2a489ad28151ae95a4d340a2a8b782` |
| `sha2` | 0.11.3 | MIT OR Apache-2.0 | not affected (RUSTSEC-2021-0100) | x86-64 Linux build | `820083d430c52864bf834423fc988cbcf61685d6f9d22a765a64e3f6cfe3521c` |
| `simdutf8` | 0.1.5 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `e3a9fe34e3e7a50316060351f37187a3f546bce95496156754b601a5fa71b76e` |
| `slab` | 0.4.12 | MIT | not affected (RUSTSEC-2025-0047) | locked, not built on x86-64 Linux | `0c790de23124f9ab44544d7ac05d60440adc586479ce501c1d6d7da3cd8c9cf5` |
| `sonic-number` | 0.1.3 | Apache-2.0 | no advisory | x86-64 Linux build | `d7c350a05f295f922fc153a3af8b443c10db70904a9291a624ddb6058c6110d0` |
| `sonic-rs` | 0.5.12 | Apache-2.0 | no advisory | x86-64 Linux build | `79a57e1ba7bd7c1b0f0901130b9a331669153e3fb16e4124a5cb2da7a36ad74d` |
| `sonic-simd` | 0.1.4 | Apache-2.0 | no advisory | x86-64 Linux build | `f99e664ecd2d85a68c87e3c7a3cfe691f647ea9e835de984aba4d54a41f817d4` |
| `syn` | 2.0.119 | MIT OR Apache-2.0 | no advisory | locked, not built on x86-64 Linux | `872831b642d1a07999a962a351ed35b955ea2cfc8f3862091e2a240a84f17297` |
| `syn` | 3.0.10 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `4ae9ccbea3a7b0b09443036490c8f34a8b1b760fd345e5c0dae0aac718faea79` |
| `tempfile` | 3.27.0 | MIT OR Apache-2.0 | no advisory | tests only | `32497e9a4c7b38532efcdebeef879707aa9f794296a4f0244f6f69e9bc8574bd` |
| `thiserror` | 2.0.21 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `09e52cb86a36cede5cb101bf8908837b3e4c6e5e59fe7fd85c23fb56200d189e` |
| `thiserror-impl` | 2.0.21 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `fe5197923287db20a58125f0bc85c062f7f2c892de97b18c356f9efb14b28524` |
| `tinyvec` | 1.13.3 | Zlib OR Apache-2.0 OR MIT | no advisory | locked, not built on x86-64 Linux | `fd3ca314f692efd6c868f8408f53fe444634a845f96c028b97d35f6a1f79f0ee` |
| `toml` | 1.2.3+spec-1.1.0 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `26b1f26e9485c1fa43ee89fe76e9f3fb9e2e52bb227f8594b4d687496b83d073` |
| `toml_datetime` | 1.1.3+spec-1.1.0 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `173f25c883cd2176a2d8212155638c0a60d484a9d84546d270866f40f56b6e49` |
| `toml_edit` | 0.25.22+spec-1.1.0 | MIT OR Apache-2.0 | no advisory | locked, not built on x86-64 Linux | `6b9e2f174230a9e221833335599d494f42b5888d57ba05bad4ea1eea52708a79` |
| `toml_parser` | 1.1.7+spec-1.1.0 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `0bb28d6e049a9766c3bd91a8326e6179f5b132dec87906bb97018ef7a2f3431a` |
| `toml_writer` | 1.2.0+spec-1.1.0 | MIT OR Apache-2.0 | no advisory | locked, not built on x86-64 Linux | `009dbb7700f11c55ef83aebbe4c0e9cf1f1ac0844bd8d6f00dc38f302026e13a` |
| `typenum` | 1.20.1 | MIT OR Apache-2.0 | no advisory | x86-64 Linux build | `b6f5e870be6c3b371b77fe0ee0bafb859fa4964b4404c27de1d380043c4dda20` |
| `unarray` | 0.1.4 | MIT OR Apache-2.0 | no advisory | tests only | `eaea85b334db583fe3274d12b4cd1880032beab409c0d774be044d4480ab9a94` |
| `unicode-ident` | 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 | no advisory | x86-64 Linux build | `a2c754d6c33795a1c324727428e5a7dedb5b06195f9890bdbcba760d3e246563` |
| `uuid` | 1.29.3 | Apache-2.0 OR MIT | no advisory | locked, not built on x86-64 Linux | `3c14b15dffa2f4bd712103e857140aa04a4f2ff6e955c77d7eb8e53ee02a3b64` |
| `version_check` | 0.9.5 | MIT/Apache-2.0 | no advisory | x86-64 Linux build | `0b928f33d975fc6ad9f86c8f283853ad26bdd5b10b7f1542aa2fa15e2289105a` |
| `wait-timeout` | 0.2.1 | MIT/Apache-2.0 | no advisory | tests only | `09ac3b126d3914f9849036f826e054cbabdc8519970b8998ddaf3b5bd3c65f11` |
| `wasm-bindgen` | 0.2.130 | MIT OR Apache-2.0 | no advisory | locked, not built on x86-64 Linux | `a0181c14ddd6c7b8b0b0132a5f1ea2f32be0d893cd3ea97b6e3b28886b8a3d1c` |
| `wasm-bindgen-macro` | 0.2.130 | MIT OR Apache-2.0 | no advisory | locked, not built on x86-64 Linux | `6e931a02a39abdbf66966fc35902b5ed58344750a70885bed4ebb3d8eaf28ed9` |
| `wasm-bindgen-macro-support` | 0.2.130 | MIT OR Apache-2.0 | no advisory | locked, not built on x86-64 Linux | `2ca4b54280e455bd831e33a6b8e734baf432fe63fbc35c42ac14ce67a043a53a` |
| `wasm-bindgen-shared` | 0.2.130 | MIT OR Apache-2.0 | no advisory | locked, not built on x86-64 Linux | `3b1f9c3798725016c6ee5f2f57869ec0831e8bbc0ab0310a86e787e97f41389e` |
| `windows-link` | 0.2.1 | MIT OR Apache-2.0 | no advisory | locked, not built on x86-64 Linux | `f0805222e57f7521d6a62e36fa9163bc891acd422f971defe97d64e70d0a4fe5` |
| `windows-sys` | 0.61.2 | MIT OR Apache-2.0 | no advisory | locked, not built on x86-64 Linux | `ae137229bcbd6cdf0f7b80a31df61766145077ddf49416a728b02cb3921ff3fc` |
| `winnow` | 1.0.5 | MIT | no advisory | x86-64 Linux build | `8c3b93199df0ab874cdf0c6a94f0a0dc3423fe41f1cafb62b8bd7b1deb277aef` |
| `zerocopy` | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT | not affected (RUSTSEC-2023-0074) | x86-64 Linux build | `cba8a86aee14fc8cc6c208af60854b3d4ab7185a9a369a12c648faa2716ff42a` |
| `zerocopy-derive` | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT | no advisory | locked, not built on x86-64 Linux | `f89bca3b96ceb3cfcb4572790402f977442270d252b9a8504ebc258760c55f94` |
| `zmij` | 1.0.23 | MIT | no advisory | x86-64 Linux build | `29666d0abbfad1e3dc4dcf6144730dd3a3ab225bbbdac83319345b1b44ccfc1b` |

## Cognitive lint on test functions (D48)

Probed on 2026-12-23 with pinned `clippy` 1.100.1 in a scratch crate that used the repository `clippy.toml` (threshold 14) and denied `clippy::cognitive_complexity`. Each function body was a run of sequential `if` blocks.

| form | score 14 | score 15 |
|---|---|---|
| free function | accepted | rejected, `15/14` |
| `#[test]` function | accepted | rejected, `15/14` |

The pin does not exempt `#[test]` functions, so row `lint` needs no private lint pass. `gate scan floor` still requires each `#[test]` body to be one direct call to a helper.

## Pin anchors (S0 task 22)

All 216 `PIN` source anchors were re-read at 1.100.1. Four anchors differ by file or line only; no plan decision or required evidence changes.
- `PC/rustc_const_eval/src/interpret/machine.rs:115-148` (S8 task 4): at the pin those lines hold the associated types of `pub trait Machine`; the hooks stand later in the same file (`load_mir` 198, `find_mir_or_eval_fn` 215, `call_extra_fn` 227, `before_memory_read` 487).
- `PC/rustc_expand/src/config.rs:154` (S7 task 9): at the pin line 154 is `StripUnconfigured::configure`; the unit `cfg` set that the pinned compiler prints is built in `PC/rustc_driver_impl/src/lib.rs:738-760` (the `Cfg` arm).
- `PC/rustc_errors/src/lib.rs:780-803,1632-1636` (S4 compile-fail cases): lines 780-805 hold the final error-count summary; lines 1632-1636 hold `Level::to_str`. Cite `PC/rustc_errors/src/lib.rs:780-805`.
- `PC/rustc_borrowck/src/borrow_set.rs:154-179` (S8 task 8): those lines hold the `BorrowData` accessors (`reserve_location` 156, `kind` 164); the borrow-expression range is computed at `PC/rustc_borrowck/src/diagnostics/mod.rs:1220-1223` (`retrieve_borrow_spans`).
The `CS` anchors are unchecked: the Cargo source at commit `3acc79c0c` is not present locally.

## Corpus resolution

### Authorization

On 2026-12-22 the owner authorized two actions: a metadata-only read of the crates.io index entries for the closures of `nix` 0.28.x, `trybuild` 1.x and `loom` 0.7.x, and the copy of the listed corpus crates from the local registry cache into `crates/gate/corpus/crates/`. No crate archive download is authorized.

### Metadata read

Date: 2026-12-22. Pinned Cargo 1.100.1 ran `generate-lockfile` with a private `CARGO_HOME` outside the checkout, for one scratch package with `nix = "0.28.0"` (feature `fs`), `trybuild = "1.0"` and `loom = "0.7.1"`. It resolved 53 packages and stored no `.crate` file. Advisory results use the snapshot named under Selection.

### Uncached archives of the closure

These archives are absent from the local cache. Every other package of the corpus lockfiles that resolve (148 name and version pairs in total) is cached. No cached one matches an advisory or has a licence outside the allow-list. An index entry holds no licence, so the licence of these 6 is **not known**; it must be read from each archive after the fetch, before any build.

| crate | version | SHA-256 in the index | advisory result | locked by |
|---|---|---|---|---|
| `cfg_aliases` | 0.1.1 | `fd16c4719339c4530435d38e511904438d07cce7950afa3718a84ac36c10e89e` | no advisory | `jobserver-0.1.33` |
| `generator` | 0.8.17 | `9fea034181078c31c063a33da129bf8e36b8f9fbcf1441f5136e9c627a4c99a4` | not affected (RUSTSEC-2020-0151), not affected (RUSTSEC-2019-0020) | `affinitypool-0.8.0`, `crossbeam-utils-0.8.21` |
| `loom` | 0.7.3 | `f1611ddbf89dc6ae42cfbd51fc207836140130257646eab8d6d2fb16577db2d2` | no advisory | `affinitypool-0.8.0`, `crossbeam-utils-0.8.21` |
| `nix` | 0.28.0 | `ab2156c4fce2f8df6c499cc1c763e4394b7482525bf2a9701c9d79d215f519e4` | not affected (RUSTSEC-2021-0119) | `jobserver-0.1.33` |
| `trybuild` | 1.0.128 | `0bd7cc68bc02c186badf1590aeb00882eb8349d397f952517ffb4d2273d38db1` | no advisory | `affinitypool-0.8.0` |
| `windows-link` | 0.101.0 | `f4e57b2aae53a240c62b65069a63eaf8d5fa747f5d0d8e670c5210a98847bce4` | no advisory | `affinitypool-0.8.0`, `crossbeam-utils-0.8.21` |

### Lockfiles that do not resolve

Offline `generate-lockfile` also locks every optional dependency of the unpacked crate. Three crates name packages for which the local index has no entry. These packages are outside the authorized metadata read, so their versions, checksums and licences are not known.

| corpus crate | optional dependencies | error line |
|---|---|---|
| `cfg-if` 1.0.1 | `rustc-std-workspace-core` ^1.0.0 | `error: no matching package named \`rustc-std-workspace-core\` found` |
| `itoa` 1.0.6 | `no-panic` ^0.1 | `error: no matching package named \`no-panic\` found` |
| `unicode-width` 0.1.10 | `compiler_builtins` ^0.1, `rustc-std-workspace-core` ^1.0, `rustc-std-workspace-std` ^1.0 | `error: no matching package named \`compiler_builtins\` found` |

`itoa` is the only corpus crate with `generate.abi-i128`, so S0 cannot close without its lockfile.

### Corpus crates

Copied to `crates/gate/corpus/crates/<name>-<version>.crate`. Each cache file and each copy has the listed SHA-256. `crates/gate/corpus/generated/seeds.txt` holds the seeds 0 to 4095.

| crate | version | licence | SHA-256 | advisory result |
|---|---|---|---|---|
| `cfg-if` | 1.0.1 | MIT OR Apache-2.0 | `9555578bc9e57714c812a1f84e4fc5b4d21fcb063490c624de019f7464c91268` | no advisory |
| `scopeguard` | 1.1.0 | MIT/Apache-2.0 | `d29ab0c6d3fc0ee92fe66e2d99f700eab17a8d57d1c1d3b748380fb20baa78cd` | no advisory |
| `strsim` | 0.10.0 | MIT | `73473c0e59e6d5812c5dfe2a064a6444949f089e20eec9a2e5506596494e4623` | no advisory |
| `utf8parse` | 0.2.0 | Apache-2.0 OR MIT | `936e4b492acfd135421d8dca4b1aa80a7bfc26e702ef3af710e0752684df5372` | no advisory |
| `indenter` | 0.3.3 | MIT OR Apache-2.0 | `ce23b50ad8242c51a442f3ff322d56b02f08852c77e4c0b4d3fd684abc89c683` | no advisory |
| `itoa` | 1.0.6 | MIT OR Apache-2.0 | `453ad9f582a441959e5f0d088b02ce04cfe8d51a8eaf077f12ac6d3e94164ca6` | no advisory |
| `unicode-width` | 0.1.10 | MIT/Apache-2.0 | `c0edd1e5b14653f783770bce4a4dabb4a5108a5370a5f5d8cfe8710c361f6c8b` | no advisory |
| `static_assertions` | 1.1.0 | MIT OR Apache-2.0 | `a2eb9349b6444b326872e140eb1cf5e7c522154d69e7a0ffb0fb81c06b37543f` | no advisory |
| `futures-core` | 0.3.32 | MIT OR Apache-2.0 | `7e3450815272ef58cec6d564423f6e755e25379b217b0bc688e295ba24df6b1d` | no advisory |
| `futures-executor` | 0.3.34 | MIT OR Apache-2.0 | `031b47cf1a3c6cc8bc2fc76cd437f521619387907d469316e7c0bc278f1f5432` | no advisory |
| `ppv-lite86` | 0.2.21 | MIT OR Apache-2.0 | `85eae3c4ed2f50dcfe72643da4befc30deadb458a9b590d720cde2f2b1e97da9` | no advisory |
| `crossbeam-utils` | 0.8.21 | MIT OR Apache-2.0 | `d0a5c400df2834b80a4c3327b3aad3a4c4cd4de0629063962b03235697506a28` | not affected (RUSTSEC-2022-0041, unsound) |
| `jobserver` | 0.1.33 | MIT OR Apache-2.0 | `38f262f097c174adebe41eb73d66ae9c06b2844fb0da69969647bbddd9b0538a` | no advisory |
| `affinitypool` | 0.8.0 | MIT/Apache-2.0 | `a487a26c23775316bc010e9425fd7cf046c384ab37efbb2cfd4ba87a58f68c6d` | no advisory |

### Second authorization and fetch

On 2026-12-22 the owner authorized (1) the fetch of exactly `nix` 0.28.0, `trybuild` 1.0.128, `loom` 0.7.3, `cfg_aliases` 0.1.1, `generator` 0.8.17 and `windows-link` 0.101.0, archives and index entries, into the real registry cache, and (2) a metadata-only read of the index entries for the closures of `no-panic`, `rustc-std-workspace-core`, `rustc-std-workspace-std` and `compiler_builtins`, with no archive.

Fetch (1) is done. Each archive has the SHA-256 listed above. Their licences, read from the archives before any build, are all on the allow-list: `nix`, `loom` and `cfg_aliases` MIT; `generator` MIT/Apache-2.0; `trybuild` and `windows-link` MIT OR Apache-2.0. After it, offline `generate-lockfile` succeeds for 11 of the 14 crates, and all 148 locked name and version pairs are cached.

Read (2) is done, on 2026-12-22, with a private `CARGO_HOME` that stored no `.crate` file. It resolved 8 packages. `proc-macro2` 1.0.107, `quote` 1.0.47, `syn` 3.0.10 and `unicode-ident` 1.0.27 are cached. None of the 8 has an advisory in the snapshot.

### Further fetch list, not yet authorized

The licences of these four are not known until their archives are read.

| crate | version | SHA-256 in the index | needed by |
|---|---|---|---|
| `compiler_builtins` | 0.1.160 | `6376049cfa92c0aa8b9ac95fae22184b981c658208d4ed8a1dc553cd83612895` | `unicode-width` |
| `no-panic` | 0.1.37 | `fc80370b4544f28ffa317e3c3474ee3ecbfe269196c01ae657d9f837a7d944a1` | `itoa` |
| `rustc-std-workspace-core` | 1.0.1 | `aa9c45b374136f52f2d6311062c7146bff20fec063c3f5d46a410bd937746955` | `cfg-if`, `unicode-width` |
| `rustc-std-workspace-std` | 1.0.1 | `aba676a20abe46e5b0f1b0deae474aaaf31407e6c71147159890574599da04ef` | `unicode-width` |

### Corpus dependency inventory

The owner authorized the fetch of the further four on 2026-12-22. Their SHA-256 values matched. Licences: `compiler_builtins` MIT AND Apache-2.0 WITH LLVM-exception AND (MIT OR Apache-2.0), `no-panic` MIT OR Apache-2.0, both `rustc-std-workspace-*` MIT/Apache-2.0.

All 14 lockfiles in `crates/gate/corpus/locks/` were then generated offline, and `cargo --offline vendor` filled `crates/gate/corpus/vendor/`. The union of the external packages of the lockfiles and the vendored packages have equal keys and checksums. Each licence is on the allow-list. Advisory results are of 2026-12-22 against the snapshot named under Selection. This replaces the unresolved and pending lists above.

| crate | version | licence | advisory result | SHA-256 |
|---|---|---|---|---|
| `aho-corasick` | 1.1.5 | Unlicense OR MIT | no advisory | `c982642fa9e8606056828ee9a8505737230110bb1099153c79efe865c59d12ba` |
| `alloca` | 0.4.0 | MIT | no advisory | `e5a7d05ea6aea7e9e64d25b9156ba2fee3fdd659e34e41063cd2fc7cd020d7f4` |
| `anes` | 0.1.6 | MIT OR Apache-2.0 | no advisory | `4b46cbb362ab8752921c97e041f5e366ee6297bd428a31275b9fcf1e380f7299` |
| `anstyle` | 1.0.15 | MIT OR Apache-2.0 | no advisory | `6c7a9e344b352bef7873e51ff425c2f90d5aa2a252db2b84289c93ff30beb3d7` |
| `arc-swap` | 1.9.5 | MIT OR Apache-2.0 | not affected (RUSTSEC-2020-0091) | `84a22b5d51209f6de83d37a0b33d320acb8da88823e42a94c075140708f032a5` |
| `async-channel` | 2.5.0 | Apache-2.0 OR MIT | no advisory | `924ed96dd52d1b75e9c1a3e6275715fd320f5f9439fb5a4a11fa51f4221158d2` |
| `async-task` | 4.8.0 | Apache-2.0 OR MIT | no advisory | `ba73fde82d895a41b0f864a3657264424d9804474e343edc5ca2a4a804218736` |
| `atomic-waker` | 1.1.2 | Apache-2.0 OR MIT | no advisory | `1505bd5d3d116872e7271a6d4e16d81d0c8570876c8de68093a09ac269d8aac0` |
| `autocfg` | 1.5.2 | Apache-2.0 OR MIT | no advisory | `107d767ae7f210ff0fc54d5c3a5b82d419af40bac5d038cc0a8a85c1c9720d0c` |
| `bitflags` | 2.13.2 | MIT OR Apache-2.0 | no advisory | `3ded4057c258ba199e2d26386d3af3780957ecaee6c4ef4041c6b4b8b97c0b06` |
| `blocking` | 1.7.0 | Apache-2.0 OR MIT | no advisory | `a70e4329df6cb94385eed412ec92375c3cdd8a6e502493d1229b6414e4036dfa` |
| `bumpalo` | 3.20.4 | MIT OR Apache-2.0 | not affected (RUSTSEC-2022-0078), not affected (RUSTSEC-2020-0006) | `87a0cf66fd1eb2fb7b822cb78370d82303750809bc6ba855f3f58e517d3238db` |
| `cast` | 0.3.0 | MIT OR Apache-2.0 | no advisory | `37b2a672a2cb129a2e41c10b1224bb368f9f37a2b16b612598138befd7b37eb5` |
| `cc` | 1.15.0 | MIT OR Apache-2.0 | no advisory | `6bcc41d6ea6a5a81790848dd0b869637a838ca83a3947105d9d9e415cb25f915` |
| `cfg-if` | 1.0.5 | MIT OR Apache-2.0 | no advisory | `4e7648175b45a9a48536d676f68d918270699102aa8dab5496df06904c914600` |
| `cfg_aliases` | 0.1.1 | MIT | no advisory | `fd16c4719339c4530435d38e511904438d07cce7950afa3718a84ac36c10e89e` |
| `ciborium` | 0.2.2 | Apache-2.0 | no advisory | `42e69ffd6f0917f5c029256a24d0161db17cea3997d185db0d35926308770f0e` |
| `ciborium-io` | 0.2.2 | Apache-2.0 | no advisory | `05afea1e0a06c9be33d539b876f1ce3692f4afea2cb41f740e7743225ed1c757` |
| `ciborium-ll` | 0.2.2 | Apache-2.0 | no advisory | `57663b653d948a338bfb3eeba9bb2fd5fcfaecb9e199e87e1eda4d9e8b240fd9` |
| `clap` | 4.6.10 | MIT OR Apache-2.0 | no advisory | `50066ca966813ca8957ee15361752f19424a8ff620dbe9c8993d9f99d99b04b3` |
| `clap_builder` | 4.6.10 | MIT OR Apache-2.0 | no advisory | `a0ed97c96ef4efb3cc84e09fa388df4463e7cc3224ec38d7b1d9e45749333590` |
| `clap_lex` | 1.1.2 | MIT OR Apache-2.0 | no advisory | `e0921b3876b3a1df8a1c9f912e7f94342458022c2e84288015893d83c4d62a79` |
| `compiler_builtins` | 0.1.160 | MIT AND Apache-2.0 WITH LLVM-exception AND (MIT OR Apache-2.0) | no advisory | `6376049cfa92c0aa8b9ac95fae22184b981c658208d4ed8a1dc553cd83612895` |
| `concurrent-queue` | 2.5.0 | Apache-2.0 OR MIT | no advisory | `4ca0197aee26d1ae37445ee532fefce43251d24cc7c166799f4d46817f1d3973` |
| `criterion` | 0.8.2 | Apache-2.0 OR MIT | no advisory | `950046b2aa2492f9a536f5f4f9a3de7b9e2476e575e05bd6c333371add4d98f3` |
| `criterion-plot` | 0.8.2 | Apache-2.0 OR MIT | no advisory | `d8d80a2f4f5b554395e47b5d8305bc3d27813bacb73493eb1001e8f76dae29ea` |
| `crossbeam-deque` | 0.8.8 | MIT OR Apache-2.0 | not affected (RUSTSEC-2021-0093) | `622f3fc73690be383c7214310406f28a90e6edeadc3cea882f9d71e495b9711a` |
| `crossbeam-epoch` | 0.9.21 | MIT OR Apache-2.0 | not affected (RUSTSEC-2026-0204) | `dc74980687109a3b14c72fd458107bf0baa1da1a1a805e178d15501ba9b86d9d` |
| `crossbeam-utils` | 0.8.23 | MIT OR Apache-2.0 | not affected (RUSTSEC-2022-0041) | `a31eee39dddec8330830986fcd7625edb5a24ec90ea038215273bbc3adb08ac6` |
| `crunchy` | 0.2.4 | MIT | no advisory | `460fbee9c2c2f33933d720630a6a0bac33ba7053db5344fac858d4b8952d77d5` |
| `either` | 1.19.0 | MIT OR Apache-2.0 | no advisory | `0e9c71c2167ca323c882b99918929403426e2373ea17242ff5653e0d5e1058be` |
| `equivalent` | 1.0.3 | Apache-2.0 OR MIT | no advisory | `00d174d5400e5e8fd687ad1049e2f578285fa914201b1af7e8b112a4546bd826` |
| `errno` | 0.3.15 | MIT OR Apache-2.0 | no advisory | `e35d6e78f4cebb90e51d543db8fe41528851d6deeef6ef21ebd4bfdc1e784776` |
| `event-listener` | 5.4.2 | Apache-2.0 OR MIT | not affected (RUSTSEC-2026-0221) | `5a23add41df1562121a9393cb065eab5146a1242410f23a644851e90cfd669d2` |
| `event-listener-strategy` | 0.5.4 | Apache-2.0 OR MIT | no advisory | `8be9f3dfaaffdae2972880079a491a1a8bb7cbed0b8dd7a347f668b4150a3b93` |
| `fastrand` | 2.5.0 | Apache-2.0 OR MIT | no advisory | `da7c62ceae207dd37ea5b845da6a0696c799f85e97da1ab5b7910be3c1c80223` |
| `find-msvc-tools` | 0.1.18 | MIT OR Apache-2.0 | no advisory | `4bdf85a5bc8b49a7a104626cda0d7687a65acf630529b5486b88f92a0d1160c1` |
| `futures-core` | 0.3.34 | MIT OR Apache-2.0 | no advisory | `92d699e522242e69e3003b94ecc1f960f3a5e015aa7c5d7486e65ad01dd94f5e` |
| `futures-io` | 0.3.34 | MIT OR Apache-2.0 | no advisory | `53c0fa8157de1303bfffdaa1cc2a673bfffb60102f76b0ef4441659124373fed` |
| `futures-lite` | 2.6.1 | Apache-2.0 OR MIT | no advisory | `f78e10609fe0e0b3f4157ffab1876319b5b0db102a2c60dc4626306dc46b44ad` |
| `futures-task` | 0.3.34 | MIT OR Apache-2.0 | not affected (RUSTSEC-2020-0060), not affected (RUSTSEC-2020-0061) | `cd417de3d1d015fc3bfd2b1ea46dfc7bab72ef86f1cc7cc9c78e728b34a6d1fd` |
| `futures-util` | 0.3.34 | MIT OR Apache-2.0 | not affected (RUSTSEC-2020-0062), not affected (RUSTSEC-2020-0059) | `0d50a92467f8ba5dd6e3ee5d4bd04d73ab2e4e1c44474a0674821dfce14b79bc` |
| `generator` | 0.8.17 | MIT/Apache-2.0 | not affected (RUSTSEC-2020-0151), not affected (RUSTSEC-2019-0020) | `9fea034181078c31c063a33da129bf8e36b8f9fbcf1441f5136e9c627a4c99a4` |
| `getrandom` | 0.2.17 | MIT OR Apache-2.0 | no advisory | `ff2abc00be7fca6ebc474524697ae276ad847ad0a6b3faa4bcb027e9a4614ad0` |
| `getrandom` | 0.3.4 | MIT OR Apache-2.0 | no advisory | `899def5c37c4fd7b2664648c28120ecec138e4d395b459e5ca34f9cce2dd77fd` |
| `getrandom` | 0.4.4 | MIT OR Apache-2.0 | no advisory | `5f75376cdd048a779756122d303fbc591883b726d51683b0d6f681990d188f3f` |
| `glob` | 0.3.4 | MIT OR Apache-2.0 | no advisory | `e4eba85ea1d0a966a983acd07deee566e67395d2d96b6fb39e62b5a833f1eb0b` |
| `half` | 2.7.1 | MIT OR Apache-2.0 | no advisory | `6ea2d84b969582b4b1864a92dc5d27cd2b77b622a8d79306834f1be5ba20d84b` |
| `hashbrown` | 0.17.2 | MIT OR Apache-2.0 | not affected (RUSTSEC-2024-0402) | `735eaa21a6a5ffb2e84362faaeb90c05ba8e19797ca30428478cb6ea3a4921bc` |
| `hermit-abi` | 0.5.3 | MIT OR Apache-2.0 | no advisory | `e17592d60ebacc7d5e169f4663c5f84f9161cc90328abcfe8456f41e4dfcb284` |
| `indexmap` | 2.15.0 | Apache-2.0 OR MIT | no advisory | `79f7d9f3c5adb32b20c91a75e49ba642d67cf8a0c3df7432e685f2bfefa14b78` |
| `itertools` | 0.13.0 | MIT OR Apache-2.0 | no advisory | `413ee7dfc52ee1a4949ceeb7dbc8a33f2d6c088194d9f922fb8318faf1f01186` |
| `itoa` | 1.0.19 | MIT OR Apache-2.0 | no advisory | `3bd1574e617a9a6c1f8f8181bd7e841e1f20e4277607ef28945765188d6284d4` |
| `js-sys` | 0.3.107 | MIT OR Apache-2.0 | no advisory | `8dc09d2154098bbf4ef54eab6b117a3c24cbbffe94046b16ee6d6d4510584d3a` |
| `lazy_static` | 1.5.1 | MIT OR Apache-2.0 | no advisory | `20870f649af7073d53e38067b2a84312175d56ea15217e1b15bc83506ec50afb` |
| `libc` | 0.2.192 | MIT OR Apache-2.0 | no advisory | `8cccbe505377e09edd634cc071be482879f2a2c6e8503a71693da34dba924308` |
| `linux-raw-sys` | 0.12.1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | no advisory | `32a66949e030da00e8c7d4434b251670a91556f4144941d37452769c25d58a53` |
| `lock_api` | 0.4.14 | MIT OR Apache-2.0 | not affected (RUSTSEC-2020-0070) | `224399e74b87b5f3557511d98dff8b14089b3dadafcab6bb93eab67d3aace965` |
| `log` | 0.4.35 | MIT OR Apache-2.0 | no advisory | `5d15f86d12da44cd8d4ec3c73984537eb7f4cadcb9776a575a0a8a05ca11005c` |
| `loom` | 0.7.3 | MIT | no advisory | `f1611ddbf89dc6ae42cfbd51fc207836140130257646eab8d6d2fb16577db2d2` |
| `matchers` | 0.2.0 | MIT | no advisory | `d1525a2a28c7f4fa0fc98bb91ae755d1e2d1505079e05539e35bc876b5d65ae9` |
| `memchr` | 2.8.4 | Unlicense OR MIT | no advisory | `4566d79b1fa17cb1520b5ec00f8d8865b2121b8e2e27a6ebbac504f45d86eb36` |
| `nix` | 0.28.0 | MIT | not affected (RUSTSEC-2021-0119) | `ab2156c4fce2f8df6c499cc1c763e4394b7482525bf2a9701c9d79d215f519e4` |
| `no-panic` | 0.1.37 | MIT OR Apache-2.0 | no advisory | `fc80370b4544f28ffa317e3c3474ee3ecbfe269196c01ae657d9f837a7d944a1` |
| `nu-ansi-term` | 0.50.3 | MIT | no advisory | `7957b9740744892f114936ab4a57b3f487491bbeafaf8083688b16841a4240e5` |
| `num-traits` | 0.2.19 | MIT OR Apache-2.0 | no advisory | `071dfc062690e90b734c0b2273ce72ad0ffa95f0c74596bc250dcfd960262841` |
| `num_cpus` | 1.17.0 | MIT OR Apache-2.0 | no advisory | `91df4bbde75afed763b708b7eee1e8e7651e02d97f6d5dd763e89367e957b23b` |
| `once_cell` | 1.21.4 | MIT OR Apache-2.0 | not affected (RUSTSEC-2019-0017) | `9f7c3e4beb33f85d45ae3e3a1792185706c8e16d043238c593331cc7cd313b50` |
| `oorandom` | 11.1.5 | MIT | no advisory | `d6790f58c7ff633d8771f42965289203411a5e5c68388703c06e14f24770b41e` |
| `page_size` | 0.6.0 | MIT/Apache-2.0 | no advisory | `30d5b2194ed13191c1999ae0704b7839fb18384fa22e49b57eeaa97d79ce40da` |
| `parking` | 2.2.1 | Apache-2.0 OR MIT | no advisory | `f38d5652c16fde515bb1ecef450ab0f6a219d619a7274976324d5e377f7dceba` |
| `parking_lot` | 0.12.5 | MIT OR Apache-2.0 | no advisory | `93857453250e3077bd71ff98b6a65ea6621a19bb0f559a85248955ac12c45a1a` |
| `parking_lot_core` | 0.9.12 | MIT OR Apache-2.0 | no advisory | `2621685985a2ebf1c516881c026032ac7deafcda1a2c9b7850dc81e3dfcb64c1` |
| `pin-project-lite` | 0.2.19 | Apache-2.0 OR MIT | no advisory | `f120c8d5021b34abd2f2ffd7ee96687cbcd6c54a3e68d86b6169f4a5cd480ffe` |
| `piper` | 0.2.5 | MIT OR Apache-2.0 | no advisory | `c835479a4443ded371d6c535cbfd8d31ad92c5d23ae9770a61bc155e4992a3c1` |
| `plotters` | 0.3.7 | MIT | no advisory | `5aeb6f403d7a4911efb1e33402027fc44f29b5bf6def3effcc22d7bb75f2b747` |
| `plotters-backend` | 0.3.7 | MIT | no advisory | `df42e13c12958a16b3f7f4386b9ab1f3e7933914ecea48da7139435263a4172a` |
| `plotters-svg` | 0.3.7 | MIT | no advisory | `51bae2ac328883f7acdfea3d66a7c35751187f870bc81f94563733a154d7a670` |
| `portable-atomic` | 1.15.0 | Apache-2.0 OR MIT | no advisory | `05c8b63e8d9609db387f0324918f81d68fe27748f084ef092fb35954d0539a85` |
| `ppv-lite86` | 0.2.21 | MIT OR Apache-2.0 | no advisory | `85eae3c4ed2f50dcfe72643da4befc30deadb458a9b590d720cde2f2b1e97da9` |
| `proc-macro2` | 1.0.107 | MIT OR Apache-2.0 | no advisory | `985e7ec9bb745e6ce6535b544d84d6cd6f7ad8bd711c398938ae983b91a766d9` |
| `quote` | 1.0.47 | MIT OR Apache-2.0 | no advisory | `1fbf4db142a473a8d80c26bbf18454ed458bf8d26c8219c331daecfdbd079001` |
| `r-efi` | 5.3.0 | MIT OR Apache-2.0 OR LGPL-2.1-or-later | no advisory | `69cdb34c158ceb288df11e18b4bd39de994f6657d83847bdffdbd7f346754b0f` |
| `r-efi` | 7.2.0 | MIT OR Apache-2.0 OR LGPL-2.1-or-later | no advisory | `985ede7b27e96936c369ba18787c9178af0ef38d130792fc88e936242a7071c4` |
| `rand` | 0.8.8 | MIT OR Apache-2.0 | not affected (RUSTSEC-2026-0097) | `e058c7de0b26af77780c769414d6257830bb240f3c38477dbc2c16e5f54d6d4c` |
| `rand_chacha` | 0.3.1 | MIT OR Apache-2.0 | no advisory | `e6c10a63a0fa32252be49d21e7709d4d4baf8d231c2dbce1eaa8141b9b127d88` |
| `rand_core` | 0.6.4 | MIT OR Apache-2.0 | not affected (RUSTSEC-2021-0023), not affected (RUSTSEC-2019-0035) | `ec0be4795e2f6a28069bec0b5ff3e2ac9bafc99e6a9a7dc3547996c5c816922c` |
| `rayon` | 1.12.0 | MIT OR Apache-2.0 | no advisory | `fb39b166781f92d482534ef4b4b1b2568f42613b53e5b6c160e24cfbfa30926d` |
| `rayon-core` | 1.13.0 | MIT OR Apache-2.0 | no advisory | `22e18b0f0062d30d4230b2e85ff77fdfe4326feb054b9783a3460d8435c8ab91` |
| `redox_syscall` | 0.5.18 | MIT | no advisory | `ed2bf2547551a7053d6fdfafda3f938979645c44812fbfcda098faae3f1a362d` |
| `regex` | 1.13.2 | MIT OR Apache-2.0 | not affected (RUSTSEC-2022-0013) | `9807af0e638c12e753aa1b4e601791bf2a8f71274023c8bbeec12fc149950857` |
| `regex-automata` | 0.4.19 | MIT OR Apache-2.0 | no advisory | `41d60ef07df457506a0a1a2073112eb4aae5733dbd2813c3da77d1b0fd441158` |
| `regex-syntax` | 0.8.12 | MIT OR Apache-2.0 | no advisory | `d902046e6a28a1e4c3cab97258a0ce11e994903f01c2d97a9447a0b3df85f4f6` |
| `rustc-std-workspace-core` | 1.0.1 | MIT/Apache-2.0 | no advisory | `aa9c45b374136f52f2d6311062c7146bff20fec063c3f5d46a410bd937746955` |
| `rustc-std-workspace-std` | 1.0.1 | MIT/Apache-2.0 | no advisory | `aba676a20abe46e5b0f1b0deae474aaaf31407e6c71147159890574599da04ef` |
| `rustix` | 1.1.6 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | not affected (RUSTSEC-2026-0486) | `e5e76742e5294153d4dde1207dbec5bdd81eef6fabdc0d2118babadabfd858aa` |
| `rustversion` | 1.0.23 | MIT OR Apache-2.0 | no advisory | `cf54715a573b99ac80df0bc206da022bcd442c974952c7b9720069370852e21f` |
| `same-file` | 1.0.6 | Unlicense/MIT | no advisory | `93fc1dc3aaa9bfed95e02e6eadabb4baf7e3078b0bd1b4d7b6b0b68378900502` |
| `scoped-tls` | 1.0.1 | MIT/Apache-2.0 | no advisory | `e1cf6437eb19a8f4a6cc0f7dca544973b0b78843adbfeb3683d1a94a0024a294` |
| `scopeguard` | 1.2.0 | MIT OR Apache-2.0 | no advisory | `94143f37725109f92c262ed2cf5e59bce7498c01bcc1502d7b9afe439a4e9f49` |
| `serde` | 1.0.230 | MIT OR Apache-2.0 | no advisory | `8437a8b4601ee770ce0c773480d21c760ee62f8fd64acfa662c4ab70a984f7a9` |
| `serde_core` | 1.0.230 | MIT OR Apache-2.0 | no advisory | `10d1b8f4d9b0d838d1d99669695e4f1624eee663c864b8082bf19e9ee97d9d28` |
| `serde_derive` | 1.0.230 | MIT OR Apache-2.0 | no advisory | `b0ae7ca74a3d1f19b1f0505dd53c9be96d8f4b54175516764124da7422cfb85e` |
| `serde_json` | 1.0.157 | MIT OR Apache-2.0 | not affected (RUSTSEC-2026-0650), not affected (RUSTSEC-2026-0649), not affected (RUSTSEC-2026-0659) | `debc07d7854b58dfc9e9b75c1ed833dbc8fa7e5a1458fc0c7e33d217567eb9cc` |
| `serde_spanned` | 1.1.3 | MIT OR Apache-2.0 | no advisory | `9c187e0a369471c550af028cba56d4f4fa2a489ad28151ae95a4d340a2a8b782` |
| `sharded-slab` | 0.1.7 | MIT | no advisory | `f40ca3c46823713e0d4209592e8d6e826aa57e928f09752619fc696c499637f6` |
| `shlex` | 2.0.1 | MIT OR Apache-2.0 | not affected (RUSTSEC-2024-0006) | `f8fadd59c855ef2080decdef8ff161eb6661b86933c9d82e5ba29dc602a55aba` |
| `slab` | 0.4.12 | MIT | not affected (RUSTSEC-2025-0047) | `0c790de23124f9ab44544d7ac05d60440adc586479ce501c1d6d7da3cd8c9cf5` |
| `smallvec` | 1.16.7 | MIT OR Apache-2.0 | not affected (RUSTSEC-2019-0012), not affected (RUSTSEC-2018-0003), not affected (RUSTSEC-2019-0009), not affected (RUSTSEC-2018-0018), not affected (RUSTSEC-2021-0003) | `a45c9b37f353e2af7d6d19bee9af91fb0c46dec0cdf92fa014e882ee916cb56b` |
| `syn` | 2.0.119 | MIT OR Apache-2.0 | no advisory | `872831b642d1a07999a962a351ed35b955ea2cfc8f3862091e2a240a84f17297` |
| `syn` | 3.0.10 | MIT OR Apache-2.0 | no advisory | `4ae9ccbea3a7b0b09443036490c8f34a8b1b760fd345e5c0dae0aac718faea79` |
| `target-tuple` | 1.0.2 | MIT OR Apache-2.0 | no advisory | `876fef147edbcbddc8ac5cbbba92c7b86519e314e86638596c09673b2ed01e7f` |
| `tempfile` | 3.27.0 | MIT OR Apache-2.0 | no advisory | `32497e9a4c7b38532efcdebeef879707aa9f794296a4f0244f6f69e9bc8574bd` |
| `termcolor` | 1.4.1 | Unlicense OR MIT | no advisory | `06794f8f6c5c898b3275aebefa6b8a1cb24cd2c6c79397ab15774837a0bc5755` |
| `thiserror` | 2.0.21 | MIT OR Apache-2.0 | no advisory | `09e52cb86a36cede5cb101bf8908837b3e4c6e5e59fe7fd85c23fb56200d189e` |
| `thiserror-impl` | 2.0.21 | MIT OR Apache-2.0 | no advisory | `fe5197923287db20a58125f0bc85c062f7f2c892de97b18c356f9efb14b28524` |
| `thread_local` | 1.1.10 | MIT OR Apache-2.0 | not affected (RUSTSEC-2022-0006) | `1ad99c4c6d32803332c548b1af0540b357b3f5fc0be8f6c6bfe8b2e6ae784070` |
| `threadpool` | 1.8.1 | MIT/Apache-2.0 | no advisory | `d050e60b33d41c19108b32cea32164033a9013fe3b46cbd4457559bfbf77afaa` |
| `tinytemplate` | 1.2.1 | Apache-2.0 OR MIT | no advisory | `be4d6b5f19ff7664e8c98d03e2139cb510db9b0a60b55f8e8709b689d939b6bc` |
| `tokio` | 1.55.0 | MIT | not affected (RUSTSEC-2023-0001), not affected (RUSTSEC-2025-0023), not affected (RUSTSEC-2021-0124), not affected (RUSTSEC-2023-0005), not affected (RUSTSEC-2026-0386), not affected (RUSTSEC-2021-0072), not affected (RUSTSEC-2026-0384) | `ecb21a858e7bdbe77dd1bc4a733743458aa1264d26f127ee7de297c57de2af1e` |
| `tokio-macros` | 2.7.2 | MIT | no advisory | `78773a2a397f451582ce068015985c33193cf6dea8b74d2a639fe457b2f07b0e` |
| `toml` | 1.2.3+spec-1.1.0 | MIT OR Apache-2.0 | no advisory | `26b1f26e9485c1fa43ee89fe76e9f3fb9e2e52bb227f8594b4d687496b83d073` |
| `toml_datetime` | 1.1.3+spec-1.1.0 | MIT OR Apache-2.0 | no advisory | `173f25c883cd2176a2d8212155638c0a60d484a9d84546d270866f40f56b6e49` |
| `toml_parser` | 1.1.7+spec-1.1.0 | MIT OR Apache-2.0 | no advisory | `0bb28d6e049a9766c3bd91a8326e6179f5b132dec87906bb97018ef7a2f3431a` |
| `toml_writer` | 1.2.0+spec-1.1.0 | MIT OR Apache-2.0 | no advisory | `009dbb7700f11c55ef83aebbe4c0e9cf1f1ac0844bd8d6f00dc38f302026e13a` |
| `tracing` | 0.1.44 | MIT | not affected (RUSTSEC-2023-0078) | `63e71662fa4b2a2c3a26f570f037eb95bb1f85397f3cd8076caed2f026a6d100` |
| `tracing-core` | 0.1.37 | MIT | no advisory | `35ce68ad442924d0ecb5b35745e9f6c4acff2825ebb76cfccafacef9eed5315f` |
| `tracing-log` | 0.2.0 | MIT | no advisory | `ee855f1f400bd0e5c02d150ae5de3840039a3f54b025156404e34c23c03f47c3` |
| `tracing-subscriber` | 0.3.24 | MIT | not affected (RUSTSEC-2025-0055) | `9e98ad6ef3fc67ef03a0d0907ced80cb96de58862a9bcca4cb7b97405178c213` |
| `trybuild` | 1.0.128 | MIT OR Apache-2.0 | no advisory | `0bd7cc68bc02c186badf1590aeb00882eb8349d397f952517ffb4d2273d38db1` |
| `unicode-ident` | 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 | no advisory | `a2c754d6c33795a1c324727428e5a7dedb5b06195f9890bdbcba760d3e246563` |
| `valuable` | 0.1.1 | MIT | no advisory | `ba73ea9cf16a25df0c8caa16c51acb937d5712a8429db78a3ee29d5dcacd3a65` |
| `walkdir` | 2.5.1 | Unlicense/MIT | no advisory | `b42e295b7452c4604982280d8586001fcad9b8b201cac67bca9771e7a7475403` |
| `wasi` | 0.11.1+wasi-snapshot-preview1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | no advisory | `ccf3ec651a847eb01de73ccad15eb7d99f80485de043efb2f370cd654f4ea44b` |
| `wasip2` | 1.0.4+wasi-0.2.12 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | no advisory | `b67efb37e106e55ce722a510d6b5f9c17f083e5fc79afc2badeb12cc313d9487` |
| `wasm-bindgen` | 0.2.130 | MIT OR Apache-2.0 | no advisory | `a0181c14ddd6c7b8b0b0132a5f1ea2f32be0d893cd3ea97b6e3b28886b8a3d1c` |
| `wasm-bindgen-macro` | 0.2.130 | MIT OR Apache-2.0 | no advisory | `6e931a02a39abdbf66966fc35902b5ed58344750a70885bed4ebb3d8eaf28ed9` |
| `wasm-bindgen-macro-support` | 0.2.130 | MIT OR Apache-2.0 | no advisory | `2ca4b54280e455bd831e33a6b8e734baf432fe63fbc35c42ac14ce67a043a53a` |
| `wasm-bindgen-shared` | 0.2.130 | MIT OR Apache-2.0 | no advisory | `3b1f9c3798725016c6ee5f2f57869ec0831e8bbc0ab0310a86e787e97f41389e` |
| `web-sys` | 0.3.107 | MIT OR Apache-2.0 | no advisory | `d7d179596ff5ec0f6de4db64d54011bde6289cc49603d3a6e4ce3f329207ab88` |
| `winapi` | 0.3.9 | MIT/Apache-2.0 | no advisory | `5c839a674fcd7a98952e593242ea400abe93992746761e38641405d28b00f419` |
| `winapi-i686-pc-windows-gnu` | 0.4.0 | MIT/Apache-2.0 | no advisory | `ac3b87c63620426dd9b991e5ce0329eff545bccbbb34f3be09ff6fb6ab51b7b6` |
| `winapi-util` | 0.1.11 | Unlicense OR MIT | no advisory | `c2a7b1c03c876122aa43f3020e6c3c3ee5c05081c9a00739faf7503aeba10d22` |
| `winapi-x86_64-pc-windows-gnu` | 0.4.0 | MIT/Apache-2.0 | no advisory | `712e227841d057c1ee1cd2fb22fa7e5a5461ae8e48fa2ca79ec42cfc1931183f` |
| `windows-link` | 0.101.0 | MIT OR Apache-2.0 | no advisory | `f4e57b2aae53a240c62b65069a63eaf8d5fa747f5d0d8e670c5210a98847bce4` |
| `windows-link` | 0.2.1 | MIT OR Apache-2.0 | no advisory | `f0805222e57f7521d6a62e36fa9163bc891acd422f971defe97d64e70d0a4fe5` |
| `windows-sys` | 0.61.2 | MIT OR Apache-2.0 | no advisory | `ae137229bcbd6cdf0f7b80a31df61766145077ddf49416a728b02cb3921ff3fc` |
| `winnow` | 1.0.5 | MIT | no advisory | `8c3b93199df0ab874cdf0c6a94f0a0dc3423fe41f1cafb62b8bd7b1deb277aef` |
| `wit-bindgen` | 0.57.1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | no advisory | `1ebf944e87a7c253233ad6766e082e3cd714b5d03812acc24c318f549614536e` |
| `zerocopy` | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT | not affected (RUSTSEC-2023-0074) | `cba8a86aee14fc8cc6c208af60854b3d4ab7185a9a369a12c648faa2716ff42a` |
| `zerocopy-derive` | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT | no advisory | `f89bca3b96ceb3cfcb4572790402f977442270d252b9a8504ebc258760c55f94` |
| `zmij` | 1.0.23 | MIT | no advisory | `29666d0abbfad1e3dc4dcf6144730dd3a3ab225bbbdac83319345b1b44ccfc1b` |

### Reference run

On 2026-12-23 `gate corpus reference crates/gate/corpus/manifest.json crates` ran twice with pinned Cargo, offline. Both runs wrote the same `journal/crates.json`, SHA-256 `926b1488509ee79765423e885c5e95e38d466bdd513e01480bbdc1522f647408`. 13 crates pass. `futures-executor` 0.3.34 is excluded as `reference fails`: its published manifest does not declare the `futures` dev-dependency that `tests/local_pool.rs` imports, so `cargo test --no-run` exits 101. Each capability that the manifest lists keeps at least one crate case without an exclusion.
