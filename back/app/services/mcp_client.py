"""A Service's MCP transport and read-only inventory, independent of any model SDK."""

from __future__ import annotations

import base64
from dataclasses import dataclass, field
from typing import Any
from urllib.parse import parse_qs, urlencode, urlparse, urlunparse

import httpx2 as httpx
from fastmcp.client import Client
from fastmcp.client.transports import ClientTransport, StdioTransport
from fastmcp.client.transports.http import StreamableHttpTransport
from fastmcp.client.transports.sse import SSETransport
from loguru import logger
from mcp.types import Tool

from core.i18n import render_prompt, t
from .schemas import McpAuth, Service
from .secrets import MissingConnectionReference, resolve_connection_references, resolve_mapping_references


def _error(key: str, **values: Any) -> str:
    return render_prompt(t(f"services.errors.{key}"), **values)


def _resolve_token(auth: McpAuth, connection_params: dict[str, Any]) -> str | None:
    """Resolve a token with dynamic connection parameters taking priority."""
    if auth.param:
        value = connection_params.get(auth.param)
        if value:
            return str(value)

    if auth.token_static:
        return auth.token_static

    return None


def build_auth_headers(
    auth: McpAuth,
    connection_params: dict[str, Any],
) -> dict[str, str]:
    """Build authentication headers for the configured auth type."""
    headers: dict[str, str] = {}

    if auth.type == "none":
        return headers

    if auth.type == "oauth":
        raise ValueError(t("connection_api.oauth.authorization_required"))

    if auth.type == "basic":
        login = connection_params.get(auth.login_param, "")
        password = connection_params.get(auth.password_param, "")
        if not login or not password:
            raise ValueError(_error(
                "basic_auth_parameters_required",
                login_parameter=auth.login_param,
                password_parameter=auth.password_param,
            ))
        credentials = base64.b64encode(f"{login}:{password}".encode()).decode()
        headers["Authorization"] = f"Basic {credentials}"
        return headers

    token = _resolve_token(auth, connection_params)
    if not token:
        raise ValueError(_error(
            "auth_token_missing",
            auth_type=auth.type,
            parameter=auth.param,
            static_token_state=_error(
                "static_token_set" if auth.token_static else "static_token_absent"
            ),
        ))

    if auth.type == "bearer":
        headers["Authorization"] = f"Bearer {token}"
    elif auth.type == "header":
        headers[auth.header_name] = token

    return headers


def inject_url_parameter(url: str, auth: McpAuth, connection_params: dict[str, Any]) -> str:
    """Add the token to the query string when ``auth.url_param`` is set."""
    if not auth.url_param:
        return url

    token = _resolve_token(auth, connection_params)
    if not token:
        return url

    parsed = urlparse(url)
    existing = parse_qs(parsed.query, keep_blank_values=True)
    existing[auth.url_param] = [token]
    new_query = urlencode({k: v[0] for k, v in existing.items()})
    return urlunparse(parsed._replace(query=new_query))


@dataclass(frozen=True)
class McpConnectionOptions:
    url: str = field(repr=False)
    headers: dict[str, str] = field(repr=False)
    auth: httpx.Auth | None = field(repr=False)
    env: dict[str, str] = field(repr=False)


def prepare_mcp_connection(
    tool: Service, params: dict[str, Any], *, mcp_auth: httpx.Auth | None = None,
) -> McpConnectionOptions:
    mcp = tool.mcp
    if mcp is None:
        raise ValueError(_error("server_creation_failed"))
    from app.connection.facade import mcp_oauth_auth

    try:
        url = resolve_connection_references(mcp.url or "", params)
    except MissingConnectionReference as exc:
        raise ValueError(_error("connection_reference_missing", parameter=exc.parameter)) from exc
    oauth = (mcp_auth if mcp_auth is not None else mcp_oauth_auth(params, url)) if mcp.auth.type == "oauth" else None

    try:
        auth_headers = {} if oauth is not None else build_auth_headers(mcp.auth, params)
    except ValueError as e:
        raise ValueError(_error(
            "tool_configuration_error", code=tool.code, error=e
        )) from e

    try:
        headers = {
            **resolve_mapping_references({key: value for key, value in mcp.headers.items()
                                          if oauth is None or key.lower() != "authorization"}, params),
            **auth_headers,
        }
        env = resolve_mapping_references(mcp.env, params)
    except MissingConnectionReference as exc:
        raise ValueError(
            _error(
                "connection_reference_missing",
                parameter=exc.parameter,
            )
        ) from exc

    if headers:
        logger.info("Authentication headers for {}: {}", tool.code, list(headers.keys()))

    if oauth is None and mcp.auth.url_param and url:
        url = inject_url_parameter(url, mcp.auth, params)
    return McpConnectionOptions(url, headers, oauth, env)


class _BorrowedHttpTransport(httpx.AsyncBaseTransport):
    """Keep the caller's network policy and hooks without owning its open client."""

    def __init__(self, client: httpx.AsyncClient, auth: httpx.Auth | None) -> None:
        self.client = client
        self.auth = auth

    async def handle_async_request(self, request: httpx.Request) -> httpx.Response:
        if self.auth is not None:
            return await self.client.send(request, auth=self.auth, stream=True, follow_redirects=False)
        return await self.client.send(request, stream=True, follow_redirects=False)


def build_mcp_client(
    tool: Service, params: dict[str, Any], *,
    http_client: httpx.AsyncClient | None = None, mcp_auth: httpx.Auth | None = None,
) -> Client[ClientTransport]:
    """Build a catalogue client while honoring any caller-provided HTTP boundary."""
    options = prepare_mcp_connection(tool, params, mcp_auth=mcp_auth)
    mcp = tool.mcp
    assert mcp is not None
    if mcp.type == "stdio":
        if not mcp.command:
            raise ValueError(_error(
                "tool_configuration_error", code=tool.code, error=_error("stdio_command_missing"),
            ))
        return Client[ClientTransport](StdioTransport(command=mcp.command, args=mcp.args or [], env=options.env or None))

    def use_bound_client(
        headers: dict[str, str] | None = None, timeout: httpx.Timeout | None = None,
        auth: httpx.Auth | None = None, *, follow_redirects: bool = False,
    ) -> httpx.AsyncClient:
        del timeout, follow_redirects
        assert http_client is not None
        merged_headers = httpx.Headers(http_client.headers)
        merged_headers.update(headers or {})
        return httpx.AsyncClient(
            headers=merged_headers, cookies=http_client.cookies, timeout=http_client.timeout, trust_env=False,
            transport=_BorrowedHttpTransport(http_client, auth if auth is not None else options.auth),
            follow_redirects=False,
        )

    transport = SSETransport if mcp.type == "sse" else StreamableHttpTransport
    return Client[ClientTransport](transport(
        options.url, headers=options.headers, auth=options.auth,
        httpx_client_factory=use_bound_client if http_client is not None else None,
    ))


async def list_mcp_tools_bounded(client: Client[ClientTransport]) -> tuple[list[Tool], bool]:
    """Read tools/list pages from an open session within the administrative budget."""
    tools: list[Tool] = []
    cursor = None
    seen: set[str] = set()
    size = 0
    for _ in range(10):
        page = await client.list_tools_mcp(cursor=cursor)
        size, truncated = append_bounded_mcp_tools(tools, page.tools, size)
        if truncated:
            return tools, True
        if not page.next_cursor:
            return tools, False
        if page.next_cursor in seen:
            break
        seen.add(page.next_cursor)
        cursor = page.next_cursor
    return tools, True


def append_bounded_mcp_tools(tools: list[Tool], page: list[Tool], size: int = 0) -> tuple[int, bool]:
    """Apply the same public preview limit to SDK and native tool descriptors."""
    for tool in page:
        size += len(tool.model_dump_json().encode())
        if len(tools) >= 500 or size > 1024 * 1024:
            return size, True
        tools.append(tool)
    return size, False
