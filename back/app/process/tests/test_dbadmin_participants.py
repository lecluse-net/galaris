"""Rebuild historical Process access from frozen graphs through the native coordinator."""

from datetime import datetime, timezone
from uuid import UUID

import pytest
from sqlalchemy import select, text

from app.agent import Agent, Title
from app.process.models import ProcessDefinition, ProcessRun
from app.process.run_participants import participant_agents
from app.services import ServiceModel
from core.dbadmin import DbAdminRegistry, DbAdminVerdict, orchestrator
from core.user import UserModel


@pytest.mark.asyncio
async def test_native_participant_recovery_uses_the_frozen_graph_and_rolls_back_all_pages(committed_database, monkeypatch):
    registry = DbAdminRegistry()
    registry.register_native_reconcilers("app.process.participants")
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda _: None)
    async with committed_database.begin() as db:
        owner = UserModel(email="legacy-process-participation@example.test", hashed_password="unused", is_active=True)
        title = Title(label="Synthetic", gender="X")
        service = ServiceModel(code="synthetic-process-participation", label="Synthetic Process")
        db.add_all([owner, title, service])
        await db.flush()
        agents = [
            Agent(user_id=owner.id, title_id=title.id, code=f"synthetic-process-participant-{index}",
                  first_name="Synthetic", last_name=str(index)) for index in range(5)
        ]
        db.add_all(agents)
        await db.flush()
        launcher, default, actor, nested, excluded = [agent.id for agent in agents]
        definition = ProcessDefinition(service_id=service.id, engine_process_id="synthetic-process",
                                       label="Synthetic Process", agent_id=launcher)
        db.add(definition)
        await db.flush()
        frozen = {"definition": {"graph": {
            "execution_agent_id": default,
            "actors": [
                {"id": "inherited", "kind": "agent", "agent_id": actor},
                {"id": "human", "kind": "human", "agent_id": excluded},
            ],
            "nodes": [
                {"kind": "task", "config": {"actor": "inherited"}},
                {"kind": "task", "config": {"actor": "human"}},
                {"kind": "task"},
                {"kind": "call", "body": {
                    "execution_agent_id": True,
                    "actors": [{"id": "inherited", "kind": "agent", "agent_id": nested}],
                    "nodes": [{"kind": "tool_call", "config": {"actor": "inherited"}}, {"kind": "rest"}],
                }},
            ],
        }}, "existing": {"kept": True}}
        ordered = [UUID(int=index) for index in range(1, 204)]
        for index, key in enumerate(ordered, 1):
            payload = {
                1: frozen,
                2: {"participant_agents": None},
                201: {"definition": {"graph": {"actors": None}}},
                202: {"participant_agents": [excluded]},
            }.get(index, {})
            db.add(ProcessRun(
                id=key, process_id=definition.id, launcher_agent_id=launcher,
                engine_code="other" if index == 203 else "galaris",
                correlation_id=f"synthetic-process-participation:{index}", callback_token="synthetic-unused",
                status="success", launch_snapshot=payload,
                deleted_at=datetime.now(timezone.utc) if index == 2 else None,
            ))

    interrupted = await orchestrator.synchronize_database(target_registry=registry)
    assert interrupted.verdict is DbAdminVerdict.FATAL
    assert any(issue.object_name == "app.process.run_participants" and "invalid frozen Process actors" in issue.message
               for issue in interrupted.issues)
    async with committed_database.begin() as db:
        assert (await db.get(ProcessRun, ordered[0])).launch_snapshot == frozen
        assert await db.scalar(text("""
            SELECT count(*) FROM public.process_runs
            WHERE correlation_id LIKE 'synthetic-process-participation:%'
              AND launch_snapshot->>'participant_agents' IS NOT NULL
        """)) == 1
        (await db.get(ProcessRun, ordered[200])).launch_snapshot = {"definition": {"graph": {"actors": []}}}

    resumed = await orchestrator.synchronize_database(target_registry=registry)
    assert resumed.verdict is DbAdminVerdict.CONVERGED, resumed.issues
    async with committed_database() as db:
        run = await db.get(ProcessRun, ordered[0])
        assert run.launch_snapshot == {**frozen, "participant_agents": sorted([launcher, default, actor, nested])}
        assert run.launch_snapshot["participant_agents"] == participant_agents(frozen, launcher)
        assert (await db.get(ProcessRun, ordered[1], execution_options={"include_historized": True})).launch_snapshot == {
            "participant_agents": [launcher],
        }
        assert (await db.get(ProcessRun, ordered[201])).launch_snapshot == {"participant_agents": [excluded]}
        assert (await db.get(ProcessRun, ordered[202])).launch_snapshot == {}
        last_change = run.updated_at

    replayed = await orchestrator.synchronize_database(target_registry=registry)
    assert replayed.verdict is DbAdminVerdict.CONVERGED
    async with committed_database() as db:
        assert await db.scalar(select(ProcessRun.updated_at).where(ProcessRun.id == ordered[0])) == last_change
