# Measure repeated instance files

Use this diagnostic to decide whether a shared object store merits an experiment
([#240](https://github.com/gosuda/Crabinary/issues/240)). It has no effect on
cache lookup, grants or the measurement records of [D55](../SPEC.md#d55-measurement-records-and-budget).

## Input

Use a trusted, quiescent snapshot of the **instance directory itself**.
Stop all writers before taking the snapshot. Keep the snapshot outside the
measured roots. Supply the directory explicitly. Do not measure the active store.

```sh
cargo run --locked --offline -p gate -- measure instance-bytes /snapshots/baseline/instance
cargo run --locked --offline -p gate -- measure instance-bytes /snapshots/edit-100/instance
```

An empty directory, a non-regular entry, a non-key name, an empty file or an I/O
error makes the command exit with status 2. A leftover temporary file invalidates
the input. Preserve it separately for the staging investigation. The diagnostic
has no snapshot isolation or record decoder. Check record integrity separately
with the store before interpreting the result.

## Interpretation

The scan reads each file once. It groups whole frames by length and SHA-256.
Memory scales with the largest file and the number of distinct frames.

| Field | Meaning |
| --- | --- |
| `files` | Number of file names |
| `distinct_files` | Number of different length and digest pairs |
| `logical_bytes` | Sum of all file lengths |
| `distinct_bytes` | Sum of one file length per pair |
| `duplicate_bytes` | Difference between the two byte counts |

For two copies of a three-byte file and a different three-byte file, the command
reports nine logical bytes, six distinct bytes and three duplicate bytes.
Same-sized files with different contents count separately.

Treat duplicate bytes as a ceiling on logical savings from sharing **whole**
frames. Existing hard links already share physical space. Filesystem allocation,
reference records and cleanup can consume the apparent savings. Different frames
can also share sections that this scan cannot identify.

## Decision after the edit sequence

1. Preserve the exact edits, toolchain, target, generator, profile, feature set
   and initial cache state. Measure initial and final snapshots outside timed
   runs. Record allocated blocks across the entire target and store, temporary
   peak and bytes written independently. Only the full experiment can assess
   the [BT6 storage target](../SPEC.md).
2. Subtract the proposed reference and index storage from the estimated savings.
   If it consumes the entire margin, stop the whole-frame experiment. If most
   bytes belong to a few near-identical large files, measure section or chunk
   sharing separately. Include reconstruction time, validation and cleanup.
3. Require identical materialized bytes and observable program results. Measure
   clean, warm and edited workloads independently. Keep all authority checks.
   A matching file digest alone cannot authorize a hit.

[Cargo's metadata experiment](https://blog.rust-lang.org/inside-rust/2026/08/18/reducing-target-dir-size-on-nightly/)
illustrates the cost of keeping two copies. [Bazel's chunking experiment](https://github.com/bazelbuild/bazel/pull/28437)
shows the extra requests that finer sharing can require. Compare total cost on
Crabinary workloads before choosing either layout.
