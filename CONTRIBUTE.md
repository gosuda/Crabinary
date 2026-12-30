# Contributing to Crabinary

Start with the observable result and the applicable [specification](SPEC.md)
clause. Reproduce a fault with an independent invariant or an adversarial
input. Give each test a distinct failure to detect. When a criterion becomes
testable, replace its deliberate failure with the proof, run it in the normal
gate and update its verification command.

Keep decisions with their owners. Only a version adapter may interpret rustc
internals or Cargo directories. Keep editor overlays session-local. For each
new setting, record its owner, cache key effect, validation stages and
regression test. An unclassified setting prevents wider reuse.

Keep dependencies acyclic. Migrate callers together and remove the superseded
path, including aliases and shims. Use names that describe the operation.
Pair external clause IDs with their meaning. Remove dead exports, temporary
logging, duplicate logic, commented code and unfinished branches. Keep comments
only for essential public contracts, module invariants and evidence that the
types cannot express. Add documentation only where the change needs it.

Run `./scripts/check` before committing. For performance comparisons keep
paired observations together. Pass a separate latency buffer to `p95` because
selection reorders it. Report correctness failures separately and preserve
the raw measurements, cache state and confidence interval.

## Check instance table bounds

Run `scripts/verify_instance` with [Verificable 0.4.0 and its proof tools](https://github.com/gosuda/verificable/blob/v0.4.0/README.md#install-the-proof-tools)
on `PATH` and with `jq` installed. Install the tools outside this vendored
workspace. To inspect the extracted Lean, pass a new directory under a
private parent, for example `scripts/verify_instance "$HOME/instance-proof"`.

The Rust tests compare the instance verifier with two independent models.
A relocation must fit all eight bytes in its allocation. Fixed arguments
and promotions must cover the signature exactly. Only a variadic signature
can have promotions. The script attaches these contracts to the same model
bodies and requires 1,000 generated inputs per model before replaying both
proofs. The theorems cover the models. The comparison with the compiler
covers the records tested.

CI caches the installed tools and reruns the checks on each revision.
Keep the existing offline gate and its vendored dependencies unchanged.
