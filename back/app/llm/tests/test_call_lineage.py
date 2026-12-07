from __future__ import annotations

from uuid import uuid4

import pytest
from sqlalchemy.ext.asyncio import AsyncSession

from app.agent.models import Agent, Title
from app.connection import Connection
from app.conversation import ConversationRound, ConversationWorkLink
from app.llm import llm_call_service
from app.llm.models import LLMCall
from app.llm.purposes import LLMCallPurpose
from app.messenger import Room
from app.work.models import Work, WorkAttempt, WorkStatus
from app.services.models import Service


@pytest.mark.asyncio
async def test_queue_groups_children_and_delegations_under_the_requesting_human(db):
    from core.user.models import User
    from app.work.facade import work_admission_roots

    users = [User(email=f"scheduler-{i}@example.test", hashed_password="unused") for i in range(2)]
    db.add_all(users)
    await db.flush()
    roots = [Work(id=uuid4(), label="Synthetic mission", requester_user_id=user.id) for user in users]
    child = Work(id=uuid4(), label="Child", parent_id=roots[0].id)
    delegated = Work(id=uuid4(), label="Delegated", source_work_id=child.id)
    db.add_all([*roots, child, delegated])
    await db.flush()
    assert await work_admission_roots({roots[1].id, child.id, delegated.id}) == {
        roots[1].id: (roots[1].id, users[1].id), child.id: (roots[0].id, users[0].id),
        delegated.id: (roots[0].id, users[0].id),
    }
    roots[0].source_work_id = delegated.id
    await db.flush()
    assert await work_admission_roots({delegated.id, roots[1].id}) == {roots[1].id: (roots[1].id, users[1].id)}


@pytest.mark.asyncio
async def test_batch_activity_excludes_other_runs_auxiliary_calls_and_unmanaged_agents(db):
    title = Title(label="Mx", gender="M")
    db.add(title)
    await db.flush()
    agents = [Agent(code=f"batch-{uuid4()}", first_name="Agent", last_name=str(i), title_id=title.id) for i in range(2)]
    db.add_all(agents)
    await db.flush()
    work_items = [Work(label="Work", objective="Work", agent_id=agent.id) for agent in agents]
    db.add_all(work_items)
    await db.flush()
    current, old = uuid4(), uuid4()
    calls = [LLMCall(work_id=work.id, agent_id=work.agent_id, agent_run_id=run,
                     correlation_ref=auxiliary, provider_name="test", requested_model="test")
             for work, run, auxiliary in [(work_items[0], current, None), (work_items[0], old, None),
                                           (work_items[0], current, "auxiliary"), (work_items[1], current, None)]]
    db.add_all(calls)
    await db.flush()
    actual = await llm_call_service.list_calls(work_ids=[work.id for work in work_items],
                                              agent_run_ids=[current], agent_ids={agents[0].id})
    assert [call.id for call in actual] == [calls[0].id]


@pytest.mark.parametrize(
    "purpose",
    [
        LLMCallPurpose.AGENT_PLANNING,
        LLMCallPurpose.AGENT_PLANNING_RECOVERY,
        LLMCallPurpose.AGENT_SYNTHESIS,
    ],
)
def test_first_party_work_purposes_reject_a_missing_work(
    purpose: LLMCallPurpose,
) -> None:
    with pytest.raises(ValueError, match="requires a Work"):
        llm_call_service._validate_semantic_lineage(  # pyright: ignore[reportPrivateUsage]
            purpose=purpose,
            work_id=None,
            work_attempt_id=None,
            conversation_round_id=None,
            process_run_id=None,
        )


@pytest.mark.parametrize(
    "purpose",
    [
        LLMCallPurpose.CONVERSATION_TEXT,
        LLMCallPurpose.CONVERSATION_AUDIO,
        LLMCallPurpose.CONVERSATION_WORK_OBJECTIVE,
        LLMCallPurpose.CONVERSATION_PROCESS_ADMISSION,
    ],
)
def test_conversation_purposes_reject_a_missing_round(
    purpose: LLMCallPurpose,
) -> None:
    with pytest.raises(ValueError, match="requires a conversation round"):
        llm_call_service._validate_semantic_lineage(  # pyright: ignore[reportPrivateUsage]
            purpose=purpose,
            work_id=None,
            work_attempt_id=None,
            conversation_round_id=None,
            process_run_id=None,
        )


def test_work_agent_call_rejects_a_missing_attempt() -> None:
    with pytest.raises(RuntimeError, match="has no active attempt"):
        llm_call_service._validate_semantic_lineage(  # pyright: ignore[reportPrivateUsage]
            purpose=LLMCallPurpose.AGENT_EXEC,
            work_id=uuid4(),
            work_attempt_id=None,
            conversation_round_id=None,
            process_run_id=None,
        )


def test_dispatcher_requires_a_work_or_round() -> None:
    with pytest.raises(ValueError, match="requires a work item or conversation round"):
        llm_call_service._validate_semantic_lineage(  # pyright: ignore[reportPrivateUsage]
            purpose=LLMCallPurpose.AGENT_DISPATCH,
            work_id=None,
            work_attempt_id=None,
            conversation_round_id=None,
            process_run_id=None,
        )


def test_process_purpose_rejects_a_missing_process_run() -> None:
    with pytest.raises(ValueError, match="requires a ProcessRun"):
        llm_call_service._validate_semantic_lineage(  # pyright: ignore[reportPrivateUsage]
            purpose=LLMCallPurpose.PROCESS_EXEC,
            work_id=None,
            work_attempt_id=None,
            conversation_round_id=None,
            process_run_id=None,
        )


@pytest.mark.asyncio
async def test_tool_results_are_scoped_to_the_exact_work_under_parallel_runs(
    db: AsyncSession,
) -> None:
    first_work = Work(id=uuid4(), label="First parallel work")
    second_work = Work(id=uuid4(), label="Second parallel work")
    db.add_all([first_work, second_work])
    await db.flush()
    first_call = LLMCall(
        work_id=first_work.id,
        provider_name="test-provider",
        requested_model="test-model",
        effective_model="test-model",
        request_messages=[{"role": "user", "content": "first"}],
        tool_calls=[{"id": "reused-tool-id", "name": "read"}],
    )
    second_call = LLMCall(
        work_id=second_work.id,
        provider_name="test-provider",
        requested_model="test-model",
        effective_model="test-model",
        request_messages=[{"role": "user", "content": "second"}],
        tool_calls=[{"id": "reused-tool-id", "name": "read"}],
    )
    db.add_all([first_call, second_call])
    await db.commit()

    await llm_call_service.attach_tool_results(
        messages=[
            {
                "role": "tool",
                "tool_call_id": "reused-tool-id",
                "content": "first result",
            }
        ],
        agent_id=None,
        work_id=first_work.id,
    )

    await db.refresh(first_call)
    await db.refresh(second_call)
    assert first_call.tool_calls[0]["result"] == "first result"
    assert "result" not in second_call.tool_calls[0]


@pytest.mark.asyncio
async def test_work_owned_calls_can_retain_conversation_and_process_provenance(
    db: AsyncSession,
) -> None:
    from app.process.models import ProcessDefinition, ProcessRun

    suffix = uuid4().hex[:10]
    title = Title(label=f"LLM lineage {suffix}", gender="X")
    tool = Service(
        code=f"llm-lineage-{suffix}",
        label="LLM lineage transport",
        description="",
        connection_schema={},
    )
    db.add_all([title, tool])
    await db.flush()
    agent = Agent(
        title_id=title.id,
        first_name="Lineage",
        last_name="Test",
        code=f"llm-lineage-agent-{suffix}",
    )
    db.add(agent)
    await db.flush()
    connection = Connection(service_id=tool.id, agent_id=agent.id, active=True)
    db.add(connection)
    await db.flush()
    room = Room(
        connection_id=connection.id,
        external_id=f"room-{suffix}",
        label="Lineage room",
        kind="direct",
        conversation_type="text",
    )
    db.add(room)
    await db.flush()
    round_ = ConversationRound(room_id=room.id, status="RUNNING")
    db.add(round_)
    await db.flush()
    work = Work(
        label="Round-owned work",
        objective="Keep both durable owners",
        agent_id=agent.id,
        data={"conversation_round_id": str(round_.id)},
    )
    db.add(work)
    await db.flush()
    definition = ProcessDefinition(agent_id=agent.id, service_id=tool.id, engine_process_id=f"workflow-{suffix}",
                                   label="Synthetic lineage process")
    db.add(definition)
    await db.flush()
    run = ProcessRun(process_id=definition.id, launcher_agent_id=agent.id, engine_code="fake", status="running",
                     correlation_id=uuid4().hex, callback_token="synthetic", launch_snapshot={}, work_id=work.id)
    db.add(run)
    await db.flush()
    db.add(
        ConversationWorkLink(
            round_id=round_.id,
            work_id=work.id,
            action_key=f"action-{suffix}",
        )
    )
    call = LLMCall(
        work_id=work.id,
        conversation_round_id=round_.id,
        process_run_id=run.id,
        agent_id=agent.id,
        purpose="agent.dispatch",
        provider_name="test-provider",
        requested_model="test-model",
        effective_model="test-model",
    )
    background = LLMCall(work_id=work.id, process_run_id=run.id, purpose="process.exec", agent_id=agent.id,
                         provider_name="test-provider", requested_model="test-model", effective_model="test-model")
    db.add_all([call, background])
    await db.commit()

    assert [item.id for item in await llm_call_service.list_calls(work_id=work.id)] == [
        call.id
    ]
    assert [
        item.id
        for item in await llm_call_service.list_calls(
            conversation_round_id=round_.id
        )
    ] == [call.id]
    assert {item.id for item in await llm_call_service.list_calls(process_run_id=run.id)} == {call.id, background.id}


@pytest.mark.asyncio
async def test_work_call_lineage_binds_current_attempt_and_conversation_round(
    db: AsyncSession,
) -> None:
    work_id = uuid4()
    lease_token = uuid4()
    round_id = uuid4()
    process_run_id = uuid4()
    work = Work(
        id=work_id,
        label="Conversation work",
        objective="Produce the requested report",
        status=WorkStatus.DISPATCH,
        lease_token=lease_token,
        data={
            "conversation_round_id": str(round_id),
            "process_run_id": str(process_run_id),
        },
    )
    attempt = WorkAttempt(
        work_id=work_id,
        attempt_number=1,
        phase="EXEC",
        status="CLAIMED",
        worker_id="test-worker",
        lease_token=lease_token,
    )
    db.add_all([work, attempt])
    await db.commit()

    objective, attempt_id, resolved_round_id, resolved_process_run_id, requester = (
        await llm_call_service._work_call_lineage(  # pyright: ignore[reportPrivateUsage]
            work_id=work_id,
            agent_id=None,
            conversation_round_id=None,
        )
    )

    assert objective == work.objective
    assert attempt_id == attempt.id
    assert resolved_round_id == round_id
    assert resolved_process_run_id == process_run_id
    assert requester == work.requester_user_id

    # The request has been admitted. A newer lease must not relabel its call
    # when the inference worker records it later.
    replacement_lease = uuid4()
    work.lease_token = replacement_lease
    replacement = WorkAttempt(
        work_id=work_id, attempt_number=2, phase="EXEC", status="CLAIMED",
        worker_id="retry-worker", lease_token=replacement_lease,
    )
    db.add(replacement)
    await db.commit()
    admitted = await llm_call_service._work_call_lineage(  # pyright: ignore[reportPrivateUsage]
        work_id=work_id, agent_id=None, conversation_round_id=None,
        admitted_attempt_id=attempt.id,
    )
    assert admitted == (objective, attempt.id, round_id, process_run_id, requester)
    with pytest.raises(ValueError, match="does not belong to the work"):
        await llm_call_service._work_call_lineage(  # pyright: ignore[reportPrivateUsage]
            work_id=work_id, agent_id=None, conversation_round_id=None,
            admitted_attempt_id=uuid4(),
        )


@pytest.mark.asyncio
async def test_work_call_lineage_rejects_an_explicit_foreign_round(
    db: AsyncSession,
) -> None:
    expected_round_id = uuid4()
    work = Work(
        id=uuid4(),
        label="Conversation work",
        objective="Keep lineage exact",
        data={"conversation_round_id": str(expected_round_id)},
    )
    db.add(work)
    await db.commit()

    with pytest.raises(ValueError, match="belongs to conversation round"):
        await llm_call_service._work_call_lineage(  # pyright: ignore[reportPrivateUsage]
            work_id=work.id,
            agent_id=None,
            conversation_round_id=uuid4(),
        )


@pytest.mark.asyncio
async def test_work_call_lineage_rejects_an_explicit_foreign_process(
    db: AsyncSession,
) -> None:
    expected_process_run_id = uuid4()
    work = Work(
        id=uuid4(),
        label="Process work",
        objective="Keep Process lineage exact",
        data={"process_run_id": str(expected_process_run_id)},
    )
    db.add(work)
    await db.commit()

    with pytest.raises(ValueError, match="belongs to ProcessRun"):
        await llm_call_service._work_call_lineage(  # pyright: ignore[reportPrivateUsage]
            work_id=work.id,
            agent_id=None,
            conversation_round_id=None,
            process_run_id=uuid4(),
        )
