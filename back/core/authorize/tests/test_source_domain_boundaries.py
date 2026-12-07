from tests.protocol_tools import protocol_tool
"""Cross-domain HTTP regressions with persisted, entirely synthetic data."""
from uuid import uuid4

import pytest
from sqlalchemy import select

from core.database import get_db_session
from core.authorize.tests.test_guard_policy_parameters import actor
from core.authorize.tests.test_domain_authorization import owned_agent
from app.process.bpmn import Workflow, Node, Flow
from app.process.native_definitions import create
from app.process.models import ProcessRun
from app.topic.models import Topic
from app.work.models import Work, WorkStatus
from app.connection.models import Connection
from app.services.models import Service
from bridge.mail.models import MailOutboundDelivery


@pytest.mark.asyncio
@pytest.mark.parametrize('privilege', ['CALENDAR_ACCESS', 'CALENDAR_EDIT', 'CONNECTION_EDIT'])
async def test_calendar_sync_interval_cannot_be_overridden_per_agenda(client, privilege):
    from app.calendar.models import CalendarFeed
    headers, user_id = await actor([privilege])
    own = await owned_agent(user_id)
    _, other_user = await actor([])
    other = await owned_agent(other_user)
    async with get_db_session() as db:
        tool = await protocol_tool(db, 'calendar')
        connections = [Connection(agent_id=identity, service_id=tool.id, active=True) for identity in (own, other)]
        db.add_all(connections)
        await db.flush()
        feeds = [CalendarFeed(connection_id=connection.id, label='Synthetic source', source_kind='caldav') for connection in connections]
        db.add_all(feeds)
        await db.flush()
        own_feed, foreign_feed = [feed.id for feed in feeds]
    response = await client.put(f'/api/calendars/{own_feed}', headers=headers, json={'sync_interval_hours': 3})
    if privilege != 'CALENDAR_EDIT':
        assert response.status_code == 403
        return
    # Cadence belongs to the connection; calendar editing cannot override it.
    assert response.status_code == 422
    persisted = await client.get('/api/calendars', headers=headers, params={'connection_id': connections[0].id})
    assert persisted.status_code == 200 and persisted.json()[0]['sync_interval_hours'] == 2
    for value in (0, -1, 1.5, '2', True, None):
        invalid = await client.put(f'/api/calendars/{own_feed}', headers=headers, json={'sync_interval_hours': value})
        assert invalid.status_code == 422, (value, invalid.text)
    assert (await client.put(f'/api/calendars/{foreign_feed}', headers=headers,
        json={'label': 'Synthetic unauthorized rename'})).status_code == 404


@pytest.mark.asyncio
async def test_memory_reader_does_not_gain_process_payloads(client):
    headers, user_id = await actor(["MEMORY_ACCESS"])
    agent_id = await owned_agent(user_id)
    graph = Workflow(nodes=[Node(id="begin", kind="start"), Node(id="end", kind="end")],
        flows=[Flow(id="one", source="begin", target="end")])
    async with get_db_session() as db:
        definition = await create(actor_agent_id=agent_id, title="Synthetic private process", graph=graph)
        run = ProcessRun(process_id=definition.id, launcher_agent_id=agent_id, engine_code="galaris",
            correlation_id=str(uuid4()), callback_token=uuid4().hex, status="success",
            data={"synthetic_private_process_value": "independent-domain"},
            launch_snapshot={"definition": {"graph": graph.model_dump(mode="json"), "revision": 1}})
        db.add(run)
        await db.flush()
        run_id = run.id
    response = await client.get(f"/api/processes/internal/runs/{run_id}", headers=headers)
    assert response.status_code == 403, (response.status_code, response.json().get("data"))


@pytest.mark.asyncio
@pytest.mark.parametrize("code", [
    "WORK_ACCESS", "WORK_EDIT", "CONVERSATION_ACCESS", "CONVERSATION_CONTROL",
    "VOICE_HISTORY_ACCESS", "VOICE_HISTORY_CONTROL", "CHAT_ACCESS",
    "DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN",
    "MEMORY_ACCESS", "MEMORY_EDIT", "MEMORY_ADMIN",
    "DATASET_READ", "DATASET_EDIT", "DATASET_ADMIN",
])
async def test_source_reader_can_resolve_only_topic_labels(client, code):
    headers, _ = await actor([code])
    async with get_db_session() as db:
        topic = Topic(title="Synthetic monitoring label")
        db.add(topic)
        await db.flush()
        topic_id = topic.id
    response = await client.get("/api/topics/refs", headers=headers, params={"ids": str(topic_id)})
    assert response.status_code == 200, response.text
    assert response.json() == [{"id": str(topic_id), "title": "Synthetic monitoring label"}]
    assert (await client.get(f"/api/topics/{topic_id}/content", headers=headers)).status_code == 403


@pytest.mark.asyncio
async def test_topic_access_does_not_imply_work_content_access(client):
    headers, user_id = await actor(["TOPIC_ACCESS"])
    agent_id = await owned_agent(user_id)
    async with get_db_session() as db:
        topic = Topic(title="Synthetic dossier boundary")
        db.add(topic)
        await db.flush()
        work = Work(label="Synthetic protected work", objective="<p>Synthetic private Work objective</p>",
            agent_id=agent_id, topic_id=topic.id, status=WorkStatus.SUCCESS,
            ai=False, paused=False, cost=0.0, effort="standard", auto_approve=False)
        db.add(work)
        await db.flush()
        topic_id, work_id = topic.id, work.id
    assert (await client.get(f"/api/work/{work_id}", headers=headers)).status_code == 403
    content = await client.get(f"/api/topics/{topic_id}/content", headers=headers)
    assert content.status_code == 200, content.text
    assert content.json()["work_items"] == [], content.json()["work_items"]


@pytest.mark.asyncio
async def test_mail_decision_does_not_use_connection_read_only(client):
    headers, user_id = await actor(["CONNECTION_ACCESS"])
    agent_id = await owned_agent(user_id)
    async with get_db_session() as db:
        tool = await protocol_tool(db, "mail")
        assert tool is not None
        connection = Connection(agent_id=agent_id, service_id=tool.id, active=True)
        db.add(connection)
        await db.flush()
        delivery = MailOutboundDelivery(connection_id=connection.id, agent_id=agent_id,
            approver_user_id=user_id, approval_required=True, status="pending_approval",
            idempotency_key=uuid4().hex, payload_fingerprint="0" * 64,
            rfc_message_id=f"<{uuid4()}@example.invalid>", ai_disclosure_version="synthetic",
            subject="Synthetic pending approval", body="Synthetic content", to_addresses=["test@example.invalid"])
        db.add(delivery)
        await db.flush()
        delivery_id = delivery.id
    response = await client.post(f"/api/mail/outbound/{delivery_id}/reject", headers=headers,
        json={"reason": "Synthetic audit rejection"})
    assert response.status_code == 403, (response.status_code, response.text)


@pytest.mark.asyncio
async def test_topic_content_requires_each_source_right_and_keeps_agent_scope(client):
    for source, own_visible in [(False, False), (True, True)]:
        headers, user_id = await actor(["TOPIC_ACCESS", *(["WORK_ACCESS"] if source else [])])
        own = await owned_agent(user_id)
        _, other_user = await actor([])
        foreign = await owned_agent(other_user)
        async with get_db_session() as db:
            topic = Topic(title="Synthetic mixed dossier")
            db.add(topic)
            await db.flush()
            work_items = [Work(label=f"Synthetic {label}", objective=f"<p>{label}</p>", agent_id=identity,
                topic_id=topic.id, status=WorkStatus.SUCCESS, ai=False, cost=0, effort="standard", auto_approve=False)
                for label, identity in [("visible-source", own), ("foreign-source", foreign)]]
            db.add_all(work_items)
            await db.flush()
            topic_id = topic.id
        response = await client.get(f"/api/topics/{topic_id}/content", headers=headers)
        assert response.status_code == 200
        content = response.json()
        assert len(content["work_items"]) == int(own_visible)
        assert content["summary"]["work_items"] == int(own_visible)
        assert "foreign-source" not in response.text


@pytest.mark.asyncio
async def test_goal_configuration_and_operational_status_are_independent(client):
    for code in ["GOAL_ACCESS", "GOAL_EDIT", "GOAL_CONFIG_ACCESS", "GOAL_CONFIG_EDIT"]:
        headers, _ = await actor([code])
        configuration = code.startswith("GOAL_CONFIG_")
        full = await client.get("/api/goals/settings", headers=headers)
        assert full.status_code == (200 if configuration else 403)
        runtime = await client.get("/api/goals/runtime-status", headers=headers)
        assert runtime.status_code == (403 if configuration else 200)
        if not configuration:
            assert "schedule" not in runtime.json()
        patched = await client.patch("/api/goals/settings", headers=headers, json={"globally_paused": True})
        assert patched.status_code == 403  # Readers or missing global management scope.
        bypass = await client.put("/api/params/goal.runtime.settings", headers=headers, json={"value": "{}"})
        assert bypass.status_code == 403
    headers, _ = await actor(["GOAL_CONFIG_EDIT", "AGENT_MANAGE_ALL"])
    assert (await client.patch("/api/goals/settings", headers=headers, json={"globally_paused": True})).status_code == 200


@pytest.mark.asyncio
async def test_calendar_roles_use_scoped_metadata_and_do_not_open_connector_configuration(client):
    for code in ["CALENDAR_ACCESS", "CALENDAR_EDIT", "CONNECTION_ACCESS"]:
        headers, user_id = await actor([code])
        own = await owned_agent(user_id)
        _, other_user = await actor([])
        other = await owned_agent(other_user)
        async with get_db_session() as db:
            tool = (await db.scalars(select(Service).where(Service.code == "calendar"))).one()
            connections = [Connection(agent_id=identity, service_id=tool.id, active=True) for identity in [own, other]]
            db.add_all(connections)
            await db.flush()
            own_id, other_id = [connection.id for connection in connections]
        response = await client.get("/api/calendars/connection-options", headers=headers)
        selection = [{"event_id": str(uuid4()), "recurrence_key": "synthetic-occurrence"}]
        summaries = await client.post('/api/calendars/execution-states', headers=headers,
            json={"connection_id": own_id, "occurrences": selection})
        if code == "CONNECTION_ACCESS":
            assert summaries.status_code == 403
            assert response.status_code == 403
            assert (await client.get("/api/calendars", params={"connection_id": own_id}, headers=headers)).status_code == 403
            assert (await client.get("/api/calendars/reminders", params={"connection_id": own_id}, headers=headers)).status_code == 403
            continue
        assert response.status_code == 200 and response.json()
        assert summaries.status_code == 200 and summaries.json() == [{**selection[0], "total": 0, "states": {}}]
        assert (await client.post('/api/calendars/execution-states', headers=headers,
            json={"connection_id": other_id, "occurrences": selection})).status_code == 404
        assert (await client.post('/api/calendars/execution-states', headers=headers,
            json={"connection_id": own_id, "occurrences": selection * 501})).status_code == 422
        assert all(set(item) == {"id", "agent_id", "label"} for item in response.json())
        assert {item["id"] for item in response.json()} == {own_id}
        assert (await client.get("/api/calendars", params={"connection_id": other_id}, headers=headers)).status_code == 404
        assert (await client.get("/api/calendars/reminders", params={"connection_id": other_id}, headers=headers)).status_code == 404
        journal = await client.get("/api/calendars/reminders", params={"connection_id": own_id, "limit": 500}, headers=headers)
        assert journal.status_code == 200 and journal.json() == {"items": [], "total": 0}
        assert (await client.get(f"/api/connections/{own_id}/params", headers=headers)).status_code == 403
        created = await client.post("/api/calendars", headers=headers, json={"connection_id": own_id,
            "label": "Synthetic calendar"})
        assert created.status_code == (422 if code == "CALENDAR_EDIT" else 403), created.text
        calendars = await client.get('/api/calendars', params={'connection_id': own_id}, headers=headers)
        calendar_id = calendars.json()[0]['id']
        appointment = {'summary': 'Synthetic API appointment', 'start': '2030-04-05T10:00:00Z', 'end': '2030-04-05T11:00:00Z'}
        event = await client.post(f'/api/calendars/{calendar_id}/events', headers=headers, json=appointment)
        assert event.status_code == (201 if code == 'CALENDAR_EDIT' else 403), event.text
        foreign = await client.get('/api/calendars/events', headers=headers, params={'agent_id': other, 'period': 'month'})
        assert foreign.status_code == 404
        if code == 'CALENDAR_EDIT':
            identity = event.json()['event_id']
            window = await client.get('/api/calendars/events', headers=headers, params={'agent_id': own,
                'start': '2030-04-01T00:00:00Z', 'end': '2030-05-01T00:00:00Z'})
            assert window.status_code == 200 and window.json()['total'] == len(window.json()['items']) == 1
            stale = await client.put(f'/api/calendars/{calendar_id}/events/{identity}', headers=headers,
                json={'expected_revision': 99, 'summary': 'Synthetic stale edit'})
            assert stale.status_code == 409
            changed = await client.put(f'/api/calendars/{calendar_id}/events/{identity}', headers=headers,
                json={'expected_revision': 1, 'summary': 'Synthetic accepted edit'})
            assert changed.status_code == 200 and changed.json()['revision'] == 2
            detail = await client.get(f'/api/calendars/{calendar_id}/events/{identity}', headers=headers)
            assert detail.status_code == 200 and detail.json()['summary'] == 'Synthetic accepted edit'


@pytest.mark.asyncio
@pytest.mark.parametrize("tool_privilege", [None, "SERVICE_ACCESS", "SERVICE_EDIT"])
async def test_connector_metadata_does_not_disclose_global_tool_configuration(client, tool_privilege):
    headers, _ = await actor(["CONNECTION_ACCESS", *([tool_privilege] if tool_privilege else [])])
    async with get_db_session() as db:
        tool = Service(code=f"synthetic-{uuid4()}", label="Synthetic schema",
            mcp_config={"type": "http", "url": "https://synthetic-private.invalid", "env": {"TOKEN": "private-marker"}},
            global_params={"token": {"value": "private-marker"}, "region": {"value": "synthetic-region", "forced": True}},
            connection_schema={"params": {"token": {"type": "password"}, "region": {"type": "string"}}})
        db.add(tool)
        await db.flush()
        identity = tool.id
    response = await client.get("/api/connections/service-options", headers=headers)
    assert response.status_code == 200 and response.json()
    assert "private-marker" not in response.text and "synthetic-private.invalid" not in response.text
    item = next(item for item in response.json() if item["id"] == identity)
    assert item["can_edit"] is True  # Definition origin, independent of this reader's privileges.
    assert next(item for item in response.json() if item["code"] == "galaris")["can_edit"] is False
    if tool_privilege:
        assert item["global_params"]["region"] == {"value": "synthetic-region", "configured": True, "secret": False, "forced": True}
        assert item["global_params"]["token"] == {"value": None, "configured": True, "secret": True, "forced": False}
    else:
        assert all(item["global_params"] == {} for item in response.json())
    assert (await client.get("/api/services", headers=headers)).status_code == (200 if tool_privilege else 403)
