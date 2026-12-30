# Measure a clean Cargo release build through the real coordinator. The
# direct compiler series bypasses adapter extraction and receipt validation.
coordinator_sample() {
    local pair=$1 arm=$2
    rm -rf -- "$temp/project/target"
    "$temp/timed" --sample-parent cargo.stats "$temp/$arm/crab" build \
        --release --offline --locked --no-store >cargo.out 2>cargo.err || {
        cat cargo.err >&2
        return 1
    }
    local lib=target/release/libshlex.rlib
    test -s "$lib"
    check_shlex "$lib" >actual
    cmp expected actual
    echo "coordinator-pair shlex $pair $arm $(cat cargo.stats)"
}

check_shlex() {
    "$rustc_bin" --edition 2024 -Copt-level=3 --cfg shlex --extern "shlex=$1" \
        "$repo/scripts/codegen/drivers.rs" -o check-shlex
    ./check-shlex
}

(
    unset CARGO_TARGET_DIR CARGO_BUILD_TARGET_DIR CRABINARY_STORE CRABINARY_ADAPTER_COPY
    unset CRABINARY_ROLE CRABINARY_FORCE_LANE CARGO
    export XDG_STATE_HOME="$temp/state" CARGO_HOME="$temp/cargo-home"
    mkdir "$XDG_STATE_HOME" "$CARGO_HOME"
    cp -R "$corpus/vendor/shlex" "$temp/project"
    cd "$temp/project"
    "$(dirname "$rustc_bin")/cargo" generate-lockfile --offline
    "$rustc_bin" --crate-name shlex --crate-type rlib --edition 2018 -Copt-level=3 \
        --cfg 'feature="std"' src/lib.rs -o liboracle.rlib
    check_shlex liboracle.rlib >expected
    grep -Eq '^[1-9][0-9]*$' expected
    coordinator_sample 0 base >/dev/null
    coordinator_sample 0 head >/dev/null
    for ((pair=1;pair<=30;pair++)); do
        if ((pair%2)); then order="base head"; else order="head base"; fi
        for arm in $order; do coordinator_sample "$pair" "$arm"; done
    done
    echo "coordinator-validated shlex 30 $(cat expected)"
)
