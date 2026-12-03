"""Resolve authorized skills and adapt them for the legacy internal harness."""

from __future__ import annotations

from dataclasses import dataclass, replace
from typing import TYPE_CHECKING, Any

from loguru import logger
from pydantic import JsonValue

from app.skill import skill_service, storage
from app.skill import interface as skill_interface
from app.skill.contracts import runtime_skill_name

if TYPE_CHECKING:
    from pydantic_ai import RunContext
    from pydantic_ai.capabilities import Capability
    from pydantic_ai.tools import ToolDefinition


_MAX_INLINE_SKILL_INSTRUCTIONS_CHARS = 12_000
_MAX_RESOURCE_PATH_HINT_CHARS = 1_200
_MAX_SECTION_SCHEMA_VALUES = 200
SKILL_RESOURCE_ERROR_PREFIXES = (
    "The section parameter",
    "Section ",
    "Unable to read resource",
)


def _resource_tool_name(code: str) -> str:
    return f"skill_{code.replace('-', '_')}_read_file"


def _markdown_headings(content: str) -> list[tuple[int, str]]:
    """Return Markdown ATX headings without pulling their bodies into a prompt."""
    headings: list[tuple[int, str]] = []
    for line in content.splitlines():
        stripped = line.lstrip()
        marker = len(stripped) - len(stripped.lstrip("#"))
        if 1 <= marker <= 6 and len(stripped) > marker and stripped[marker] == " ":
            headings.append((marker, stripped[marker + 1 :].rstrip(" #").strip()))
    return headings


def _read_markdown_section(content: str, section: str) -> str:
    """Read one named Markdown section, including nested subsections."""
    requested = section.strip()
    marker = len(requested) - len(requested.lstrip("#"))
    if 1 <= marker <= 6 and len(requested) > marker and requested[marker] == " ":
        requested = requested[marker + 1 :].rstrip(" #").strip()
    wanted = requested.casefold()
    lines = content.splitlines()
    start: int | None = None
    level = 0
    for index, line in enumerate(lines):
        stripped = line.lstrip()
        marker = len(stripped) - len(stripped.lstrip("#"))
        if not (1 <= marker <= 6 and len(stripped) > marker and stripped[marker] == " "):
            continue
        heading = stripped[marker + 1 :].rstrip(" #").strip()
        if start is None:
            if heading.casefold() == wanted:
                start = index
                level = marker
        elif marker <= level:
            return "\n".join(lines[start:index]).rstrip() + "\n"
    if start is not None:
        return "\n".join(lines[start:]).rstrip() + "\n"
    available = ", ".join(title for _, title in _markdown_headings(content))
    return (
        f"Section {section!r} not found. Copy one available heading exactly without "
        "translating or paraphrasing it; optional leading Markdown # markers are accepted. "
        f"Available headings: {available}"
    )


def _resource_path_hint(code: str, *, owner_agent_id: int | None = None) -> str:
    """Expose a bounded exact path catalogue directly in the tool definition."""
    paths = [str(item["path"]) for item in storage.list_files(code, owner_agent_id=owner_agent_id)]
    if not paths:
        return "This skill currently has no resource files."
    catalogue = ", ".join(paths)
    if len(catalogue) <= _MAX_RESOURCE_PATH_HINT_CHARS:
        return f"Exact available resource paths: {catalogue}."
    return (
        "The resource catalogue is too large to embed here; call this tool with an empty "
        "path to list the exact paths before reading one."
    )


def _section_schema_values(code: str, *, owner_agent_id: int | None = None) -> tuple[str, ...]:
    """Return bounded exact headings accepted by the skill reader schema."""

    values: list[str] = []
    seen: set[str] = set()
    for item in storage.list_files(code, owner_agent_id=owner_agent_id):
        path = str(item["path"])
        if not bool(item["text"]) or not path.lower().endswith((".md", ".markdown")):
            continue
        try:
            content = storage.read_text(code, path, owner_agent_id=owner_agent_id)
        except (FileNotFoundError, OSError, ValueError):
            continue
        for _level, heading in _markdown_headings(content):
            if heading in seen:
                continue
            seen.add(heading)
            values.append(heading)
            if len(values) >= _MAX_SECTION_SCHEMA_VALUES:
                return tuple(values)
    return tuple(values)


def read_skill_resource(code: str, path: str = "", section: str = "", *, owner_agent_id: int | None = None) -> str:
    """List a skill package or read one of its text resources."""
    if not path.strip():
        if section.strip():
            return read_skill_resource(code, "SKILL.md", section, owner_agent_id=owner_agent_id)
        files = storage.list_files(code, owner_agent_id=owner_agent_id)
        if not files:
            return f"Skill {code!r} has no files."
        return "\n".join(
            f"- {item['path']} ({item['size']} bytes, "
            f"{'text' if item['text'] else 'binary'})"
            for item in files
        )
    try:
        content = storage.read_text(code, path.strip(), owner_agent_id=owner_agent_id)
        if section.strip():
            if not path.strip().lower().endswith((".md", ".markdown")):
                return "The section parameter is supported only for Markdown resources."
            return _read_markdown_section(content, section)
        return content
    except (OSError, ValueError) as exc:
        files = storage.list_files(code, owner_agent_id=owner_agent_id)
        available = ", ".join(str(item["path"]) for item in files) or "none"
        reason = type(exc).__name__ if isinstance(exc, OSError) else str(exc)
        return (
            f"Unable to read resource {path!r} from skill {code!r}: {reason}. "
            f"Available files: {available}. Do not retry the same missing path; use an "
            "available path, or omit path to list files."
        )


def skill_guide_instructions(code: str, instructions: str, tool_name: str, *, skill_id: str | None = None) -> str:
    """Keep large skills progressive instead of billing their full guide every turn."""
    skill_argument = f"`id=\"{skill_id}\"` and " if skill_id is not None else ""
    resource_guide = (
        "## Internal harness resources\n\n"
        f"The primary guide is `SKILL.md`. Use `{tool_name}` with {skill_argument}`path=\"SKILL.md\"` "
        "and an exact `section` when the guide section is known. A section without a path "
        "reads `SKILL.md`; omit both to list the package's actual files; "
        "never guess or synthesize a resource filename. "
        "Copy path and section values verbatim from the values shown here; never translate "
        "or paraphrase a heading. For Markdown, pass `section` to read only one named "
        "heading and its subsections; leading `#` markers are optional. "
        "Binary resources can be listed but are not inserted into the model context."
    )
    if len(instructions) <= _MAX_INLINE_SKILL_INSTRUCTIONS_CHARS:
        return f"{instructions.rstrip()}\n\n{resource_guide}"

    headings = [
        f"- {title}"
        for level, title in _markdown_headings(instructions)
        if level <= 2
    ]
    heading_index = "\n".join(headings) or "- SKILL.md (no headings detected)"
    return (
        f"# {code} capability\n\n"
        "The complete guide is intentionally kept out of the recurring model context because "
        f"it is large ({len(instructions)} characters). Read only the section needed for the "
        "current task; do not request the complete SKILL.md unless no targeted section can "
        "answer the question. The capability's tools remain available after loading.\n\n"
        "## Guide sections\n\n"
        f"{heading_index}\n\n"
        f"{resource_guide}"
    )


def _read_description(code: str, owner_agent_id: int | None = None) -> str:
    return (
        f"List files from the loaded {code!r} skill when path and section are empty, or read one "
        "text resource by its relative path. For Markdown, set section to an exact "
        "heading to return only that section and its subsections; without path, read SKILL.md. "
        "Copy exact path and heading values without translating or paraphrasing them. "
        f"{_resource_path_hint(code, owner_agent_id=owner_agent_id)}"
    )


_SECTION_DESCRIPTION = (
    "Empty, or one exact Markdown heading from the loaded skill package. Never translate or paraphrase it."
)
LEGACY_GALARIS_READ = _resource_tool_name("galaris")


def legacy_galaris_reader() -> dict[str, JsonValue]:
    """Project the actual historical Responses skill reader without its SDK."""
    section: dict[str, JsonValue] = {"default": "", "type": "string"}
    if values := _section_schema_values("galaris"):
        section.update({"enum": ["", *values], "description": _SECTION_DESCRIPTION})
    return {
        "name": LEGACY_GALARIS_READ, "type": "function", "strict": False,
        "description": _read_description("galaris"),
        "parameters": {
            "type": "object", "additionalProperties": False,
            "properties": {"path": {"default": "", "type": "string"}, "section": section},
        },
    }


def _build_capability(code: str, *, defer_loading: bool = True, owner_agent_id: int | None = None,
                      runtime_name: str | None = None, agent_id: int | None = None,
                      package_id: int | None = None) -> Capability[None] | None:
    inspection = storage.inspect(code, owner_agent_id=owner_agent_id)
    if not inspection.valid or not inspection.description:
        logger.warning(
            "Harness skill capability skipped invalid skill: code={} error={}",
            code,
            inspection.validation_error,
        )
        return None

    try:
        instructions = storage.read_text(code, "SKILL.md", owner_agent_id=owner_agent_id)
    except (FileNotFoundError, OSError, ValueError) as exc:
        logger.warning(
            "Harness skill capability skipped unreadable SKILL.md: code={} error={}",
            code,
            exc,
        )
        return None

    # Rust and Claude use the shared catalog and resource readers without the SDK.
    from pydantic_ai import ModelRetry
    from pydantic_ai.capabilities import Capability

    tool_name = _resource_tool_name(runtime_name or code)
    section_values = _section_schema_values(code, owner_agent_id=owner_agent_id)
    capability: Capability[None] = Capability(
        id=runtime_name or code,
        description=inspection.description,
        instructions=skill_guide_instructions(code, instructions, tool_name),
        defer_loading=defer_loading,
    )

    async def read_file(path: str = "", section: str = "") -> str:
        if agent_id is not None:
            await require_skill_access(agent_id, code, owner_agent_id, package_id)
        result = read_skill_resource(code, path, section, owner_agent_id=owner_agent_id)
        if result.startswith(SKILL_RESOURCE_ERROR_PREFIXES):
            raise ModelRetry(result)
        return result

    def prepare_read_file(
        _ctx: RunContext[None],
        definition: ToolDefinition,
    ) -> ToolDefinition:
        if not section_values:
            return definition
        parameters = dict(definition.parameters_json_schema)
        properties = dict(parameters.get("properties", {}))
        section_schema = dict(properties.get("section", {}))
        section_schema["enum"] = ["", *section_values]
        section_schema["description"] = _SECTION_DESCRIPTION
        properties["section"] = section_schema
        parameters["properties"] = properties
        return replace(definition, parameters_json_schema=parameters)

    capability.tool_plain(
        name=tool_name,
        description=_read_description(code, owner_agent_id),
        # A failed resource guess and a failed heading guess still leave the model
        # one turn to use the exact path and heading returned by the tool.  Keep
        # this aligned with the internal harness tool retry budget.
        retries=3,
        prepare=prepare_read_file,
    )(read_file)
    return capability


async def build_eager_skill_capabilities(agent_id: int) -> list[Capability[None]]:
    """Load only authorized skills explicitly configured for every conversation."""
    return await _build_authorized_capabilities(agent_id, eager_only=True)


async def build_internal_skill_capabilities(agent_id: int) -> list[Any]:
    """Build authorized skills with deferred loading unless explicitly configured."""
    return await _build_authorized_capabilities(agent_id, eager_only=False)


@dataclass(frozen=True)
class RuntimeSkill:
    id: str
    code: str
    owner_agent_id: int | None
    package_id: int | None
    eager: bool


async def list_runtime_skills(agent_id: int) -> list[RuntimeSkill]:
    """Resolve stable runtime names within the agent's currently authorized catalog."""
    occupied: set[str] = set()
    skills = [RuntimeSkill(runtime_skill_name(code, "generic", code, occupied), code, None, None,
                          storage.runtime_loading(code) == "eager")
              for code in sorted(await skill_service.get_assigned_codes(agent_id))]
    for package in await skill_interface.personal_packages(agent_id):
        eager = storage.runtime_loading(package.code, owner_agent_id=agent_id) == "eager"
        skills.append(RuntimeSkill(runtime_skill_name(package.code, "personal", str(package.id), occupied),
                                   package.code, agent_id, package.id, eager))
    return skills


async def require_skill_access(agent_id: int, code: str, owner_agent_id: int | None, package_id: int | None) -> None:
    if owner_agent_id is None:
        if code not in await skill_service.get_assigned_codes(agent_id):
            raise PermissionError("Skill authorization has been revoked")
    elif package_id not in {item.id for item in await skill_interface.personal_packages(agent_id)}:
        raise PermissionError("Personal skill authorization has been revoked")


async def _build_authorized_capabilities(agent_id: int, *, eager_only: bool) -> list[Capability[None]]:
    capabilities: list[Capability[None]] = []
    for skill in await list_runtime_skills(agent_id):
        if eager_only and not skill.eager:
            continue
        capability = _build_capability(
            skill.code, defer_loading=not skill.eager, runtime_name=skill.id,
            owner_agent_id=skill.owner_agent_id, agent_id=agent_id, package_id=skill.package_id,
        )
        if capability is not None:
            capabilities.append(capability)
    return capabilities


__all__ = ["build_eager_skill_capabilities", "build_internal_skill_capabilities"]
