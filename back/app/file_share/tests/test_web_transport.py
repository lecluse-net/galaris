import pytest
import httpx

from app.file_share import web_transport
from app.file_share.resource_uri import ResourceUriError


class _ResolverLoop:
    def __init__(self, *addresses: str) -> None:
        self.addresses = addresses

    async def getaddrinfo(self, *_args: object, **_kwargs: object) -> list[tuple[object, ...]]:
        return [
            (None, None, None, None, (address, 443))
            for address in self.addresses
        ]


@pytest.mark.asyncio
@pytest.mark.parametrize(("path", "head_status", "pending_input"), [
    ("/report.txt", 200, False),
    ("/reports/latest/", 403, False),
    ("/reports/latest/", 200, True),
])
async def test_mcp_search_uses_current_public_get_snapshot(db, monkeypatch, path, head_status, pending_input):
    import json
    from types import SimpleNamespace

    from app.file_share.mcp import search_files
    from app.services import McpToolContext

    uri = f"https://files.example{path}"
    body = b"The synthetic Quartz inventory totals 47 units."
    get_status = 200
    requests = []

    async def resolve(value):
        assert value == uri
        return web_transport._ResolvedHttpsTarget(url=value, hostname="files.example",
            host_header="files.example", addresses=("1.1.1.1",))

    async def handle(request):
        requests.append(request.method)
        if request.method == "HEAD":
            # A public origin may reject HEAD or return metadata from a different representation.
            headers = {"content-length": str(len(body) + len(requests)), "content-type": "text/plain"}
            return httpx.Response(head_status, headers=headers)
        return httpx.Response(get_status, headers={"content-type": "text/plain"}, content=body)

    monkeypatch.setattr(web_transport, "_resolve_public_https", resolve)
    monkeypatch.setattr(web_transport, "_new_client", lambda: httpx.AsyncClient(transport=httpx.MockTransport(handle)))
    resources = {"conversation_turn": SimpleNamespace(
        round_id="synthetic-round",
        source_request="Find the inventory",
        messages=(),
        pending_interactions=({"kind": "process_input_preparation"},),
    )} if pending_input else {}
    ctx = McpToolContext(agent_id=1, runtime="internal", resources=resources)
    result = json.loads(await search_files(ctx, uri, "Quartz inventory"))
    assert result["mode"] == "text"
    assert result["hits"][0]["resource"]["uri"] == uri
    assert "47 units" in result["hits"][0]["passages"][0]["text"]

    body = body.replace(b"47", b"52")
    refreshed = json.loads(await search_files(ctx, uri, "Quartz inventory"))
    assert "52 units" in refreshed["hits"][0]["passages"][0]["text"]
    assert refreshed["index_coverage"]["source_sha256"] != result["index_coverage"]["source_sha256"]

    get_status = 403
    with pytest.raises(httpx.HTTPStatusError) as refused:
        await search_files(ctx, uri, "Quartz inventory")
    assert refused.value.response.status_code == 403
    assert requests == ["GET", "GET", "GET"]


@pytest.mark.asyncio
@pytest.mark.parametrize("status", [200, 206])
async def test_video_range_keeps_dns_pinning_and_reads_only_selected_bytes(monkeypatch, status):
    requested = []
    closed = []

    class Body(httpx.AsyncByteStream):
        async def __aiter__(self):
            prefix = b"tail" if status == 206 else b"head-tail"
            yield prefix + b"x" * (64 * 1024 - len(prefix))
            pytest.fail("The reader consumed bytes beyond the requested range")

        async def aclose(self):
            closed.append(True)

    async def handle(request):
        requested.append(request)
        headers = {"Content-Range": "bytes 5-8/9"} if status == 206 else {}
        return httpx.Response(status, headers=headers, stream=Body())

    async def resolve(value):
        return web_transport._ResolvedHttpsTarget(url=value, hostname="files.example",
            host_header="files.example", addresses=("1.1.1.1",))

    monkeypatch.setattr(web_transport, "_resolve_public_https", resolve)
    monkeypatch.setattr(web_transport, "_new_client", lambda: httpx.AsyncClient(transport=httpx.MockTransport(handle)))
    transport = web_transport.PublicHttpsFileTransport()
    assert b"".join([chunk async for chunk in transport.iter_range("https://files.example/Synthetic.mp4", offset=5, length=4)]) == b"tail"
    assert requested[0].url.host == "1.1.1.1"
    assert requested[0].headers["host"] == "files.example"
    assert requested[0].headers["range"] == "bytes=5-8"
    assert closed == [True]


@pytest.mark.asyncio
async def test_https_transport_rejects_private_dns_answers(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr(
        web_transport.asyncio,
        "get_running_loop",
        lambda: _ResolverLoop("127.0.0.1"),
    )

    with pytest.raises(ResourceUriError, match="non-public"):
        await web_transport._resolve_public_https("https://files.example/report.pdf")


@pytest.mark.asyncio
async def test_https_transport_accepts_public_dns_answers(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr(
        web_transport.asyncio,
        "get_running_loop",
        lambda: _ResolverLoop("1.1.1.1"),
    )

    target = await web_transport._resolve_public_https(
        "https://files.example/report.pdf"
    )

    assert target.url == "https://files.example/report.pdf"
    assert target.hostname == "files.example"
    assert target.addresses == ("1.1.1.1",)


@pytest.mark.asyncio
async def test_https_transport_rejects_a_mixed_public_and_private_dns_answer(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr(
        web_transport.asyncio,
        "get_running_loop",
        lambda: _ResolverLoop("1.1.1.1", "10.0.0.8"),
    )

    with pytest.raises(ResourceUriError, match="non-public"):
        await web_transport._resolve_public_https("https://files.example/report.pdf")


@pytest.mark.asyncio
async def test_https_transport_connects_to_the_validated_address_with_original_tls_name(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    requested: list[httpx.Request] = []

    async def handler(request: httpx.Request) -> httpx.Response:
        requested.append(request)
        return httpx.Response(200, content=b"safe", request=request)

    async def resolve(_value: str) -> web_transport._ResolvedHttpsTarget:
        return web_transport._ResolvedHttpsTarget(
            url="https://files.example:8443/report.pdf?download=1",
            hostname="files.example",
            host_header="files.example:8443",
            addresses=("1.1.1.1",),
        )

    monkeypatch.setattr(web_transport, "_resolve_public_https", resolve)
    monkeypatch.setattr(
        web_transport,
        "_new_client",
        lambda: httpx.AsyncClient(transport=httpx.MockTransport(handler)),
    )

    client, response, final_url = await web_transport.PublicHttpsFileTransport()._request(
        "GET",
        "https://files.example:8443/report.pdf?download=1",
        stream=True,
    )
    try:
        assert await response.aread() == b"safe"
    finally:
        await response.aclose()
        await client.aclose()

    assert final_url == "https://files.example:8443/report.pdf?download=1"
    assert len(requested) == 1
    assert str(requested[0].url) == "https://1.1.1.1:8443/report.pdf?download=1"
    assert requested[0].headers["host"] == "files.example:8443"
    assert requested[0].extensions["sni_hostname"] == "files.example"
