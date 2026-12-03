"""Dataset-owned deterministic data operations exposed through File Sharing."""

import json
from collections.abc import Mapping
from uuid import UUID

from pydantic import JsonValue
from sqlalchemy import select

from app.services import McpToolContext, mcp_tool
from core.database import get_db

from .access import accessible_clause
from .models import Dataset
from .query import DatasetQuery, query_dataset


async def _reuse_query(ctx: McpToolContext, arguments: Mapping[str, JsonValue], saved: JsonValue) -> bool:
    uri = arguments.get("uri")
    if not isinstance(uri, str) or not uri.startswith("data://") or not isinstance(saved, dict):
        return False
    try:
        identity = UUID(uri.removeprefix("data://"))
    except ValueError:
        return False
    revision = saved.get("revision")
    query = arguments.get("query")
    if type(revision) is not int or revision < 1 or saved.get("uri") != f"data://{identity}" or not isinstance(query, dict):
        return False
    expected = query.get("expected_revision")
    return (expected is None or expected == revision) and await get_db().scalar(select(Dataset.id).where(
        Dataset.id == identity, accessible_clause(ctx.agent_id),
    )) is not None


@mcp_tool("file_sharing", name="dataset_query", approval="enabled",
    approval_reason="Governed bounded read without a new sensitive effect",
    effect_policy="read", concurrency_policy="safe",
    task_read_reuse=_reuse_query,
    description=(
        "Query one accessible data:// UUID without downloading its complete JSON. "
        "Use RFC 6901 JSON pointers, empty for root; an array at query.path becomes rows. "
        "Filter with AND, project fields, sort, paginate and aggregate all matching rows. "
        "Use expected_revision from discovery to reject changed data. Numeric aggregates return "
        "decimal strings with missing/null counts; incompatible numeric types are errors. "
        "No expressions, SQL, inferred unit conversion or date parsing. ISO date strings can be "
        "ordered only when they share the same format and timezone. Read-only; does not grant access."
    ))
async def dataset_query(ctx: McpToolContext, uri: str, query: DatasetQuery) -> str:
    if not uri.startswith("data://") or "/" in uri.removeprefix("data://"):
        raise ValueError("Use the exact data://<uuid> returned by discovery")
    result = await query_dataset(UUID(uri.removeprefix("data://")), ctx.agent_id, query)
    return json.dumps(result, ensure_ascii=False, allow_nan=False)
