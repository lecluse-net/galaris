"""Verify canonical declarations and authorized media input for native Tasks."""

import json
from base64 import b64decode
from contextlib import asynccontextmanager
from dataclasses import replace
from uuid import uuid4

import pytest
from pydantic import ValidationError

from app import file_share
from app.agent.contracts import AgentRunRequest, AgentSnapshot, ResolvedModel
from app.file_share import MaterializedResource, ResourceDescriptor
from app.harness.rust_task_attachments import (
    build_task_attachment_manifest, project_task_attachments, task_has_attachments,
)
from app.llm import LLM
from app.llm.contracts import TaskAttachmentManifest
from core.document import DocumentPage, PreparedDocument
from core.params import runtime_settings


def _request() -> AgentRunRequest:
    return AgentRunRequest(
        run_id=uuid4(), task_id=uuid4(),
        agent=AgentSnapshot(id=7, code="synthetic", first_name="Synthetic", last_name="Agent",
                            driver_code="rust_task_pilot"),
        driver_code="rust_task_pilot", effort="standard",
        objective="<p>Read <a href=\"document://00000000-0000-0000-0000-000000000001\">the document</a>.</p>",
        model=ResolvedModel(id=1, code="synthetic", model_name="synthetic", label="Synthetic",
                            requested_effort="standard"),
    )


@pytest.mark.parametrize(("fields", "expected"), [
    ({}, False),
    ({"task_data": {"text": "Just a link", "attachments": [], "file_ids": [], "resource_uris": []}}, False),
    ({"conversation_history": ({"text": "See file://synthetic"},)}, False),
    ({"task_data": {"resource_uris": ["file://00000000-0000-0000-0000-000000000001"]}}, True),
    ({"task_data": {"attachments": [{"id": str(uuid4())}]}}, True),
    ({"conversation_history": ({"text": "", "file_ids": [str(uuid4())]},)}, True),
    ({"attachments": ({"uri": "file://00000000-0000-0000-0000-000000000001"},)}, True),
    ({"task_data": {"attachments": "malformed declaration"}}, True),
])
def test_task_detects_declared_attachments_without_interpreting_objective_links(fields, expected):
    assert task_has_attachments(replace(_request(), **fields)) is expected


@pytest.mark.parametrize("payload", [
    {"groups": [{"history_index": None, "uris": ["https://resource.example.test/private?token=synthetic-secret"]}]},
    {"groups": [{"history_index": None, "uris": ["https://resource.example.test/unsigned"]}]},
    {"groups": [{"history_index": None, "uris": ["data:image/png;base64,private-bytes"]}]},
    {"groups": [{"history_index": None, "uris": [], "text": "synthetic-private-report"}]},
    {"history_size": 1, "groups": [{"history_index": 1, "uris": [], "unavailable": True}]},
    {"history_size": "1", "groups": []},
    {"history_size": 1, "groups": [{"history_index": True, "uris": [], "unavailable": True}]},
    {"history_size": 1, "groups": [
        {"history_index": None, "uris": [], "unavailable": True},
        {"history_index": 0, "uris": [], "unavailable": True},
    ]},
    {"history_size": 1, "groups": [
        {"history_index": 0, "uris": ["file://00000000-0000-0000-0000-000000000001"]},
        {"history_index": None, "uris": ["file://00000000-0000-0000-0000-000000000001"]},
    ]},
])
def test_task_manifest_refuses_private_content_noncanonical_references_and_invalid_positions(payload):
    with pytest.raises(ValidationError) as error:
        TaskAttachmentManifest.model_validate(payload)
    assert not any(secret in str(error.value) for secret in (
        "synthetic-secret", "unsigned", "private-bytes", "synthetic-private-report",
    ))


@pytest.mark.asyncio
@pytest.mark.parametrize("protocol", ["chat", "responses"])
async def test_task_projection_keeps_media_with_its_source_message_and_rechecks_access(monkeypatch, tmp_path, protocol):
    photo_id, pdf_id = uuid4(), uuid4()
    photo_uri = f"synthetic-camera://room/{photo_id}"
    pdf_uri = f"file://{pdf_id}"
    request = replace(_request(), task_data={
        "file_ids": [str(photo_id)], "service_code": "synthetic-camera", "room_external_id": "room",
    }, conversation_history=(
        {"text": "The original report", "sender_is_ai": True, "resource_uris": [pdf_uri, photo_uri]},
        {"text": "The earlier reply"},
    ))
    model = LLM(input_image=True, input_file=True, context_length=32_000)
    materialized = []
    checked = []
    revoked = False

    async def info(ctx, uri):
        assert ctx.agent_id == request.agent_id and ctx.task_id == request.task_id
        checked.append(uri)
        if revoked and uri == photo_uri:
            raise PermissionError("synthetic private provider detail")
        if uri == photo_uri:
            return ResourceDescriptor(uri=uri, name="photo.JPG", media_type="image/jpg", size=4)
        assert uri == pdf_uri
        return ResourceDescriptor(uri=uri, name="report.pdf", media_type="application/pdf", size=7)

    async def materialize(ctx, uri, path, *, max_bytes):
        assert ctx.agent_id == request.agent_id and ctx.task_id == request.task_id
        assert uri == photo_uri and max_bytes == 4
        materialized.append(path)
        path.write_bytes(b"jpeg")
        return MaterializedResource(uri, "photo.JPG", "image/jpeg", 4)

    @asynccontextmanager
    async def prepared(ctx, uri):
        assert ctx.agent_id == request.agent_id and ctx.task_id == request.task_id and uri == pdf_uri
        yield PreparedDocument(
            name="report.pdf", media_type="application/pdf", sha256="synthetic",
            pages=[DocumentPage(number=1, text="Synthetic private report text")],
        ), tmp_path

    monkeypatch.setattr(file_share, "resource_info", info)
    monkeypatch.setattr(file_share, "materialize_resource", materialize)
    monkeypatch.setattr(file_share, "prepared_resource", prepared)

    # Create and reopen the same manifest via the database JSON representation.
    # Neither the source message nor its content needed by the worker is saved.
    serialized = build_task_attachment_manifest(request).model_dump_json()
    assert "The original report" not in serialized and "The earlier reply" not in serialized
    assert json.loads(serialized) == {"history_size": 2, "groups": [
        {"history_index": 0, "uris": [pdf_uri], "unavailable": False},
        {"history_index": None, "uris": [photo_uri], "unavailable": False},
    ]}
    manifest = TaskAttachmentManifest.model_validate(json.loads(serialized))

    async def project():
        return await project_task_attachments(
            manifest, model, agent_id=request.agent_id, task_id=request.task_id,
            max_binary_bytes=4, prompt=request.objective, system_prompt="",
        )

    historic, current = await project()
    assert historic.history_index == 0 and current.history_index is None
    assert checked[0] == photo_uri and checked.count(photo_uri) == 1
    assert "Synthetic private report text" not in repr(historic)
    assert "Synthetic private report text" in json.dumps(historic.wire_content(protocol))
    assert all(part["type"] in {"text", "input_text"} for part in historic.wire_content(protocol))
    assert photo_uri not in json.dumps(historic.wire_content(protocol))
    image = current.wire_content(protocol)[-1]
    if protocol == "chat":
        assert image["type"] == "image_url"
        url = image["image_url"]["url"]
    else:
        assert image["type"] == "input_image" and image["detail"] == "auto"
        url = image["image_url"]
    assert url.startswith("data:image/jpeg;base64,") and b64decode(url.split(",", 1)[1]) == b"jpeg"
    assert len(materialized) == 1 and not materialized[0].exists()

    revoked = True
    _, reopened = await project()
    assert all(part["type"] in {"text", "input_text"} for part in reopened.wire_content(protocol))
    notice = json.dumps(reopened.wire_content(protocol))
    assert "access denied" in notice and photo_uri in notice
    assert "synthetic private provider detail" not in notice
    assert len(materialized) == 1


@pytest.mark.asyncio
async def test_task_projection_signals_missing_unsupported_and_oversized_attachments(monkeypatch):
    private_ref = "https://resource.example.test/opaque.bin?token=synthetic-secret"
    opaque_ref = f"file://{uuid4()}"
    photo_ref = f"file://{uuid4()}"
    request = replace(_request(), attachments=(
        {"uri": private_ref}, {"uri": photo_ref}, {"uri": opaque_ref}, {"uri": "/outside-the-provider-contract"},
    ))
    checked = []

    async def info(ctx, uri):
        checked.append(uri)
        if uri == opaque_ref:
            return ResourceDescriptor(uri=uri, name="opaque.bin", media_type="application/octet-stream", size=1)
        assert uri == photo_ref
        return ResourceDescriptor(uri=uri, name="photo.png", media_type="image/png", size=11)

    async def no_download(*args, **kwargs):
        pytest.fail("An unsupported or over-budget attachment should not be downloaded.")

    monkeypatch.setattr(file_share, "resource_info", info)
    monkeypatch.setattr(file_share, "materialize_resource", no_download)
    monkeypatch.setattr(runtime_settings, "PYDANTIC_AI_BINARY_INPUT_MAX_BYTES", 1024)
    serialized = build_task_attachment_manifest(request).model_dump_json()
    assert "synthetic-secret" not in serialized and "resource.example.test" not in serialized
    assert "outside-the-provider-contract" not in serialized
    manifest = TaskAttachmentManifest.model_validate_json(serialized)
    (current,) = await project_task_attachments(
        manifest, LLM(input_image=True, context_length=32_000), agent_id=request.agent_id, task_id=request.task_id,
        max_binary_bytes=10, prompt=request.objective, system_prompt="",
    )
    notice = json.dumps(current.wire_content("responses"))
    assert checked == [photo_ref, opaque_ref]
    assert "canonical resource could not be resolved" in notice
    assert "format unsupported" in notice and "remaining native media byte budget" in notice
    assert photo_ref in notice
    assert "synthetic-secret" not in notice and "outside-the-provider-contract" not in notice
