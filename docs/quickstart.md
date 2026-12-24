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
1.100.1 is the reference for the outcomes and the exit status.

## Time target

The 300 s figure for this quickstart is a target, not a measured
result. The `quickstart` table in
`crates/gate/measurements/s1.toml` records its own
`measured_at` run stamp, host, processor, command, and host class,
as well as `elapsed_s` and its verdict. The command is
(`target/debug/gate docs --quickstart crates/gate/cases/quickstart`). Until the record exists, no
measured quickstart time is stated here.
