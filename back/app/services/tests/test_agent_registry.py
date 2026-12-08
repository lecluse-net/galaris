import asyncio
from types import SimpleNamespace
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest
from fastmcp import FastMCP


def _server(*names):
    server = FastMCP("catalog-contract")
    for name in names:
        server.tool(name=name)(lambda: "ok")
    return server


def test_agent_context_routes_youtube_urls_through_audio_transcribe() -> None:
    from app.services import agent_registry

    instructions = agent_registry._TOOL_CONTEXT_TEMPLATE  # pyright: ignore[reportPrivateUsage]

    assert "public YouTube video URL" in instructions
    assert "audio_transcribe(file='<exact HTTPS YouTube URL>')" in instructions
    assert "do not fall back to console downloaders" in instructions


def test_agent_context_exposes_only_one_local_filesystem() -> None:
    from app.services import agent_registry

    instructions = agent_registry._TOOL_CONTEXT_TEMPLATE  # pyright: ignore[reportPrivateUsage]

    assert "there is no local file fallback" in instructions
    assert "## File tools" in instructions
    assert "workspace://" not in instructions
    assert "## Workspace tools" not in instructions


@pytest.mark.asyncio
async def test_internal_mcp_toolset_uses_internal_runtime(monkeypatch: pytest.MonkeyPatch) -> None:
    from app.harness import mcp_toolset

    calls: list[tuple[int, str, object]] = []

    async def fake_build_agent_mcp(
        agent_id: int,
        *,
        runtime: str = "hermes",
        work_id: object = None,
        resources: dict[str, object] | None = None,
    ) -> object:
        assert resources is None
        calls.append((agent_id, runtime, work_id))
        return _server("work_get")

    monkeypatch.setattr("app.services.mcp_loader.build_agent_mcp", fake_build_agent_mcp)

    work_id = uuid4()
    toolset = await mcp_toolset.build_agent_mcp_toolset(12, work_id=work_id)

    assert calls == [(12, "internal", work_id)]
    assert toolset.id == "agent-mcp-12"
    assert toolset.max_retries == 3
    assert toolset.cache_tools is False
    async with toolset:
        assert set(await toolset.get_tools(None)) == {"work_get"}


@pytest.mark.asyncio
async def test_internal_mcp_toolset_defers_tools_outside_preselected_scope(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from pydantic_ai import RunContext
    from pydantic_ai.models.test import TestModel
    from pydantic_ai.usage import RunUsage

    from app.harness import mcp_toolset
    from app.services import metrics
    from core import settings

    monkeypatch.setattr(settings, "AGENT_MCP_MOUNT_CONCURRENCY", 1)
    mcp = _server("search_web", "nc_delete")
    discovering, resume = asyncio.Event(), asyncio.Event()
    list_tools = mcp.list_tools

    async def slow_discovery(**kwargs):
        discovering.set()
        await resume.wait()
        return await list_tools(**kwargs)

    monkeypatch.setattr(mcp, "list_tools", slow_discovery)
    monkeypatch.setattr(
        "app.services.mcp_loader.build_agent_mcp",
        AsyncMock(return_value=mcp),
    )
    observed: list[tuple[bool, int]] = []
    monkeypatch.setattr(
        metrics,
        "observe_catalog_snapshot",
        lambda *, matches, missing_eager_tools: observed.append(
            (matches, missing_eager_tools)
        ),
    )

    async with asyncio.timeout(5), asyncio.TaskGroup() as group:
        planned = group.create_task(mcp_toolset.build_agent_mcp_toolset(
            12, eager_tool_names={"search_web", "tool_removed_after_planning"},
            expected_catalog_version="outdated-version",
        ))
        await discovering.wait()
        # A slow external listing for the planned work must leave the sole
        # local mount slot available to another work item.
        other = await mcp_toolset.build_agent_mcp_toolset(13)
        assert other.id == "agent-mcp-13"
        resume.set()
    toolset = planned.result()

    async with toolset:
        definitions = await toolset.get_tools(RunContext(deps=None, model=TestModel(), usage=RunUsage()))
        assert definitions["nc_delete"].tool_def.defer_loading is True
        assert definitions["search_web"].tool_def.defer_loading is not True
    assert observed == [(False, 1)]


@pytest.mark.asyncio
async def test_resource_uri_tools_are_available_to_both_runtimes() -> None:
    from app.services import agent_registry

    internal_mcp = agent_registry.build_galaris_fastmcp(
        12,
        runtime="internal",
        enabled_service_codes={"file_sharing"},
    )
    internal_names = {tool.name for tool in await internal_mcp.list_tools()}

    hermes_mcp = agent_registry.build_galaris_fastmcp(
        12,
        runtime="hermes",
        enabled_service_codes={"file_sharing"},
    )
    hermes_names = {tool.name for tool in await hermes_mcp.list_tools()}

    assert {
        "file_schemes",
        "file_list",
        "file_info",
        "file_search",
        "file_read",
        "file_create",
        "file_write",
        "file_append",
        "file_edit",
        "file_copy",
        "file_move",
        "file_rename",
        "file_delete",
    } <= internal_names
    assert {
        "file_schemes",
        "file_list",
        "file_info",
        "file_search",
        "file_read",
        "file_create",
        "file_write",
        "file_append",
        "file_edit",
        "file_copy",
        "file_move",
        "file_rename",
        "file_delete",
    } <= hermes_names


@pytest.mark.asyncio
async def test_tool_advertisement_contains_only_projected_native_functions(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from app.services import agent_registry, mcp_loader

    async def noop() -> None:
        return None

    definitions = (
        mcp_loader.McpToolDefinition(
            service_code="service",
            name="services_list",
            description="List tools.",
            required_capabilities=frozenset(),
            function=noop,
        ),
        mcp_loader.McpToolDefinition(
            service_code="process",
            name="process_start",
            description="Start process.",
            required_capabilities=frozenset(),
            function=noop,
        ),
    )
    projected = AsyncMock(return_value=definitions)
    monkeypatch.setattr(mcp_loader, "list_enabled_native_mcp_definitions", projected)

    work_id = uuid4()
    advertisement = await agent_registry.build_agent_tool_advertisement(
        12,
        runtime="internal",
        allowed_tool_names={"services_list", "process_start"},
        work_id=work_id,
    )

    assert advertisement.tool_names == frozenset({"services_list", "process_start"})
    assert "`service`: `services_list`" in advertisement.text
    assert "`process`: `process_start`" in advertisement.text
    assert "inactive_tool" not in advertisement.text
    projected.assert_awaited_once_with(
        12,
        runtime="internal",
        allowed_tool_names={"services_list", "process_start"},
        conversation_only=False,
        resources=None,
        work_id=work_id,
    )


@pytest.mark.asyncio
async def test_conversation_advertisement_lists_only_work_only_application_tools(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from app.services import agent_registry, mcp_loader
    from app.services.schemas import Service, FileShareConfig, McpConfig

    async def noop() -> None:
        return None

    definitions = (
        mcp_loader.McpToolDefinition(
            service_code="browser",
            name="search_web",
            description="Search the web.",
            required_capabilities=frozenset(),
            function=noop,
            conversation_policy="short",
        ),
        mcp_loader.McpToolDefinition(
            service_code="file_sharing", name="file_list", description="List provider folders.",
            required_capabilities=frozenset(), function=noop, conversation_policy="short",
        ),
    )
    monkeypatch.setattr(
        mcp_loader,
        "list_enabled_native_mcp_definitions",
        AsyncMock(return_value=definitions),
    )
    monkeypatch.setattr(
        "app.connection.facade.active_connection_refs",
        AsyncMock(
            return_value=[
                SimpleNamespace(service_id=1, active=True),
                SimpleNamespace(id=2, service_id=2, active=True),
                SimpleNamespace(id=3, service_id=3, active=True),
                SimpleNamespace(service_id=4, active=True),
                SimpleNamespace(service_id=5, active=True),
            ]
        ),
    )
    tools = {
        1: Service(
            code="gitlab",
            label="GitLab",
        ),
        2: Service(
            code="browser",
            label="Browser",
        ),
        3: Service(
            code="multimedia",
            label="Multimedia",
        ),
        4: Service(code="team-share", label="Synthetic file provider",
                file_share_config=FileShareConfig(service="samba", base_url="smb://files.example.test")),
        5: Service(code="mixed-share", label="Synthetic MCP and file provider",
                file_share_config=FileShareConfig(service="samba", base_url="smb://files.example.test"),
                mcp_config=McpConfig(type="http", url="https://tools.example.test/mcp")),
    }
    monkeypatch.setattr(
        "app.services.service.get_services_by_ids",
        AsyncMock(return_value=tools),
    )
    disabled = {tool.name for tool in mcp_loader.mcp_tools_by_service_code()["browser"] if tool.name != "search_web"}
    monkeypatch.setattr("app.connection.facade.get_disabled_function_names_many", AsyncMock(return_value={2: disabled}))

    advertisement = await agent_registry.build_agent_tool_advertisement(
        12,
        runtime="internal",
        conversation_only=True,
        include_work_only_tools=True,
    )

    assert advertisement.tool_names == frozenset({"search_web", "file_list"})
    assert "## Work capability context" in advertisement.text
    assert '{"code": "multimedia", "label": "Multimedia"}' in advertisement.text
    assert '{"code": "gitlab", "label": "GitLab"}' in advertisement.text
    assert '{"code": "browser", "label": "Browser"}' not in advertisement.text
    assert '"code": "team-share"' not in advertisement.text
    assert '"code": "mixed-share"' in advertisement.text
    assert "file_list(uri='<tool-code>://')" in advertisement.text
    # The projection supplies facts; the action policy owns admission decisions.
    assert advertisement.text.endswith(await agent_registry.build_work_capability_context(12))
    disabled.remove("browser_open")
    assert '{"code": "browser", "label": "Browser"}' in await agent_registry.build_work_capability_context(12)


@pytest.mark.asyncio
@pytest.mark.parametrize("work_services", [(), ({"code": "shape_lab", "label": "3D modelling"},)])
async def test_work_capability_context_is_shared_even_with_no_known_work_only_service(monkeypatch, work_services):
    from app.services import agent_registry, render_work_capability_context

    from app.services import mcp_loader
    from app.services.schemas import Service

    projection = AsyncMock(return_value=[(SimpleNamespace(id=1), Service(**item)) for item in work_services])
    monkeypatch.setattr(mcp_loader, "active_service_bindings", projection)
    context = await agent_registry.build_work_capability_context(12)
    projection.assert_awaited_once_with(12)
    assert context == render_work_capability_context(work_services)
    assert context
    for service in work_services:
        assert service["code"] in context


@pytest.mark.asyncio
async def test_tool_advertisement_exposes_one_local_filesystem_policy(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from app.services import agent_registry, mcp_loader

    async def noop() -> None:
        return None

    definitions = tuple(
        mcp_loader.McpToolDefinition(
            service_code=service_code,
            name=name,
            description=name,
            required_capabilities=frozenset(),
            function=noop,
        )
        for service_code, name in (
            ("file_sharing", "file_schemes"),
            ("console", "console_exec"),
        )
    )
    monkeypatch.setattr(
        mcp_loader,
        "list_enabled_native_mcp_definitions",
        AsyncMock(return_value=definitions),
    )

    advertisement = await agent_registry.build_agent_tool_advertisement(
        12,
        runtime="internal",
    )

    assert "Use `console://` as the only local filesystem" in advertisement.text
    assert "Runtime staging is server-managed" in advertisement.text
    assert "workspace://" not in advertisement.text


@pytest.mark.asyncio
async def test_conversation_toolset_uses_complete_checked_tool_projection(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from app.harness import mcp_toolset
    from app.services import agent_registry, mcp_loader

    server = mcp_loader.MountedAgentMcp("synthetic agent")
    server.native_server = _server("work_run")
    server.mount(server.native_server)
    server.mount(_server("external_lookup"), namespace="synthetic")
    built = AsyncMock(return_value=server)

    monkeypatch.setattr("app.services.mcp_loader.build_agent_mcp", built)
    monkeypatch.setattr(agent_registry, "build_work_capability_context", AsyncMock(return_value=""))
    projected_again = AsyncMock(side_effect=AssertionError("A mounted catalog must not re-read the native projection"))
    monkeypatch.setattr(mcp_loader, "list_enabled_native_mcp_definitions", projected_again)
    resources = {"conversation_turn": object()}

    toolset, advertisement = await mcp_toolset.build_conversation_toolset(12, resources=resources)

    built.assert_awaited_once_with(
        12,
        runtime="internal",
        work_id=None,
        resources=resources,
        conversation_only=True,
        allowed_tool_names=None,
        include_work_context=True,
    )
    projected_again.assert_not_awaited()
    assert advertisement.tool_names == {"work_run"}
    async with toolset:
        assert set(await toolset.get_tools(None)) == {"work_run", "synthetic_external_lookup"}


@pytest.mark.asyncio
async def test_native_compatibility_toolsets_keep_short_mcp_names(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from app.harness import mcp_toolset
    complete_server = _server("work_get", "work_create")
    agent_server = _server("work_get")
    monkeypatch.setattr(
        mcp_toolset,
        "build_galaris_fastmcp",
        lambda *_args, **_kwargs: complete_server,
    )
    monkeypatch.setattr(
        mcp_toolset,
        "build_agent_galaris_fastmcp",
        AsyncMock(return_value=agent_server),
    )

    complete = mcp_toolset.build_galaris_toolset(12)
    agent = await mcp_toolset.build_agent_galaris_toolset(12)

    async with complete, agent:
        assert set(await complete.get_tools(None)) == {"work_get", "work_create"}
        assert set(await agent.get_tools(None)) == {"work_get"}


@pytest.mark.asyncio
@pytest.mark.parametrize("runtime", ["internal", "hermes"])
@pytest.mark.parametrize(
    ("names", "expects_documents", "expects_sharing"),
    [
        (("file_create", "file_search", "document_sharing", "document_share"), True, True),
        (("file_create", "memory_remember"), True, False),
        (("file_create", "document_share"), True, False),
        (("file_create", "file_search"), True, False),
        (("document_sharing", "document_share"), False, False),
        (("document_chart", "file_create", "file_edit"), True, False),
        (("file_create", "file_read", "file_write", "file_edit"), True, False),
        (("file_read", "file_edit"), False, False),
        (("file_read",), False, False),
        ((), False, False),
    ],
)
async def test_tool_advertisement_encourages_shared_documents_when_available(
    monkeypatch: pytest.MonkeyPatch,
    runtime: str,
    names: tuple[str, ...],
    expects_documents: bool,
    expects_sharing: bool,
) -> None:
    from app.services import agent_registry, mcp_loader

    async def noop() -> None:
        return None

    definitions = tuple(
        mcp_loader.McpToolDefinition(
            service_code="file_sharing" if name.startswith("file_") else "memory",
            name=name,
            description=name,
            required_capabilities=frozenset(),
            function=noop,
        )
        for name in names
    )
    monkeypatch.setattr(
        mcp_loader,
        "list_enabled_native_mcp_definitions",
        AsyncMock(return_value=definitions),
    )

    advertisement = await agent_registry.build_agent_tool_advertisement(
        12,
        runtime=runtime,
    )

    assert advertisement.tool_names == frozenset(names)
    assert ("file_create(path='document://'" in advertisement.text) is expects_documents
    assert ("document_share(document_id=" in advertisement.text) is expects_sharing
    assert ("call document_chart with the type" in advertisement.text) is ("document_chart" in names)
    assert ("Choose a mind map for durable work" in advertisement.text) is ("file_create" in names)
    assert ("file_read and selector='/nodes'" in advertisement.text) is ("file_read" in names)
    assert ("file_edit, selector='/nodes'" in advertisement.text) is ({"file_read", "file_edit"} <= set(names))
    assert ("file_read and file_write with selector=" in advertisement.text) is ({"file_read", "file_write"} <= set(names))
    if expects_documents:
        assert "prefer document:// over standalone" in advertisement.text.casefold()
        assert "Markdown (.md) or HTML (.html)" in advertisement.text
        assert "editorial HTML fragment" in advertisement.text
    if expects_sharing:
        assert "expected_lock_version" in advertisement.text
        assert "does not grant access" in advertisement.text


@pytest.mark.asyncio
async def test_tool_advertisement_requires_memory_lookup_for_named_mail_recipient(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from app.services import agent_registry, mcp_loader

    async def noop() -> None:
        return None

    definitions = tuple(
        mcp_loader.McpToolDefinition(
            service_code="mail" if name == "mail_send" else "file_sharing",
            name=name,
            description=name,
            required_capabilities=frozenset(),
            function=noop,
        )
        for name in ("mail_send", "file_search", "file_read")
    )
    monkeypatch.setattr(
        mcp_loader,
        "list_enabled_native_mcp_definitions",
        AsyncMock(return_value=definitions),
    )

    advertisement = await agent_registry.build_agent_tool_advertisement(
        12,
        runtime="internal",
    )

    assert "file_search(uri='memory://'" in advertisement.text
    assert "Never invent or infer an address" in advertisement.text
    assert "If no unique contact matches" in advertisement.text
