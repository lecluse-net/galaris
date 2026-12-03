"""Check the transient provider body and its binding to the durable Task turn."""

from uuid import uuid4

import pytest
from pydantic import ValidationError

from app.harness.rust_task_attachments import TaskAttachmentGroup
from app.llm.contracts import InferenceRequestAdapter, ProtocolInferenceRequest, TaskAttachmentManifest, TaskAttachmentRefGroup
from app.llm.facade import EmbeddedTaskInference
import inference_composition


def _request(protocol):
    origin = EmbeddedTaskInference(
        agent_id=11, attempt_id=uuid4(), run_id=uuid4(), task_id=uuid4(), model_id=12, model_code="synthetic-model",
    )
    messages = [
        {"role": "user", "content": "Earlier request"},
        {"role": "assistant", "content": "Earlier response"},
        {"role": "user", "content": "Current Task"},
        {"role": "assistant", "content": "Later response"},
    ]
    body = {"input": messages, "stream": True} if protocol == "responses" else {
        "messages": [{"role": "system", "content": "Use authorized sources."}, *messages], "stream": True,
    }
    return ProtocolInferenceRequest(
        schema_version="galaris.task-attachment-inference-request/v1", protocol=protocol, body=body,
        rust_transport=True, allow_profile_fallback=False, profile_fallback_resolved=True, embedded_origin=origin,
        llm_id=origin.model_id, task_id=origin.task_id, agent_id=origin.agent_id, agent_run_id=origin.run_id,
        task_attempt_id=origin.attempt_id, purpose=origin.purpose, prompt="Current Task",
        task_attachments=TaskAttachmentManifest(history_size=2, groups=tuple(
            TaskAttachmentRefGroup(history_index=index, uris=(f"document://{uuid4()}",)) for index in (0, 1, None)
        )),
    )


@pytest.mark.asyncio
@pytest.mark.parametrize("protocol", ["chat", "responses"])
async def test_attachment_composition_preserves_positions_and_fences_provider_io(protocol, monkeypatch):
    request = _request(protocol)
    durable = request.model_dump_json()
    steps = []

    async def authorize(origin, *, model_loop=False):
        assert origin == request.embedded_origin and model_loop
        steps.append("lease")

    async def authorize_attachment(origin):
        assert origin == request.embedded_origin
        steps.append("lease")
        return None

    async def release():
        pass

    async def project(manifest, _model, **scope):
        steps.append("materialize")
        assert manifest == request.task_attachments
        assert scope["agent_id"] == request.agent_id and scope["task_id"] == request.task_id
        return tuple(TaskAttachmentGroup(index, (f"Synthetic private part {index}",)) for index in (0, 1, None))

    monkeypatch.setattr(EmbeddedTaskInference, "authorize", authorize)
    monkeypatch.setattr(EmbeddedTaskInference, "authorize_attachment_delivery", authorize_attachment)
    monkeypatch.setattr(inference_composition, "release_db_transaction", release)
    monkeypatch.setattr(inference_composition, "project_task_attachments", project)
    physical = await inference_composition.compose_task_attachment_body(request, object())
    key = "messages" if protocol == "chat" else "input"
    first = int(protocol == "chat")
    messages = physical[key][first:]
    assert [message["role"] for message in messages] == ["user", "assistant", "user", "user", "assistant"]
    assert messages[0]["content"][-1]["text"] == "Synthetic private part 0"
    assert messages[1]["content"] == "Earlier response"
    assert messages[2]["content"][-1]["text"] == "Synthetic private part 1"
    assert messages[3]["content"][-1]["text"] == "Synthetic private part None"
    assert messages[4]["content"] == "Later response"
    assert steps == ["lease", "materialize", "lease"]
    assert request.model_dump_json() == durable and "Synthetic private part" not in durable
    assert InferenceRequestAdapter.validate_json(durable) == request


@pytest.mark.parametrize("invalid", [
    {"schema_version": "galaris.protocol-inference-request/v1"},
    {"task_attachments": None},
    {"agent_id": 24},
    {"sdk_request": True},
    {"allow_profile_fallback": True},
])
def test_attachment_request_cannot_be_read_as_an_unbound_or_sdk_exchange(invalid):
    durable = _request("responses").model_dump(mode="json")
    with pytest.raises(ValidationError, match="requires a bound native Task inference"):
        InferenceRequestAdapter.validate_python({**durable, **invalid})
