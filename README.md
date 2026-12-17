# Crabinary

Crabinary is a proposed Rust compiler and language server. [The design](SPEC.md)
defines the reference conditions and acceptance tests. Work starts with
measurement in section 11. The library currently calculates p95 latency for
one condition with at least 100 observations.

## Start developing

Install [rustup](https://rustup.rs/) and a native linker. From the repository
root, run the following commands. Rustup selects Rust 1.100.1 with Clippy and
rustfmt. The first run downloads missing components.

```sh
./scripts/check
git config --local core.hooksPath .githooks
```

The second command selects the tracked pre-commit hook for this clone.
If you use a custom hook, call `./scripts/check` from it instead.
The hook checks the working tree. CI checks the submitted revision.
Stable rustfmt skips the nightly-only import grouping settings with warnings.

Run `cargo test --locked` for the measurement tests. For the five
[open acceptance criteria](.agent-tasks/task-ca35d0a78cd9/GOALS.md), run

```sh
cargo test --locked --manifest-path .agent-tasks/task-ca35d0a78cd9/Cargo.toml --no-fail-fast
```

Each target deliberately fails until its behavior has an executable proof.
CI formats, lints and compiles these targets. A green run establishes build
health only. Record performance on native Linux x86-64 under section 9.4.

See [contribution rules](CONTRIBUTE.md) and [review rules](REVIEW.md).
