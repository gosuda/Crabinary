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

The scan streams each unique inode once with a fixed 16 KiB read buffer. It
groups whole frames by length and SHA-256, and verifies that the opened file
identity and byte count match its metadata before counting it. Memory scales
with the number of distinct frames and unique inodes, not with the largest file.

| Field | Meaning |
| --- | --- |
| `files` | Number of file names |
| `distinct_files` | Number of different length and digest pairs |
| `duplicate_entries` | `files - distinct_files` |
| `logical_bytes` | Sum of all file lengths |
| `distinct_bytes` | Sum of one file length per pair |
| `duplicate_bytes` | `logical_bytes - distinct_bytes` |
| `entry_name_bytes` | Sum of key file-name byte lengths (`64 * files` for valid SHA-256 hex keys; not filesystem dirent overhead) |

When host storage metadata is available (Unix), the report also separates
existing hard links from remaining whole-frame savings:

| Field | Meaning |
| --- | --- |
| `unique_inodes` | Distinct `(st_dev, st_ino)` pairs in the snapshot |
| `hard_linked_files` | `files - unique_inodes` (extra entries sharing an inode inside the snapshot) |
| `external_link_inodes` | Unique inodes whose `st_nlink` exceeds links seen inside the snapshot |
| `unique_logical_bytes` | Sum of lengths once per unique inode |
| `hard_link_saved_bytes` | `logical_bytes - unique_logical_bytes` |
| `reclaimable_logical_bytes` | Logical bytes freed by unlinking snapshot-only duplicates: per `(size, digest)` group, `sum(internal.size)` if any inode has external links, else `sum(internal.size) - size` |
| `allocated_bytes` | Sum of `st_blocks * 512` once per unique inode |
| `distinct_allocated_bytes` | Sum of the smallest observed `st_blocks * 512` across unique inodes per `(size, digest)` pair (regardless of external links) |
| `reclaimable_allocated_bytes` | Allocated bytes freed by unlinking snapshot-only duplicates: per `(size, digest)` group, `sum(internal.allocated_bytes)` if any inode has external links, else `sum(internal.allocated_bytes) - min(internal.allocated_bytes)` (differs from `allocated_bytes - distinct_allocated_bytes` when external links hold inodes) |
| `break_even_logical_bytes_per_file` | Floor of `reclaimable_logical_bytes / files` (assumes all `files` entries hold a reference; excludes directory/index metadata) |
| `break_even_allocated_bytes_per_file` | Floor of `reclaimable_allocated_bytes / files` (assumes all `files` entries hold a reference; excludes directory/index metadata) |

On hosts without stable inode, link-count and block metadata (such as Windows),
the command prints `physical_metrics=unsupported` instead of emitting zeroed
physical fields.

For two copies of a three-byte file and a different three-byte file, the command
reports nine logical bytes, six distinct bytes and three duplicate bytes.
Same-sized files with different contents count separately. If the two matching
entries are already hard-linked, `hard_link_saved_bytes` is three and
`reclaimable_logical_bytes` is zero.

Full-tree allocated blocks outside `instance/`, temporary peak staging and
bytes written are not covered by this command and must be measured separately.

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
