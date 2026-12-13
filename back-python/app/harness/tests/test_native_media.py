"""Observable model inputs, with only the resource/provider boundaries replaced."""

from io import BytesIO
from pathlib import Path
import wave
from contextlib import asynccontextmanager
from types import SimpleNamespace
from uuid import uuid4
from unittest.mock import AsyncMock

import av
import pytest
from pydantic_ai import BinaryContent
from pydantic_ai.messages import ModelRequest, UserPromptPart
from pydantic_ai.models.test import TestModel
from pydantic_ai.usage import RequestUsage

from app.agent.contracts import WorkMessage, WorkMessageAttachment
from app.file_share import MaterializedResource, ResourceDescriptor
from app.harness import runtime
from app.llm import LLM
from app.llm.provider_models import LLMProvider


def attached_message(mime: str = "image/png", *, text: str = "Inspect this") -> WorkMessage:
    return WorkMessage(
        text=text,
        attachments=[WorkMessageAttachment(
            id=uuid4(), uri=f"chat://synthetic-room/{uuid4()}",
            name="sample", mime=mime, size=4,
        )],
    )


@pytest.mark.asyncio
async def test_exhausted_context_reports_document_unseen_without_downloading_or_indexing(monkeypatch):
    from app import file_share
    from app.file_share import ResourceContext
    from app.harness.media import prepare_native_inputs

    uri = 'console://Synthetic.txt'
    monkeypatch.setattr(file_share, 'resource_info', AsyncMock(return_value=ResourceDescriptor(
        uri=uri, name='Synthetic.txt', media_type='text/plain', size=100)))
    prepare = AsyncMock()
    materialize = AsyncMock()
    monkeypatch.setattr(file_share, 'prepared_resource', prepare)
    monkeypatch.setattr(file_share, 'materialize_resource', materialize)
    result = await prepare_native_inputs(LLM(context_length=4096), ResourceContext(7, 'internal'),
        [WorkMessage(resource_uris=[uri])], [], prompt='Synthetic full context. ' * 2000)
    assert 'document input budget exhausted' in result[uri].reason
    assert result[uri].content is None and not result[uri].prepared_parts
    prepare.assert_not_called()
    materialize.assert_not_called()


@pytest.mark.asyncio
@pytest.mark.parametrize("mime", ["image/png", "audio/wav", "video/mp4", "application/pdf"])
@pytest.mark.parametrize("source", ["uploaded", "internal"])
@pytest.mark.parametrize("native", [True, False])
async def test_current_and_previous_media_reach_model_without_analysis_tool(db, monkeypatch, mime, source, native):
    from app import file_share
    from app.chat.tests.test_native_facade import _scope
    from app.llm import transcription_service
    from app.llm import facade as llm_facade
    from app.image import image_service
    from app.llm import llm_service

    owner, _, _ = await _scope(db)
    current, previous = attached_message(mime), attached_message(mime, text="Earlier media")
    uris = [message.attachments[0].uri for message in (current, previous)]
    if source == "internal":
        uris = ["console://synthetic-current", "console://synthetic-earlier"]
        current, previous = [WorkMessage.model_validate({"text": message.text, "resource_uris": [uri]})
                             for message, uri in zip((current, previous), uris, strict=True)]
    reads = []
    paths = []
    analyses = []
    is_audio = mime.startswith("audio/")
    input_bytes = b"test"
    if is_audio:
        with BytesIO() as data:
            with wave.open(data, "wb") as recording:
                recording.setparams((1, 2, 16_000, 0, "NONE", "not compressed"))
                recording.writeframes(b"\x00\x00" * 16_000)
            input_bytes = data.getvalue()

    async def info(ctx, uri):
        assert ctx.agent_id == owner.id
        return ResourceDescriptor(uri=uri, name="sample", media_type=mime, size=len(input_bytes), capabilities=["read"])

    async def materialize(ctx, uri, path: Path, **kwargs):
        reads.append(uri)
        paths.append(path)
        path.write_bytes(input_bytes)
        return MaterializedResource(uri, "sample", mime, len(input_bytes))

    def check_mp3(data):
        assert len(data) < len(input_bytes)
        with av.open(BytesIO(data)) as container:
            assert container.format.name == "mp3"
            assert container.streams.audio[0].bit_rate == 96_000

    async def analyze(*args, **kwargs):
        if is_audio:
            assert kwargs["mime_type"] == "audio/mpeg"
            assert kwargs["filename"] == "sample.mp3"
            check_mp3(args[0].read_bytes())
        analyses.append(mime)
        return "Synthetic media transcript"

    async def vision_completion(body, selected_model, kind, language, **kwargs):
        assert selected_model == "synthetic-vision-model" and kind == "vision"
        assert body["messages"][0]["content"][1]["image_url"]["url"] == "data:image/png;base64,dGVzdA=="
        assert kwargs["agent_id"] == owner.id
        analyses.append(mime)
        return {"choices": [{"message": {"content": "Synthetic media transcript"}}]}

    @asynccontextmanager
    async def prepared(ctx, uri):
        if not native:
            reads.append(uri)
            analyses.append(mime)
        yield SimpleNamespace(text=lambda: "Synthetic media transcript", pages=[]), Path("unused-synthetic-preparation")

    model = TestModel(call_tools=[], custom_output_text="I can inspect both images")
    captured = []
    original = model.request_stream

    def capture(messages, *args, **kwargs):
        captured.append(list(messages))
        return original(messages, *args, **kwargs)

    monkeypatch.setattr(model, "request_stream", capture)
    async def count(*args, **kwargs):
        return RequestUsage(input_tokens=1)
    monkeypatch.setattr(model, "count_tokens", count)
    async def build(*args, **kwargs):
        return model

    monkeypatch.setattr(file_share, "resource_info", info)
    monkeypatch.setattr(file_share, "materialize_resource", materialize)
    monkeypatch.setattr(file_share, "prepared_resource", prepared)
    monkeypatch.setattr(llm_service, "get_vision_llm", AsyncMock(return_value=LLM(code="synthetic-vision", llm_name="synthetic-vision-model")))
    monkeypatch.setattr(image_service, "_proxy_completion_json", vision_completion)
    monkeypatch.setattr(transcription_service, "transcribe_audio_file", analyze)
    monkeypatch.setattr(llm_facade, "analyze_input_video", analyze)
    monkeypatch.setattr(runtime, "build_model_for_llm", build)
    llm = LLM(input_image=native, input_audio=native, input_video=native, input_file=native,
              provider=LLMProvider(catalog_code="openrouter", provider_type="openai_compatible",
                                   base_url="https://openrouter.ai/api/v1"))
    agent = runtime.Agent(llm, agent_id=owner.id)
    await agent.init()
    output = [item async for item in agent.run(
        current.text, message_history=[previous], current_messages=[current],
    )]
    assert output and not agent.error
    user_parts = [part for message in captured[0] if isinstance(message, ModelRequest)
                  for part in message.parts if isinstance(part, UserPromptPart)]
    assert len(user_parts) == 2
    native_parts = []
    for part, uri in zip(user_parts, reversed(uris), strict=True):
        assert not isinstance(part.content, str)
        binary = [item for item in part.content if isinstance(item, BinaryContent)]
        if native:
            [content] = binary
            native_parts.append((content.data, content.media_type, content.identifier))
            if is_audio:
                assert content.media_type == "audio/mpeg"
                check_mp3(content.data)
            else:
                assert content.data == input_bytes and content.media_type == mime
        else:
            assert not binary
            assert "Synthetic media transcript" in str(part.content)
        assert uri in str(part.content)
    assert reads == uris
    assert all(not path.exists() for path in paths)
    assert analyses == ([] if native else [mime, mime])

    # A durable resume must retain the media already supplied, without downloading or
    # appending it again when the triggering message is still present in the work item.
    from app.harness.checkpoint import HarnessRunCheckpoint
    from .test_checkpoint import _request

    save = AsyncMock()
    checkpoint = HarnessRunCheckpoint(_request(save_checkpoint=save))
    await checkpoint.interrupted(captured[0])
    resumed = HarnessRunCheckpoint(_request(resume_checkpoint=save.await_args.args[0]))
    output = [item async for item in agent.run(
        current.text, message_history=[previous], current_messages=[current], checkpoint=resumed,
    )]
    assert output and not agent.error
    binary_parts = [item for message in captured[1] if isinstance(message, ModelRequest)
                    for part in message.parts if isinstance(part, UserPromptPart)
                    and not isinstance(part.content, str)
                    for item in part.content if isinstance(item, BinaryContent)]
    assert [(item.data, item.media_type, item.identifier) for item in binary_parts] == native_parts
    assert len(reads) == 2
    assert analyses == ([] if native else [mime, mime])


@pytest.mark.asyncio
async def test_native_chat_attachment_uses_real_resource_access_and_storage(committed_database, tmp_path, monkeypatch):
    from app import image
    from app.chat.tests.test_native_facade import _scope
    from app.file_share import ResourceContext
    from app.harness.media import prepare_native_inputs
    from app.image import image_service, mcp as image_mcp
    from app.messenger import create_internal_room, get_messenger
    from app.services import McpToolContext
    from core.database import get_db_session
    from core.settings import settings

    monkeypatch.setattr(type(settings), "GALARIS_INTERNAL_MESSENGER_ROOT", str(tmp_path))
    async with get_db_session() as db:
        agent, owner, _ = await _scope(db)
        stranger, _, _ = await _scope(db)
        room = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id)
        messenger = await get_messenger(room.connection_id)
        sent = await messenger.upload_file(room.id, b"synthetic image bytes", name="sample.png")
        message = WorkMessage.from_messenger(sent)
    uri = message.attachments[0].uri
    llm = LLM(input_image=True)
    async with get_db_session():
        prepared = await prepare_native_inputs(llm, ResourceContext(agent.id, "internal"), [message], [])
    assert prepared[uri].content is not None
    assert prepared[uri].content.data == b"synthetic image bytes"

    async with get_db_session():
        denied = await prepare_native_inputs(llm, ResourceContext(stranger.id, "internal"), [message], [])
    assert denied[uri].content is None
    assert "access denied" in denied[uri].reason

    description = AsyncMock(return_value="Synthetic visual transcript with readable text.")
    monkeypatch.setattr(image, "describe_image", description)
    monkeypatch.setattr(image_service, "describe_image", description)
    monkeypatch.setattr(image_mcp, "_context_language", AsyncMock(return_value="fr"))
    text_only = LLM(input_image=False)
    media_context = ResourceContext(agent.id, "internal", language="fr")
    expected = (description.return_value,)
    for current, history in [([message], []), ([], [message])]:
        async with get_db_session():
            prepared = await prepare_native_inputs(text_only, media_context, current, history)
        assert prepared[uri].prepared_parts == expected, prepared[uri].reason
    tool_context = McpToolContext(agent_id=agent.id, runtime="internal")
    async with get_db_session():
        assert await image_mcp.describe_image(tool_context, uri) == expected[0]
    description.assert_awaited_once()

    async with get_db_session():
        denied = await prepare_native_inputs(text_only, ResourceContext(stranger.id, "internal"), [], [message])
    assert not denied[uri].prepared_parts
    description.assert_awaited_once()


@pytest.mark.asyncio
async def test_pdf_without_file_or_vision_support_supplies_text_and_visual_transcription(db, tmp_path, monkeypatch):
    from app import agent as agent_facade, file_share
    from app.chat.tests.test_native_facade import _scope
    from app.file_share import ResourceContext
    from app.harness.media import prepare_native_inputs, message_native_parts
    from core.document import PreparedDocument, DocumentPage

    agent, _, _ = await _scope(db)
    uri = "console://synthetic-scanned-report.pdf"
    image = tmp_path / "page.png"
    image.write_bytes(b"synthetic page image")
    document = PreparedDocument(name="report.pdf", sha256="synthetic", media_type="application/pdf",
        pages=[DocumentPage(number=1, text="OCR source text", image="page.png")])
    @asynccontextmanager
    async def prepared(ctx, selected_uri):
        assert selected_uri == uri and ctx.agent_id == agent.id
        yield document, tmp_path
    analyze = AsyncMock(return_value="Synthetic diagram description and readable labels")
    monkeypatch.setattr(file_share, "resource_info", AsyncMock(return_value=ResourceDescriptor(
        uri=uri, name="report.pdf", media_type="application/pdf", size=10, capabilities=["read"])))
    monkeypatch.setattr(file_share, "prepared_resource", prepared)
    monkeypatch.setattr(agent_facade, "describe_input_image", analyze)
    message = WorkMessage(resource_uris=[uri])
    for _ in range(2):
        inputs = await prepare_native_inputs(LLM(input_image=False, input_file=False), ResourceContext(agent.id, "internal"), [message], [])
        parts = message_native_parts(message, inputs)
        assert all(isinstance(part, str) for part in parts)
        assert "OCR source text" in str(parts) and "Synthetic diagram description" in str(parts)
    analyze.assert_awaited_once()
    assert analyze.await_args.args == (b"synthetic page image", "image/png")
