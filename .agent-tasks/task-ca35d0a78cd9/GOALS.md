# task-ca35d0a78cd9

## Goal
Setup repo for implementing the spec, make it fully prepared.

## Success criteria
- [ ] With an unsaved edit in the editor, a disk build produces the same observations as a clean build of the saved sources.
- [ ] After a private function edit, first-test p95 is at most 80% of baseline and all selected tests run.
- [ ] For each section 9.1 workload, debug and test medians are at most 20% of CPython time with all required checks and debugger observations intact.
- [ ] Across the section 9.4 sequence, total physical storage is at most 70% and process-tree CPU time at most 85% of baseline.
- [ ] In a ready workspace, completion p95 is at most 120 ms and typing alone starts no full build.

## Verification
- overlay_isolation: `.agent-tasks/task-ca35d0a78cd9/tests/overlay_isolation.rs`, `cargo test --manifest-path .agent-tasks/task-ca35d0a78cd9/Cargo.toml --test overlay_isolation`
- private_edit: `.agent-tasks/task-ca35d0a78cd9/tests/private_edit.rs`, `cargo test --manifest-path .agent-tasks/task-ca35d0a78cd9/Cargo.toml --test private_edit`
- checked_execution: `.agent-tasks/task-ca35d0a78cd9/tests/checked_execution.rs`, `cargo test --manifest-path .agent-tasks/task-ca35d0a78cd9/Cargo.toml --test checked_execution`
- edit_cost: `.agent-tasks/task-ca35d0a78cd9/tests/edit_cost.rs`, `cargo test --manifest-path .agent-tasks/task-ca35d0a78cd9/Cargo.toml --test edit_cost`
- warm_completion: `.agent-tasks/task-ca35d0a78cd9/tests/warm_completion.rs`, `cargo test --manifest-path .agent-tasks/task-ca35d0a78cd9/Cargo.toml --test warm_completion`

## Boundaries
- Project-stable rules remain in project configuration.
- Task-specific goals and criteria remain under `.agent-tasks/task-ca35d0a78cd9/`.
