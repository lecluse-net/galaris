"""The compiled Dream reconciler preserves the legacy durable assignment policy."""

from datetime import datetime, timezone
from uuid import UUID, uuid4

import pytest
from sqlalchemy import select, text, update
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, Title
from app.connection import Connection
from app.dream.dbadmin import register_dbadmin
from app.dream.models import DreamReceipt
from app.dream.tests.topic_dbadmin_reference import reconcile_legacy
from app.messenger import Message
from app.services.models import Service
from app.task import Task
from app.topic import Topic
from core.dbadmin import DbAdminRegistry
from core.dbadmin.actions import run_reconcilers
from core.user import UserModel


_AUDIT_MARK = datetime(2020, 1, 1, tzinfo=timezone.utc)
_FIRST = UUID(int=1)
_SECOND = UUID(int=2)
_DELETED = UUID(int=3)


async def _seed(session: AsyncSession) -> tuple[dict[str, UUID], dict[str, UUID]]:
    owner = UserModel(email="dream-repair-owner@example.test", hashed_password="synthetic")
    title = Title(label="Dream repair", gender="X")
    service = Service(code="native-dream-repair", label="Synthetic repair messages")
    session.add_all([owner, title, service])
    await session.flush()
    agent = Agent(
        user_id=owner.id, title_id=title.id, first_name="Synthetic", last_name="Repair",
        code="native-dream-agent",
    )
    session.add(agent)
    await session.flush()
    connection = Connection(agent_id=agent.id, service_id=service.id)
    session.add(connection)
    session.add_all([
        Topic(id=_FIRST, title="First lexical Topic"),
        Topic(id=_SECOND, title="Later lexical Topic"),
        Topic(id=_DELETED, title="Retired Topic", deleted_at=_AUDIT_MARK),
    ])
    await session.flush()
    messages = {name: uuid4() for name in ("reuse", "manual", "malformed")}
    tasks = {name: uuid4() for name in ("auto", "deleted-subject", "deleted-topic", "proposal", "failed")}
    session.add_all(
        Message(
            id=id_, connection_id=connection.id, service_id=service.id, platform="internal",
            remote_message_id=name, direction="inbound", text="Synthetic historical item",
            topic_id=_SECOND if name == "manual" else None, topic_overridden=(name == "manual"),
            updated_at=_AUDIT_MARK,
        )
        for name, id_ in messages.items()
    )
    session.add_all(
        Task(id=id_, label=name, updated_at=_AUDIT_MARK,
             deleted_at=_AUDIT_MARK if name == "deleted-subject" else None)
        for name, id_ in tasks.items()
    )

    def receipt(
        kind: str, subject: UUID | str, topic: UUID | str, *,
        action: str = "reuse", mode: str = "auto", status: str = "success",
        receipt_id: UUID | None = None, **extra: object,
    ) -> DreamReceipt:
        return DreamReceipt(
            id=receipt_id if receipt_id is not None else uuid4(),
            mechanism_key=f"topic.classify_{kind}", subject_kind=kind, subject_id=str(subject), status=status,
            prepared_payload={"decision": {"action": action, "topic_id": str(topic), **extra}, "creation_mode": mode},
        )

    session.add_all([
        receipt("message", messages["reuse"], _FIRST, receipt_id=UUID(int=0)),
        receipt("message", f"urn:uuid:{messages['reuse']}", _SECOND),
        receipt("message", messages["manual"], _FIRST),
        receipt("message", messages["malformed"], _FIRST, unknown_field="invalid decision"),
        receipt("task", tasks["auto"], f"urn:uuid:{_SECOND}", action="create", title="Automatic", confidence="1_0e-1"),
        receipt("task", tasks["deleted-subject"], _FIRST),
        receipt("task", tasks["deleted-topic"], _DELETED),
        receipt("task", tasks["proposal"], _FIRST, action="create", mode="propose", title="Await approval"),
        receipt("task", tasks["failed"], _FIRST, status="error"),
        # Cross a cursor page before the competing lexically later Topic.
        *(receipt("message", f"malformed-id-{index}", _FIRST) for index in range(510)),
    ])
    await session.commit()
    return messages, tasks


async def _projection(
    session: AsyncSession, messages: dict[str, UUID], tasks: dict[str, UUID],
) -> tuple[dict[UUID, tuple[UUID | None, datetime | None]], dict[UUID, tuple[UUID | None, datetime | None]]]:
    output = []
    for model, subjects in ((Message, messages), (Task, tasks)):
        rows = (await session.execute(
            select(model.id, model.topic_id, model.updated_at).where(model.id.in_(subjects.values()))
            .execution_options(include_historized=True)
        )).all()
        output.append({id_: (topic, stamp) for id_, topic, stamp in rows})
    return output[0], output[1]


async def _reset_derived_links(session: AsyncSession, messages: dict[str, UUID], tasks: dict[str, UUID]) -> None:
    await session.execute(update(Message).where(Message.id == messages["reuse"])
                          .values(topic_id=None, updated_at=_AUDIT_MARK))
    await session.execute(update(Task).where(Task.id == tasks["auto"])
                          .values(topic_id=None, updated_at=_AUDIT_MARK))
    await session.commit()


@pytest.mark.asyncio
async def test_compiled_topic_repairs_match_legacy_and_are_atomic(
    committed_database: async_sessionmaker[AsyncSession],
) -> None:
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    async with committed_database() as session:
        assert session.get_bind().engine.url.database.startswith("test_concurrency_")
        messages, tasks = await _seed(session)
        baseline = await _projection(session, messages, tasks)
        await reconcile_legacy(session)
        await session.commit()
        legacy = await _projection(session, messages, tasks)
        assert legacy[0][messages["reuse"]][0] == _FIRST
        assert legacy[1][tasks["auto"]][0] == _SECOND
        assert legacy[0][messages["reuse"]][1] > _AUDIT_MARK
        assert legacy[1][tasks["auto"]][1] > _AUDIT_MARK
        assert legacy[0][messages["manual"]] == baseline[0][messages["manual"]]
        assert legacy[0][messages["malformed"]] == baseline[0][messages["malformed"]]
        for name in ("deleted-subject", "deleted-topic", "proposal", "failed"):
            assert legacy[1][tasks[name]] == baseline[1][tasks[name]]

        await _reset_derived_links(session, messages, tasks)
        assert await _projection(session, messages, tasks) == baseline
        assert await run_reconcilers(registry) == ()
        restored = await _projection(session, messages, tasks)
        for expected, actual in zip(legacy, restored, strict=True):
            assert {id_: (topic, stamp == _AUDIT_MARK) for id_, (topic, stamp) in actual.items()} == {
                id_: (topic, stamp == _AUDIT_MARK) for id_, (topic, stamp) in expected.items()
            }
        assert await run_reconcilers(registry) == ()
        assert await _projection(session, messages, tasks) == restored

        # Inject a failure in the later page's Task update after the earlier
        # page has assigned a Message. The whole contribution must roll back.
        await _reset_derived_links(session, messages, tasks)
        await session.execute(text(
            "ALTER TABLE public.tasks ADD CONSTRAINT synthetic_repair_failure "
            "CHECK (label <> 'auto' OR topic_id IS NULL)"
        ))
        await session.commit()
        issues = await run_reconcilers(registry)
        assert len(issues) == 1 and issues[0].fatal
        assert "synthetic_repair_failure" in issues[0].message
        assert await _projection(session, messages, tasks) == baseline
