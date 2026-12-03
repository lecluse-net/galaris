"""Bind a mounted external read to its authorized connection and tool schema."""

from contextvars import ContextVar
from typing import Any

from .authorization import fingerprint, tool_authorization_configuration
from .schemas import Service


dispatch_connection: ContextVar[tuple[str, str] | None] = ContextVar("external_read_connection", default=None)


def connection_fingerprint(
    agent_id: int, connection_id: int, service_id: int, service: Service, params: dict[str, Any],
) -> str:
    return fingerprint(("mcp-read", agent_id, connection_id, service_id,
                        tool_authorization_configuration(service), params))


def tool_fingerprint(connection: str, name: str, schema: object) -> str:
    return fingerprint((connection, name, schema))
