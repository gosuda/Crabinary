# Compiler performance research and experiment plan

Reviewed 28 December 2026 against [Crabinary 447fb61e](https://github.com/gosuda/Crabinary/tree/447fb61e33506d6ccef0c7d8968c000492e5999f).
All benchmark numbers below come from the linked external studies. They carry
their original baselines. They provide no measured result or grant for
Crabinary. [D55](../SPEC.md#d55-measurement-records-and-budget) governs those records.

**Keep Cranelift. Measure the work that remains on a cache hit first.**
The role verifies every instance before the adapter knows whether its object
is present. Avoiding a second encoding can help on either path. Improving
instruction selection reaches only the subset that still needs generation.
A faster backend also makes expensive cache lookups harder to justify.

## What to test first

| Order | Decision | Primary observation | Reject the change when |
| --- | --- | --- | --- |
| 1 | [Build the key and record together](https://github.com/gosuda/Crabinary/pull/237) | Verification time and allocated bytes per instance on hits and misses | A fixed input gives a different key, record, grant outcome or object |
| 2 | [Stream adapter verification](https://github.com/gosuda/Crabinary/pull/235) | First callback latency and peak memory per concurrent role | File identity, repair behavior or error reporting changes, or read overhead outweighs the benefit |
| 3 | [Avoid duplicate restart staging](https://github.com/gosuda/Crabinary/pull/239) | Temporary bytes, syncs and rename count on identical misses | A changed digest escapes publication or corruption escapes recovery |
| 4 | [Measure repeated instance files](https://github.com/gosuda/Crabinary/pull/241) | Logical whole-frame duplication, then allocated bytes after 100 edits | References, bookkeeping and cleanup cost more than the bytes saved |
| 5 | [Reuse temporary Cranelift storage](https://github.com/gosuda/Crabinary/issues/242) | Allocation count, time on the critical path and retained capacity | A failed translation contaminates the next one or peak memory erases the gain |

## Compilation and program runtime

### Parallel work has to shorten the critical path

The [Rust team's November 2026 report](https://blog.rust-lang.org/2026/11/16/enabling-parallel-frontend-on-nightly/)
compares one and eight frontend threads. Clean single-crate wall time fell by
44.23% for check, 36.10% for debug and 27.88% for optimized builds. Checking
the Cargo dependency graph on eight cores went from 36.7 to 30.8 seconds.
Incremental builds improved by only 3 to 5% on average. Use a shared CPU budget
across Cargo units, frontend and backend work. Keep the pinned compiler in the
control. A nightly default is no basis for changing the stable adapter.

In the [December rustc integration experiment](https://technop.org/blog/tpde/),
four changes to parallel work and codegen units took a clean ripgrep debug build
from 6.999 to 5.739 seconds with LLVM. Memory increased 11.2%. Changing the
backend to TPDE on top of those patches yielded 5.226 seconds. Attribute only
the last step to the backend in that comparison. Trace producer stalls, queue
occupancy and active workers before increasing concurrency.

### Preserve the quality of generated code

[TPDE, CGO 2026, figures 2 and 4](https://aengelke.net/pubs/2602-cgo1.pdf)
uses one preliminary analysis and combines instruction selection, register
allocation and encoding. On unoptimized SPEC CPU2017 integer IR its geometric
mean backend speedups over LLVM -O0 were 13.88× on x86-64 and 18.29× on
AArch64. Code grew 22% and 16% respectively. On optimized IR, programs took
1.50× and 1.71× the time of LLVM -O1 output. These are backend and program
comparisons with LLVM. The current backend is Cranelift. Retain the speed
policy and require a separate end-to-end case for any experimental debug tier.

[Zhang et al., OOPSLA 2026, table 8](https://doi.org/10.1145/3839454)
use the compiler's own analyses on optimized IR to find remaining opportunities.
The authors evaluated 12 fixes separately against LLVM 21.1.0 over 219 projects.
Across fixes, median aggregate compilation time fell 0.66% and runtime fell
1.99%. The worst compile result rose 0.15%. Detection ran offline. For S3,
mine verified bodies offline, reduce a candidate to one scalar rule and reverify
each transformed instance under [D41](../SPEC.md#d41-optimizer-placement).
Compare a single transform with the same generator settings and drop rules that
do not pay for themselves on the first execution.

[The December rustc report](https://nnethercote.github.io/2026/12/22/how-to-speed-up-the-rust-compiler-in-december-2026.html)
describes [recognizing trivial constants before MIR construction](https://github.com/rust-lang/rust/pull/165112).
The best case, libc, saved about 10% wall time. The reported period as a whole
saw a 0.89% mean increase in wall time. The useful principle at S1 is to remove
repeated preparation while preserving the authority of the pinned frontend.

## Persistent and temporary storage

| Source and mechanism | Published comparison | Decision for Crabinary |
| --- | --- | --- |
| [IRHash, USENIX ATC 2025, table 5](https://www.usenix.org/system/files/atc25-landsberg.pdf#page=9) hashes intermediate code before backend work | Against no cache, mean time fell 19.0% on ten C projects and 19.4% on four C++ projects. Ccache saved 9.6% and 6.0%. ShellCheck grew 0.8%. | Reuse verified instance identity. Count the frontend and lookup cost on every hit. The study does not establish Rust debug fidelity. |
| [Cargo nightly metadata experiment, August 2026](https://blog.rust-lang.org/inside-rust/2026/08/18/reducing-target-dir-size-on-nightly/) stores crate metadata once | Cargo's target directory went from 3151.16 to 2910.88 MiB in incremental dev with debug info. The non-incremental release row fell 33.4%. | Measure metadata separately from objects. Require complete sidecar materialization for direct consumers. These are target-directory data, not a store-only ratio. |
| [Cargo PR 17518, November measurements](https://github.com/rust-lang/cargo/pull/17518) limits debug information to line tables | For Cargo itself a fresh build went from 40.7 to 34.2 seconds and 2774 to 1640 MiB. Bevy test compilation saved about 6% of disk space. | D19 already uses line tables for product debug output. Preserve variable inspection through its required lane. There is no second saving to claim. |
| [Bazel PR 28437](https://github.com/bazelbuild/bazel/pull/28437) chunks large blobs at content-defined boundaries | Across 50 BuildBuddy revisions, same-host disk-cache size fell from 246.5 to 146.6 GB and mean time from 100 to 55 seconds. Requests rose from 273k to 626k. | Profile large near-duplicates only after measuring whole-file duplication. Charge manifests, verification, reassembly and cleanup. |
| [JITHub preprint, December 2026, section 7.5.2](https://arxiv.org/html/2612.37907v1#S7.SS5.SSS2) reuses query templates | The template cache gave a 1.36× end-to-end speedup for LLVM-4OPT and 1.02× for TPDE over no cache. | This is database JIT work. Measure time saved per retained byte. Keep Rust identity rules intact. |

## Native calls and linking

Crabinary uses a Rust compiler adapter with a C ABI. The Go runtime and cgo
measurements inform the experiment design. No Go runtime or binding generator
is required.

- [Go 1.26](https://go.dev/blog/go1.26) reports about 30% lower baseline cgo
  overhead. A [runtime change](https://go.googlesource.com/go/+/7244e9221ff25b0c93a13ad8f1aa8917ca50f697)
  removed two atomic operations from the syscall path. Its CgoCall-64 result
  went from 43.69 to 35.83 ns. The two numbers have different baselines and
  must not be added.
- [Go's experimental bindings](https://github.com/golang/go/issues/81450)
  describe precompiled C libraries without compiling C glue on every build.
  In a [25 December contributor benchmark](https://github.com/golang/go/issues/81450#issuecomment-8072706604)
  using a development Go toolchain and a warm cache, forced relinking took
  278.3 ms with cgo and GNU ld.bfd, 102.0 ms with cgo and the internal linker,
  and 95.2 ms with bindings and the internal linker. The empty call took 32.07,
  28.64 and 257.42 ns for cgo, bindings and purego respectively. The callback
  took 96.94 ns with cgo and 98.08 ns with bindings. Hold the linker fixed.
- [Omniglot, OSDI 2025, table 3](https://www.usenix.org/system/files/osdi25-schuermann.pdf#page=14)
  separates setup from invocation. On the MPK platform, the direct and isolated
  paths took 1.49 and 4.08 ms through the first return. Immediate subsequent
  calls took 13.74 and 98.90 ns. The isolation guarantees differ. Keep the
  verified handle and the lifetime limit on a borrowed reply.
- [Rust's LLD rollout](https://blog.rust-lang.org/2025/09/01/rust-lld-on-1.90.0-stable/)
  shortened incremental debug linking for ripgrep 13 on Linux by a factor of
  seven. End-to-end rebuild time fell 40% and clean time fell 20%. D35 already
  follows the pinned or project-selected linker. Count redundant links first.

## Paired experiment for issue 242

[The lowerer](../crates/generate/src/lower/mod.rs) builds fresh contexts per
function. In the pinned version, [frontend finalization](../vendor/cranelift-frontend/src/frontend.rs)
clears state while retaining buffers. [The codegen context](../vendor/cranelift-codegen/src/context.rs)
also has a reset operation. These are implementation facts. The net effect on
Crabinary is unmeasured.

1. Freeze verified bodies, ABI records, pin, target, CPU, options, input order
   and linker. Restore the same starting snapshot before each arm. Alternate
   the order of arms. Keep clean builds, warm hits, private edits and no-op
   requests in separate samples. Record first use of a new generator version
   as a cold run.
2. Compare fresh contexts against frontend reuse alone, then reuse of both
   contexts. Keep ISA construction fixed. Scope temporary data to the attempt.
   Include a large function followed by small ones and a failed translation
   followed by a known good one. Discard unfinished contexts on errors.
3. Before timing, compare output bytes for unchanged settings, relocation and
   unwind records, line tables, diagnostics and program results. A refusal,
   fallback or wrong result cannot count as a faster successful product build.
4. Keep raw pairs, p95 latency, CPU, allocation traffic, peak resident memory,
   bytes written and retained storage. Record link time separately. Report
   per-workload program runtime and paired intervals. Preserve edit pairing
   when calculating percentiles. Follow the specification's sample and
   acceptance rules for any stage verdict.
5. Stop if a warm microbenchmark improves but the edit path does not, if a
   single unexplained output difference occurs, or if a memory increase removes
   the gain. Keep research observations separate from release measurements.
