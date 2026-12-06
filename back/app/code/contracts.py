"""Code workspace runtime port; storage and authorization stay in app.code."""

from typing import AsyncContextManager, Literal, Protocol
from uuid import UUID

from pydantic import BaseModel, Field

Mode = Literal["read", "edit"]
RUNTIME_CONFIGURATION_LOCK_OFFSET = 8100000000


CodeEditorFailure = Literal[
    "code_console_unreachable",
    "code_editor_busy",
    "code_editor_credentials_rejected",
    "code_editor_embedded_unreachable",
    "code_editor_external_unreachable",
    "code_editor_origin_invalid",
    "code_editor_profile_conflict",
    "code_editor_profile_limit",
    "code_editor_start_failed",
    "code_editor_unavailable",
    "code_editor_updating",
    "code_runtime_not_configured",
]


class CodeEditorError(RuntimeError):
    """An editor failure whose reason can be shown without exposing runtime output."""

    def __init__(self, reason: CodeEditorFailure, message: str | None = None) -> None:
        super().__init__(message or reason)
        self.reason = reason


class CodeRuntimeNotConfiguredError(CodeEditorError):
    """The Console requires administrator preparation before opening its IDE."""

    def __init__(self, message: str = "The external Console has no prepared code runtime") -> None:
        super().__init__("code_runtime_not_configured", message)


class CodeSessionUnavailableError(RuntimeError):
    """The runtime has stopped this session; explicit authorized recovery is needed."""


class RepositoryReferenceError(ValueError):
    """The repository reference was rejected before discovery or registration."""


class RuntimeEndpoint(BaseModel):
    url: str
    credential: str
    unix_socket: str | None = None


class CodeConnection(BaseModel):
    """Immutable registered target identity; no transport secrets cross this port."""
    connection_id: int
    fingerprint: str
    owner_user_id: int | None = None


class WorkspaceTarget(BaseModel):
    home: str
    root: str
    git_paths: tuple[str, ...]
    generation: str
    root_identity: str | None = None
    git_identities: tuple[str, ...] = ()
    branch: str | None = None
    head: str | None = None


class RepositoryCandidates(BaseModel):
    paths: list[str] = Field(default_factory=list)
    truncated: bool = False


class CodeRuntime(Protocol):
    async def connection_for_agent(self, agent_id: int) -> CodeConnection: ...
    async def connection(self, connection_id: int) -> CodeConnection: ...
    async def discover(self, connection: CodeConnection, path: str) -> WorkspaceTarget: ...
    async def repositories(self, connection: CodeConnection) -> RepositoryCandidates: ...
    def endpoint(self, reference: CodeConnection, session: UUID | None = None) -> AsyncContextManager[RuntimeEndpoint]: ...
    async def open(self, config: CodeConnection, target: WorkspaceTarget, session: UUID, mode: Mode) -> None: ...
    async def close(self, config: CodeConnection, session: UUID, *, discard: bool = False) -> None: ...
    async def touch(self, config: CodeConnection, session: UUID) -> None: ...
    async def navigate(self, config: CodeConnection, session: UUID, file: str | None, view: str) -> None: ...


_runtime: CodeRuntime | None = None


def register_runtime(runtime: CodeRuntime) -> None:
    global _runtime
    _runtime = runtime


def runtime() -> CodeRuntime:
    if _runtime is None:
        raise RuntimeError("The code editor adapter is unavailable")
    return _runtime
