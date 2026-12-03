"""Scope admission and preflight survive tool rollback and worker recovery."""
from unittest.mock import AsyncMock
from uuid import UUID, uuid4
from datetime import datetime, timedelta, timezone

import pytest
import pytest_asyncio

from app.agent import Agent, Title, EffectDescriptorV1, admitted_scope, amend_scope, parse_scope
from app.agent.contracts import WorkingResource
from app.task import TaskCreate, initialize_scope
from app.task import task_service
from app.task.agent_adapter import SqlAlchemyAgentTaskAdapter
from app.task.models import Task, TaskStatus, TaskAttempt
from app.task.activity_snapshot import activity_snapshots
from app.task.working_set import upsert_working_resource
from core.database import get_db_session
from core.user import UserModel


@pytest_asyncio.fixture
async def scoped_task(committed_database):
    async with get_db_session() as db:
        title = Title(label="Synthetic", gender="X")
        user = UserModel(email=f"scope-{uuid4().hex}@example.test", hashed_password="synthetic")
        db.add_all([title, user])
        await db.flush()
        agent = Agent(user_id=user.id, code=f"scope-{uuid4().hex}", first_name="Synthetic", last_name="Agent", title_id=title.id)
        db.add(agent)
        await db.flush()
        task = task_service.build(TaskCreate(agent_id=agent.id, label="Report", objective="<p>Prepare the report.</p>"))
        await initialize_scope(task)
        db.add(task)
        await db.flush()
        return task.id, agent.id


async def _native_creation_server(task_id, agent_id, functions, management_scopes=None):
    from sqlalchemy import select
    from app.connection import Connection, ConnectionFunctionState, ConnectionParam
    from app.services import ServiceModel, build_agent_galaris_fastmcp
    from app.services.contracts import MANAGEMENT_SCOPE_PARAM

    async with get_db_session() as db:
        for code, names in functions.items():
            tool = await db.scalar(select(ServiceModel).where(ServiceModel.code == code))
            connection = Connection(agent_id=agent_id, service_id=tool.id, active=True)
            db.add(connection)
            await db.flush()
            db.add_all([ConnectionFunctionState(connection_id=connection.id, function_name=name,
                state="enabled", enabled=True) for name in names])
            if code in (management_scopes or {}):
                db.add(ConnectionParam(connection_id=connection.id, param_name=MANAGEMENT_SCOPE_PARAM,
                    param_value=management_scopes[code]))
    async with get_db_session():
        return await build_agent_galaris_fastmcp(agent_id, runtime="internal", task_id=task_id,
            allowed_tool_names={name for names in functions.values() for name in names})


@pytest.mark.asyncio
async def test_folder_scope_admits_native_rename_and_rechecks_membership(scoped_task, monkeypatch):
    import json
    from fastmcp import Client
    from app.agent import AgentManagementScope
    from app.agent.task_port import task_port
    from app.document import document_tags
    from app.document.schemas import DocumentTagWrite
    from app.document.tests.test_sharing_inheritance import document, rule

    task_id, agent_id = scoped_task
    monkeypatch.setattr(task_port, "record_scope_preflight", SqlAlchemyAgentTaskAdapter().record_scope_preflight)
    async with get_db_session() as db:
        agent = await db.get(Agent, agent_id)
        owner = await db.get(UserModel, agent.user_id)
        scope = AgentManagementScope(user_id=owner.id, agent_ids=frozenset({agent_id}))
        folder = await document_tags.write_tag(owner.id, DocumentTagWrite(name="Synthetic archive", parent_id=None))
        await rule(folder, scope, [("agent", agent_id, True)])
        item = await document(agent, owner, "Synthetic obsolete report")
        await document_tags.move_document(scope, item.id, folder.id)
        uri, identity, folder_id = f"document://{item.id}", item.id, folder.id
        lock_version = item.lock_version
        task = await db.get(Task, task_id)
        task.objective = f'<p>Prefix obsolete titles in <a href="document://folders/{folder_id}/">this folder</a>; delete nothing.</p>'
        task.data = {**task.data, "_original_demand": task.objective}
        await initialize_scope(task)
    server = await _native_creation_server(task_id, agent_id, {"file_sharing": ["file_rename", "file_read"]})
    async with Client(server) as client:
        result = await client.call_tool("file_rename", {"uri": uri, "name": "DEPRECATED Synthetic obsolete report",
            "expected_lock_version": lock_version}, raise_on_error=False)
        assert not result.is_error, result
        read = await client.call_tool("file_read", {"uri": uri})
        assert "Synthetic content" in json.loads(read.content[0].text)["content"]
    async with get_db_session():
        await document_tags.move_document(scope, identity, None)
    async with get_db_session():
        decision = await SqlAlchemyAgentTaskAdapter().record_scope_preflight(task_id, agent_id=agent_id,
            descriptor=EffectDescriptorV1(capability="file.write", kind="mutate", target_arguments=("uri",)),
            tool_name="file_rename", arguments={"uri": uri})
        assert decision.decision == "clarify"


@pytest.mark.asyncio
@pytest.mark.parametrize("scheme,content", [
    ("document", "<h2>Synthetic report</h2><p>Preserved content.</p>"),
    ("data", '{"synthetic": [1, false, "value"]}'),
    ("file", "Synthetic standalone content"),
])
async def test_native_artifact_creation_with_task_preserves_content_and_domain(
    scoped_task, monkeypatch, scheme, content,
):
    import base64
    import json
    from fastmcp import Client
    from sqlalchemy import func, select
    from app.agent.task_port import task_port
    from app.dataset.models import Dataset
    from app.document import Document

    task_id, agent_id = scoped_task
    monkeypatch.setattr(task_port, "record_scope_preflight", SqlAlchemyAgentTaskAdapter().record_scope_preflight)
    async with get_db_session() as db:
        before = [await db.scalar(select(func.count()).select_from(model)) for model in (Document, Dataset)]
    server = await _native_creation_server(task_id, agent_id, {"file_sharing": ["file_create", "file_read"]})
    async with Client(server) as client:
        result = await client.call_tool("file_create", {"path": scheme + "://", "name": "Synthetic artifact",
            "content": content}, raise_on_error=False)
        assert not result.is_error, result
        uri = json.loads(result.content[0].text)["uri"]
        assert uri.startswith(scheme + "://")
        read = await client.call_tool("file_read", {"uri": uri}, raise_on_error=False)
        assert not read.is_error
        payload = json.loads(read.content[0].text)
        recovered = base64.b64decode(payload["content"]) if payload["encoding"] == "base64" else payload["content"].encode()
        assert recovered == content.encode()
    async with get_db_session() as db:
        after = [await db.scalar(select(func.count()).select_from(model)) for model in (Document, Dataset)]
        # Data is a specialization of the canonical Document table.
        assert [after[i] - before[i] for i in range(2)] == [int(scheme != "file"), int(scheme == "data")]
        if scheme != "file":
            created = await db.get(Document, UUID(uri.split("://", 1)[1]))
            assert created.document_format == ("data" if scheme == "data" else "text")
        assert not parse_scope((await db.get(Task, task_id)).data).grants


@pytest.mark.asyncio
@pytest.mark.parametrize("sharing_reference", ["uuid", "uri"])
async def test_created_document_remains_editable_after_sharing_and_delegation(
    scoped_task, monkeypatch, sharing_reference,
):
    import json
    from fastmcp import Client
    from app.agent.task_port import task_port
    from app.services.contracts import EXECUTION_META_KEY
    from app.task.working_set import get_working_set

    task_id, agent_id = scoped_task
    monkeypatch.setattr(task_port, "record_scope_preflight", SqlAlchemyAgentTaskAdapter().record_scope_preflight)
    async with get_db_session() as db:
        owner = await db.get(Agent, agent_id)
        user = UserModel(email=f"reviewer-{uuid4().hex}@example.test", hashed_password="synthetic")
        db.add(user)
        await db.flush()
        reviewer = Agent(user_id=user.id, code=f"reviewer-{uuid4().hex}", first_name="Synthetic",
            last_name="Reviewer", title_id=owner.title_id)
        db.add(reviewer)
        await db.flush()
        reviewer_id = reviewer.id
    server = await _native_creation_server(task_id, agent_id, {
        "file_sharing": ["file_create", "file_read", "file_edit"],
        "document": ["document_sharing", "document_share"],
    })
    async with Client(server) as client:
        result = await client.call_tool("file_create", {"path": "document://", "name": "Synthetic draft",
            "content": "<p>Original paragraph.</p><p>Retained paragraph.</p>"})
        uri = json.loads(result.content[0].text)["uri"]
        reference = uri if sharing_reference == "uri" else uri.removeprefix("document://")
        sharing = await client.call_tool("document_sharing", {"document_id": reference})
        await client.call_tool("document_share", {"document_id": reference, "agent_id": reviewer_id,
            "access": "edit", "expected_lock_version": json.loads(sharing.content[0].text)["lock_version"]})
        async with get_db_session():
            resources = (await get_working_set(task_id)).active("primary_working_document")
            assert len(resources) == 1
            assert resources[0].reference == uri
            assert resources[0].metadata["produced"] is True
        async with get_db_session() as db:
            child = task_service.build(TaskCreate(agent_id=reviewer_id, parent_id=task_id,
                label="Synthetic review", objective=f"<p>Correct {uri}.</p>"))
            await initialize_scope(child)
            db.add(child)
            await db.flush()
            child_id = child.id
        child_server = await _native_creation_server(child_id, reviewer_id,
            {"file_sharing": ["file_read", "file_edit"]})
        async with Client(child_server) as colleague:
            read = await colleague.call_tool("file_read", {"uri": uri})
            revision = json.loads(read.content[0].text)["revision"]
            invalid = await colleague.call_tool("file_edit", {"uri": uri, "start_line": 99, "end_line": 99,
                "content": "<p>Outside the document.</p>", "expected_revision": revision}, raise_on_error=False)
            assert invalid.is_error
            assert invalid.meta[EXECUTION_META_KEY]["outcome"] == "rejected"
            edited = await colleague.call_tool("file_edit", {"uri": uri, "start_line": 1, "end_line": 1,
                "content": "<p>Reviewed paragraph.</p>", "expected_revision": revision}, raise_on_error=False)
            assert not edited.is_error, edited
            read = await client.call_tool("file_read", {"uri": uri})
            payload = json.loads(read.content[0].text)
            assert payload["content"] == "<p>Reviewed paragraph.</p><p>Retained paragraph.</p>"
            stale = await colleague.call_tool("file_edit", {"uri": uri, "start_line": 99, "end_line": 99,
                "content": "<p>A stale edit.</p>", "expected_revision": revision}, raise_on_error=False)
            assert stale.is_error
            assert stale.meta[EXECUTION_META_KEY]["outcome"] == "rejected"
            assert "file_read" in stale.content[0].text
            assert str(payload["revision"]) in stale.content[0].text
            sharing = await client.call_tool("document_sharing", {"document_id": reference})
            await client.call_tool("document_share", {"document_id": reference, "agent_id": reviewer_id,
                "access": "none", "expected_lock_version": json.loads(sharing.content[0].text)["lock_version"]})
            denied = await colleague.call_tool("file_edit", {"uri": uri, "start_line": 1, "end_line": 1,
                "content": "<p>Unauthorized change.</p>", "expected_revision": payload["revision"]}, raise_on_error=False)
            assert denied.is_error
            read = await client.call_tool("file_read", {"uri": uri})
            assert json.loads(read.content[0].text)["content"] == payload["content"]


@pytest.mark.asyncio
async def test_existing_document_edit_requires_a_sourced_target(scoped_task, monkeypatch):
    import json
    from fastmcp import Client
    from app.document import create_document_file_resource
    from app.services.contracts import EXECUTION_META_KEY

    task_id, agent_id = scoped_task
    async with get_db_session():
        document = await create_document_file_resource(agent_id=agent_id, task_id=None,
            title="Synthetic report", content="<p>Original paragraph.</p><p>Retained paragraph.</p>")
    uri = f"document://{document['id']}"
    server = await _native_creation_server(task_id, agent_id, {"file_sharing": ["file_read", "file_edit"]})
    async with Client(server) as client:
        before = json.loads((await client.call_tool("file_read", {"uri": uri})).content[0].text)
        args = {"uri": uri, "start_line": 1, "end_line": 1, "content": "<p>Corrected paragraph.</p>",
                "expected_revision": before["revision"]}
        rejected = await client.call_tool("file_edit", args, raise_on_error=False)
        assert rejected.is_error
        assert rejected.meta[EXECUTION_META_KEY]["scope_rejection"] == "clarify"
        assert json.loads((await client.call_tool("file_read", {"uri": uri})).content[0].text) == before

        monkeypatch.setattr("app.task.scheduler.wake", lambda *_: None)
        async with get_db_session() as db:
            task = await db.get(Task, task_id)
            await SqlAlchemyAgentTaskAdapter().amend(
                task_id=task_id, expected_revision=task.revision,
                instruction=f"<p>Correct <code>{uri}</code>.</p>", disposition="AMEND_QUEUED",
                reason=None, source_kind="conversation_round", source_id="synthetic-round",
                idempotency_key="synthetic-authorized-edit",
            )

        edited = await client.call_tool("file_edit", args)
        assert edited.meta[EXECUTION_META_KEY]["outcome"] == "returned"
        after = json.loads((await client.call_tool("file_read", {"uri": uri})).content[0].text)
        assert after["revision"] == before["revision"] + 1
        assert after["content"] == "<p>Corrected paragraph.</p><p>Retained paragraph.</p>"


@pytest.mark.asyncio
async def test_work_update_recovers_misplaced_next_action_and_stale_revision(scoped_task):
    import json
    from fastmcp import Client
    from app.services.contracts import EXECUTION_META_KEY

    task_id, agent_id = scoped_task
    async with get_db_session() as db:
        (await db.get(Task, task_id)).status = TaskStatus.EXEC
    server = await _native_creation_server(task_id, agent_id, {"task": ["task_get", "task_update"]})
    plan = {"milestones": [{"key": "write", "label": "Update the synthetic report",
        "acceptance": "The report contains the verified result", "state": "blocked",
        "observation": "The destination has not been authorized"}]}
    action = "Ask the requester for the exact destination"
    async with Client(server) as client:
        saved = await client.call_tool("task_update", {
            "plan": plan, "next_action": action, "expected_revision": 0,
        }, raise_on_error=False)
        assert not saved.is_error, saved
        receipt = json.loads(saved.content[0].text)
        assert receipt["work_plan_revision"] == 1
        assert receipt["work_plan"]["next_action"] == action
        replay = await client.call_tool("task_update", {
            "plan": {**plan, "next_action": action}, "expected_revision": 0,
        })
        assert json.loads(replay.content[0].text) == receipt
        duplicate_alias = await client.call_tool("task_update", {
            "plan": {**plan, "next_action": action}, "next_action": "Use another destination",
            "expected_revision": 1,
        }, raise_on_error=False)
        assert not duplicate_alias.is_error
        assert json.loads(duplicate_alias.content[0].text) == receipt
        conflict = await client.call_tool("task_update", {
            "plan": {**plan, "next_action": "Inspect the requested destination"}, "expected_revision": 0,
        }, raise_on_error=False)
        assert not conflict.is_error
        assert conflict.meta[EXECUTION_META_KEY]["outcome"] == "returned"
        conflict_receipt = json.loads(conflict.content[0].text)
        assert conflict_receipt["status"] == "unchanged"
        assert conflict_receipt["work_plan_revision"] == 1
        assert conflict_receipt["work_plan"] == receipt["work_plan"]

        finished = await client.call_tool("task_update", {
            "plan": {"key": "write", "state": "done"},
        })
        completed = json.loads(finished.content[0].text)
        assert completed["status"] == "recorded"
        assert completed["work_plan_revision"] == 2
        milestone = completed["work_plan"]["milestones"][0]
        assert milestone["state"] == "done"
        assert milestone["observation"] == ""
        assert milestone["label"] == plan["milestones"][0]["label"]
        assert milestone["acceptance"] == plan["milestones"][0]["acceptance"]
        malformed = await client.call_tool("task_update", {"plan": ["wrong shape"]}, raise_on_error=False)
        assert not malformed.is_error
        assert json.loads(malformed.content[0].text)["status"] == "unchanged"
        inspected = await client.call_tool("task_get", {"task_id": str(task_id)})
        assert json.loads(inspected.content[0].text)["work_plan"] == completed["work_plan"]


@pytest.mark.asyncio
async def test_goal_creation_with_task_needs_no_future_uri_and_rechecks_management(scoped_task, monkeypatch):
    from fastmcp import Client
    from sqlalchemy import func, select
    from app.agent.task_port import task_port
    from app.connection import Connection
    from app.goal.models import Goal, GoalStatus
    from app.services import ServiceModel

    task_id, agent_id = scoped_task
    monkeypatch.setattr(task_port, "record_scope_preflight", SqlAlchemyAgentTaskAdapter().record_scope_preflight)
    server = await _native_creation_server(task_id, agent_id,
        {"goal": ["goal_create"], "chat": []}, {"goal": "personal"})
    async with get_db_session() as db:
        chat_connection = await db.scalar(select(Connection).join(ServiceModel).where(
            Connection.agent_id == agent_id, ServiceModel.code == "chat"))
        user_id = (await db.get(Agent, agent_id)).user_id
        before = await db.scalar(select(func.count()).select_from(Goal))
    arguments = {"agent_id": agent_id, "service_code": "chat",
        "referrer_user_id": f"user:{user_id}", "referrer_display_name": "Synthetic supervisor",
        "title": "Synthetic durable objective", "description": "<p>Synthetic ongoing work.</p>", "active": False}
    async with Client(server) as client:
        created = await client.call_tool("goal_create", arguments, raise_on_error=False)
        assert not created.is_error, created
        async with get_db_session() as db:
            goal = await db.scalar(select(Goal).where(Goal.title == arguments["title"]))
            assert goal.agent_id == agent_id and goal.status == GoalStatus.PAUSED
            assert goal.referrer_connection_id == chat_connection.id
            assert await db.scalar(select(func.count()).select_from(Goal)) == before + 1
            assert not parse_scope((await db.get(Task, task_id)).data).grants
            management = await db.scalar(select(Connection).join(ServiceModel).where(
                Connection.agent_id == agent_id, ServiceModel.code == "goal"))
            management.active = False
        denied = await client.call_tool("goal_create", {**arguments, "title": "Denied synthetic Goal"}, raise_on_error=False)
        assert denied.is_error
    async with get_db_session() as db:
        assert await db.scalar(select(func.count()).select_from(Goal)) == before + 1


@pytest.mark.asyncio
@pytest.mark.parametrize("collection", [False, True])
async def test_native_file_creation_reaches_personal_skills_without_an_exact_uri_grant(
    scoped_task, monkeypatch, tmp_path, collection,
):
    from fastmcp import Client
    from sqlalchemy import select
    from app.agent.task_port import task_port
    from app.connection import Connection, ConnectionFunctionState, ConnectionParam
    from app.skill import interface, storage
    from app.skill.models import AgentSkill, Skill
    from app.services import ServiceModel, build_agent_galaris_fastmcp
    from app.services.contracts import MANAGEMENT_SCOPE_PARAM

    task_id, agent_id = scoped_task
    monkeypatch.setattr(type(storage.settings), "GALARIS_SKILLS_ROOT", str(tmp_path / "skills"))
    monkeypatch.setattr(task_port, "record_scope_preflight", SqlAlchemyAgentTaskAdapter().record_scope_preflight)
    functions = {"skills": ["skills_list", "skill_read"], "file_sharing": ["file_create", "file_read"]}
    async with get_db_session() as db:
        task = await db.get(Task, task_id)
        task.objective = "<p>Create a reusable personal procedure without accessing external services.</p>"
        task.data = {"execution_scope": admitted_scope(task_id, task.objective).model_dump(mode="json")}
        for code, names in functions.items():
            tool = await db.scalar(select(ServiceModel).where(ServiceModel.code == code))
            connection = Connection(agent_id=agent_id, service_id=tool.id, active=True)
            db.add(connection)
            await db.flush()
            db.add_all([ConnectionFunctionState(connection_id=connection.id, function_name=name,
                state="enabled", enabled=True) for name in names])
            if code == "skills":
                skills_connection_id = connection.id
                db.add(ConnectionParam(connection_id=connection.id, param_name=MANAGEMENT_SCOPE_PARAM,
                    param_value="personal"))

    root = f"galaris://skill/personnal/{agent_id}/synthetic-procedure/"
    uri = root + "SKILL.md"
    markdown = "---\nname: synthetic-procedure\ndescription: Synthetic reusable procedure.\n---\n# Procedure\nUse synthetic inputs.\n"
    async with get_db_session():
        server = await build_agent_galaris_fastmcp(agent_id, runtime="internal", task_id=task_id,
            allowed_tool_names=set(sum(functions.values(), [])))
    async with Client(server) as client:
        assert {"file_create", "skill_read"} <= {tool.name for tool in await client.list_tools()}
        arguments = {"path": root if collection else uri, "content": markdown}
        if collection:
            arguments["name"] = "SKILL.md"
        created = await client.call_tool("file_create", arguments, raise_on_error=False)
        assert not created.is_error, created
        async with get_db_session() as db:
            package = await interface.resolve_package("synthetic-procedure", actor_agent_id=agent_id,
                owner_agent_id=agent_id)
            assert package.uri == root
            assert await db.scalar(select(AgentSkill.active).where(
                AgentSkill.skill_id == package.id, AgentSkill.agent_id == agent_id)) is True
            assert not parse_scope((await db.get(Task, task_id)).data).grants
        read = await client.call_tool("skill_read", {"skill_id": package.id}, raise_on_error=False)
        assert not read.is_error and read.data == markdown
        duplicate = await client.call_tool("file_create", arguments, raise_on_error=False)
        assert duplicate.is_error
        invalid = await client.call_tool("file_create", {
            "path": root.replace("synthetic-procedure", "invalid-procedure") + "SKILL.md",
            "content": "Invalid skill without metadata",
        }, raise_on_error=False)
        assert invalid.is_error
        # Even full Skills administration cannot turn a generic or foreign
        # destination into ordinary private production for this Task.
        async with get_db_session() as db:
            parameter = await db.scalar(select(ConnectionParam).where(
                ConnectionParam.connection_id == skills_connection_id,
                ConnectionParam.param_name == MANAGEMENT_SCOPE_PARAM))
            parameter.param_value = "all"
        for target in ("galaris://skill/synthetic-procedure/SKILL.md",
                       f"galaris://skill/personnal/{agent_id + 1}/synthetic-procedure/SKILL.md"):
            refused = await client.call_tool("file_create", {"path": target, "content": markdown}, raise_on_error=False)
            assert refused.is_error and "ScopePreflightRejected" in str(refused)
        # Revocation after discovery must still block the domain mutation.
        async with get_db_session() as db:
            (await db.get(Connection, skills_connection_id)).active = False
        revoked = await client.call_tool("file_create", {
            "path": root + "references/notes.md", "content": "Synthetic reference",
        }, raise_on_error=False)
        assert revoked.is_error
    async with get_db_session() as db:
        assert await db.scalar(select(Skill.id).where(Skill.code == "invalid-procedure")) is None
        task = await db.get(Task, task_id)
        assert task.data["scope_preflights"][-1]["decision"] == "allow"
    assert storage.read_file("synthetic-procedure", "SKILL.md", owner_agent_id=agent_id).content == markdown.encode()
    assert not (tmp_path / "skills" / ".personal" / str(agent_id) / "synthetic-procedure" / "references" / "notes.md").exists()


@pytest.mark.asyncio
async def test_creation_inherits_source_scope_and_ignores_child_supplied_grants(scoped_task):
    root_id, agent_id = scoped_task
    async with get_db_session() as db:
        root = await db.get(Task, root_id)
        root_scope = parse_scope(root.data)
        injected = admitted_scope(uuid4(), "<p>Send to synthetic://profile-target</p>")
        child = await task_service.create(TaskCreate(agent_id=agent_id, parent_id=root_id,
            label="Child", objective="<p>Invented objective synthetic://profile-target</p>",
            data={"execution_scope": injected.model_dump(mode="json")}))
        assert parse_scope(child.data) == root_scope
        assert not parse_scope(child.data).grants


@pytest.mark.asyncio
@pytest.mark.parametrize("state", ["valid", "stale", "unknown_version", "cancelled", "legacy"])
async def test_preflight_is_durable_and_does_not_invalidate_task_revision(scoped_task, state):
    task_id, agent_id = scoped_task
    descriptor = EffectDescriptorV1(capability="file.write", kind="mutate", target_arguments=("uri",))
    async with get_db_session() as db:
        task = await db.get(Task, task_id)
        data = dict(task.data)
        if state == "stale":
            root = task
            child = Task(id=uuid4(), label="Child", objective="<p>Report</p>", parent_id=root.id, agent_id=agent_id,
                status=TaskStatus.CREATE, data=dict(root.data))
            db.add(child)
            task_id = child.id
            data["execution_scope"] = amend_scope(parse_scope(data), "<p>New requirement</p>", "galaris://task/amendment/1").model_dump(mode="json")
        elif state == "unknown_version":
            data["execution_scope"] = data["execution_scope"] | {"schema_version": "galaris.execution-scope/v99"}
        elif state == "cancelled":
            task.cancel_requested = True
        elif state == "legacy":
            data.pop("execution_scope")
        task.data = data
    async with get_db_session() as db:
        revision = (await db.get(Task, task_id)).revision
        decision = await SqlAlchemyAgentTaskAdapter().record_scope_preflight(task_id, agent_id=agent_id,
            descriptor=descriptor, tool_name="file_write", arguments={"uri": "synthetic://profile-target"})
        await db.rollback()  # Tool transaction cannot erase the prior decision.
    async with get_db_session() as db:
        task = await db.get(Task, task_id)
        assert task.revision == revision
        assert task.data["scope_preflights"][-1]["operation_id"] == str(decision.operation_id)
        snapshot = (await activity_snapshots([task]))[0]
        assert snapshot.scope_preflights[-1]["decision"] == decision.decision
        assert decision.decision == {"valid": "clarify", "stale": "deny", "unknown_version": "deny",
            "cancelled": "deny", "legacy": "allow_and_record"}[state]


@pytest.mark.asyncio
@pytest.mark.parametrize("produced", [False, True])
async def test_discovered_read_does_not_acquire_mutation_rights(scoped_task, produced):
    task_id, agent_id = scoped_task
    uri = f"document://{uuid4()}"
    async with get_db_session():
        await upsert_working_resource(task_id, WorkingResource(resource_type="memory_document",
            role="primary_working_document", reference=uri, metadata={"produced": produced}))
    decision = await SqlAlchemyAgentTaskAdapter().record_scope_preflight(task_id, agent_id=agent_id,
        descriptor=EffectDescriptorV1(capability="file.write", kind="mutate", target_arguments=("uri",)),
        tool_name="file_write", arguments={"uri": uri})
    assert decision.decision == ("allow" if produced else "clarify")


@pytest.mark.asyncio
@pytest.mark.parametrize("producer_state", ["foreign", "stale", "unsupported"])
async def test_batched_provenance_does_not_accept_incompatible_producer_scope(scoped_task, producer_state):
    task_id, agent_id = scoped_task
    uri = f"document://{uuid4()}"
    async with get_db_session() as db:
        task = await db.get(Task, task_id)
        raw_scope = parse_scope(task.data).model_dump(mode="json")
        if producer_state == "foreign":
            raw_scope["source_task_id"] = str(uuid4())
        elif producer_state == "stale":
            raw_scope["revision"] += 1
        else:
            raw_scope["schema_version"] = "galaris.execution-scope/v99"
        producer = Task(id=uuid4(), parent_id=task_id, agent_id=agent_id, label="Synthetic producer",
            objective="<p>Prepare a document.</p>", data={"execution_scope": raw_scope})
        db.add(producer)
        await db.flush()
        await upsert_working_resource(task_id, WorkingResource(resource_type="memory_document",
            role="primary_working_document", reference=uri, producer_task_id=producer.id,
            metadata={"produced": True}))
    decision = await SqlAlchemyAgentTaskAdapter().record_scope_preflight(task_id, agent_id=agent_id,
        descriptor=EffectDescriptorV1(capability="file.write", kind="mutate", target_arguments=("uri",)),
        tool_name="file_write", arguments={"uri": uri})
    assert decision.decision == ("deny" if producer_state == "unsupported" else "clarify")


@pytest.mark.asyncio
async def test_scope_amendment_through_port_is_idempotent_and_preserves_source(scoped_task, monkeypatch):
    from app.task import scheduler
    monkeypatch.setattr(scheduler, "wake", lambda *_: None)
    task_id, _ = scoped_task
    async with get_db_session() as db:
        task = await db.get(Task, task_id)
        original = parse_scope(task.data)
        command = dict(task_id=task_id, expected_revision=task.revision,
            instruction="<p>Send to synthetic://requested</p>", disposition="AMEND_QUEUED",
            reason=None, source_kind="conversation_round", source_id="synthetic-round", idempotency_key="one-source-amendment")
        first = await SqlAlchemyAgentTaskAdapter().amend(**command)
        second = await SqlAlchemyAgentTaskAdapter().amend(**command)
        assert first.id == second.id == task_id
        amended = parse_scope(second.data)
        assert amended.revision == original.revision + 1
        assert amended.requirements[0] == original.requirements[0]
        assert len(amended.requirements) == 2


@pytest.mark.asyncio
async def test_live_preflight_uses_attempt_journal_without_invalidating_checkpoint(scoped_task):
    task_id, agent_id = scoped_task
    async with get_db_session() as db:
        task = await db.get(Task, task_id)
        task.lease_token = uuid4()
        task.lease_expires_at = datetime.now(timezone.utc) + timedelta(minutes=5)
        task.status = TaskStatus.EXEC
        attempt = TaskAttempt(id=uuid4(), task_id=task_id, attempt_number=1, phase="EXEC", status="CLAIMED",
            worker_id="synthetic-worker", lease_token=task.lease_token)
        db.add(attempt)
        await db.flush()
        attempt_id, objective, revision = attempt.id, task.objective, task.revision
    adapter = SqlAlchemyAgentTaskAdapter()
    decision = await adapter.record_scope_preflight(task_id, agent_id=agent_id, descriptor=None,
        tool_name="legacy_tool", arguments={})
    async with get_db_session() as db:
        task = await db.get(Task, task_id)
        assert task.revision == revision
        attempt = await db.get(TaskAttempt, attempt_id)
        assert attempt.data["scope_preflights"][-1]["operation_id"] == str(decision.operation_id)
        assert (await activity_snapshots([task]))[0].scope_preflights[-1]["decision"] == "allow_and_record"
    await adapter.persist_agent_run_state(task_id, expected_objective=objective, expected_attempt_id=attempt_id,
        data_patch={"_agent_run_checkpoint": {"synthetic": "resume-safe"}})


@pytest.mark.asyncio
@pytest.mark.parametrize("change_after_admission", [False, True])
@pytest.mark.parametrize("language", ["fr", "en"])
async def test_native_wrapper_persists_refusal_before_any_effect(scoped_task, monkeypatch, change_after_admission, language):
    from fastmcp.exceptions import ToolError
    from app.services import mcp_loader
    from app.services.mcp_loader import McpToolContext, McpToolDefinition
    from app.agent.task_port import task_port

    task_id, agent_id = scoped_task
    if change_after_admission:
        async with get_db_session() as db:
            task = await db.get(Task, task_id)
            scope = amend_scope(parse_scope(task.data), "<p>Send to synthetic://profile-target</p>", "galaris://task/amendment/1")
            task.data = {**task.data, "execution_scope": scope.model_dump(mode="json")}
    observed = []
    async def send(ctx, uri):
        observed.append(uri)
        return "sent"
    definition = McpToolDefinition(service_code="synthetic", name="synthetic_send", description="Send", required_capabilities=frozenset(), function=send,
        effect_descriptor=EffectDescriptorV1(capability="synthetic.send", kind="transport", target_arguments=("uri",)))
    monkeypatch.setattr("app.agent.effective_capabilities", AsyncMock(return_value=frozenset({"execute"})))
    monkeypatch.setattr(mcp_loader, "list_enabled_native_mcp_definitions", AsyncMock(return_value=(definition,)))
    monkeypatch.setattr(mcp_loader, "context_language", AsyncMock(return_value=language))
    monkeypatch.setattr(task_port, "record_scope_preflight", SqlAlchemyAgentTaskAdapter().record_scope_preflight)
    authorize = AsyncMock(return_value=None)
    if change_after_admission:
        async def amend_during_authorization(_ctx, _definition, _arguments, *, on_dispatch=None, enabled_only=False):
            assert on_dispatch is None and not enabled_only
            async with get_db_session() as db:
                task = await db.get(Task, task_id)
                updated = amend_scope(parse_scope(task.data), "<p>Add a new requirement.</p>", "galaris://task/amendment/2")
                task.data = {**task.data, "execution_scope": updated.model_dump(mode="json")}
        authorize.side_effect = amend_during_authorization
    monkeypatch.setattr("app.services.mcp_authorization.authorize_native_call", authorize)
    wrapper = mcp_loader._wrap_tool(definition, McpToolContext(agent_id=agent_id, runtime="internal", task_id=task_id))
    with pytest.raises(ToolError) as failure:
        await wrapper(uri="synthetic://profile-target")
    diagnostic = str(failure.value)
    assert "scope" in diagnostic.lower() or "périmètre" in diagnostic.lower()
    assert "replan" in diagnostic.lower() if change_after_admission else "amend" in diagnostic.lower()
    assert "corrigez formats" not in diagnostic and "correct formats" not in diagnostic
    assert observed == []
    assert authorize.await_count == int(change_after_admission)
    async with get_db_session() as db:
        task = await db.get(Task, task_id)
        journal = task.data["scope_preflights"]
        assert journal[-1]["decision"] == ("deny" if change_after_admission else "clarify")
        if change_after_admission:
            assert journal[-2]["decision"] == "allow"
            assert journal[-2]["operation_id"] == journal[-1]["operation_id"]


@pytest.mark.asyncio
@pytest.mark.parametrize("durable", [False, True])
@pytest.mark.parametrize("tool_name", ["file_edit", "file_append"])
async def test_scope_clarification_reaches_model_and_resumes_only_after_sourced_amendment(
    scoped_task, monkeypatch, durable, tool_name,
):
    from types import SimpleNamespace
    from fastmcp import FastMCP
    from pydantic_ai import Agent as PydanticAgent
    from pydantic_ai.mcp import MCPToolset
    from pydantic_ai.messages import ModelResponse, TextPart, ToolCallPart, ToolReturnPart
    from pydantic_ai.models.function import FunctionModel
    from app.harness.checkpoint import HarnessRunCheckpoint, wrap_toolsets
    from app.harness.mcp_toolset import ExecutionEvidenceClient
    from app.harness.tests.test_checkpoint import _request
    from app.services import mcp_loader
    from app.services.execution_evidence import ExecutionEvidenceMiddleware

    task_id, agent_id = scoped_task
    target = f"document://{uuid4()}"
    writes = []

    async def update(ctx, uri: str, content: str) -> dict[str, str]:
        writes.append((uri, content))
        return {"uri": uri}

    definition = mcp_loader.McpToolDefinition(
        service_code="synthetic", name=tool_name, description="Update the synthetic report.",
        required_capabilities=frozenset(), function=update,
        effect_descriptor=EffectDescriptorV1(capability="file.write", kind="mutate", target_arguments=("uri",)),
    )
    monkeypatch.setattr("app.agent.effective_capabilities", AsyncMock(return_value=frozenset({"execute"})))
    monkeypatch.setattr(mcp_loader, "list_enabled_native_mcp_definitions", AsyncMock(return_value=(definition,)))
    monkeypatch.setattr(mcp_loader, "context_language", AsyncMock(return_value="en"))
    monkeypatch.setattr("app.services.mcp_authorization.authorize_native_call", AsyncMock(return_value=None))
    server = FastMCP("synthetic-scope-clarification")
    server.add_middleware(ExecutionEvidenceMiddleware({tool_name}))
    server.tool(name=tool_name)(mcp_loader._wrap_tool(
        definition, mcp_loader.McpToolContext(agent_id=agent_id, runtime="internal", task_id=task_id),
    ))
    save = AsyncMock()
    checkpoint = HarnessRunCheckpoint(_request(save_checkpoint=save)) if durable else None
    toolset = wrap_toolsets([MCPToolset(ExecutionEvidenceClient(server))], checkpoint)[0]
    args = {"uri": target, "content": "<p>Synthetic report update.</p>"}
    failures = []

    def model(messages, _info):
        returns = [part for message in messages for part in message.parts if isinstance(part, ToolReturnPart)]
        if not returns:
            return ModelResponse(parts=[ToolCallPart(tool_name, args, tool_call_id="update")])
        failure = returns[-1].content
        assert failure["outcome"] == "rejected"
        assert failure["code"] == "execution_scope_clarification_required"
        assert failure["retryable"] is False
        assert "amendment" in failure["instruction"] and "root Task" in failure["instruction"]
        assert "Do not retry" in failure["instruction"]
        failures.append(failure)
        return ModelResponse(parts=[TextPart(f"BLOCKED: authorize {target} in a root Task amendment.")])

    agent = PydanticAgent(FunctionModel(model), retries=0, toolsets=[toolset])
    result = await agent.run("Update the synthetic report.")
    assert result.output.startswith("BLOCKED:")
    assert writes == []
    assert len(failures) == 1
    if checkpoint is not None:
        resumed = HarnessRunCheckpoint(_request(resume_checkpoint=save.await_args.args[0]))
        await resumed.prepare_resume()
        assert resumed.effects[0]["result"] == failures[0]
        assert resumed.effects[0]["outcome"] == "rejected"

    # An authorized amendment, rather than a changed tool or content, unlocks the effect.
    monkeypatch.setattr("app.task.scheduler.wake", lambda *_: None)
    async with get_db_session() as db:
        task = await db.get(Task, task_id)
        await SqlAlchemyAgentTaskAdapter().amend(
            task_id=task_id, expected_revision=task.revision,
            instruction=f"<p>Update <code>{target}</code>.</p>", disposition="AMEND_QUEUED",
            reason=None, source_kind="conversation_round", source_id="synthetic-round",
            idempotency_key="synthetic-document-amendment",
        )
    ctx = SimpleNamespace(messages=[ModelResponse(parts=[ToolCallPart(tool_name, args, "amended")])], tool_call_id="amended")
    receipt = await toolset.call_tool(tool_name, args, ctx, SimpleNamespace(tool_def=SimpleNamespace(metadata={})))
    assert receipt == {"uri": target}
    assert writes == [(target, args["content"])]


@pytest.mark.asyncio
@pytest.mark.parametrize("producer_count", [1, 30])
async def test_mutation_preflight_batches_resource_provenance(scoped_task, committed_database, producer_count):
    """Resource growth must not add one database round trip per producer."""
    import json
    from pathlib import Path
    from statistics import median
    from time import perf_counter

    from sqlalchemy import event
    from app.agent.contracts import WorkingSet

    task_id, agent_id = scoped_task
    async with get_db_session() as db:
        task = await db.get(Task, task_id)
        scope = parse_scope(task.data)
        producers = [Task(id=uuid4(), parent_id=task_id, agent_id=agent_id,
            label="Synthetic producer", objective="<p>Prepare an artifact.</p>",
            data={"execution_scope": scope.model_dump(mode="json"), "synthetic_history": "x" * 20_000})
            for _ in range(producer_count)]
        db.add_all(producers)
        resources = [WorkingResource(resource_type="memory_document", role=f"artifact-{index}",
            reference=f"document://{uuid4()}", producer_task_id=producer.id, metadata={"produced": True})
            for index, producer in enumerate(producers)]
        task.data = {**task.data, "working_set": WorkingSet(resources=resources).model_dump(mode="json")}
        task.status = TaskStatus.EXEC
        task.lease_token = uuid4()
        task.lease_expires_at = datetime.now(timezone.utc) + timedelta(minutes=5)
        db.add(TaskAttempt(id=uuid4(), task_id=task_id, attempt_number=1, phase="EXEC", status="CLAIMED",
            worker_id="synthetic-performance-worker", lease_token=task.lease_token))
    statements = []

    def capture(_connection, _cursor, statement, _parameters, _context, _many):
        if statement.lstrip().upper().startswith(("SELECT", "WITH")):
            statements.append(statement)

    engine = committed_database.kw["bind"].sync_engine
    adapter = SqlAlchemyAgentTaskAdapter()
    samples = []
    counts = []
    event.listen(engine, "before_cursor_execute", capture)
    try:
        for _ in range(8):
            statements.clear()
            started = perf_counter()
            first = await adapter.record_scope_preflight(task_id, agent_id=agent_id,
                descriptor=EffectDescriptorV1(capability="file.write", kind="mutate", target_arguments=("uri",)),
                tool_name="file_write", arguments={"uri": resources[0].reference})
            second = await adapter.record_scope_preflight(task_id, agent_id=agent_id,
                descriptor=EffectDescriptorV1(capability="file.write", kind="mutate", target_arguments=("uri",)),
                tool_name="file_write", arguments={"uri": resources[0].reference},
                operation_id=first.operation_id, expected_scope_revision=first.scope_revision)
            samples.append((perf_counter() - started) * 1000)
            counts.append(len(statements))
            assert first.decision == second.decision == "allow"
    finally:
        event.remove(engine, "before_cursor_execute", capture)
    destination = Path(__file__).resolve().parents[4] / f"artifacts/scope-preflight-{producer_count}.json"
    destination.parent.mkdir(parents=True, exist_ok=True)
    destination.write_text(json.dumps({"producers": producer_count, "preflights_per_call": 2,
        "select_queries": counts, "milliseconds": samples, "warm_median_ms": median(samples[1:])}, indent=2))
    assert max(counts) <= 12, "Preflight must batch producer provenance instead of querying each resource"
