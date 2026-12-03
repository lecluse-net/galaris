"""A binary Process waits durably for its assigned human before routing."""

import asyncio
from uuid import UUID, uuid4

import pytest
from sqlalchemy import select

from app.agent import Agent, Title
from app.connection import Connection
from app.messenger import create_internal_room
from app.process.bpmn import Actor, Flow, Node, Workflow
from app.process.models import ProcessNodeAttempt, ProcessNodeRun, ProcessRun
from app.process.native_definitions import create as publish_process
from app.process.values import Variable
from app.services.models import Service
from core.database import get_db_session
from core.user import UserModel, create_access_token
from tests.authorization_fixtures import grant_privileges
from tests.native_storage import native_storage_mounts as native_storage_mounts

from .test_native_process_execution import inspect_run, listener


QUESTION = "Does the synthetic specimen pass inspection?"


def binary_process(recipient: int, *, dynamic: bool = True) -> Workflow:
    inputs = ["question"] if dynamic else []
    prompt = {"human_prompt_variable": "question"} if dynamic else {"prompt": QUESTION}
    return Workflow(schema_version="galaris.bpmn/v2",
        actors=[Actor(id="reviewer", name="Synthetic reviewer", kind="human", user_id=recipient)],
        variables=[Variable(name="question", type="string", nullable=False)] if dynamic else [],
        nodes=[Node(id="entry", kind="start", inputs=inputs),
            Node(id="confirmation", kind="if", title="Synthetic inspection", inputs=inputs,
                config={"mode": "human", "actor": "reviewer", **prompt}),
            Node(id="accept", kind="end"), Node(id="decline", kind="end")],
        flows=[Flow(id="inspect", source="entry", target="confirmation"),
            Flow(id="positive", source="confirmation", target="accept", condition="decision"),
            Flow(id="negative", source="confirmation", target="decline")])


@pytest.mark.asyncio
@pytest.mark.usefixtures("native_storage_mounts")
async def test_standalone_binary_process_keeps_one_wait_after_restart_and_can_cancel_it() -> None:
    fixture = uuid4().hex[:8]
    async with get_db_session() as db:
        owner = UserModel(email=f"synthetic-decision-{fixture}@example.test", hashed_password="unused", is_active=True)
        title = Title(label=f"Synthetic decision {fixture}", gender="X")
        db.add_all([owner, title])
        await db.flush()
        agent = Agent(code=f"synthetic-review-{fixture}", title_id=title.id, user_id=owner.id,
            first_name="Synthetic", last_name="Reviewer")
        db.add(agent)
        await db.flush()
        await grant_privileges(db, owner.id, "PROCESS_LAUNCH", "PROCESS_READ", "CHAT_ACCESS", "CHAT_SEND")
        chat = (await db.scalars(select(Service).where(Service.code == "chat"))).one()
        db.add(Connection(service_id=chat.id, agent_id=agent.id, active=True))
        published = await publish_process(actor_agent_id=agent.id, title="Synthetic human decision",
            graph=binary_process(owner.id))
        code, agent_id, user_id = published.code, agent.id, owner.id
        token = create_access_token({"sub": owner.email, "user_id": owner.id, "auth_version": owner.auth_version})

    headers = {"Authorization": f"Bearer {token}"}
    launch = f"/api/processes/internal/definitions/{code}/runs"
    question = {"type": "string", "value": QUESTION}
    payload = {"agent_id": agent_id, "input": {"question": question}, "idempotency_key": "synthetic-binary-review"}

    async def snapshot(run_id: UUID):
        async with get_db_session() as db:
            statuses = dict((await db.execute(select(ProcessNodeRun.node_key, ProcessNodeRun.status)
                .where(ProcessNodeRun.run_id == run_id))).all())
            attempt = (await db.scalars(select(ProcessNodeAttempt).join(ProcessNodeRun)
                .where(ProcessNodeRun.run_id == run_id))).one_or_none()
            assert await db.scalar(select(ProcessRun.id).where(ProcessRun.parent_run_id == run_id)) is None
            if attempt is None:
                return statuses, None
            return statuses, (attempt.id, attempt.status, attempt.input, attempt.prompt,
                attempt.task_id, attempt.child_run_id, attempt.receipt)

    async with listener() as (_, http):
        blocked = await http.post(launch, headers=headers, json=payload)
        assert blocked.status_code == 422
        async with get_db_session() as db:
            assert await db.scalar(select(ProcessRun.id).where(ProcessRun.launcher_agent_id == agent_id)) is None
            room = await create_internal_room(actor_user_id=user_id, agent_id=agent_id, label="Synthetic private decision")
            assert room is not None
        accepted = await http.post(launch, headers=headers, json=payload)
        assert accepted.status_code == 202, accepted.text
        assert blocked.json()["detail"] == "No active private conversation with the assigned human"
        run_id = UUID(accepted.json()["run_id"])
        async with asyncio.timeout(10):
            while True:
                waiting = await inspect_run(http, run_id, headers)
                if waiting["node_statuses"].get("confirmation") == "waiting":
                    break
                assert waiting["status"] not in {"error", "cancelled", "success"}, waiting
                await asyncio.sleep(.075)
        states, attempt = await snapshot(run_id)
        assert states == {"entry": "success", "confirmation": "waiting"}
        assert attempt is not None and attempt[1:] == ("human_waiting", {"question": question}, QUESTION, None, None, None)
        activity, = waiting["operational"]["activities"]
        assert activity["kind"] == "human_reply" and activity["node_key"] == "confirmation"
        assert "conversation_room_id" not in activity and "question" not in activity

    async with listener() as (_, http):
        replay = await http.post(launch, headers=headers, json=payload)
        assert replay.status_code == 202 and replay.json()["run_id"] == str(run_id) and replay.json()["deduplicated"]
        assert await snapshot(run_id) == (states, attempt)
        assert (await inspect_run(http, run_id, headers))["status"] == "running"
        route = f"/api/processes/internal/runs/{run_id}/cancel"
        cancelled = await http.post(route, headers=headers)
        assert cancelled.status_code == 200 and cancelled.json()["status"] == "cancelled"
        assert (await http.post(route, headers=headers)).json() == cancelled.json()
        assert (await inspect_run(http, run_id, headers))["operational"]["activities"] == []
        final_states, final = await snapshot(run_id)
        assert final_states == {"entry": "success", "confirmation": "cancelled"}
        assert final is not None and final[0] == attempt[0] and final[1] == "cancelled" and final[4:] == (None, None, None)
