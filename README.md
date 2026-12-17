# Crabinary

Crabinary is a proposed Rust toolchain that combines a compiler and a language server. Both use the same rules for Rust and the same dependency graph.

[Read the full specification](SPEC.md) · Revision 0.2 · Design for review

The design aims to shorten build times and decrease disk use. Debug builds and tests must keep their runtime checks. The performance targets are acceptance criteria. The project has no benchmark results yet.

## Guide to the specification

- [System architecture](SPEC.md#2-system-architecture)
- [Invariants](SPEC.md#3-invariants)
- [Rules for reuse](SPEC.md#4-rules-for-reuse)
- [Debug builds and tests](SPEC.md#5-native-code-for-debug-mode-and-test-mode)
- [Storage and CPU cost](SPEC.md#6-storage-and-cpu-cost)
- [Language server](SPEC.md#7-language-server)
- [Acceptance tests](SPEC.md#9-acceptance-tests)
