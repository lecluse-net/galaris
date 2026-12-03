"""Exercise the full server lifecycle in the opt-in SDK-free qualification."""

import asyncio
from contextlib import suppress
from importlib.util import find_spec
import os
from pathlib import Path
import signal
import socket
import sys

import httpx
import pytest

from core.settings import settings


pytestmark = pytest.mark.skipif(
    find_spec("pydantic_ai") is not None,
    reason="Requires the SDK-free backend qualification environment.",
)

# Pass an already-bound loopback socket so another test cannot win a port race.
# No application services, workers or readiness probes are replaced in the child.
_SERVE = """
import socket
import sys
from uvicorn import Config, Server

with socket.socket(fileno=int(sys.argv[1])) as listener:
    config = Config("main:app", lifespan="on", access_log=False, proxy_headers=False,
                    timeout_graceful_shutdown=15)
    Server(config).run(sockets=[listener])
"""


async def _ready(server: asyncio.subprocess.Process, port: int) -> httpx.Response:
    status = "no response"
    try:
        async with asyncio.timeout(50), httpx.AsyncClient(
            base_url=f"http://127.0.0.1:{port}", timeout=2, trust_env=False,
        ) as client:
            while server.returncode is None:
                try:
                    response = await client.get("/api/health/ready")
                except httpx.TransportError:
                    pass
                else:
                    if response.status_code == 200:
                        return response
                    status = f"HTTP {response.status_code}: {response.text[:1000]}"
                    if response.status_code != 503:
                        raise RuntimeError(f"Unexpected readiness response: {status}")
                await asyncio.sleep(0.1)
    except TimeoutError as error:
        raise RuntimeError(f"Server did not become ready: {status}") from error
    raise RuntimeError(f"Server exited with status {server.returncode} before readiness: {status}")


async def _stop(server: asyncio.subprocess.Process) -> bool:
    if server.returncode is None:
        with suppress(ProcessLookupError):
            server.terminate()
    try:
        async with asyncio.timeout(30):
            status = await server.wait()
        with suppress(ProcessLookupError):
            os.killpg(server.pid, 0)
            return False  # The server exited but left an application worker behind.
        return status in {0, -signal.SIGTERM}
    except TimeoutError:
        return False
    finally:
        with suppress(ProcessLookupError):
            os.killpg(server.pid, signal.SIGKILL)
        await server.wait()


def _log_tail(path: Path) -> str:
    with path.open("rb") as stream:
        stream.seek(max(0, path.stat().st_size - 12_000))
        return stream.read(12_000).decode("utf-8", errors="replace")


@pytest.mark.asyncio
@pytest.mark.usefixtures("committed_database")
async def test_server_reaches_readiness_and_stops_without_pydantic_ai(tmp_path: Path) -> None:
    assert settings.POSTGRES_DB.startswith("test_concurrency_")
    log_path = tmp_path / "uvicorn.log"
    with log_path.open("wb") as log, socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        port = listener.getsockname()[1]
        server = await asyncio.create_subprocess_exec(
            sys.executable, "-c", _SERVE, str(listener.fileno()),
            cwd=Path(__file__).resolve().parents[1],
            env={**os.environ, "POSTGRES_DB": settings.POSTGRES_DB, "APP_HOST": "http://127.0.0.1"},
            pass_fds=(listener.fileno(),), start_new_session=True,
            stdout=log, stderr=asyncio.subprocess.STDOUT,
        )

    try:
        try:
            readiness = (await _ready(server, port)).json()
        except RuntimeError as error:
            pytest.fail(f"{error}\n{_log_tail(log_path)}")
        assert readiness["status"] in {"ready", "degraded"}
        checks = readiness["checks"]
        for component in ("runtime_supervisor", "database", "llm_inference_worker", "process_worker",
                          "task_scheduler", "conversation_scheduler", "deep_scheduler"):
            assert checks[component]["critical"] and checks[component]["status"] == "ok", readiness
    finally:
        stopped = await _stop(server)
    log_tail = _log_tail(log_path)
    assert stopped and "Application shutdown complete." in log_tail, log_tail
