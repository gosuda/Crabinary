# Reviewing Crabinary

Trace each change to its consumer. A finding states the severity in plain
words, quotes the relevant code, names the broken invariant and explains the
effect through the call path. Give a command or test that exposes the defect.
Approve only claims supported by the evidence.

Block a reuse change if an unsaved document can affect a disk build, a changed
dependency can escape validation or a partial result can count as success.
Check the clean build under the same inputs, settings and request. Reject
cycles, duplicate owners, version assumptions outside adapters and layers
that only forward calls.

Reject a timing claim that pools cache states, loses edit pairs or counts
incorrect results as speedups. Check sample size and intervals against
[section 9.4](SPEC.md#94-test-conditions-and-failures). Preserve required
measurements and clause references. An acceptance target that only compiles
provides no behavioral evidence.

Require `./scripts/check` and a proof that fails on the stated fault.
Reject recorded output as its own oracle, source-text checks and redundant
tests. Keep lint and proof strength independent of size targets. Flag dead
code, unused exports, commented blocks, debug output, unfinished work,
duplicated implementations, speculative abstractions and obsolete aliases
or compatibility paths.
