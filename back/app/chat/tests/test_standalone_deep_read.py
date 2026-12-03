"""Reopen historical Deep activity by the same private-room authority."""

from datetime import datetime, timedelta, timezone
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import select

from app.agent.models import Agent
from app.chat.tests.test_native_facade import _scope
from app.connection import Connection
from app.conversation.models import DeepEvent, DeepRoomMode, DeepSession, DeepSubmission
from app.incident.models import FailureIncident, FailurePattern
from app.messenger.models import Message, MessengerUser, Room, RoomUser
from app.services.authorization_models import ActionAuthorization
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.user_service import encrypt_password
from tests.authorization_fixtures import grant_privileges


@pytest.mark.asyncio
async def test_deep_room_replays_its_durable_history_and_authorizes_each_cursor(committed_database, monkeypatch):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "Synthetic private Deep history 49"
    private_marker = "synthetic private checkpoint material"
    now = datetime.now(timezone.utc)
    async with committed_database.begin() as writer:
        agent, owner, outsider = await _scope(writer)
        for person in (owner, outsider):
            person.email = person.email.replace("@example.test", "@example.com")
            person.hashed_password = encrypt_password(password)
            person.language = "en"
            await grant_privileges(writer, person.id, "CHAT_ACCESS")
        connection = (await writer.scalars(select(Connection).where(Connection.agent_id == agent.id))).one()
        human = MessengerUser(service_id=connection.service_id, external_id=f"user:{owner.id}",
                              display_name="Synthetic historian", galaris_user_id=owner.id)
        peer = MessengerUser(service_id=connection.service_id, external_id=f"agent:{agent.id}",
                             display_name="Synthetic assistant", agent_id=agent.id, is_ai=True)
        primary = Room(connection_id=connection.id, external_id=uuid4().hex, label="Synthetic Deep history",
                       kind="direct", conversation_type="text")
        empty = Room(connection_id=connection.id, external_id=uuid4().hex, label="Synthetic ordinary room",
                     kind="direct", conversation_type="text")
        writer.add_all([human, peer, primary, empty])
        await writer.flush()
        writer.add_all([RoomUser(room_id=room.id, user_id=user.id, role=role) for room in (primary, empty)
                        for user, role in ((human, "owner"), (peer, "member"))])
        writer.add(DeepRoomMode(room_id=primary.id, enabled=True))
        archive = DeepSession(room_id=primary.id, agent_id=agent.id, requester_user_id=owner.id,
                              driver_code="hermes", target={"internal": private_marker}, closed_at=now)
        current = DeepSession(room_id=primary.id, agent_id=agent.id, requester_user_id=owner.id,
                              driver_code="claude_embedded", target={}, native_history=private_marker)
        writer.add_all([archive, current])
        inputs = [Message(connection_id=connection.id, service_id=connection.service_id, platform="internal",
                          remote_message_id=uuid4().hex, direction="inbound", messenger_room_id=primary.id,
                          user_id=human.external_id, text=f"Synthetic historic input {index}") for index in range(3)]
        writer.add_all(inputs)
        await writer.flush()

        old, recovered, waiting = [DeepSubmission(
            session_id=session.id, message_id=message.id, state=state, last_sequence=sequence,
            created_at=now + timedelta(seconds=index), encrypted_checkpoint=private_marker,
        ) for index, (session, message, state, sequence) in enumerate(zip(
            (archive, archive, current), inputs, ("failed", "failed", "waiting_approval"), (4, 0, 0), strict=True,
        ))]
        writer.add_all([old, recovered, waiting])
        await writer.flush()
        activity = {"type": "tool_result", "content": "Synthetic completed operation"}
        last_failure = {"code": "quota", "http_status": None}
        writer.add_all([DeepEvent(submission_id=old.id, sequence=sequence, kind=kind, payload=payload)
                        for sequence, kind, payload in ((1, "activity", activity), (3, "activity", activity),
                                                        (4, "failure", last_failure))])

        pattern = FailurePattern(fingerprint=uuid4().hex, kind="llm", category="provider_http",
                                 title="Synthetic historical failure", first_seen_at=now, last_seen_at=now)
        writer.add(pattern)
        await writer.flush()
        writer.add(FailureIncident(pattern_id=pattern.id, run_uuid=recovered.id, phase="agent_run", occurred_at=now,
                                  kind="llm", category="provider_http", severity="error", error_type="RuntimeError",
                                  idempotency_key=uuid4().hex,
                                  error_message=f"Harness HTTP request failed (502). {private_marker}"))

        exact_context = f"deep:{current.id}:submission:{waiting.id}"

        def approval(user_id: int, context: str, *, expires_at: datetime | None = None):
            return ActionAuthorization(operation_key=uuid4().hex, agent_id=agent.id, approver_user_id=user_id,
                                       source="runtime", capability_kind="tool", capability_name="synthetic_inspection",
                                       runtime="claude_embedded", context_key=context, fingerprint="0" * 64,
                                       configuration_fingerprint="1" * 64, policy_source="software", mode="ask",
                                       status="pending", policy_version=1, preview=private_marker,
                                       encrypted_arguments=private_marker, expires_at=expires_at)

        accepted = approval(owner.id, exact_context)
        writer.add_all([accepted, approval(outsider.id, exact_context), approval(owner.id, f"deep:{current.id}"),
                        approval(owner.id, exact_context, expires_at=now - timedelta(days=1))])
        await writer.flush()
        ids = [str(item.id) for item in (old, recovered, waiting)]
        primary_path, empty_path = (f"/api/chat/rooms/{room.id}/deep" for room in (primary, empty))
        expected_approval = str(accepted.id)
        emails = owner.email, outsider.email
        agent_id, outsider_id = agent.id, outsider.id

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(email):
            native.cookies.clear()
            result = await native.post("/api/auth/login-json", json={"email": email, "password": password})
            assert result.status_code == 200, result.text
            native.cookies.clear()
            return {"Authorization": f"Bearer {result.json()['access_token']}"}

        human, outsider = [await login(email) for email in emails]

        async def compare(path, headers=human, *, params=None, status=200):
            python = await legacy.get(path, headers=headers, params=params)
            rust = await native.get(path, headers=headers, params=params)
            assert python.status_code == rust.status_code == status, (python.text, rust.text)
            assert rust.json() == python.json(), (rust.text, python.text)
            assert "no-store" in rust.headers["cache-control"]
            assert private_marker not in rust.text
            return rust.json()

        assert await compare(empty_path) == {"enabled": False, "submissions": []}
        history = await compare(primary_path)
        assert history["enabled"] is True
        assert [item["id"] for item in history["submissions"]] == ids
        closed, fallback, active = history["submissions"]
        assert closed["has_activity"] is True and closed["failure"] == last_failure
        assert fallback["failure"] == {"code": "http", "http_status": 502}
        assert active["state"] == "running" and active["approvals"] == [expected_approval]

        page = f"{primary_path}/{ids[0]}/events"
        assert [item["sequence"] for item in await compare(page, params={"after": 1, "limit": 1})] == [3]
        assert await compare(page, params={"after": 3}) == [{"sequence": 4, "kind": "failure", "payload": last_failure}]
        assert await compare(page, params={"after": 4}) == []
        await compare(f"{empty_path}/{ids[0]}/events", status=404)
        await compare(primary_path, outsider, status=403)
        await compare(page, outsider, status=403)

        invalid = await native.get(page, headers=human, params={"after": private_marker, "limit": 501})
        assert invalid.status_code == 422 and private_marker not in invalid.text
        assert all(set(error) == {"loc", "msg", "type"} for error in invalid.json()["detail"])

        async with committed_database.begin() as writer:
            changed = await writer.get(Agent, agent_id)
            assert changed is not None
            changed.user_id = outsider_id
        await compare(primary_path, status=403)
        await compare(page, status=403)
