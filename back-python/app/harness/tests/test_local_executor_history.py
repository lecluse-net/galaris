from types import SimpleNamespace
from uuid import uuid4

from app.harness.executor import (
    _conversation_history_prompt_block,
    _previous_conversation_messages,
    _work_is_real_time,
)
from app.agent.contracts import WorkMessageAttachment
from app.harness.work_tool_scope import work_tool_scope
from app.work import WorkMessage
from app.work.models import Work, WorkStatus


def _message(
    message_id: str, text: str, sender_id: str, display_name: str = ""
) -> WorkMessage:
    return WorkMessage(
        external_message_id=message_id,
        text=text,
        timestamp=1_700_000_000,
        sender_external_id=sender_id,
        sender_display_name=display_name or sender_id,
    )


def test_local_openai_history_excludes_current_message_from_prompt() -> None:
    work = SimpleNamespace(
        message_platform="openai",
        data={"conversation_id": "conv-1"},
        objective="Respond to this message : What did I ask?",
        messages=[
            _message("openai-0", "Remember alpha", "user-0", "user"),
            _message("openai-1", "I will remember alpha", "galaris-bot", "assistant"),
            _message("openai-2", "What did I ask?", "user-0", "user"),
        ],
    )

    previous = _previous_conversation_messages(work)
    block = _conversation_history_prompt_block(work, "galaris-bot")

    assert [message.text for message in previous] == [
        "Remember alpha",
        "I will remember alpha",
    ]
    assert "Remember alpha" in block
    assert "I will remember alpha" in block
    assert "What did I ask?" not in block
    assert block.startswith("<conversation_history>\n")
    assert "| assistant]" in block
    assert "| user |" not in block
    assert "| assistant |" not in block


def test_local_messenger_history_excludes_current_message_by_id() -> None:
    work = SimpleNamespace(
        message_platform="matrix",
        data={"id": "current"},
        objective="Current text",
        messages=[
            _message("previous", "Earlier text", "alice", "Alice"),
            _message("current", "Current text", "alice", "Alice"),
        ],
    )

    previous = _previous_conversation_messages(work)
    block = _conversation_history_prompt_block(work, "bot")

    assert [message.external_message_id for message in previous] == ["previous"]
    assert "Earlier text" in block
    assert "Current text" not in block


def test_local_history_keeps_file_only_message_with_canonical_uri() -> None:
    room_id = uuid4()
    file_id = uuid4()
    attachment = WorkMessageAttachment(
        id=file_id,
        uri=f"matrix-primary://!room:test/{file_id}",
        name="rapport.pdf",
        mime="application/pdf",
    )
    work = SimpleNamespace(
        message_platform="matrix",
        data={"id": "current"},
        objective="Current text",
        messages=[
            WorkMessage(
                external_message_id="file-only",
                room_id=room_id,
                attachments=[attachment],
            ),
            _message("current", "Current text", "alice", "Alice"),
        ],
    )

    previous = _previous_conversation_messages(work)
    block = _conversation_history_prompt_block(work, "bot")

    assert [message.external_message_id for message in previous] == ["file-only"]
    assert "[file: rapport.pdf]" in block
    assert f"matrix-primary://!room:test/{file_id}" in block


def test_local_history_is_strictly_bounded_for_multi_tool_runs() -> None:
    messages = [
        _message(f"m{index}", f"message-{index} " + "x" * 1200, "alice", "Alice")
        for index in range(35)
    ]
    work = SimpleNamespace(
        message_platform="matrix",
        data={"id": "current"},
        objective="Current text",
        messages=[*messages, _message("current", "Current text", "alice", "Alice")],
    )

    block = _conversation_history_prompt_block(work, "bot")

    assert "5 older message(s) omitted" in block
    assert "message-4" not in block
    assert "message-5" in block
    assert len(block) < 25_000


def test_executor_tool_scope_uses_plan() -> None:
    work = Work(
        label="Scoped", status=WorkStatus.DISPATCH,
        data={"plan_tools": ["search_web", "work_stop", "work_progress_update"]},
    )
    names = work_tool_scope(work).eager_names
    assert names is not None
    assert "search_web" in names
    assert "work_cancel" in names
    assert "work_stop" not in names
    assert "work_update" in names
    assert "work_progress_update" not in names
    assert "file_write" not in names
    assert "messenger_room_send_message" not in names
    assert "process_start" in names


def test_intermediate_plan_leaf_cannot_access_delivery_tools() -> None:
    work = Work(
        label="Intermediate",
        status=WorkStatus.DISPATCH,
        parent_id=uuid4(),
        data={
            "plan_tools": ["file_write", "messenger_room_send_file"],
            "delivery_policy": "forbidden",
        },
    )

    names = work_tool_scope(work).eager_names

    assert names is not None
    assert "file_write" in names
    assert "messenger_room_send_file" not in names


def test_final_plan_leaf_gets_only_explicit_delivery_tool() -> None:
    work = Work(
        label="Final delivery",
        status=WorkStatus.DISPATCH,
        parent_id=uuid4(),
        data={
            "plan_tools": ["messenger_room_send_file"],
            "delivery_policy": "required",
        },
    )

    names = work_tool_scope(work).eager_names

    assert names is not None
    assert "messenger_room_send_file" in names
    assert "messenger_room_send_message" not in names


def test_delivery_recovery_exposes_exact_recorded_tool_only() -> None:
    work = Work(
        label="Retry final delivery",
        status=WorkStatus.DISPATCH,
        parent_id=uuid4(),
        data={
            "plan_tools": ["messenger_room_send_file"],
            "delivery_policy": "required",
            "delivery_recovery": {"status": "running"},
        },
    )

    names = work_tool_scope(work).eager_names

    assert names == {"messenger_room_send_file"}


def test_scoped_document_mutation_keeps_read_companion() -> None:
    work = Work(
        label="Scoped document",
        status=WorkStatus.DISPATCH,
        parent_id=uuid4(),
        data={"plan_tools": ["file_edit"]},
    )

    names = work_tool_scope(work).eager_names

    assert names is not None
    assert {"file_edit", "file_info", "file_read"} <= names


def test_scoped_mail_send_keeps_memory_contact_lookup_companions() -> None:
    work = Work(
        label="Send Mail",
        status=WorkStatus.DISPATCH,
        parent_id=uuid4(),
        data={"plan_tools": ["mail_send"]},
    )

    names = work_tool_scope(work).eager_names

    assert names is not None
    assert {"mail_send", "file_search", "file_read"} <= names


def test_goal_agent_referrer_keeps_work_run_in_a_scoped_plan() -> None:
    work = Work(
        label="Goal leaf",
        objective="Advance one planned step.",
        status=WorkStatus.DISPATCH,
        parent_id=uuid4(),
        data={
            "plan_tools": ["search_web"],
            "goal_referrer_type": "AGENT",
            "goal_referrer_agent_id": 42,
        },
    )

    names = work_tool_scope(work).eager_names

    assert names is not None
    assert "work_run" in names


def test_only_voice_work_items_enable_real_time_model_settings() -> None:
    assert _work_is_real_time(SimpleNamespace(data={"voice_call": True})) is True
    assert _work_is_real_time(SimpleNamespace(data={"voice_call": False})) is False
    assert _work_is_real_time(SimpleNamespace(data={})) is False
    assert _work_is_real_time(None) is False
