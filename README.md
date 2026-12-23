# Crabinary

## 1. Statement

Crabinary is one executable, `crab`, that is a Rust toolchain for
unmodified Cargo projects on Linux x86-64: the pinned rustc 1.100.1 is
the test oracle and the fail-closed fallback, and the product generator
is one library generator behind one seam (D1, D60). [J.R.R. Tolkien]

## 2. Example

The quickstart example lands with delivery stage S1. [Richard Feynman]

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

At delivery stage S0 the shipped grant table holds no rows, so `doctor`
prints no grant line. [Tony Hoare]

## 4. Quick start

The quickstart lands with delivery stage S1: `crab doctor`, then
`crab test` on an unmodified Cargo project. [Richard Feynman]

## 5. Installation

Linux x86-64. Prerequisites, with versions first: rustup with the
pinned toolchain 1.100.1 (see `rust-toolchain.toml`), a `cc` driver,
`readelf`, `timeout`, and `jq` 1.8.2 or later on `PATH`. [Tony Hoare]

## 6. Usage

The commands of the present delivery stage are `crab --help` and
`crab doctor`. A command of a later delivery stage ends with the typed
refusal `NotDelivered` and exit status 101 (D50). [Dieter Rams]

## 7. Documentation

See [docs/](docs/). [David Parnas]

## 8. Contributing

See [CONTRIBUTE.md](CONTRIBUTE.md) and [REVIEW.md](REVIEW.md). [David Parnas]

## 9. Licence

Apache-2.0. [David Parnas]
