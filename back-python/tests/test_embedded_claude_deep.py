"""Qualify the bundled Claude SDK through Chat's Deep submission lifecycle."""

import asyncio
import json
import re
from contextlib import asynccontextmanager
from datetime import datetime, timedelta, timezone
from unittest.mock import AsyncMock
from uuid import UUID, uuid4

import asyncssh
import pytest
from httpx import AsyncClient
from sqlalchemy import select

from app.agent import Agent
from app.chat.tests.test_attachment_http import attachment_context as attachment_context
from app.chat.tests.test_deep import room_info, send
from app.connection import Connection
from app.connection.models import ConnectionFunctionState
from app.conversation import DeepSession, deep
from app.conversation.models import DeepSubmission
from app.document.data.models import Dataset
from app.harness import claude_driver, claude_runtime, claude_session
from app.harness.claude_capacity import claude_slot
from app.harness.claude_session import ClaudeSession
from app.llm import llm_call_service
from app.llm.embedded_runtime import EMBEDDED_ROUND_TOKEN_PREFIX, authenticate_embedded_inference
from app.llm.facade import EmbeddedDeepInference
from app.llm.models import LLMCall, LLMInference, LLMInferenceAttempt
from app.llm.profile_models import LlmProfile
from app.messenger import create_internal_room
from app.services import ServiceModel
from app.services.authorization_models import ActionAuthorization
from app.services.facade import answer_action, wake_authorization_context
from core import settings
from core.database import get_db_session
from core.params import runtime_settings
from core.util import get_encryption_service
from tests.test_embedded_claude_chat_effects import _gateway
from tests.test_inference_lifecycle import runtime  # noqa: F401 - shared provider fixture


@pytest.mark.asyncio
async def test_claude_deep_recalls_native_console_notes_and_governed_memory_in_a_new_session(
    attachment_context, runtime, monkeypatch, tmp_path,
):
    from app.code import CodeConnection, WorkspaceTarget, link_repository, register_repository
    from app.code import service as code_service
    from app.code.models import CodeConversationLink, CodeGrant
    from app.connection import connection_service
    from app.console import connection_generation, resolve_ssh_connection
    from app.memory import MemoryItem
    from app.services import sync_integrated_service_connections
    from core.authorize.models import Assignment
    from core.user import UserModel
    from core.user.auth_service import create_access_token

    db, model, _, mode = runtime
    context = attachment_context
    first_agent = context["agent_id"]
    second_agent = context["other_agent_id"]
    workspace = tmp_path / "claude"
    monkeypatch.setattr(claude_driver, "CLAUDE_WORKSPACE_ROOT", workspace)
    mode.update(concurrent=True, embedding_unavailable=True)
    profile = LlmProfile(label="Synthetic two-memory profile", text_standard_llm_id=model.id)
    db.add(profile)
    await db.flush()
    console = await db.scalar(select(ServiceModel).where(ServiceModel.code == "console"))
    assert console is not None
    homes = {}
    for agent_id in (first_agent, second_agent):
        agent = await db.get(Agent, agent_id)
        assert agent is not None
        agent.agent_driver, agent.profile_id = "claude_embedded", profile.id
        homes[agent.code] = tmp_path / agent.code
        homes[agent.code].mkdir()
        await sync_integrated_service_connections(agent_id)

    class SyntheticServer(asyncssh.SSHServer):
        def begin_auth(self, username):
            return False

    async def process(session):
        assert session.command == "printf '%s' \"$HOME\""
        session.stdout.write(str(homes[session.get_extra_info("username")]))
        session.exit(0)

    key = asyncssh.generate_private_key("ssh-ed25519")
    server = await asyncssh.create_server(SyntheticServer, "127.0.0.1", 0,
        server_host_keys=[key], process_factory=process, sftp_factory=asyncssh.SFTPServer)
    first_text = "Synthetic start of the console memory test"
    next_text = "What is my weekly report day and our working convention?"
    other_text = "Check your weekly report and working convention"
    contact_text = "Check my weekly report and our working convention"
    native_marker = "Synthetic convention: use copper headings."
    project_marker = "Synthetic project convention: prefix report filenames with solar."
    outside_marker = "Synthetic unrelated file that must not enter Claude's prompt."
    revised_note = "Synthetic convention: use copper headings with sentence case."
    memory_value = "synthetic Thursday"
    submitted = {}
    first_receipts = []
    memory_uri = None

    def choose_tools(body):
        messages = body["messages"]
        newest = max(index for index, message in enumerate(messages) if message["role"] == "user")
        systems = "\n".join(str(message["content"]) for message in messages if message["role"] == "system")
        if first_text in str(messages[newest]["content"]) and not any(
                message["role"] == "tool" for message in messages[newest + 1:]):
            assert project_marker in systems and outside_marker not in systems
            directory = re.search(r"Your Claude memory directory is (\S+)\.", systems)
            assert directory is not None
            return [
                ("synthetic-native-note", "Write", {
                    "file_path": directory.group(1) + "/MEMORY.md",
                    "content": native_marker + "\n",
                }),
                ("synthetic-outside-note", "Write", {
                    "file_path": str(tmp_path / "outside-memory.md"),
                    "content": "Synthetic write outside the native notes.",
                }),
                ("synthetic-governed-fact", "mcp__galaris__memory_remember", {
                    "fact": {"predicate": "weekly_report_day", "value": memory_value},
                    "keywords": ["weekly report"],
                }),
            ]
        if first_text in str(messages[newest]["content"]):
            first_receipts.extend(message["content"] for message in messages[newest + 1:] if message["role"] == "tool")
        tool_receipts = [message["content"] for message in messages[newest + 1:] if message["role"] == "tool"]
        wire = json.dumps(messages)
        if next_text in str(messages[newest]["content"]):
            submitted["next"] = wire
            if not tool_receipts:
                directory = re.search(r"Your Claude memory directory is (\S+)\.", systems)
                assert directory is not None
                return [
                    ("synthetic-governed-recall", "mcp__galaris__file_search", {
                        "uri": "memory://", "query": "weekly report day", "mode": "semantic",
                    }),
                    ("synthetic-note-correction", "Edit", {"file_path": directory.group(1) + "/MEMORY.md",
                        "old_string": native_marker, "new_string": revised_note}),
                ]
            assert memory_value in json.dumps(tool_receipts)
        if other_text in str(messages[newest]["content"]):
            submitted["other"] = wire
        if contact_text in str(messages[newest]["content"]):
            submitted["contact"] = wire
            if not tool_receipts:
                return [("synthetic-other-contact-read", "mcp__galaris__file_read", {"uri": memory_uri})]
        return []

    mode["tool_calls_for"] = choose_tools
    try:
        connections = {}
        for agent_id in (first_agent, second_agent):
            agent = await db.get(Agent, agent_id)
            connection = await connection_service.get_or_create_connection(console.id, agent_id)
            await connection_service.set_params_bulk(connection.id, {
                "host": "127.0.0.1", "port": str(server.get_port()), "username": agent.code,
                "private_key": key.export_private_key().decode(),
                "known_host_key": key.export_public_key().decode().strip(),
            })
            connections[agent_id] = connection.id
        next_room = (await create_internal_room(actor_user_id=context["user_id"], agent_id=first_agent)).id
        other_room = (await create_internal_room(actor_user_id=context["user_id"], agent_id=second_agent)).id
        owner_agent = await db.get(Agent, first_agent)
        home = homes[owner_agent.code]
        checkout = home / "synthetic checkout"
        checkout.mkdir()
        note = checkout / "CLAUDE.md"
        note.write_text(project_marker, encoding="utf-8")
        outside = home / "unrelated.md"
        outside.write_text(outside_marker, encoding="utf-8")
        code_runtime = AsyncMock()
        console_config = await resolve_ssh_connection(first_agent)
        assert console_config is not None and console_config.connection_id == connections[first_agent]
        code_connection = CodeConnection(connection_id=connections[first_agent], fingerprint=connection_generation(console_config),
                                         owner_user_id=context["user_id"])
        code_runtime.connection.return_value = code_connection
        code_runtime.connection_for_agent.return_value = code_connection
        code_runtime.discover.return_value = WorkspaceTarget(home=str(home), root=str(checkout),
            git_paths=(str(checkout / ".git"),), generation="a" * 64, branch="main", head="b" * 40)
        monkeypatch.setattr(code_service, "runtime", lambda: code_runtime)
        repository = await register_repository("console://synthetic%20checkout/", first_agent)
        await link_repository(repository, context["room_id"], None)
        await link_repository(repository, next_room, None)
        visitor = UserModel(email=f"visitor-{uuid4().hex}@example.test", display_name="Synthetic Visitor",
                            hashed_password="unused", is_active=True)
        db.add(visitor)
        await db.flush()
        db.add(Assignment(user_id=visitor.id, role_id=context["role_id"]))
        visitor_room = (await create_internal_room(actor_user_id=visitor.id, agent_id=first_agent)).id
        token = create_access_token({"sub": visitor.email, "user_id": visitor.id, "role_id": context["role_id"]})
        visitor_context = {**context, "headers": {"Authorization": f"Bearer {token}"}}
        await db.commit()
        async with _gateway(monkeypatch), asyncio.timeout(90):
            snapshots = []
            turns = ((context, context["room_id"], first_text), (context, next_room, next_text),
                     (context, other_room, other_text), (visitor_context, visitor_room, contact_text))
            await deep.start_deep()
            try:
                for actor_context, room, prompt in turns:
                    options = {"displayed_repository_id": str(repository.id)} if room in {context["room_id"], next_room} else {}
                    await send(actor_context, room, f"@deep {prompt}", **options)
                    while True:
                        [submission] = (await room_info(actor_context, room))["submissions"]
                        if submission["state"] == "completed":
                            break
                        assert submission["state"] in {"queued", "running"}, submission
                        await asyncio.sleep(0.025)
                    snapshots.append(submission["session_id"])
                    if prompt == first_text:
                        result = await context["client"].post(
                            f"/api/chat/rooms/{room}/deep/{submission['id']}/fork", headers=context["headers"],
                        )
                        assert result.status_code == 201, result.text
                        assert await db.scalar(select(CodeConversationLink.id).where(
                            CodeConversationLink.room_id == UUID(result.json()["id"]),
                            CodeConversationLink.workspace_id == repository.id,
                        ))
                        note.unlink()
                        note.symlink_to(outside)
                        memory_id = await db.scalar(select(MemoryItem.id).where(MemoryItem.owner_agent_id == first_agent,
                            MemoryItem.metadata_["atomic_fact"]["predicate"].astext == "weekly_report_day"))
                        assert memory_id is not None, first_receipts
                        memory_uri = f"memory://{memory_id}"
                        # The next room starts a fresh SDK session after worker restart.
                        await deep.stop_deep()
                        await deep.start_deep()
            finally:
                await deep.stop_deep()
            assert len(set(snapshots)) == 4
            grant = await db.scalar(select(CodeGrant).where(
                CodeGrant.workspace_id == repository.id, CodeGrant.agent_id == first_agent,
            ))
            assert grant is not None
            grant.mode = "read"
            await db.commit()
            source = (await room_info(context, context["room_id"]))["submissions"][0]
            denied = await context["client"].post(
                f"/api/chat/rooms/{context['room_id']}/deep/{source['id']}/fork", headers=context["headers"],
            )
            assert denied.status_code == 403, denied.text
        snapshots = list(tmp_path.glob("*/.claude/memory/*.snapshot"))
        assert len(snapshots) == 1, first_receipts
        encrypted = snapshots[0].read_text(encoding="ascii")
        assert revised_note not in encrypted
        assert revised_note in get_encryption_service().decrypt(encrypted)
        assert native_marker in submitted["next"]
        assert outside_marker not in submitted["next"]
        assert memory_value in submitted["next"], first_receipts
        for scope in ("other", "contact"):
            assert native_marker not in submitted[scope]
            assert memory_value not in submitted[scope]
        assert memory_uri in submitted["contact"]
        assert not (tmp_path / "outside-memory.md").exists()
        assert not list(workspace.iterdir())
    finally:
        server.close()
        await server.wait_closed()


@pytest.mark.asyncio
@pytest.mark.parametrize("expected_state", ["completed", "interrupted", "failed"],
                         ids=["resume-after-slot-release", "stop-while-waiting", "silent-after-slot-release"])
async def test_claude_deep_keeps_its_lease_while_waiting_for_a_process_slot(
    attachment_context, runtime, monkeypatch, tmp_path, expected_state,
):
    db, model, requests, mode = runtime
    context = attachment_context
    room = context["room_id"]
    agent = await db.get(Agent, context["agent_id"])
    assert agent is not None
    profile = LlmProfile(label="Synthetic Deep capacity profile", text_standard_llm_id=model.id)
    db.add(profile)
    await db.flush()
    agent.agent_driver, agent.profile_id = "claude_embedded", profile.id
    await db.commit()

    slots, workspaces = tmp_path / "slots", tmp_path / "workspaces"
    waiting = asyncio.Event()

    @asynccontextmanager
    async def observed_slot():
        waiting.set()
        async with claude_slot(slots) as slot:
            yield slot

    monkeypatch.setattr(settings, "CLAUDE_MAX_PROCESSES", 1)
    monkeypatch.setattr(claude_driver, "CLAUDE_WORKSPACE_ROOT", workspaces)
    monkeypatch.setattr(claude_runtime, "claude_slot", observed_slot)
    monkeypatch.setattr(deep, "_HEARTBEAT_SECONDS", 0.05)
    progress_timeout = 3.0
    monkeypatch.setattr(deep, "_PROGRESS_TIMEOUT_SECONDS", progress_timeout)
    mode["concurrent"] = True
    provider_gate = asyncio.Event()
    if expected_state == "failed":
        mode["partial_gate"] = provider_gate

    async with _gateway(monkeypatch), asyncio.timeout(30):
        await send(context, room, "@deep Answer the synthetic capacity test.")
        claim = await deep._claim()
        assert claim is not None
        claimed = await db.get(DeepSubmission, claim[0], populate_existing=True)
        assert claimed is not None and claimed.lease_until is not None
        original_lease = claimed.lease_until
        try:
            async with asyncio.TaskGroup() as work_items:
                async with claude_slot(slots):
                    worker = work_items.create_task(deep._run(*claim))
                    await waiting.wait()
                    done, _ = await asyncio.wait({worker}, timeout=progress_timeout + 0.25)
                    [running] = (await room_info(context, room))["submissions"]
                    assert not done and running["state"] == "running" and running["failure"] is None, running
                    await db.refresh(claimed)
                    assert claimed.lease_until is not None and claimed.lease_until > original_lease
                    assert not requests
                    if expected_state == "interrupted":
                        response = await context["client"].post(
                            f"/api/chat/rooms/{room}/deep/{claim[0]}/stop", headers=context["headers"],
                        )
                        assert response.status_code == 204
                        await worker
        finally:
            provider_gate.set()
    [finished] = (await room_info(context, room))["submissions"]
    assert finished["state"] == expected_state
    assert bool(finished["response_message_id"]) is (expected_state == "completed")
    assert finished["failure"] == ({"code": "timeout", "http_status": None} if expected_state == "failed" else None)
    assert len(requests) == (0 if expected_state == "interrupted" else 1)


@pytest.mark.asyncio
@pytest.mark.parametrize("decision", [
    "approved", "approved-after-reassignment", "recovered-approval", "denied", "cancelled",
    "denied-budget-exhausted", "denied-legacy", "approved-tool-budget",
])
async def test_claude_deep_parks_and_resumes_only_the_approved_submission(attachment_context, runtime, monkeypatch, tmp_path, decision):
    db, model, requests, mode = runtime
    context = attachment_context
    actor = context["user_id"]
    room = context["room_id"]
    agent = await db.get(Agent, context["agent_id"])
    workspace = tmp_path / "claude"
    workspace.mkdir()
    exhausted = decision == "denied-budget-exhausted"
    legacy = decision == "denied-legacy"
    tool_budget = decision == "approved-tool-budget"
    reassigned = decision == "approved-after-reassignment"
    approved = decision.startswith("approved") or decision == "recovered-approval"
    initial_limit = 4 if tool_budget else 1 if exhausted else 3
    current_limit = 6 if tool_budget else 4 if legacy else 2
    monkeypatch.setattr(runtime_settings, "WORK_AGENT_MAX_REQUESTS", initial_limit)
    if tool_budget:
        monkeypatch.setattr(runtime_settings, "WORK_AGENT_MAX_TOOL_CALLS", 1)
    monkeypatch.setattr(claude_driver, "CLAUDE_WORKSPACE_ROOT", workspace)
    mode["concurrent"] = True
    profile = LlmProfile(label="Synthetic Deep approval profile", text_standard_llm_id=model.id)
    db.add(profile)
    await db.flush()
    agent.agent_driver = "claude_embedded"
    agent.profile_id = profile.id
    service = await db.scalar(select(ServiceModel).where(ServiceModel.code == "file_sharing"))
    connection = await db.scalar(select(Connection).where(Connection.service_id == service.id, Connection.agent_id == agent.id))
    if connection is None:
        connection = Connection(service_id=service.id, agent_id=agent.id, active=True)
        db.add(connection)
        await db.flush()
    db.add_all([
        ConnectionFunctionState(connection_id=connection.id, function_name="file_create", state="ask", enabled=False),
        ConnectionFunctionState(connection_id=connection.id, function_name="file_schemes", state="enabled", enabled=True),
    ])
    await db.commit()

    first_text = "Synthetic Deep approval for a dataset"
    next_text = "Synthetic next Deep submission"
    title = f"Synthetic Deep dataset {uuid4().hex}"
    arguments = {"path": "data://", "name": title, "content": json.dumps({"record": "fictional"})}
    followup_requested = False

    def choose_tools(body):
        nonlocal followup_requested
        data = json.dumps(body["messages"])
        if (tool_budget and not followup_requested and first_text in data and next_text not in data
                and "Galaris has resolved the earlier tool authorization" in data):
            followup_requested = True
            return [("synthetic-deep-after-approval", "mcp__galaris__file_schemes", {})]
        if first_text in data and next_text not in data and not any(item["role"] == "tool" for item in body["messages"]):
            return [("synthetic-deep-mutation", "mcp__galaris__file_create", arguments)]
        return []

    mode["tool_calls_for"] = choose_tools
    datasets = select(Dataset).where(Dataset.title == title)
    await send(context, room, f"@deep {first_text}")
    [first] = (await room_info(context, room))["submissions"]
    submission_id, session_id = UUID(first["id"]), UUID(first["session_id"])
    authorization_context = f"deep:{session_id}:submission:{submission_id}"

    async with _gateway(monkeypatch), AsyncClient() as gateway, asyncio.timeout(45):
        try:
            await deep.start_deep()
            while True:
                row = await db.get(DeepSubmission, submission_id, populate_existing=True)
                if row.state == "waiting_approval":
                    break
                assert row.state in {"queued", "running"}, await room_info(context, room)
                await asyncio.sleep(0.025)
            previous = UUID(row.inference_admission["claim"])
            stored = row.encrypted_checkpoint
            assert stored and title not in stored and row.lease_token is None
            [public_first] = (await room_info(context, room))["submissions"]
            assert public_first["response_message_id"] is None
            [approval_id] = public_first["approvals"]
            approval_id = UUID(approval_id)
            approval = await db.get(ActionAuthorization, approval_id)
            assert approval.status == "pending" and approval.context_key == authorization_context
            assert not list(await db.scalars(datasets))
            assert not await wake_authorization_context(agent.id, authorization_context)
            assert await deep._claim() is None
            await deep.stop_deep()
            if reassigned:
                session = await db.get(DeepSession, session_id)
                older_capabilities = session.target["capabilities"]
                session.target = {**session.target, "capabilities": {
                    **older_capabilities, "execution": [*older_capabilities["execution"], "taskless_runs"],
                }}
                agent.agent_driver = "internal"
                await db.commit()
            if decision == "recovered-approval":
                row.state = "running"
                row.lease_token = previous
                row.lease_until = datetime.now(timezone.utc) - timedelta(seconds=1)
                await db.commit()
                assert await deep._claim() is None
                await db.refresh(row)
                assert row.state == "waiting_approval" and row.encrypted_checkpoint == stored
            parked_calls = len(requests)
            assert parked_calls == 1
            if legacy:
                row.inference_admission = {key: value for key, value in row.inference_admission.items() if key != "request_limit"}
                await db.commit()
            monkeypatch.setattr(runtime_settings, "WORK_AGENT_MAX_REQUESTS", current_limit)
            if tool_budget:
                monkeypatch.setattr(runtime_settings, "WORK_AGENT_MAX_TOOL_CALLS", 4)

            if decision == "cancelled":
                await send(context, room, next_text)
                async with get_db_session():
                    assert not await answer_action(approval_id, user_id=actor, approved=True)
            else:
                assert await answer_action(approval_id, user_id=actor, approved=approved)
                assert await wake_authorization_context(agent.id, authorization_context)
                assert await wake_authorization_context(agent.id, authorization_context)

            await deep.start_deep()
            if decision != "cancelled":
                while True:
                    [public_first] = (await room_info(context, room))["submissions"]
                    assert public_first["state"] != "failed", public_first
                    if public_first["state"] == "completed":
                        break
                    await asyncio.sleep(0.025)
                if reassigned:
                    agent.agent_driver = "claude_embedded"
                    await db.commit()
                await send(context, room, next_text)
            while True:
                public_first, public_next = (await room_info(context, room))["submissions"]
                assert public_next["state"] != "failed" and public_first["state"] != "failed", (public_first, public_next)
                if public_next["state"] == "completed":
                    break
                await asyncio.sleep(0.025)
            expected_state = "cancelled" if decision == "cancelled" else "completed"
            assert public_first["state"] == expected_state
            assert not public_first["approvals"] and not public_next["approvals"]
            assert public_next["response_message_id"]
            assert bool(public_first["response_message_id"]) == (expected_state == "completed")
            assert not public_first["failure"]
            await db.refresh(approval)
            assert approval.status == ("completed" if approved else "invalidated" if decision == "cancelled" else "denied")
            assert len(list(await db.scalars(datasets))) == int(approved)
            settled = await db.get(DeepSubmission, submission_id, populate_existing=True)
            assert (UUID(settled.inference_admission["claim"]) != previous) == (decision != "cancelled")
            assert settled.inference_admission["request_limit"] == (current_limit if legacy else initial_limit)
            next_row = await db.get(DeepSubmission, UUID(public_next["id"]), populate_existing=True)
            assert next_row.inference_admission["request_limit"] == current_limit
            origin = EmbeddedDeepInference(session_id=session_id, run_id=submission_id, attempt_id=previous,
                agent_id=agent.id, model_id=model.id, model_code=model.code,
                request_limit=settled.inference_admission["request_limit"])
            stale = await gateway.post(f"{claude_driver.CLAUDE_GATEWAY}/v1/messages", headers={"x-api-key": origin.credential()},
                json={"model": model.code, "max_tokens": 16, "messages": [{"role": "user", "content": "Stale claim"}]})
            assert stale.status_code == 403
            calls = list(await db.scalars(select(LLMCall).where(LLMCall.agent_id == agent.id).order_by(LLMCall.started_at)))
            journal = dict((await db.execute(
                select(LLMCall.id, LLMInference.request)
                .join(LLMInferenceAttempt, LLMInferenceAttempt.id == LLMCall.inference_attempt_id)
                .join(LLMInference, LLMInference.id == LLMInferenceAttempt.inference_id)
                .where(LLMCall.agent_id == agent.id)
            )).tuples().all())
            assert set(journal) == {call.id for call in calls}
            resumed = [call for call in calls if "Galaris has resolved the earlier tool authorization" in json.dumps(call.request_messages)
                       and call.deep_submission_id == submission_id]
            resumed_calls = int(expected_state == "completed" and not exhausted) + int(tool_budget)
            assert len(resumed) == resumed_calls
            submission_calls = [call for call in calls if call.deep_submission_id == submission_id]
            assert len(submission_calls) == parked_calls + resumed_calls
            assert [journal[call.id]["embedded_origin"]["attempt_id"] for call in submission_calls] == (
                [str(previous)] * parked_calls + [settled.inference_admission["claim"]] * resumed_calls
            )
            successor_calls = [call for call in calls if call.deep_submission_id == next_row.id]
            assert successor_calls
            assert {journal[call.id]["embedded_origin"]["attempt_id"] for call in successor_calls} == {
                next_row.inference_admission["claim"],
            }
            if tool_budget:
                assert "tool call limit" in json.dumps(resumed[-1].request_messages)
                assert settled.inference_admission["tool_call_limit"] == settled.inference_admission["tool_calls_used"] == 1
                assert next_row.inference_admission["tool_call_limit"] == 4
            assert all(call.deep_session_id == session_id and call.agent_run_id == call.deep_submission_id for call in calls)
            assert list(workspace.iterdir()) == []
            if reassigned:
                await deep.stop_deep()
                agent.agent_driver = "internal"
                await db.commit()
                await send(context, room, "Synthetic request after switching to Pydantic AI")
                new_item = (await room_info(context, room))["submissions"][-1]
                assert new_item["session_id"] != str(session_id)
                new_session = await db.get(DeepSession, UUID(new_item["session_id"]))
                assert new_session.driver_code == "internal"
        finally:
            await deep.stop_deep()


@pytest.mark.asyncio
async def test_deep_sends_literal_input_and_recovers_without_a_saved_transcript(attachment_context, runtime, monkeypatch, tmp_path):
    db, model, requests, mode = runtime
    context = attachment_context
    room = context["room_id"]
    agent = await db.get(Agent, context["agent_id"])
    assert agent is not None
    profile = LlmProfile(label="Synthetic Deep history profile", text_standard_llm_id=model.id)
    db.add(profile)
    await db.flush()
    agent.agent_driver, agent.profile_id = "claude_embedded", profile.id
    await db.commit()
    monkeypatch.setattr(claude_driver, "CLAUDE_WORKSPACE_ROOT", tmp_path)
    mode["concurrent"] = True

    first_text = "/help @synthetic-draft.md"
    continuation = "  Continue the synthetic exchange. @work\n    indented  "
    async with _gateway(monkeypatch), asyncio.timeout(40):
        with monkeypatch.context() as limited:
            limited.setattr(claude_session, "_MAX_TRANSCRIPT", 1)
            await send(context, room, f"@deep {first_text}")
            claim = await deep._claim()
            assert claim is not None
            await deep._run(*claim)
        [first] = (await room_info(context, room))["submissions"]
        session = await db.get(DeepSession, UUID(first["session_id"]), populate_existing=True)
        assert first["state"] == "completed" and first["response_message_id"]
        assert session is not None and session.native_history is None
        await send(context, room, continuation)
        claim = await deep._claim()
        assert claim is not None
        await deep._run(*claim)
    _, second = (await room_info(context, room))["submissions"]
    assert second["state"] == "completed" and second["session_id"] == first["session_id"]
    assert first_text in json.dumps(requests[0]["messages"])
    actual = [message["content"] for message in requests[-1]["messages"] if message["role"] == "user"]
    # The SDK adds its own environment reminder before the first prompt in a native session.
    assert any(isinstance(text, str) and text.endswith(continuation) for text in actual), actual
    assert all(first_text not in json.dumps(message) for message in requests[-1]["messages"])


@pytest.mark.asyncio
async def test_embedded_claude_gateway_rejects_ordinary_conversation_credentials():
    with pytest.raises(PermissionError, match="unavailable for ordinary conversation rounds"):
        await authenticate_embedded_inference(f"{EMBEDDED_ROUND_TOKEN_PREFIX}retired")


@pytest.mark.asyncio
async def test_embedded_claude_deep_continues_history_and_fences_each_submission(attachment_context, runtime, monkeypatch, tmp_path):
    db, model, requests, mode = runtime
    context = attachment_context
    agent = await db.get(Agent, context["agent_id"])
    assert agent is not None
    workspace = tmp_path / "claude"
    workspace.mkdir()
    monkeypatch.setattr(claude_driver, "CLAUDE_WORKSPACE_ROOT", workspace)
    mode["concurrent"] = True
    mode["gate"] = asyncio.Event()
    model.provider.max_concurrent_calls = 4
    profile = LlmProfile(label="Synthetic Deep profile", text_standard_llm_id=model.id)
    db.add(profile)
    await db.flush()
    agent.agent_driver = "claude_embedded"
    agent.profile_id = profile.id
    files = await db.scalar(select(ServiceModel).where(ServiceModel.code == "file_sharing"))
    assert files is not None
    existing = await db.scalar(select(Connection.id).where(Connection.agent_id == agent.id, Connection.service_id == files.id))
    if existing is None:
        db.add(Connection(service_id=files.id, agent_id=agent.id, active=True))
    await db.commit()
    first_room = context["room_id"]
    other_room = (await create_internal_room(actor_user_id=context["user_id"], agent_id=agent.id)).id
    await db.commit()

    first_text = "Synthetic Deep first instruction"
    next_text = "Synthetic Deep follow-up in the same session"
    other_text = "Synthetic Deep work from a different room"

    def choose_tools(body):
        last_user = max(index for index, item in enumerate(body["messages"]) if item["role"] == "user")
        if any(item["role"] == "tool" for item in body["messages"][last_user + 1:]):
            return []
        return [("synthetic-deep-read", "mcp__galaris__file_schemes", {})]

    mode["tool_calls_for"] = choose_tools
    for room, text in ((first_room, first_text), (other_room, other_text)):
        await send(context, room, f"@deep {text}")
    # Fetch exact submission IDs from Chat, where events are also replayed.
    [first] = (await room_info(context, first_room))["submissions"]
    [other] = (await room_info(context, other_room))["submissions"]
    assert first["session_id"] != other["session_id"]

    async def admitted(value):
        item = await db.get(DeepSubmission, UUID(value["id"]), populate_existing=True)
        assert item is not None and item.state == "running" and item.inference_admission is not None
        return EmbeddedDeepInference(
            session_id=item.session_id, run_id=item.id, attempt_id=UUID(item.inference_admission["claim"]),
            agent_id=agent.id, model_id=model.id, model_code=model.code,
            request_limit=item.inference_admission["request_limit"],
        )

    async with _gateway(monkeypatch), AsyncClient() as gateway, asyncio.timeout(55):
        try:
            await deep.start_deep()
            while len(requests) < 2:
                await asyncio.sleep(0.015)
            assert len(requests) == 2
            origin, other_origin = await admitted(first), await admitted(other)
            url = f"{claude_driver.CLAUDE_GATEWAY}/v1/messages"
            body = {"model": model.code, "max_tokens": 16,
                    "messages": [{"role": "user", "content": "Unauthenticated data must never reach the model"}]}
            for forged in (
                origin.model_copy(update={"run_id": other_origin.run_id}),
                origin.model_copy(update={"session_id": other_origin.session_id}),
                origin.model_copy(update={"attempt_id": other_origin.attempt_id}),
                origin.model_copy(update={"model_id": model.id + 1}),
                origin.model_copy(update={"request_limit": origin.request_limit + 1}),
                origin.model_copy(update={"agent_id": context["other_agent_id"]}),
            ):
                denied = await gateway.post(url, json=body, headers={"x-api-key": forged.credential()})
                assert denied.status_code == 403
            conflicting = await gateway.post(url, json=body, headers={
                "x-api-key": origin.credential(), "X-Galaris-Deep-Context": str(other_origin.session_id),
            })
            assert conflicting.status_code == 403
            assert len(requests) == 2
            mode["gate"].set()

            while True:
                room_a, room_b = await room_info(context, first_room), await room_info(context, other_room)
                finished = [*room_a["submissions"], *room_b["submissions"]]
                assert not any(item["state"] == "failed" for item in finished), finished
                if all(item["state"] == "completed" for item in finished):
                    break
                await asyncio.sleep(0.025)
            stale = await gateway.post(url, json=body, headers={"x-api-key": origin.credential()})
            assert stale.status_code == 403
            await send(context, first_room, next_text)
            while True:
                next_ = (await room_info(context, first_room))["submissions"][-1]
                assert next_["state"] != "failed", next_
                if next_["state"] == "completed":
                    break
                await asyncio.sleep(0.025)
            assert next_["session_id"] == first["session_id"] and next_["response_message_id"]

            calls = list(await db.scalars(select(LLMCall).where(LLMCall.agent_id == agent.id)))
            assert len(calls) == len(requests) == 6
            session = await db.get(DeepSession, origin.session_id, populate_existing=True)
            assert session is not None and session.native_history is not None
            assert first_text not in session.native_history and next_text not in session.native_history
            tape = ClaudeSession.from_deep_history(get_encryption_service().decrypt(session.native_history), session.id)
            assert first_text in tape.transcript and next_text in tape.transcript
            with pytest.raises(ValueError, match="does not belong"):
                ClaudeSession.from_deep_history(tape.deep_history(session.id), other_origin.session_id)
            for item, text in zip((first, next_, other), (first_text, next_text, other_text), strict=True):
                identifier, session_id = UUID(item["id"]), UUID(item["session_id"])
                subset = [call for call in calls if call.deep_submission_id == identifier]
                assert len(subset) == 2
                for call in subset:
                    assert call.deep_session_id == session_id and call.agent_run_id == identifier
                    assert call.correlation_ref == f"deep:{session_id}:submission:{identifier}"
                    assert call.requester_user_id == context["user_id"] and call.purpose == "conversation.deep"
                    assert call.work_id is None and call.work_attempt_id is None and call.conversation_round_id is None
                    wire = json.dumps(call.request_messages)
                    assert text in wire
                    assert (other_text in wire) is (text == other_text)
                    assert (next_text in wire) is (text == next_text)
                    assert (first_text in wire) is (text != other_text)
            projected = await llm_call_service.serialize_calls(await llm_call_service.list_calls(deep_room_id=first_room))
            assert {str(row.deep_submission_id) for row in projected} == {first["id"], next_["id"]}
            assert all(row.deep_room_id == first_room for row in projected)
            assert all(item["response_message_id"] for item in finished)
            assert list(workspace.iterdir()) == []

            interrupted_text = "Synthetic Deep turn interrupted while the provider is active"
            mode["gate"] = asyncio.Event()
            await send(context, first_room, interrupted_text)
            interrupted = (await room_info(context, first_room))["submissions"][-1]
            interrupt_id = UUID(interrupted["id"])
            while len(requests) < 7:
                await asyncio.sleep(0.015)
            interrupt_origin = await admitted(interrupted)
            stopped = await context["client"].post(
                f"/api/chat/rooms/{first_room}/deep/{interrupt_id}/stop", headers=context["headers"],
            )
            assert stopped.status_code == 204
            rejected = await gateway.post(url, json=body, headers={"x-api-key": interrupt_origin.credential()})
            assert rejected.status_code == 403
            while True:
                interrupted = (await room_info(context, first_room))["submissions"][-1]
                if interrupted["state"] == "interrupted":
                    break
                assert interrupted["state"] == "running", interrupted
                await asyncio.sleep(0.025)
            assert not interrupted["response_message_id"]
            interrupt_call = await db.scalar(select(LLMCall).where(LLMCall.deep_submission_id == interrupt_id))
            assert interrupt_call is not None and interrupt_call.agent_run_id == interrupt_id
            assert interrupt_call.deep_session_id == session.id and interrupted_text in json.dumps(interrupt_call.request_messages)
            assert len(requests) == 7
            await db.refresh(session)
            assert ClaudeSession.from_deep_history(
                get_encryption_service().decrypt(session.native_history), session.id,
            ) == tape
            assert list(workspace.iterdir()) == []

            mode["gate"].set()
            response = await context["client"].post(
                f"/api/chat/rooms/{first_room}/deep/{first['id']}/fork", headers=context["headers"],
            )
            assert response.status_code == 201, response.text
            branch_room = UUID(response.json()["id"])
            assert branch_room not in {first_room, other_room}
            branch = await room_info(context, branch_room)
            assert branch["enabled"]
            [copied] = branch["submissions"]
            assert copied["state"] == "completed" and copied["response_message_id"] != first["response_message_id"]
            copied_messages = await context["client"].get(f"/api/chat/rooms/{branch_room}/messages", headers=context["headers"])
            assert copied_messages.status_code == 200
            [copied_reply] = [message for message in copied_messages.json()["items"] if message["direction"] == "outbound"]
            assert copied_reply["deep_submission_id"] == copied["id"] and copied_reply["deep_can_fork"]
            denied = await context["client"].post(
                f"/api/chat/rooms/{other_room}/deep/{first['id']}/fork", headers=context["headers"],
            )
            assert denied.status_code == 404, denied.text

            branch_text = "Synthetic follow-up only in the fork"
            await send(context, branch_room, branch_text)
            while True:
                following = (await room_info(context, branch_room))["submissions"][-1]
                if following["state"] == "completed":
                    break
                assert following["state"] in {"running", "queued"}, following
                await asyncio.sleep(0.025)
            branch_wire = json.dumps(requests[-1])
            assert branch_text in branch_wire and first_text in branch_wire
            assert next_text not in branch_wire and interrupted_text not in branch_wire
            branch_session = await db.get(DeepSession, UUID(copied["session_id"]))
            assert branch_session is not None and branch_session.native_history is not None
            branch_tape = ClaudeSession.from_deep_history(
                get_encryption_service().decrypt(branch_session.native_history), branch_session.id,
            )
            assert branch_tape.id != tape.id
            await db.refresh(session)
            assert ClaudeSession.from_deep_history(
                get_encryption_service().decrypt(session.native_history), session.id,
            ) == tape

            # A copied reply without its own native checkpoint remains a valid fork point.
            legacy = await context["client"].post(
                f"/api/chat/rooms/{branch_room}/deep/{copied['id']}/fork", headers=context["headers"],
            )
            assert legacy.status_code == 201, legacy.text
            legacy_room = UUID(legacy.json()["id"])
            legacy_text = "Synthetic follow-up using copied Chat history"
            await send(context, legacy_room, legacy_text)
            while True:
                following = (await room_info(context, legacy_room))["submissions"][-1]
                if following["state"] == "completed":
                    break
                assert following["state"] in {"running", "queued"}, following
                await asyncio.sleep(0.025)
            legacy_wire = json.dumps(requests[-1])
            assert legacy_text in legacy_wire and first_text in legacy_wire
            assert branch_text not in legacy_wire and next_text not in legacy_wire
        finally:
            mode["gate"].set()
            await deep.stop_deep()


@pytest.mark.asyncio
async def test_claude_deep_redirects_an_active_turn(attachment_context, runtime, monkeypatch, tmp_path):
    db, model, requests, mode = runtime
    context = attachment_context
    room = context["room_id"]
    agent = await db.get(Agent, context["agent_id"])
    assert agent is not None
    profile = LlmProfile(label="Synthetic redirect profile", text_standard_llm_id=model.id)
    db.add(profile)
    await db.flush()
    agent.agent_driver, agent.profile_id = "claude_embedded", profile.id
    await db.commit()
    monkeypatch.setattr(claude_driver, "CLAUDE_WORKSPACE_ROOT", tmp_path / "claude")
    monkeypatch.setattr(deep, "_HEARTBEAT_SECONDS", 0.05)
    gate = asyncio.Event()
    mode.update(concurrent=True, partial_gate=gate)
    first_text = "Synthetic instruction that Claude is already processing"
    redirected_text = "Synthetic replacement instruction"
    next_text = "Synthetic input sent after the redirect reply"

    async with _gateway(monkeypatch), asyncio.timeout(35):
        await deep.start_deep()
        try:
            await send(context, room, f"@deep {first_text}")
            while not requests:
                await asyncio.sleep(0.015)
            [active] = (await room_info(context, room))["submissions"]
            assert active["can_steer"]
            mode.pop("partial_gate")
            await send(context, room, f"@steer {redirected_text}")
            while True:
                original, redirect = (await room_info(context, room))["submissions"]
                if redirect["state"] == "completed":
                    break
                assert original["state"] in {"running", "interrupted"}, original
                assert redirect["state"] in {"queued", "running"}, redirect
                await asyncio.sleep(0.025)
            assert original["state"] == "interrupted" and not original["response_message_id"]
            assert original["session_id"] == redirect["session_id"]
            assert redirect["response_message_id"] and not redirect["can_steer"]
            assert len(requests) == 2
            wire = json.dumps(requests[1])
            assert redirected_text in wire and "@steer" not in wire
            assert first_text in wire
            await send(context, room, next_text)
            while True:
                following = (await room_info(context, room))["submissions"][-1]
                if following["state"] == "completed":
                    break
                assert following["state"] in {"queued", "running"}, following
                await asyncio.sleep(0.025)
            assert len(requests) == 3 and next_text in json.dumps(requests[-1])
            fork = await context["client"].post(
                f"/api/chat/rooms/{room}/deep/{redirect['id']}/fork", headers=context["headers"],
            )
            assert fork.status_code == 201, fork.text
            history = await context["client"].get(
                f"/api/chat/rooms/{fork.json()['id']}/messages", headers=context["headers"],
            )
            assert history.status_code == 200
            texts = [message["text"] for message in history.json()["items"]]
            assert first_text in " ".join(texts) and redirected_text in " ".join(texts) and next_text not in texts
        finally:
            gate.set()
            await deep.stop_deep()
