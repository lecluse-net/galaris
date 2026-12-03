"""Lookup a legacy conversation's completed Responses exchange without submitting one."""

import json
from datetime import datetime
from math import isfinite
from uuid import UUID

from sqlalchemy import or_, select

from app.agent.contracts import AIResult
from core.database import get_db
from core.util import as_dict, as_list

from .contracts import ProtocolInferenceRequest
from .inference_reader import snapshot
from .models import LLMCall, LLMInferenceAttempt
from .purposes import LLMCallPurpose


async def read_legacy_chat_reply(
    round_id: UUID, agent_id: int, requester: int, *, started: datetime, finished: datetime,
    prompt: str, model: str, provider_response_id: str, item_id: str, text: str,
) -> AIResult | None:
    """Use the original physical receipt and its committed inference result together."""
    # This cohort has no extra dispatch, media or other billed operation to
    # reconstruct. Discover only by the two indexed source references, not text.
    calls = (await get_db().scalars(select(LLMCall).where(or_(
        LLMCall.conversation_round_id == round_id, LLMCall.agent_run_id == round_id,
    )).limit(2).execution_options(include_historized=True))).all()
    if len(calls) != 1:
        return None
    [call] = calls
    if (call.agent_run_id != round_id or call.conversation_round_id != round_id or call.agent_id != agent_id
            or call.purpose != LLMCallPurpose.CONVERSATION_TEXT or call.status != "completed" or not call.stream
            or call.requester_user_id not in (None, requester) or call.user_id != requester
            or call.task_id is not None or call.task_attempt_id is not None or call.deep_session_id is not None
            or call.deep_submission_id is not None or call.process_run_id is not None or call.media_generation_id is not None
            or call.fallback_profile_id is not None or call.correlation_ref is not None or call.inference_attempt_id is None
            or call.llm_id is None or call.provider_code != "openai-api" or call.is_subscription or call.effective_model != model
            or call.completed_at is None or not started <= call.started_at <= call.completed_at <= finished
            or call.finish_reason != "stop" or call.reasoning or call.tool_calls or call.response_text != text
            or not isfinite(call.cost) or call.cost < 0 or len(call.raw_response) > 256_000):
        return None
    try:
        terminal = as_dict(json.loads(call.raw_response))
    except (ValueError, RecursionError):
        return None
    outputs = as_list(terminal.get("output"))
    if (terminal.get("object") != "response" or terminal.get("status") != "completed"
            or terminal.get("id") != provider_response_id or terminal.get("model") != model
            or terminal.get("error") is not None or terminal.get("incomplete_details") is not None or len(outputs) != 1):
        return None
    item = as_dict(outputs[0])
    parts = as_list(item.get("content"))
    if (item.get("type") != "message" or item.get("role") != "assistant" or item.get("status") != "completed"
            or item.get("id") != item_id or len(parts) != 1):
        return None
    part = as_dict(parts[0])
    if part.get("type") != "output_text" or part.get("text") != text or part.get("annotations") not in ([], None):
        return None

    inference_id = await get_db().scalar(select(LLMInferenceAttempt.inference_id).where(
        LLMInferenceAttempt.id == call.inference_attempt_id,
    ))
    if inference_id is None:
        return None
    journal = await snapshot(inference_id)
    request = journal.request
    if (journal.status != "completed" or journal.replay_of_id is not None or len(journal.attempts) != 1
            or not isinstance(request, ProtocolInferenceRequest) or not request.sdk_request or request.protocol != "responses"
            or request.embedded_origin is not None or request.profile_fallback is not None or request.correlation_ref is not None
            or request.conversation_round_id != round_id or request.agent_run_id != round_id or request.agent_id != agent_id
            or request.task_id is not None or request.deep_session_id is not None or request.process_run_id is not None
            or request.purpose != LLMCallPurpose.CONVERSATION_TEXT or request.llm_id != call.llm_id
            or request.body.get("stream") is not True or request.body.get("store") is not False
            or request.body.get("model") not in (call.requested_model, model)
            or request.body.get("tool_choice") not in (None, "auto", "none")
            or any(request.body.get(key) is not None for key in ("previous_response_id", "conversation", "prompt"))):
        return None
    output_format = as_dict(request.body.get("text")).get("format")
    if output_format is not None and as_dict(output_format).get("type") != "text":
        return None
    inputs = as_list(request.body.get("input"))
    if len(inputs) != 1:
        return None
    user = as_dict(inputs[0])
    # The historical SDK emits the content array; the raw Responses primitive
    # also accepted the equivalent single inline text.
    if (user.get("role") != "user" or user.get("type") not in (None, "message")
            or user.get("content") not in (prompt, [{"type": "input_text", "text": prompt}])):
        return None
    [attempt] = journal.attempts
    result = attempt.result
    if (attempt.status != "completed" or attempt.id != call.inference_attempt_id or attempt.call_ids != [call.id]
            or result is None or not result.success or result.cost != call.cost or result.result != text
            or result.tools_used or result.structured_output is not None
            or any(message.type != "text" or not message.success for message in result.messages)
            or result.metadata.get("llm_call_id") != str(call.id)):
        return None
    return result
