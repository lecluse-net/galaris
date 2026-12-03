import json
import subprocess
import sys
from contextlib import asynccontextmanager
from pathlib import Path
from textwrap import dedent
from types import SimpleNamespace
from typing import Any, cast
from unittest.mock import AsyncMock

import pytest
from pydantic_ai import Agent as PydanticAgent
from pydantic_ai.messages import ModelMessage, ModelResponse, TextPart, ToolCallPart
from pydantic_ai.models.function import AgentInfo, FunctionModel

from app.agent import HarnessCheckpointError
from app.harness import runtime, rust_skills
from app.harness.skills import (
    _MAX_INLINE_SKILL_INSTRUCTIONS_CHARS,
    _build_capability,
    _section_schema_values,
    build_eager_skill_capabilities,
    build_internal_skill_capabilities,
    read_skill_resource,
    skill_guide_instructions,
)
from app.skill import interface as skill_interface
from app.skill import skill_service, storage
from core.native_runtime import RuntimeFeature, runtime_binary


@pytest.mark.asyncio
@pytest.mark.parametrize("revocation", ["skill", "connection", "catalogue"])
async def test_authorized_product_guide_loads_without_agent_identity_and_respects_revocations(db, revocation):
    from sqlalchemy import select
    from app.agent.models import Agent, Title
    from app.connection import Connection
    from app.connection.facade import set_connection_function_state
    from app.services import ServiceModel, initialize_admin_agent_connections
    from core.user import UserModel

    user = UserModel(email="product-guide@example.test", hashed_password="unused")
    title = Title(label="Synthetic guide", gender="X")
    db.add_all([user, title])
    await db.flush()
    # Neither name nor installation marker controls runtime loading.
    assistant = Agent(code="renamed-guide", first_name="Custom name", last_name="",
                      title_id=title.id, user_id=user.id)
    other = Agent(code="galaris", first_name="Galaris", last_name="",
                  title_id=title.id, user_id=user.id)
    db.add_all([assistant, other])
    await db.flush()
    knowledge = await skill_service.get_by_code("galaris-knowledge")
    for agent in (assistant, other):
        await initialize_admin_agent_connections(agent.id)
        await skill_service.set_agent_authorization(knowledge.id, agent.id, "enabled")
    unassigned = Agent(code="unassigned", first_name="Galaris", last_name="",
                       title_id=title.id, user_id=user.id)
    db.add(unassigned)
    await db.flush()
    connections = (await db.scalars(select(Connection).join(ServiceModel).where(
        Connection.agent_id.in_([assistant.id, other.id]), ServiceModel.code == "galaris",
    ))).all()
    before = [(connection.id, connection.active) for connection in connections]

    capabilities = await build_eager_skill_capabilities(assistant.id)
    assert len(capabilities) == 1
    assert capabilities[0].id == "galaris-knowledge"
    assert capabilities[0].defer_loading is False
    guide = storage.read_text("galaris-knowledge", "SKILL.md").strip()
    observed: list[str] = []

    def respond(_messages: list[ModelMessage], info: AgentInfo) -> ModelResponse:
        observed.append(info.instructions or "")
        assert "load_capability" not in {tool.name for tool in info.function_tools}
        return ModelResponse(parts=[TextPart(content="Synthetic answer")])

    await PydanticAgent(FunctionModel(respond), capabilities=capabilities).run("Where is a setting?")
    assert len(observed) == 1 and guide in observed[0]
    assert [skill.id for skill in await build_eager_skill_capabilities(other.id)] == ["galaris-knowledge"]
    assert await build_eager_skill_capabilities(unassigned.id) == []
    task_skills = await build_internal_skill_capabilities(assistant.id)
    assert next(skill for skill in task_skills if skill.id == "galaris-knowledge").defer_loading is False
    other_skills = await build_internal_skill_capabilities(other.id)
    assert next(skill for skill in other_skills if skill.id == "galaris-knowledge").defer_loading is False
    assert [(connection.id, connection.active) for connection in connections] == before

    connection = next(connection for connection in connections if connection.agent_id == assistant.id)
    if revocation == "skill":
        await skill_service.set_agent_authorization(knowledge.id, assistant.id, "disabled")
    elif revocation == "connection":
        connection.active = False
        await db.flush()
    else:
        # Mandatory connection setup may already provision this function state.
        await set_connection_function_state(connection.id, "documentation_catalog", "disabled", commit=False)
    assert await build_eager_skill_capabilities(assistant.id) == []
    assert "galaris-knowledge" not in {
        skill.id for skill in await build_internal_skill_capabilities(assistant.id)
    }


def _write_skill(root: Path, code: str) -> None:
    directory = root / code
    (directory / "references").mkdir(parents=True)
    (directory / "SKILL.md").write_text(
        f"---\nname: {code}\ndescription: Research workflow.\n---\n\n"
        "Read references/guide.md when needed.\n",
        encoding="utf-8",
    )
    (directory / "references/guide.md").write_text("Use primary sources.\n", encoding="utf-8")


def test_native_and_claude_skills_work_without_pydantic_ai(tmp_path: Path) -> None:
    _write_skill(tmp_path, "research")
    result = subprocess.run(
        [sys.executable, "-c", dedent(r"""
            import asyncio
            import json
            import sys
            from contextlib import asynccontextmanager
            from importlib.abc import MetaPathFinder
            from unittest.mock import AsyncMock, patch

            class WithoutPydanticAI(MetaPathFinder):
                def find_spec(self, fullname, path=None, target=None):
                    if fullname == "pydantic_ai" or fullname.startswith("pydantic_ai."):
                        raise ImportError("Unexpected SDK dependency: " + fullname)

            sys.meta_path.insert(0, WithoutPydanticAI())
            from app.harness import claude_skills, rust_skills
            from app.skill import interface, skill_service, storage

            @asynccontextmanager
            async def session():
                yield

            async def exercise():
                assigned = AsyncMock(return_value=["research"])
                with (
                    patch.object(type(storage.settings), "GALARIS_SKILLS_ROOT", sys.argv[1]),
                    patch.object(skill_service, "get_assigned_codes", assigned),
                    patch.object(interface, "personal_packages", AsyncMock(return_value=[])),
                    patch.object(claude_skills, "get_db_session", session),
                    patch.object(rust_skills, "get_db_session", session),
                ):
                    claude = await claude_skills.ClaudeSkills.build(42)
                    rust = await rust_skills.native_skills(42)
                    assert rust_skills.skill_manifest(rust) == [
                        {"id": "research", "description": "Research workflow.", "guide": None},
                    ]
                    read = {"id": "research", "path": "references/guide.md"}
                    assert (await claude.call(claude_skills.READ_SKILL, read)).is_error
                    assert not (await claude.call(claude_skills.LOAD_SKILL, {"id": "research"})).is_error
                    output = await claude.call(claude_skills.READ_SKILL, read)
                    assert not output.is_error and output.content[0].text == "Use primary sources.\n"
                    guide, loaded = await rust_skills.invoke_skill(42, rust, rust_skills.LOAD_SKILL, {"id": "research"})
                    assert loaded and "Read references/guide.md when needed." in json.loads(guide)
                    content, success = await rust_skills.invoke_skill(42, rust, rust_skills.READ_SKILL, read)
                    assert success and json.loads(content) == "Use primary sources.\n"

                    assigned.return_value = []
                    assert (await claude.call(claude_skills.READ_SKILL, read)).is_error
                    _, success = await rust_skills.invoke_skill(42, rust, rust_skills.READ_SKILL, read)
                    assert not success

            asyncio.run(exercise())
        """), str(tmp_path)],
        capture_output=True, text=True, timeout=30, check=False,
    )
    assert result.returncode == 0, result.stderr


@pytest.mark.asyncio
@pytest.mark.parametrize("body", ["Instructions de recherche. \t\x1f", "É" * 12_001], ids=["inline", "indexed"])
async def test_packaged_skill_projection_preserves_legacy_receipts_and_live_access(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, body: str,
) -> None:
    assert runtime_binary(RuntimeFeature.SKILL_GUIDE) is not None
    _write_skill(tmp_path, "research")
    guide_file = tmp_path / "research/SKILL.md"
    guide_text = guide_file.read_text(encoding="utf-8") + "\n## Recherche ##\u2028\n\n" + body
    guide_file.write_text(guide_text, encoding="utf-8")
    expected = skill_guide_instructions("research", guide_text, rust_skills.READ_SKILL, skill_id="research")
    expected_receipt = json.dumps(expected, ensure_ascii=False)

    @asynccontextmanager
    async def session():
        yield

    def reject_python_projection(*args, **kwargs):
        raise AssertionError("Expected the packaged Rust skill projection")

    assigned = AsyncMock(return_value=["research"])
    monkeypatch.setattr(type(storage.settings), "GALARIS_SKILLS_ROOT", str(tmp_path))
    monkeypatch.setattr(rust_skills, "get_db_session", session)
    monkeypatch.setattr(rust_skills, "skill_guide_instructions", reject_python_projection)
    monkeypatch.setattr(skill_service, "get_assigned_codes", assigned)
    monkeypatch.setattr(skill_interface, "personal_packages", AsyncMock(return_value=[]))

    deferred = await rust_skills.native_skills(42)
    assert rust_skills.skill_manifest(deferred) == [{
        "id": "research", "description": "Research workflow.", "guide": None,
    }]
    assert await rust_skills.settle_skill(
        42, deferred, rust_skills.LOAD_SKILL, {"id": "research"},
        saved_content=expected_receipt, saved_success=True,
    ) == (expected_receipt, True)

    guide_file.write_text(guide_text.replace("## Recherche", "## Nouvelle recherche"), encoding="utf-8")
    with pytest.raises(HarnessCheckpointError, match="content or its authorization changed"):
        await rust_skills.settle_skill(
            42, deferred, rust_skills.LOAD_SKILL, {"id": "research"},
            saved_content=expected_receipt, saved_success=True,
        )

    guide_file.write_text(guide_text, encoding="utf-8")
    (tmp_path / "research/runtime.yaml").write_text("loading: eager\n", encoding="utf-8")
    eager = await rust_skills.native_skills(42)
    assert eager[0].guide == expected
    assigned.return_value = []
    with pytest.raises(HarnessCheckpointError, match="authorized package"):
        await rust_skills.authorize_active_skills(42, eager, ["research"])


@pytest.mark.asyncio
@pytest.mark.parametrize("policy, eager", [
    (None, False), ("loading: deferred\n", False), ("loading: eager\n", True),
    ("loading: unexpected\n", False), ("[eager]\n", False),
    ("loading: eager\npermissions: all\n", False), ("loading: [\n", False),
    ("#" * 4097, False),
])
async def test_runtime_loading_is_generic_opt_in_and_never_loads_unassigned_skills(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, policy: str | None, eager: bool,
) -> None:
    root = tmp_path / "skills"
    for code in ("research", "unassigned"):
        _write_skill(root, code)
        if policy is not None:
            (root / code / "runtime.yaml").write_text(policy, encoding="utf-8")
    monkeypatch.setattr(type(storage.settings), "GALARIS_SKILLS_ROOT", str(root))

    async def assigned_codes(_agent_id: int) -> list[str]:
        return ["research"]

    monkeypatch.setattr(skill_service, "get_assigned_codes", assigned_codes)
    conversation_skills = await build_eager_skill_capabilities(42)
    assert [skill.id for skill in conversation_skills] == (["research"] if eager else [])
    task_skills = await build_internal_skill_capabilities(42)
    assert len(task_skills) == 1
    assert task_skills[0].id == "research"
    assert task_skills[0].defer_loading is not eager
    observed: list[str] = []

    def respond(_messages: list[ModelMessage], info: AgentInfo) -> ModelResponse:
        observed.append(info.instructions or "")
        return ModelResponse(parts=[TextPart(content="Synthetic answer")])

    await PydanticAgent(FunctionModel(respond), capabilities=conversation_skills).run("Help")
    assert ("Read references/guide.md when needed." in observed[0]) is eager


@pytest.mark.asyncio
async def test_assigned_skills_become_deferred_capabilities(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    root = tmp_path / "skills"
    _write_skill(root, "research")
    monkeypatch.setattr(type(storage.settings), "GALARIS_SKILLS_ROOT", str(root))

    async def assigned_codes(agent_id: int) -> list[str]:
        assert agent_id == 42
        return ["research"]

    monkeypatch.setattr(skill_service, "get_assigned_codes", assigned_codes)

    capabilities = await build_internal_skill_capabilities(42)

    assert len(capabilities) == 1
    capability = cast(Any, capabilities[0])
    assert capability.id == "research"
    assert capability.description == "Research workflow."
    assert capability.defer_loading is True
    assert set(capability.get_toolset().tools) == {"skill_research_read_file"}
    read_tool = cast(Any, capability.get_toolset().tools["skill_research_read_file"])
    assert "Exact available resource paths: SKILL.md, references/guide.md" in (
        read_tool.description
    )
    assert "without translating or paraphrasing" in read_tool.description
    assert "references/guide.md" in read_skill_resource("research")
    assert read_skill_resource("research", "references/guide.md") == "Use primary sources.\n"
    missing = read_skill_resource("research", "../secret")
    assert "Unable to read resource" in missing
    assert "Available files: SKILL.md, references/guide.md" in missing
    assert "Do not retry the same missing path" in missing

    visible_tools: set[str] = set()

    def respond(
        _messages: list[ModelMessage],
        info: AgentInfo,
    ) -> ModelResponse:
        visible_tools.update(tool.name for tool in info.function_tools)
        return ModelResponse(parts=[TextPart(content="No capability needed.")])

    model = FunctionModel(respond)
    await PydanticAgent(model, capabilities=capabilities).run("Research this topic")
    assert "load_capability" in visible_tools
    assert "skill_research_read_file" not in visible_tools



def test_large_skill_capability_uses_progressive_section_loading(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    root = tmp_path / "skills"
    directory = root / "large-guide"
    directory.mkdir(parents=True)
    guide = (
        "---\nname: large-guide\ndescription: Large guide.\n---\n\n"
        "# Large guide\n\nIntro.\n\n"
        "## Audio transcription\n\nUse audio_transcribe.\n\n"
        "### Safety\n\nNever read the original multimedia file.\n\n"
        "## Console\n\n" + ("Verbose console documentation.\n" * 600)
    )
    (directory / "SKILL.md").write_text(guide, encoding="utf-8")
    monkeypatch.setattr(type(storage.settings), "GALARIS_SKILLS_ROOT", str(root))

    compact = skill_guide_instructions("large-guide", guide, "skill_large_guide_read_file")

    assert len(guide) > _MAX_INLINE_SKILL_INSTRUCTIONS_CHARS
    assert len(compact) < 2_000
    assert "Audio transcription" in compact
    assert "intentionally kept out" in compact
    assert 'path="SKILL.md"' in compact
    assert "never guess" in compact
    assert "never translate or paraphrase" in compact
    audio = read_skill_resource("large-guide", "SKILL.md", "## Audio transcription")
    assert "Use audio_transcribe" in audio
    assert "Never read the original multimedia file" in audio
    assert "Verbose console documentation" not in audio
    assert read_skill_resource("large-guide", section="Audio transcription") == audio
    assert "Section 'Unknown' not found" in read_skill_resource("large-guide", section="Unknown")
    assert _section_schema_values("large-guide") == (
        "Large guide",
        "Audio transcription",
        "Safety",
        "Console",
    )


@pytest.mark.asyncio
async def test_skill_reader_can_recover_after_two_invalid_resource_guesses(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    root = tmp_path / "skills"
    directory = root / "research"
    directory.mkdir(parents=True)
    (directory / "SKILL.md").write_text(
        "---\nname: research\ndescription: Research workflow.\n---\n\n"
        "## Persistent console: shell, Python, and Git\n\nUse the console.\n",
        encoding="utf-8",
    )
    monkeypatch.setattr(type(storage.settings), "GALARIS_SKILLS_ROOT", str(root))
    capability = _build_capability("research")
    assert capability is not None

    responses = [
        ToolCallPart(
            "skill_research_read_file",
            {"path": "console.md"},
            "call-missing-path",
        ),
        ToolCallPart(
            "skill_research_read_file",
            {"path": "SKILL.md", "section": "## Console SSH persistante"},
            "call-missing-section",
        ),
        ToolCallPart(
            "skill_research_read_file",
            {
                "section": "Persistent console: shell, Python, and Git",
            },
            "call-exact-section",
        ),
    ]
    request_count = 0

    def respond(
        _messages: list[ModelMessage],
        _info: AgentInfo,
    ) -> ModelResponse:
        nonlocal request_count
        request_count += 1
        if responses:
            return ModelResponse(parts=[responses.pop(0)])
        return ModelResponse(parts=[TextPart(content="done")])

    result = await PydanticAgent(
        FunctionModel(respond),
        capabilities=[capability],
        retries={"tools": 3, "output": 2},
    ).run("Use the console instructions")

    assert result.output == "done"
    assert request_count == 4


def test_galaris_capability_teaches_document_attachment_workflow() -> None:
    guide = " ".join(
        read_skill_resource("galaris", "SKILL.md", "Long-term memory").split()
    )

    assert '`file_list("document://<uuid>/attachments/")`' in guide
    assert 'path="document://<uuid>/attachments/"' in guide
    assert '`file_copy(source, "document://<uuid>/attachments/")`' in guide
    assert "Viewing the parent document grants attachment reads" in guide
    assert "create, copy, and delete require edit access" in guide
    assert "Attachment changes never create document-content revisions" in guide
    assert (
        "Every actual document-content change creates an immutable restorable content revision"
        in guide
    )


@pytest.mark.asyncio
async def test_runtime_registers_skill_capabilities_with_pydantic_ai(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    captured: dict[str, Any] = {}
    capability = object()

    async def fake_build_model(*args: Any, **kwargs: Any) -> object:
        return object()

    class FakePydanticAgent:
        def __init__(self, *args: Any, **kwargs: Any) -> None:
            captured.update(kwargs)

    monkeypatch.setattr(runtime, "build_model_for_llm", fake_build_model)
    monkeypatch.setattr(runtime, "PydanticAgent", FakePydanticAgent)

    agent = runtime.Agent(
        llm=cast(Any, SimpleNamespace()),
        capabilities=[capability],
    )
    await agent.init()

    capabilities = cast(list[Any], captured["capabilities"])
    # The supplied skill must survive registration of additional runtime capabilities.
    assert capability in capabilities


@pytest.fixture(autouse=True)
def no_personal_packages_in_generic_capability_unit_tests(monkeypatch):
    from unittest.mock import AsyncMock
    from app.skill import interface
    monkeypatch.setattr(interface, 'personal_packages', AsyncMock(return_value=[]))
