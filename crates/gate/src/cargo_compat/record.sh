#!/bin/sh
set -eu

directory=$(mktemp -d "$GATE_RECORD_DIR/$(date +%s%N)-XXXXXX")
if [ "$1" = --build-script ]; then
    compiler=$GATE_RECORD_DIR/$2
    shift 2
    cp "$compiler/program" "$directory/launch"
fi
printf '%s\0' "$@" >"$directory/args"
env -0 >"$directory/env"
pwd -P >"$directory/cwd"
if [ -f "$directory/launch" ]; then
    shift
    fifo=$directory/pipe
    mkfifo "$fifo"
    cat "$fifo" >"$directory/stdout" &
    reader=$!
    set +e
    "$compiler/original" "$@" >"$fifo"
    status=$?
    set -e
    wait "$reader"
    rm "$fifo"
    cat "$directory/stdout"
    exit "$status"
fi

case ${CARGO_CRATE_NAME-}:${CARGO_BIN_NAME-} in
    build_script_*:) ;;
    *) exec "$@" ;;
esac
previous=
out=
extra=
kind=
for arg in "$@"; do
    case $previous in
        --out-dir) out=$arg ;;
        --crate-type) kind=$arg ;;
    esac
    case $arg in
        extra-filename=*|-Cextra-filename=*) extra=${arg#*=} ;;
    esac
    previous=$arg
done
if [ "$kind" != bin ] || [ -z "$out" ]; then
    exec "$@"
fi
"$@"
program=$out/$CARGO_CRATE_NAME$extra
printf %s "$program" >"$directory/program"
mv "$program" "$directory/original"
printf '%s\n' '#!/bin/sh' 'exec "$GATE_RECORD_DIR/../record.sh" --build-script '"${directory##*/}"' "$0" "$@"' >"$program"
chmod 700 "$program"
