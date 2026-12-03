"""Cross-layer DbAdmin composition that must not live inside ``core``."""

import json
import re

from pydantic import JsonValue
from sqlalchemy import text
from sqlalchemy.ext.asyncio import AsyncSession

from core.dbadmin import (
    DbAdminAction,
    DbAdminPhase,
    DbAdminRegistry,
    SchemaTransitionSet,
)


def _retires_execution_preparation(transitions: SchemaTransitionSet) -> bool:
    return "tasks.briefing_result" in transitions.removed_columns


_RETIRED_KEYS = frozenset({
    "briefing", "briefing_result", "briefing_text", "briefing_used",
    "use_briefing", "briefing_efforts", "require_briefing",
})
_PREPARATION_BLOCK = re.compile(r"<execution_briefing>.*?</execution_briefing>\s*", re.DOTALL)


def _without_execution_preparation(value: JsonValue) -> JsonValue:
    """Remove retired machine fields and injected blocks, preserving authored content."""
    if isinstance(value, dict):
        return {
            key: _without_execution_preparation(item)
            for key, item in value.items() if key not in _RETIRED_KEYS
        }
    if isinstance(value, list):
        return [_without_execution_preparation(item) for item in value]
    if isinstance(value, str):
        if value == "BRIEFING":
            return "EXEC"
        return _PREPARATION_BLOCK.sub("", value)
    return value


async def _preparation_snapshots(session: AsyncSession) -> list[tuple[str, str]]:
    # Inspect only execution-owned snapshots; user documents/messages are not configuration.
    rows = await session.execute(text(r"""
        SELECT table_name, column_name FROM information_schema.columns
        WHERE table_schema = 'public' AND data_type = 'jsonb'
          AND column_name <> 'briefing_result'
          AND (table_name IN ('tasks', 'task_attempts', 'harnesses', 'agent_harnesses',
                              'harness_execution_configurations')
               OR left(table_name, 4) IN ('lab_', 'llm_'))
        ORDER BY table_name, column_name
    """))
    return [(str(table), str(column)) for table, column in rows]


async def _purge_execution_preparation(
    session: AsyncSession, _transitions: SchemaTransitionSet,
) -> None:
    """One transactional cutover, explicitly discarding the retired feature's archives."""
    statements = (
        "UPDATE tasks SET forced_route = 'EXEC' WHERE forced_route = 'BRIEFING'",
        "UPDATE task_attempts SET phase = 'DISPATCH' WHERE phase = 'BRIEFING'",
        "DELETE FROM lab_evaluation_datasets WHERE mechanism = 'briefing'",
        # Old structured requests must not be replayed under a different contract.
        """CREATE TEMP TABLE retired_execution_inferences ON COMMIT DROP AS
           SELECT id FROM llm_inferences
           WHERE request::text LIKE '%galaris.briefing/%'
              OR request::text LIKE '%galaris.dispatcher.active/v3%'
              OR request->'context'->>'purpose' = 'agent.briefing'
              OR request->>'purpose' = 'agent.briefing'""",
        """DELETE FROM llm_calls WHERE purpose = 'agent.briefing'
           OR system_prompt ILIKE '%you prepare a concise execution briefing%'
           OR inference_attempt_id IN (
               SELECT id FROM llm_inference_attempts WHERE inference_id IN
                   (SELECT id FROM retired_execution_inferences))""",
        """DELETE FROM llm_call_events WHERE inference_id IN
               (SELECT id FROM retired_execution_inferences)""",
        """DELETE FROM llm_inference_commands WHERE inference_id IN
               (SELECT id FROM retired_execution_inferences)""",
        """UPDATE llm_inference_commands SET replay_id = NULL WHERE replay_id IN
               (SELECT id FROM retired_execution_inferences)""",
        """DELETE FROM llm_inference_attempts WHERE inference_id IN
               (SELECT id FROM retired_execution_inferences)""",
        """UPDATE llm_inferences SET replay_of_id = NULL WHERE replay_of_id IN
               (SELECT id FROM retired_execution_inferences)""",
        "DELETE FROM llm_inferences WHERE id IN (SELECT id FROM retired_execution_inferences)",
        "DROP TABLE retired_execution_inferences",
        """UPDATE llm_calls SET prompt = regexp_replace(
               prompt, '<execution_briefing>.*?</execution_briefing>\\s*', '', 'gs')
           WHERE prompt LIKE '%<execution_briefing>%'""",
    )
    for statement in statements:
        await session.execute(text(statement))
    for table, column in await _preparation_snapshots(session):
        # Identifiers come from PostgreSQL, quoted independently of their values.
        table_sql = '"' + table.replace('"', '""') + '"'
        column_sql = '"' + column.replace('"', '""') + '"'
        # SQL identifiers are double-quote escaped; predicates are fixed and row values are bound.
        # nosemgrep: python.sqlalchemy.security.audit.avoid-sqlalchemy-text.avoid-sqlalchemy-text
        rows = await session.stream(text(
            f"SELECT id, {column_sql} FROM {table_sql} "
            f"WHERE {column_sql}::text ILIKE '%briefing%'"
        ))
        async for row in rows:
            cleaned = _without_execution_preparation(row[1])
            if cleaned != row[1]:
                # SQL identifiers are double-quote escaped; predicates are fixed and row values are bound.
                # nosemgrep: python.sqlalchemy.security.audit.avoid-sqlalchemy-text.avoid-sqlalchemy-text
                await session.execute(text(
                    f"UPDATE {table_sql} SET {column_sql} = CAST(:value AS jsonb) WHERE id = :id"
                ), {"id": row[0], "value": json.dumps(cleaned)})


async def _execution_preparation_is_purged(
    session: AsyncSession, _transitions: SchemaTransitionSet,
) -> bool:
    remains = await session.scalar(text("""
        SELECT EXISTS(SELECT 1 FROM tasks WHERE forced_route = 'BRIEFING')
            OR EXISTS(SELECT 1 FROM task_attempts WHERE phase = 'BRIEFING')
            OR EXISTS(SELECT 1 FROM lab_evaluation_datasets WHERE mechanism = 'briefing')
            OR EXISTS(SELECT 1 FROM llm_calls WHERE purpose = 'agent.briefing'
                      OR system_prompt ILIKE '%you prepare a concise execution briefing%')
            OR EXISTS(SELECT 1 FROM llm_inferences
                      WHERE request::text LIKE '%galaris.briefing/%'
                         OR request::text LIKE '%galaris.dispatcher.active/v3%'
                         OR request->'context'->>'purpose' = 'agent.briefing'
                         OR request->>'purpose' = 'agent.briefing')
            OR EXISTS(SELECT 1 FROM llm_calls WHERE prompt LIKE '%<execution_briefing>%')
    """))
    if remains:
        return False
    for table, column in await _preparation_snapshots(session):
        table_sql = '"' + table.replace('"', '""') + '"'
        column_sql = '"' + column.replace('"', '""') + '"'
        # SQL identifiers are double-quote escaped; predicates are fixed and row values are bound.
        # nosemgrep: python.sqlalchemy.security.audit.avoid-sqlalchemy-text.avoid-sqlalchemy-text
        rows = await session.stream(text(
            f"SELECT {column_sql} FROM {table_sql} WHERE {column_sql}::text ILIKE '%briefing%'"
        ))
        async for row in rows:
            if _without_execution_preparation(row[0]) != row[0]:
                return False
    return True


def register_dbadmin(registry: DbAdminRegistry) -> None:
    """Register cross-layer operations that do not belong in core."""

    from file_storage_composition import register_dbadmin as register_file_storage

    register_file_storage(registry)
    registry.register_native_actions("app.memory.snapshots")

    retirement_key = "app.agent.retire_execution_preparation"
    retirement_group = "app.agent.execution_retirement"
    if retirement_key in registry.native_action_keys(retirement_group):
        registry.register_native_actions(retirement_group)
    else:
        registry.register_action(DbAdminAction(
            key=retirement_key,
            phase=DbAdminPhase.BEFORE_EXPAND,
            checksum="v1-purge-archives-and-normalize-routing",
            predicate=_retires_execution_preparation,
            handler=_purge_execution_preparation,
            postcondition=_execution_preparation_is_purged,
        ))
