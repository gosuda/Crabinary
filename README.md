# Crabinary

## 1. Statement

Crabinary is one executable, `crab`, being built as a Rust toolchain
for unmodified Cargo projects. Its compilation-target contract covers
Windows, macOS, Linux, Android and iOS on x86 and ARM, plus Wasm. Its
host contract covers Windows, macOS and Linux on x86-64 and AArch64.
Linux x86-64 is the bootstrap host and first compilation target; the
full verification gate requires that host. The pinned rustc
1.101.0 is the test oracle and the fail-closed fallback, and the product
generator is one library generator behind one seam (D1, D60, D61).
[J.R.R. Tolkien]

## 2. Example

On an unmodified Cargo project, the quickstart example is:

```
$ crab test
<!-- parent-fill: exact output of `crab test` from the quickstart case after S1 task 21 runs -->
```

`crates/gate/measurements/s1.toml` is the sole source for any timed figure;
no measured value is stated here. [Richard Feynman]

## 3. Present stage

The block below is the standard output of `crab doctor` in the healthy
fixture `crates/gate/cases/doctor_healthy/`, where every check passes.
`gate docs` compares it byte for byte with the run it starts there.
[Edward Tufte]

<!-- crab doctor -->
```
version: ok
component rustc-x86_64-unknown-linux-gnu: ok
component cargo-x86_64-unknown-linux-gnu: ok
component rust-std-x86_64-unknown-linux-gnu: ok
component rustc-dev-x86_64-unknown-linux-gnu: ok
component rust-src: ok
component llvm-tools-preview-x86_64-unknown-linux-gnu: ok
component clippy-preview-x86_64-unknown-linux-gnu: ok
component rustfmt-preview-x86_64-unknown-linux-gnu: ok
component rust-analyzer-preview-x86_64-unknown-linux-gnu: ok
librustc_driver: ok
std: ok
rust-lld: ok
cc: ok
readelf: ok
timeout version: timeout (GNU coreutils) 9.12
readelf version: GNU readelf (GNU Binutils for Ubuntu) 2.47
jq version: jq-1.8.2
```

At delivery stage S1, `doctor` prints one grant line per shipped row
(`granted`/`revoked`/`unbound`) in the shipped grant table. [Tony Hoare]

<!-- parent-fill: the fenced block above must be regenerated from the healthy fixture
`crates/gate/cases/doctor_healthy/` after grant promotion (S1 task 18/21),
because the fenced block above is still the S0 output. -->

## 4. Quick start

Run `crab doctor`, then `crab test` on an unmodified Cargo project. See
[docs/quickstart.md](docs/quickstart.md). The 300 s figure is stated only as
a target, citing `crates/gate/measurements/s1.toml`; no measured value is
stated. [Richard Feynman]

## 5. Installation

The present bootstrap host is Linux x86-64. Prerequisites, with versions
first: rustup with the pinned toolchain 1.101.0 (see
`rust-toolchain.toml`), a `cc` driver, `readelf`, `timeout`, and `jq`
1.8.2 or later on `PATH`. [Tony Hoare]

### macOS development

On Apple Silicon, use the pinned rustup toolchain, Xcode command line tools
(including `cc` and `nm`), GNU `timeout` and `jq` 1.8.2 or later. From the
repository root, build the adapter and executable, then run the product tests.

```sh
./scripts/check linkage
export CRABINARY_ADAPTER_PATH="$PWD/target/adapter/reference_1_100.dylib"
cargo test --workspace --exclude reference_1_100 --exclude gate --all-features --locked --offline
target/debug/crab doctor
```

The linkage check runs the adapter tests before building `crab`. The default
store is `$HOME/Library/Caches/crabinary/store`. The full gate uses Linux
process supervision and `strace`. Host qualification follows [D61](SPEC.md).

## 6. Usage

The commands of the present delivery stage are `crab --help` and
`crab doctor`. A command of a later delivery stage ends with the typed
refusal `NotDelivered` and exit status 101 (D50). [Dieter Rams]

## 7. Documentation

See the documentation below. [David Parnas]

- [docs/quickstart.md](docs/quickstart.md)
- [docs/reference.md](docs/reference.md)
- [docs/howto-reference-code.md](docs/howto-reference-code.md)
- [docs/lanes-and-grants.md](docs/lanes-and-grants.md)
- [docs/](docs/)

## 8. Contributing

See [CONTRIBUTE.md](CONTRIBUTE.md) and [REVIEW.md](REVIEW.md). [David Parnas]

## 9. Licence

Apache-2.0. [David Parnas]
