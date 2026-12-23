# Crabinary command reference

The blocks below are generated from the built executable. `gate docs`
(check `docs_match_executable`) compares them byte for byte: the first
with `target/debug/crab --help`, the second with `crab doctor` run in
the healthy fixture `crates/gate/cases/doctor_healthy/`. [Edward Tufte, Richard Feynman]

<!-- crab --help -->
```
Usage: crab <command>

Commands:
  doctor    check the pinned toolchain and the host tools
  build     build a package through Cargo
  check     check a package through Cargo
  run       run a package through Cargo
  test      test a package through Cargo
  bench     benchmark a package through Cargo

Options:
  --help    print this help
```

<!-- crab doctor -->
```
version: ok
component rustc-x86_64-unknown-linux-gnu: ok
component cargo-x86_64-unknown-linux-gnu: ok
component rust-std-x86_64-unknown-linux-gnu: ok
component rustc-dev-x86_64-unknown-linux-gnu: ok
component rust-src: ok
component llvm-tools-preview-x86_64-unknown-linux-gnu: ok
component clippy-preview-x86_64-unknown-linux-gnu: ok
component rustfmt-preview-x86_64-unknown-linux-gnu: ok
component rust-analyzer-preview-x86_64-unknown-linux-gnu: ok
librustc_driver: ok
std: ok
rust-lld: ok
cc: ok
readelf: ok
timeout version: timeout (GNU coreutils) 9.12
readelf version: GNU readelf (GNU Binutils for Ubuntu) 2.47
jq version: jq-1.8.2
```
