# Sourced from measure_codegen after validating the uninstrumented head binary.
# Hold the compiler, adapter and input fixed. Time the real compiler process,
# excluding shell setup, the gate poll interval and the diagnostic build.
unset GLIBC_TUNABLES CRABINARY_TLS_REEXEC
mkdir "$temp/trace" "$temp/instrumented"
echo "startup-compiler $(sha256sum "$temp/head/crab")"

startup_unit() (
    local mode=$1 order=$2 arm=$3
    if [[ $arm == prepared ]]; then
        export GLIBC_TUNABLES=glibc.rtld.optional_static_tls=65536
    fi
    local compiler=head
    if [[ $mode == trace ]]; then compiler=trace; fi
    compile_unit "$compiler" "$lib" launch.stats "${args[@]}" 2>launch.log || {
        cat launch.log >&2
        return 1
    }
    cmp "$lib" "$temp/head/$lib"
    if [[ $mode == trace ]]; then
        local count=0
        if [[ $arm == inherited ]]; then count=1; fi
        awk -v count="$count" '
            /^role-reexec$/ {reexec++}
            /^role-load / && NF == 5 && $2 > 0 && $3 > 0 && $4 > 0 && $5 > 0 {load++}
            END {exit !(load == 1 && reexec + 0 == count)}
        ' launch.log
        echo "startup-trace $name $order $arm $(grep '^role-load ' launch.log | cut -d' ' -f2-)"
    else
        echo "startup-pair $name $order $arm $(cat launch.stats)"
    fi
)

startup_series() (
    local mode=$1 name=$2 edition=$3 source=$4
    local lib=lib$name.rlib
    local args=(--crate-name "$name" --crate-type rlib --edition "$edition" -Cpanic=abort
                -Copt-level=3 -Cembed-bitcode=no -o "$lib" "$source")
    test -f "$temp/$name.validated"
    startup_unit "$mode" 0 inherited >/dev/null
    startup_unit "$mode" 0 prepared >/dev/null
    local pair
    for ((pair=1;pair<=30;pair++)); do
        if ((pair%2)); then
            startup_unit "$mode" "$pair" inherited
            startup_unit "$mode" "$pair" prepared
        else
            startup_unit "$mode" "$pair" prepared
            startup_unit "$mode" "$pair" inherited
        fi
    done
)

startup_series wall unicode_ident 2021 "$repo/vendor/unicode-ident/src/lib.rs"
startup_series wall utf8parse 2018 "$temp/utf8parse-0.2.0/src/lib.rs"
startup_series wall fnv_calls 2024 "$repo/scripts/codegen/fnv_calls.rs"

# Never install trace code in the shipping compiler. Refuse a moved probe.
(
    cd "$repo"
    git archive HEAD .cargo Cargo.toml Cargo.lock crates rust-toolchain.toml |
        tar -x -C "$temp/instrumented"
    ln -s "$repo/vendor" "$temp/instrumented/vendor"
    cd "$temp/instrumented/crates/crabinary/src"
    awk '/^        return reexec\(args\);$/ {
        print "        eprintln!(\"role-reexec\");"; sites++
    }
    { print }
    END { exit sites != 1 }' role.rs >role.new
    mv role.new role.rs
    awk '
        /^fn open_driver\(\) -> Result<\(\), LoadError> \{$/ {
            print "fn open_driver() -> Result<std::time::Instant, LoadError> {"
            sites++; next
        }
        /^    load_driver\(&path\)$/ {
            print "    let located = std::time::Instant::now();"
            print "    load_driver(&path)?;"
            print "    Ok(located)"
            sites++; next
        }
        /^    pub fn load_copy\(/ { active = 1 }
        active && /^        open_driver\(\)\?;/ {
            print "        let begin = std::time::Instant::now();"
            print "        let located = open_driver()?;"
            print "        let driver = std::time::Instant::now();"
            sites++; next
        }
        active && /^        let entry = load_from_file\(&file\)\?;/ {
            print "        let verified = std::time::Instant::now();"
            print
            print "        let loaded = std::time::Instant::now();"
            print "        eprintln!(\"role-load {} {} {} {}\", (located - begin).as_nanos(), (driver - located).as_nanos(), (verified - driver).as_nanos(), (loaded - verified).as_nanos());"
            sites++; active = 0; next
        }
        { print }
        END { exit sites != 4 || active }
    ' role/loader.rs >loader.new
    mv loader.new role/loader.rs
)
build_compiler "$temp/instrumented" trace
startup_series trace unicode_ident 2021 "$repo/vendor/unicode-ident/src/lib.rs"
echo "startup-validated 3 30"
