"""Replay the Task cost panel through both servers over one physical journal."""

from datetime import datetime, timezone
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import delete, select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, Title
from app.connection import Connection
from app.conversation import ConversationRound, ConversationTaskLink
from app.llm.models import LLMCall
from app.messenger import Room
from app.services import ServiceModel
from app.task.models import Task, TaskAttempt, TaskStatus
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.params import Param, Params, runtime_settings
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password


_PRIVATE = "Synthetic stored prompt and trace - do not render as a cost entry"


def _projection(body: dict) -> dict:
    # The existing SQL provides no order for a physical call's breakdown.
    # Compare every entry by identity as well as exact totals and coverage.
    for section in (body["summary"], *body["by_purpose"].values()):
        section["entries"].sort(key=lambda entry: entry["call_id"])
    return body


@pytest.mark.asyncio
async def test_native_task_costs_keep_recorded_evidence_and_live_descendant_scope(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(runtime_settings, "DEFAULT_LANGUAGE", "fr")
    email = "synthetic-native-cost-reader@example.com"
    password = "Synthetic recorded-cost password 81"
    stamp = datetime(2026, 6, 12, 12, 14, tzinfo=timezone.utc)
    preparation = "conversation.task_objective"
    async with committed_database.begin() as writer:
        grants = {item.code: item for item in await writer.scalars(select(Privilege).where(
            Privilege.code.in_(["TASK_ACCESS", "AGENT_MANAGE_ALL"]),
        ))}
        user = User(email=email, hashed_password=encrypt_password(password), is_active=True, language="fr")
        neighbor = User(email="synthetic-native-cost-neighbor@example.com", hashed_password="unused", is_active=True)
        local = Role(code="synthetic-cost-local", privileges=[grants["TASK_ACCESS"]])
        global_role = Role(code="synthetic-cost-global", privileges=list(grants.values()))
        title = Title(label="Synthetic costs", gender="F")
        writer.add_all([user, neighbor, local, global_role, title])
        await writer.flush()
        global_assignment = Assignment(user_id=user.id, role_id=global_role.id)
        owner = Agent(user_id=user.id, title_id=title.id, code="synthetic-cost-owner", first_name="Synthetic", last_name="Owner")
        outside = Agent(user_id=neighbor.id, title_id=title.id, code="synthetic-cost-neighbor", first_name="Synthetic", last_name="Neighbor")
        writer.add_all([owner, outside, global_assignment, Assignment(user_id=user.id, role_id=local.id, is_default=True)])
        await writer.flush()
        root = Task(agent_id=owner.id, label="Synthetic cost root", status=TaskStatus.SUCCESS, cost=99_999)
        empty = Task(agent_id=owner.id, label="Synthetic empty cost root")
        writer.add_all([root, empty])
        await writer.flush()
        delegation = Task(agent_id=owner.id, label="Synthetic descent by both edges", parent_id=root.id,
                          source_task_id=root.id, cost=80_000)
        stranger = Task(agent_id=outside.id, label="Synthetic inaccessible link", source_task_id=root.id)
        archived = Task(agent_id=owner.id, label="Synthetic historical descendant", parent_id=root.id, deleted_at=stamp)
        uncovered = Task(agent_id=owner.id, label="Synthetic ambiguous preparation only", source_task_id=root.id)
        unassigned = Task(label="Synthetic unassigned historical descendant", source_task_id=root.id)
        writer.add_all([delegation, stranger, archived, uncovered, unassigned])
        await writer.flush()
        returned = Task(agent_id=owner.id, label="Synthetic reachable beyond denied branch", parent_id=stranger.id)
        writer.add(returned)
        # A historical cycle must not multiply calls or loop forever.
        root.source_task_id = delegation.id
        first = TaskAttempt(task_id=delegation.id, attempt_number=1, phase="EXEC", status="RETRY",
                            worker_id="synthetic-cost-before-retry", lease_token=uuid4(), retryable=True,
                            started_at=stamp, finished_at=stamp, cost=10_000)
        resumed = TaskAttempt(task_id=delegation.id, attempt_number=2, phase="EXEC", status="SUCCESS",
                              worker_id="synthetic-cost-after-retry", lease_token=uuid4(),
                              started_at=stamp, finished_at=stamp, cost=20_000)
        service = await writer.scalar(select(ServiceModel).where(ServiceModel.code == "chat"))
        assert service is not None
        connection = Connection(agent_id=owner.id, service_id=service.id, active=True)
        writer.add_all([first, resumed, connection])
        await writer.flush()
        room = Room(connection_id=connection.id, external_id="synthetic-task-cost-room", label="Synthetic room",
                    kind="direct", conversation_type="text")
        writer.add(room)
        await writer.flush()
        unique_round = ConversationRound(room_id=room.id, status="SUCCEEDED", finished_at=stamp)
        shared_round = ConversationRound(room_id=room.id, status="SUCCEEDED", finished_at=stamp)
        writer.add_all([unique_round, shared_round])
        await writer.flush()
        writer.add_all([
            ConversationTaskLink(task_id=delegation.id, round_id=unique_round.id, action_key="only"),
            ConversationTaskLink(task_id=uncovered.id, round_id=shared_round.id, action_key="visible"),
            ConversationTaskLink(task_id=stranger.id, round_id=shared_round.id, action_key="invisible-locally"),
        ])

        def call(**fields) -> LLMCall:
            row = LLMCall(**{"status": "completed", "prompt": _PRIVATE, "response_text": _PRIVATE, **fields})
            writer.add(row)
            return row

        def certified(source: str) -> dict:
            return {"_galaris_cost": {"version": "llm-cost/v1", "source": source}, "private_trace": _PRIVATE}

        kept = call(task_id=root.id, purpose="agent.dispatch", cost=0.125, inference_cost=0.125,
                    deleted_at=stamp, usage={**certified("provider"), "trace_retention": "expired"})
        fallback = call(task_id=delegation.id, task_attempt_id=first.id, purpose="agent.exec", cost=0.25,
                        inference_cost=0.25, status="error", usage=certified("pricing"))
        reused = call(task_id=delegation.id, task_attempt_id=resumed.id, purpose="agent.exec", cost=16.0,
                      is_subscription=True, inference_cost=2.5, usage=certified("provider"))
        pending = call(task_id=returned.id, purpose="agent.exec", cost=0, inference_cost=0, status="running")
        historical = call(task_id=archived.id, purpose=None, cost=0.5, inference_cost=0, cost_estimated=False)
        unique = call(conversation_round_id=unique_round.id, purpose=preparation, cost=0.0625,
                      inference_cost=0.0625, usage=certified("provider"))
        direct = call(conversation_round_id=unique_round.id, task_id=delegation.id, purpose=preparation,
                      cost=1.0, inference_cost=1.0, usage=certified("provider"))
        outsider = call(task_id=stranger.id, purpose="agent.exec", cost=8.0, inference_cost=8.0, usage=certified("provider"))
        unowned = call(task_id=unassigned.id, purpose="agent.exec", cost=4.0, inference_cost=4.0, usage=certified("provider"))
        shared = call(conversation_round_id=shared_round.id, purpose=preparation, cost=2048.0, inference_cost=2048.0)
        irrelevant = call(conversation_round_id=unique_round.id, purpose="conversation.title", cost=2048.0, inference_cost=2048.0)
        await writer.merge(Param(name=Params.DEFAULT_LANGUAGE, value="fr"))
        await writer.flush()
        ids = {key: str(row.id) for key, row in {
            "kept": kept, "fallback": fallback, "reused": reused, "pending": pending, "historical": historical,
            "unique": unique, "direct": direct, "outsider": outsider, "unowned": unowned, "shared": shared,
            "irrelevant": irrelevant,
        }.items()}
        root_id, outside_id, archived_id, empty_id = root.id, stranger.id, archived.id, empty.id
        manager_id, neighbor_id, agent_id = user.id, neighbor.id, owner.id
        global_role_id, global_assignment_id = global_role.id, global_assignment.id
        # Represent a resumed journal receipt, not a second physical provider
        # call for the same retained identity or a sum of TaskAttempt rollups.
        assert reused.task_attempt_id == resumed.id and fallback.task_attempt_id == first.id

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        login = await native.post("/api/auth/login-json", json={"email": email, "password": password})
        assert login.status_code == 200
        local_auth = {"Authorization": f"Bearer {login.json()['access_token']}"}
        switch = await legacy.post("/api/authorize/switch-role", headers=local_auth, json={"role_id": global_role_id})
        assert switch.status_code == 200
        global_auth = {"Authorization": f"Bearer {switch.json()['access_token']}"}

        async def compared(identity: UUID | str, expected: int, auth: dict[str, str] | None = None) -> dict:
            path = f"/api/tasks/{identity}/costs"
            rust = await native.get(path, headers=auth)
            python = await legacy.get(path, headers=auth)
            assert rust.status_code == python.status_code == expected
            assert _PRIVATE not in rust.text and "Set-Cookie" not in rust.headers
            if expected == 200:
                assert _projection(rust.json()) == _projection(python.json())
            elif expected == 422:
                for key in ("loc", "type"):
                    assert rust.json()["detail"][0][key] == python.json()["detail"][0][key]
            else:
                assert rust.json() == python.json()
                assert rust.headers.get("WWW-Authenticate") == python.headers.get("WWW-Authenticate")
            return rust.json()

        await compared("invalid-task", 401)
        await compared("invalid-task", 422, local_auth)
        missing = await compared(uuid4(), 404, local_auth)
        assert await compared(outside_id, 404, local_auth) == missing
        assert await compared(archived_id, 404, global_auth) == missing
        empty = await compared(empty_id, 200, local_auth)
        assert empty["tasks"] == empty["tasks_without_calls"] == 1
        assert empty["summary"]["quality"] == "unknown" and empty["summary"]["total_cost"] is None
        async with committed_database.begin() as writer:
            for value in (1e16, 1.0, 1.0):
                writer.add(LLMCall(task_id=empty_id, status="completed", purpose="agent.exec",
                                   cost=value, inference_cost=value, usage=certified("provider")))
        compensated = await compared(empty_id, 200, local_auth)
        assert compensated["summary"]["total_cost"] == 10_000_000_000_000_002.0

        report = await compared(root_id, 200, local_auth)
        assert (report["scope"], report["task_uri"]) == ("recorded_calls", f"galaris://task/{root_id}")
        assert (report["tasks"], report["tasks_without_calls"], report["restricted"]) == (5, 1, True)
        assert report["verified_success"] is report["cost_per_success"] is None
        summary = report["summary"]
        assert summary["recorded_cost"] == 1.9375 and summary["total_cost"] is None
        assert summary["quality"] == "partial" and summary["inference_cost"] is None
        assert (summary["calls"], summary["failed_calls"], summary["running_calls"]) == (7, 1, 1)
        assert (summary["exact_calls"], summary["estimated_calls"], summary["unknown_calls"], summary["subscription_calls"]) == (5, 1, 1, 1)
        entries = {item["call_id"]: item for item in summary["entries"]}
        assert set(entries) == {ids[key] for key in ("kept", "fallback", "reused", "pending", "historical", "unique", "direct")}
        assert (entries[ids["reused"]]["cost"], entries[ids["reused"]]["inference_cost"], entries[ids["reused"]]["source"]) == (0.0, 2.5, "subscription")
        assert entries[ids["historical"]]["inference_cost"] is None
        assert report["by_purpose"][preparation]["total_cost"] == 1.0625
        assert report["by_purpose"]["unknown"]["quality"] == "exact"
        broad = await compared(root_id, 200, global_auth)
        assert (broad["tasks"], broad["tasks_without_calls"], broad["restricted"]) == (7, 1, False)
        assert broad["summary"]["recorded_cost"] == 13.9375 and broad["summary"]["calls"] == 9

        # A late receipt revises evidence for the same physical call, not a
        # new ledger item. Neither the neighboring caller nor an archived
        # or withdrawn assignment can use the global scope from that JWT.
        async with committed_database.begin() as writer:
            completed = await writer.get(LLMCall, UUID(ids["pending"]))
            assert completed is not None
            completed.status = "completed"
            completed.cost, completed.inference_cost = 0.375, 0.375
            completed.usage = certified("provider")
            owner = await writer.get(Agent, agent_id)
            assert owner is not None and owner.user_id == manager_id
        current = await compared(root_id, 200, local_auth)
        assert current["summary"]["calls"] == 7 and current["summary"]["recorded_cost"] == 2.3125
        assert current["summary"]["total_cost"] == 2.3125 and current["summary"]["quality"] == "estimated"

        async with committed_database.begin() as writer:
            owner = await writer.get(Agent, agent_id)
            assert owner is not None
            owner.user_id = neighbor_id
            await writer.execute(delete(Assignment).where(Assignment.id == global_assignment_id))
        assert await compared(root_id, 404, local_auth) == missing
        await compared(root_id, 403, global_auth)
