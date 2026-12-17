# Rust compiler and language server

**System specification** · Revision 0.2 · 2026-12-17 · English edition

| Item | Specification |
|---|---|
| Status | Design for review |
| Language | ASD-STE100 Simplified Technical English, Issue 9 |
| Rust edition for new modules | Rust 2024 |
| Reference toolchain | Rust 1.100.1 and the applicable versions of its tools |
| First target for performance tests | Native Linux on x86-64 |

One toolchain supplies the compiler and the language server. The language server uses the Language Server Protocol (LSP) to communicate with the editor. The compiler supplies the rules for Rust and the final diagnostics.

The editor, the compiler, and the test runner use the same logical dependency graph. This graph shows which inputs affect a result. A change to one function must cause only the work necessary to validate or replace the affected results.

An unsaved change must stay in the editor session. The change must not enter a build from files on disk.

**Status of the data.** The limits in this specification are proposed acceptance criteria. There are no performance measurements for the proposed product. Section 10 gives the results of separate experiments and identifies their sources.

## Main requirements

| User action | Performance target | Condition |
|---|---|---|
| The user enters text. | Code completion takes a maximum of 120 ms at p95. | The workspace is ready. Text input alone must not start a full build. |
| The user changes a private function and starts the tests. | The time to the first test decreases by at least 20% at p95. | The runner must execute all the selected tests. |
| The user runs a calculation in debug mode or test mode. | Each specified calculation takes a maximum of 20% of the CPython time. | The program must keep its checks and its specified behavior. The debugger must show the specified data. |
| The user makes 100 changes and builds the project. | Physical storage decreases by at least 30%. Total CPU time decreases by at least 15%. | The measurements must include the shared cache, the language server, and cleanup. |

The 95th percentile (p95) is the time at or below which approximately 95% of the observations occur. Section 9 specifies the reference conditions for each comparison.

## Contents

| Section | Subject |
|---|---|
| [1](#1-objectives-and-scope) | Objectives and scope |
| [2](#2-system-architecture) | System architecture |
| [3](#3-invariants) | Invariants |
| [4](#4-rules-for-reuse) | Rules for reuse |
| [5](#5-native-code-for-debug-mode-and-test-mode) | Native code for debug mode and test mode |
| [6](#6-storage-and-cpu-cost) | Storage and CPU cost |
| [7](#7-language-server) | Language server |
| [8](#8-example-of-a-source-change) | Example of a source change |
| [9](#9-acceptance-tests) | Acceptance tests |
| [10](#10-technical-sources) | Technical sources |
| [11](#11-maintenance-and-release-sequence) | Maintenance and release sequence |

In this specification, **must** identifies a requirement. **Must not** identifies a prohibition. **Can** identifies a capability or a permitted option. The limits in Section 9 apply to the specified workloads.

## 1. Objectives and scope

### 1.1 Product scope

The reference toolchain contains [Rust 1.100.1](https://github.com/rust-lang/rust/tree/20ddd01716a87c0fcf06ae4752d85a4abc15bcdf), Cargo, the standard library, LLVM, and rustdoc. Each component must have the version that corresponds to this release. New Rust modules must use Rust 2024. Each dependency must keep its specified edition.

The first performance tests apply to native builds for Linux on x86-64. For other targets, the toolchain must use the applicable reference path until the new path passes the necessary tests. The same rule applies to special link options and instrumentation. The toolchain must record the reason for the selection.

The product must open an existing Cargo project without a change to the project. One installation must supply the functions in the table.

| Function | Necessary result |
|---|---|
| Check | The compiler reports the results of all requested checks. |
| Build | The compiler and linker supply the requested files. |
| Run | The runner starts the selected program and reports its exit status. |
| Test | The runner executes the selected tests. It includes documentation tests when the request specifies them. |
| Editor support | The language server communicates through standard input and standard output. |

The product must operate without a separate installation of rust-analyzer. The product must operate without a permanent build service for the entire machine. Builds and tests must give the same results with the editor open or closed. If the editor disconnects, a build that the user started independently must continue.

The primary objective is to decrease elapsed time, CPU time, and physical storage for the same program and test set. The measurements must include work that the toolchain moves to a subsequent command or to the first execution. Memory use limits the work in progress if memory pressure causes excessive swap activity or process termination.

### 1.2 Selection of a design

The review uses the priorities in the table. The review rejects a design after a failure at priority 1 or 2.

| Priority | Criterion | Cause for rejection |
|---|---|---|
| 1 | Correct results, debugger behavior, and origin of data | A false success, a missing diagnostic or test, an obsolete edit, or an implicit change to a setting occurs. |
| 2 | Execution time in development | The program exceeds a time limit for debug mode or test mode in Section 9. |
| 3 | Time from an edit to the result | An earlier diagnostic or first test causes an unlimited increase in the time for other work. |
| 4 | Total cost | External caches, background tasks, data recovery, and cleanup cancel the reduction in cost. |
| 5 | Maintenance | The design depends on a second type checker, two permanent code generators, or a cache format that the tools cannot read. |

For each design that passes, the review uses the same sequence of edits. Each measurement is a ratio to the applicable reference value. A lower score is better.

| Measurement | Weight |
|---|---:|
| Total time that the user waits | 40% |
| Physical storage | 30% |
| CPU time | 20% |
| Actual cost of continuous integration (CI) | 10% |

The score is the sum of the products of the ratios and their weights. If CI prices are unknown, the report must identify the CI cost as unknown. The other weights then become 40/90, 30/90, and 20/90. The design must also pass each applicable p95 limit and each limit on performance loss.

### 1.3 Decisions from the 500 design candidates

The initial review included 100 basic designs and 400 variants. This section gives the function of the five highest candidates in the integrated product. The identifiers stay the same. The table gives no new performance ranking.

| Candidate | Decision | Condition for a new decision |
|---|---|---|
| **#173** · CPU time saved per byte | This is the primary policy for optional cache data. The cache keeps the reusable values that give the largest net decrease in CPU time per extra byte. | The cost of estimates and records makes this policy more expensive than #33. |
| **#33** · Fixed policy for each query type | This is the first reference policy. It also applies when the sample does not contain sufficient data. | Repeated calculation of omitted values causes a large part of the delay after an edit. |
| **#174** · Storage on the second request | A separate experiment compares this policy with #173 for workloads that use most values only once. | The first repeat request must calculate expensive values again. The cost cancels the benefit. |
| **#91** · Smaller units of reuse | The compiler records detailed semantic dependencies. A separate experiment tests smaller units of native code. | The smaller units decrease total cost after the test includes parallel work, object count, link time, and debug information. |
| **#372** · Memory reservation | The scheduler uses this policy only to keep work in progress under memory pressure. | The policy also decreases CPU time or elapsed time when memory pressure is low. |

## 2. System architecture

A **query** is a compiler operation that calculates a value from specified inputs. A **snapshot** identifies the input state for a request. A **generation** identifies a set of related results and their publication state.

A **build unit** is one task in the Cargo plan for a specified package, target, role, and configuration. A **worker** is a process that does a task for the language server. A **test harness** is the part of a test program that selects and runs tests.

The diagram shows the two sources of input. An editor request can use a published generation from disk. A build must not read an unsaved document.

```mermaid
flowchart TD
    C["Cargo command"] --> P["Build plan"]
    E["Editor"] --> L["LSP session"]
    L --> U["Unsaved document"]
    L -->|"Permitted check of saved files"| P
    P --> S["Saved files"]
    U --> Q["Common rustc query rules"]
    S --> Q
    Q -->|"Editor results"| V["Session data"]
    Q -->|"Validated build results"| F["Published semantic data"]
    F -->|"Read access"| U
    F --> M["Checked MIR"]
    M --> N["Native code and link"]
    N --> T["Programs and tests"]
    V --> D["Diagnostics and navigation"]
    F --> D
    D --> L
```

The return path to the unsaved document uses a generation that a previous operation published. A query must not read its own incomplete result. The mid-level intermediate representation (MIR) is the form that rustc uses to analyze moves, borrows, and control flow.

| Module | Responsibility | Data at the interface | Prohibited action |
|---|---|---|---|
| Build planner | The planner resolves dependencies and selects features, profiles, host roles, targets, and priorities. | An immutable plan and the settings that tools can read | The planner must not combine tasks only because file names or profile names agree. |
| Source and syntax | This module keeps the text and tokens. It recovers from syntax errors and converts positions. | A file version, a lossless syntax tree, and a map of source ranges | The module must not certify a build on the basis of syntax recovery. |
| Semantic analysis | The compiler resolves names. It checks macro hygiene, types, traits, constants, ownership, and lints. | Query results, their dependencies, and structured diagnostics | The language server must not apply different type rules. |
| Cache | The cache validates dependencies. It controls generations, storage, and removal. | Access to valid data or the reason for its absence | A storage score must not change the result of validation. |
| Code generation | The compiler selects instances and transforms MIR. LLVM generates native code and debug information. | Object files and a list of mandatory companion files | A transformation must not remove evidence of a move or borrow before the compiler checks it. |
| Link and execution | This module controls the link, the execution environment, test discovery, and termination. | An execution record and exit status | A successful build must not count as a successful test. |
| Language server | The server controls the protocol, document versions, requests, and worker recovery. | A response for a specified version or an explicit error | The server must not keep a pointer into a compiler session. |

### 2.1 Life of the data

**Within a session.** The session keeps one copy of the source text for each version. Compact local indexes identify positions and types. An index for one version must not give access to a different version.

**Between sessions.** A record contains a stable definition path, a package context, a source map, and a result fingerprint. Local numbers and memory addresses must not serve as permanent identifiers. If identifiers conflict or the decoder cannot find the current definition, the compiler must calculate the result again.

**Between tools.** The compiler supplies a read-only view of definitions, references, signatures, type information, diagnostics, origins, and completeness. The compiler must not make its internal data structures part of a public application binary interface (ABI). The product must not serialize all MIR and type data a second time for possible editor use.

**At a version change.** The toolchain and the storage format change together. A new version must be able to build from the source inputs and the lockfile without the old cache. The same rule applies when the user restores the previous version.

Build outputs and the navigation index must refer to the same semantic data identifiers. Removal of the navigation index must not invalidate an executable file. The compiler copies only the necessary facts before it transfers ownership of MIR to another stage. An editor connection must not change the validation order or the ownership of MIR in an existing build.

### 2.2 Interfaces between processes

Each process has its own query session. The command-line interface (CLI) and the editor share a list of active requests and published results for one workspace. A workspace coordinator can start on the first request. It can stop after the last request and session end. An independent build must remain possible if the coordinator stops.

| Record | Mandatory fields | Condition for use |
|---|---|---|
| Work request | Source generation, configuration identifier, trust permissions, necessary checks, and requested outputs | An active task can accept another client only if its inputs and permissions agree. The task must supply all the results that the new request specifies. |
| Semantic fact | Definition identifier, context, value or reference, dependencies, original position, and completeness | The inputs must be current. The result must have the necessary degree of completeness. |
| Result manifest | Tool and format versions, predecessor generations, mandatory files and fingerprints, and completion state | The publisher must validate all mandatory files and all predecessor results. |
| Editor response | Connection identifier, request identifier, document versions, configuration, and scope of the analysis | The session manager must make sure that it owns the request. It must check that the result is current where necessary. |

Only the editor can use recovery nodes and provisional types from incomplete documents. A complete function body can depend on incomplete name resolution in its parent scope. In this case, the result for the body is also incomplete.

Identical source bytes alone cannot make a provisional result final. A build query must independently check its context and complete all necessary checks.

## 3. Invariants

An invariant is a condition that must stay true for each applicable operation. Performance limits cannot override an invariant.

### 3.1 Equivalence of results

The comparison uses three inputs.

| Symbol | Definition |
|---|---|
| **S** | The snapshot of source files, generated files, external inputs, and tool versions |
| **P** | The profile and target settings that Cargo selects after configuration |
| **R** | The requested operation, such as a check, a build, or a specified test run |

The observations include success or failure, diagnostic codes and positions, program output, necessary checks, and side effects. For tests, they also include the set of tests and their exit status.

**I01. Reuse.** For deterministic inputs, an incremental build and a clean build must give the same observations. Both builds must use the same S, P, and R.

**Equivalence rule**

`Observations(incremental, S, P, R) = Observations(clean, S, P, R)`

The comparison must also include the reference toolchain with the same request. The cache must not convert a failure in an earlier generation into a success.

**I02. Modes.** Each mode must keep the specified behavior of its request. A unit with `cfg(test)` can differ from an ordinary unit. For the same inputs, a common function must keep the checks and observable effects that its profile specifies. The build record must identify differences from test modules and the test harness.

**I03. Limits of comparison.** The test plan must specify which differences Rust permits. Addresses, elapsed time, permitted thread orders, and build identifiers alone cannot establish equivalence.

For deterministic tests without data races, results and side effects must agree exactly. For a test with permitted variation, the test plan must specify the set of permitted results and the order constraints. The specification gives no guarantee for undefined behavior. The test compares all output bytes only if the configuration specifies a reproducible build. In this case, each byte must agree.

### 3.2 Invariants for each stage

| ID | Requirement | Example that tests the requirement |
|---|---|---|
| **I04** | The compiler must repeat import resolution and macro expansion until both are stable or it finds an error. Source positions, hygiene contexts, and unsuccessful name searches are dependencies. | A new declaration has the same name as an earlier candidate. A blank line moves `line!()`. |
| **I05** | The compiler must validate the previous dependencies in the order in which the query read them. At the first different value, it must stop validation and execute the current path. | A condition changes. A definition that only the old branch used no longer exists. |
| **I06** | The trait solver must distinguish the caller context, candidates, inference constraints, cycles, and available recursion depth. The solver must not store an exhausted search as a negative result. | A new blanket implementation applies. The solver receives the same obligation at a different depth. |
| **I07** | The final build must check unused function bodies, constants, coherence, and lints. Partial editor analysis cannot remove this requirement. | An unused function contains an invalid borrow. A lint level changes from warning to error. |
| **I08** | The compiler must check moves, initialization, borrows, destruction, and cleanup paths before it simplifies the representation. | A panic occurs after a partial move. A destructor releases a resource. An asynchronous task stops after cancellation. |
| **I09** | An unchanged public signature does not establish validity. The compiler must check layout, auto traits, constant evaluation, generic bodies, inline bodies, and virtual method tables. | A private field changes from `Arc` to `Rc`. A dependent crate has a constraint on `Send`. |
| **I10** | For object reuse, the generated instances, ownership of duplicate definitions, linkage, symbols, and mandatory companion files must agree. | The user removes the last call to a generic instance. Only the `.dwo` file is missing. |
| **I11** | The cache can reuse only a complete set of outputs from one published generation. An interrupted write must leave the previous valid generation intact. | The compiler stops immediately after it sends metadata. The disk has no free space. |
| **I12** | The server must keep the document generation and settings for a request until it sends the response. It must validate all affected documents again immediately before an edit. | A different file introduces the same name while the server calculates a rename. |
| **I13** | The runner must make sure that the selected tests start and stop. It must distinguish cancellation, compilation failure, execution failure, and an empty selection from a filter. | Compilation succeeds. The last documentation test fails. |

## 4. Rules for reuse

### 4.1 Inputs for each stage

Each stage must identify the inputs that can change its result. A stage can omit an input only if the omission cannot affect a consumer of the result. If the compiler cannot establish this condition, it must invalidate the larger set of results.

| Stage | Inputs for identification and validation | Work after a change to the result |
|---|---|---|
| Package plan | Package identity, source origin, lockfile, resolver, features, target type, host role, and toolchain | The planner calculates the affected units and settings again. |
| Generated inputs | Build scripts, macro executables, files and environment values that they read, output paths, and order of directives | The tools check generated files and expansions. Only changed results affect subsequent work. |
| Semantic analysis | Edition, configuration conditions, target specification, panic strategy, source, resolution context, and upstream facts and positions | The compiler validates the consumers that read the changed result. |
| Diagnostics | Semantic results, lint levels and expectations, positions, macro trace, and display settings | The compiler maps positions again or generates new diagnostics. It checks lints that affect success again. |
| Object files | Checked MIR, monomorphic instances, layout, policy version for code generation, CPU features, debug options, and instrumentation | The compiler generates each changed code generation unit in full. |
| Link | Object set, symbols, native libraries, argument order, linker scripts, linker, and output format | The linker makes only the necessary final files again. |
| Execution | Executable generation, runner, filters, environment, work directory, and execution options | The runner executes each request. A previous success cannot replace execution. |

A profile name alone must not separate two units. If a script or a path makes the name observable, the applicable stage must include the name in its inputs.

The input set must include the actual values of `OPT_LEVEL`, `DEBUG`, `PROFILE`, and `OUT_DIR`. It must also include user flags and the inputs to `env!` and `include_bytes!`. File times or the state of a Git worktree alone cannot authorize reuse across projects.

### 4.2 Validation of a candidate

The cache uses separate decisions for candidate selection, validity, and storage. The sequence below specifies the action of the system at each step.

1. The cache uses the plan and the toolchain to find a candidate. If none exists, the compiler calculates the result from the inputs.
2. The cache reserves the selected generation for the reader. It checks the format, key, dependency record, and integrity of all files that the request specifies.
3. The compiler gets the current dependency results in the order of the previous reads. If an earlier branch changes, the compiler executes the current query again. It must not read the rest of the obsolete path.
4. If the new value equals the old value, the compiler replaces the list of reads. Consumers of that value can stay the same. A different position or diagnostic still affects its own consumers.
5. The cache reads the stored value only when the compiler uses it. If the storage policy omitted the value, the compiler calculates it again. If a mandatory stored value is missing or damaged, the cache isolates the generation. The compiler restores the result from trusted inputs.
6. The publisher must make sure that all necessary checks and outputs are complete before publication. An input can change during the build. In this case, the publisher must not identify the old result as current for a new request.

**External inputs.** The toolchain cannot always identify all file and environment access by a build script or procedural macro. For reuse beyond the normal Cargo checks, the toolchain must show that the input set is complete.

If the evidence is not sufficient, the product must not extend reuse across that boundary. It must use the reference procedure when execution is necessary. An explicit request for full validation must execute the stages with unknown inputs again. The product cannot guarantee reproducible results for generators that depend on a clock or a network service.

### 4.3 Reuse between requests

| First operation | Next request | Data that the system can reuse | Other work for this request |
|---|---|---|---|
| Edit of an open document | Check after a save | Syntax data with the same text and context, and local facts that the compiler can check | The compiler must check the disk inputs, full set of obligations, configuration, and external inputs. |
| Check | Development build | Semantic queries with valid read lists and compatible settings | The compiler must collect instances and find errors specific to code generation. It must supply object files and the necessary link results. |
| Development build | Integration test | Ordinary libraries and dependency objects with the same configuration and instances | The planner must include separate test crates, new features, development dependencies, harnesses, and links as necessary. |
| Development build | Unit tests of the same library | Identical dependencies and individual queries that the configuration change cannot affect | The compiler must check resolution and bodies under `--test`. It must supply the test entry point and test list. |
| Build of tests | Another run of the same tests | Valid test executables | The runner must execute the tests and check their exit status. |
| Editor check | Equivalent terminal check | Active work for the same saved snapshot, settings, trust permissions, and checks | Each request must keep independent cancellation and response rights. |

Metadata from a check alone cannot serve as a library for the linker. A build can supply more outputs than a check. If its warnings or targets differ, those outputs alone cannot complete the check.

### 4.4 Changes in a dependency

When a private function in a dependency changes, the compiler first calculates the affected results in that dependency. It then checks what each dependent crate read.

The compiler can keep the dependent object files if the metadata, MIR, layouts, instance owners, and symbol contracts remain valid. The linker must then link only the necessary executables again.

If a stage cannot establish these conditions, the compiler must use the wider invalidation rules of the reference compiler. If a whole-program optimization crosses the boundary, invalidation must include that optimization.

The public function list alone cannot establish the validity of a dependent object. A new executable alone does not make new type checks necessary in every dependent crate.

## 5. Native code for debug mode and test mode

The development policy decreases the cost of frequent calls to small functions and the use of temporary storage. It must keep the specified runtime checks and debugger information.

The same inputs must select the same transformations. The number of calls, the state of the cache, and the order of earlier edits must not change this selection. Repeated test runs must not cause a change of optimization level during execution.

### 5.1 Profile requirements

The workspace specifies the development policy and its version separately from the Cargo profile. New projects specify the policy at creation. When a user opens an existing project, the toolchain must keep its manifest, global settings, and profiles unchanged.

The editor and the terminal must use the same selected policy. If an explicit user setting conflicts with the policy, the user setting has priority. The toolchain must report the reason for each omitted transformation.

| Property | Development and debug | Test | Release |
|---|---|---|---|
| Source of settings | The selected Cargo `dev` or `debug` profile | The selected Cargo `test` profile and the rules of each harness | The previous `release` profile and user settings |
| Checks | Debug assertions, integer overflow checks, and bounds checks as specified | The same checks for common code and the applicable conditions for test code | No change to the settings |
| Panic and cleanup | The requested strategy, panic hooks, destruction, and cleanup | Stack unwinding as necessary for the harness and no change to test behavior | No change to the strategy |
| Debugger | The initial information level, source positions, inline call relationships, and variable locations | The same requirements, plus harness and panic positions | No change to the settings |
| Code generation | Section 5.2 for eligible units | The same policy and eligibility rules | The reference LLVM path |
| Execution | Native code from the first call | Actual execution for each request | The reference path |

The initial policy applies to ordinary native units at the default development optimization level of 0. The compiler must not use this policy for the configurations below until separate tests show compatibility.

- User optimization overrides
- Build script executables and host procedural macros
- External ABI boundaries
- Explicit link-time optimization (LTO)
- Coverage instrumentation and sanitizers
- Other configurations outside the scope of the tests

The compiler must select the path after it resolves the target and flags. It must select the path before it emits metadata. An object key must identify exactly one path.

The comparison includes `opt-level=1` with the same checks. A build script can read an optimization level and generate a different program. The product must not silently set all packages and dependencies to level 1.

Optimization of dependencies alone can leave slow generic instances in the application. The planner must also distinguish `lto=false` from `lto="off"`.

### 5.2 Permitted transformations and limits

A pass is one stage of analysis or transformation in the compiler. The design review must first identify the passes that rustc already applies. The new policy must not repeat the same work.

The limits below are initial values for the experiments. If a limit changes, the policy must have a new version. The compiler must not use elapsed time to stop a transformation part of the way through a function.

| Pass | Permitted operation | Limit or exclusion |
|---|---|---|
| **A** | The compiler propagates copies of temporary values with one use in checked MIR. It simplifies constant branches and removes unreachable blocks. | The pass visits each basic block a maximum of twice in a fixed order. It must keep expressions with side effects and all necessary cleanup paths. |
| **B** | The compiler can inline direct calls to small wrappers, iterator adapters, and simple accessors. | A candidate has a maximum of 12 statements. The maximum depth is 2. The growth limit below applies to each caller. |
| **C** | The compiler promotes small local values to static single assignment (SSA) form. It removes unnecessary stores and reloads. | An address must not escape. The compiler must establish the alias and partial initialization conditions. If `optnone` or another attribute prevents the change, the pass must skip the function. |
| **D** | The compiler removes duplicate comparisons and bounds checks that a previous check proves on the same path. | The proof must dominate the use. The length and index must be identical. If failure remains possible, the compiler must keep the check and its original position. |
| **E** | The compiler simplifies branches and checks the restored debug locations. It then generates machine code. | The default path must not use a global search for inline candidates or whole-program reoptimization. It must not use speculative execution, floating-point reassociation, or automatic profile-guided optimization. |

**Limit for pass B.** N is the initial number of statements in the caller. The increase in statements must not exceed the smaller of `0.15 × N + 8` and `64`. This limit applies to the total increase for the caller. Pass B must skip recursive calls, indirect calls, and calls with `inline(never)` or incompatible attributes.

An inline call can expose temporary objects and repeated branches. After the inline transformation, the compiler makes one local cleanup pass in the same function. The compiler selects candidates in a fixed sequence by source position and stable definition identifier.

The compiler must obey user attributes and attributes that prevent optimization in the initial intermediate representation. If these restrictions remove the benefit of a pass, the review rejects that pass.

The compiler must keep all the observations in the list.

- The order of side effects, atomic accesses, and volatile accesses
- The position of an integer overflow
- The panic message, the position of the caller, and the effect of `track_caller`
- The order of destructors and the paths for stack unwinding
- All side effects of active debug assertions

The compiler can remove a check only if it proves that the failure path is unreachable. The compiler must also keep any side effects of the check.

### 5.3 Minimum debugger performance

The debugger test uses the same source breakpoints as the reference build. It checks the first and last iterations of a loop, and both sides of a variable assignment. It also checks entry into a generic function and the point before a panic. The final check occurs immediately after an asynchronous task resumes.

At each point, the test compares the source line, entry and return behavior, caller, and values of local variables. The comparison includes every local variable that the reference debugger can read at that point.

If a transformation cannot keep the specified variable locations, the compiler must omit the transformation. The debugger must never show an incorrect value. The product must not select `line-tables-only` or remove symbols to decrease storage.

The acceptance test covers the specified points and variables that the reference debugger can show. It gives no guarantee that all variables are visible at all points. The size of the debug information alone cannot establish debugger quality.

### 5.4 Test execution and termination

**Plan.** The planner must fix the packages, features, targets, filters, examples, and documentation tests in the request. It must keep the rules for ignored tests and continuation after failure. It must not decrease the scope of a request to decrease its execution time.

**Compilation.** The compiler must build a common library only once when the conditions in Section 4 permit reuse. The linker must link a test executable again only if the actual inputs to the link change. Only compatible documentation tests that the reference rustdoc can combine can share compilation. The runner must keep separate execution environments and obey `standalone_crate`.

**Order.** The scheduler gives priority to the compilation path of explicitly selected tests. It must keep the specified execution order and the conditions for completion of compilation. It must not start a test with side effects early to hide a slow link.

**Execution.** The runner must keep the harness, process boundaries, work directory, environment, and output capture for each test. It must keep the timeout policy, degree of parallelism, and rules for failure propagation. A permanent test process must not transfer global state between separate runs.

**Completion.** The runner must record build completion and test completion separately. A request for compilation only ends after compilation. An execution request must include the exit status of the actual runner and all requested documentation tests. Some custom harnesses give only part of the test list. In this case, the report must identify the tests for which the runner has evidence.

## 6. Storage and CPU cost

### 6.1 Storage priorities

| Data | Normal storage policy | Condition for removal |
|---|---|---|
| Requested executables, libraries for distribution, and mandatory debug files | The tools keep the original paths. Each output must still be usable independently. | The cleanup policy that the user selected permits removal. |
| Internal metadata and object files | The cache can keep one copy of duplicate metadata in a bundle if all consumers can read that format. | No active generation refers to the bundle. The toolchain knows how to make it again. |
| Incremental query values | The cache keeps selected values on the basis of calculation cost and the probability of valid reuse. | The cache can distinguish a dependency record from the absence of its value. |
| Navigation data | The server makes definition and reference indexes for open projects when necessary. | No request uses the data. The server can restore the data from saved files. |
| Unsaved documents | The editor session keeps the data locally. | A later version replaces the old version or the user closes the document. All readers must first release the old text. |

An internal `.rlib` can omit metadata when a separate `.rmeta` supplies it. In this case, both files form one mandatory bundle. A `.rlib` for independent distribution must contain the metadata necessary for its consumers.

Removal of duplicate objects after compilation cannot decrease the cost of the completed compilation. The local shared store must restrict reuse to the same user and trust scope. The initial version does not use remote caches.

### 6.2 Cost of a stored value

Policy #173 uses a fixed sequence of edits to estimate the net CPU time that one stored value saves.

| Symbol | Quantity |
|---|---|
| H | Expected number of valid uses of the stored value |
| C | CPU time to calculate the value again |
| V | CPU time to validate and read the stored value once |
| M | Total CPU time to encode, write, promote, and remove the value |
| D | Additional physical bytes for the value and its records |

The net CPU time saved is **H × (C − V) − M**. If this result is zero or negative, the cache must omit the optional value. For each positive result, the priority is the net time saved per additional physical byte. Higher priorities have preference.

If the store already contains a block with the same data, D includes only the additional index and reference data. Only removal of the last reference to a shared block can decrease its recorded physical storage.

**Example.** A new calculation costs 4 ms. Validation and a read cost 0.5 ms. The expected number of valid uses is 2. The total maintenance cost is 1 ms.

The net time saved is 2 × (4 − 0.5) − 1 = 6 ms. If the value uses 2 MiB, its priority is 3 ms/MiB. A calculation that costs 40 ms gives no benefit from storage if no subsequent request reads its result. These values illustrate the calculation.

The cache collects samples by query type and size range. The policy must stay constant within a build. If the sample is too small, the cache uses policy #33. Storage scores must not affect the result of semantic analysis or the machine code.

The first experiment applies only to symbol names that the compiler can calculate again. The cache must not scan the full query graph at each decision to save disk space.

### 6.3 Missing data and failures

| State | Meaning | Required action on a read |
|---|---|---|
| Stored | The record specifies a stored value. | The reader checks the value before use. If the value is missing or damaged, the cache isolates the affected bundle. |
| Intentionally omitted | The cache kept the validation data only. | The compiler calculates the value if necessary. Promotion to a later generation must operate without the omitted value. |
| Incomplete | A write is in progress or a predecessor has no final success status. | Only permitted dependent tasks in the same plan can use provisional data. |
| Rejected | The reader cannot read the format or the records disagree. | The compiler generates a new result. It must not report success from the rejected generation. |

**Publication.** A writer starts with a temporary generation. The writer checks all mandatory files and checksums. It completes the necessary operations for durable storage. It then publishes the final manifest in one atomic operation.

A dependent task can start when it receives early metadata. If the predecessor fails, the publisher must not publish the dependent result.

**Concurrent access.** A reader holds its generation until the read ends. Cleanup can remove an obsolete generation only after the last reader and the last reference release it. Concurrent writers for the same key can publish only one complete bundle. If deterministic results disagree, the cache must isolate both for investigation.

**Write failure.** The toolchain can continue without the cache and give a warning only if it can supply all requested outputs. A failure to write a mandatory file must cause a build failure.

**Cleanup.** The toolchain must limit background cleanup after it supplies the result. The measurements must include cleanup time and bytes written in the same sequence of edits.

## 7. Language server

A request failure must not destroy the open documents or prevent the next independent request. Separate processes limit the effects of failures in the parser, compiler, and macros. No design can guarantee uninterrupted service after every operating system failure, memory failure, or editor failure.

### 7.1 Processes

| Process | Function and life | Response to failure |
|---|---|---|
| Session manager | One manager for each connection controls the protocol, text versions, cancellation, queues, and final responses. | If the manager stops, the session ends. The client must connect again and send the full text of all open documents. |
| Syntax worker | This worker starts when necessary. It keeps a lossless syntax tree, recovers from syntax errors, and supplies document symbols and positions. | The manager starts a new worker with the latest text. Other document versions and semantic requests keep their state. |
| Semantic worker | This worker starts on demand for each workspace. It combines read-only build results with the current editor text. | The manager discards responses from the failed worker generation. Syntax functions remain available. |
| External worker | This worker executes approved macros, build scripts, and external formatters for trusted workspaces. | The manager stops the affected operation and reports the cause. It limits automatic retries for the same input. |

The session manager must not hold compiler objects. It gives each worker access to a snapshot and authority for a specific request. Only the protocol can use standard output. Output from external tools must not enter the protocol stream.

The manager uses structured error responses and a separate log. The default log must not contain source text or values of environment variables.

**Trust.** A new workspace first supplies syntax navigation without execution of external code. Only a trusted workspace can execute build scripts, procedural macros, or tools that the project selects. If the workspace has no trust permission, the server must identify the limits of the analysis. It must not invent a macro expansion.

Process isolation limits the effect of a crash. It does not by itself restrict access to files or the network.

### 7.2 Documents and requests

**Initialization.** The client and server agree on the supported capabilities of LSP 3.18. If they do not select a position encoding, the server uses UTF-16. The server must reject requests before initialization and after shutdown as the protocol specifies.

**Open documents.** The client controls the text of each open document. A file system event must not replace an unsaved change. If the client closes and opens the same document again, the new document has a different generation. This rule also applies when the uniform resource identifier (URI) stays the same.

**Changes.** The server applies the changes in one notification in their specified order. Each change uses the text after the previous change. The server publishes the new document only if all changes in the notification pass validation. Version numbers must increase. They can skip intermediate numbers.

In UTF-16, the character `b` in `a😀b` starts at column 3 when the first column is 0. The server must not split a surrogate pair or a carriage return and line feed pair. It must apply the specified correction for positions beyond the end of a line.

**Loss of synchronization.** If the server cannot apply a change, it must not keep a partial update. It marks the document as out of synchronization and stops operations that produce edits for that document. A full-text change from the client or a new open operation restores the document.

The server must not assume that LSP supplies a general request for the full text of an arbitrary unsaved document.

**Request identity.** A request record contains the session, request identifier, internal sequence number, worker generation, document versions, and settings. A new edit alone must not cause failure of all earlier read requests. The server can send a useful answer from the initial snapshot. An old diagnostic must not replace a newer diagnostic.

**Cancellation and completion.** For a live connection, each accepted request must receive exactly one response. This rule includes canceled requests. Only the session manager can commit the response. If cancellation and completion occur at the same time, the first committed result has priority.

The server must not send a response to a notification. After a connection failure, the server cannot guarantee delivery.

**Protocol errors.** If the message length is correct but the JSON is incorrect, the server rejects only that message. If a damaged length prevents identification of the next message, the server must close the connection. It must not search the stream for a possible new message boundary.

**Work limits.** Workers must have limits and cancellation points for large text replacements, deep syntax trees, and recursive macro expansion. If a worker reaches a limit, the server must identify the analysis as incomplete. It must not store a limit failure as a compiler error in a valid Rust program.

### 7.3 Evidence for an editor response

| Function | Necessary evidence | Result without sufficient evidence |
|---|---|---|
| Document symbols, folding ranges, and selection ranges | The current syntax tree | The server returns only the ranges that syntax recovery can establish. |
| Code completion and signature help | Current scope, receiver type, accessibility, and valid candidates | The server limits results to syntax candidates. It marks the result as incomplete where the protocol permits this. It must not add an uncertain import. |
| Definition, hover, and type display | A definition and type for the current context, and the original macro position | The server gives only results that it checked. It must not select a different item with the same name. |
| References and workspace symbols | An index for the requested scope and configuration, with obsolete disk entries excluded for edited documents | An incomplete search for references returns an error that permits a retry. General symbol searches can return results from the known scope. |
| Rename and edits to multiple files | All references, a check for name conflicts, permission to edit each position, and current document versions | If one condition fails, the server rejects the complete edit. It must not change generated macro text without a valid source map. |
| Code actions and formatting | The current version, applicability of the compiler suggestion, and a compatible rustfmt | The server must not advertise an unsupported capability. It discards edits for an obsolete version. |
| Semantic tokens and inlay hints | Checked local facts and the document version | The server supplies only the ranges that it checked. It must not reuse a token difference from an unrelated version. |
| Diagnostics | The origin of each result from syntax analysis, analysis of unsaved text, or a full check of saved files | The server must not present an old error from disk as a new error in the open document. |

**Multiple files.** The server checks that the client can apply edits to specified document versions. It also checks the content fingerprints of closed files for changes. It must validate all affected inputs again before it sends an edit.

An external program can change a file after the server sends the response. If the client cannot prevent a conflict, the server must identify the limitation. It must reject automatic application of an edit if this protection is necessary.

A rename covers only the specified workspace and configurations. A rename does not automatically change code in external projects.

**Diagnostics.** The connection uses one agreed method, pull or push. A result identifier for pull diagnostics includes the document, dependencies, configuration, and scope of analysis.

For push diagnostics, the server includes the version if the client can use it. The server publishes only the latest applicable result. It must explicitly remove obsolete diagnostics. A partial check must not show success for the full workspace.

### 7.4 Response time and recovery

**Text input.** The server updates the syntax of the changed document and only the necessary local semantic data. A completion request must not start a full Cargo check or native code generation.

**Save.** The workspace settings specify the checks for a save. If a terminal task supplies the same checks for the same inputs, the server subscribes to its result. If another client still uses the task, cancellation by one client must not stop it.

**Priorities.** Foreground requests have priority over background work on the index. The scheduler increases the priority of tasks after a long wait to prevent starvation. The session manager must continue to accept changes and cancellations when the semantic worker is busy.

A new task for diagnostics can replace obsolete work. The manager must still respond to each earlier accepted request. Build tasks and editor tasks must share one host limit on parallel work. Multiple crates must not each reserve all CPU cores at the same time.

**Worker failure.** The manager starts the replacement worker with the latest text. It must close each incomplete request for the failed generation with an error, except for a permitted retry. The manager can retry a read with no side effects once before it commits a response. It must not automatically repeat an operation with external side effects.

**Repeated failures.** The initial limit is three failures in 60 seconds for the same input and operation type. At this limit, the manager isolates only that operation. An input change, a tool change, or an explicit restart by the user ends the isolation. The failure record must not contain document text.

### 7.5 Replacement of rust-analyzer

The first release covers the functions in Section 7.3 for daily work in Rust 2024 workspaces. Editor-specific commands, the full set of experimental refactorings, and debugger adapters are outside the initial scope.

The comparison must use a fixed version of rust-analyzer. Both servers must use the same workspace, project features, and trust settings.

| Function | Basis for the comparison |
|---|---|
| Go to definition | The result identifies the correct source position. |
| Code completion | The expected item is in the first five results. The number of candidates alone has no value. |
| Find references | Precision and recall use a set of known correct positions. |
| Rename | The test checks the edits and the changed program. |

Refusals and timeouts must count in the total number of requests. One confirmed incorrect edit disqualifies the replacement.

## 8. Example of a source change

The example workspace has an order book library, a simulator that uses the library, and two integration tests. The development build and the tests have the same dependency settings.

| Event | Necessary work | Work that the system can reuse | Reason in the record |
|---|---|---|---|
| The user changes an arithmetic operation in a private function that adds quantities. | The server updates syntax and checks affected types in the open file. | The server can read unchanged modules from the last saved snapshot. Build outputs stay valid for that snapshot. | The edit is unsaved. No build from disk starts. |
| The user saves the file and immediately requests tests in the terminal. | The planner combines equivalent checks of the saved snapshot. The compiler checks the changed body. | Valid name resolution, dependency libraries, and checks in progress | The record gives the saved version, the shared task, and the first changed input. |
| The dependent crates do not read the ordinary function body. | The compiler replaces the affected object. The linker replaces the test executables that receive changed inputs. | Valid objects in dependent crates and unchanged test sources | Object data changed. The semantic data that the dependent crates read did not change. |
| A dependent crate uses the same body for an inline call. | The compiler replaces the consumer objects that read the body. The linker updates the affected outputs. | Objects that did not read the body | A dependency on the inline body changed. |
| The user requests the same tests again with the same settings. | The runner executes all the requested tests. | Valid executables and debug information | The compiler and linker do no new work. The execution has its own record. |
| The user adds a feature for tests only. | The compiler checks units with different features and their affected consumers. | Units with unchanged settings | The record identifies the feature difference and the first dependency path that changed. |
| The semantic worker stops during a test. | The manager restores editor service. | The user test and build from disk continue. | The record identifies the failed worker generation and affected requests. |

A record of repeated work must identify the request, build unit, stage, first changed input, and path of the change. It must also give the reuse decision, CPU time, elapsed time, and additional bytes.

If the cause is unknown, the record must say so. It must not assign the cause to a source change without evidence. The user sees the first cause initially and can request the full path.

## 9. Acceptance tests

The limits in this section are initial requirements. A proposal to change a limit must identify the workload that failed and the cause of the failure. A change to a limit is possible only in a new revision of this specification.

The **baseline** uses the reference toolchain on the same machine. It has the same source, lockfile, target, parallelism, debug information, checks, and scope of execution. The baseline comparison must use the same request.

### 9.1 Execution time in debug mode and test mode

The comparison includes the reference and proposed versions of debug mode and test mode. It also includes optimization level 1 with the same checks, the reference release build, and CPython.

The release build and CPython supply points of comparison for execution time. The reference Rust toolchain with the same profile supplies the expected behavior for correctness tests.

| Workload | Common inputs and expected results | Operations under test |
|---|---|---|
| Order book updates | Each side of the book has 25 price levels. Both programs apply the same integer price and quantity events. The test compares the quantity at each level and the final checksum. | Loops, branches, small accessors, and bounds checks |
| Byte parser | Both programs read the same bytes. The test compares unsigned decimal fields, separators, positions of invalid fields, and the total. | Index operations, error paths, and small calls |
| Iterator operations | Both programs use the same integer sequence. The test compares the filter results, range conversions, sum, and count. | Closures, generic wrappers, temporary values, and checks |

The main inputs must stay in the same numeric range in both programs. Separate error cases must test integer overflow and panic behavior.

The comparison must use a fixed CPython version with its normal interpreter. Both programs must use explicit loops for the same algorithm. The test prohibits external native extensions and NumPy. It also prohibits advance calculation of results in only one program. The report must identify differences in data representation.

The debug executable and the actual test harness must each execute the same calculation. Both receive the input at run time. An independent test must check the result.

The report must give the time for the core calculation and the interval from process start to termination separately. The report must include the first run. Results from fast repeat runs alone are not sufficient.

| ID | Proposed limit | Decision rule |
|---|---|---|
| **R1** | For each workload, both modes must take a maximum of 20% of the CPython time. | The test compares the median time for the core calculation in each mode with the CPython median. |
| **R2** | The geometric mean of the time ratios to the reference release build must be at most 3. Each ratio must be at most 5. | The test calculates a ratio for each workload. It calculates the geometric mean separately for each mode. |
| **R3** | The maximum increase for an individual core calculation is 5% of its reference time in the same mode. | This limit also applies to operations that are already fast. |
| **R4** | The first run after an edit must recover the additional cost of compilation. | The test compares total elapsed time and CPU time separately. The report gives the results for 10 runs and 100 runs separately. |
| **R5** | The accepted number of unexplained differences is zero. | The comparison covers I01 through I13 and all mandatory debugger observations in Section 5.3. |

R1 and R2 must both pass. A comparison with CPython alone cannot identify all unnecessary work in a Rust development build. A ratio to the release build alone does not show the delay that a user experiences.

These limits apply to the specified CPU workloads. They do not predict the time for tests that depend primarily on network access, database operations, or sleep intervals. No result establishes a general speed ratio between Rust and Python.

**Break-even point.** The extra compilation time is the positive part of the difference between the new and reference compilation times. If execution saves time, the break-even point is the extra compilation time divided by the time saved per run. The calculation rounds the result to the next whole number if the quotient has a fraction.

If compilation takes longer and execution saves no time, the transformation fails. The default policy must omit a transformation if the first run costs more and only repeat runs give a benefit. The comparison must also test the policy without each pass in turn. A cache improvement must not hide the cost of an individual transformation.

### 9.2 Build time and storage

All percentages in B1 through B7 are percentages **of** the applicable baseline values. For example, a limit of 80% means a decrease of at least 20%. B8 gives the permitted increase.

| ID | Measurement | Proposed limit |
|---|---|---|
| **B1** | Time from the save of one changed private function body to the start of the first test | The p95 must be at most 80% of the baseline p95. The selection of tests and the conditions for execution must agree. |
| **B2** | Time from the same edit to completion of the development build | The p95 must be at most 85% of the baseline p95. |
| **B3** | Time to compile the selected tests and complete their execution | Total time for the edit sequence must be at most 80% of the baseline. The total includes failures and documentation tests. |
| **B4** | Compilation with an empty cache in development mode and test mode | For each mode, median elapsed time must be at most 105% of the baseline. CPU time must be at most 110%. |
| **B5** | A repeat build with the same deterministic inputs | The compiler must not generate code unnecessarily. The linker must not repeat a link without a cause. A cache hit alone must not cause a new large file write. |
| **B6** | Physical storage after 100 edits | The project, external caches, and language server index together must use at most 70% of the baseline. Peak storage before cleanup must not exceed the baseline peak. |
| **B7** | CPU time and CI cost for the same edit sequence | Total CPU time for the full process tree must be at most 85% of the baseline. With comparable prices, the cost per repeat job must be at most 90%. |
| **B8** | Performance of the original release profile | The policy for code generation must stay the same. The maximum increase is 3% for compilation time and 3% for execution time. |

The report must give separate results for public API changes, feature changes, and large macro changes. These results must stay separate from changes to a private function body. An increase of more than 10% in p95 for any of these scenarios stops integration.

For an operation below the timer resolution, the report must give the time for a group of the same operations. It must also give the absolute time. A single average must not combine empty-cache builds with repeat builds that have the same inputs.

**Storage measurements.** The report must distinguish logical file size, physical blocks, total bytes written, peak use before cleanup, and space after cleanup. The total must include each location and file type in the list.

- The `target` directory and any separate build directory
- Shared objects, compressed copies, indexes, and temporary files
- All debug files and their companion files inside and outside the project

The test counts a hard link only once for each combination of device and inode. If the test cannot identify shared extents, it must measure the change in use of a dedicated volume. A change in the location of a cache alone cannot satisfy B6.

The report must show the size of the installed tools and the existing dependency sources separately.

**Cost measurements.** The CI calculation uses the actual time units, price per runner, and rules for rounding. It includes the storage period, reads, writes, and data transfer charges. CPU seconds are a separate engineering measurement. The calculation must not add a second charge for CPU time that the runner price includes.

The two comparisons use four configurations.

| Reference configuration | Product configuration |
|---|---|
| Cargo alone | The integrated CLI without the language server |
| Cargo and rust-analyzer | The integrated CLI and the language server |

The report must show the cost of the compiler without editor work.

### 9.3 Language server tests

| ID | Test | Proposed limit |
|---|---|---|
| **L1** | Time from a document change to a syntax diagnostic in a ready workspace | A maximum p95 of 50 ms |
| **L2** | Definition, hover, and completion with a warm cache | A maximum p95 of 75 ms for definition, 75 ms for hover, and 120 ms for completion |
| **L3** | Time from the first open operation to the first useful syntax response | A maximum p95 of 300 ms. The report also gives the time to the first correct semantic response and to completion of the index. |
| **L4** | Known correct results for representative projects | Precision and recall must each be at least 99% for definitions and references. The first five completion items must contain the expected item in at least 95% of cases. |
| **L5** | Edits that can change program behavior | The server must commit zero incorrect edits. At least 98% of valid rename requests within the specified scope must succeed. |
| **L6** | A sequence of 100,000 events with document changes, cancellations, and forced worker termination | Zero manager crashes, duplicate responses, unanswered requests on live connections, lost current documents, or applications of obsolete edits |
| **L7** | Recovery of a function after one ordinary worker failure | The next minimal request for that function must complete within 2 seconds at p95. The report counts repeated failures of isolated inputs separately. |
| **L8** | Normal edits after initial preparation, without a save or explicit build request | Zero full Cargo checks and zero native object files from these edits |

For L4, each result must also be within 1 percentage point of the reference server or better. A decrease of more than 1 percentage point in any of the specified measures fails the test.

Response time starts when the client sends the request. It ends when the client receives a usable response. The report must give the proportions of failures, empty results, and timeouts. The server must not disable a completion function to satisfy a time limit.

The reference and rename tests must include macros, the same names in different scopes, and re-exports. They must cover more than one Rust edition. They must also include test-only code and different feature configurations.

### 9.4 Test conditions and failures

**Projects.** The test set must contain the five types of projects in the list.

- A small project with one crate
- An order book with multiple crates
- A project with extensive use of generics
- A project with many macros and generated files
- A workspace with many integration tests

For a public project, the report must identify the commit and the fingerprint of the lockfile. It must record the CPU, the non-uniform memory access (NUMA) configuration, the file system, parallelism, linker, and toolchain versions.

**Sequence of 100 edits.** The sequence must specify the actual order of save, check, build, and test requests for each edit.

| Type of change | Number of edits |
|---|---:|
| Private function body | 45 |
| White space and source positions | 15 |
| Generic and inline code | 10 |
| Public application programming interface (API) | 10 |
| Test code only | 10 |
| Input to a generator | 5 |
| Feature selection | 5 |
| **Total** | **100** |

**Samples.** For a comparison of clean builds, the test must include at least 10 clean builds per condition. The test must include at least 30 runs for each core calculation. For a p95 comparison, the test must include at least 100 observations per condition. The test must repeat a sequence if one sequence supplies too few observations.

The test must alternate the order of the configurations. It must keep each cache state separate. The comparison must keep observations from the same edit sequence in pairs. The report must give a 95% confidence interval. If this interval crosses the acceptance limit, the result is inconclusive.

**Initial state.** The report must show the first run without a cache separately. It must also distinguish a run with only dependencies ready from a repeat in the same workspace. It must give separate results for restoration in a different checkout.

The cost must include the initial index, CPU time after termination of the command, and new runs after a failure. A sample with an incorrect result counts as a correctness failure. It must not enter the performance statistics.

**Failure conditions.** The tests must introduce all the conditions in the table. A partial success must never become a final success.

| Area | Conditions |
|---|---|
| Cache and files | Damaged cache data, removal of a debug companion file, and a full disk |
| Publication | Termination during a link and two writers for the same result |
| Configuration | A change to the tool version |
| Requests | Reuse of a request identifier immediately after cancellation |
| Text | Edits that include an emoji and a carriage return and line feed pair (CRLF) |

**Comparison of implementations.** Each test uses the same effective settings for the reference toolchain, a clean product build, and an incremental product build. The test compares one worker with multiple workers. It repeats each configuration with the language server connected and disconnected. The report must keep the results with each transformation disabled separately to identify the cause of a difference.

## 10. Technical sources

The review date is 17 December 2026. The tables distinguish existing software from proposals and experiments. Each measurement applies to the conditions of that experiment. Section 9 gives the targets for this product.

A performance estimate for this product must not add or multiply the decreases from separate experiments.

### 10.1 The six reference projects

| Source | Finding | Design decision |
|---|---|---|
| [Name resolution and macro expansion in gccrs](https://github.com/Rust-GCC/gccrs/blob/daccbc7bbd47d91e20b7ad76450f5fbfc5937252/gcc/rust/rust-session-manager.cc#L1066-L1122) | Name resolution supplies input for macro expansion. Macro expansion also supplies input for name resolution. | All tools must obey I04. The first version uses one front end to decrease the cost of Rust compatibility. |
| [Code generation units in rustc](https://github.com/rust-lang/rust/blob/09a4ad6b65feb4e363c5625faf96a1e53db026b5/compiler/rustc_monomorphize/src/partitioning.rs#L11-L73) | The distribution of instances between units affects incremental reuse and the quality of machine code. | The compiler must check the validity of semantic queries and object files separately. |
| [Features of rustc_codegen_cranelift](https://github.com/rust-lang/rustc_codegen_cranelift/blob/7b657396dd6b5e7dc2d14e7d185e8a951ce2083e/Readme.md) | The specified revision has limited experimental support for stack unwinding. | LLVM remains the default back end to keep panic behavior in tests. Other back ends must pass the same checks. |
| [Cache lookup in Flint](https://github.com/Ataraxy-Labs/flint/blob/ccfeb694976b4634bb034b93f13335ad3a2adc4b/crates/flint-tool/src/wrapper.rs#L18-L44) | Flint first finds candidates quickly. Then it checks the actual inputs. | Section 4.2 keeps these decisions separate. The test measures the time to restore a clean checkout separately from the time to process edits. |
| [Intermediate representation in Forge](https://github.com/0xtlt/forge/blob/9d56a3bd0f2bfaa8c0b0a5c4393de803c148b6f6/ARCHITECTURE.md) and [back end identification](https://github.com/0xtlt/forge/blob/9d56a3bd0f2bfaa8c0b0a5c4393de803c148b6f6/crates/rustc_codegen_forge/src/lib.rs#L101-L111) | Small transformations are easy to check. A change of back end becomes difficult after the compiler publishes metadata. | The review must include a separate test for each transformation. The compiler must select the code generation path before it publishes metadata. |
| [Access to semantic facts in Blaze](https://github.com/indexable-inc/blaze/blob/29d119f0a17708e0ba4a6ce3936cffaa087c9ed7/crates/blaze-typeck/src/world.rs#L1-L22) and [scope of measurements](https://github.com/indexable-inc/blaze/blob/29d119f0a17708e0ba4a6ce3936cffaa087c9ed7/README.md) | Blaze records the facts that each operation reads through a restricted interface. This record helps identify the effects of a change. | The compiler must also record unsuccessful lookups. Measurements must include the cost of work that starts at the first call. |

### 10.2 Technical evidence for the design

| Source | Finding | Design decision |
|---|---|---|
| [Cargo experiment to remove duplicate metadata](https://blog.rust-lang.org/inside-rust/2026/08/18/reducing-target-dir-size-on-nightly/) | The nightly toolchain ran on Linux x86-64. The `dev` builds included incremental compilation and debug information. The size of `target` for Cargo decreased from 3151.16 to 2910.88 MiB (7.6%). For serde, it decreased from 179.70 to 171.29 MiB (4.7%). | With debug information, these results do not support a 30% reduction from this change alone. B6 applies to total storage. |
| [Cargo proposal and merge record for shared object storage](https://github.com/rust-lang/cargo/pull/17512) | The nightly experiment uses shared storage for object files. In a limited set of measurements, the author found lower disk use and additional work to calculate hashes. | Shared storage cannot decrease the cost of a completed compilation. |
| [Rust build plan](https://goals.rust-lang.org/2026/roadmap-fast-builds.html), [relinking](https://goals.rust-lang.org/2026/relink-dont-rebuild.html) and [reuse between commands](https://goals.rust-lang.org/2026/incremental-system-rethought.html) | Rust has separate goals for less recompilation of dependent crates and for reuse between commands. Separate evidence is necessary for each goal. | Section 4 gives the conditions for each decision. The stable toolchain does not guarantee these results. |
| [Parallel front end experiment](https://blog.rust-lang.org/2026/11/16/enabling-parallel-frontend-on-nightly/) | With 8 threads, clean debug builds of individual leaf crates took 36.1% less time on average. The mean improvement for incremental builds was 3% to 5%. | Throughput for one crate cannot establish throughput for a workspace. The limit on CPU cost must include editor work. |
| [Experiment with smaller code generation units](https://github.com/rust-lang/rust/pull/162692#issuecomment-6098818432) | The report identified 38 changes in the primary measurements of instruction count. Of these, 36 became worse and 2 improved. These counts do not measure total build time. | The division into smaller units in #91 stays outside the default policy. |
| [Symbol name storage experiment](https://github.com/rust-lang/rust/pull/167099), [cache promotion rules](https://github.com/rust-lang/rust/blob/1.100.1/compiler/rustc_query_impl/src/incremental.rs#L105-L159) and [missing values during promotion](https://github.com/rust-lang/rust/pull/158059) | Some query results have a high storage cost. Under the existing promotion rules, the absence of a mandatory value can show a compiler defect. | Storage, promotion and restoration must use the same rules to identify values that the cache can omit. |
| [Incremental validation in rustc](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation.html), [trait solver cache](https://rustc-dev-guide.rust-lang.org/solve/caching.html) and [a missing dependency](https://github.com/rust-lang/rust/pull/133828) | Results can depend on read order, cycles and remaining search depth. Dependencies of the first calculation also affect validity. | I05 and I06 have priority over speed. |
| [Cargo profiles](https://doc.rust-lang.org/cargo/reference/profiles.html), [profile equivalence](https://github.com/rust-lang/cargo/blob/3acc79c0c841844675bc53a605922dbfc441e750/src/workspace/profiles.rs#L740-L757) and [values available to build scripts](https://github.com/rust-lang/cargo/blob/3acc79c0c841844675bc53a605922dbfc441e750/src/compiler/custom_build.rs#L360-L390) | Cargo already shares some work between compatible profiles. Optimization levels and build scripts can change the result. | The report must not count benefits that Cargo already supplies. Section 5.1 specifies the independent policy. |
| [Test mode](https://doc.rust-lang.org/rustc/tests/index.html), [Cargo tests](https://doc.rust-lang.org/cargo/commands/cargo-test.html), [rustdoc tests](https://doc.rust-lang.org/rustdoc/write-documentation/documentation-tests.html#standalone_crate) and [Cargo messages](https://doc.rust-lang.org/cargo/reference/external-tools.html) | Test mode changes conditional compilation and the entry point. Compiler messages alone cannot show that the tests are complete. | The specification gives separate requirements for test execution and completion of the full request. |
| [Existing MIR passes](https://github.com/rust-lang/rust/blob/1.100.1/compiler/rustc_mir_transform/src/lib.rs#L687-L776), [MIR lifetime](https://rustc-dev-guide.rust-lang.org/mir/passes.html) and [LLVM transformations](https://llvm.org/docs/Passes.html) | The compiler already does some optimizations. Ownership rules limit access to the intermediate representation. | The test measures only the additional effect of each pass in Section 5.2. |
| [rust-analyzer architecture](https://rust-analyzer.github.io/book/contributing/architecture.html), [shared trait solver](https://rustc-dev-guide.rust-lang.org/solve/sharing-crates-with-rust-analyzer.html) and [separate target directory](https://rust-analyzer.github.io/book/configuration.html#rust-analyzercargotargetdir) | rust-analyzer keeps all source text in its syntax trees. It isolates macro execution and shares type libraries with rustc. Its configuration specifies if it uses a separate `target` directory. | The cost comparison must use the actual disk space for the selected configuration. The server must use the compiler rules. Each request has a separate lifetime. |
| [LSP 3.18 specification](https://github.com/microsoft/language-server-protocol/blob/gh-pages/_specifications/lsp/3.18/specification.md) and [clangd scheduling](https://clangd.llvm.org/design/threads) | A server can decrease obsolete background work and still obey the rules for request lifetimes and cancellation. | Only the session manager can send the final response. It must check the document generation. |

## 11. Maintenance and release sequence

The module that owns a decision must also control changes to that decision. Each setting that can affect a result must have a record. The record must identify the owner and the effect on cache keys. It must also identify the stages for new validation and the regression test.

If the toolchain cannot classify a new flag, the toolchain must not extend reuse for the affected work. Only the adapter for the applicable version can depend on internal rustc formats or the Cargo directory structure.

| Stage | Decision for review | Evidence for the next stage | Action after a failure |
|---|---|---|---|
| **0** | Reference conditions and measurements | The test team can reproduce the delays by cause for 100 edits. It can reproduce the execution, storage, CPU, diagnostic, and debugger results. | The team corrects the measurement procedure. |
| **1** | Origin of saved and unsaved data, and combination of identical tasks | The review checks I01 through I13. The records explain all reuse between modes. | The product uses the reference Cargo plan and rustc validation. |
| **2** | Selective storage of query results and removal of duplicates | The review compares #33, #173, and #174 separately. The cache passes the recovery tests. | The product uses a separate generation with the previous cache format. |
| **3** | Limited transformations for debug mode and test mode | The product passes R1 through R5. The report gives the total effect and the cost and benefit of each pass. | A new policy version omits the affected transformation. |
| **4** | Reuse of dependent objects and new links | The product passes B1 through B8. Negative tests for changes to public interfaces, generics, and features pass. | The compiler restores the original scope of invalidation. |
| **5** | Replacement of the editor service | The product passes L1 through L8. The integrated workloads also pass B1 through B8 again. | The server removes unverified capabilities from its list. The team postpones the replacement decision. |

At each toolchain update, the maintainer must first remove local changes that the upstream project now supplies. The team must repeat the comparisons with the new baseline.

Each tool version uses a separate cache generation. The previous tools and the original inputs must be sufficient to restore the previous configuration. If the compiler changes the code generation path, it must start a new generation. It must not combine previously published metadata with new objects.

### Final acceptance

For one edit and one test run, the product must explain each repeated calculation. It must complete all necessary checks and tests. The wait time, physical storage, and total CPU time must decrease together.

The executables for debug mode and test mode must also pass the tests in Section 9.1. This specification stays in review until the evidence shows that the product satisfies these conditions.
