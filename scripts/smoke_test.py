#!/usr/bin/env python3
"""Run a prebuilt D-router binary and verify its local health endpoint."""

from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.request import urlopen

UI_ROUTES = (
    "overview", "models", "connect", "playground", "analytics", "latency", "budget",
    "provider-caps", "alerts", "alert-delivery", "combos", "providers", "quota",
    "api-keys", "traffic", "settings",
)


def check_dashboard_routes(port: int) -> None:
    base = f"http://127.0.0.1:{port}"
    for route in UI_ROUTES:
        with urlopen(f"{base}/{route}", timeout=2) as response:
            body = response.read().decode("utf-8")
            if response.status != 200 or "text/html" not in response.headers.get("Content-Type", ""):
                raise RuntimeError(f"/{route} did not return dashboard HTML")
            if f'data-page="{route}"' not in body:
                raise RuntimeError(f"/{route} did not include its page section")
    try:
        urlopen(f"{base}/not-a-dashboard-route", timeout=2)
    except HTTPError as error:
        if error.code != 404:
            raise RuntimeError(f"unknown dashboard route returned HTTP {error.code}") from error
    else:
        raise RuntimeError("unknown dashboard route unexpectedly returned HTTP 200")


def check_health_routes(port: int) -> None:
    expected = {
        "/livez": {"ok": True, "service": "d-router", "status": "live"},
        "/readyz": {"ok": True, "service": "d-router", "status": "ready"},
        "/healthz": {"ok": True, "service": "d-router"},
    }
    base = f"http://127.0.0.1:{port}"
    for route, payload in expected.items():
        with urlopen(f"{base}{route}", timeout=2) as response:
            actual = json.loads(response.read())
            if response.status != 200 or actual != payload:
                raise RuntimeError(f"{route} returned unexpected health response: {actual!r}")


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
            D_ROUTER_TUI="1",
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
                    check_health_routes(port)
                    check_dashboard_routes(port)
                    process.terminate()
                    try:
                        output, _ = process.communicate(timeout=5)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        output, _ = process.communicate(timeout=5)
                    if "Action [s/d/u/q]" in output:
                        raise RuntimeError("interactive menu appeared without terminal stdin/stdout")
                    print(f"PASS: {binary.name} started; all 3 health endpoints and {len(UI_ROUTES)} dashboard routes passed")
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
