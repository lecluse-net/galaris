"""Verify streamed native I/O and lifetime through the HTTPX transport."""

import asyncio

import httpx2 as httpx
import pytest
from aiohttp import web

from core.native_http import NativeHttpTransport
from core.native_runtime import RuntimeFeature, runtime_binary


@pytest.mark.asyncio
async def test_native_http_delivers_a_partial_stream_and_closes_the_socket(monkeypatch, unused_tcp_port):
    endpoint = f"http://127.0.0.1:{unused_tcp_port}"
    binary = runtime_binary(RuntimeFeature.MCP_HTTP_TRANSPORT)
    assert binary is not None
    disconnected = asyncio.Event()
    methods = []
    children = []
    launch = asyncio.create_subprocess_exec

    async def track(*args, **kwargs):
        process = await launch(*args, **kwargs)
        if args[:2] == (str(binary), "http-transfer"):
            children.append(process)
        return process

    monkeypatch.setattr(asyncio, "create_subprocess_exec", track)

    async def redirect(request):
        methods.append(request.method)
        return web.Response(status=307, headers={"Location": "/stream"})

    async def stream(request):
        methods.append(request.method)
        response = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
        response.headers.add("X-Example", "first")
        response.headers.add("X-Example", "second")
        await response.prepare(request)
        await response.write(b"data: first\n\n")
        try:
            await asyncio.Future()
        finally:
            disconnected.set()
        return response

    app = web.Application()
    app.router.add_post("/redirect", redirect)
    app.router.add_get("/stream", stream)
    runner = web.AppRunner(app, handler_cancellation=True)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        transport = NativeHttpTransport(binary, httpx.URL(endpoint))
        async with asyncio.timeout(10), httpx.AsyncClient(transport=transport) as client:
            response = await client.post(f"{endpoint}/redirect", content=b"")
            assert response.status_code == 307 and response.headers["location"] == "/stream"
            async with client.stream("GET", f"{endpoint}/stream") as response:
                assert response.headers.get_list("x-example") == ["first", "second"]
                data = response.aiter_raw()
                assert await anext(data) == b"data: first\n\n"
                waiting = asyncio.create_task(anext(data))
                await asyncio.sleep(0)
                await transport.aclose()
                [failure] = await asyncio.gather(waiting, return_exceptions=True)
                assert isinstance(failure, httpx.ReadError)
            await disconnected.wait()
        assert methods == ["POST", "GET"]
        assert len(children) == 2 and all(process.returncode is not None for process in children)
    finally:
        await runner.cleanup()


@pytest.mark.asyncio
async def test_native_http_checks_origin_before_launching_the_transport(monkeypatch):
    async def forbidden(*_args, **_kwargs):
        pytest.fail("A request outside the admitted origin started a subprocess")

    monkeypatch.setattr(asyncio, "create_subprocess_exec", forbidden)
    binary = runtime_binary(RuntimeFeature.MCP_HTTP_TRANSPORT)
    assert binary is not None
    transport = NativeHttpTransport(binary, httpx.URL("https://source.example.test/mcp"))
    async with httpx.AsyncClient(transport=transport) as client:
        for target in ("https://other.example.test/mcp", "http://source.example.test/mcp",
                       "https://source.example.test:8443/mcp"):
            with pytest.raises(httpx.ConnectError, match="outside the configured connection"):
                await client.get(target, headers={"Authorization": "Bearer synthetic"})
