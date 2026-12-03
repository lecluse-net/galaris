"""Calendar tool defaults are insert-only and keep their logical identity on replay."""

import pytest
from sqlalchemy import text

from app.calendar.dbadmin import register_dbadmin
from core.dbadmin import DbAdminRegistry
from core.dbadmin.actions import run_datasets
from core.params.dbadmin import register_dbadmin as register_params


@pytest.mark.asyncio
async def test_dbadmin_fills_missing_calendar_tool_defaults_without_rewriting_policies(dbadmin_db):
    db = dbadmin_db
    registry = DbAdminRegistry()
    registry.register_native_datasets("core.authorize")
    register_params(registry)
    registry.register_native_datasets("app.services.builtin")
    register_dbadmin(registry)

    await db.execute(text("""
        DELETE FROM public.service_function_state f USING public.services s
        WHERE f.service_id = s.id AND s.code = 'calendar'
          AND f.capability_kind = 'tool'
          AND f.function_name IN ('calendar_create_event', 'calendar_action_set')
    """))
    await db.execute(text("""
        UPDATE public.service_function_state f
        SET state = CASE f.function_name WHEN 'calendar_update_event' THEN 'ask' ELSE 'disabled' END,
            enabled = f.function_name = 'calendar_update_event'
        FROM public.services s
        WHERE f.service_id = s.id AND s.code = 'calendar' AND f.capability_kind = 'tool'
          AND f.function_name IN ('calendar_update_event', 'calendar_delete_event')
    """))
    await db.execute(text("""
        INSERT INTO public.service_function_state (service_id, capability_kind, function_name, state, enabled)
        SELECT id, 'prompt', 'calendar_create_event', 'disabled', false FROM public.services WHERE code = 'calendar'
    """))
    await db.commit()

    async def evidence():
        return {
            (row.capability_kind, row.function_name): (row.state, row.enabled, row.id, row.version)
            for row in (await db.execute(text("""
                SELECT f.id, f.capability_kind, f.function_name, f.state, f.enabled, f.xmin::text AS version
                FROM public.service_function_state f JOIN public.services s ON s.id = f.service_id
                WHERE s.code = 'calendar'
            """))).all()
        }

    before = await evidence()
    assert before[("tool", "calendar_update_event")][:2] == ("ask", True)
    assert before[("tool", "calendar_delete_event")][:2] == ("disabled", False)
    assert before[("prompt", "calendar_create_event")][:2] == ("disabled", False)
    assert not await run_datasets(registry)
    after = await evidence()
    assert {key: after[key] for key in before} == before
    assert {key: after[key][:2] for key in after.keys() - before.keys()} == {
        ("tool", "calendar_create_event"): ("enabled", True),
        ("tool", "calendar_action_set"): ("enabled", True),
    }

    sequence = text("SELECT last_value FROM public.service_function_state_id_seq")
    last_allocated_id = await db.scalar(sequence)
    assert not await run_datasets(registry)
    assert await evidence() == after
    assert await db.scalar(sequence) == last_allocated_id
