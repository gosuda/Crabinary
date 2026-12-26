# Quickstart

Run `crab doctor` first. Confirm that every check line ends with
`ok`. Then run `crab test` in an unmodified Cargo project.

<!-- quickstart -->
```
crab doctor
crab test
```

`crab doctor` checks the pinned toolchain and the host tools and
prints one line per shipped grant row. See the command reference in
[docs/reference.md](reference.md) for its output form.

`crab test` builds the project and runs its tests. Pinned Cargo
1.101.0 is the reference for the outcomes and the exit status.

## Time target

The 300 s figure for this quickstart is a target, not a measured
result. The measurement record is `quickstart.elapsed_s` in
`crates/gate/measurements/s1.toml`. That file is the only source for
the measured value, its command, its machine and its date. Until the
record exists, no measured quickstart time is stated here.
