"""Use the Rust turn loop to submit one explicitly requested Chat Task."""

import asyncio
from collections.abc import Awaitable, Callable
from html import escape
from uuid import UUID, uuid4

from httpx import InvalidURL, URL
from pydantic import BaseModel, JsonValue

from app.agent import get_agent_record
from app.agent.contracts import AIMessage, AIResult, AgentRunCheckpoint, ExecutionResult, ResolvedModel, TaskMessage
from app.conversation import (
    ConversationExecutionError, ConversationOutcome, ConversationSuperseded, ConversationTurn, run_preparation,
)
from app.conversation.facade import recover_conversation_task_creation
from app.llm import LLM, LLMCallPurpose, llm_service, model_usages
from app.llm.contracts import RustConversationTaskCreation, RustTaskCreationOutcome
from app.llm.facade import (
    EmbeddedRoundInference, run_rust_conversation_creation, rust_conversation_creation_available,
    rust_task_objective_available,
)
from app.services import list_enabled_native_mcp_definitions
from app.services.contracts import ToolExecutionContext, tool_execution
from app.services.facade import AuthorizationClosed, AuthorizationRequired, authorization_status, finish_action
from core import settings
from core.database import release_db_transaction
from core.i18n import t
from core.native_runtime import RuntimeFeature, runtime_binary

from .contracts import RUST_HARNESS_CODE
from .mcp_toolset import mount_native_conversation_tool


_CHECKPOINT_KEY = "rust_task_creation"
_TOOL = "task_run"
_DIRECTIVES = {"crée une tâche", "créer une tâche", "create a task"}


class _CreationCheckpoint(BaseModel):
    arguments: dict[str, str]
    origin: EmbeddedRoundInference
    provider_id: int
    provider_url: str
    model_name: str
    call_id: str
    operation_id: UUID
    items: list[dict[str, JsonValue]]
    first: AIResult
    request_id: UUID | None = None
    continuation: str | None = None


def _creation_request(turn: ConversationTurn) -> tuple[str, dict[str, str]] | None:
    if (turn.origin != "text" or turn.force_response or len(turn.messages) != 1
            or turn.sender_is_ai or turn.display_context or turn.editor_tool_surface is not None
            or turn.messaging_context.get("platform") != "internal"):
        return None
    message = TaskMessage.model_validate(turn.messages[0])
    prompt = message.text.strip()
    directive, _, objective = prompt.partition(":")
    objective = objective.strip()
    if (directive.strip().casefold() not in _DIRECTIVES or not 0 < len(objective) <= 1200
            or message.resource_references):
        return None
    return prompt, {"objective": f"<p>{escape(objective, quote=False)}</p>", "label": " ".join(objective.split())[:120]}


def _fresh_internal_creation(turn: ConversationTurn) -> bool:
    requester = turn.messaging_context.get("requester_user_id")
    return (not settings.is_dev and turn.driver_code == "internal" and turn.attempt == 1
            and turn.messaging_context.get("room_kind") == "direct" and isinstance(requester, int) and requester > 0
            and not turn.omitted_input_count and turn.desktop_screen_session is None
            and not any(turn.messages[0].get(key) for key in ("files", "file_ids", "attachments"))
            and runtime_binary(RuntimeFeature.PRODUCTION_EMBEDDED_HARNESS) is not None)


def _direct_openrouter(creation_model: LLM) -> bool:
    provider = creation_model.provider
    if provider.catalog_code != "openrouter" or not provider.is_active or creation_model.is_subscription:
        return False
    try:
        url = URL(provider.base_url)
    except InvalidURL:
        return False
    return (url.raw_path.rstrip(b"/") == b"/api/v1" and not (url.userinfo or url.query or url.fragment)
            and ((url.scheme == "https" and url.host == "openrouter.ai" and url.port is None)
                 or (url.scheme == "http" and url.host in {"127.0.0.1", "::1"})))


async def try_rust_task_creation(turn: ConversationTurn) -> ConversationOutcome | None:
    previous = turn.resume_checkpoint
    persisted = previous.data.get(_CHECKPOINT_KEY) if previous is not None else None
    if previous is not None and persisted is None:
        return None
    requested = _creation_request(turn)
    if requested is None or (persisted is None and turn.pending_interactions):
        if persisted is not None:
            raise RuntimeError("The recovered Task creation no longer matches its input.")
        return None
    prompt, arguments = requested
    agent = await get_agent_record(turn.agent_id)
    if agent is None:
        if persisted is not None:
            raise RuntimeError("The recovered Rust Task creation engine is unavailable.")
        return None
    fresh_internal = persisted is None and agent.agent_driver == "internal" and _fresh_internal_creation(turn)
    if persisted is None and agent.agent_driver != RUST_HARNESS_CODE and not fresh_internal:
        return None
    admit, save = turn.admit_inference, turn.save_checkpoint
    llm = await llm_service.get_profile_llm(model_usages.CONVERSATION, agent=agent)
    if llm is None or admit is None or save is None or not rust_conversation_creation_available(llm):
        if persisted is not None:
            raise RuntimeError("The recovered Rust Task creation engine is unavailable.")
        return None
    reasoning = await llm_service.get_profile_reasoning_effort(model_usages.CONVERSATION, agent=agent)
    if fresh_internal:
        if llm.llm_name != "deepseek/deepseek-chat" or reasoning not in {None, "none"} or not _direct_openrouter(llm):
            return None
        executor = await llm_service.get_profile_llm(model_usages.EXECUTOR, agent=agent)
        if (executor is None or executor.llm_provider_id != llm.llm_provider_id or not rust_task_objective_available(executor)
                or await llm_service.get_agent_fallback_model(turn.agent_id, llm.id, model_field=model_usages.CONVERSATION,
                                                            purpose=LLMCallPurpose.CONVERSATION_TEXT) is not None
                or await llm_service.get_agent_fallback_model(turn.agent_id, executor.id, model_field=model_usages.EXECUTOR,
                                                            purpose=LLMCallPurpose.CONVERSATION_TASK_OBJECTIVE) is not None):
            return None
        # Discovery never creates an approval. The existing MCP invocation
        # still binds the exact function, current arguments and live grant.
        visible = await list_enabled_native_mcp_definitions(
            turn.agent_id, runtime="internal", conversation_only=True, allowed_tool_names={_TOOL},
            resources={"conversation_turn": turn},
        )
        if len(visible) != 1 or visible[0].service_code != "task":
            return None
    admission = await admit(ResolvedModel(
        id=llm.id, code=llm.code, model_name=llm.llm_name, label=llm.label,
        requested_effort="standard", reasoning_effort=reasoning,
    ))
    origin = EmbeddedRoundInference(
        round_id=turn.round_id, run_id=turn.round_id, agent_id=turn.agent_id, attempt_id=admission.attempt_id,
        driver_code=turn.driver_code, model_id=llm.id, model_code=llm.code, reasoning_effort=reasoning,
        request_limit=admission.request_limit,
    )
    state = _CreationCheckpoint.model_validate(persisted) if persisted is not None else None
    if state is not None and (
        state.arguments != arguments or state.origin.model_copy(update={"attempt_id": origin.attempt_id}) != origin
        or state.provider_id != llm.llm_provider_id or state.provider_url != llm.provider.base_url
        or state.model_name != llm.llm_name
    ):
        raise RuntimeError("The recovered Rust Task creation has a different request or model.")

    instructions = (
        "The user explicitly requested one new Task. Call task_run with the exact objective and label "
        "specified in the tool schema. Galaris will ask for approval according to the current tool policy."
    )
    history: list[dict[str, JsonValue]] = [{"role": "user", "content": prompt}]
    execution = ExecutionResult(prompt=prompt, system_prompt=instructions, success=False, metadata={
        "inference_backend": "rust_conversation_task_creation", "run_id": str(turn.round_id),
        "conversation_round_id": str(turn.round_id), "agent_id": turn.agent_id,
        "model_id": llm.id, "driver_code": turn.driver_code,
    })
    async def checkpoint(phase: str, *, result: ExecutionResult | None = None) -> None:
        assert save is not None
        await release_db_transaction()
        await save(AgentRunCheckpoint(
            turn.driver_code, str(turn.round_id), phase, result,
            {"version": 5, "resume_safe": state is not None,
             _CHECKPOINT_KEY: state.model_dump(mode="json") if state is not None else None},
        ))

    async def prepare(operation: Callable[[], Awaitable[AIResult]]) -> AIResult:
        await release_db_transaction()
        return await run_preparation(turn, operation)

    async def invoke(
        call_id: str, items: list[dict[str, JsonValue]], first: AIResult | None,
    ) -> RustTaskCreationOutcome:
        nonlocal state
        if state is None:
            if first is None or admission.reserve_tool is None or not await admission.reserve_tool(0):
                raise RuntimeError("The Rust Task creation has no tool budget or durable inference.")
            state = _CreationCheckpoint(
                arguments=arguments, origin=origin, provider_id=llm.llm_provider_id, provider_url=llm.provider.base_url,
                model_name=llm.llm_name, call_id=call_id, operation_id=uuid4(), items=items, first=first,
            )
            await checkpoint("running")
        elif state.call_id != call_id or state.items != items:
            raise RuntimeError("The Rust Task creation call has changed since admission.")
        execution.cost = state.first.cost
        execution.usage = state.first.usage.model_copy(update={"tool_calls": 1})
        execution.execution_time = state.first.execution_time
        execution.metadata["llm_call_ids"] = [state.first.metadata["llm_call_id"]]

        await origin.authorize()
        receipt = await recover_conversation_task_creation(turn, **arguments) if persisted is not None else None
        await release_db_transaction()
        if receipt is not None:
            await finish_action(state.request_id, receipt=receipt)
        else:
            if state.request_id is not None and await authorization_status(
                state.request_id, agent_id=turn.agent_id,
            ) in {"denied", "invalidated", "expired"}:
                return RustTaskCreationOutcome("denied")
            resources = {"conversation_turn": turn, "rust_task_objective_origin": origin}
            client = await mount_native_conversation_tool(turn.agent_id, _TOOL, resources=resources)
            await release_db_transaction()
            context = ToolExecutionContext(state.operation_id, _TOOL, authorization_continuation=state.continuation)
            try:
                async with client:
                    with tool_execution(context):
                        result = await client.call_tool(_TOOL, arguments)
            except asyncio.CancelledError as exc:
                # MCP reports a cancelled server-side preparation as a closed transport.
                # Recover the controller's outcome only with a live interruption signal.
                owner = asyncio.current_task()
                if (owner is not None and not owner.cancelling() and turn.should_interrupt is not None
                        and await turn.should_interrupt()):
                    raise ConversationSuperseded from exc
                raise
            except AuthorizationRequired as pending:
                state.request_id, state.continuation = pending.request_id, pending.continuation
                await checkpoint("waiting_for_authorization")
                return RustTaskCreationOutcome("awaiting_approval")
            except AuthorizationClosed as closed:
                if closed.status not in {"denied", "invalidated", "expired"}:
                    raise
                return RustTaskCreationOutcome("denied")
            # The Task and its link commit together, before MCP returns. A
            # later notification or transport error does not undo that commit.
            receipt = await recover_conversation_task_creation(turn, **arguments)
            if result.is_error and receipt is not None:
                await finish_action(state.request_id, receipt=receipt)

        if receipt is None:
            raise RuntimeError("The Task creation has no durable link to this conversation.")
        return RustTaskCreationOutcome("created", receipt)

    try:
        if state is None:
            await checkpoint("running")
        outcome = await run_rust_conversation_creation(
            origin, prompt=prompt, instructions=instructions, history=history,
            replay=state.items if state is not None else None,
            creation=RustConversationTaskCreation(arguments, invoke, prepare),
        )
        if outcome.status == "awaiting_approval":
            assert state is not None and state.request_id is not None
            execution.schema_version = "galaris.execution-result/v2"
            execution.disposition = "waiting_for_authorization"
            execution.authorization_requests = [state.request_id]
            return ConversationOutcome(text="", metadata={"waiting_for_authorization": True}, execution_result=execution)
        receipt = outcome.receipt
        if outcome.status == "created":
            assert receipt is not None and state is not None
            text = t("conversation.direct_task_started", turn.language).replace("${objective}", receipt["label"])
            execution.add_message(AIMessage(
                type="tool", tool_name=_TOOL, tool_arguments=arguments, tool_result=receipt,
                tool_call_external_id=state.call_id, content=receipt["resource_uri"],
            ))
            execution.tools_used = [_TOOL]
        else:
            text = t("conversation.task_creation_denied", turn.language)
        execution.result = text
        execution.success = True
        await checkpoint("completed", result=execution)
        return ConversationOutcome(text=text, effect_started=receipt is not None, execution_result=execution)
    except Exception as exc:
        execution.success = False
        raise ConversationExecutionError(str(exc), execution_result=execution) from exc
