"""Provider oracle for the real first-message Topic creation stage."""

import asyncio
import json

import pytest
from aiohttp import web
from sqlalchemy import select

from app.llm import LLM, LLMProvider, llm_service, model_usages
from app.llm.models import LLMCall, LLMProviderPermit
from app.topic import runtime_topic_detection_dependencies
from core.util import get_encryption_service
from tests.conftest import responses_sse  # noqa: F401


MODEL = "deepseek/deepseek-v4.1-flash-1017"
KEY = "synthetic-topic-creation-key"
PURPOSE = "dream.topic_creation"
WINDOW = "1. [CURRENT MESSAGE] I would like to try hand weaving with local flax."
SCHEMA_MARKER = "\n\nReturn a JSON object matching this schema:\n"
SCHEMA = {
    "additionalProperties": False,
    "properties": {
        "confidence": {"default": 1.0, "maximum": 1.0, "minimum": 0.0, "title": "Confidence", "type": "number"},
        "description": {"default": "", "maxLength": 4000, "title": "Description", "type": "string"},
        "keywords": {"items": {"type": "string"}, "maxItems": 20, "title": "Keywords", "type": "array"},
        "reason": {"default": "", "maxLength": 500, "title": "Reason", "type": "string"},
        "title": {"maxLength": 500, "minLength": 1, "title": "Title", "type": "string"},
    },
    "required": ["title"], "title": "_TopicCreationDecision", "type": "object",
}


@pytest.mark.asyncio
@pytest.mark.parametrize("outcome", ["valid", "corrected", "truncated"])
async def test_bootstrap_dream_first_topic_uses_closed_prompted_text(
    inference_db, unused_tcp_port, responses_sse, outcome,
):
    db = inference_db
    provider = (await db.scalars(select(LLMProvider).where(LLMProvider.catalog_code == "openrouter"))).one()
    model = (await db.scalars(select(LLM).where(LLM.llm_name == MODEL, LLM.llm_provider_id == provider.id))).one()
    provider.is_active = True
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/api/v1"
    provider.api_key = get_encryption_service().encrypt(KEY)
    await db.commit()
    selected = await llm_service.get_profile_llm_for_agent_id(model_usages.DREAM, None)
    assert selected is not None and selected.id == model.id
    assert await llm_service.get_profile_reasoning_effort_for_agent_id(model_usages.DREAM, None) == "none"
    detection = await runtime_topic_detection_dependencies(task_id=None, agent_id=None)
    requests = []
    answer = {
        "title": "  Hand weaving  ",
        "description": "  Textile practices. ",
        "keywords": [" flax ", "", "weaving", "flax"],
        "confidence": .8,
        "reason": "  The subject is textile practice.  ",
    }

    async def upstream(request):
        body = await request.json()
        requests.append((request.path, request.headers["Authorization"], body))
        turn = len(requests)
        contents = '{"description":"A title is required."}' if outcome == "corrected" and turn == 1 else json.dumps(answer)
        terminal = {
            "id": f"resp_synthetic_topic_{turn}", "object": "response", "model": MODEL, "status": "completed",
            "output": [{
                "id": f"msg_synthetic_topic_{turn}", "type": "message", "role": "assistant", "status": "completed",
                "content": [{"type": "output_text", "text": contents, "annotations": []}],
            }],
            "usage": {"input_tokens": 40 + turn, "output_tokens": 8, "total_tokens": 48 + turn, "cost": .00001 * turn},
        }
        wire = responses_sse(terminal)
        if outcome == "truncated":
            response = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
            await response.prepare(request)
            await response.write(wire.split("\n\n")[0].encode() + b"\n\n")
            await response.write_eof()
            return response
        return web.Response(text=wire, content_type="text/event-stream")

    server = web.Application()
    server.router.add_post("/{path:.*}", upstream)
    runner = web.AppRunner(server)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(10):
            if outcome == "truncated":
                with pytest.raises((ValueError, RuntimeError)):
                    await detection.model.classify_current_message(rendered_window=WINDOW, candidates=[])
            else:
                result, cost = await detection.model.classify_current_message(rendered_window=WINDOW, candidates=[])
                assert result.action == "create" and result.topic_id is None
                assert (result.title, result.description, result.keywords) == ("Hand weaving", "Textile practices.", ["flax", "weaving"])
                assert result.confidence == .8 and result.reason == "The subject is textile practice."
                assert cost == pytest.approx(.00003 if outcome == "corrected" else .00001)
        assert len(requests) == (2 if outcome == "corrected" else 1)
        original_messages = requests[0][2]["input"]
        for index, (path, auth, body) in enumerate(requests):
            assert path == "/api/v1/responses" and auth == f"Bearer {KEY}"
            assert (body["model"], body["stream"], body["store"], body["temperature"]) == (MODEL, True, False, 0.0)
            assert body["reasoning"] == {"effort": "none"}
            assert not ({"tools", "tool_choice", "previous_response_id"} & body.keys())
            assert [message["role"] for message in body["input"][:2]] == ["system", "user"]
            original, schema = body["input"][1]["content"].split(SCHEMA_MARKER)
            assert WINDOW in original and "Creation stage:" in original
            assert json.loads(schema) == SCHEMA
            if index:
                assert body["input"] == [*original_messages,
                    {"role": "assistant", "content": '{"description":"A title is required."}'},
                    {"role": "user", "content": "title: Field required"},
                ]
            else:
                assert len(original_messages) == 2
        calls = (await db.scalars(select(LLMCall).where(
            LLMCall.llm_id == model.id, LLMCall.purpose == PURPOSE,
        ).order_by(LLMCall.started_at))).all()
        assert len(calls) == len(requests)
        for index, call in enumerate(calls, start=1):
            assert await db.get(LLMProviderPermit, call.id) is None
            if outcome != "truncated":
                assert call.upstream_request_id == f"resp_synthetic_topic_{index}"
                assert (call.input_tokens, call.output_tokens, call.total_tokens) == (40 + index, 8, 48 + index)
                assert call.inference_cost == pytest.approx(.00001 * index)
    finally:
        await runner.cleanup()
