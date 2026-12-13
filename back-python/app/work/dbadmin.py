"""Rename the persisted Work domain before Atlas compares the new model."""

from sqlalchemy import text
from sqlalchemy.ext.asyncio import AsyncSession

from core.dbadmin import DbAdminAction, DbAdminFatalError, DbAdminPhase, DbAdminRegistry, SchemaTransitionSet

_TABLES = {
    "tasks": "work",
    "task_amendments": "work_amendments",
    "task_attempts": "work_attempts",
    "task_file_link_repairs": "work_file_link_repairs",
    "conversation_task_links": "conversation_work_links",
    "lab_tasks": "lab_work_items",
    "lab_task_diagnoses": "lab_work_diagnoses",
    "service_task_mcp_receipts": "service_work_mcp_receipts",
}

# Destination table names. Keep this explicit so unrelated task columns are not touched.
_COLUMNS = {
    "agents": ("task_harness_id",),
    "calendar_triggers": ("task_id",),
    "code_conversation_links": ("task_id",),
    "code_display_requests": ("task_id",),
    "conversation_notification_resolutions": ("task_link_id",),
    "conversation_work_links": ("task_id", "notification_task_attempt_count"),
    "document_revisions": ("task_id",),
    "document_sources": ("task_id",),
    "failure_incidents": ("task_id", "task_attempt_id"),
    "goal_cycles": ("task_id", "task_cost", "task_finished_at"),
    "lab_agent_reviews": ("task_id",),
    "lab_commands": ("task_id",),
    "lab_evaluation_cases": ("source_task_id", "source_task_revision"),
    "lab_evaluation_runs": ("requester_task_id",),
    "lab_operations": ("task_id",),
    "lab_work_diagnoses": ("task_id", "task_revision"),
    "lab_work_items": ("task_id",),
    "llm_calls": ("task_id", "task_attempt_id"),
    "llm_document_analyses": ("task_id",),
    "memory_revisions": ("task_id",),
    "memory_sources": ("task_id",),
    "memory_usages": ("task_id",),
    "multimedia_generations": ("task_id",),
    "process_node_attempts": ("task_id",),
    "process_runs": ("task_id", "await_task_id"),
    "service_work_mcp_receipts": ("task_id",),
    "services": ("task_config",),
    "work": ("source_task_id",),
    "work_amendments": ("task_id",),
    "work_attempts": ("task_id",),
    "work_file_link_repairs": ("task_id",),
}

_JSON_STATE = {
    "work": ("data", "plan", "messages", "dispatch_result", "execution_result", "lifecycle_timing"),
    "work_attempts": ("data",),
    "service_work_mcp_receipts": ("receipt",),
    "conversation_rounds": ("inference_admission",),
    "conversation_round_attempts": ("inference_admission",),
    "process_node_attempts": ("receipt",),
    "process_node_runs": ("context",),
    "process_runs": ("context",),
}

_REFERENCES = {
    "document_sources": ("source_ref",),
    "memory_items": ("managed_source_ref",),
    "memory_sources": ("source_ref",),
    "memory_usages": ("source_ref",),
    "resource_index_sources": ("uri",),
    "runtime_run_grants": ("context_key",),
    "service_action_authorizations": ("context_key",),
}

_KINDS = {
    "document_sources": ("source_kind",),
    "dream_receipts": ("subject_kind",),
    "memory_items": ("managed_source_kind",),
    "memory_sources": ("source_kind",),
    "memory_usages": ("source_kind",),
    "resource_index_sources": ("source_kind",),
}


def _identifier(name: str) -> str:
    return '"' + name.replace('"', '""') + '"'


async def _columns(session: AsyncSession) -> set[tuple[str, str]]:
    result = await session.execute(text("""
        SELECT table_name, column_name FROM information_schema.columns WHERE table_schema = 'public'
    """))
    return {(str(row[0]), str(row[1])) for row in result}


async def _done(session: AsyncSession, _: SchemaTransitionSet) -> bool:
    columns = await _columns(session)
    if any(table in _TABLES or column in _COLUMNS.get(table, ()) for table, column in columns):
        return False
    return (await session.scalar(text("SELECT to_regtype('public.taskstatus') IS NULL"))) is True


async def _rename_status_type(session: AsyncSession) -> None:
    if not await session.scalar(text("SELECT to_regtype('public.taskstatus') IS NOT NULL")):
        return
    if await session.scalar(text("SELECT to_regtype('public.workstatus') IS NOT NULL")):
        matching = await session.scalar(text("""
            SELECT ARRAY(SELECT enumlabel FROM pg_enum
                         WHERE enumtypid = 'public.taskstatus'::regtype ORDER BY enumsortorder)
                 = ARRAY(SELECT enumlabel FROM pg_enum
                         WHERE enumtypid = 'public.workstatus'::regtype ORDER BY enumsortorder)
        """))
        if not matching:
            raise DbAdminFatalError("Existing taskstatus and workstatus have different enum labels")
        # A previous expansion can leave an unused destination type. Keep the
        # source type and its column/default dependencies; RESTRICT refuses a live target.
        await session.execute(text("DROP TYPE public.workstatus RESTRICT"))
    await session.execute(text("ALTER TYPE public.taskstatus RENAME TO workstatus"))


async def _rename_schema(session: AsyncSession) -> None:
    await session.execute(text("SET LOCAL lock_timeout = '5s'"))
    columns = await _columns(session)
    tables = {table for table, _ in columns}
    for old, new in _TABLES.items():
        if old in tables:
            await session.execute(text(
                f"ALTER TABLE public.{_identifier(old)} RENAME TO {_identifier(new)}"
            ))
    columns = await _columns(session)
    for table, names in _COLUMNS.items():
        for old in names:
            if (table, old) in columns:
                await session.execute(text(
                    f"ALTER TABLE public.{_identifier(table)} RENAME COLUMN "
                    f"{_identifier(old)} TO {_identifier(old.replace('task', 'work'))}"
                ))
    await _rename_status_type(session)


async def _rename_installed_codes(session: AsyncSession) -> None:
    columns = await _columns(session)
    # Keep identifiers used by roles, agent connections and connection-specific policies.
    commands = {
        ("privileges", "code"): """
            UPDATE public.privileges SET code = 'WORK' || substr(code, 5)
            WHERE starts_with(code, 'TASK_')
        """,
        ("privilege_lists", "translation_key"): """
            UPDATE public.privilege_lists
            SET translation_key = replace(translation_key, 'tasksExecution', 'workItemsExecution')
            WHERE strpos(translation_key, 'tasksExecution') > 0
        """,
        ("privilege_list_defaults", "code"): """
            UPDATE public.privilege_list_defaults SET code = 'workItemsExecution'
            WHERE code = 'tasksExecution'
        """,
        ("params", "name"): r"""
            UPDATE public.params
            SET name = regexp_replace(
                regexp_replace(name, '(^|[._-])tasks([._-]|$)', '\1work_items\2', 'g'),
                '(^|[._-])task([._-]|$)', '\1work\2', 'g')
            WHERE name ~ '(^|[._-])tasks?([._-]|$)'
        """,
        ("services", "code"): """
            UPDATE public.services SET code = 'work', label = 'Work'
            WHERE code = 'task' AND can_disable IS FALSE
        """,
        ("dream_receipts", "mechanism_key"): """
            UPDATE public.dream_receipts SET mechanism_key = CASE mechanism_key
                WHEN 'memory.extract_task' THEN 'memory.extract_work'
                WHEN 'memory.reflect_task_outcome' THEN 'memory.reflect_work_outcome'
                ELSE mechanism_key
            END
            WHERE mechanism_key IN ('memory.extract_task', 'memory.reflect_task_outcome')
        """,
    }
    for source, sql in commands.items():
        if source in columns:
            await session.execute(text(sql))
    for table in ("service_function_state", "connection_function_state"):
        if (table, "function_name") not in columns:
            continue
        scope = (
            "state.service_id" if table == "service_function_state" else
            "(SELECT service_id FROM public.connections WHERE id = state.connection_id)"
        )
        await session.execute(text(rf"""
            UPDATE public.{table} AS state
            SET function_name = CASE
                WHEN state.function_name = 'task_work_update' THEN 'work_progress_update'
                ELSE regexp_replace(state.function_name, '(^|_)task_', '\1work_')
            END
            WHERE {scope} IN (
                SELECT id FROM public.services WHERE code IN ('work', 'galaris', 'conversation')
            )
            AND state.function_name ~ '(^|_)task_'
        """))


async def _rename_persisted_references(session: AsyncSession) -> None:
    columns = await _columns(session)
    for table, names in _REFERENCES.items():
        for column in names:
            if (table, column) not in columns:
                continue
            name = _identifier(column)
            await session.execute(text(f"""
                UPDATE public.{_identifier(table)}
                SET {name} = CASE WHEN starts_with({name}, 'task:')
                    THEN 'work:' || substr({name}, length('task:') + 1)
                    ELSE 'galaris://work/' || substr({name}, length('galaris://task/') + 1)
                END
                WHERE starts_with({name}, 'galaris://task/') OR starts_with({name}, 'task:')
            """))
    for table, names in _KINDS.items():
        for column in names:
            if (table, column) not in columns:
                continue
            name = _identifier(column)
            await session.execute(text(f"""
                UPDATE public.{_identifier(table)}
                SET {name} = CASE WHEN {name} = 'task' THEN 'work' ELSE 'work_outcome' END
                WHERE {name} IN ('task', 'task_outcome')
            """))

    # These are application-owned snapshots, not arbitrary business JSON or BPMN.
    # Rebuild nested objects with an explicit collision check before recasting to JSONB.
    await session.execute(text("""
        CREATE FUNCTION pg_temp.galaris_rename_work_state(value jsonb) RETURNS jsonb
        LANGUAGE plpgsql AS $rename$
        DECLARE
            result jsonb;
            entry record;
            new_key text;
            raw text;
        BEGIN
            CASE jsonb_typeof(value)
                WHEN 'object' THEN
                    result := '{}'::jsonb;
                    FOR entry IN SELECT key, val FROM jsonb_each(value) AS e(key, val) LOOP
                        new_key := CASE
                            WHEN entry.key IN ('task_id', 'task_uri', 'task_attempt_id',
                                'source_task_id', 'source_task_uri', 'producer_task_id',
                                'parent_task_id', 'parent_task_uri', 'task_data',
                                'task_ids', 'task_startup_timings', 'task_requested',
                                'target_task_id', 'target_task_uri', 'task_revision')
                            THEN replace(entry.key, 'task', 'work')
                            ELSE entry.key
                        END;
                        IF result ? new_key THEN
                            RAISE EXCEPTION 'Conflicting persisted Work snapshot keys';
                        END IF;
                        result := result || jsonb_build_object(
                            new_key, pg_temp.galaris_rename_work_state(entry.val)
                        );
                    END LOOP;
                    RETURN result;
                WHEN 'array' THEN
                    RETURN COALESCE((
                        SELECT jsonb_agg(pg_temp.galaris_rename_work_state(item) ORDER BY ordinal)
                        FROM jsonb_array_elements(value) WITH ORDINALITY AS a(item, ordinal)
                    ), '[]'::jsonb);
                WHEN 'string' THEN
                    raw := value #>> '{}';
                    RETURN to_jsonb(replace(raw, 'galaris://task/', 'galaris://work/'));
                ELSE RETURN value;
            END CASE;
        END
        $rename$
    """))
    for table, names in _JSON_STATE.items():
        for column in names:
            if (table, column) not in columns:
                continue
            name = _identifier(column)
            await session.execute(text(f"""
                UPDATE public.{_identifier(table)}
                SET {name} = pg_temp.galaris_rename_work_state({name})
                WHERE CAST({name} AS text) ~ 'galaris://task/|"[a-z_]*task_[a-z_]+"[[:space:]]*:'
            """))
    await session.execute(text("DROP FUNCTION pg_temp.galaris_rename_work_state(jsonb)"))


async def _apply(session: AsyncSession, _: SchemaTransitionSet) -> None:
    await _rename_schema(session)
    await _rename_installed_codes(session)
    await _rename_persisted_references(session)


def register_dbadmin(registry: DbAdminRegistry) -> None:
    registry.register_action(DbAdminAction(
        key="app.work.rename_persisted_domain",
        phase=DbAdminPhase.BEFORE_EXPAND,
        checksum="rename-work-domain-v2",
        compatible_checksums=frozenset({"rename-work-domain-v1"}),
        predicate=lambda delta: bool(delta.removed_tables.intersection(_TABLES)),
        handler=_apply,
        postcondition=_done,
    ))
