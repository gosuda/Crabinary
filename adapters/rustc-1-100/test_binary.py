import json
import os
import subprocess
import sys
from pathlib import Path


def build_adapter(cargo: str) -> bytes:
    name = "crabinary-rustc-1-100"
    build = subprocess.run(
        [
            cargo,
            "build",
            "--locked",
            "--offline",
            "-p",
            name,
            "--bin",
            name,
            "--message-format=json-render-diagnostics",
        ],
        cwd=Path(__file__).resolve().parents[2],
        env={**os.environ, "CARGO_NET_OFFLINE": "true"},
        stdout=subprocess.PIPE,
        check=True,
    )
    try:
        binaries = [
            message["executable"]
            for message in map(json.loads, build.stdout.splitlines())
            if message["reason"] == "compiler-artifact"
            and message["target"]["name"] == name
            and message["target"]["kind"] == ["bin"]
        ]
    except (KeyError, TypeError, ValueError) as error:
        sys.exit(f"error: malformed Cargo artifact output: {error}")
    if len(binaries) != 1 or not isinstance(binaries[0], str):
        sys.exit(f"error: expected exactly one {name} executable from Cargo")
    binary = Path(binaries[0])
    if (
        not binary.is_absolute()
        or not binary.is_file()
        or not os.access(binaries[0], os.X_OK)
    ):
        sys.exit(f"error: invalid {name} executable from Cargo: {binary!r}")
    return os.fsencode(binaries[0])


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("usage: python3 test_binary.py CARGO")
    sys.stdout.buffer.write(build_adapter(sys.argv[1]))
