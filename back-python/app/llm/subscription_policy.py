"""Identity enforcement for personal-subscription LLM providers."""

from __future__ import annotations

from collections.abc import Generator
from contextlib import contextmanager
from contextvars import ContextVar
from dataclasses import dataclass, field
from uuid import UUID

from loguru import logger
from sqlalchemy import func, select

from core.database import get_db
from core.i18n import tr
from core.user import UserModel, get_current_user_id

from .provider_models import LLM, LLMProvider


CHATGPT_CATALOG_CODE = "openai-codex"


class SubscriptionAccessError(ValueError):
    """Raised before transport when a personal subscription is not attributable."""


class MailSubscriptionAccessError(SubscriptionAccessError):
    """Automatic Mail work requires a provider outside the personal ChatGPT plan."""


def allows_automatic_subscription_fallback(model: LLM) -> bool:
    return (model.provider.is_active and model.provider.catalog_code != CHATGPT_CATALOG_CODE
            and not model.is_subscription)


async def ensure_subscription_confirmation(provider: LLMProvider) -> None:
    """Consent belongs to the selected connection, never to the catalog entry."""
    if provider.catalog_code == CHATGPT_CATALOG_CODE and provider.subscription_acknowledged is not True:
        raise SubscriptionAccessError(
            await tr("llm_api.errors.subscription_confirmation_required")
        )


@dataclass(frozen=True, slots=True)
class LLMExecutionAuthority:
    """Trusted authority restored by a durable background-work owner."""

    requester_user_id: int | None = None
    source_kind: str | None = None
    source_id: str | None = None
    messenger_origin: bool = False
    api_token_label: str | None = None


@dataclass(slots=True)
class _Evidence:
    user_ids: set[int]
    messenger_origin: bool = False
    mail_origin: bool = False
    messenger_user_ids: set[int] = field(default_factory=lambda: set[int]())

    def add(self, user_id: int | None) -> None:
        if user_id is not None:
            self.user_ids.add(int(user_id))

    def add_messenger(self, user_id: int | None) -> None:
        self.messenger_origin = True
        self.add(user_id)
        if user_id is not None:
            self.messenger_user_ids.add(int(user_id))


_execution_authority: ContextVar[LLMExecutionAuthority | None] = ContextVar(
    "llm_execution_authority",
    default=None,
)


def current_execution_authority() -> LLMExecutionAuthority | None:
    """Snapshot server-owned provenance before handing work to a detached executor."""
    return _execution_authority.get()


@contextmanager
def llm_execution_scope(
    *,
    requester_user_id: int | None = None,
    source_kind: str | None = None,
    source_id: str | None = None,
    messenger_origin: bool = False,
    api_token_label: str | None = None,
) -> Generator[None]:
    """Restore trusted identity provenance around deferred inference work."""

    token = _execution_authority.set(
        LLMExecutionAuthority(
            requester_user_id=requester_user_id,
            source_kind=source_kind,
            source_id=source_id,
            messenger_origin=messenger_origin,
            api_token_label=api_token_label,
        )
    )
    try:
        yield
    finally:
        _execution_authority.reset(token)


async def _message_evidence(message_id: UUID, evidence: _Evidence, *, include_requester: bool = True) -> None:
    from app.messenger import Message

    message = await get_db().get(Message, message_id, execution_options={"include_historized": True})
    if message is not None and message.direction == "inbound" and message.platform == "mail":
        evidence.mail_origin = True
    if not include_requester:
        return
    if message is not None and message.deleted_at is None and message.direction == "inbound":
        evidence.add_messenger(message.requester_user_id)
    else:
        evidence.messenger_origin = True


async def _round_evidence(round_id: UUID, evidence: _Evidence) -> None:
    from app.conversation import ConversationRound

    round_ = await get_db().get(ConversationRound, round_id)
    if round_ is not None:
        evidence.add_messenger(round_.requester_user_id)
    else:
        evidence.messenger_origin = True


async def _work_evidence(work_id: UUID, evidence: _Evidence) -> None:
    from app.conversation import ConversationWorkLink
    from app.work import Work

    pending = [(work_id, True)]
    visited: set[tuple[UUID, bool]] = set()
    while pending and len(visited) < 100:
        upstream = pending.pop()
        if upstream in visited:
            continue
        visited.add(upstream)
        current_id, include_requester = upstream
        work = await get_db().get(Work, current_id, execution_options={"include_historized": True})
        if work is None:
            continue
        # An archived ancestor can still prove Mail origin, but cannot grant access.
        include_requester = include_requester and work.deleted_at is None
        if work.messenger_message_id is not None:
            await _message_evidence(work.messenger_message_id, evidence, include_requester=include_requester)
        if include_requester:
            evidence.add(work.requester_user_id)
            if work.requester_user_id is None:
                evidence.add(work.created_by)
            if work.messenger_connection_id is not None or work.messenger_message_id is not None:
                evidence.add_messenger(work.requester_user_id)
            round_id = await get_db().scalar(
                select(ConversationWorkLink.round_id).where(ConversationWorkLink.work_id == work.id)
            )
            if round_id is not None:
                await _round_evidence(round_id, evidence)
        if work.parent_id is not None:
            pending.append((work.parent_id, include_requester))
        if work.source_work_id is not None:
            pending.append((work.source_work_id, include_requester))


async def _process_evidence(process_run_id: UUID, evidence: _Evidence) -> None:
    from app.process import ProcessRun

    run = await get_db().get(ProcessRun, process_run_id)
    if run is None:
        return
    evidence.add(run.created_by)
    if run.work_id is not None:
        await _work_evidence(run.work_id, evidence)


async def _scope_evidence(authority: LLMExecutionAuthority, evidence: _Evidence) -> None:
    if authority.messenger_origin:
        evidence.add_messenger(authority.requester_user_id)
    else:
        evidence.add(authority.requester_user_id)
    kind = authority.source_kind
    raw_id = authority.source_id
    if kind is None or raw_id is None:
        return
    try:
        source_id = UUID(raw_id)
    except ValueError:
        return
    if kind in {"work", "work_outcome", "work_skill_learning"}:
        await _work_evidence(source_id, evidence)
    elif kind == "message":
        await _message_evidence(source_id, evidence)
    elif kind == "conversation_round":
        await _round_evidence(source_id, evidence)
    elif kind == "process_projection":
        await _process_evidence(source_id, evidence)


async def resolve_subscription_requester(
    *,
    work_id: UUID | None,
    conversation_round_id: UUID | None = None,
    process_run_id: UUID | None = None,
) -> int:
    """Resolve the same durable identity for routing and physical admission."""
    evidence = _Evidence(user_ids=set())
    authority = _execution_authority.get()
    if authority is not None:
        await _scope_evidence(authority, evidence)
    if work_id is not None:
        await _work_evidence(work_id, evidence)
    if conversation_round_id is not None:
        await _round_evidence(conversation_round_id, evidence)
    if process_run_id is not None:
        await _process_evidence(process_run_id, evidence)
    if evidence.mail_origin:
        raise MailSubscriptionAccessError(await tr("llm_api.errors.subscription_mail_background"))

    # An authenticated direct request is also evidence. Managed runtime requests have no user
    # context and are resolved only from their durable Work/round/process provenance.
    evidence.add(get_current_user_id())

    messenger_user_ids = evidence.messenger_user_ids
    if evidence.messenger_origin and not messenger_user_ids:
        raise SubscriptionAccessError(await tr("llm_api.errors.subscription_messenger_unlinked"))
    if len(evidence.user_ids) > 1 or (
        evidence.messenger_origin and messenger_user_ids != evidence.user_ids
    ):
        raise SubscriptionAccessError(await tr("llm_api.errors.subscription_user_mismatch"))
    if evidence.user_ids:
        return next(iter(evidence.user_ids))
    active_user_count = int(
        await get_db().scalar(
            select(func.count(UserModel.id)).where(UserModel.is_active.is_(True))
        )
        or 0
    )
    if active_user_count == 1:
        sole_user_id = await get_db().scalar(
            select(UserModel.id).where(UserModel.is_active.is_(True)).limit(1)
        )
        if sole_user_id is not None:
            return sole_user_id

    raise SubscriptionAccessError(await tr("llm_api.errors.subscription_requester_unknown"))


async def _verify_subscription_owner(provider: LLMProvider, requester: int) -> None:
    await ensure_subscription_confirmation(provider)
    if provider.user_id is None:
        raise SubscriptionAccessError(await tr("llm_api.errors.subscription_owner_required"))
    if provider.user_id != requester:
        logger.warning("Denied ChatGPT subscription provider={} requester={}", provider.id, requester)
        raise SubscriptionAccessError(await tr("llm_api.errors.subscription_user_mismatch"))
    owner_is_active = await get_db().scalar(
        select(UserModel.is_active).where(UserModel.id == requester)
    )
    if owner_is_active is not True:
        raise SubscriptionAccessError(await tr("llm_api.errors.subscription_owner_invalid"))


async def enforce_subscription_access(
    provider: LLMProvider,
    *,
    work_id: UUID | None,
    conversation_round_id: UUID | None = None,
    process_run_id: UUID | None = None,
) -> int | None:
    """Revalidate the selected physical connection before sending a request."""
    if provider.catalog_code != CHATGPT_CATALOG_CODE:
        return None
    requester = await resolve_subscription_requester(
        work_id=work_id, conversation_round_id=conversation_round_id, process_run_id=process_run_id,
    )
    await _verify_subscription_owner(provider, requester)
    return requester


async def route_subscription_provider(
    provider: LLMProvider,
    *,
    work_id: UUID | None,
    conversation_round_id: UUID | None = None,
    process_run_id: UUID | None = None,
) -> tuple[LLMProvider, int | None]:
    """Keep the requested model and select only the actual requester's connection."""
    if provider.catalog_code != CHATGPT_CATALOG_CODE:
        return provider, None
    requester = await resolve_subscription_requester(
        work_id=work_id, conversation_round_id=conversation_round_id, process_run_id=process_run_id,
    )
    connection = provider if provider.user_id == requester else await get_db().scalar(
        select(LLMProvider).where(
            LLMProvider.catalog_code == CHATGPT_CATALOG_CODE, LLMProvider.user_id == requester,
        )
    )
    if connection is None:
        raise SubscriptionAccessError(await tr("llm_api.errors.subscription_connection_missing"))
    await _verify_subscription_owner(connection, requester)
    if not connection.is_active:
        raise SubscriptionAccessError(await tr("llm_api.errors.subscription_connection_inactive"))
    return connection, requester


__all__ = [
    "CHATGPT_CATALOG_CODE",
    "LLMExecutionAuthority",
    "SubscriptionAccessError",
    "enforce_subscription_access",
    "llm_execution_scope",
]
