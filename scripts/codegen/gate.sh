# Sourced by measure_codegen. Compile the same probe into two temporary
# gate trees. Only the process runner varies in this comparison.
build_gate_probe() (
    local arm=$1 revision=$2
    local tree="$temp/gate-$arm"
    mkdir "$tree"
    git -C "$repo" archive "$revision" .cargo Cargo.toml Cargo.lock crates rust-toolchain.toml |
        tar -x -C "$tree"
    ln -s "$repo/vendor" "$tree/vendor"
    cd "$tree"
    local main=crates/gate/src/main.rs
    sed -i 's/^fn main()/fn gate_main()/' "$main"
    cat >>"$main" <<'RS'

fn main() -> std::process::ExitCode {
    use std::io::Write as _;
    let mut args = std::env::args_os().skip(1);
    let Some(mode) = args.next() else { return gate_main() };
    let mut child = std::process::Command::new(args.next().unwrap());
    child.args(args);
    let input = if mode == "compile" {
        // Use the same prepared launch even on revisions before gate TLS setup.
        child
            .env("CRABINARY_ROLE", "compiler")
            .env("CRABINARY_FORCE_LANE", "ProductCode")
            .env("CRABINARY_CANDIDATE_FD", "0");
        platform::process::configure_glibc_optional_static_tls(&mut child);
        Some(std::fs::read("candidate.json").unwrap())
    } else {
        assert_eq!(mode, "run");
        None
    };
    let start = std::time::Instant::now();
    let output = generate::process::run(&mut child, input.as_deref()).unwrap();
    let elapsed = start.elapsed();
    std::io::stderr().write_all(&output.stderr).unwrap();
    assert!(output.status.success());
    std::io::stdout().write_all(&output.stdout).unwrap();
    std::fs::write("gate.ns", elapsed.as_nanos().to_string()).unwrap();
    std::process::ExitCode::SUCCESS
}
RS
    cargo build --release --locked --offline -p gate
    cp "$CARGO_TARGET_DIR/release/gate" "$temp/$arm/probe"
)

gate_sample() (
    local pair=$1 arm=$2
    local probe="$temp/$arm/probe"
    unset GLIBC_TUNABLES CRABINARY_TLS_REEXEC
    rm -f "$lib" gate.ns
    CRABINARY_ADAPTER_COPY="$CRABINARY_ADAPTER_PATH" CRABINARY_REPORT_FD=3 \
        "$probe" compile "$temp/head/crab" "${args[@]}" 3>report.json
    check_product_report
    cmp "$lib" "$temp/head/$lib"
    local compile_ns
    compile_ns=$(cat gate.ns)
    rm gate.ns
    "$probe" run "$temp/head/run" >actual
    cmp expected actual
    echo "gate-pair $name $pair $arm $compile_ns $(cat gate.ns)"
)

gate_series() {
    local pair arm order
    gate_sample 0 base >/dev/null
    gate_sample 0 head >/dev/null
    for ((pair=1;pair<=30;pair++)); do
        if ((pair%2)); then order="base head"; else order="head base"; fi
        for arm in $order; do gate_sample "$pair" "$arm"; done
    done
}

build_gate_probe base "$base"
build_gate_probe head HEAD
sha256sum "$temp"/{base,head}/probe
