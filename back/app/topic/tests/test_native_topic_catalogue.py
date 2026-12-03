"""Exercise Chat's Topic picker and the full catalogue on the same archived ledger."""

from datetime import datetime, timedelta, timezone
from hashlib import sha256
from typing import Any
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import delete, select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent import Agent, AgentTeamModel, Title
from app.connection import Connection
from app.conversation import ConversationProcessLink, ConversationRound
from app.document.data.models import Dataset, LegacyDataset
from app.document.models import Document
from app.llm import LLMCall
from app.memory.models import MemoryItem, MemoryLink
from app.messenger import Room
from app.process import ProcessDefinition, ProcessRun
from app.services import ServiceModel
from app.task.models import Task, TaskStatus
from app.topic.models import Topic
from core.authorize import Assignment, Privilege, Role, RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.team import TeamModel, TeamUserModel
from core.user import UserModel, create_access_token
from core.util import month_bounds


_PATH = "/api/topics"
_BODY = "Synthetic document-content and internal catalogue metadata must stay private"
_HASH = sha256(_BODY.encode()).hexdigest()


@pytest.mark.asyncio
async def test_native_topic_catalogue_preserves_selected_role_month_and_linked_resources(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    zone, month = "America/Havana", "2020-11"
    monkeypatch.setenv("TZ", zone)
    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    _, start, end = month_bounds(month, timezone_name=zone)
    ran = start + timedelta(minutes=30)
    synthetic_date = datetime(2026, 1, 15, 11, 45, 37, 123456, tzinfo=timezone.utc)

    async with committed_database.begin() as writer:
        codes = ("TOPIC_ACCESS", "TOPIC_EDIT", "AGENT_MANAGE_ALL", "CHAT_ACCESS")
        grants = {p.code: p for p in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        scoped_role = Role(code="synthetic-topics-scoped", privileges=[grants["TOPIC_ACCESS"]])
        global_role = Role(code="synthetic-topics-global", privileges=[grants["TOPIC_EDIT"], grants["AGENT_MANAGE_ALL"]])
        chat_role = Role(code="synthetic-topics-chat-only", privileges=[grants["CHAT_ACCESS"]])
        owner = UserModel(email="topic-inventory-owner@example.com", hashed_password="unused", is_active=True, language="en")
        peer = UserModel(email="topic-inventory-peer@example.com", hashed_password="unused", is_active=True, language="en")
        empty = UserModel(email="topic-inventory-empty@example.com", hashed_password="unused", is_active=True, language="en")
        title = Title(label="Synthetic topic team", gender="X")
        local_team = TeamModel(name="Synthetic local team", order=2)
        remote_team = TeamModel(name="Synthetic remote team", order=1)
        retired_team = TeamModel(name="Synthetic retired team", deleted_at=synthetic_date)
        engine = ServiceModel(code="synthetic-topic-ledger", label="Synthetic ledger", connection_schema={})
        writer.add_all([scoped_role, global_role, chat_role, owner, peer, empty, local_team, remote_team,
                        title, retired_team, engine])
        await writer.flush()
        writer.add_all([Assignment(user_id=owner.id, role_id=role.id, is_default=(role is scoped_role))
                        for role in (scoped_role, global_role, chat_role)])
        writer.add(Assignment(user_id=empty.id, role_id=scoped_role.id, is_default=True))
        global_role_id, global_grant = global_role.id, grants["AGENT_MANAGE_ALL"].id

        own = Agent(user_id=owner.id, title_id=title.id, code="synthetic-topic-own",
                    first_name="  Hana", last_name="Atlas  ")
        other = Agent(user_id=peer.id, title_id=title.id, code="synthetic-topic-peer",
                      first_name="Nico", last_name="Remote")
        writer.add_all([own, other])
        await writer.flush()
        writer.add_all([AgentTeamModel(agent_id=own.id, team_id=local_team.id),
                        AgentTeamModel(agent_id=other.id, team_id=remote_team.id),
                        AgentTeamModel(agent_id=other.id, team_id=retired_team.id),
                        TeamUserModel(user_id=owner.id, team_id=remote_team.id)])
        primary = Topic(title="Synthetic winter inventory", keywords=["catalogue"], description="Public description",
                        created_at=synthetic_date, metadata_={"internal": _BODY})
        secondary = Topic(title="Secondary title", description="Synthetic WINTER summary", created_at=synthetic_date)
        keyword_only = Topic(title="Synthetic hidden-from-search", keywords=["winter"],
                             created_at=synthetic_date - timedelta(days=1))
        archived = Topic(title="Winter archived", deleted_at=synthetic_date)
        writer.add_all([primary, secondary, keyword_only, archived])
        await writer.flush()
        projection = MemoryItem(topic_id=primary.id, search_title=primary.title, memory_resource_id=str(uuid4()),
                                content_hash=_HASH, source_managed=True, memory_read_only=True,
                                managed_source_kind="topic", managed_source_ref=f"topic:{primary.id}")

        def contact(agent: Agent, title: str, values: dict[str, Any]) -> MemoryItem:
            return MemoryItem(owner_agent_id=agent.id, search_title=title, memory_resource_id=str(uuid4()),
                              content_hash=_HASH, source_managed=True, memory_read_only=True,
                              managed_source_kind="messenger_contact", managed_source_ref=str(uuid4()),
                              metadata_=values)

        local_contact = contact(own, "Synthetic contact local", {"display_name": "  Ada  ", "user_id": " local-id "})
        peer_contact = contact(other, "Synthetic contact peer", {"display_name": "", "user_id": " remote-id "})
        writer.add_all([projection, local_contact, peer_contact])
        await writer.flush()
        primary.memory_item_id = projection.id
        owned_task = Task(label="Synthetic owned task", status=TaskStatus.SUCCESS, topic_id=primary.id,
                          agent_id=own.id, requester_agent_id=other.id, contact_memory_item_id=local_contact.id)
        other_task = Task(label="Synthetic peer task", status=TaskStatus.SUCCESS, topic_id=secondary.id, agent_id=other.id)
        connection = Connection(service_id=engine.id, agent_id=other.id, active=False)
        process = ProcessDefinition(agent_id=other.id, service_id=engine.id,
                                    engine_process_id="synthetic-topic-process", label="Synthetic process")
        writer.add_all([owned_task, other_task, connection, process])
        await writer.flush()
        room = Room(connection_id=connection.id, external_id="synthetic-topic-room", label="Synthetic room",
                    kind="direct", conversation_type="text")
        writer.add(room)
        await writer.flush()
        round_ = ConversationRound(room_id=room.id, topic_id=primary.id, status="SUCCEEDED",
                                   contact_memory_item_id=peer_contact.id)
        run = ProcessRun(process_id=process.id, launcher_agent_id=other.id, engine_code="synthetic",
                         task_id=other_task.id, correlation_id="synthetic-topic-run", callback_token="synthetic")
        writer.add_all([round_, run])
        await writer.flush()
        writer.add(ConversationProcessLink(round_id=round_.id, process_run_id=run.id, action_key="assigned-round"))
        writer.add_all([
            LLMCall(task_id=owned_task.id, started_at=start, cost=99, inference_cost=1),
            LLMCall(task_id=owned_task.id, started_at=ran, cost=99, inference_cost=2, deleted_at=synthetic_date),
            LLMCall(task_id=owned_task.id, started_at=start - timedelta(seconds=1), inference_cost=4),
            LLMCall(task_id=owned_task.id, started_at=end, inference_cost=8),
            LLMCall(task_id=owned_task.id, process_run_id=run.id, conversation_round_id=round_.id,
                    agent_id=other.id, started_at=ran, inference_cost=16),
            LLMCall(conversation_round_id=round_.id, started_at=ran + timedelta(hours=1), inference_cost=32),
            LLMCall(process_run_id=run.id, conversation_round_id=round_.id, started_at=ran, inference_cost=64),
            LLMCall(process_run_id=run.id, started_at=datetime(2017, 2, 1, 10, tzinfo=timezone.utc), inference_cost=128),
        ])

        def document(label: str, *, agent: Agent, assigned: bool = True, code: str = "text") -> Document:
            return Document(title=label, owner_agent_id=agent.id, topic_id=primary.id if assigned else None,
                            document_format=code, filename=label + ".html", provider_code="native",
                            resource_id=str(uuid4()), content_hash=_HASH, content=f"<p>{_BODY}</p>")

        direct = document("A direct document", agent=own)
        overlap = document("Y direct and linked document", agent=own)
        linked = document("Z linked-only document", agent=own, assigned=False)
        private = document("P private peer document", agent=other)
        inactive = document("Inactive document format", agent=own, code="synthetic-unregistered")
        dataset = Dataset(title="Synthetic native data", topic_id=primary.id, owner_agent_id=own.id, content="[]")
        hidden_dataset = Dataset(title="Synthetic private data", topic_id=primary.id, owner_agent_id=other.id, content="[]")
        legacy_dataset = LegacyDataset(title="Synthetic obsolete dataset from transfer", topic_id=primary.id,
                                       owner_agent_id=own.id, content="[]")
        writer.add_all([direct, overlap, linked, private, inactive, dataset, hidden_dataset, legacy_dataset])
        await writer.flush()
        for doc, agent in ((overlap, own), (linked, own), (private, other)):
            node = MemoryItem(id=doc.id, owner_agent_id=agent.id, node_kind="document",
                              search_title=f"Stale title {doc.filename}", memory_resource_id=str(uuid4()),
                              content_hash=_HASH, metadata_={"memory_filename": "stale-filename.html"})
            writer.add(node)
            await writer.flush()
            writer.add(MemoryLink(source_item_id=projection.id, target_item_id=node.id, relation_type="topic_contains"))

        def headers(user: UserModel, role: Role) -> dict[str, str]:
            token = create_access_token({"sub": user.email, "user_id": user.id,
                                         "auth_version": user.auth_version, "role_id": role.id})
            return {"Authorization": f"Bearer {token}"}

        managed, global_, no_agents, denied = (
            headers(owner, scoped_role), headers(owner, global_role),
            headers(empty, scoped_role), headers(owner, chat_role),
        )

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app, raise_app_exceptions=False),
                          base_url="http://localhost") as legacy,
    ):
        requests: list[tuple[httpx.Response, httpx.Response, int]] = []

        async def same(auth: dict[str, str], status: int = 200, **parameters: str | int) -> Any:
            old = await legacy.get(_PATH, headers=auth, params=parameters)
            new = await native.get(_PATH, headers=auth, params=parameters)
            assert old.status_code == status, old.text
            requests.append((old, new, status))
            return old.json()

        picked = await same(managed, q=" \u00a0wInTeR\t", month=month, limit=1)
        assert picked["total"] == 2 and picked["month"] == month
        item = picked["items"][0]
        assert item["id"] == str(primary.id) and item["keywords"] == ["catalogue"]
        assert item["created_at"] == "2026-01-15T11:45:37.123456Z"
        assert item["inference_cost"] == 3 and item["llm_calls"] == 2
        assert item["agents"] == [{"id": own.id, "name": "Hana Atlas"}]
        assert item["teams"] == [{"id": local_team.id, "name": local_team.name}]
        assert item["users"] == [{"id": str(local_contact.id), "display_name": "Ada", "user_id": "local-id"}]
        assert item["documents"] == [
            {"id": str(doc.id), "title": doc.title, "filename": doc.filename} for doc in (overlap, linked, direct)
        ]
        assert item["datasets"] == [{"id": str(dataset.id), "title": dataset.title}]
        assert {"2020-10", "2020-12"} <= set(picked["available_months"])
        assert "2017-02" not in picked["available_months"]
        assert [row["id"] for row in (await same(managed, q="winter", skip="1.0", limit=1))["items"]] == [str(secondary.id)]
        assert (await same(managed, q="winter", skip=500, limit=500))["items"] == []

        all_ = await same(global_, month=month)
        by_id = {row["id"]: row for row in all_["items"]}
        assert by_id[str(primary.id)]["inference_cost"] == 51 and by_id[str(primary.id)]["llm_calls"] == 4
        assert by_id[str(secondary.id)]["inference_cost"] == 64
        assert by_id[str(primary.id)]["teams"] == [{"id": team.id, "name": team.name} for team in (remote_team, local_team)]
        assert by_id[str(primary.id)]["users"][-1] == {
            "id": str(peer_contact.id), "display_name": "remote-id", "user_id": "remote-id",
        }
        assert by_id[str(primary.id)]["documents"][0]["id"] == str(private.id)
        assert "2017-02" in all_["available_months"]
        no_usage = await same(no_agents, month="٢٠٢٠-11")
        assert no_usage["month"] == "٢٠٢٠-11"
        assert all(not row["agents"] and not row["users"] and not row["llm_calls"] for row in no_usage["items"])

        await same({}, 401)
        await same(denied, 403)
        await same(managed, 422, skip=-1, limit=501, q="word" * 126, month="2020-13")
        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(
                RolePrivilege.role_id == global_role_id, RolePrivilege.privilege_id == global_grant,
            ))
        reduced = await same(global_, month=month, q="winter", limit=1)
        assert reduced == picked
        # Establish the whole historical journey even when the baseline Rust
        # image does not mount this route yet.
        for expected, actual, status in requests:
            assert actual.status_code == status, (expected.text, actual.text)
            assert actual.json() == expected.json(), (expected.text, actual.text)
            assert _BODY not in actual.text
