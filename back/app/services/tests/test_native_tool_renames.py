"""Reconcile former tool names using the compiled DbAdmin graph on PostgreSQL."""

import json
from datetime import datetime, timedelta, timezone
from pathlib import Path
from uuid import uuid4

import pytest
from sqlalchemy import select

from app.agent import Agent, Title
from app.connection import Connection, ConnectionFunctionState, ConnectionParam, ServiceFunctionState
from app.services.authorization_models import ActionAuthorization
from app.services.models import Service
from app.services.tool_rename_catalog import render_tool_rename_catalog
from core.database import NativePostgresError, run_postgres_command
from core.dbadmin import DbAdminReconciler, DbAdminRegistry
from core.native_runtime import RuntimeFeature, runtime_binary
from core.params import Param, Params
from core.user import UserModel
from modules import load_dbadmin_contributions


_CHAT = "app.services.rename_chat_tools"
_DOMAINS = "app.services.rename_domain_tools"


def test_packaged_compatibility_names_match_the_existing_tool_policy():
    packaged = Path(__file__).parents[1] / "tool_rename_catalog.json"
    assert packaged.read_text(encoding="utf-8") == render_tool_rename_catalog()


@pytest.fixture
def reconcile():
    binary = runtime_binary(RuntimeFeature.NATIVE_DBADMIN_CATALOGUES)
    assert binary is not None
    registry = DbAdminRegistry()
    load_dbadmin_contributions(registry)
    nodes = {item.key: item for item in registry.reconcilers}
    keys = list(nodes)
    assert keys.index("app.services.merge_conversation_into_chat") < keys.index(_CHAT) < keys.index(_DOMAINS)
    assert not isinstance(nodes[_CHAT], DbAdminReconciler)
    assert not isinstance(nodes[_DOMAINS], DbAdminReconciler)

    async def run(key):
        response = await run_postgres_command(binary, "dbadmin-run-native-data", {"key": key}, timeout=15)
        assert json.loads(response) == {"kind": "reconciler"}

    return run


async def _accounts(session, *codes):
    unique = uuid4().hex[:12]
    owner = UserModel(email=f"tool-rename-{unique}@example.test", hashed_password="synthetic", is_active=True)
    title = Title(label="Synthetic tool rename", gender="X")
    session.add_all((owner, title))
    await session.flush()
    agents = [
        Agent(user_id=owner.id, title_id=title.id, code=f"rename-{unique}-{index}", first_name="Synthetic",
              last_name="Actor", deleted_at=datetime.now(timezone.utc) if index else None)
        for index in range(2)
    ]
    session.add_all(agents)
    await session.flush()
    output = {}
    for code in codes:
        service = await session.scalar(select(Service).where(Service.code == code))
        assert service is not None
        connections = [Connection(service_id=service.id, agent_id=agent.id, active=index == 0)
                       for index, agent in enumerate(agents)]
        session.add_all(connections)
        await session.flush()
        output[code] = (service, *connections)
    return owner, output


def _approval(owner, account, name, status, *, connection_only=False, kind="tool"):
    return ActionAuthorization(
        operation_key=f"synthetic-{uuid4().hex}", agent_id=account.agent_id, approver_user_id=owner.id,
        service_id=None if connection_only else account.service_id, connection_id=account.id, source="mcp",
        capability_kind=kind, capability_name=name, runtime="internal", context_key="principal:synthetic",
        fingerprint="synthetic-fingerprint", configuration_fingerprint="synthetic-configuration", mode="ask",
        policy_source="tool", status=status, policy_version=1, preview="Synthetic action",
        encrypted_receipt="synthetic-receipt" if status == "completed" else None,
        encrypted_arguments="synthetic-encrypted-arguments",
        notification_due_at=datetime.now(timezone.utc) + timedelta(minutes=1),
    )


async def _policy_snapshot(session):
    snapshots = []
    for model, owner in (
        (ServiceFunctionState, ServiceFunctionState.service_id),
        (ConnectionFunctionState, ConnectionFunctionState.connection_id),
    ):
        rows = await session.execute(
            select(model.id, owner, model.capability_kind, model.function_name, model.state, model.enabled)
            .order_by(model.id),
        )
        snapshots.append([tuple(row) for row in rows])
    return tuple(snapshots)


@pytest.mark.asyncio
async def test_native_chat_rename_carries_exact_policies_and_never_replays_an_approved_name(
    committed_database, reconcile,
):
    async with committed_database.begin() as session:
        owner, accounts = await _accounts(session, "chat", "process")
        chat, first, archived = accounts["chat"]
        _, process, _ = accounts["process"]
        moved = ServiceFunctionState(service_id=chat.id, function_name="repository_show", state=None, enabled=False)
        canonical = ConnectionFunctionState(connection_id=archived.id, function_name="chat_choice_resolve",
                                            state="ask", enabled=False)
        duplicate = ConnectionFunctionState(connection_id=archived.id, function_name="conversation_choice_resolve",
                                            state="ask", enabled=False)
        resource = ServiceFunctionState(service_id=chat.id, function_name="repository_show", capability_kind="resource",
                                        state="enabled", enabled=True)
        completed = _approval(owner, first, "repository_show", "completed")
        pending = _approval(owner, first, "repository_show", "pending", connection_only=True)
        approved = _approval(owner, archived, "conversation_choice_resolve", "approved")
        other_kind = _approval(owner, first, "repository_show", "approved", kind="resource")
        other_service = _approval(owner, process, "repository_show", "approved")
        credential = ConnectionParam(connection_id=first.id, param_name="synthetic-secret", param_value="synthetic-opaque")
        session.add_all((moved, canonical, duplicate, resource, completed, pending, approved, other_kind, other_service, credential))
        await session.flush()
        moved_id, canonical_id, duplicate_id, resource_id, credential_id = (
            moved.id, canonical.id, duplicate.id, resource.id, credential.id,
        )
        approval_ids = [item.id for item in (completed, pending, approved, other_kind, other_service)]

    await reconcile(_CHAT)
    async with committed_database() as session:
        assert (await session.get(ServiceFunctionState, moved_id)).function_name == "chat_repository_show"
        assert (await session.get(ServiceFunctionState, moved_id)).enabled is False
        assert (await session.get(ServiceFunctionState, resource_id)).function_name == "repository_show"
        assert (await session.get(ConnectionFunctionState, canonical_id)).state == "ask"
        assert await session.get(ConnectionFunctionState, duplicate_id) is None
        assert (await session.get(ConnectionParam, credential_id)).param_value == "synthetic-opaque"
        approvals = [await session.get(ActionAuthorization, key) for key in approval_ids]
        assert [approval.status for approval in approvals] == [
            "completed", "invalidated", "invalidated", "approved", "approved",
        ]
        assert approvals[0].capability_name == "repository_show"
        assert approvals[0].encrypted_receipt == "synthetic-receipt"
        for approval in approvals[1:3]:
            assert approval.encrypted_arguments is None and approval.notification_due_at is None
            assert approval.wake_due_at == approval.finished_at and approval.finished_at is not None
        snapshot = await _policy_snapshot(session)
        due_times = [item.wake_due_at for item in approvals]

    await reconcile(_CHAT)
    async with committed_database() as session:
        assert await _policy_snapshot(session) == snapshot
        assert [(await session.get(ActionAuthorization, key)).wake_due_at for key in approval_ids] == due_times


@pytest.mark.asyncio
async def test_native_domain_renames_preserve_restrictive_task_policies_and_new_approvals(
    committed_database, reconcile,
):
    async with committed_database.begin() as session:
        owner, accounts = await _accounts(session, "service", "process", "task")
        service, _, _ = accounts["service"]
        process, _, _ = accounts["process"]
        task, first, second = accounts["task"]
        marker = await session.get(Param, Params.TASK_RUN_POLICIES_MERGED)
        assert marker is not None
        marker.value = None
        current = ConnectionFunctionState(connection_id=first.id, function_name="task_run", state="enabled", enabled=True)
        old_get = ServiceFunctionState(service_id=task.id, function_name="task_status", state="disabled", enabled=False)
        session.add_all([
            ServiceFunctionState(service_id=service.id, function_name="service_admin_connection_list", state="ask", enabled=False),
            ServiceFunctionState(service_id=process.id, function_name="conversation_process_start", state="disabled", enabled=False),
            current, old_get,
            ConnectionFunctionState(connection_id=first.id, function_name="task_get", state="enabled", enabled=True),
            ConnectionFunctionState(connection_id=second.id, function_name="conversation_task_submit", state="disabled", enabled=False),
            ConnectionFunctionState(connection_id=second.id, function_name="task_stop_conversation", state="enabled", enabled=True),
            ServiceFunctionState(service_id=task.id, function_name="task_stop", state="enabled", enabled=True),
        ])
        old = [_approval(owner, first, name, "approved")
               for name in ("task_run", "task_status", "task_stop", "conversation_task_submit")]
        session.add_all(old)
        await session.flush()
        current_id, old_get_id, owners, old_ids = current.id, old_get.id, (owner.id, first.id), [item.id for item in old]
        dependency_ids = (service.id, process.id, task.id, first.id, second.id)

    await reconcile(_DOMAINS)
    async with committed_database.begin() as session:
        service_id, process_id, task_id, first_id, second_id = dependency_ids
        global_rows = await session.execute(select(ServiceFunctionState.function_name, ServiceFunctionState.state)
            .where(ServiceFunctionState.service_id.in_((service_id, process_id, task_id))))
        globals_ = {name: state for name, state in global_rows}
        assert {k: globals_[k] for k in ("service_connection_list", "process_start_conversation", "task_get", "task_cancel")} == {
            "service_connection_list": "ask", "process_start_conversation": "disabled", "task_get": "disabled",
            "task_cancel": "ask",
        }
        assert await session.get(ServiceFunctionState, old_get_id) is None
        locals_ = {(owner, name): state for owner, name, state in await session.execute(
            select(ConnectionFunctionState.connection_id, ConnectionFunctionState.function_name, ConnectionFunctionState.state)
            .where(ConnectionFunctionState.connection_id.in_((first_id, second_id))))}
        assert locals_ == {
            (first_id, "task_run"): "ask", (first_id, "task_get"): "disabled",
            (second_id, "task_run"): "disabled", (second_id, "task_cancel"): "enabled",
        }
        assert (await session.get(Param, Params.TASK_RUN_POLICIES_MERGED)).value == "true"
        assert [(await session.get(ActionAuthorization, key)).status for key in old_ids] == ["invalidated"] * len(old_ids)
        grant = await session.get(ConnectionFunctionState, current_id)
        grant.state, grant.enabled = "enabled", True
        later = _approval(await session.get(UserModel, owners[0]), await session.get(Connection, owners[1]), "task_run", "approved")
        session.add(later)
        await session.flush()
        later_id = later.id

    await reconcile(_DOMAINS)
    async with committed_database() as session:
        assert (await session.get(ConnectionFunctionState, current_id)).state == "enabled"
        assert (await session.get(ActionAuthorization, later_id)).status == "approved"


@pytest.mark.asyncio
async def test_conflicting_native_tool_rename_rolls_back_earlier_writes(committed_database, reconcile):
    async with committed_database.begin() as session:
        owner, accounts = await _accounts(session, "chat")
        chat, first, _ = accounts["chat"]
        approval = _approval(owner, first, "repository_show", "approved")
        session.add_all([
            ServiceFunctionState(service_id=chat.id, function_name="repository_show", enabled=False),
            ConnectionFunctionState(connection_id=first.id, function_name="conversation_round_get", enabled=False),
            ConnectionFunctionState(connection_id=first.id, function_name="chat_round_get", enabled=True),
            approval,
        ])
        await session.flush()
        snapshot, approval_id = await _policy_snapshot(session), approval.id

    with pytest.raises(NativePostgresError, match="Conflicting connection_function_state policies"):
        await reconcile(_CHAT)
    async with committed_database() as session:
        assert await _policy_snapshot(session) == snapshot
        remains = await session.get(ActionAuthorization, approval_id)
        assert remains.status == "approved" and remains.encrypted_arguments == "synthetic-encrypted-arguments"
