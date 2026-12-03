"""Deliver a saved SDK reply without entering the generator again."""

from app.agent import HarnessCheckpointError, conversation_reply_text, message_prompt
from app.agent.contracts import ExecutionResult, TaskMessage
from app.conversation.contracts import ConversationOutcome, ConversationTurn
from app.llm.facade import read_legacy_chat_reply

from .checkpoint import historical_chat_reply


async def resume_legacy_chat_reply(turn: ConversationTurn) -> ConversationOutcome | None:
    if (turn.origin != "text" or turn.driver_code != "internal" or turn.force_response or turn.sender_is_ai
            or turn.messaging_context.get("platform") != "internal" or turn.messaging_context.get("room_kind") != "direct"
            or turn.attempt <= 1 or turn.editor_tool_surface is not None or turn.desktop_screen_session is not None
            or turn.display_context or turn.direct_task_requested or turn.omitted_input_count or len(turn.messages) != 1):
        return None
    saved = historical_chat_reply(turn.resume_checkpoint, turn.round_id)
    if saved is None:
        return None
    # Once this old response claims to be terminal, do not build a replacement
    # SDK agent if its binding is incomplete (or revoked since the claim).
    current = TaskMessage.model_validate(turn.messages[0])
    if (current.resource_references or message_prompt(current) != saved.prompt
            or turn.source_request != saved.prompt or turn.legacy_chat_reply_source is None):
        raise HarnessCheckpointError("The saved Chat reply does not match the admitted input.")
    source = await turn.legacy_chat_reply_source()
    receipt = await read_legacy_chat_reply(
        turn.round_id, turn.agent_id, source.requester_user_id, started=source.started_at, finished=source.finished_at,
        prompt=saved.prompt, model=saved.model, provider_response_id=saved.provider_response_id,
        item_id=saved.item_id, text=saved.text,
    )
    answer = conversation_reply_text(saved.text).strip()
    if receipt is None or not answer:
        raise HarnessCheckpointError("The saved Chat reply lacks its original completed provider exchange.")
    result = ExecutionResult(prompt=saved.prompt, system_prompt=receipt.system_prompt, result=answer,
        cost=receipt.cost, execution_time=receipt.execution_time, usage=receipt.usage.model_copy(deep=True), metadata={
            "run_id": str(turn.round_id), "conversation_round_id": str(turn.round_id), "agent_id": turn.agent_id,
            "driver_code": "internal", "model_name": saved.model, "llm_call_id": receipt.metadata["llm_call_id"],
            "legacy_chat_reply_recovered": True, "source_round_attempt_id": str(source.attempt_id),
        })
    result.reconcile_terminal_text(answer)
    return ConversationOutcome(answer, execution_result=result, legacy_chat_reply_source=source)
