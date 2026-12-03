"""Deliver a saved SDK reply without entering the generator again."""

from app.agent import HarnessCheckpointError, conversation_reply_text, message_prompt
from app.agent.contracts import AIMessage, ExecutionResult, TaskMessage
from app.conversation.contracts import ConversationOutcome, ConversationTaskNotVisibleError, ConversationTurn, LegacyChatReplySource
from app.conversation.facade import require_conversation_task_visibility
from app.llm.facade import LegacyChatTaskRead, read_legacy_chat_reply
from app.messenger import build_conversation_session, get_chat_message
from app.services.contracts import ToolCallRejectedError
from app.services.facade import require_enabled_conversation_read

from .checkpoint import SavedChatTaskRead, historical_chat_reply


def _read_binding(read: SavedChatTaskRead) -> LegacyChatTaskRead:
    return {"task_uri": read.task_uri, "provider_response_id": read.provider_response_id,
            "item_id": read.provider_item_id, "call_id": read.tool_call_id,
            "started_at": read.started_at, "finished_at": read.finished_at, "result": read.result}


async def _verified_prior_text(
    source: LegacyChatReplySource, current: TaskMessage, saved: tuple[str, ...],
    *, chat_completions: bool,
) -> tuple[str, ...]:
    """Use the same bounded room journal as the former controller, under the renewed claim."""
    if (len(saved) != 4 or current.messenger_message_id is None or current.room_id != source.room_id
            or current.sender_agent_id is not None or current.sender_is_ai or current.file_ids
            or current.sender_external_id != f"user:{source.requester_user_id}"):
        raise HarnessCheckpointError("The saved Chat reply lacks its original room cursor.")
    snapshot = await build_conversation_session(
        connection_id=source.connection_id, agent_id=source.agent_id, platform="internal", room_id=str(source.room_id),
        current_message_id=str(current.messenger_message_id), preserve_complete_messages=True,
        excluded_message_ids=(str(current.messenger_message_id), current.external_message_id),
    )
    if snapshot.truncated or len(snapshot.messages) != len(saved):
        raise HarnessCheckpointError("The saved Chat reply no longer has the same complete room history.")
    projected: list[str] = []
    observed = {current.messenger_message_id}
    for index, raw in enumerate(snapshot.messages):
        row = TaskMessage.model_validate(raw)
        human = index % 2 == 0
        speaker_matches = (row.sender_agent_id is None and not row.sender_is_ai
                           and row.sender_external_id == f"user:{source.requester_user_id}" if human
                           else row.sender_agent_id == source.agent_id and row.sender_is_ai)
        if (row.room_id != source.room_id or row.platform != "internal" or row.service_code != "chat"
                or row.messenger_message_id is None or row.messenger_message_id in observed
                or row.resource_references or row.file_ids or not row.text.strip() or not speaker_matches):
            raise HarnessCheckpointError("The saved Chat reply history includes a different audience or resource.")
        # A session's assistant label is a rendering convenience. The actual
        # journal author and current viewer rights come from Messenger itself.
        visible = await get_chat_message(source.requester_user_id, source.room_id, row.messenger_message_id)
        if (visible is None or visible.sender is None or visible.files or visible.resource_uris
                or visible.interaction is not None or visible.interaction_answer is not None
                or visible.deep_submission_id is not None or visible.mcp_presentations
                or visible.text != row.text or int(visible.created_at.timestamp()) != row.timestamp
                or visible.direction != ("inbound" if human else "outbound")
                or visible.sender.is_ai == human or (visible.sender.galaris_user_id != source.requester_user_id if human
                                                    else visible.sender.agent_id != source.agent_id)):
            raise HarnessCheckpointError("The saved Chat reply history is no longer visible with its original authors.")
        observed.add(row.messenger_message_id)
        rendered = message_prompt(row, self_agent_id=source.agent_id)
        if saved[index] != rendered:
            raise HarnessCheckpointError("The saved Chat reply no longer matches an earlier room message.")
        # The historical Chat SDK maps TextPart verbatim, including the
        # assistant envelope. The Responses profile used the stripped text.
        projected.append(rendered if human or chat_completions else conversation_reply_text(rendered))
    return tuple(projected)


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
    chat_completions = saved.item_id is None
    prior_text = await _verified_prior_text(source, current, saved.prior_text,
                                           chat_completions=chat_completions) if saved.prior_text else ()
    reads = saved.task_read_sequence or ((saved.task_read,) if saved.task_read is not None else ())

    async def reauthorize_task_reads() -> None:
        try:
            for read in reads:
                await require_enabled_conversation_read(turn.agent_id, "task_get", {"task_id": read.task_uri},
                                                        resources={"conversation_turn": turn})
                await require_conversation_task_visibility(turn, read.task_uri)
        except (PermissionError, ConversationTaskNotVisibleError, ToolCallRejectedError) as exc:
            raise PermissionError("The saved Chat Task read is no longer authorized.") from exc

    async def reauthorize_chat_history() -> None:
        # Delivery runs under the replacement claim. A previous successful
        # observation does not authorize an intervening history edit.
        await _verified_prior_text(source, current, saved.prior_text, chat_completions=True)

    if reads:
        await reauthorize_task_reads()
    sequence = saved.task_read_sequence
    receipt = await read_legacy_chat_reply(
        turn.round_id, turn.agent_id, source.requester_user_id, started=source.started_at, finished=source.finished_at,
        prompt=saved.prompt, model=saved.model, provider_response_id=saved.provider_response_id,
        item_id=saved.item_id, text=saved.text, prior_text=prior_text,
        task_read=_read_binding(saved.task_read) if saved.task_read is not None else None,
        task_read_sequence=(_read_binding(sequence[0]), _read_binding(sequence[1])) if sequence is not None else None,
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
    if reads:
        result.usage.tool_calls = len(reads)
    for read in reads:
        result.add_message(AIMessage(type="tool", tool_name="task_get", content="", tool_arguments={"task_id": read.task_uri},
            tool_result={"resource_uri": read.task_uri, "status": read.result.get("status")},
            tool_call_external_id=read.tool_call_id, stream_mode="snapshot", stream_id=f"tool:{read.operation_id}"))
    if sequence is not None:
        result.metadata["source_task_read_call_ids"] = receipt.metadata["source_task_read_call_ids"]
        result.metadata["source_task_read_operation_ids"] = [str(read.operation_id) for read in reads]
    elif saved.task_read is not None:
        result.metadata["source_task_read_call_id"] = receipt.metadata["source_task_read_call_id"]
        result.metadata["source_task_read_operation_id"] = str(saved.task_read.operation_id)
    result.reconcile_terminal_text(answer)
    reauthorize = (reauthorize_task_reads if reads
                   else reauthorize_chat_history if chat_completions and prior_text else None)
    return ConversationOutcome(answer, execution_result=result, legacy_chat_reply_source=source,
                               reauthorize_legacy_chat_reply=reauthorize)
