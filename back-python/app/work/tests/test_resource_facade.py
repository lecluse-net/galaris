from uuid import uuid4

import pytest
from sqlalchemy.ext.asyncio import AsyncSession

from app.agent.models import Agent, Title
from app.work.models import Work, WorkStatus
from app.work.resource_facade import list_work_resources, read_work_resource


async def _agents(db: AsyncSession) -> tuple[Agent, Agent, Agent]:
    suffix = uuid4().hex[:8]
    title = Title(label=f"Resource {suffix}", gender="X")
    db.add(title)
    await db.flush()
    agents = tuple(
        Agent(
            title_id=title.id,
            code=f"resource-{index}-{suffix}",
            first_name="Resource",
            last_name=str(index),
            agent_driver="internal",
        )
        for index in range(3)
    )
    db.add_all(agents)
    await db.flush()
    return agents


@pytest.mark.asyncio
async def test_work_resources_are_scoped_to_owner_or_requester(
    db: AsyncSession,
) -> None:
    owner, requester, foreign_agent = await _agents(db)
    owned = Work(
        label="Owned resource",
        objective="Visible to the owner.",
        status=WorkStatus.SUCCESS,
        agent_id=owner.id,
    )
    requested = Work(
        label="Requested resource",
        objective="Visible to the requester.",
        status=WorkStatus.SUCCESS,
        agent_id=owner.id,
        requester_agent_id=requester.id,
        execution_result={"result": "Synthetic completed work", "messages": [{
            "type": "tool", "tool_arguments": {"query": "Synthetic retained query", "token": "synthetic-private-token"},
            "tool_result": {"content": "Synthetic retained content. " * 1000, "password": "synthetic-private-password"},
        }]},
    )
    foreign = Work(
        label="Foreign resource",
        objective="Must stay hidden.",
        status=WorkStatus.SUCCESS,
        agent_id=foreign_agent.id,
    )
    db.add_all([owned, requested, foreign])
    await db.flush()

    owner_rows = await list_work_resources(actor_agent_id=owner.id)
    requester_rows = await list_work_resources(actor_agent_id=requester.id)

    assert {row["id"] for row in owner_rows} >= {str(owned.id), str(requested.id)}
    assert {row["id"] for row in requester_rows} == {str(requested.id)}
    snapshot = await read_work_resource(
        requested.id,
        actor_agent_id=requester.id,
    )
    assert snapshot is not None
    message = snapshot["execution_result"]["messages"][0]
    assert message["tool_arguments"] == {"query": "Synthetic retained query", "token": "[REDACTED]"}
    assert message["tool_result"] == {"content": "Synthetic retained content. " * 1000, "password": "[REDACTED]"}
    await db.refresh(requested)
    assert requested.execution_result["messages"][0]["tool_arguments"]["token"] == "synthetic-private-token"
    assert await read_work_resource(
        foreign.id,
        actor_agent_id=requester.id,
    ) is None
