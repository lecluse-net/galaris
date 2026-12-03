"""Operational evidence from the SDK without retaining CLI output."""

from collections.abc import Generator
from contextlib import contextmanager
from dataclasses import dataclass, field
from typing import Literal
from uuid import UUID

from claude_agent_sdk import ClaudeSDKError, ProcessError
from loguru import logger

from app.agent import HarnessExecutionError
from app.agent.contracts import HarnessFailure


_STDERR_MARKERS = {
    "claude task transport failed (": "task_transport",
    "claude launcher failed (configuration,": "launcher_configuration",
    "claude launcher failed (worker,": "launcher_worker",
    "claude launcher failed (open-slot,": "launcher_slot_unavailable",
    "claude launcher failed (lock-slot,": "launcher_slot_busy",
    "claude launcher failed (inherit-slot,": "launcher_slot_inheritance",
    "claude launcher failed (exec,": "launcher_exec",
    "no conversation found": "session_missing",
    "unrecognized_model": "model_unrecognized",
    "permission denied": "permission_denied",
    "no space left on device": "workspace_full",
    "out of memory": "out_of_memory",
}


@dataclass
class ClaudeDiagnostics:
    run_id: UUID | None
    attempt_id: UUID | None
    phase: Literal["connect", "query", "receive", "close"] = "connect"
    stderr_lines: int = 0
    stderr_categories: set[str] = field(default_factory=set[str])

    def stderr(self, line: str) -> None:
        if self.stderr_lines >= 1000:
            return
        self.stderr_lines += 1
        prefix = line[:2048].lower()
        self.stderr_categories.update(category for marker, category in _STDERR_MARKERS.items() if marker in prefix)

    def warn(self, *, kind: str, exit_code: int | None = None, http_status: int | None = None) -> None:
        logger.warning(
            "Claude CLI failure (run={claude_run_id}, attempt={claude_attempt_id}, phase={claude_phase}, "
            "kind={claude_failure}, exit={claude_exit_code}, HTTP={claude_http_status}, "
            "stderr_lines={claude_stderr_lines}, stderr_categories={claude_stderr_categories})",
            claude_run_id=str(self.run_id) if self.run_id else None,
            claude_attempt_id=str(self.attempt_id) if self.attempt_id else None,
            claude_phase=self.phase,
            claude_failure=kind,
            claude_exit_code=exit_code,
            claude_http_status=http_status,
            claude_stderr_lines=self.stderr_lines,
            claude_stderr_categories=sorted(self.stderr_categories),
        )

    def warn_exception(self, exc: BaseException) -> None:
        self.warn(kind=type(exc).__name__, exit_code=exc.exit_code if isinstance(exc, ProcessError) else None)

    @contextmanager
    def protect(self) -> Generator[None]:
        try:
            yield
        except ClaudeSDKError as exc:
            self.warn_exception(exc)
            raise HarnessExecutionError(HarnessFailure(
                code="runtime", message="Claude CLI failed before completing its response.", retry="reconcile",
            )) from None
