import asyncio
from pathlib import Path

import pytest

from core import settings
from core.dbadmin.tests.atlas_probe import run_atlas_probe
from core.dbadmin.contracts import DbAdminFatalError


@pytest.mark.asyncio
@pytest.mark.parametrize("cancel", [False, True])
async def test_real_atlas_closes_its_connection_on_timeout_and_cancellation(monkeypatch, cancel):
    monkeypatch.setattr(settings, "DBADMIN_COMMAND_TIMEOUT_SECONDS", 30.0 if cancel else 1.0)
    connected = asyncio.Event()
    disconnected = asyncio.Event()
    active_writers = set()
    native_process = None
    spawn = asyncio.create_subprocess_exec

    async def observe_native_process(program, command, **options):
        nonlocal native_process
        process = await spawn(program, command, **options)
        if command == "dbadmin-atlas":
            native_process = process
        return process

    monkeypatch.setattr(asyncio, "create_subprocess_exec", observe_native_process)

    async def stalled_postgresql(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        active_writers.add(writer)
        try:
            connected.set()
            await reader.read()
        finally:
            active_writers.discard(writer)
            writer.close()
            await writer.wait_closed()
            disconnected.set()

    async with await asyncio.start_server(stalled_postgresql, "127.0.0.1", 0) as listener:
        port = listener.sockets[0].getsockname()[1]
        url = f"postgresql://synthetic:unused@127.0.0.1:{port}/probe?sslmode=disable&connect_timeout=10"
        task = asyncio.create_task(run_atlas_probe(url, url))
        try:
            await asyncio.wait_for(connected.wait(), timeout=3)
            assert native_process is not None
            parent = native_process.pid
            children = Path(f"/proc/{parent}/task/{parent}/children")
            atlas_pid, = children.read_text().split()
            if cancel:
                task.cancel()
                with pytest.raises(asyncio.CancelledError):
                    await task
            else:
                with pytest.raises(DbAdminFatalError, match="Atlas plan timed out"):
                    await task
            await asyncio.wait_for(disconnected.wait(), timeout=3)
            assert native_process.returncode is not None
            assert not Path(f"/proc/{atlas_pid}").exists()
        finally:
            task.cancel()
            await asyncio.gather(task, return_exceptions=True)
            for writer in tuple(active_writers):
                writer.close()
