import json
import os
from pathlib import Path
import select
import subprocess
import sys

import pytest


_START = ("/usr/local/bin/galaris-runtime", "serve")


@pytest.fixture
def startup(tmp_path, monkeypatch):
    log = tmp_path / "startup.jsonl"
    monkeypatch.setenv("PATH", f"{tmp_path}:{os.environ['PATH']}")
    monkeypatch.setenv("APP_ENV", "prod")
    monkeypatch.setenv("WEB_CONCURRENCY", "4")
    monkeypatch.setenv("SYNTHETIC_STARTUP_LOG", str(log))
    for program in ("python", "uv", "uvicorn"):
        path = tmp_path / program
        path.write_text(f"#!{sys.executable}\n" + """
import json
import os
from pathlib import Path
import signal
import sys

command = Path(sys.argv[0]).name
arguments = sys.argv[1:]
with open(os.environ["SYNTHETIC_STARTUP_LOG"], "a") as log:
    print(json.dumps([command, arguments, os.getenv("WEB_CONCURRENCY")]), file=log)
if arguments[:2] == ["-m", "core.dbadmin"]:
    if os.getenv("SYNTHETIC_DBADMIN_FAILURE"):
        print("synthetic original DbAdmin cause", file=sys.stderr)
        sys.exit(17)
elif command == "uvicorn" and os.getenv("SYNTHETIC_WAIT_FOR_STOP"):
    def stop(signum, frame):
        print("synthetic graceful shutdown", flush=True)
        sys.exit(0)
    signal.signal(signal.SIGTERM, stop)
    signal.alarm(12)
    print("synthetic backend ready", flush=True)
    signal.pause()
""")
        path.chmod(0o755)
    return log


@pytest.mark.parametrize("workers", [("--workers=2",), ("--workers", "2"), ("--workers",)])
def test_unsupported_worker_topology_stops_before_dbadmin(startup, workers):
    result = subprocess.run([*_START, "uvicorn", "main:app", *workers], capture_output=True, text=True, timeout=5)

    assert result.returncode != 0
    assert "one Uvicorn worker" in result.stderr
    assert not startup.exists()


@pytest.mark.parametrize("environment", ["prod", "pp", "dev"])
def test_startup_runs_dbadmin_once_and_pins_one_worker(startup, tmp_path, monkeypatch, environment):
    monkeypatch.setenv("APP_ENV", environment)
    tests = tmp_path / "domain" / "tests"
    tests.mkdir(parents=True)

    subprocess.run([*_START, "uvicorn", "main:app"], cwd=tmp_path, check=True, timeout=5)

    commands = [json.loads(line) for line in startup.read_text().splitlines()]
    if environment == "dev":
        sync, dbadmin, server = commands
        assert sync[:2] == ["uv", ["sync", "--frozen"]]
        assert server[0] == "python"
        assert "debugpy" in server[1] and "--reload" in server[1]
        assert str(tests) in server[1]
    else:
        dbadmin, server = commands
        assert server[0] == "uvicorn"
        assert "--reload" not in server[1]
    assert dbadmin[:2] == ["python", ["-m", "core.dbadmin", "synchronize"]]
    assert server[2] is None
    assert server[1][server[1].index("--workers") + 1] == "1"


def test_dbadmin_failure_blocks_serve_and_preserves_original_failure(startup, monkeypatch):
    monkeypatch.setenv("SYNTHETIC_DBADMIN_FAILURE", "1")

    result = subprocess.run([*_START, "uvicorn", "main:app"], capture_output=True, text=True, timeout=5)

    assert result.returncode == 17
    assert "python -m core.dbadmin synchronize" in result.stderr
    assert "synthetic original DbAdmin cause" in result.stderr
    assert len(startup.read_text().splitlines()) == 1


def test_supervisor_forwards_stop_to_running_backend(startup: Path, monkeypatch):
    monkeypatch.setenv("SYNTHETIC_WAIT_FOR_STOP", "1")
    with subprocess.Popen([*_START, "uvicorn", "main:app"], stdout=subprocess.PIPE, text=True) as process:
        try:
            assert process.stdout is not None
            readable, _, _ = select.select([process.stdout], [], [], 5)
            assert readable
            assert process.stdout.readline().strip() == "synthetic backend ready"

            process.terminate()
            assert process.wait(timeout=5) == 143
            assert process.stdout.read().strip() == "synthetic graceful shutdown"
        finally:
            if process.poll() is None:
                process.terminate()
