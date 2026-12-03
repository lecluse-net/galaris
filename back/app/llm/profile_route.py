"""Provider routing evidence and failure policy independent of Pydantic AI."""

from collections.abc import Callable, Generator
from contextlib import contextmanager
from contextvars import ContextVar
from typing import cast

import httpx
import httpx2
from pydantic import BaseModel

from .provider_errors import (
    NativeTurnStreamError, ProviderAuthenticationError, ProviderHTTPError, ProviderUnavailableError,
)
from .subscription_policy import SubscriptionAccessError


class ProfileFallbackRoute(BaseModel):
    profile_id: int
    from_llm_id: int | None = None
    reason: str | None = None


profile_fallback_route: ContextVar[ProfileFallbackRoute | None] = ContextVar(
    "profile_fallback_route", default=None,
)


@contextmanager
def fallback_route_scope(route: ProfileFallbackRoute | None) -> Generator[None]:
    token = profile_fallback_route.set(route)
    try:
        yield
    finally:
        profile_fallback_route.reset(token)


_ELIGIBLE_HTTP_CODES = frozenset({401, 403, 404, 408, 429, 500, 502, 503, 504, 529})


def provider_failure_allows_fallback(
    exc: Exception, *, allow_subscription_fallback: bool = False,
    compatibility_status: Callable[[Exception], int | None] | None = None,
) -> bool:
    """Decide whether a transport or provider refusal can use its admitted secondary."""
    def retry(item: Exception) -> bool:
        return provider_failure_allows_fallback(item, allow_subscription_fallback=allow_subscription_fallback,
                                                compatibility_status=compatibility_status)

    if isinstance(exc, ExceptionGroup):
        return all(retry(item) for item in cast(ExceptionGroup[Exception], exc).exceptions)
    if isinstance(exc, NativeTurnStreamError) or isinstance(exc.__cause__, NativeTurnStreamError):
        return False
    if isinstance(exc, SubscriptionAccessError) or isinstance(exc.__cause__, SubscriptionAccessError):
        return allow_subscription_fallback
    if isinstance(exc, (httpx.TransportError, httpx2.TransportError, ProviderAuthenticationError, ProviderUnavailableError)):
        return True
    if isinstance(exc, (PermissionError, ValueError)):
        return False
    if isinstance(exc, ProviderHTTPError):
        return exc.status_code in _ELIGIBLE_HTTP_CODES
    if compatibility_status is not None and (status := compatibility_status(exc)) is not None:
        return status in _ELIGIBLE_HTTP_CODES
    if isinstance(exc.__cause__, Exception) and retry(exc.__cause__):
        return True
    return provider_reports_overload(str(exc))


def provider_reports_overload(message: str) -> bool:
    message = message.lower()
    return any(marker in message for marker in (
        "servers are currently overloaded", "overloaded_error", "provider_overloaded",
    ))


def profile_fallback_reason(exc: Exception) -> str:
    """Keep the subscription policy reason when a transport wraps the local refusal."""
    current: BaseException | None = exc
    while current is not None:
        if isinstance(current, SubscriptionAccessError):
            return f"{type(current).__name__}: {current}"[:2000]
        current = current.__cause__
    return f"{type(exc).__name__}: {exc}"[:2000]
