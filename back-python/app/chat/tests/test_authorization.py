from __future__ import annotations

from datetime import datetime, timezone
from io import BytesIO
from unittest.mock import AsyncMock, Mock, call
from uuid import UUID, uuid4

import pytest
from fastapi import HTTPException, Request, UploadFile
from fastapi.routing import APIRoute
from pydantic import ValidationError
from sqlalchemy.ext.asyncio import AsyncSession
from starlette.datastructures import Headers

from app.chat import assertions
from app.chat.assertions import (
    ChatRoomAccessAssertion,
    ChatScopeAssertion,
    InternalFileAccessAssertion,
    InternalRoomAccessAssertion,
)
from app.chat import router as router_module
from app.chat.router import (
    ACCESS,
    CALL,
    IMPERSONATE,
    MANAGE,
    SEND,
    add_call_candidate,
    create_attachment_message,
    create_room_document,
    read_agent_avatar,
    read_message_preview_image,
    read_message_previews,
    read_message_speech,
    read_message_speech_status,
    read_room_commands,
    read_voice_call_status,
    router,
    start_call,
    stop_call,
    transcribe_dictation,
)
from app.chat.schemas import (
    ConversationDocumentCreate,
    MessageCreate,
    RoomCreate,
    WebRtcIceCandidate,
    WebRtcIceCandidateBatch,
    WebRtcOffer,
)
from app.agent import AgentManagementScope, AgentDialogueAssertion
from app.conversation import ConversationDocumentMetadata
from app.messenger import MessageResourcePreview
from core.authorize import AssertionContext
from core.user import UserModel as User


def test_every_route_has_the_expected_privilege_and_resource_assertion() -> None:
    expected = {
        "read_document_conversation_preference": (ACCESS, None),
        "update_document_conversation_preference": (ACCESS, None),
        "read_status": ([ACCESS, "MESSAGING_CONFIG_ACCESS", "MESSAGING_CONFIG_EDIT"], None),
        "read_inbox": (ACCESS, None),
        "read_push_configuration": (ACCESS, None),
        "create_push_subscription": (ACCESS, None),
        "remove_push_subscription": (ACCESS, None),
        "read_frequent_emojis": (ACCESS, None),
        "create_emoji_usage": (ACCESS, None),
        "read_identity_mappings": (ACCESS, None),
        "update_identity_mapping": (ACCESS, None),
        "delete_identity_mapping": (ACCESS, None),
        "read_recipients": (ACCESS, None),
        "read_viewer_agents": (IMPERSONATE, None),
        "read_agent_avatar": (ACCESS, AgentDialogueAssertion),
        "read_agent_profile": (ACCESS, AgentDialogueAssertion),
        "read_room_participants": (ACCESS, ChatScopeAssertion),
        "read_room_active_agents": (ACCESS, None),
        "read_rooms": (ACCESS, ChatScopeAssertion),
        "create_room": (MANAGE, None),
        "read_room": (ACCESS, ChatRoomAccessAssertion),
        "update_room_preferences": (ACCESS, ChatRoomAccessAssertion),
        "update_room_archive": (ACCESS, ChatRoomAccessAssertion),
        "update_room_topic": ("TOPIC_EDIT", ChatRoomAccessAssertion),
        "read_room_commands": (ACCESS, InternalRoomAccessAssertion),
        "read_deep_room": (ACCESS, InternalRoomAccessAssertion),
        "read_deep_events": (ACCESS, InternalRoomAccessAssertion),
        "stop_deep_room_submission": (SEND, InternalRoomAccessAssertion),
        "fork_deep_room_submission": (MANAGE, InternalRoomAccessAssertion),
        "read_messages": (ACCESS, ChatRoomAccessAssertion),
        "open_message_mcp_app": (SEND, InternalRoomAccessAssertion),
        "filter_message_mcp_app": (SEND, InternalRoomAccessAssertion),
        "read_interaction": (ACCESS, InternalRoomAccessAssertion),
        "answer_interaction": (SEND, InternalRoomAccessAssertion),
        "read_message_speech_status": (ACCESS, ChatRoomAccessAssertion),
        "read_message_speech": (ACCESS, ChatRoomAccessAssertion),
        "update_message_topic": ("TOPIC_EDIT", ChatRoomAccessAssertion),
        "read_message_previews": (ACCESS, ChatRoomAccessAssertion),
        "open_message_directory_repository": ("CODE_ACCESS", ChatRoomAccessAssertion),
        "read_message_preview_image": (ACCESS, ChatRoomAccessAssertion),
        "read_message_preview_content": (ACCESS, ChatRoomAccessAssertion),
        "discover_room_repositories": ("CODE_ACCESS", ChatRoomAccessAssertion),
        "open_room_repository": ("CODE_ACCESS", ChatRoomAccessAssertion),
        "read_activity": (ACCESS, ChatRoomAccessAssertion),
        "read_activity_detail": (ACCESS, ChatRoomAccessAssertion),
        "control_response": (SEND, InternalRoomAccessAssertion),
        "read_room_work_items": (["WORK_ACCESS", "WORK_EDIT"], ChatRoomAccessAssertion),
        "read_room_documents": (
            ["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"],
            ChatRoomAccessAssertion,
        ),
        "create_room_document": ("DOCUMENT_EDIT", ChatRoomAccessAssertion),
        "read_room_processes": (
            ["PROCESS_READ", "PROCESS_LAUNCH", "PROCESS_ADMIN"],
            ChatRoomAccessAssertion,
        ),
        "create_message": (SEND, InternalRoomAccessAssertion),
        "poll_desktop_screen": (SEND, None),
        "disconnect_desktop_screen": (SEND, None),
        "complete_desktop_screen": (SEND, None),
        "get_private_draft": (SEND, InternalRoomAccessAssertion),
        "save_private_draft": (SEND, InternalRoomAccessAssertion),
        "upload_private_draft_file": (SEND, InternalRoomAccessAssertion),
        "discard_private_draft_file": (SEND, InternalRoomAccessAssertion),
        "transcribe_dictation": (SEND, InternalRoomAccessAssertion),
        "create_attachment_message": (SEND, InternalRoomAccessAssertion),
        "mark_read": (ACCESS, ChatRoomAccessAssertion),
        "set_muted": (ACCESS, ChatRoomAccessAssertion),
        "download_file": (ACCESS, ChatRoomAccessAssertion),
        "rename_chat_attachment": (SEND, InternalRoomAccessAssertion),
        "read_voice_call_status": (CALL, None),
        "start_call": (CALL, None),
        "read_active_call": (CALL, None),
        "add_call_candidate": (CALL, None),
        "stop_call": (CALL, None),
    }
    routes = {
        route.endpoint.__name__: route
        for route in router.routes
        if isinstance(route, APIRoute)
    }

    assert set(routes) == set(expected)
    for name, (privilege, assertion) in expected.items():
        metadata = getattr(routes[name].endpoint, "_authorize_meta")
        expected_privileges = privilege if isinstance(privilege, list) else [privilege]
        assert metadata["privileges"] == expected_privileges
        assert metadata["assertion"] is assertion


def test_private_file_previews_are_limited_to_agent_messages() -> None:
    document_id = uuid4()
    inbound = Mock(
        text=f"See console://private/report.html and document://{document_id}",
        direction="inbound",
        resource_uris=[],
    )
    outbound = Mock(
        text=f"See console://private/report.html and document://{document_id}",
        direction="outbound",
        resource_uris=[],
    )

    assert router_module._message_preview_references(inbound) == (
        f"document://{document_id}",
    )
    assert router_module._message_preview_references(outbound) == (
        "console://private/report.html",
        f"document://{document_id}",
    )
    assert router_module._message_preview_content_references(inbound) == ()
    assert router_module._message_preview_content_references(outbound) == (
        "console://private/report.html",
    )

    # Only an explicitly attached URI can expose an inbound provider file.
    inbound.resource_uris = ["file://synthetic-image"]
    assert router_module._message_preview_references(inbound) == (
        "file://synthetic-image", f"document://{document_id}",
    )
    assert router_module._message_preview_content_references(inbound) == ("file://synthetic-image",)
    attachment = f"document://{document_id}/attachments/{uuid4()}"
    inbound.resource_uris = [attachment]
    assert router_module._message_preview_content_references(inbound) == (attachment,)


def test_resource_only_messages_are_valid_but_empty_messages_are_not():
    reference = "document://00000000-0000-4000-8000-000000000001"
    assert MessageCreate(client_message_id=uuid4(), resource_uris=[reference]).text == ""
    with pytest.raises(ValidationError):
        MessageCreate(client_message_id=uuid4(), text="  ")


@pytest.mark.asyncio
async def test_room_document_creation_uses_the_room_agent_and_returns_reference(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    room_id = uuid4()
    document_id = uuid4()
    created_at = datetime.now(timezone.utc)
    create = AsyncMock(
        return_value=ConversationDocumentMetadata(
            id=document_id,
            title="Chat draft",
            revision=1,
            updated_at=created_at,
        )
    )
    monkeypatch.setattr(router_module, "_user_id", AsyncMock(return_value=17))
    monkeypatch.setattr(
        router_module,
        "get_chat_room",
        AsyncMock(return_value=Mock(agent_id=9)),
    )
    monkeypatch.setattr(router_module, "create_conversation_room_document", create)

    result = await create_room_document(
        room_id,
        ConversationDocumentCreate(title="Chat draft"),
    )

    create.assert_awaited_once_with(room_id, 9, "Chat draft")
    assert result.id == document_id
    assert result.uri == f"document://{document_id}"
    assert result.updated_at == created_at


@pytest.mark.asyncio
@pytest.mark.parametrize("case,status", [("valid", None), ("missing", 404), ("unreferenced", 404), ("file", 404), ("denied", 403), ("not_git", 422)])
async def test_directory_editor_open_requires_a_referenced_directory_and_preserves_repository_access(monkeypatch, case, status):
    from app.code import WorkspaceInfo
    room_id, message_id = uuid4(), uuid4()
    uri = "console://synthetic-project/"
    monkeypatch.setattr(router_module, "_user_id", AsyncMock(return_value=17))
    monkeypatch.setattr(router_module, "get_chat_room", AsyncMock(return_value=Mock(agent_id=9)))
    monkeypatch.setattr(router_module, "get_chat_message", AsyncMock(return_value=None if case == "missing" else
        Mock(text="No directory reference" if case == "unreferenced" else uri, direction="outbound", resource_uris=[])))
    monkeypatch.setattr(router_module, "preview_reference", AsyncMock(return_value=MessageResourcePreview(
        uri=uri, kind="file", title="Synthetic project", metadata={"is_collection": case != "file"},
    )))
    result = WorkspaceInfo(id=uuid4(), uri="galaris://code/synthetic", label="Synthetic project",
                           mode="edit", branch="main", head=None)
    resolve = AsyncMock(return_value=result)
    if case == "denied":
        resolve.side_effect = PermissionError("Synthetic denial")
    if case == "not_git":
        resolve.side_effect = ValueError("Synthetic non-Git directory")
    monkeypatch.setattr(router_module, "human_directory_repository", resolve)
    if status is None:
        assert await router_module.open_message_directory_repository(room_id, message_id, uri) == result
        resolve.assert_awaited_once_with(uri, 9, 17, room_id)
    else:
        with pytest.raises(HTTPException) as exc:
            await router_module.open_message_directory_repository(room_id, message_id, uri)
        assert exc.value.status_code == status
        if status == 404:
            resolve.assert_not_awaited()


@pytest.mark.asyncio
async def test_external_html_thumbnail_is_scheduled_after_preview_listing(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    room_id = uuid4()
    message_id = uuid4()
    url = "https://example.com/page"
    preview = MessageResourcePreview(
        uri=url,
        kind="web",
        title="Example",
        media_type="text/html",
        image_available=True,
        open_mode="external",
        external_url=url,
    )
    schedule = Mock()
    monkeypatch.setattr(router_module, "_user_id", AsyncMock(return_value=17))
    monkeypatch.setattr(
        router_module,
        "get_chat_message",
        AsyncMock(return_value=Mock(text=url, direction="outbound", resource_uris=[])),
    )
    monkeypatch.setattr(
        router_module,
        "get_chat_room",
        AsyncMock(return_value=Mock(agent_id=9)),
    )
    monkeypatch.setattr(
        router_module,
        "preview_references",
        AsyncMock(return_value=[preview]),
    )
    monkeypatch.setattr(router_module, "schedule_public_page_thumbnail", schedule)
    monkeypatch.setattr(router_module, "read_cached_page_metadata", AsyncMock(return_value=Mock(title="Example", description="Shared site description", site_name="Publisher")))

    result = await read_message_previews(room_id, message_id, None)

    assert result == [preview]
    assert result[0].description == "Shared site description"
    assert result[0].subtitle == "Publisher"
    schedule.assert_called_once_with(agent_id=9, url=url)


@pytest.mark.asyncio
async def test_private_html_thumbnail_is_scheduled_after_preview_listing(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    room_id = uuid4()
    message_id = uuid4()
    uri = "console://reports/private.html"
    preview = MessageResourcePreview(
        uri=uri,
        kind="file",
        title="Private",
        media_type="text/html",
        image_available=True,
        download_available=True,
    )
    schedule = Mock()
    monkeypatch.setattr(router_module, "_user_id", AsyncMock(return_value=17))
    monkeypatch.setattr(
        router_module,
        "get_chat_message",
        AsyncMock(return_value=Mock(text=uri, direction="outbound", resource_uris=[])),
    )
    monkeypatch.setattr(
        router_module,
        "get_chat_room",
        AsyncMock(return_value=Mock(agent_id=9)),
    )
    monkeypatch.setattr(
        router_module,
        "preview_references",
        AsyncMock(return_value=[preview]),
    )
    monkeypatch.setattr(router_module, "schedule_html_thumbnail", schedule)

    result = await read_message_previews(room_id, message_id, None)

    assert result == [preview]
    schedule.assert_called_once_with(agent_id=9, uri=uri)


@pytest.mark.asyncio
async def test_external_html_image_endpoint_reads_only_the_generated_cache(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    room_id = uuid4()
    message_id = uuid4()
    url = "https://example.com/page"
    preview = MessageResourcePreview(
        uri=url,
        kind="web",
        title="Example",
        media_type="text/html",
        image_available=True,
        open_mode="external",
        external_url=url,
    )
    cached = AsyncMock(return_value=(b"jpeg", "image/jpeg"))
    proxy = AsyncMock()
    monkeypatch.setattr(router_module, "_user_id", AsyncMock(return_value=17))
    monkeypatch.setattr(
        router_module,
        "get_chat_message",
        AsyncMock(return_value=Mock(text=url, direction="outbound", resource_uris=[])),
    )
    monkeypatch.setattr(
        router_module,
        "get_chat_room",
        AsyncMock(return_value=Mock(agent_id=9)),
    )
    monkeypatch.setattr(
        router_module,
        "preview_reference",
        AsyncMock(return_value=preview),
    )
    monkeypatch.setattr(router_module, "read_cached_thumbnail", cached)
    monkeypatch.setattr(router_module, "preview_image", proxy)

    response = await read_message_preview_image(room_id, message_id, url, None)

    assert response.body == b"jpeg"
    cached.assert_awaited_once_with(reference=url)
    proxy.assert_not_awaited()


@pytest.mark.asyncio
async def test_agent_avatar_is_limited_to_visible_internal_agents(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    get_avatar = AsyncMock(return_value=b"\x89PNG\r\n\x1a\ncontent")
    monkeypatch.setattr(router_module, "internal_agent_avatar", get_avatar)

    response = await read_agent_avatar(7)

    assert response.media_type == "image/png"
    assert response.body.startswith(b"\x89PNG")
    get_avatar.assert_awaited_once_with(7)


def test_room_creation_rejects_participant_fields() -> None:
    with pytest.raises(ValidationError):
        RoomCreate.model_validate({"agent_id": 7, "member_user_ids": [19]})


def test_room_creation_accepts_complete_preferences_and_keeps_legacy_defaults() -> None:
    topic_id = uuid4()

    complete = RoomCreate.model_validate(
        {
            "agent_id": 7,
            "label": "  Projet confidentiel  ",
            "topic_id": str(topic_id),
            "show_last_message": False,
        }
    )
    legacy = RoomCreate.model_validate({"agent_id": 7})

    assert complete.label == "Projet confidentiel"
    assert complete.topic_id == topic_id
    assert complete.show_last_message is False
    assert legacy.label is None
    assert legacy.topic_id is None
    assert legacy.show_last_message is True


def test_room_creation_rejects_an_empty_explicit_label() -> None:
    with pytest.raises(ValidationError):
        RoomCreate.model_validate({"agent_id": 7, "label": "   "})


@pytest.mark.asyncio
async def test_room_creation_rejects_topic_without_topic_edit(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    scope = Mock()
    scope.allows.return_value = True
    monkeypatch.setattr(router_module, "_require_enabled", Mock())
    monkeypatch.setattr(
        router_module,
        "current_dialogue_scope",
        AsyncMock(return_value=scope),
    )
    monkeypatch.setattr(
        router_module.user_service,
        "get_current_user",
        AsyncMock(return_value=Mock()),
    )
    monkeypatch.setattr(router_module, "get_db", Mock(return_value=Mock()))
    monkeypatch.setattr(
        router_module,
        "check_privilege",
        AsyncMock(return_value=False),
    )

    with pytest.raises(HTTPException) as exc_info:
        await router_module.create_room(
            RoomCreate(agent_id=7, label="Privée", topic_id=uuid4())
        )

    assert exc_info.value.status_code == 403


@pytest.mark.asyncio
async def test_room_creation_forwards_all_preferences_atomically(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    topic_id = uuid4()
    created_room = Mock()
    scope = Mock()
    scope.allows.return_value = True
    create_internal_room = AsyncMock(return_value=created_room)
    validate_topic = AsyncMock()
    monkeypatch.setattr(router_module, "_require_enabled", Mock())
    monkeypatch.setattr(
        router_module,
        "current_dialogue_scope",
        AsyncMock(return_value=scope),
    )
    monkeypatch.setattr(
        router_module.user_service,
        "get_current_user",
        AsyncMock(return_value=Mock()),
    )
    monkeypatch.setattr(router_module, "get_db", Mock(return_value=Mock()))
    monkeypatch.setattr(
        router_module,
        "check_privilege",
        AsyncMock(return_value=True),
    )
    monkeypatch.setattr(router_module, "_validate_topic", validate_topic)
    monkeypatch.setattr(router_module, "_user_id", AsyncMock(return_value=17))
    monkeypatch.setattr(router_module, "create_internal_room", create_internal_room)
    monkeypatch.setattr(router_module, "_room_for_scope", lambda room, _scope: room)

    result = await router_module.create_room(
        RoomCreate(
            agent_id=7,
            label="Projet privé",
            topic_id=topic_id,
            show_last_message=False,
        )
    )

    assert result is created_room
    validate_topic.assert_awaited_once_with(topic_id)
    create_internal_room.assert_awaited_once_with(
        actor_user_id=17,
        agent_id=7,
        label="Projet privé",
        topic_id=topic_id,
        show_last_message=False,
    )


def test_message_create_rejects_unknown_reasoning_effort() -> None:
    with pytest.raises(ValidationError):
        MessageCreate.model_validate(
            {
                "client_message_id": str(uuid4()),
                "text": "@work Analyse ce rapport",
                "reasoning_effort_override": "extreme",
            }
        )


@pytest.mark.parametrize("invalid", [
    {"revision": -1},
    {"surface": "unknown"},
    {"selection": {"start": 9, "end": 2, "text": "reversed"}},
    {"viewport": {"start": 0, "end": 6001, "text": "x" * 6001}},
    {"cursor": {"offset": -1, "before": "", "after": ""}},
    {"cursor": {"offset": 0, "before": "", "after": "x" * 161}},
])
def test_message_rejects_invalid_or_unbounded_document_attention(invalid: dict[str, object]) -> None:
    with pytest.raises(ValidationError):
        MessageCreate.model_validate({
            "client_message_id": str(uuid4()), "text": "Review this passage",
            "displayed_document_id": str(uuid4()),
            "document_focus": {"revision": 3, "surface": "rendered", **invalid},
        })


def test_message_rejects_an_oversized_process_editor_snapshot() -> None:
    with pytest.raises(ValidationError, match="process_editor_context.diagram"):
        MessageCreate.model_validate({
            "client_message_id": str(uuid4()), "text": "Review the process",
            "process_editor_context": {
                "title": "Draft", "description": "", "scope_path": [],
                "diagram_format": "graph", "diagram": "x" * 24_001,
            },
        })


@pytest.mark.asyncio
@pytest.mark.parametrize(("process_editor", "document_editor", "privileged", "readable", "expected"), [
    (False, False, True, True, None),
    (True, False, False, True, None),
    (True, False, True, False, "process"),
    (False, True, False, True, None),
    (False, True, True, False, None),
    (False, True, True, True, "document"),
])
async def test_editor_tools_require_the_sending_role_and_the_document_room(
    monkeypatch: pytest.MonkeyPatch, process_editor: bool, document_editor: bool,
    privileged: bool, readable: bool, expected: str | None,
) -> None:
    monkeypatch.setattr(router_module.user_service, "get_current_user", AsyncMock(return_value=Mock(id=17)))
    monkeypatch.setattr(router_module, "get_db", Mock())
    privilege = AsyncMock(return_value=privileged)
    monkeypatch.setattr(router_module, "check_privilege", privilege)
    monkeypatch.setattr(router_module, "get_internal_room", AsyncMock(return_value=Mock(agent_id=9)))
    monkeypatch.setattr(router_module, "current_management_scope", AsyncMock())
    agents = AsyncMock(return_value=(9,) if readable else ())
    monkeypatch.setattr(router_module, "document_conversation_agents", agents)
    document_id = None if process_editor else uuid4()

    actual = await router_module._editor_tool_surface(
        uuid4(), process_editor=process_editor, document_editor=document_editor, document_id=document_id,
    )

    assert actual == expected
    if process_editor or document_editor:
        assert privilege.await_args.args[1] == (
            ["PROCESS_EDIT", "PROCESS_ADMIN"] if process_editor else ["DOCUMENT_EDIT", "DOCUMENT_ADMIN"]
        )
    assert agents.await_count == int(document_editor and privileged)


@pytest.mark.parametrize(
    ("requested", "expected"),
    [("minimal", "low"), ("max", "max")],
)
def test_message_create_normalizes_supported_reasoning_effort(
    requested: str,
    expected: str,
) -> None:
    message = MessageCreate.model_validate(
        {
            "client_message_id": str(uuid4()),
            "text": "@work Analyse ce rapport",
            "reasoning_effort_override": requested,
        }
    )

    assert message.reasoning_effort_override == expected


@pytest.mark.asyncio
@pytest.mark.parametrize("kind", ["direct", "group"])
@pytest.mark.parametrize(
    ("driver", "expected"),
    [
        (
            "internal",
            ["work", "exec", "plan", "standard", "high", "effort", "approve"],
        ),
        ("hermes", ["work", "standard", "high", "effort", "approve"]),
    ],
)
async def test_room_commands_follow_the_selected_agent_driver(
    monkeypatch: pytest.MonkeyPatch,
    driver: str,
    expected: list[str],
    kind: str,
) -> None:
    room_id = uuid4()
    monkeypatch.setattr(router_module, "_user_id", AsyncMock(return_value=17))
    monkeypatch.setattr(
        router_module,
        "get_internal_room",
        AsyncMock(return_value=Mock(agent_id=7, kind=kind)),
    )
    monkeypatch.setattr(
        router_module,
        "get_agent_chat_directives",
        AsyncMock(
            return_value=(
                (
                    "work",
                    "exec",
                    "plan",
                    "standard",
                    "high",
                    "effort",
                    "approve",
                )
                if driver == "internal"
                else ("work", "standard", "high", "effort", "approve")
            )
        ),
    )

    result = await read_room_commands(room_id)

    assert result.commands == (expected + ["deep"] if kind == "direct" else expected)


@pytest.mark.asyncio
@pytest.mark.parametrize("displayed_document_id", [None, uuid4()])
async def test_attachment_message_publishes_all_uploaded_files_together(
    monkeypatch: pytest.MonkeyPatch,
    displayed_document_id: UUID | None,
) -> None:
    from app.messenger.contracts import DocumentFocus, ProcessEditorContext

    focus = DocumentFocus(revision=7, surface="rendered")
    process_context = ProcessEditorContext(
        title="Draft", description="", scope_path=[], diagram_format="graph", diagram="{}",
        selected_node_id="review",
    ) if displayed_document_id is None else None
    room_id = uuid4()
    client_message_id = uuid4()
    uploads = [
        UploadFile(file=BytesIO(b"one"), filename="one.txt"),
        UploadFile(file=BytesIO(b"second"), filename="second.pdf"),
    ]
    store_upload = AsyncMock(
        side_effect=[
            (Mock(), 3, "text/plain"),
            (Mock(), 6, "application/pdf"),
        ]
    )
    publish = AsyncMock(return_value=Mock())
    monkeypatch.setattr(router_module, "_require_enabled", Mock())
    monkeypatch.setattr(router_module, "_validate_topic", AsyncMock())
    monkeypatch.setattr(router_module, "_user_id", AsyncMock(return_value=17))
    monkeypatch.setattr(
        router_module,
        "get_internal_room",
        AsyncMock(return_value=Mock(agent_active=True)),
    )
    monkeypatch.setattr(router_module.storage, "store_upload", store_upload)
    monkeypatch.setattr(router_module, "publish_internal_message", publish)
    editor_surface = AsyncMock(return_value="process" if process_context else None)
    monkeypatch.setattr(router_module, "_editor_tool_surface", editor_surface)

    result = await create_attachment_message(
        room_id,
        uploads,
        client_message_id,
        "Documents",
        None,
        None,
        None,
        True,
        displayed_document_id,
        None,
        "fr",
        focus,
        process_editor_context=process_context,
        draft_file_keys=[],
        draft_revision=None,
    )

    assert result is publish.return_value
    assert publish.await_args.kwargs["language"] == "fr"
    assert publish.await_args.kwargs["document_focus"] == focus
    assert publish.await_args.kwargs["process_editor_context"] == process_context
    assert publish.await_args.kwargs["editor_tool_surface"] == editor_surface.return_value
    assert store_upload.await_count == 2
    attachments = publish.await_args.kwargs["attachments"]
    assert [attachment.name for attachment in attachments] == [
        "one.txt",
        "second.pdf",
    ]
    assert [attachment.size for attachment in attachments] == [3, 6]
    assert publish.await_args.kwargs["text"] == "Documents"
    assert publish.await_args.kwargs["work_requested"] is True
    assert publish.await_args.kwargs["displayed_document_id"] == displayed_document_id


@pytest.mark.asyncio
async def test_attachment_message_discards_files_when_a_later_upload_fails(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    uploads = [
        UploadFile(file=BytesIO(b"one"), filename="one.txt"),
        UploadFile(file=BytesIO(b"bad"), filename="bad.svg"),
    ]
    store_upload = AsyncMock(
        side_effect=[
            (Mock(), 3, "text/plain"),
            router_module.storage.AttachmentStorageError("not accepted"),
        ]
    )
    discard = AsyncMock()
    monkeypatch.setattr(router_module, "_require_enabled", Mock())
    monkeypatch.setattr(router_module, "_validate_topic", AsyncMock())
    monkeypatch.setattr(router_module, "_user_id", AsyncMock(return_value=17))
    monkeypatch.setattr(
        router_module,
        "get_internal_room",
        AsyncMock(return_value=Mock(agent_active=True)),
    )
    monkeypatch.setattr(router_module.storage, "store_upload", store_upload)
    monkeypatch.setattr(router_module.storage, "discard", discard)

    with pytest.raises(HTTPException) as raised:
        await create_attachment_message(
            uuid4(),
            uploads,
            uuid4(),
            "",
            None,
            None,
            None,
            displayed_repository_id=None,
            draft_file_keys=[],
            draft_revision=None,
        )

    assert raised.value.status_code == 422
    assert raised.value.detail == "not accepted"
    first_file_id = store_upload.await_args_list[0].args[1]
    discard.assert_awaited_once_with(first_file_id)


@pytest.mark.asyncio
async def test_attachment_message_reports_oversized_upload_as_413(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    limit = 16_000_000
    monkeypatch.setattr(router_module, "_require_enabled", Mock())
    monkeypatch.setattr(router_module, "_validate_topic", AsyncMock())
    monkeypatch.setattr(router_module, "_user_id", AsyncMock(return_value=17))
    monkeypatch.setattr(
        router_module,
        "get_internal_room",
        AsyncMock(return_value=Mock(agent_active=True)),
    )
    monkeypatch.setattr(
        router_module.storage,
        "store_upload",
        AsyncMock(side_effect=router_module.storage.AttachmentTooLargeError(limit)),
    )

    with pytest.raises(HTTPException) as raised:
        await create_attachment_message(
            uuid4(),
            [UploadFile(file=BytesIO(b"video"), filename="recording.mkv")],
            uuid4(),
            "",
            None,
            None,
            None,
            displayed_repository_id=None,
            draft_file_keys=[],
            draft_revision=None,
        )

    assert raised.value.status_code == 413
    assert str(limit) in str(raised.value.detail)


@pytest.mark.asyncio
async def test_dictation_transcribes_transient_audio_for_room_agent(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    room_id = uuid4()
    transcribe = AsyncMock(return_value="Bonjour tout le monde")
    monkeypatch.setattr(router_module, "_require_enabled", Mock())
    monkeypatch.setattr(router_module, "_user_id", AsyncMock(return_value=17))
    monkeypatch.setattr(
        router_module,
        "get_internal_room",
        AsyncMock(return_value=Mock(agent_active=True, agent_id=9)),
    )
    monkeypatch.setattr(router_module, "transcribe_voice_audio", transcribe)
    upload = UploadFile(
        file=BytesIO(b"short-lived-audio"),
        filename="dictation.webm",
        headers=Headers({"content-type": "audio/webm;codecs=opus"}),
    )

    result = await transcribe_dictation(room_id, upload, "fr-FR")

    assert result.text == "Bonjour tout le monde"
    transcribe.assert_awaited_once_with(
        b"short-lived-audio",
        filename="dictation.webm",
        mime_type="audio/webm",
        language="fr-FR",
        agent_id=9,
    )


@pytest.mark.asyncio
async def test_message_speech_status_lists_only_message_authors_with_a_voice(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    room_id = uuid4()
    available = AsyncMock(side_effect=[True, False])
    authors = AsyncMock(return_value=[9, 12])
    monkeypatch.setattr(router_module, "_user_id", AsyncMock(return_value=17))
    monkeypatch.setattr(
        router_module,
        "current_dialogue_scope",
        AsyncMock(return_value=AgentManagementScope(17, frozenset({9, 12}))),
    )
    monkeypatch.setattr(
        router_module,
        "list_chat_message_agent_ids",
        authors,
    )
    monkeypatch.setattr(router_module, "agent_voice_synthesis_available", available)

    result = await read_message_speech_status(room_id, None)

    assert result.available_agent_ids == [9]
    authors.assert_awaited_once_with(17, room_id, agent_id=None)
    assert available.await_args_list == [call(9), call(12)]


@pytest.mark.asyncio
async def test_voice_call_status_uses_the_room_agent_capability(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    room_id = uuid4()
    capability = AsyncMock(return_value=True)
    monkeypatch.setattr(router_module, "_user_id", AsyncMock(return_value=17))
    monkeypatch.setattr(
        router_module,
        "get_internal_room",
        AsyncMock(return_value=Mock(agent_active=True, agent_id=9)),
    )
    monkeypatch.setattr(router_module, "browser_call_network_available", Mock(return_value=True))
    monkeypatch.setattr(
        router_module,
        "browser_ice_servers",
        Mock(
            return_value=(
                Mock(
                    urls=("turn:turn.example.test:3478",),
                    username="1600:galaris:user:17",
                    credential="credential",
                ),
            )
        ),
    )
    monkeypatch.setattr(router_module, "agent_voice_call_available", capability)

    result = await read_voice_call_status(room_id)

    assert result.available is True
    assert result.ice_servers[0].urls == ["turn:turn.example.test:3478"]
    assert result.ice_servers[0].username == "1600:galaris:user:17"
    capability.assert_awaited_once_with(9)


@pytest.mark.asyncio
async def test_start_call_rejects_an_agent_without_a_complete_voice_pipeline(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    transport = Mock()
    monkeypatch.setattr(router_module, "_require_enabled", Mock())
    monkeypatch.setattr(router_module, "_user_id", AsyncMock(return_value=17))
    monkeypatch.setattr(
        router_module,
        "get_internal_room",
        AsyncMock(return_value=Mock(agent_active=True, agent_id=9)),
    )
    monkeypatch.setattr(
        router_module,
        "agent_voice_call_available",
        AsyncMock(return_value=False),
    )
    monkeypatch.setattr(router_module, "BrowserCallTransport", transport)

    with pytest.raises(HTTPException) as raised:
        await start_call(uuid4(), WebRtcOffer(sdp="offer", language="fr"))

    assert raised.value.status_code == 503
    assert raised.value.detail == "Agent voice calling is not configured."
    transport.assert_not_called()


@pytest.mark.asyncio
async def test_start_call_rejects_an_answer_without_a_production_relay(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    room_id = uuid4()
    room = Mock(
        id=room_id,
        agent_active=True,
        agent_id=9,
        connection_id=12,
        external_id="chat:direct:17:9",
    )
    transport = Mock()
    transport.accept_offer = AsyncMock(
        return_value=(
            "v=0\r\na=candidate:1 1 UDP 1 172.20.0.2 5000 typ host\r\n",
            "answer",
        )
    )
    transport.leave = AsyncMock()
    transport_factory = Mock(return_value=transport)
    manager = Mock()
    monkeypatch.setattr(router_module, "_require_enabled", Mock())
    monkeypatch.setattr(router_module, "_user_id", AsyncMock(return_value=17))
    monkeypatch.setattr(
        router_module,
        "get_internal_room",
        AsyncMock(return_value=room),
    )
    monkeypatch.setattr(
        router_module,
        "browser_call_network_available",
        Mock(return_value=True),
    )
    monkeypatch.setattr(
        router_module,
        "browser_answer_network_available",
        Mock(return_value=False),
    )
    monkeypatch.setattr(
        router_module,
        "browser_rtc_configuration",
        Mock(return_value=Mock()),
    )
    monkeypatch.setattr(
        router_module,
        "agent_voice_call_available",
        AsyncMock(return_value=True),
    )
    monkeypatch.setattr(router_module, "BrowserCallTransport", transport_factory)
    monkeypatch.setattr(router_module, "voice_call_manager", manager)

    with pytest.raises(HTTPException) as raised:
        await start_call(room_id, WebRtcOffer(sdp="offer", language="fr"))

    assert raised.value.status_code == 503
    assert raised.value.detail == "The voice relay is temporarily unavailable."
    transport.leave.assert_awaited_once_with(transport)
    manager.start_agent_call.assert_not_called()


@pytest.mark.asyncio
async def test_stop_call_is_idempotent_after_the_peer_closed_first(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    room_id = uuid4()
    manager = Mock()
    manager.active_calls.return_value = []
    manager.request_stop_call = AsyncMock()
    monkeypatch.setattr(router_module, "_user_id", AsyncMock(return_value=17))
    monkeypatch.setattr(
        router_module,
        "get_internal_room",
        AsyncMock(
            return_value=Mock(
                agent_id=9,
                connection_id=12,
                external_id="chat:direct:17:9",
            )
        ),
    )
    monkeypatch.setattr(router_module, "voice_call_manager", manager)

    result = await stop_call(room_id, "voice-9-12-closed")

    assert result.ok is True
    manager.request_stop_call.assert_not_awaited()


@pytest.mark.asyncio
@pytest.mark.parametrize("batched", [False, True])
async def test_call_candidate_is_applied_only_to_the_matching_internal_call(
    monkeypatch: pytest.MonkeyPatch,
    batched: bool,
) -> None:
    room_id = uuid4()
    room = Mock(
        agent_id=9,
        connection_id=12,
        external_id="chat:direct:17:9",
    )
    info = Mock(
        call_id="voice-9-12-mobile",
        connection_id=12,
        room_id="chat:direct:17:9",
    )
    transport = Mock(spec=router_module.BrowserCallTransport)
    transport.add_remote_candidate = AsyncMock()
    manager = Mock()
    manager.active_calls.return_value = [info]
    manager.active_transport.return_value = transport
    monkeypatch.setattr(router_module, "_user_id", AsyncMock(return_value=17))
    monkeypatch.setattr(
        router_module,
        "get_internal_room",
        AsyncMock(return_value=room),
    )
    monkeypatch.setattr(router_module, "voice_call_manager", manager)

    candidate = WebRtcIceCandidate(
        candidate="candidate:1 1 udp 1 192.0.2.10 50000 typ host",
        sdp_mid="0",
        sdp_m_line_index=0,
    )
    result = await add_call_candidate(
        room_id,
        "voice-9-12-mobile",
        WebRtcIceCandidateBatch(candidates=[candidate, WebRtcIceCandidate()]) if batched else candidate,
    )

    assert result.ok is True
    expected = [call(candidate.candidate, sdp_mid="0", sdp_m_line_index=0)]
    if batched:
        expected.append(call(None, sdp_mid=None, sdp_m_line_index=None))
    assert transport.add_remote_candidate.await_args_list == expected

    info.room_id = "another-room"
    with pytest.raises(HTTPException) as raised:
        await add_call_candidate(
            room_id, "voice-9-12-mobile",
            WebRtcIceCandidateBatch(candidates=[candidate]) if batched else candidate,
        )
    assert raised.value.status_code == 404
    assert transport.add_remote_candidate.await_args_list == expected


@pytest.mark.parametrize("size", [0, 51])
def test_call_candidate_batches_are_bounded(size: int) -> None:
    with pytest.raises(ValidationError):
        WebRtcIceCandidateBatch(candidates=[WebRtcIceCandidate()] * size)


@pytest.mark.asyncio
async def test_message_speech_streams_prepared_audio_for_the_author_agent(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    room_id = uuid4()
    message_id = uuid4()
    synthesize = AsyncMock(return_value=b"ID3-generated-audio")
    monkeypatch.setattr(router_module, "_user_id", AsyncMock(return_value=17))
    monkeypatch.setattr(
        router_module,
        "current_dialogue_scope",
        AsyncMock(return_value=AgentManagementScope(17, frozenset({12}))),
    )
    monkeypatch.setattr(
        router_module,
        "get_chat_message",
        AsyncMock(
            return_value=Mock(
                text="  Bonjour **Nicolas** 😀  ",
                sender=Mock(is_ai=True, agent_id=12),
            )
        ),
    )
    monkeypatch.setattr(router_module, "synthesize_agent_message", synthesize)

    response = await read_message_speech(room_id, message_id, None, "fr-FR")
    chunks = [chunk async for chunk in response.body_iterator]

    assert response.media_type == "audio/mpeg"
    assert b"".join(chunks) == b"ID3-generated-audio"
    assert response.headers["cache-control"] == "private, no-store"
    synthesize.assert_awaited_once_with(12, "Bonjour **Nicolas** 😀", language="fr-FR")


@pytest.mark.asyncio
async def test_message_speech_rejects_a_human_authored_message(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr(router_module, "_user_id", AsyncMock(return_value=17))
    monkeypatch.setattr(
        router_module,
        "get_chat_message",
        AsyncMock(
            return_value=Mock(
                text="Message humain",
                sender=Mock(is_ai=False, agent_id=None),
            )
        ),
    )
    synthesize = AsyncMock()
    monkeypatch.setattr(router_module, "synthesize_agent_message", synthesize)

    with pytest.raises(HTTPException) as raised:
        await read_message_speech(uuid4(), uuid4(), None, "fr")

    assert raised.value.status_code == 422
    assert raised.value.detail == (
        "Only messages authored by a configured agent can be synthesized."
    )
    synthesize.assert_not_awaited()


@pytest.mark.asyncio
async def test_dictation_reports_missing_transcription_profile_as_503(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr(router_module, "_require_enabled", Mock())
    monkeypatch.setattr(router_module, "_user_id", AsyncMock(return_value=17))
    monkeypatch.setattr(
        router_module,
        "get_internal_room",
        AsyncMock(return_value=Mock(agent_active=True, agent_id=9)),
    )
    monkeypatch.setattr(
        router_module,
        "transcribe_voice_audio",
        AsyncMock(side_effect=router_module.VoiceTranscriptionUnavailable()),
    )
    upload = UploadFile(
        file=BytesIO(b"audio"),
        filename="dictation.ogg",
        headers=Headers({"content-type": "audio/ogg"}),
    )

    with pytest.raises(HTTPException) as raised:
        await transcribe_dictation(uuid4(), upload, "fr")

    assert raised.value.status_code == 503
    assert raised.value.detail == "Voice transcription is not configured."


@pytest.mark.asyncio
async def test_dictation_rejects_unsupported_audio_type(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr(router_module, "_require_enabled", Mock())
    monkeypatch.setattr(router_module, "_user_id", AsyncMock(return_value=17))
    monkeypatch.setattr(
        router_module,
        "get_internal_room",
        AsyncMock(return_value=Mock(agent_active=True, agent_id=9)),
    )
    upload = UploadFile(
        file=BytesIO(b"not-audio"),
        filename="dictation.txt",
        headers=Headers({"content-type": "text/plain"}),
    )

    with pytest.raises(HTTPException) as raised:
        await transcribe_dictation(uuid4(), upload, "fr")

    assert raised.value.status_code == 415


@pytest.mark.asyncio
async def test_control_conflict_returns_a_localized_serializable_http_error(monkeypatch):
    import json
    from app.chat.schemas import ConversationControlCommand
    from app.conversation import ConversationControlConflict

    monkeypatch.setattr(router_module, "_require_enabled", Mock())
    monkeypatch.setattr(router_module, "control_round", AsyncMock(
        side_effect=ConversationControlConflict("The attempt changed", code="attempt_changed"),
    ))
    translate = AsyncMock(return_value="La tentative a changé.")
    monkeypatch.setattr(router_module, "tr", translate)
    with pytest.raises(HTTPException) as raised:
        await router_module.control_response(uuid4(), uuid4(), ConversationControlCommand(action="stop", expected_attempt=1))
    assert raised.value.status_code == 409
    assert raised.value.detail == "La tentative a changé."
    assert json.loads(json.dumps({"detail": raised.value.detail}))["detail"] == "La tentative a changé."
    translate.assert_awaited_once_with("conversation.control.attempt_changed")


def _context(*, room_id: object, file_id: object | None = None) -> AssertionContext:
    path_params = {"room_id": room_id}
    if file_id is not None:
        path_params["file_id"] = file_id
    request = Request(
        {
            "type": "http",
            "method": "GET",
            "path": "/",
            "headers": [],
            "query_string": b"",
            "path_params": path_params,
        }
    )
    user = User(
        email="member@example.test",
        display_name="Member",
        hashed_password="unused",
        is_active=True,
    )
    user.id = 17
    return AssertionContext(
        user=user,
        request=request,
        db=Mock(spec=AsyncSession),
    )


@pytest.mark.asyncio
async def test_room_access_assertion_uses_authenticated_user_and_path_uuid(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    room_id = uuid4()
    policy = AsyncMock(return_value=True)
    monkeypatch.setattr(assertions, "has_room_access", policy)
    monkeypatch.setattr(
        assertions,
        "get_internal_room",
        AsyncMock(return_value=Mock(agent_id=9)),
    )
    monkeypatch.setattr(
        assertions,
        "dialogue_scope_for",
        AsyncMock(return_value=AgentManagementScope(17, frozenset({9}))),
    )

    assert await InternalRoomAccessAssertion().assert_(
        _context(room_id=str(room_id))
    )
    policy.assert_awaited_once_with(17, room_id)


@pytest.mark.asyncio
async def test_chat_room_access_uses_linked_authenticated_identity(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    room_id = uuid4()
    policy = AsyncMock(return_value=True)
    monkeypatch.setattr(assertions, "has_chat_room_access", policy)
    monkeypatch.setattr(
        assertions,
        "get_chat_room",
        AsyncMock(return_value=Mock(agent_id=9)),
    )
    monkeypatch.setattr(
        assertions,
        "management_scope_for",
        AsyncMock(return_value=AgentManagementScope(17, frozenset({9}))),
    )

    assert await ChatRoomAccessAssertion().assert_(_context(room_id=str(room_id)))
    policy.assert_awaited_once_with(17, room_id)


@pytest.mark.asyncio
async def test_file_assertion_checks_exact_room_file_and_user(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    room_id = uuid4()
    file_id = uuid4()
    policy = AsyncMock(return_value=object())
    monkeypatch.setattr(assertions, "internal_file_access", policy)
    monkeypatch.setattr(
        assertions,
        "get_internal_room",
        AsyncMock(return_value=Mock(agent_id=9)),
    )
    monkeypatch.setattr(
        assertions,
        "dialogue_scope_for",
        AsyncMock(return_value=AgentManagementScope(17, frozenset({9}))),
    )

    assert await InternalFileAccessAssertion().assert_(
        _context(room_id=str(room_id), file_id=str(file_id))
    )
    policy.assert_awaited_once_with(
        user_id=17,
        room_id=room_id,
        file_id=file_id,
    )
