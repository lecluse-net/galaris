"""Persist Claude's native notes in the admitted agent's SSH Console."""

import asyncio
import json
import re
import stat
from collections.abc import Awaitable, Callable, Mapping
from dataclasses import dataclass, field
from hashlib import sha256
from html import escape
from pathlib import Path
from typing import cast

from claude_agent_sdk.types import HookContext, HookInput, HookJSONOutput, HookMatcher
from loguru import logger
from sqlalchemy import func, select

from app.console import ConsoleRunResource, resolve_ssh_connection
from app.file_share import ResourceContext, materialize_resource, resource_create, resource_write
from core.database import get_db_session
from core.util import complete_io, get_encryption_service


NATIVE_MEMORY_TOOLS = ("Read", "Write", "Edit")
_NOTE_NAME = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,119}\.md")
_MAX_FILES = 64
_MAX_NOTE_BYTES = 64 * 1024
_MAX_NOTES_BYTES = 256 * 1024
_MAX_SNAPSHOT_BYTES = 2 * 1024 * 1024
_TRANSFER_TIMEOUT = 15


@dataclass(frozen=True)
class ClaudeMemory:
    agent_id: int
    principal: str
    console: ConsoleRunResource
    authorize: Callable[[], Awaitable[int | None]]

    @property
    def _identity(self) -> bytes:
        return sha256(f"galaris:claude-memory:v1:{self.agent_id}:{self.principal}".encode()).digest()

    @property
    def _uri(self) -> str:
        return f"console://.claude/memory/{self._identity.hex()}.snapshot"

    @property
    def _context(self) -> ResourceContext:
        return ResourceContext(self.agent_id, "internal", console_resource=self.console)

    async def restore(self, workspace: Path) -> "ClaudeMemoryProjection | None":
        try:
            async with asyncio.timeout(_TRANSFER_TIMEOUT), get_db_session():
                await self._authorize_console()
                notes = await self._read(workspace)
            directory = workspace / "native-memory"
            directory.mkdir(mode=0o700)
            for name, content in (notes or {}).items():
                path = directory / name
                path.write_text(content, encoding="utf-8")
                path.chmod(0o600)
            return ClaudeMemoryProjection(self, directory, notes or {})
        except Exception as exc:
            logger.warning("Claude Console memory could not be restored ({})", type(exc).__name__)
            return None

    async def _authorize_console(self) -> None:
        await self.authorize()
        current = await resolve_ssh_connection(self.agent_id)
        if current is None or current.recovery_scope != self.console.config.recovery_scope:
            raise PermissionError("The agent's Console binding changed.")

    async def _read(self, workspace: Path) -> dict[str, str] | None:
        destination = workspace / "native-memory.snapshot"
        try:
            await materialize_resource(self._context, self._uri, destination, max_bytes=_MAX_SNAPSHOT_BYTES)
            payload: object = json.loads(get_encryption_service().decrypt(destination.read_text(encoding="ascii")))
        except FileNotFoundError:
            return None
        finally:
            destination.unlink(missing_ok=True)
        if not isinstance(payload, dict):
            raise ValueError("Invalid Claude memory snapshot.")
        values = cast(Mapping[str, object], payload)
        if values.get("identity") != self._identity.hex():
            raise ValueError("This Claude memory snapshot belongs to another scope.")
        return _validated_notes(values.get("notes"))

    async def save(self, workspace: Path, before: dict[str, str], after: dict[str, str]) -> None:
        async with asyncio.timeout(_TRANSFER_TIMEOUT), get_db_session() as db:
            # Serialize only publication for this agent and principal across backend workers.
            lock_key = int.from_bytes(self._identity[:8], byteorder="big", signed=True)
            await db.execute(select(func.pg_advisory_xact_lock(lock_key)))
            await self._authorize_console()
            latest = await self._read(workspace)
            current = latest or {}
            changed = {name for name in before.keys() | after.keys() if before.get(name) != after.get(name)}
            if any(current.get(name) not in (before.get(name), after.get(name)) for name in changed):
                raise ValueError("Claude memory changed in another execution.")
            merged = {name: content for name, content in current.items() if name not in changed}
            merged.update({name: after[name] for name in changed if name in after})
            validated = _validated_notes(merged)
            if validated == current:
                return
            payload = json.dumps({"identity": self._identity.hex(), "notes": validated}, ensure_ascii=False)
            content = get_encryption_service().encrypt(payload).encode("ascii")
            if len(content) > _MAX_SNAPSHOT_BYTES:
                raise ValueError("Claude memory snapshot exceeds its storage limit.")
            if latest is None:
                await resource_create(self._context, self._uri, content, max_bytes=_MAX_SNAPSHOT_BYTES)
            else:
                await resource_write(self._context, self._uri, content, atomic_console_replace=True)


@dataclass
class ClaudeMemoryProjection:
    memory: ClaudeMemory
    directory: Path
    before: dict[str, str]
    _publish_lock: asyncio.Lock = field(default_factory=asyncio.Lock, init=False)

    def prompt(self) -> str:
        # A custom verbatim SDK prompt needs the native index projected explicitly.
        index = "\n".join(self.before.get("MEMORY.md", "").splitlines()[:200])
        index = index.encode("utf-8")[:25 * 1024].decode("utf-8", errors="ignore")
        instructions = (
            f"Your Claude memory directory is {self.directory}. "
            "Use its Markdown notes for reusable work methods and technical conventions. "
            "Use Galaris Memory for facts, preferences, decisions and their sources. "
            "Do not copy personal or conversation-specific data into Claude notes."
        )
        if index:
            instructions += f"\n<claude_memory_index>\n{escape(index)}\n</claude_memory_index>"
        return instructions

    def hook(self) -> HookMatcher:
        return HookMatcher(matcher="Read|Write|Edit", hooks=[self._authorize_tool], on_failure="block")

    def publication_hook(self) -> HookMatcher:
        return HookMatcher(matcher="Write|Edit", hooks=[self._publish_tool], on_failure="block",
                           timeout=_TRANSFER_TIMEOUT + 2)

    async def _authorize_tool(self, event: HookInput, _tool_use_id: str | None,
                              _context: HookContext) -> HookJSONOutput:
        if event["hook_event_name"] == "PreToolUse" and event["tool_name"] in NATIVE_MEMORY_TOOLS:
            path = event["tool_input"].get("file_path")
            if isinstance(path, str) and self._owns_note(Path(path)) and self._within_write_limits(event):
                return {}
        return {"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny",
            "permissionDecisionReason": "Native file tools are limited to bounded Claude memory Markdown notes. "
                                        "Use Galaris file tools for other resources."}}

    def _within_write_limits(self, event: HookInput) -> bool:
        if event["hook_event_name"] != "PreToolUse" or event["tool_name"] == "Read":
            return True
        text = event["tool_input"].get("content" if event["tool_name"] == "Write" else "new_string")
        return isinstance(text, str) and len(text.encode("utf-8")) <= _MAX_NOTE_BYTES

    async def _publish_tool(self, event: HookInput, _tool_use_id: str | None,
                            _context: HookContext) -> HookJSONOutput:
        if event["hook_event_name"] != "PostToolUse" or await self.persist():
            return {}
        return {"decision": "block", "reason": (
            "Galaris could not save this Claude memory change to the agent's Console. "
            "The local edit is temporary. Do not report the note as saved."
        )}

    def _owns_note(self, path: Path) -> bool:
        if path.parent != self.directory or _NOTE_NAME.fullmatch(path.name) is None:
            return False
        try:
            info = path.lstat()
        except FileNotFoundError:
            return True
        return stat.S_ISREG(info.st_mode) and info.st_nlink == 1

    def _collect(self) -> dict[str, str]:
        notes: dict[str, str] = {}
        for path in self.directory.iterdir():
            if not self._owns_note(path) or path.stat().st_size > _MAX_NOTE_BYTES:
                raise ValueError("Invalid Claude memory note.")
            notes[path.name] = path.read_text(encoding="utf-8")
            if len(notes) > _MAX_FILES:
                raise ValueError("Too many Claude memory notes.")
        return _validated_notes(notes)

    async def persist(self) -> bool:
        try:
            async with self._publish_lock:
                notes = await complete_io(self._collect)
                if notes != self.before:
                    await self.memory.save(self.directory.parent, self.before, notes)
                    self.before = notes
            return True
        except Exception as exc:
            logger.warning("Claude Console memory could not be saved ({})", type(exc).__name__)
            return False


def _validated_notes(raw: object) -> dict[str, str]:
    if not isinstance(raw, dict):
        raise ValueError("Invalid Claude memory snapshot.")
    values = cast(Mapping[object, object], raw)
    if len(values) > _MAX_FILES:
        raise ValueError("Too many Claude memory notes.")
    notes: dict[str, str] = {}
    size = 0
    for name, content in values.items():
        if not isinstance(name, str) or _NOTE_NAME.fullmatch(name) is None or not isinstance(content, str):
            raise ValueError("Invalid Claude memory note.")
        note_size = len(content.encode("utf-8"))
        size += note_size
        if note_size > _MAX_NOTE_BYTES or size > _MAX_NOTES_BYTES:
            raise ValueError("Claude memory snapshot exceeds its content limit.")
        notes[name] = content
    return notes
