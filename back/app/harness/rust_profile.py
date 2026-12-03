"""Bind, account for and replay the Rust conversation provider lanes."""

from collections.abc import Awaitable, Callable
from dataclasses import dataclass
from pathlib import Path
from typing import Literal
from urllib.parse import urlsplit
from uuid import UUID, uuid4

from pydantic import BaseModel, ConfigDict, Field, JsonValue, TypeAdapter

from app.agent import HarnessCheckpointError
from app.agent.contracts import AIResult
from app.llm import LLM, LLMCallPurpose, ReasoningEffort, llm_service
from app.llm.contracts import NativeTurnOpeningError, ProfileFallbackRoute, ProtocolInferenceRequest, ProviderHTTPError
from app.llm.facade import (
    ChatLoopProfile, EmbeddedRoundInference, EmbeddedTaskInference, PortableResponsesProfile, chat_loop_profile,
    native_fallback_protocol_available, native_turn_fallback_reason, portable_responses_profile, read_inference,
    rust_openai_stateless, rust_task_protocol_fallback_statuses, rust_task_turn_protocol,
    rust_task_uses_chat_gateway, rust_text_chat_uses_gateway, rust_turn_protocol, task_execution_fallback,
    voice_bound_profile_fallback_available, voice_cross_protocol_fallback_available,
)
from core.native_runtime import NativeProcess, RuntimeFeature, runtime_supports


_BODY = TypeAdapter(dict[str, JsonValue])
VOICE_PRIMARY_INACTIVE = "primary_provider_inactive_before_submission"
type Opened = Callable[[], Awaitable[None]]
type Relay = Callable[[ProtocolInferenceRequest, UUID, bool, Opened | None], Awaitable[AIResult]]


def direct_provider_endpoint(base_url: str, host: str, path: str) -> bool:
    try:
        url = urlsplit(base_url)
        port = url.port
    except ValueError:
        return False
    return (url.username is None and url.password is None and not url.query and not url.fragment
            and url.path.rstrip("/") == path
            and ((url.scheme == "https" and url.hostname == host and port in {None, 443})
                 or (url.scheme == "http" and url.hostname in {"127.0.0.1", "::1"})))


def qualified_direct_text_chat(llm: LLM, binary: Path, effort: ReasoningEffort | None) -> bool:
    """Share the direct Chat wire profiles qualified for hosted text turns."""
    provider = llm.provider
    if not (runtime_supports(binary, RuntimeFeature.PROFILED_CHAT_LOOP)
            and runtime_supports(binary, RuntimeFeature.PROVIDER_WIRE_PROFILE)):
        return False
    if provider.catalog_code == "mistral" and llm.llm_name == "mistral-small-latest" and effort is None:
        return direct_provider_endpoint(provider.base_url, "api.mistral.ai", "/v1")
    if provider.catalog_code == "anthropic-api" and llm.llm_name == "claude-sonnet-4-6" and effort == "none":
        return direct_provider_endpoint(provider.base_url, "api.anthropic.com", "/v1")
    if provider.catalog_code == "gemini" and llm.llm_name == "gemini-2.5-flash" and effort == "low":
        return direct_provider_endpoint(provider.base_url, "generativelanguage.googleapis.com", "/v1beta/openai")
    if provider.catalog_code == "deepseek" and llm.llm_name == "deepseek-v4-pro" and effort in {"none", "high"}:
        return direct_provider_endpoint(provider.base_url, "api.deepseek.com", "/v1")
    return False


def qualified_direct_text_responses(llm: LLM, binary: Path) -> bool:
    provider = llm.provider
    return (provider.catalog_code == "openai-api" and provider.is_active
            and direct_provider_endpoint(provider.base_url, "api.openai.com", "/v1")
            and rust_openai_stateless(llm) and rust_turn_protocol(llm, binary) == "responses")


class ProfiledSlot(BaseModel):
    id: UUID
    attempt_id: UUID
    fallback_reason: str | None = None
    failed_primary_id: UUID | None = None
    primary_spent: bool = False

    @property
    def logical_id(self) -> UUID:
        return self.failed_primary_id or self.id

    def first_route_matches(self, logical_id: UUID) -> bool:
        if self.failed_primary_id is None:
            return self.id == logical_id and self.fallback_reason is None and not self.primary_spent
        return (self.failed_primary_id == logical_id and self.id != logical_id and bool(self.fallback_reason))


class ProtocolFallback(BaseModel, frozen=True):
    statuses: tuple[int, ...]
    chat_profile: ChatLoopProfile


def task_protocol_fallback(llm: LLM, binary: Path, effort: ReasoningEffort | None) -> ProtocolFallback | None:
    statuses = rust_task_protocol_fallback_statuses(llm, binary)
    if not statuses:
        return None
    chat_profile = chat_loop_profile(llm, binary, "chat", effort)
    if chat_profile is None:
        raise RuntimeError("The admitted Task protocol fallback is unavailable.")
    return ProtocolFallback(statuses=statuses, chat_profile=chat_profile)


class FallbackTarget(BaseModel):
    model_config = ConfigDict(frozen=True, extra="forbid")

    profile_id: int
    model_id: int
    model_code: str
    model_name: str
    provider_id: int
    provider_url: str
    reasoning_effort: ReasoningEffort | None
    openai_responses: bool = False
    chat_profile: ChatLoopProfile | None = None
    responses_profile: PortableResponsesProfile | None = None
    protocol: Literal["chat", "responses"] | None = None
    rust_transport: bool = True
    protocol_fallback: ProtocolFallback | None = None
    voice_cross_protocol: bool = Field(default=False, exclude_if=lambda value: not value)
    reply_cross_protocol: bool = Field(default=False, exclude_if=lambda value: not value)

    def route(self, primary_model_id: int, reason: str) -> ProfileFallbackRoute:
        return ProfileFallbackRoute(profile_id=self.profile_id, from_llm_id=primary_model_id, reason=reason)

    def request(
        self, base: ProtocolInferenceRequest, body: dict[str, JsonValue], reason: str, *, secondary_chat: bool = False,
    ) -> ProtocolInferenceRequest:
        if secondary_chat and self.protocol_fallback is None:
            raise HarnessCheckpointError("The secondary Task has no admitted Chat fallback.")
        protocol = "chat" if secondary_chat else self.protocol
        chat_profile = self.protocol_fallback.chat_profile if secondary_chat and self.protocol_fallback else self.chat_profile
        return base.model_copy(update={
            "llm_id": self.model_id, "reasoning_effort": self.reasoning_effort,
            "rust_transport": self.rust_transport,
            **({"protocol": protocol, "rust_chat_stream": protocol == "chat",
                "preserve_message_history": protocol == "chat"} if protocol is not None else {}),
            "native_chat_thinking_tags": chat_profile.thinking_tags if chat_profile else None,
            "profile_fallback": self.route(base.llm_id, reason),
            "body": {**body, "model": self.model_code},
        })


async def _target(
    agent_id: int, model_id: int, purpose: str, binary: Path, protocol: Literal["chat", "responses"],
    *, profiled: bool, task: EmbeddedTaskInference | None = None, bind_protocol: bool = False,
    allow_configured_gateway: bool = False, allow_voice_cross_protocol: bool = False,
    allow_reply_cross_protocol: bool = False,
) -> tuple[FallbackTarget, LLM] | None:
    route = (await task_execution_fallback(task) if task is not None else
             await llm_service.get_agent_fallback_model(agent_id, model_id, model_field=None, purpose=purpose))
    if route is None:
        return None
    profile_id, llm, effort = route
    target_protocol = (rust_task_turn_protocol(llm, binary) or protocol) if task is not None else protocol
    voice_cross = False
    if task is None and allow_voice_cross_protocol and purpose == LLMCallPurpose.CONVERSATION_AUDIO and protocol == "chat":
        primary = await llm_service.get_llm(model_id, fresh=True)
        voice_cross = primary is not None and voice_cross_protocol_fallback_available(primary, llm, binary)
        if voice_cross:
            target_protocol = "responses"
    reply_cross = False
    if task is None and allow_reply_cross_protocol and purpose == LLMCallPurpose.CONVERSATION_TEXT:
        if (protocol == "chat" and runtime_supports(binary, RuntimeFeature.REPLY_SECONDARY_PROTOCOL_FALLBACK)
                and qualified_direct_text_responses(llm, binary)):
            target_protocol, reply_cross = "responses", True
        elif (protocol == "responses" and runtime_supports(binary, RuntimeFeature.REPLY_RESPONSES_TO_CHAT_FALLBACK)
              and llm.provider.is_active and rust_turn_protocol(llm, binary) == "chat"
              and qualified_direct_text_chat(llm, binary, effort)):
            target_protocol, reply_cross = "chat", True
    protocol_fallback = task_protocol_fallback(llm, binary, effort) if task is not None else None
    uses_gateway = (rust_task_uses_chat_gateway(llm, binary) if task is not None else
                    allow_configured_gateway and target_protocol == "chat" and rust_text_chat_uses_gateway(llm, binary))
    return FallbackTarget(profile_id=profile_id, model_id=llm.id, model_code=llm.code, model_name=llm.llm_name,
                          provider_id=llm.llm_provider_id, provider_url=llm.provider.base_url, reasoning_effort=effort,
                          openai_responses=rust_openai_stateless(llm),
                          chat_profile=chat_loop_profile(llm, binary, target_protocol, effort) if profiled else None,
                          responses_profile=(portable_responses_profile(llm, effort)
                                             if task is not None and target_protocol == "responses" else None),
                          rust_transport=not uses_gateway,
                          protocol=target_protocol if (bind_protocol or protocol_fallback or target_protocol != protocol)
                          else None, protocol_fallback=protocol_fallback, voice_cross_protocol=voice_cross,
                          reply_cross_protocol=reply_cross), llm


def _route_available(
    llm: LLM, binary: Path, protocol: Literal["chat", "responses"], *, task: bool,
    allow_configured_gateway: bool = False,
) -> bool:
    if task:
        return rust_task_turn_protocol(llm, binary) is not None and (
            not rust_task_protocol_fallback_statuses(llm, binary)
            or runtime_supports(binary, RuntimeFeature.TASK_SECONDARY_PROTOCOL_FALLBACK)
        )
    if allow_configured_gateway and protocol == "chat" and rust_text_chat_uses_gateway(llm, binary):
        return True
    return native_fallback_protocol_available(llm, binary, protocol)


async def select_fallback(
    agent_id: int, model_id: int, binary: Path, protocol: Literal["chat", "responses"], feature: RuntimeFeature,
    *, restoring: bool, saved: FallbackTarget | None,
    purpose: str = LLMCallPurpose.CONVERSATION_TEXT,
    task: EmbeddedTaskInference | None = None, bind_protocol: bool = False,
    allow_configured_gateway: bool = False, allow_voice_cross_protocol: bool = False,
    allow_reply_cross_protocol: bool = False,
    voice_bound_primary: LLM | None = None,
) -> tuple[bool, FallbackTarget | None]:
    if restoring and saved is None:
        return True, None
    target = await _target(
        agent_id, model_id, purpose, binary, protocol,
        profiled=not restoring or (saved is not None and saved.chat_profile is not None),
        task=task, bind_protocol=bind_protocol, allow_configured_gateway=allow_configured_gateway,
        allow_voice_cross_protocol=allow_voice_cross_protocol,
        allow_reply_cross_protocol=allow_reply_cross_protocol,
    )
    fallback = target[0] if target is not None else None
    if (restoring and saved != fallback) or (
            target is not None and voice_bound_primary is not None
            and not voice_bound_profile_fallback_available(voice_bound_primary, target[1], binary, protocol)
    ) or (
            target is not None and (not runtime_supports(binary, feature) or not (
                target[0].voice_cross_protocol or target[0].reply_cross_protocol or _route_available(
                    target[1], binary, protocol, task=task is not None, allow_configured_gateway=allow_configured_gateway,
                )
            ))):
        if restoring:
            raise HarnessCheckpointError("The saved conversation fallback route is unavailable.")
        return False, None
    return True, fallback


@dataclass(frozen=True)
class FailedOpening:
    call_ids: tuple[UUID, ...] = ()
    cost: float = 0
    result: AIResult | None = None


async def read_failed_opening(key: UUID, scope: ProtocolInferenceRequest | EmbeddedTaskInference) -> FailedOpening:
    try:
        saved = await read_inference(key)
    except LookupError:
        return FailedOpening()  # A local subscription refusal may precede durable submission.
    earlier = saved.request
    expected = ((scope.model_id, scope.purpose, scope.task_id, None, scope.agent_id, scope.run_id)
                if isinstance(scope, EmbeddedTaskInference)
                else (scope.llm_id, scope.purpose, scope.task_id, scope.conversation_round_id,
                      scope.agent_id, scope.agent_run_id))
    if (saved.status != "failed" or len(saved.attempts) != 1 or not isinstance(earlier, ProtocolInferenceRequest)
            or (earlier.llm_id, earlier.purpose, earlier.task_id, earlier.conversation_round_id,
                earlier.agent_id, earlier.agent_run_id) != expected):
        raise HarnessCheckpointError("A provider fallback requires its own settled failed primary request.")
    return FailedOpening(tuple(saved.attempts[0].call_ids), saved.cost, saved.attempts[0].result)


async def relay_profiled_turn(
    process: NativeProcess, request: ProtocolInferenceRequest, slot: ProfiledSlot, fallback: FallbackTarget | None,
    *, restored: bool, relay: Relay, persist: Callable[[], Awaitable[None]], record_failure: Callable[[FailedOpening], None],
    secondary_chat: bool = False,
    task_pre_submit_refusal: Callable[[], Awaitable[str | None]] | None = None,
    voice_pre_submit_refusal: Callable[[], Awaitable[str | None]] | None = None,
    allow_reply_cross_protocol: bool = False,
) -> AIResult:
    if fallback is None:
        return await relay(request, slot.id, restored, None)
    origin = request.embedded_origin
    voice_bound = (isinstance(origin, EmbeddedRoundInference) and origin.audio and fallback.protocol == request.protocol
                   and ((request.protocol == "chat" and not request.rust_transport)
                        or (request.protocol == "responses" and request.rust_transport and fallback.openai_responses)))
    if (fallback.voice_cross_protocol or voice_bound) != (voice_pre_submit_refusal is not None):
        raise HarnessCheckpointError("The admitted Voice fallback has no local submission fence.")
    if fallback.reply_cross_protocol and not (
            allow_reply_cross_protocol and isinstance(origin, EmbeddedRoundInference) and not origin.audio
            and request.round_attachments is None and request.rust_transport and fallback.rust_transport
            and ((request.protocol == "chat" and fallback.protocol == "responses" and fallback.openai_responses)
                 or (request.protocol == "responses" and fallback.protocol == "chat" and fallback.chat_profile is not None
                     and not fallback.openai_responses))):
        raise HarnessCheckpointError("The admitted reply cannot switch its provider protocol.")
    pre_submit_refusal = voice_pre_submit_refusal or task_pre_submit_refusal

    async def ready() -> None:
        await process.send({"kind": "provider-ready"})

    async def live_target() -> LLM:
        assert request.agent_id is not None and request.protocol != "compact"
        origin = request.embedded_origin
        task = origin if isinstance(origin, EmbeddedTaskInference) else None
        # A revalidation can use the gateway only if this exact text round
        # already froze it for the secondary. Do not select a new transport
        # after a failed opening or during checkpoint recovery.
        allow_configured_gateway = (
            not fallback.rust_transport and isinstance(origin, EmbeddedRoundInference)
            and not origin.audio and request.round_attachments is None
        )
        live = await _target(
            request.agent_id, request.llm_id, request.purpose, process.binary, request.protocol,
            profiled=fallback.chat_profile is not None,
            task=task, bind_protocol=fallback.protocol is not None,
            allow_configured_gateway=allow_configured_gateway,
            allow_voice_cross_protocol=fallback.voice_cross_protocol,
            allow_reply_cross_protocol=fallback.reply_cross_protocol,
        )
        if (live is None or live[0] != fallback or not (live[0].voice_cross_protocol or live[0].reply_cross_protocol or _route_available(
            live[1], process.binary, request.protocol, task=task is not None,
            allow_configured_gateway=allow_configured_gateway,
        ))):
            raise HarnessCheckpointError("The admitted conversation fallback route changed.")
        if voice_bound:
            primary = await llm_service.get_llm(request.llm_id, fresh=True)
            if primary is None or not voice_bound_profile_fallback_available(primary, live[1], process.binary, request.protocol):
                raise HarnessCheckpointError("The admitted Voice fallback provider changed.")
        return live[1]

    async def switched_body(spent: bool) -> dict[str, JsonValue] | None:
        await process.send({"kind": "primary-unavailable", "spent": spent})
        route = await process.receive("profile-fallback", "profile-fallback-denied")
        return _BODY.validate_python(route["body"]) if route["kind"] == "profile-fallback" else None

    async def require_unsubmitted(key: UUID) -> None:
        # A committed gateway job, even without physical call IDs, is already
        # submitted. Its disappearance or failure cannot justify another lane.
        try:
            await read_inference(key)
        except LookupError:
            return
        raise HarnessCheckpointError("The primary inference was already submitted.")

    async def switch(reason: str, failed: FailedOpening) -> AIResult | None:
        record_failure(failed)
        spent = bool(failed.call_ids)
        body = await switched_body(spent)
        if body is None:
            return None
        slot.failed_primary_id, slot.primary_spent, slot.fallback_reason = slot.id, spent, reason
        slot.id = uuid4()
        await persist()
        return await relay(fallback.request(request, body, reason), slot.id, False, ready)

    if slot.fallback_reason is not None:
        if not restored:
            await live_target()
        body = request.body
        if slot.failed_primary_id is not None:
            if pre_submit_refusal is not None:
                await require_unsubmitted(slot.failed_primary_id)
                failed = FailedOpening()
            else:
                failed = await read_failed_opening(slot.failed_primary_id, request)
            if bool(failed.call_ids) != slot.primary_spent:
                raise HarnessCheckpointError("The saved primary request accounting changed.")
            record_failure(failed)
            switched = await switched_body(slot.primary_spent)
            if switched is None:
                raise HarnessCheckpointError("The saved fallback exceeds the provider allowance.")
            body = switched
        call = fallback.request(request, body, slot.fallback_reason, secondary_chat=secondary_chat)
        return await relay(call, slot.id, restored, ready)
    if pre_submit_refusal is not None and not restored and (reason := await pre_submit_refusal()) is not None:
        if not (await live_target()).provider.is_active:
            raise HarnessCheckpointError("The admitted fallback provider is inactive.")
        await require_unsubmitted(slot.id)
        result = await switch(reason, FailedOpening())
        if result is None:
            raise HarnessCheckpointError("The admitted fallback exceeds the provider allowance.")
        return result
    try:
        return await relay(request.model_copy(update={
            "profile_fallback": ProfileFallbackRoute(profile_id=fallback.profile_id),
        }), slot.id, restored, ready)
    except NativeTurnOpeningError as exc:
        if restored or pre_submit_refusal is not None:
            raise
        # A lost connection before headers is not a recorded refusal. The
        # newly admitted protocol switch must not hide an uncertain primary.
        if fallback.reply_cross_protocol and not isinstance(exc.failure, ProviderHTTPError):
            raise
        reason = native_turn_fallback_reason(exc, await live_target())
        if reason is None:
            raise
        failed = await read_failed_opening(slot.id, request)
        result = await switch(reason, failed)
        if result is None:
            raise
        return result
