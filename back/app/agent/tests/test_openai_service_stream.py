# pyright: reportPrivateUsage=false

import json
from types import SimpleNamespace, TracebackType
from typing import Any, AsyncIterator, cast
from uuid import UUID, uuid4

import pytest

from app.agent.models import Agent, Title
from app.agent import openai_service as service
from app.agent.contracts import AIMessage, ExecutionResult
from app.agent.openai_schemas import ChatCompletionRequest, Message
from app.work.models import Work, WorkStatus
from core.util import normalize_html, visible_text


@pytest.mark.asyncio
async def test_openai_stream_relays_only_text_work_messages(monkeypatch: pytest.MonkeyPatch) -> None:
    class FakeSession:
        async def __aenter__(self) -> "FakeSession":
            return self

        async def __aexit__(
            self,
            exc_type: type[BaseException] | None,
            exc: BaseException | None,
            tb: TracebackType | None,
        ) -> bool:
            return False

    execution_result = ExecutionResult(
        prompt="",
        messages=[
            AIMessage(type="tool", tool_name="thinking", content="hidden"),
            AIMessage(type="text", content="ok"),
        ],
        result="ok",
    )

    async def fake_get_by_id(work_id: UUID) -> SimpleNamespace:
        return SimpleNamespace(
            id=work_id,
            status=WorkStatus.SUCCESS,
            get_execution_result=lambda: execution_result,
        )

    monkeypatch.setattr("core.database.database.get_db_session", lambda: FakeSession())
    monkeypatch.setattr("app.work.work_service.get_by_id", fake_get_by_id)

    stream = service._local_stream_response(
        work_id=UUID("00000000-0000-0000-0000-000000000001"),
        model="demo",
        conversation_id="conv-1",
    )

    lines = [line async for line in stream]
    payloads: list[dict[str, Any]] = [
        json.loads(line.removeprefix("data: "))
        for line in lines
        if line.startswith("data: ") and line.strip() != "data: [DONE]"
    ]

    assert all("choices" in payload or "error" in payload for payload in payloads)
    assert all(payload["choices"][0]["delta"] != {"content": "hidden"} for payload in payloads)
    assert payloads[0]["choices"][0]["delta"] == {"role": "assistant"}
    assert payloads[0]["conversation_id"] == "conv-1"
    assert payloads[1]["choices"][0]["delta"] == {"content": "ok"}


@pytest.mark.asyncio
@pytest.mark.parametrize(
    "content,expected_text",
    [
        ("Hello", "Hello"),
        (
            "Use <asset.png> & keep <strong>literal</strong>.\n<script>alert(1)</script>",
            "Use <asset.png> & keep <strong>literal</strong>.\n<script>alert(1)</script>",
        ),
        (
            [{"type": "text", "text": "Read <asset.png>"}, {"type": "text", "text": " & explain."}],
            "Read <asset.png> & explain.",
        ),
        (None, ""),
    ],
)
async def test_prepare_openai_work_is_scheduler_managed(
    db, content, expected_text,
) -> None:
    title = Title(label="Synthetic API agent", gender="X")
    db.add(title)
    await db.flush()
    agent = Agent(title_id=title.id, code="synthetic-openai", first_name="Synthetic", last_name="Agent")
    db.add(agent)
    await db.flush()
    request = ChatCompletionRequest(
        model=agent.code,
        messages=[Message(role="user", content=content)],
    )

    work = await service.prepare_work(agent, request, "conv-1")
    work_id = work.id
    db.expunge(work)
    saved = await db.get(Work, work_id)

    assert saved is not None
    assert saved.status == WorkStatus.CREATE
    assert saved.message_platform == "openai"
    assert saved.data["conversation_id"] == "conv-1"
    assert normalize_html(saved.objective) == saved.objective
    assert visible_text(saved.objective).endswith(expected_text)
    assert saved.messages[-1].text == expected_text


@pytest.mark.asyncio
async def test_shared_agent_api_session_is_isolated_between_humans(monkeypatch):
    from core.user import user_service

    drafts = []
    async def create(draft):
        drafts.append(draft)
        return SimpleNamespace(id=uuid4())

    async def load(_work_id):
        return None

    monkeypatch.setattr("app.work.work_service.create", create)
    monkeypatch.setattr("app.work.work_service.get_by_id", load)
    agent = cast(Agent, SimpleNamespace(id=12, code="shared"))
    request = ChatCompletionRequest(model="shared", messages=[Message(role="user", content="Hello")])
    previous = user_service.get_current_user_id()
    try:
        for human_id in (7, 8):
            user_service.set_current_user(SimpleNamespace(id=human_id))
            await service.prepare_work(agent, request, "same-client-conversation")
        assert drafts[0].data["conversation_id"] != drafts[1].data["conversation_id"]
        assert drafts[0].agent_id == drafts[1].agent_id == 12
    finally:
        user_service.set_current_user(SimpleNamespace(id=previous) if previous is not None else None)


@pytest.mark.asyncio
async def test_openai_stream_wakes_scheduler(monkeypatch: pytest.MonkeyPatch) -> None:
    work_id = uuid4()
    work = SimpleNamespace(id=work_id)
    calls: list[tuple[UUID, bool]] = []

    async def fake_prepare_work(
        agent: Agent,
        request: ChatCompletionRequest,
        conversation_id: str | None,
    ) -> SimpleNamespace:
        return work

    def fake_go_next(woken_work_id: UUID, fast: bool = False) -> None:
        calls.append((woken_work_id, fast))

    async def fake_stream() -> AsyncIterator[str]:
        yield "data: [DONE]\n\n"

    def fake_local_stream_response(
        work_id: UUID,
        model: str,
        conversation_id: str,
    ) -> AsyncIterator[str]:
        return fake_stream()

    monkeypatch.setattr(service, "prepare_work", fake_prepare_work)
    monkeypatch.setattr("app.work.runner.go_next", fake_go_next)
    monkeypatch.setattr(service, "_local_stream_response", fake_local_stream_response)

    agent = cast(Agent, SimpleNamespace(id=12, code="demo"))
    request = ChatCompletionRequest(
        model="demo",
        messages=[Message(role="user", content="Hello")],
        stream=True,
    )

    result = await service.run_local_chat_completion(agent, request, {"conversation_id": "conv-1"})

    assert hasattr(result, "__aiter__")
    assert calls == [(work_id, True)]
