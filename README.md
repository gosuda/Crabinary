# Crabinary

Crabinary is a proposed Rust compiler and language server. [The design](SPEC.md)
defines the reference conditions and acceptance tests. Work starts with
measurement in section 11. The library currently calculates p95 latency for
one condition with at least 100 observations.

## Start developing

Install [rustup](https://rustup.rs/), a native C linker, [sloplint v0.2.0](https://github.com/gosuda/sloplint/releases/tag/v0.2.0) on `PATH` (for example in `$HOME/.local/bin`), and `tlc` from [TLA+ v1.7.4](https://github.com/tlaplus/tlaplus/releases/tag/v1.7.4) with a Java runtime when `models/*.tla` files are present. From the repository root, run the following commands. Rustup selects Rust 1.100.1 with Clippy, rustfmt, `llvm-tools-preview`, `rustc-dev`, and `rust-analyzer`. The first run downloads missing components.

```sh
./scripts/check
git config --local core.hooksPath .githooks
```

The second command selects the tracked pre-commit hook for this clone.
If you use a custom hook, call `./scripts/check` from it instead.
The hook checks the working tree. CI checks the submitted revision.
Stable rustfmt skips the nightly-only import grouping settings with warnings.

Run `cargo test --locked --workspace --lib --bins --all-features` for the unit tests. For the five [SPEC.md](SPEC.md) section 9 acceptance targets in `tests/`, run

```sh
cargo test --locked -p crabinary --tests --no-fail-fast
```

Each target deliberately fails until its behavior has an executable proof.
CI formats, lints, checks with `sloplint`, and compiles these targets. A green run establishes build health only. Record performance on native Linux x86-64 under section 9.4.

See [contribution rules](CONTRIBUTE.md) and [review rules](REVIEW.md).
