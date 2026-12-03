"""Verify the native catalogue upgrade with committed, synthetic selections."""

import json
from datetime import datetime, timezone
from pathlib import Path

import pytest
from sqlalchemy import text

from app.agent import Agent, Title
from app.harnesses.dbadmin import register_dbadmin
from app.harnesses.models import AgentHarness, Harness
from app.harnesses.registry import all_providers, get_provider
from app.harnesses.service import embedded_driver_specs
from core.dbadmin import DbAdminRegistry
from core.dbadmin.actions import run_reconcilers
from core.user import UserModel


def test_native_catalogue_matches_current_builtin_and_retired_runtime_contracts():
    catalogue = json.loads((Path(__file__).parents[1] / "runtime_catalogue.json").read_text())
    assert catalogue["embedded_drivers"] == sorted(embedded_driver_specs())
    assert catalogue["providers"] == [
        {"code": provider.code, "driver_code": provider.driver_code, "capabilities": sorted(provider.capabilities())}
        for provider in sorted(all_providers(include_retired=True), key=lambda provider: provider.code)
    ]


@pytest.mark.asyncio
async def test_native_reconciler_migrates_legacy_selections_once_and_rolls_back_a_failed_cleanup(dbadmin_db):
    db = dbadmin_db
    registry = DbAdminRegistry()
    register_dbadmin(registry)

    owner = UserModel(email="native-harness-upgrade@example.test", hashed_password="synthetic-unused")
    title = Title(label="Synthetic Harness upgrade", gender="X")
    openai = Harness(name="Synthetic OpenAI catalogue row", provider_code="openai_messages",
                     driver_code="openai_messages", api_token_encrypted="synthetic-ciphertext",
                     enabled=True, settings={"custom": True}, revision=5)
    archived = Harness(name="Synthetic archived OpenAI row", provider_code="openai_messages",
                       driver_code="openai_messages", deleted_at=datetime.now(timezone.utc))
    bridge = Harness(name="Synthetic superseded bridge", provider_code="deepseek_harness",
                     driver_code="openai_messages", settings={"legacy": True})
    # This CHECK is absent on older catalogue schemas. Legacy references, both
    # foreign keys and the active assignment constraint, remain enabled.
    await db.execute(text("ALTER TABLE public.harnesses DROP CONSTRAINT ck_harnesses_openai_messages_only"))
    db.add_all([owner, title, openai, archived, bridge])
    await db.flush()

    def agent(name, driver, **fields):
        return Agent(user=owner, title=title, code=f"native-harness-{name}",
                     first_name="Synthetic", last_name=name, agent_driver=driver, **fields)

    selected = agent("selected", "hermes", task_harness_id=bridge.id)
    reusable = agent("reusable", "openai_messages")
    cleanup = agent("cleanup", "claude_embedded")
    unknown = agent("unknown", "obsolete")
    removed = agent("removed", "hermes", deleted_at=datetime.now(timezone.utc))
    legacy = {code: agent(code, code) for code in ("codex", "deepseek_harness", "hermes", "claude_agent")}
    db.add_all([selected, reusable, cleanup, unknown, removed, *legacy.values()])
    await db.flush()

    cleanup_data = {"selection_operation": "synthetic-cleanup", "target_internal": "false"}
    db.add_all([
        AgentHarness(agent_id=selected.id, harness_id=bridge.id, provider_code="openai_messages",
                     lifecycle_status="error", last_error="synthetic-preserved", revision=3,
                     runtime_model="synthetic-runtime", provider_metadata={"provider_note": "keep"}),
        AgentHarness(agent_id=reusable.id, harness_id=openai.id, provider_code="openai_messages",
                     lifecycle_status="ready"),
        AgentHarness(agent_id=cleanup.id, harness_id=openai.id, provider_code="openai_messages",
                     lifecycle_status="deprovisioning", revision=7, provider_metadata=cleanup_data),
        AgentHarness(agent_id=unknown.id, provider_code="obsolete", lifecycle_status="ready"),
        AgentHarness(agent_id=removed.id, provider_code="hermes", lifecycle_status="ready"),
    ])
    await db.commit()

    async def evidence():
        return (await db.execute(text("""
            SELECT a.code, a.agent_driver, a.task_harness_id, a.xmin::text AS agent_version,
                   r.id AS assignment_id, r.provider_code, r.harness_id, r.lifecycle_status, r.revision,
                   r.capabilities, r.provider_metadata, r.runtime_model, r.last_error, r.xmin::text AS assignment_version
            FROM public.agents AS a
            LEFT JOIN public.agent_harnesses AS r ON r.agent_id = a.id
            WHERE a.code LIKE 'native-harness-%' ORDER BY a.code
        """))).mappings().all()

    async def catalogues():
        return (await db.execute(text("""
            SELECT id, to_jsonb(h) AS row, xmin::text AS version FROM public.harnesses AS h
            WHERE h.name LIKE 'Synthetic %' ORDER BY id
        """))).mappings().all()

    initial = await evidence()
    catalogues_before = await catalogues()
    await db.execute(text("""
        CREATE FUNCTION public.reject_synthetic_harness_cleanup() RETURNS trigger LANGUAGE plpgsql
        AS $$ BEGIN RAISE EXCEPTION 'Synthetic Harness cleanup failure'; END; $$
    """))
    await db.execute(text("""
        CREATE TRIGGER reject_harness_cleanup BEFORE DELETE ON public.harnesses FOR EACH ROW
        WHEN (OLD.name = 'Synthetic superseded bridge') EXECUTE FUNCTION public.reject_synthetic_harness_cleanup()
    """))
    await db.commit()
    [issue] = await run_reconcilers(registry)
    assert issue.fatal and issue.object_name == "app.harnesses.catalogue_runtime_backfill"
    assert "Synthetic Harness cleanup failure" in issue.message
    assert await evidence() == initial and await catalogues() == catalogues_before

    await db.execute(text("DROP TRIGGER reject_harness_cleanup ON public.harnesses"))
    await db.execute(text("DROP FUNCTION public.reject_synthetic_harness_cleanup()"))
    await db.commit()
    assert not await run_reconcilers(registry)
    migrated = {row["code"]: row for row in await evidence()}
    preserved = await catalogues()
    assert preserved == [row for row in catalogues_before if row["id"] in {openai.id, archived.id}]
    selected_row = migrated[selected.code]
    assert (selected_row["agent_driver"], selected_row["provider_code"]) == ("openai_messages", "deepseek_harness")
    assert selected_row["task_harness_id"] is None and selected_row["harness_id"] is None
    assert selected_row["capabilities"] == sorted(get_provider("deepseek_harness").capabilities())
    assert (selected_row["lifecycle_status"], selected_row["revision"], selected_row["runtime_model"]) == (
        "error", 3, "synthetic-runtime",
    )
    assert selected_row["provider_metadata"] == {"provider_note": "keep"}
    assert selected_row["last_error"] == "synthetic-preserved"
    reusable_row = migrated[reusable.code]
    assert reusable_row["task_harness_id"] == reusable_row["harness_id"] == openai.id
    assert reusable_row["capabilities"] == ["execute", "streaming"]
    assert migrated[cleanup.code] == next(row for row in initial if row["code"] == cleanup.code)
    assert migrated[unknown.code]["agent_driver"] == "internal" and migrated[unknown.code]["assignment_id"] is None
    assert migrated[removed.code]["agent_driver"] == "hermes" and migrated[removed.code]["assignment_id"] is None
    for code, item in legacy.items():
        row = migrated[item.code]
        provider = get_provider(code)
        assert row["agent_driver"] == provider.driver_code and row["provider_code"] == code
        assert row["harness_id"] is None and row["task_harness_id"] is None and row["lifecycle_status"] == "ready"
        assert row["capabilities"] == sorted(provider.capabilities())

    # The current constraint can be applied without losing the reusable rows.
    await db.execute(text("""
        ALTER TABLE public.harnesses ADD CONSTRAINT ck_harnesses_openai_messages_only
        CHECK (provider_code = 'openai_messages')
    """))
    await db.commit()
    assert not await run_reconcilers(registry)
    assert {row["code"]: row for row in await evidence()} == migrated
    assert await catalogues() == preserved
