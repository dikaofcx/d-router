#!/usr/bin/env python3
"""Run a prebuilt D-router binary and verify its local health endpoint."""

from __future__ import annotations

import os
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from urllib.error import URLError
from urllib.request import urlopen


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def main() -> int:
    if len(sys.argv) != 2:
        print(f"usage: {sys.argv[0]} <d-router-binary>", file=sys.stderr)
        return 2

    binary = Path(sys.argv[1]).resolve()
    if not binary.is_file():
        print(f"binary not found: {binary}", file=sys.stderr)
        return 2

    port = free_port()
    with tempfile.TemporaryDirectory(prefix="d-router-smoke-") as data_dir:
        env = os.environ.copy()
        env.update(
            D_ROUTER_HOST="127.0.0.1",
            D_ROUTER_PORT=str(port),
            D_ROUTER_CONFIG=str(Path(data_dir) / "config.json"),
            D_ROUTER_USAGE_DB=str(Path(data_dir) / "usage.sqlite"),
        )
        process = subprocess.Popen(
            [str(binary)],
            cwd=data_dir,
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        )
        try:
            deadline = time.monotonic() + 15
            last_error: Exception | None = None
            while time.monotonic() < deadline:
                if process.poll() is not None:
                    output = process.stdout.read() if process.stdout else ""
                    raise RuntimeError(f"D-router exited with {process.returncode}:\n{output}")
                try:
                    with urlopen(f"http://127.0.0.1:{port}/healthz", timeout=1) as response:
                        if response.status != 200:
                            raise RuntimeError(f"health endpoint returned HTTP {response.status}")
                        print(f"PASS: {binary.name} started and /healthz returned HTTP 200")
                        return 0
                except (OSError, URLError) as error:
                    last_error = error
                    time.sleep(0.2)
            process.terminate()
            try:
                output, _ = process.communicate(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                output, _ = process.communicate(timeout=5)
            raise RuntimeError(f"D-router did not become healthy: {last_error}\n{output}")
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait(timeout=5)


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:
        print(error, file=sys.stderr)
        raise SystemExit(1)
