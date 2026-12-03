"""Exercise private Task attachments across real admission, journal and worker recovery."""

import asyncio
import builtins
from base64 import b64encode
from importlib.util import resolve_name
from io import BytesIO
import json
from uuid import uuid4

import pytest
from aiohttp import web
from PIL import Image, PngImagePlugin
from sqlalchemy import select, text

from app import file_share
from app.agent import facade, registry
from app.agent.contracts import LEGACY_TASK_ATTACHMENT_TRACE_KEY, LEGACY_TEXT_TASK_ADMISSION
from app.agent.models import Agent, Title
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.document import document_service
from app.file_share import ResourceContext
from app.harness import rust_driver, rust_task_loop
from app.llm import LlmProfile
from app.llm.models import LLMCall, LLMInference, LLMInferenceAttempt
from app.llm.provider_models import LLM, LLMProvider
from app.services import list_available_connection_functions, sync_integrated_service_connections
from app.skill import skill_service
from app.task import scheduler, task_service
from app.task.models import Task, TaskAttempt, TaskStatus
from app.task.schemas import TaskCreate
from core.database import get_db_session
from core.user import UserModel
from core.util import get_encryption_service
from tests import conftest as inference_fixtures


responses_sse = inference_fixtures.responses_sse


def _private_png(marker: str) -> bytes:
    output = BytesIO()
    metadata = PngImagePlugin.PngInfo()
    metadata.add_text("Description", marker)
    Image.new("RGB", (6, 6), "blue").save(output, format="PNG", pnginfo=metadata)
    return output.getvalue()


async def _run_task(task_id):
    claim = await scheduler._claim_specific(task_id, priority=0)
    assert claim is not None, "The synthetic Task must be available to the scheduler."
    await scheduler._run_claimed_action(claim[0], claim[1], claim[-1])


async def _journal_records(db, task_id) -> str:
    # Read full durable rows, not just their redacted display projections.
    return "\n".join(await db.scalars(text("""
        WITH inferences AS (
            SELECT * FROM llm_inferences WHERE request->>'task_id' = :task_key
        ), attempts AS (
            SELECT a.* FROM llm_inference_attempts a JOIN inferences i ON i.id = a.inference_id
        ), calls AS (
            SELECT * FROM llm_calls WHERE task_id = :task_id
        )
        SELECT to_jsonb(i)::text FROM inferences i
        UNION ALL SELECT to_jsonb(a)::text FROM attempts a
        UNION ALL SELECT to_jsonb(c)::text FROM calls c
        UNION ALL SELECT to_jsonb(e)::text FROM llm_call_events e JOIN calls c ON c.id = e.call_id
    """), {"task_id": task_id, "task_key": str(task_id)}))


@pytest.mark.asyncio
@pytest.mark.parametrize("legacy_png", [False, True])
async def test_native_task_delivers_private_attachments_only_at_live_dispatch(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, legacy_png,
):
    db = inference_db
    cleartext = f"Synthetic-private-text-{uuid4().hex}"
    png_marker = f"Synthetic-private-png-{uuid4().hex}"
    png = _private_png(png_marker)
    png_wire = b64encode(png).decode("ascii")
    assert png_marker.encode() in png
    answer = "<p>The synthetic input was handled.</p>"

    monkeypatch.setattr(rust_driver.settings, "APP_ENV", "dev")
    monkeypatch.setitem(registry._DRIVER_SPECS, rust_driver.RUST_HARNESS.code, rust_driver.RUST_HARNESS)
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
    if provider is None:
        provider = LLMProvider(name="Synthetic attachment provider", catalog_code="openai-api")
        db.add(provider)
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-attachment-key")
    provider.is_active = True
    model = LLM(provider=provider, code=f"synthetic-attachment-{uuid4().hex}", llm_name="gpt-5.4",
                label="Synthetic attachment model", input_image=True, context_length=32_768)
    author_user = UserModel(email="attachment-author@example.test", hashed_password="unused")
    reader_user = UserModel(email="attachment-reader@example.test", hashed_password="unused")
    title = Title(label="Synthetic attachment role", gender="X")
    db.add_all([model, author_user, reader_user, title])
    await db.flush()
    profile = LlmProfile(label="Synthetic attachment profile", text_standard_llm_id=model.id)
    db.add(profile)
    await db.flush()
    author = Agent(code=f"author-{uuid4().hex}", first_name="Synthetic", last_name="Author",
                   user_id=author_user.id, title_id=title.id)
    worker = Agent(code=f"reader-{uuid4().hex}", first_name="Synthetic", last_name="Reader",
                   user_id=reader_user.id, title_id=title.id, profile_id=profile.id,
                   agent_driver="internal" if legacy_png else rust_driver.RUST_HARNESS.code)
    db.add_all([author, worker])
    await db.flush()
    for agent in (author, worker):
        await sync_integrated_service_connections(agent.id)
    if legacy_png:
        connection_ids = list(await db.scalars(select(Connection.id).where(
            Connection.agent_id == worker.id, Connection.active.is_(True),
        )))
        for connection_id in connection_ids:
            inventory = await list_available_connection_functions(connection_id)
            for entry in inventory["functions"]:
                if entry["source"] == "native" and entry["effective"]:
                    await set_connection_function_state(connection_id, entry["name"], "disabled", commit=False)
    skill = await skill_service.get_by_code("galaris")
    await skill_service.set_agent_authorization(skill.id, worker.id, "disabled")

    document = await document_service.create_document(
        owner_agent_id=author.id, title="Synthetic private report", content=f"<p>{cleartext}</p>", task_id=None,
    )
    document_uri = f"document://{document.id}"
    image = await file_share.resource_create(
        ResourceContext(author.id, "internal"), f"{document_uri}/attachments/", png, name="synthetic.png",
    )
    references = (image.uri,) if legacy_png else (document_uri, image.uri)
    await document_service.share_document(
        document.id, owner_agent_id=author.id, target_agent_id=worker.id, access="read", task_id=None,
    )

    async def create_task(resource_uris=references) -> Task:
        if legacy_png:
            task = await task_service.create(TaskCreate(
                label="Synthetic attachment task", objective="<p>Read the supplied attachments.</p>",
                forced_route="EXEC", forced_effort="standard", agent_id=worker.id,
                data={"resource_uris": list(resource_uris)},
            ), requester_user_id=reader_user.id)
            await _run_task(task.id)
            await db.refresh(task)
            assert task.status is TaskStatus.DISPATCH and task.get_dispatch_result().driver_code == "internal"
            return task
        task = Task(label="Synthetic attachment task", objective="<p>Read the supplied attachments.</p>",
                    status=TaskStatus.DISPATCH, forced_route="EXEC", forced_effort="standard",
                    agent=worker, requester_user_id=reader_user.id, data={"resource_uris": list(resource_uris)})
        db.add(task)
        await db.commit()
        return task

    # Observe the actual resolver under the worker's ACLs, without replacing authorization or storage.
    media_reads = []
    resolve_resource = file_share.resource_info
    read_descriptor = file_share.accessible_resource_info
    materialize = file_share.materialize_resource
    prepare = file_share.prepared_resource
    revoke_after_read = False
    document_id, author_id, worker_id = document.id, author.id, worker.id

    async def change_access(access):
        async with get_db_session():
            await document_service.share_document(
                document_id, owner_agent_id=author_id, target_agent_id=worker_id, access=access, task_id=None,
            )

    async def observe_info(ctx, uri, *args, **kwargs):
        if uri in references:
            media_reads.append(("info", uri))
        return await resolve_resource(ctx, uri, *args, **kwargs)

    async def observe_access(ctx, uri, *args, **kwargs):
        if uri in references:
            media_reads.append(("info", uri))
        return await read_descriptor(ctx, uri, *args, **kwargs)

    async def observe_materialize(ctx, uri, *args, **kwargs):
        if uri in references:
            media_reads.append(("materialize", uri))
        outcome = await materialize(ctx, uri, *args, **kwargs)
        if revoke_after_read and uri == image.uri:
            await change_access("none")
        return outcome

    def observe_prepare(ctx, uri, *args, **kwargs):
        if uri in references:
            media_reads.append(("prepare", uri))
        return prepare(ctx, uri, *args, **kwargs)

    monkeypatch.setattr(file_share, "resource_info", observe_info)
    monkeypatch.setattr(file_share, "accessible_resource_info", observe_access)
    monkeypatch.setattr(file_share, "materialize_resource", observe_materialize)
    monkeypatch.setattr(file_share, "prepared_resource", observe_prepare)

    sdk_imports: list[str] = []
    original_import = builtins.__import__
    sdk_adapters = {"app.llm.legacy_inference", "app.llm.legacy_protocol_decoder", "app.llm.pydantic_ai_utils"}

    def require_native_import(name, globals=None, locals=None, fromlist=(), level=0):
        package = globals.get("__package__") if globals else None
        module = resolve_name("." * level + name, package) if level and package else name
        for candidate in (module, *(f"{module}.{attribute}" for attribute in (fromlist or ()))):
            if candidate in sdk_adapters or candidate == "pydantic_ai" or candidate.startswith("pydantic_ai."):
                sdk_imports.append(candidate)
                raise ImportError(f"Native attachments must not import {candidate}.")
        return original_import(name, globals, locals, fromlist, level)

    provider_requests = []

    async def responses(incoming):
        assert incoming.headers.get("Authorization") == "Bearer synthetic-attachment-key"
        body = await incoming.json()
        provider_requests.append(body)
        assert body["stream"] is True
        wire = responses_sse({
            "id": f"synthetic-response-{len(provider_requests)}", "object": "response", "created_at": 1,
            "status": "completed", "model": body["model"],
            "output": [{"id": "answer", "type": "message", "role": "assistant", "status": "completed",
                        "content": [{"type": "output_text", "annotations": [], "text": answer}]}],
            "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
        }, empty_terminal=True)
        return web.Response(text=wire, content_type="text/event-stream")

    after_provider_commit = asyncio.Event()
    relay = rust_task_loop.relay_native_turn

    async def hold_first_completed_turn(*args, **kwargs):
        result = await relay(*args, **kwargs)
        if not after_provider_commit.is_set() and not kwargs["replay"]:
            # Stop the worker after the journaled provider reply, before its Task terminal checkpoint.
            after_provider_commit.set()
            await asyncio.Future()
        return result

    monkeypatch.setattr(rust_task_loop, "relay_native_turn", hold_first_completed_turn)

    async def lose_completed_ack(task):
        after_provider_commit.clear()
        waiting = asyncio.create_task(after_provider_commit.wait())
        first_worker = asyncio.create_task(_run_task(task.id))
        try:
            async with asyncio.timeout(15):
                await asyncio.wait({waiting, first_worker}, return_when=asyncio.FIRST_COMPLETED)
            await db.refresh(task)
            assert after_provider_commit.is_set(), (task.last_error, task.get_execution_result())
            assert not first_worker.done()
        finally:
            waiting.cancel()
            first_worker.cancel()
            await asyncio.gather(waiting, first_worker, return_exceptions=True)
        await db.refresh(task)
        assert first_worker.cancelled() and task.status is TaskStatus.DISPATCH and task.lease_token is None

    server = web.Application()
    server.router.add_post("/v1/responses", responses)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        monkeypatch.setattr(builtins, "__import__", require_native_import)
        task = await create_task()
        await lose_completed_ack(task)

        [sent] = provider_requests
        user_parts = [part for item in sent["input"] if item.get("role") == "user"
                      for part in item["content"] if isinstance(part, dict)]
        assert any(part.get("type") == "input_text" and cleartext in part.get("text", "") for part in user_parts) is not legacy_png
        assert {part["image_url"] for part in user_parts if part.get("type") == "input_image"} == {
            f"data:image/png;base64,{png_wire}",
        }
        assert (("prepare", document_uri) in media_reads) is not legacy_png
        assert ("materialize", image.uri) in media_reads
        first_reads = list(media_reads)
        [committed] = (await db.scalars(select(LLMInference).join(
            LLMInferenceAttempt, LLMInferenceAttempt.inference_id == LLMInference.id,
        ).join(LLMCall, LLMCall.inference_attempt_id == LLMInferenceAttempt.id).where(LLMCall.task_id == task.id))).all()
        assert committed.status == "completed"
        first_records = await _journal_records(db, task.id)
        assert str(task.id) in first_records and '"stream_decoder": "rust"' in first_records

        async with asyncio.timeout(15):
            await _run_task(task.id)
        await db.refresh(task)
        result = task.get_execution_result()
        assert task.status is TaskStatus.SUCCESS and result is not None and result.result == answer
        assert len(provider_requests) == 1
        if legacy_png:
            assert all(operation == "info" for operation, _ in media_reads[len(first_reads):])
        else:
            assert media_reads == first_reads
        [call] = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task.id))).all()
        assert call.status == "completed" and result.metadata["llm_call_ids"] == [str(call.id)]

        if legacy_png:
            await db.refresh(worker)
            assert worker.agent_driver == "internal" and result.metadata["driver_code"] == rust_driver.RUST_HARNESS.code
            attempts = (await db.scalars(select(TaskAttempt).where(
                TaskAttempt.task_id == task.id, TaskAttempt.phase == TaskStatus.DISPATCH.value,
            ).order_by(TaskAttempt.attempt_number))).all()
            assert len(attempts) == 2 and call.task_attempt_id == attempts[0].id
            [original, reopened] = [row.data["agent_run"] for row in attempts]
            assert original["task_admission"] == LEGACY_TEXT_TASK_ADMISSION
            assert original["request_limit"] == 1 and original["configured_driver_code"] == "internal"
            assert len(original[LEGACY_TASK_ATTACHMENT_TRACE_KEY]) == 64
            assert {**original, "attempt_id": reopened["attempt_id"]} == reopened

            revoked_replay = await create_task()
            await lose_completed_ack(revoked_replay)
            before_revocation = len(media_reads)
            await change_access("none")
            async with asyncio.timeout(15):
                await _run_task(revoked_replay.id)
            await db.refresh(revoked_replay)
            assert revoked_replay.status is TaskStatus.ERROR and len(provider_requests) == 2
            assert all(operation == "info" for operation, _ in media_reads[before_revocation:])
            assert answer not in (revoked_replay.execution_result or {}).get("result", "")

            await change_access("read")
            denied_before_send = await create_task()
            materializations = media_reads.count(("materialize", image.uri))
            revoke_after_read = True
            async with asyncio.timeout(15):
                await _run_task(denied_before_send.id)
            revoke_after_read = False
            await db.refresh(denied_before_send)
            assert denied_before_send.status is not TaskStatus.SUCCESS and len(provider_requests) == 2
            assert media_reads.count(("materialize", image.uri)) == materializations + 1
            assert not list(await db.scalars(select(LLMCall.id).where(LLMCall.task_id == denied_before_send.id)))

            await change_access("read")
            unsupported = await create_task((document_uri,))
            claim = await scheduler._claim_specific(unsupported.id, priority=0)
            assert claim is not None
            await db.refresh(unsupported)
            assert (await facade.build_run_request(unsupported)).driver_code == "internal"

            records = "\n".join((first_records, await _journal_records(db, task.id),
                                 await _journal_records(db, revoked_replay.id), await _journal_records(db, denied_before_send.id)))
            assert all(private not in records for private in (cleartext, png_marker, png_wire, png_marker.encode().hex()))
            assert not sdk_imports
            return

        await document_service.share_document(
            document.id, owner_agent_id=author.id, target_agent_id=worker.id, access="none", task_id=None,
        )
        denied = await create_task()
        async with asyncio.timeout(15):
            await _run_task(denied.id)
        await db.refresh(denied)
        assert denied.status in {TaskStatus.SUCCESS, TaskStatus.ERROR}
        assert len(provider_requests) <= 2
        denied_reads = media_reads[len(first_reads):]
        assert ("prepare", document_uri) not in denied_reads
        assert ("materialize", image.uri) not in denied_reads
        if len(provider_requests) == 2:
            assert {uri for operation, uri in denied_reads if operation == "info"} == set(references)

        denied_requests = json.dumps(provider_requests[1:])
        records = "\n".join((first_records, await _journal_records(db, task.id), await _journal_records(db, denied.id)))
        for private in (cleartext, png_marker, png_wire, png_marker.encode().hex()):
            assert private not in denied_requests and private not in records
        assert not sdk_imports
    finally:
        await runner.cleanup()
