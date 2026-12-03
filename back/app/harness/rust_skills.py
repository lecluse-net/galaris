"""Authorize and read the skill packages mounted by the Rust loop."""

import hashlib
import json
from collections.abc import Sequence
from typing import Literal

from pydantic import BaseModel, ConfigDict, Field, JsonValue, TypeAdapter

from app.agent import HarnessCheckpointError
from app.agent.contracts import ToolEffectPolicy
from app.skill import storage
from core.database import get_db_session
from core.native_runtime import RuntimeFeature, capture_native_command, runtime_binary

from .skills import (
    LEGACY_GALARIS_READ, RuntimeSkill, SKILL_RESOURCE_ERROR_PREFIXES, legacy_galaris_reader,
    list_runtime_skills, read_skill_resource,
    require_skill_access, skill_guide_instructions,
)

LOAD_SKILL = "load_capability"
READ_SKILL = "read_skill_file"
SKILL_TOOLS = frozenset({LOAD_SKILL, READ_SKILL})
SKILL_POLICIES: dict[str, ToolEffectPolicy] = {name: "read" for name in SKILL_TOOLS}
LEGACY_SKILL_POLICIES: dict[str, ToolEffectPolicy] = {LOAD_SKILL: "read", LEGACY_GALARIS_READ: "read"}
_DEFAULT_GALARIS = RuntimeSkill("galaris", "galaris", None, None, False)
_IDS = TypeAdapter(list[str])
_MAX_RECEIPT_BYTES = 2 * 1024 * 1024


class NativeSkill(BaseModel):
    model_config = ConfigDict(frozen=True)

    identity: RuntimeSkill
    description: str
    guide: str | None
    legacy_reader: dict[str, JsonValue] | None = Field(default=None, exclude_if=lambda value: value is None)


async def _guide(skill: RuntimeSkill, *, legacy: bool = False) -> str:
    instructions = storage.read_text(skill.code, "SKILL.md", owner_agent_id=skill.owner_agent_id)
    binary = runtime_binary(RuntimeFeature.LEGACY_GALARIS_SKILL_TASK_ADMISSION if legacy else RuntimeFeature.SKILL_GUIDE)
    if binary is None:
        # Older development images can still open checkpoints with the same guide bytes.
        return skill_guide_instructions(skill.code, instructions, LEGACY_GALARIS_READ if legacy else READ_SKILL,
                                        skill_id=None if legacy else skill.id)
    frame = json.dumps({
        "code": skill.code, "id": skill.id, "instructions": instructions,
        **({"legacy_galaris": True} if legacy else {}),
    }, ensure_ascii=False).encode() + b"\n"
    try:
        code, stdout, _ = await capture_native_command(binary, "skill-guide", frame, env={}, timeout=5)
        if code:
            raise RuntimeError(f"Native skill guide projection exited {code}.")
        guide: object = json.loads(stdout)
    except (OSError, ValueError) as exc:
        raise RuntimeError("Native skill guide projection failed.") from exc
    if not isinstance(guide, str):
        raise RuntimeError("Native skill guide projection returned an invalid response.")
    return guide


async def native_skills(agent_id: int) -> list[NativeSkill]:
    async with get_db_session():
        assigned = await list_runtime_skills(agent_id)
    skills: list[NativeSkill] = []
    for skill in assigned:
        try:
            inspection = storage.inspect(skill.code, owner_agent_id=skill.owner_agent_id)
            if inspection.valid and inspection.description:
                skills.append(NativeSkill(identity=skill, description=inspection.description,
                                          guide=await _guide(skill) if skill.eager else None))
        except (OSError, ValueError):
            continue
    return skills


def legacy_galaris_skill(assigned: Sequence[RuntimeSkill]) -> tuple[str, NativeSkill] | None:
    """Bind the sole default, read-only built-in package rather than a mutable workspace."""
    if list(assigned) != [_DEFAULT_GALARIS]:
        return None
    try:
        inspection = storage.inspect("galaris")
        files = storage.list_files("galaris")
        if (not inspection.valid or not inspection.description or len(files) != 1
                or files[0]["path"] != "SKILL.md" or not files[0]["text"]):
            return None
        raw = storage.read_file("galaris", "SKILL.md").content
        if not raw or len(raw) > _MAX_RECEIPT_BYTES or len(raw) != files[0]["size"]:
            return None
        reader = legacy_galaris_reader()
        identity = json.dumps([inspection.description, files, reader], sort_keys=True, ensure_ascii=False).encode()
        digest = hashlib.sha256(b"legacy-galaris-skill/v1\0" + identity + b"\0" + raw).hexdigest()
        return digest, NativeSkill(identity=_DEFAULT_GALARIS, description=inspection.description, guide=None,
                                   legacy_reader=reader)
    except (OSError, ValueError):
        return None


async def require_default_galaris_skill(agent_id: int) -> None:
    async with get_db_session():
        if await list_runtime_skills(agent_id) != [_DEFAULT_GALARIS]:
            raise HarnessCheckpointError("The admitted Galaris Skill is no longer authorized.")


def skill_manifest(skills: Sequence[NativeSkill] | None) -> list[dict[str, JsonValue]] | None:
    if skills is None:
        return None
    return [
        {"id": item.identity.id, "description": item.description, "guide": item.guide,
         **({"legacy_reader": item.legacy_reader} if item.legacy_reader is not None else {})}
        for item in skills
    ]


async def authorize_active_skills(agent_id: int, skills: Sequence[NativeSkill] | None, active: object) -> None:
    if not skills:
        return
    active_ids = _IDS.validate_python(active, strict=True)
    if not active_ids:
        return
    admitted = {item.identity.id: item.identity for item in skills}
    async with get_db_session():
        current = {item.id: item for item in await list_runtime_skills(agent_id)}
    if any(skill_id not in admitted or current.get(skill_id) != admitted[skill_id] for skill_id in active_ids):
        raise HarnessCheckpointError("A loaded Rust skill no longer matches an authorized package.")


def _error(message: str, *, legacy: bool = False) -> tuple[str, bool]:
    data = {"error": message} if legacy else {"status": "error", "error": message}
    return json.dumps(data, ensure_ascii=False, separators=(",", ":")) if legacy else json.dumps(data), False


async def invoke_skill(
    agent_id: int, skills: Sequence[NativeSkill], name: str, arguments: dict[str, JsonValue],
    *, duplicate: Literal["active", "same_reply"] | None = None,
) -> tuple[str, bool]:
    legacy = len(skills) == 1 and skills[0].legacy_reader is not None
    if legacy:
        if name == LEGACY_GALARIS_READ or (name == LOAD_SKILL and arguments.get("id") == _DEFAULT_GALARIS.id):
            skill = _DEFAULT_GALARIS
        elif name == LOAD_SKILL:
            return _error(f"No capability found with id {arguments.get('id')!r}.", legacy=True)
        else:
            return _error("Use an exact skill ID from the current catalogue.", legacy=True)
    else:
        skill = next((item.identity for item in skills if item.identity.id == arguments.get("id")), None)
        if skill is None or name not in SKILL_TOOLS:
            return _error("Use an exact skill ID from the current catalogue.")
    path, section = arguments.get("path", ""), arguments.get("section", "")
    if not isinstance(path, str) or not isinstance(section, str):
        return _error("The skill path and section must be text.", legacy=legacy)
    try:
        async with get_db_session():
            await require_skill_access(agent_id, skill.code, skill.owner_agent_id, skill.package_id)
        if name == LOAD_SKILL and legacy:
            if duplicate == "active":
                return _error(
                    "Capability 'galaris' is already active. Use its existing instructions and any tools it provides; "
                    "do not call `load_capability` for it again.", legacy=True,
                )
            if duplicate == "same_reply":
                return _error(
                    "Capability 'galaris' is already being loaded by an earlier `load_capability` call in this response; "
                    "do not call `load_capability` for it again.", legacy=True,
                )
            content = await _guide(skill, legacy=True)
        elif name == LOAD_SKILL:
            content = await _guide(skill)
        else:
            content = read_skill_resource(skill.code, path, section, owner_agent_id=skill.owner_agent_id)
    except (OSError, ValueError):
        return _error("This Galaris skill is unavailable.", legacy=legacy)
    if name != LOAD_SKILL and content.startswith(SKILL_RESOURCE_ERROR_PREFIXES):
        return _error(content, legacy=legacy)
    encoded = json.dumps(content, ensure_ascii=False)
    if len(encoded.encode()) > _MAX_RECEIPT_BYTES:
        return _error("Read a smaller section of this skill.", legacy=legacy)
    return encoded, True


async def settle_skill(
    agent_id: int, skills: Sequence[NativeSkill], name: str, arguments: dict[str, JsonValue],
    *, saved_content: str | None, saved_success: bool,
    duplicate: Literal["active", "same_reply"] | None = None,
) -> tuple[str, bool]:
    if saved_content is not None and not saved_success:
        return saved_content, False
    content, success = await invoke_skill(agent_id, skills, name, arguments, duplicate=duplicate)
    if saved_content is not None and (not success or content != saved_content):
        raise HarnessCheckpointError("The saved Rust skill content or its authorization changed.")
    return content, success
