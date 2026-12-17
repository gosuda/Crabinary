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
