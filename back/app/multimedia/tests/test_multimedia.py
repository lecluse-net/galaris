from datetime import datetime, timedelta, timezone
from types import SimpleNamespace
from unittest.mock import AsyncMock
from uuid import UUID, uuid4

import httpx
import pytest
import pytest_asyncio
from fastmcp import Client
from fastmcp.exceptions import ToolError
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession

from app.agent.models import Agent, Title
from app.connection.models import Connection
from app.llm import MediaArtifact, MediaRequest, MediaResult, available_media_functions
from app.llm.profile_models import LlmProfile
from app.llm.provider_models import LLM, LLMProvider
from app.memory.tests.conftest import agents as agents, memory_storage as memory_storage
from app.multimedia.generation_execution import MediaGenerationExecutor
from app.multimedia.models import MediaGeneration, MediaOutputReceipt
from app.process import process_service
from app.multimedia.generation_store import generation_checkpoint
from app.process.models import ProcessDefinition, ProcessRun
from app.services import mandatory_services, mcp_loader
from app.services.models import Service


@pytest_asyncio.fixture
async def media_agent(db: AsyncSession):
    suffix = uuid4().hex[:8]
    title = Title(label=f"Media {suffix}", gender="X")
    profile = LlmProfile(label=f"Media {suffix}")
    provider = LLMProvider(name=f"Media {suffix}", catalog_code="elevenlabs", provider_type="elevenlabs",
                           base_url="https://api.elevenlabs.io/v1", api_key="test-key", is_active=True, configuration={})
    db.add_all([title, profile, provider])
    await db.flush()
    agent = Agent(title_id=title.id, code=f"media-{suffix}", first_name="Media", last_name="Test",
                  agent_driver="internal", profile_id=profile.id)
    model = LLM(llm_provider_id=provider.id, code=f"music-{suffix}", llm_name="music_v1", label="Music",
                resource_type="model", primary_capability="music_generation", service_capabilities=["music_generation"], pricing={})
    db.add_all([agent, model])
    await db.flush()
    profile.music_generation_llm_id = model.id
    await db.commit()
    await mandatory_services.sync_integrated_service_connections(agent.id)
    await db.commit()
    connection = (await db.scalars(select(Connection).join(Service).where(
        Connection.agent_id == agent.id, Service.code == "multimedia"))).one()
    return SimpleNamespace(agent=agent, profile=profile, provider=provider, model=model, connection=connection)


@pytest.mark.asyncio
@pytest.mark.parametrize("direct_lookup", [False, True])
async def test_live_mcp_catalog_and_execution_follow_profile_and_connection(db, media_agent, monkeypatch, direct_lookup):
    from app.multimedia import generation_execution as module
    from app.services.contracts import EXECUTION_META_KEY

    execute = AsyncMock(side_effect=AssertionError("An unavailable tool reached execution"))
    monkeypatch.setattr(module.MediaGenerationExecutor, "submit", execute)
    item = media_agent
    # Exercise an explicit operator restriction independently of installation defaults.
    item.connection.active = False
    await db.commit()
    assert await available_media_functions(item.agent.id) == {"music_generate"}
    server = await mcp_loader.build_agent_mcp(item.agent.id, allowed_tool_names={"music_generate"})
    async with Client(server) as client:
        if direct_lookup:
            denied = await client.call_tool("music_generate", {"prompt": "Piano", "destination": "console:///tmp/"},
                                            raise_on_error=False)
            assert denied.is_error and denied.meta[EXECUTION_META_KEY]["outcome"] == "rejected"
            execute.assert_not_awaited()
        assert not await client.list_tools()
        item.connection.active = True
        await db.commit()
        assert {tool.name for tool in await client.list_tools()} == {"music_generate"}
        item.profile.music_generation_llm_id = None
        await db.commit()
        assert not await client.list_tools()
        with pytest.raises(ToolError):
            await client.call_tool("music_generate", {"prompt": "Piano", "destination": "console:///tmp/"})
        execute.assert_not_awaited()
        assert await db.scalar(
            select(ProcessRun.id).where(ProcessRun.launcher_agent_id == item.agent.id)
        ) is None
    item.connection.active = True
    await db.commit()
    await mandatory_services.sync_integrated_service_connections(item.agent.id)
    await db.refresh(item.connection)
    assert item.connection.active is True


@pytest.mark.asyncio
async def test_conversation_audio_catalog_tracks_each_configured_model(db, media_agent):
    from app.services.contracts import EXECUTION_META_KEY

    item = media_agent
    item.connection.active = True
    provider = LLMProvider(name=f"Audio {item.agent.code}", catalog_code="mammouth", provider_type="openai_compatible",
                           base_url="https://mammouth.test/v1", api_key="synthetic", is_active=True, configuration={})
    db.add(provider)
    await db.flush()
    listening = LLM(llm_provider_id=provider.id, code=f"listen-{item.agent.code}", llm_name="synthetic-listen",
                    label="Listen", resource_type="model", primary_capability="audio_understanding",
                    service_capabilities=["audio_understanding"], input_audio=True, output_text=True, pricing={})
    transcription = LLM(llm_provider_id=item.provider.id, code=f"stt-{item.agent.code}", llm_name="scribe_v2",
                        label="Transcript", resource_type="model", primary_capability="transcription",
                        service_capabilities=["transcription"], input_audio=True, output_text=True, pricing={})
    db.add_all([listening, transcription])
    await db.commit()

    async def conversation_server():
        return await mcp_loader.build_agent_mcp(
            item.agent.id, conversation_only=True, allowed_tool_names={"audio_listen", "audio_transcribe"},
        )

    async with Client(await conversation_server()) as client:
        assert not await client.list_tools()
    work_definitions = await mcp_loader.list_enabled_native_mcp_definitions(
        item.agent.id, runtime="internal", allowed_tool_names={"audio_transcribe"},
    )
    assert [definition.name for definition in work_definitions] == ["audio_transcribe"]

    item.profile.transcription_llm_id = transcription.id
    await db.commit()
    async with Client(await conversation_server()) as client:
        assert {tool.name for tool in await client.list_tools()} == {"audio_transcribe"}

    item.profile.audio_llm_id = listening.id
    await db.commit()
    async with Client(await conversation_server()) as client:
        assert {tool.name for tool in await client.list_tools()} == {"audio_listen", "audio_transcribe"}

        item.provider.api_key = None
        await db.commit()
        assert {tool.name for tool in await client.list_tools()} == {"audio_listen"}
        denied = await client.call_tool("audio_transcribe", {"file": "file://synthetic.wav"}, raise_on_error=False)
        assert denied.is_error and denied.meta[EXECUTION_META_KEY]["outcome"] == "rejected"

        provider.is_active = False
        await db.commit()
        assert not await client.list_tools()


@pytest.mark.asyncio
async def test_resource_capability_and_provider_are_required(db, media_agent):
    from tests.sql_reads import measured_reads

    item = media_agent
    item.profile.audio_llm_id = item.model.id
    await db.commit()
    async with measured_reads(db, "all-specialist-functions") as full_reads:
        full = await available_media_functions(item.agent.id)
    async with measured_reads(db, "requested-specialist-function") as targeted_reads:
        assert await available_media_functions(item.agent.id, candidates={"audio_listen"}) == full & {"audio_listen"}
    assert "audio_listen" not in full
    assert len(targeted_reads) < len(full_reads)
    item.provider.is_active = False
    await db.commit()
    assert not await available_media_functions(item.agent.id)


@pytest.mark.asyncio
async def test_new_invocations_are_distinct_but_explicit_retry_is_deduplicated(db, media_agent, monkeypatch):
    from app.multimedia import generation_execution as module
    from app.multimedia.mcp import music_generate
    item = media_agent
    item.connection.active = True
    await db.commit()
    monkeypatch.setattr(module, "validate_destination", AsyncMock(return_value="console:///tmp/"))
    ctx = mcp_loader.McpToolContext(agent_id=item.agent.id, runtime="internal")
    first = await music_generate(ctx, "Piano", "console:///tmp/", invocation_key="one-invocation")
    retry = await music_generate(ctx, "Piano", "console:///tmp/", invocation_key="one-invocation")
    separate = await music_generate(ctx, "Piano", "console:///tmp/")
    assert retry["run_id"] == first["run_id"]
    assert separate["run_id"] != first["run_id"]
    item.profile.music_generation_llm_id = None
    await db.commit()
    with pytest.raises(PermissionError):
        await music_generate(ctx, "Piano", "console:///tmp/")


@pytest.mark.asyncio
async def test_media_generations_are_tools_not_business_processes(db, media_agent, monkeypatch):
    from app.multimedia import generation_execution as module
    from app.multimedia.mcp import music_generate

    item = media_agent
    item.connection.active = True
    await db.commit()
    monkeypatch.setattr(module, "validate_destination", AsyncMock(return_value="console:///tmp/"))
    ctx = mcp_loader.McpToolContext(agent_id=item.agent.id, runtime="internal")
    started = await music_generate(ctx, "Piano", "console:///tmp/", invocation_key="media-tool")
    run = await db.get(MediaGeneration, UUID(started["run_id"]))
    assert run is not None and run.status == "queued"
    assert "multimedia" not in {tool.code for tool in await process_service.list_process_tools()}
    assert await process_service.list_definitions(agent_id=item.agent.id) == []
    assert await db.scalar(select(ProcessRun.id).where(ProcessRun.launcher_agent_id == item.agent.id)) is None
    assert await db.scalar(select(ProcessDefinition.id).where(ProcessDefinition.agent_id == item.agent.id)) is None
    retry = await music_generate(ctx, "Piano", "console:///tmp/", invocation_key="media-tool")
    assert retry["run_id"] == started["run_id"]
    from app.multimedia.generation_worker import tick
    from app.multimedia.mcp import multimedia_get_run
    from app.llm import resolve_media_resource
    selected = await resolve_media_resource(item.agent.id, "music_generate")
    submit = AsyncMock(return_value=MediaResult("success", artifacts=(
        MediaArtifact("track", "audio/mpeg", content=b"ID3synthetic"),
    )))
    monkeypatch.setattr(type(selected.provider), "submit", submit)
    create = AsyncMock(return_value=SimpleNamespace(uri="console:///tmp/song.mp3"))
    monkeypatch.setattr(module, "resource_create", create)
    await tick()
    await tick()
    result = await multimedia_get_run(ctx, run.id)
    assert result["status"] == "success" and result["output"]["files"][0]["uri"] == "console:///tmp/song.mp3"
    submit.assert_awaited_once()
    create.assert_awaited_once()
    server = await mcp_loader.build_agent_mcp(item.agent.id, allowed_tool_names={"multimedia_get_run"})
    async with Client(server) as client:
        assert {tool.name for tool in await client.list_tools()} == {"multimedia_get_run"}


@pytest.mark.asyncio
@pytest.mark.parametrize("change", [None, "access_revoked", "content_replaced"])
async def test_seedance_uses_only_the_authorized_admitted_frames(db, media_agent, agents, memory_storage,
                                                               monkeypatch, change):
    from base64 import b64decode
    from hashlib import sha256
    from io import BytesIO

    from PIL import Image

    from app.document.item_sharing import update_agent_sharing
    from app.file_share import ResourceContext, resource_create, resource_read
    from app.multimedia import provider_results, video_frames
    from app.multimedia.generation_worker import tick
    from app.multimedia.mcp import multimedia_get_run, video_generate
    from bridge.byteplus import PROFILE, media

    item = media_agent
    owner, _ = agents
    item.connection.active = True
    item.provider.catalog_code = item.provider.provider_type = "byteplus"
    item.provider.base_url = PROFILE.base_url
    item.model.llm_name = "dreamina-seedance-2-0-260128"
    item.model.primary_capability = "video_generation"
    item.model.service_capabilities = ["video_generation"]
    item.profile.video_generation_llm_id = item.model.id
    await db.commit()

    owner_context = ResourceContext(owner.id, "internal")
    source = await resource_create(owner_context, "document://", b"<p>Synthetic frames</p>", name="Synthetic frames")
    source_id = UUID(source.uri.split("://")[1])
    await update_agent_sharing(source_id, agent_id=owner.id, kind="agent", target_id=item.agent.id, access="read")
    frame_uris: list[str] = []
    images: list[bytes] = []
    for name, color in (("start", "green"), ("end", "blue")):
        image = BytesIO()
        Image.new("RGB", (320, 320), color).save(image, format="PNG")
        content = image.getvalue()
        images.append(content)
        attachment = await resource_create(owner_context, f"{source.uri}/attachments/", content, name=f"{name}.png")
        frame_uris.append(attachment.uri)
    destination = await resource_create(ResourceContext(item.agent.id, "internal"), "document://",
                                        b"<p>Synthetic video</p>", name="Synthetic video")
    await db.commit()

    transport = AsyncMock(side_effect=[{"id": "video-job"}, {
        "status": "succeeded", "content": {"video_url": "https://cdn.example.test/generated.mp4"},
    }])
    monkeypatch.setattr(media, "media_json", transport)
    output_bytes = b"\x00\x00\x00\x18ftypmp42synthetic"
    monkeypatch.setattr(provider_results, "read_public_https_bytes", AsyncMock(
        return_value=SimpleNamespace(content=output_bytes)))
    ctx = mcp_loader.McpToolContext(agent_id=item.agent.id, runtime="internal")
    arguments = {"first_frame_uri": frame_uris[0], "last_frame_uri": frame_uris[1], "invocation_key": "frames"}
    started = await video_generate(ctx, "A color transition", f"{destination.uri}/attachments/", **arguments)
    replay = await video_generate(ctx, "A color transition", f"{destination.uri}/attachments/", **arguments)
    assert replay["run_id"] == started["run_id"]
    run_id = UUID(started["run_id"])
    transport.assert_not_awaited()
    if change == "access_revoked":
        await update_agent_sharing(source_id, agent_id=owner.id, kind="agent", target_id=item.agent.id, access="none")
        await db.commit()
    if change == "content_replaced":
        original_materialize = video_frames.materialize_resource

        async def materialize_changed_file(ctx, uri, path, **kwargs):
            result = await original_materialize(ctx, uri, path, **kwargs)
            if uri == frame_uris[0]:
                path.write_bytes(images[1])
            return result

        monkeypatch.setattr(video_frames, "materialize_resource", materialize_changed_file)

    await tick()
    result = await multimedia_get_run(ctx, run_id)
    if change is not None:
        assert result["status"] == "error"
        transport.assert_not_awaited()
        if change == "content_replaced":
            assert result["error"]["code"] == "invalid_video_frame"
        return

    assert result["status"] == "success"
    outbound = transport.await_args_list[0].kwargs["body"]["content"]
    roles = ["first_frame", "last_frame"]
    assert [entry["role"] for entry in outbound[1:]] == roles
    assert [b64decode(entry["image_url"]["url"].split(",")[1]) for entry in outbound[1:]] == images
    assert result["output"]["reference_frames"] == [
        {"role": role, "sha256": sha256(image).hexdigest()} for role, image in zip(roles, images, strict=True)
    ]
    stored = await resource_read(ResourceContext(item.agent.id, "internal"), result["output"]["files"][0]["uri"])
    assert b64decode(stored.content) == output_bytes



async def _run(db, item):
    run = MediaGeneration(agent_id=item.agent.id, callback_token="token", status="running",
        input={"request": MediaRequest(operation="music_generate", model="music_v1", prompt="Piano").model_dump(),
               "runtime": "internal", "destination": "console:///tmp/"})
    db.add(run)
    await db.commit()
    return run, run.id



@pytest.mark.asyncio
async def test_durable_provider_success_survives_late_error_and_delivery_budget(db, media_agent, monkeypatch):
    from app.multimedia import generation_execution as module
    from core.util import buffered_io_budget
    run, reference = await _run(db, media_agent)
    engine = MediaGenerationExecutor()
    await engine._receive(run.id, MediaResult("success", artifacts=(MediaArtifact("track", "audio/mpeg", content=b"ID3audio"),)))
    await engine._receive(run.id, MediaResult("error", error="stale poll"))

    async def upload(*args, **kwargs):
        # Exercise nested adapter admission inside the real engine delivery.
        async with buffered_io_budget.reserve(300_000_000, owner="messenger:test", timeout=0.01):
            return SimpleNamespace(uri="messenger://room/output")

    monkeypatch.setattr(module, "resource_create", upload)
    assert (await engine.advance(reference)).status == "success"
    assert buffered_io_budget.used == 0


@pytest.mark.asyncio
async def test_100mb_delivery_traverses_resource_messenger_and_whatsapp_budgets(db, media_agent, monkeypatch):
    import asyncio
    from app.file_share import resource_service
    from app.file_share.messenger_transport import MessengerFileTransport
    from app.messenger.facade import MessengerFacade
    from app.messenger.models import MessengerUser, Room, RoomUser
    from bridge.whatsapp.messenger import WhatsAppMessenger
    from bridge.whatsapp.schemas import WhatsAppConnectionConfig
    from core.user.models import User
    from core.util import buffered_io_budget

    recipient = User(
        email=f"media-recipient-{uuid4().hex}@example.test",
        hashed_password="unused",
        is_active=True,
    )
    db.add(recipient)
    await db.flush()
    media_agent.agent.user_id = recipient.id
    media_agent.connection.active = True
    room = Room(
        connection_id=media_agent.connection.id,
        external_id="15551234567",
        label="Media recipient",
        kind="direct",
        conversation_type="text",
    )
    identity = MessengerUser(
        service_id=media_agent.connection.service_id,
        external_id="15551234567",
        galaris_user_id=recipient.id,
        display_name="Media recipient",
    )
    db.add_all([room, identity])
    await db.flush()
    db.add(RoomUser(room_id=room.id, user_id=identity.id))
    await db.commit()
    run, reference = await _run(db, media_agent)
    run.input = {**run.input, "destination": "whatsapp://15551234567/"}
    await db.commit()
    sent_sizes = []
    async def upload(content, *_args):
        sent_sizes.append(len(content))
        assert buffered_io_budget.used <= buffered_io_budget.capacity
        return "media-100mb"
    client = SimpleNamespace(upload_media=upload, send_media=AsyncMock(return_value={"messages": [{"id": "message-100mb"}]}))
    bridge = WhatsAppMessenger(client, WhatsAppConnectionConfig(access_token="test", phone_number_id="bot",
        allowed_phone_numbers="15551234567"), service_id=media_agent.connection.service_id, connection_id=media_agent.connection.id)
    monkeypatch.setattr(bridge, "_inside_service_window", AsyncMock(return_value=True))
    transport = MessengerFileTransport(MessengerFacade(bridge, media_agent.connection.id))
    monkeypatch.setattr(resource_service, "_connected_transport", AsyncMock(return_value=(transport, "messenger", "", "")))
    engine = MediaGenerationExecutor()
    await engine._receive(run.id, MediaResult("success", artifacts=(MediaArtifact("large-track", "audio/mpeg", content=b"ID3" + b"a" * 99_999_997),)))
    result = await asyncio.wait_for(engine.advance(reference), 10)
    assert result.status == "success" and sent_sizes == [100_000_000]
    assert buffered_io_budget.used == 0


@pytest.mark.asyncio
async def test_checkpoint_claim_is_single_use_and_terminal_is_immutable(db, media_agent):
    run, _ = await _run(db, media_agent)
    assert (await generation_checkpoint(run.id, claim="submission"))["claimed"] is True
    assert (await generation_checkpoint(run.id, claim="submission"))["claimed"] is False
    run.status = "success"
    await db.commit()
    data = await generation_checkpoint(run.id, {"submission": "changed"}, claim="another")
    assert data["metadata"]["submission"] == "started"
    assert data["claimed"] is False


@pytest.mark.asyncio
async def test_lost_submission_response_is_not_submitted_twice(db, media_agent, monkeypatch):
    from app.multimedia import generation_execution as module
    run, reference = await _run(db, media_agent)
    provider = SimpleNamespace(validate=lambda _: None, submit=AsyncMock(side_effect=TimeoutError))
    selected = SimpleNamespace(provider=provider, connection=object())
    engine = MediaGenerationExecutor()
    monkeypatch.setattr(engine, "_selected", AsyncMock(return_value=selected))
    monkeypatch.setattr(module, "authorize", AsyncMock())
    monkeypatch.setattr(module, "start_media_call", AsyncMock(return_value=uuid4()))
    monkeypatch.setattr(module, "finish_media_call", AsyncMock())
    await engine.submit(reference)
    await engine.submit(reference)
    assert provider.submit.await_count == 1
    assert (await engine.advance(reference)).status == "unknown"


@pytest.mark.asyncio
@pytest.mark.parametrize("outcome", ["rejected", "error", "success", "waiting"])
async def test_provider_submission_records_outcome_and_never_rebills_on_replay(db, media_agent, monkeypatch, outcome):
    from app.llm import resolve_media_resource
    from app.llm.media_contracts import MediaRequestRejected
    from app.llm.models import LLMCall

    media_agent.connection.active = True
    await db.commit()
    selected = await resolve_media_resource(media_agent.agent.id, "music_generate")
    run, reference = await _run(db, media_agent)
    run.input = {**run.input, "llm_id": selected.llm_id, "provider_id": selected.connection.id,
        "provider_code": selected.connection.catalog_code, "provider_base_url": selected.connection.base_url}
    await db.commit()
    result = MediaResult(outcome if outcome != "rejected" else "error", external_id="remote-generation",
        error="Provider refused this request" if outcome in {"error", "rejected"} else None,
        artifacts=(MediaArtifact("track", "audio/mpeg", content=b"ID3audio"),) if outcome == "success" else (),
        cost=0.25 if outcome == "success" else None)
    submit = AsyncMock(side_effect=MediaRequestRejected(result.error)) if outcome == "rejected" else AsyncMock(return_value=result)
    monkeypatch.setattr(type(selected.provider), "submit", submit)
    engine = MediaGenerationExecutor()
    for _ in range(2):
        await engine.submit(reference)
    submit.assert_awaited_once()
    calls = list(await db.scalars(select(LLMCall).where(LLMCall.media_generation_id == run.id)))
    assert len(calls) == 1 and calls[0].llm_id == selected.llm_id
    assert calls[0].status == ("completed" if outcome == "success" else "running" if outcome == "waiting" else "error")
    data = await generation_checkpoint(run.id)
    assert data["metadata"]["provider_state"] == ("error" if outcome == "rejected" else outcome)
    if outcome == "success":
        receipt = (await db.scalars(select(MediaOutputReceipt).where(MediaOutputReceipt.generation_id == run.id))).one()
        assert receipt.content == b"ID3audio" and data["metadata"]["cost"] == 0.25
    if outcome in {"error", "rejected"}:
        assert (await engine.advance(reference)).error.message == "Provider refused this request"


@pytest.mark.asyncio
@pytest.mark.parametrize("terminal", ["success", "error", "cancelled"])
async def test_late_provider_result_cannot_change_terminal_run_or_create_media(db, media_agent, terminal):
    run, _ = await _run(db, media_agent)
    run.status = terminal
    run.output = {"receipt": "original"}
    await db.commit()
    await MediaGenerationExecutor()._receive(run.id, MediaResult("success", artifacts=(MediaArtifact("late", "audio/mpeg", content=b"ID3late"),)))
    await db.refresh(run)
    assert run.status == terminal and run.output == {"receipt": "original"}
    assert await db.scalar(select(MediaOutputReceipt.id).where(MediaOutputReceipt.generation_id == run.id)) is None


@pytest.mark.asyncio
async def test_success_requires_canonical_files_and_delivery_is_not_repeated(db, media_agent, monkeypatch):
    from app.multimedia import generation_execution as module
    run, reference = await _run(db, media_agent)
    engine = MediaGenerationExecutor()
    result = MediaResult("success", artifacts=(MediaArtifact("track", "audio/mpeg", content=b"ID3audio"),))
    await engine._receive(run.id, result)
    create = AsyncMock(return_value=SimpleNamespace(uri="console:///tmp/song.mp3"))
    monkeypatch.setattr(module, "resource_create", create)
    first = await engine.advance(reference)
    second = await engine.advance(reference)
    assert first.status == second.status == "success"
    assert first.output["files"][0]["uri"] == "console:///tmp/song.mp3"
    assert create.await_count == 1
    receipt = (await db.scalars(select(MediaOutputReceipt).where(MediaOutputReceipt.generation_id == run.id))).one()
    assert receipt.content is None


@pytest.mark.asyncio
async def test_interrupted_file_creation_never_repeats_blindly(db, media_agent, monkeypatch):
    from app.multimedia import generation_execution as module
    run, reference = await _run(db, media_agent)
    engine = MediaGenerationExecutor()
    await engine._receive(run.id, MediaResult("success", artifacts=(MediaArtifact("track", "audio/mpeg", content=b"ID3audio"),)))
    create = AsyncMock(side_effect=TimeoutError)
    monkeypatch.setattr(module, "resource_create", create)
    first = await engine.advance(reference)
    assert first.status == "unknown" and first.error.code == "delivery_unknown"
    assert (await engine.advance(reference)) == first
    assert create.await_count == 1


@pytest.mark.asyncio
async def test_provider_error_page_cannot_become_a_successful_audio_file(db, media_agent):
    run, _ = await _run(db, media_agent)
    with pytest.raises(ValueError, match="container"):
        await MediaGenerationExecutor()._receive(run.id, MediaResult("success", artifacts=(
            MediaArtifact("track", "audio/mpeg", content=b"<html>upstream failure</html>"),
        )))


@pytest.mark.asyncio
async def test_analysis_probes_real_audio_and_rejects_it_as_video(media_agent, monkeypatch):
    import av
    import wave
    from app import file_share
    from app.file_share import MaterializedResource, ResourceDescriptor
    from app.multimedia import service
    encoded_paths = []

    async def listen(_connection, _request, path, media_type):
        assert media_type == "audio/mpeg"
        assert path.stat().st_size < 192_000
        with av.open(str(path)) as audio:
            track = audio.streams.audio[0]
            assert track.codec_context.name.startswith("mp3")
            assert track.bit_rate == 96_000
            assert track.layout.name == "stereo"
            assert float(track.duration * track.time_base) == pytest.approx(1, abs=0.1)
        encoded_paths.append(path)
        return MediaResult("success", text="Quiet")

    provider = SimpleNamespace(validate=lambda _: None, analyze=AsyncMock(side_effect=listen))
    selected = SimpleNamespace(model="gemini", connection=object(), provider=provider)
    monkeypatch.setattr(service, "authorize", AsyncMock())
    monkeypatch.setattr(service, "resolve_media_resource", AsyncMock(return_value=selected))
    monkeypatch.setattr(service, "start_media_call", AsyncMock(return_value=uuid4()))
    monkeypatch.setattr(service, "finish_media_call", AsyncMock())

    async def materialize(ctx, uri, path, *, max_bytes):
        assert uri == "source://sound.wav"
        assert max_bytes == 32_000_000
        with wave.open(str(path), "wb") as audio:
            audio.setparams((2, 2, 48000, 0, "NONE", "not compressed"))
            audio.writeframes(b"\x00\x00\x01\x00" * 48000)
        return MaterializedResource(uri, "sound.wav", "audio/wav", path.stat().st_size)

    async def info(_ctx, uri):
        return ResourceDescriptor(uri=uri, capabilities=["read"])

    monkeypatch.setattr(service, "materialize_resource", materialize)
    monkeypatch.setattr(file_share, "resource_info", info)
    ctx = mcp_loader.McpToolContext(agent_id=media_agent.agent.id, runtime="internal")
    result = await service.analyze(ctx, "audio_listen", "source://sound.wav", "Describe")
    assert result["analysis"] == "Quiet"
    repeated = await service.analyze(ctx, "audio_listen", "source://sound.wav", "Describe")
    assert repeated["analysis"] == "Quiet" and repeated["cost"] == 0
    with pytest.raises(ValueError, match="expected track"):
        await service.analyze(ctx, "video_read", "source://sound.wav", "Describe")
    assert provider.analyze.await_count == 1
    assert len(encoded_paths) == 1 and not encoded_paths[0].exists()


@pytest.mark.asyncio
@pytest.mark.parametrize("decision", ["attach", "retry_absent"])
async def test_delivery_repair_requires_expired_lease_and_preserves_generation(db, media_agent, monkeypatch, decision):
    from app.multimedia import generation_execution as module, delivery
    from app.multimedia.models import MediaDeliveryResolution
    run, reference = await _run(db, media_agent)
    engine = MediaGenerationExecutor()
    await engine._receive(run.id, MediaResult("success", artifacts=(MediaArtifact("track", "audio/mpeg", content=b"ID3audio"),)))
    create = AsyncMock(side_effect=TimeoutError)
    monkeypatch.setattr(module, "resource_create", create)
    assert (await engine.advance(reference)).status == "unknown"
    receipt = (await db.scalars(select(MediaOutputReceipt).where(MediaOutputReceipt.generation_id == run.id))).one()
    request = delivery.DeliveryRepair(attempt_number=1, decision=decision,
        evidence="Destination checked by the operator", uri="console:///tmp/recovered.mp3" if decision == "attach" else None)
    with pytest.raises(ValueError, match="lease"):
        await delivery.repair_delivery(run.id, receipt.id, request, actor_user_id=None)
    receipt.delivery_lease_until = datetime.now(timezone.utc) - timedelta(seconds=1)
    await db.commit()
    async def materialize(_ctx, _uri, path, **_kwargs):
        path.write_bytes(b"ID3audio")
    monkeypatch.setattr(delivery, "materialize_resource", materialize)
    await delivery.repair_delivery(run.id, receipt.id, request, actor_user_id=None)
    await delivery.repair_delivery(run.id, receipt.id, request, actor_user_id=None)
    create.side_effect = None
    create.return_value = SimpleNamespace(uri="console:///tmp/recovered.mp3")
    result = await engine.advance(reference)
    assert result.status == "success"
    assert create.await_count == (1 if decision == "attach" else 2)
    assert len(list(await db.scalars(select(MediaDeliveryResolution).where(MediaDeliveryResolution.receipt_id == receipt.id)))) == 1
    assert receipt.content is None


@pytest.mark.asyncio
async def test_unknown_checkpoint_version_cannot_submit(db, media_agent, monkeypatch):
    run, reference = await _run(db, media_agent)
    run.checkpoint = {"multimedia_version": 2}
    await db.commit()
    engine = MediaGenerationExecutor()
    selected = AsyncMock()
    monkeypatch.setattr(engine, "_selected", selected)
    with pytest.raises(ValueError):
        await engine.submit(reference)
    selected.assert_not_called()


@pytest.mark.asyncio
@pytest.mark.parametrize("fault", ["no_outputs", "too_many", "empty", "wrong_container"])
async def test_invalid_provider_outputs_never_produce_delivered_success(db, media_agent, fault):
    run, reference = await _run(db, media_agent)
    artifacts = {
        "no_outputs": (),
        "too_many": tuple(MediaArtifact(str(index), "audio/mpeg", content=b"ID3audio") for index in range(5)),
        "empty": (MediaArtifact("track", "audio/mpeg", content=b""),),
        "wrong_container": (MediaArtifact("track", "video/mp4", content=b"ID3audio"),),
    }[fault]
    engine = MediaGenerationExecutor()
    with pytest.raises(ValueError):
        await engine._receive(run.id, MediaResult("success", artifacts=artifacts))
    assert await db.scalar(select(MediaOutputReceipt.id).where(MediaOutputReceipt.generation_id == run.id)) is None
    checkpoint = await generation_checkpoint(run.id)
    assert checkpoint["metadata"].get("provider_state") != "success"
    assert (await engine.advance(reference)).status == "unknown"


@pytest.mark.asyncio
async def test_remote_output_recovery_resumes_downloads_without_duplicating_saved_receipts(db, media_agent, monkeypatch):
    from app.multimedia import provider_results, generation_execution as module
    run, reference = await _run(db, media_agent)
    calls = []
    failed = True
    async def download(url, *, max_bytes):
        calls.append(url)
        assert max_bytes == 100_000_000
        if url.endswith("two") and failed:
            raise TimeoutError("download interrupted")
        return SimpleNamespace(content=b"ID3audio")
    monkeypatch.setattr(provider_results, "read_public_https_bytes", download)
    result = MediaResult("success", external_id="generation", cost=0.25, artifacts=(
        MediaArtifact("one", "audio/mpeg", url="https://media.test/one"),
        MediaArtifact("two", "audio/mpeg", url="https://media.test/two"),
    ))
    engine = MediaGenerationExecutor()
    with pytest.raises(TimeoutError):
        await engine._receive(run.id, result)
    assert len(list(await db.scalars(select(MediaOutputReceipt).where(MediaOutputReceipt.generation_id == run.id)))) == 1
    failed = False
    await engine._receive(run.id, result)
    await engine._receive(run.id, result)
    assert calls == ["https://media.test/one", "https://media.test/two", "https://media.test/two"]
    create = AsyncMock(side_effect=[SimpleNamespace(uri="console://one.mp3"), SimpleNamespace(uri="console://two.mp3")])
    monkeypatch.setattr(module, "resource_create", create)
    delivered = await engine.advance(reference)
    assert delivered.status == "success"
    assert delivered.output["cost"] == 0.25 and delivered.output["cost_quality"] == "exact"
    assert [item["external_id"] for item in delivered.output["files"]] == ["one", "two"]
    assert create.await_count == 2


@pytest.mark.asyncio
@pytest.mark.parametrize("state", ["running", "waiting", "error", "cancelled"])
async def test_provider_poll_updates_durable_observation_without_new_submission(db, media_agent, monkeypatch, state):
    from app.llm import resolve_media_resource
    selected = await resolve_media_resource(media_agent.agent.id, "music_generate")
    run, reference = await _run(db, media_agent)
    run.input = {**run.input, "llm_id": selected.llm_id, "provider_id": selected.connection.id,
                 "provider_code": selected.connection.catalog_code, "provider_base_url": selected.connection.base_url}
    await db.commit()
    await generation_checkpoint(run.id, {"external_id": "remote", "provider_state": "running"})
    poll = AsyncMock(return_value=MediaResult(state, external_id="remote", error="remote failed" if state == "error" else None))
    monkeypatch.setattr(type(selected.provider), "poll", poll)
    snapshot = await MediaGenerationExecutor().advance(reference)
    assert snapshot.status == state
    assert (await generation_checkpoint(run.id))["metadata"]["provider_state"] == state
    poll.assert_awaited_once()
    if state == "error":
        assert snapshot.error.message == "remote failed"
        again = await MediaGenerationExecutor().advance(reference)
        assert again.status == "error"
        poll.assert_awaited_once()
    if state == "cancelled":
        assert snapshot.output == {"cost": None, "cost_quality": "unknown"}
        late_success = MediaResult("success", artifacts=(MediaArtifact("late", "audio/mpeg", content=b"ID3late"),))
        await MediaGenerationExecutor()._receive(run.id, late_success)
        assert (await MediaGenerationExecutor().advance(reference)) == snapshot
        poll.assert_awaited_once()


@pytest.mark.asyncio
@pytest.mark.parametrize("failure", ["rate_limit", "unavailable", "timeout", "download", "expired_link"])
async def test_worker_recovers_an_admitted_generation_after_a_temporary_failure(db, media_agent, monkeypatch, failure):
    from app.llm import resolve_media_resource
    from app.llm.facade import media_json
    from app.multimedia import generation_execution, provider_results
    from app.multimedia.generation_worker import tick
    from app.multimedia.mcp import multimedia_get_run, music_generate

    item = media_agent
    item.connection.active = True
    await db.commit()
    selected = await resolve_media_resource(item.agent.id, "music_generate")
    transport_calls = 0

    def respond(request):
        nonlocal transport_calls
        transport_calls += 1
        if transport_calls == 1:
            if failure == "timeout":
                raise httpx.ReadTimeout("no response", request=request)
            if failure in {"rate_limit", "unavailable"}:
                return httpx.Response(429 if failure == "rate_limit" else 503)
        return httpx.Response(200, json={"output": f"https://media.test/track-{transport_calls}.mp3"})

    http_client = httpx.AsyncClient
    monkeypatch.setattr(httpx, "AsyncClient", lambda **kwargs: http_client(transport=httpx.MockTransport(respond), **kwargs))

    async def poll(_provider, connection, request, external_id):
        payload = await media_json(connection, "GET", "status")
        return MediaResult("success", external_id=external_id, artifacts=(
            MediaArtifact("track", "audio/mpeg", url=payload["output"]),
        ))

    async def download(url, *, max_bytes):
        if failure == "download" and transport_calls == 1:
            raise httpx.ReadTimeout("download interrupted")
        if failure == "expired_link" and url.endswith("track-1.mp3"):
            request = httpx.Request("GET", url)
            httpx.Response(403, request=request).raise_for_status()
        return SimpleNamespace(content=b"ID3synthetic")

    submit = AsyncMock(return_value=MediaResult("running", external_id="accepted-job"))
    create = AsyncMock(return_value=SimpleNamespace(uri="console:///tmp/song.mp3"))
    monkeypatch.setattr(type(selected.provider), "submit", submit)
    monkeypatch.setattr(type(selected.provider), "poll", poll)
    monkeypatch.setattr(provider_results, "read_public_https_bytes", download)
    monkeypatch.setattr(generation_execution, "resource_create", create)
    monkeypatch.setattr(generation_execution, "validate_destination", AsyncMock(return_value="console:///tmp/"))

    ctx = mcp_loader.McpToolContext(agent_id=item.agent.id, runtime="internal")
    started = await music_generate(ctx, "Piano", "console:///tmp/", invocation_key="recover-provider-status")
    identifier = UUID(started["run_id"])
    await tick()
    status = await multimedia_get_run(ctx, identifier)
    assert status["status"] == "waiting" and status["error"]["code"] == "provider_retrying"
    await tick()
    assert transport_calls == 1
    row = await db.get(MediaGeneration, identifier, populate_existing=True)
    row.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
    await db.commit()
    await tick()
    status = await multimedia_get_run(ctx, identifier)
    assert status["status"] == "success" and status["output"]["files"][0]["uri"] == "console:///tmp/song.mp3"
    submit.assert_awaited_once()
    create.assert_awaited_once()


@pytest.mark.asyncio
@pytest.mark.parametrize("changed", ["provider_id", "provider_code", "provider_base_url", "model"])
async def test_admitted_media_resource_cannot_silently_switch_provider_or_model(db, media_agent, changed):
    from app.llm import resolve_media_resource
    selected = await resolve_media_resource(media_agent.agent.id, "music_generate")
    run, reference = await _run(db, media_agent)
    frozen = {**run.input, "llm_id": selected.llm_id, "provider_id": selected.connection.id,
              "provider_code": selected.connection.catalog_code, "provider_base_url": selected.connection.base_url}
    if changed == "model":
        frozen["request"] = {**frozen["request"], "model": "replacement"}
    else:
        frozen[changed] = "changed"
    run.input = frozen
    await db.commit()
    await generation_checkpoint(run.id, {"external_id": "remote", "provider_state": "running"})
    with pytest.raises(ValueError, match="substitution"):
        await MediaGenerationExecutor().advance(reference)


@pytest.mark.asyncio
@pytest.mark.parametrize("fault", ["terminal", "missing", "attempt", "not_started", "delivered", "content", "mismatch", "absence_uri"])
async def test_delivery_repair_refuses_unproven_or_wrong_attempt_without_changing_receipt(db, media_agent, monkeypatch, fault):
    from app.multimedia import delivery
    from app.multimedia.models import MediaDeliveryResolution
    run, _ = await _run(db, media_agent)
    await MediaGenerationExecutor()._receive(run.id, MediaResult("success", artifacts=(MediaArtifact("track", "audio/mpeg", content=b"ID3audio"),)))
    receipt = (await db.scalars(select(MediaOutputReceipt).where(MediaOutputReceipt.generation_id == run.id))).one()
    receipt.delivery_started, receipt.delivery_attempts = True, 1
    if fault == "terminal":
        run.status = "success"
    elif fault == "not_started":
        receipt.delivery_started = False
    elif fault == "delivered":
        receipt.uri = "console://already.mp3"
    elif fault == "content":
        receipt.content = None
    await db.commit()
    original = (receipt.uri, receipt.content, receipt.delivery_started, receipt.delivery_attempts)
    async def different(_ctx, _uri, path, **kwargs):
        path.write_bytes(b"ID3different")
    monkeypatch.setattr(delivery, "materialize_resource", different)
    request = delivery.DeliveryRepair(attempt_number=2 if fault == "attempt" else 1,
        decision="attach" if fault == "mismatch" else "retry_absent", evidence="Checked destination manually",
        uri="console://candidate.mp3" if fault in {"mismatch", "absence_uri"} else None)
    with pytest.raises(LookupError if fault == "missing" else ValueError):
        await delivery.repair_delivery(run.id, uuid4() if fault == "missing" else receipt.id, request, actor_user_id=None)
    await db.refresh(receipt)
    assert (receipt.uri, receipt.content, receipt.delivery_started, receipt.delivery_attempts) == original
    assert list(await db.scalars(select(MediaDeliveryResolution))) == []


@pytest.mark.asyncio
async def test_media_cancellation_never_claims_provider_stopped(db, media_agent):
    run, reference = await _run(db, media_agent)
    with pytest.raises(ValueError, match="cancel"):
        await MediaGenerationExecutor().cancel(reference)
    await db.refresh(run)
    assert run.status == "running"
