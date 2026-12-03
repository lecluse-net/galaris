"""Resolve budget attribution from persisted, server-owned inference provenance."""

from __future__ import annotations

from pathlib import Path
from typing import TYPE_CHECKING

from sqlalchemy import text

if TYPE_CHECKING:
    from sqlalchemy.ext.asyncio import AsyncSession

    from .models import LLMCall
    from .subscription_policy import LLMExecutionAuthority


# Both admission and DbAdmin run this projection. Read only identifiers and
# include archived rows. See docs/fr/dev/llm-attribution.md for the precedence.
_SOURCES = Path(__file__).with_name("call_attribution.sql").read_text(encoding="utf-8")

_LIVE_CALL = text("""
WITH selected_calls AS (
    SELECT CAST(NULL AS uuid) AS id, CAST(:task AS uuid) AS task_id,
           CAST(:round AS uuid) AS conversation_round_id, CAST(:process AS uuid) AS process_run_id,
           CAST(:deep AS uuid) AS deep_session_id, CAST(:media AS uuid) AS media_generation_id,
           CAST(:attempt AS uuid) AS inference_attempt_id, CAST(:requester AS integer) AS requester_user_id,
           CAST(:authenticated AS integer) AS authenticated_user, CAST(:correlation AS text) AS correlation_ref,
           CAST(:source_kind AS text) AS source_kind, CAST(:source_ref AS text) AS source_ref
)
""" + _SOURCES + "SELECT user_id FROM attributed")


async def resolve_call_user(
    session: AsyncSession, call: LLMCall, authenticated_user: int | None, authority: LLMExecutionAuthority | None,
) -> int | None:
    return await session.scalar(_LIVE_CALL, {
        "task": call.task_id, "round": call.conversation_round_id, "process": call.process_run_id,
        "deep": call.deep_session_id, "media": call.media_generation_id, "attempt": call.inference_attempt_id,
        "requester": call.requester_user_id, "authenticated": authenticated_user,
        "correlation": call.correlation_ref, "source_kind": authority.source_kind if authority else None,
        "source_ref": authority.source_id if authority else None,
    })
