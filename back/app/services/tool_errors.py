"""Safe, actionable diagnostics shared by every native MCP function."""

from __future__ import annotations

import errno
import re
import traceback
from collections.abc import Sequence
from dataclasses import dataclass
from typing import Literal

from pydantic import ValidationError

from core.i18n import render_prompt, t
from .contracts import ScopePreflightRejected, ToolCallRejectedError, ToolPermissionRejectedError


class RecoverableToolError(RuntimeError):
    """A bounded, model-safe domain error that the caller can act on.

    Native tools must only use this exception for messages deliberately written for
    model consumption. Arbitrary provider exceptions continue through the categorized,
    redacted path so credentials and transport details cannot leak.
    """


ToolFailureKind = Literal[
    "scope_clarification",
    "scope_denied",
    "actionable",
    "invalid_arguments",
    "not_found",
    "already_exists",
    "permission_denied",
    "authentication",
    "unsupported",
    "timeout",
    "connection",
    "capacity",
    "rate_limited",
    "provider",
    "unexpected",
]


@dataclass(frozen=True)
class ToolFailure:
    kind: ToolFailureKind
    error_type: str
    detail: str = ""
    http_status: int | None = None


_INLINE_SECRET = re.compile(
    r"(?i)(bearer\s+)[a-z0-9._~+/=-]{12,}|"
    r"((?:api[_-]?key|access[_-]?token|refresh[_-]?token|authorization|cookie|"
    r"credential|password|passwd|private[_-]?key|token|secret)\s*[:=]\s*)"
    r"[^\s,;]+|"
    r"(?:sk|ghp|gho|github_pat|xox[baprs])[-_][a-z0-9_-]{12,}|"
    r"eyj[a-z0-9_-]{10,}\.[a-z0-9_-]{10,}\.[a-z0-9_-]{10,}"
)
_PRIVATE_KEY = re.compile(
    r"-----BEGIN (?:RSA |EC |OPENSSH )?PRIVATE KEY-----",
    re.IGNORECASE,
)
_FAILURE_REFERENCE = re.compile(
    r"(?:Error reference|Référence d[’']erreur)\s*:\s*([0-9a-f]{12})\b",
    re.IGNORECASE,
)
_DIAGNOSTIC_SECRET = re.compile(
    r'''(?i)(["']?(?:api[_-]?key|authorization|cookie|password|passwd|credential|'''
    r'''(?:access[_-]?|refresh[_-]?)?token|secret)["']?\s*[:=]\s*)'''
    r'''(?:"[^"]*"|'[^']*'|[^\s,;]+)'''
)


def native_failure_key(message: str) -> str | None:
    """Correlate a native diagnostic across MCP, the runtime and the facade."""

    match = _FAILURE_REFERENCE.search(message)
    return f"native-tool:{match.group(1).lower()}" if match is not None else None


def exception_diagnostic(exc: BaseException) -> list[dict[str, str]]:
    """Bounded administrative evidence, never included in an MCP response."""

    result: list[dict[str, str]] = []
    for item in _exception_chain(exc)[:8]:
        # Provider URLs may contain credentials and opaque signed query parameters.
        detail = re.sub(r"https?://[^\s<>\"']+", "[redacted URL]", str(item))
        detail = re.sub(r"(?i)\bBearer\s+[^\s,;\"']+", "Bearer [redacted]", detail)
        detail = _DIAGNOSTIC_SECRET.sub(r"\1[redacted]", detail)
        result.append({
            "type": type(item).__name__,
            "message": _public_error_detail(detail),
            "locations": safe_trace(item),
        })
    return result


def _public_error_detail(value: object, *, limit: int = 2_000) -> str:
    """Return a bounded diagnostic deliberately safe for model consumption."""

    detail = " ".join(str(value or "").split())
    if not detail or _PRIVATE_KEY.search(detail):
        return ""

    def replacement(match: re.Match[str]) -> str:
        return f"{match.group(1) or match.group(2) or ''}[redacted]"

    return _INLINE_SECRET.sub(replacement, detail)[:limit]


def _exception_chain(exc: BaseException) -> tuple[BaseException, ...]:
    chain: list[BaseException] = []
    current: BaseException | None = exc
    seen: set[int] = set()
    while current is not None and id(current) not in seen:
        seen.add(id(current))
        chain.append(current)
        current = current.__cause__ or current.__context__
    return tuple(chain)


def argument_validation_diagnostic(exc: BaseException) -> list[dict[str, str]]:
    """Expose bounded validation constraints without submitted inputs or context."""

    for cause in _exception_chain(exc)[:8]:
        if isinstance(cause, ValidationError):
            return [
                {
                    "path": _public_error_detail(".".join(str(part) for part in error["loc"]), limit=300),
                    "type": error["type"],
                    "message": _public_error_detail(error["msg"], limit=500),
                }
                for error in cause.errors(include_url=False, include_input=False, include_context=False)[:8]
            ]
    return []


def _http_status(chain: Sequence[BaseException]) -> int | None:
    for item in chain:
        if type(item).__name__ == "ModelHTTPError":
            status_code = getattr(item, "status_code", None)
            if isinstance(status_code, int):
                return status_code
        response = getattr(item, "response", None)
        status_code = getattr(response, "status_code", None)
        if isinstance(status_code, int):
            return status_code
    return None


def _has_exception_name(chain: Sequence[BaseException], *names: str) -> bool:
    expected = set(names)
    return any(type(item).__name__ in expected for item in chain)


def _declared_boundary_detail(exc: BaseException) -> str:
    """Expose only errors deliberately raised from a native MCP boundary."""

    frames = traceback.extract_tb(exc.__traceback__)
    if not frames or not frames[-1].filename.replace("\\", "/").endswith("/mcp.py"):
        return ""
    return _public_error_detail(exc)


def _value_error_kind(detail: str) -> ToolFailureKind:
    """Recover common domain semantics from model-safe boundary validation text."""

    normalized = detail.casefold().replace("’", "'")
    if any(
        marker in normalized
        for marker in ("not found", "does not exist", "introuvable", "n'existe pas")
    ):
        return "not_found"
    if "already exists" in normalized or "existe déjà" in normalized:
        return "already_exists"
    return "invalid_arguments"


def classify_tool_failure(exc: Exception) -> ToolFailure:
    """Classify failures without exposing arbitrary provider exception messages."""

    error_type = type(exc).__name__
    if isinstance(exc, ScopePreflightRejected):
        return ToolFailure(
            "scope_clarification" if exc.decision == "clarify" else "scope_denied",
            error_type,
            _public_error_detail(exc),
        )
    if isinstance(exc, RecoverableToolError):
        return ToolFailure(
            "actionable",
            error_type,
            _public_error_detail(exc),
        )
    if isinstance(exc, ToolPermissionRejectedError):
        return ToolFailure("permission_denied", error_type, _public_error_detail(exc))
    if isinstance(exc, ToolCallRejectedError):
        # These are deliberate pre-effect rejections, including preconditions
        # checked below mcp.py (for example a missing durable-console helper).
        detail = _public_error_detail(exc)
        return ToolFailure(_value_error_kind(detail), error_type, detail)

    chain = _exception_chain(exc)
    safe_domain_errors = {
        "GoalRevisionConflict",
        "MemoryConflictError",
        "DocumentConflictError",
        "MemorySafetyError",
        "ResourceValidationError",
        "ResourceRevisionConflict",
        "ResourceUriError",
        "RichTextError",
    }
    for cause in chain:
        if type(cause).__name__ == "GalarisPeerContactDeniedError":
            return ToolFailure("permission_denied", error_type, _public_error_detail(cause))
        if type(cause).__name__ in safe_domain_errors:
            return ToolFailure("actionable", error_type, _public_error_detail(cause))
    if _has_exception_name(chain, "MemoryPermissionError"):
        return ToolFailure("permission_denied", error_type)
    if _has_exception_name(chain, "DocumentPermissionError"):
        return ToolFailure("permission_denied", error_type)
    if _has_exception_name(chain, "MemoryNotFoundError"):
        return ToolFailure("not_found", error_type)
    if _has_exception_name(chain, "DocumentNotFoundError"):
        return ToolFailure("not_found", error_type)
    status_code = _http_status(chain)
    if _has_exception_name(chain, "ModelHTTPError") and status_code in {400, 412, 422}:
        # An internal model request is not the caller's MCP argument contract.
        return ToolFailure("provider", error_type, http_status=status_code)
    if status_code in {400, 412, 422}:
        return ToolFailure("invalid_arguments", error_type, http_status=status_code)
    if status_code == 401:
        return ToolFailure("authentication", error_type, http_status=status_code)
    if status_code == 403:
        return ToolFailure("permission_denied", error_type, http_status=status_code)
    if status_code == 404:
        return ToolFailure("not_found", error_type, http_status=status_code)
    if status_code == 409:
        return ToolFailure("already_exists", error_type, http_status=status_code)
    if status_code in {405, 501}:
        return ToolFailure("unsupported", error_type, http_status=status_code)
    if status_code in {408, 504}:
        return ToolFailure("timeout", error_type, http_status=status_code)
    if status_code in {413, 507}:
        return ToolFailure("capacity", error_type, http_status=status_code)
    if status_code == 429:
        return ToolFailure("rate_limited", error_type, http_status=status_code)
    if status_code is not None and 400 <= status_code <= 599:
        # Providers can return non-standard HTTP errors without this being a local MCP failure.
        return ToolFailure("provider", error_type, http_status=status_code)

    # Preserve the current filesystem failure before inspecting a handled lookup.
    # Creating a missing package may fail with PermissionError while the earlier
    # FileNotFoundError remains in __context__. The inverse also matters: an ACL
    # may deliberately hide a resource with FileNotFoundError from PermissionError.
    for cause in chain:
        name = type(cause).__name__
        if isinstance(cause, FileExistsError) or name == "SFTPFileAlreadyExists":
            return ToolFailure("already_exists", error_type, _declared_boundary_detail(exc))
        if isinstance(cause, FileNotFoundError) or name in {
            "SFTPNoSuchFile", "SFTPNoSuchPath", "SFTPNoMedia",
        }:
            return ToolFailure("not_found", error_type, _declared_boundary_detail(exc))
        if isinstance(cause, PermissionError) or name in {
            "SFTPPermissionDenied", "SFTPWriteProtect", "SFTPCannotDelete",
            "SFTPOwnerInvalid", "SFTPGroupInvalid",
        }:
            return ToolFailure("permission_denied", error_type, _declared_boundary_detail(exc))
    if any(isinstance(item, NotImplementedError) for item in chain) or _has_exception_name(
        chain,
        "SFTPOpUnsupported",
    ):
        return ToolFailure("unsupported", error_type, _declared_boundary_detail(exc))
    if any(isinstance(item, TimeoutError) for item in chain) or _has_exception_name(
        chain,
        "ConnectTimeout",
        "ReadTimeout",
        "WriteTimeout",
        "PoolTimeout",
    ):
        return ToolFailure("timeout", error_type)
    if any(isinstance(item, ConnectionError) for item in chain) or _has_exception_name(
        chain,
        "ConnectError",
        "NetworkError",
        "ConnectionLost",
        "DisconnectError",
        "ChannelOpenError",
        "SFTPNoConnection",
        "SFTPConnectionLost",
    ):
        return ToolFailure("connection", error_type)
    if any(
        isinstance(item, OSError) and item.errno in {errno.ENOSPC, errno.EDQUOT}
        for item in chain
    ):
        return ToolFailure("capacity", error_type)
    if _has_exception_name(chain, "SFTPNoSpaceOnFilesystem", "SFTPQuotaExceeded"):
        return ToolFailure("capacity", error_type)
    if any(isinstance(item, (IsADirectoryError, NotADirectoryError)) for item in chain) or (
        _has_exception_name(
            chain,
            "SFTPNotADirectory",
            "SFTPFileIsADirectory",
            "SFTPInvalidFilename",
            "SFTPInvalidParameter",
            "SFTPLinkLoop",
        )
    ):
        return ToolFailure("invalid_arguments", error_type)
    if isinstance(exc, ValueError):
        # ValueError is also raised by provider libraries. Its arbitrary text remains
        # redacted unless a tool deliberately raises it at its MCP boundary.
        detail = _declared_boundary_detail(exc)
        return ToolFailure(_value_error_kind(detail), error_type, detail)
    if _has_exception_name(chain, "SFTPFailure", "SFTPError"):
        return ToolFailure("provider", error_type)
    return ToolFailure("unexpected", error_type)


def _failure_hint_key(tool_name: str, kind: ToolFailureKind) -> str:
    if kind == "not_found" and tool_name == "file_create":
        return "not_found_file_create"
    if kind == "already_exists" and tool_name.startswith("file_"):
        return "already_exists_file"
    if kind == "not_found" and tool_name.startswith("file_"):
        return "not_found_file"
    return kind


def render_tool_failure(
    *,
    tool_name: str,
    failure: ToolFailure,
    language: str,
    reference: str,
) -> str:
    """Render a localized failure which tells the model what to do next."""

    # Keep the permission/effect category stable while distinguishing an HTTP
    # refusal from a local ACL failure. Never expose the provider URL or body.
    diagnostic_key = (
        "permission_denied_http"
        if failure.kind == "permission_denied" and failure.http_status == 403
        else failure.kind
    )
    hint_key = (
        diagnostic_key
        if diagnostic_key != failure.kind or failure.http_status is not None
        else _failure_hint_key(tool_name, failure.kind)
    )
    reason = failure.detail or t(
        f"services.call_failure_reasons.{diagnostic_key}",
        language,
    )
    if failure.http_status is not None and failure.http_status != 403:
        reason = render_prompt(
            t("services.call_failure_http", language),
            status=failure.http_status,
            reason=reason,
        )
    hint = t(
        f"services.call_failure_hints.{hint_key}",
        language,
    )
    return render_prompt(
        t("services.call_failure", language),
        name=tool_name,
        reason=reason,
        error_type=failure.error_type,
        hint=hint,
        reference=reference,
    )


def safe_trace(exc: BaseException) -> str:
    """Return code locations only, excluding exception values and tool arguments."""

    frames = traceback.extract_tb(exc.__traceback__)[-12:]
    return " <- ".join(
        f"{frame.filename.rsplit('/back/', 1)[-1]}:{frame.lineno}:{frame.name}"
        for frame in frames
    ) or "unavailable"


__all__ = [
    "RecoverableToolError",
    "ToolFailure",
    "classify_tool_failure",
    "render_tool_failure",
    "safe_trace",
    "exception_diagnostic",
    "argument_validation_diagnostic",
    "native_failure_key",
]
