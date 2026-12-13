"""External harness selection never starts or stops an operating-system runtime."""

from uuid import uuid4

import pytest
from sqlalchemy import select

from app.agent import Agent, Title
from app.harnesses import service
from app.harnesses.dbadmin import retire_managed_assignments
from app.harnesses.models import AgentHarness, Harness
from app.harnesses.schemas import HarnessSelectionUpdate
from core.user.models import User
from core.util import get_encryption_service


async def make_agent(db, driver="internal"):
    title = Title(label="Synthetic Harness Owner", gender="N")
    user = User(email=f"synthetic-{uuid4().hex}@example.test", hashed_password="synthetic")
    db.add_all([title, user])
    await db.flush()
    agent = Agent(code=f"synthetic-{uuid4().hex}", title_id=title.id, user_id=user.id,
                  first_name="Synthetic", last_name="Agent", agent_driver=driver)
    db.add(agent)
    await db.flush()
    return agent


def make_harness(*, streams_ai_messages=True):
    return Harness(
        name="Synthetic independent endpoint",
        provider_code="openai_messages",
        driver_code="openai_messages",
        enabled=True,
        base_url="https://synthetic.example.test/v1",
        model="synthetic",
        api_token_encrypted=get_encryption_service().encrypt("synthetic-external-secret"),
        settings={"streams_ai_messages": streams_ai_messages},
        capabilities=["execute", "streaming"],
    )


@pytest.mark.asyncio
@pytest.mark.parametrize("streams", [True, False])
async def test_external_selection_keeps_credentials_private_and_can_return_to_internal(db, streams):
    agent = await make_agent(db)
    harness = make_harness(streams_ai_messages=streams)
    db.add(harness)
    await db.commit()

    selection = await service.install(agent.id, HarnessSelectionUpdate(harness_id=harness.id))
    assert selection.lifecycle_status == "ready" and selection.harness_id == harness.id
    assert selection.token_configured
    assert (await service.get_for_agent(agent.id)) == selection
    assert "synthetic-external-secret" not in selection.model_dump_json()
    assert selection.id is not None
    target = await service.resolve_target(agent)
    assert target is not None and target.metadata["streams_ai_messages"] is streams
    assert target.max_parallel_work_items == 1
    credentials = await service.execution_credentials(selection.id)
    assert credentials.token == "synthetic-external-secret"

    assert (await service.select_internal(agent.id)).driver_code == "internal"
    assert await service.resolve_target(agent) is None
    assert await db.get(Harness, harness.id) is not None
    with pytest.raises(RuntimeError, match="not ready"):
        await service.execution_credentials(selection.id)


@pytest.mark.asyncio
async def test_retirement_keeps_external_selection_and_embedded_choice(db):
    retired = await make_agent(db, "openai_messages")
    pending_cleanup = await make_agent(db, "claude_embedded")
    external = await make_agent(db, "openai_messages")
    pending_external = await make_agent(db, "openai_messages")
    legacy = await make_agent(db, "hermes")
    harness = make_harness()
    db.add(harness)
    await db.flush()
    external.work_harness_id = pending_external.work_harness_id = harness.id
    db.add_all([
        AgentHarness(agent_id=retired.id, provider_code="codex", lifecycle_status="ready"),
        AgentHarness(agent_id=pending_cleanup.id, provider_code="deepseek_harness",
                     lifecycle_status="deprovisioning", provider_metadata={"target_internal": True}),
        AgentHarness(agent_id=external.id, harness_id=harness.id, lifecycle_status="ready", revision=2),
        AgentHarness(agent_id=pending_external.id, harness_id=harness.id, lifecycle_status="deprovisioning",
                     provider_metadata={"previous_provider_code": "hermes", "selection_operation": "synthetic"}),
    ])
    await db.flush()

    for _ in range(2):
        await retire_managed_assignments(db)
    for agent in (retired, pending_cleanup, external, pending_external, legacy):
        await db.refresh(agent)
    rows = (await db.scalars(select(AgentHarness).where(
        AgentHarness.agent_id.in_([retired.id, pending_cleanup.id, external.id, pending_external.id, legacy.id])
    ).execution_options(populate_existing=True))).all()
    assert {row.agent_id: (row.lifecycle_status, row.harness_id, row.revision) for row in rows} == {
        external.id: ("ready", harness.id, 2),
        pending_external.id: ("ready", harness.id, 1),
    }
    assert retired.agent_driver == legacy.agent_driver == "internal"
    assert pending_cleanup.agent_driver == "claude_embedded"
    assert external.agent_driver == pending_external.agent_driver == "openai_messages"
    assert [row.name for row in await service.list_catalogue() if row.id == harness.id] == [harness.name]


@pytest.mark.asyncio
async def test_reassigning_same_revision_does_not_reuse_the_frozen_target(db):
    agent = await make_agent(db)
    first, second = make_harness(), make_harness()
    second.name = "Synthetic replacement endpoint"
    db.add_all([first, second])
    await db.commit()
    before = await service.install(agent.id, HarnessSelectionUpdate(harness_id=first.id))
    after = await service.install(agent.id, HarnessSelectionUpdate(harness_id=second.id))
    assert before.revision == after.revision and before.id != after.id
    assert (await service.get_for_agent(agent.id)).harness_id == second.id
    assert before.id is not None
    with pytest.raises(RuntimeError, match="not ready"):
        await service.execution_credentials(before.id)
