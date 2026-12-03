"""Exercise the complete Administration/Voice retirement on isolated PostgreSQL."""

import json
import subprocess
from datetime import datetime, timedelta, timezone
from uuid import uuid4

import pytest
from sqlalchemy import select, text

from app.agent import Agent, Title
from app.connection import Connection, ConnectionFunctionState, ConnectionParam, ServiceFunctionState
from app.services.authorization_models import ActionAuthorization
from app.services.contracts import MANAGEMENT_SCOPE_PARAM, VOICE_AUTO_ANSWER_PARAM
from app.services.models import Service
from core.database import NativePostgresError, run_postgres_command
from core.dbadmin import DbAdminReconciler, DbAdminRegistry
from core.native_runtime import RuntimeFeature, runtime_binary
from core.user import UserModel
from modules import load_dbadmin_contributions

_KEY = "app.services.merge_builtin_services"
_CHAIN = (_KEY, "app.services.merge_conversation_into_chat", "app.services.rename_chat_tools", "app.services.rename_domain_tools")
_MEDIA = "app.services.merge_media_and_search"


@pytest.fixture
def reconcile():
    binary = runtime_binary(RuntimeFeature.NATIVE_DBADMIN_CATALOGUES)
    assert binary is not None
    registry = DbAdminRegistry()
    load_dbadmin_contributions(registry)
    planned = {item.key: item for item in registry.reconcilers}
    assert tuple(key for key in planned if key in _CHAIN) == _CHAIN
    assert all(not isinstance(planned[key], DbAdminReconciler) for key in _CHAIN)

    async def run():
        response = await run_postgres_command(binary, "dbadmin-run-native-data", {"key": _KEY}, timeout=30)
        assert json.loads(response) == {"kind": "reconciler"}

    return run


def test_standalone_graph_includes_the_complete_builtin_retirement_chain_and_media():
    binary = runtime_binary(RuntimeFeature.NATIVE_DBADMIN_CATALOGUES)
    assert binary is not None
    result = subprocess.run([binary, "dbadmin-data-catalogue"], capture_output=True, check=True, timeout=15)
    nodes = {entry["contribution"]["key"]: entry for entry in json.loads(result.stdout)}
    pending = [*_CHAIN, _MEDIA]
    seen = set()
    while pending:
        key = pending.pop()
        if key in seen:
            continue
        seen.add(key)
        node = nodes[key]
        assert node.get("standalone_bootstrap", True), key
        pending.extend(node["contribution"]["depends_on"])


async def _accounts(session, *, archived=False, conversation=False):
    suffix = uuid4().hex[:12]
    owner = UserModel(email=f"builtin-retirement-{suffix}@example.test", hashed_password="synthetic", is_active=True)
    title = Title(label="Synthetic Service retirement", gender="X")
    sources = [Service(code=code, label=f"Synthetic {code}") for code in ("platform_admin", "voice")]
    if conversation:
        sources.append(Service(code="conversation", label="Synthetic Conversation"))
    session.add_all((owner, title, *sources))
    await session.flush()
    agents = [Agent(user_id=owner.id, title_id=title.id, code=f"retire-{suffix}-{index}", first_name="Synthetic",
                    last_name="Actor", deleted_at=datetime.now(timezone.utc) if index == 2 else None)
              for index in range(3 if archived else 1)]
    session.add_all(agents)
    await session.flush()
    services = {row.code: row for row in await session.scalars(select(Service).where(
        Service.code.in_(("galaris", "service", "chat", "conversation", "platform_admin", "voice")),
    ))}
    accounts = {}
    for code, service in services.items():
        rows = [Connection(service_id=service.id, agent_id=agent.id, active=index == 0 or code == "voice" and index == 2)
                for index, agent in enumerate(agents) if index != 2 or code in ("galaris", "platform_admin", "voice")]
        session.add_all(rows)
        accounts[code] = rows
    await session.flush()
    return owner, services, agents, accounts


def _action(owner, account, name, status="completed", *, kind="tool"):
    return ActionAuthorization(
        operation_key=f"synthetic-{uuid4().hex}", agent_id=account.agent_id, approver_user_id=owner.id,
        service_id=None, connection_id=account.id, source="mcp", capability_kind=kind, capability_name=name,
        runtime="internal", context_key="principal:synthetic", fingerprint="synthetic-fingerprint",
        configuration_fingerprint="synthetic-configuration", mode="ask", status=status,
        policy_source="tool", policy_version=1, preview="Synthetic action",
        encrypted_receipt="synthetic-receipt" if status == "completed" else None,
    )


async def _snapshot(session):
    rows = []
    for model in (Service, Connection, ConnectionParam, ServiceFunctionState, ConnectionFunctionState, ActionAuthorization):
        rows.append([tuple(row) for row in await session.execute(select(*model.__table__.columns).order_by(model.id))])
    return rows


@pytest.mark.asyncio
async def test_native_builtin_retirement_preserves_scopes_audit_and_legacy_effective_decisions(committed_database, reconcile):
    async with committed_database.begin() as session:
        owner, services, agents, accounts = await _accounts(session, archived=True, conversation=True)
        admin, inactive_admin, _ = accounts["platform_admin"]
        voice, _, _ = accounts["voice"]
        galaris, _, archived_galaris = accounts["galaris"]
        conversation, inactive_conversation = accounts["conversation"]
        service, _ = accounts["service"]
        scope = ConnectionParam(connection_id=admin.id, param_name=MANAGEMENT_SCOPE_PARAM, param_value="all")
        archived_scope = ConnectionParam(connection_id=archived_galaris.id, param_name=MANAGEMENT_SCOPE_PARAM, param_value="usage")
        retained_scope = ConnectionParam(connection_id=service.id, param_name=MANAGEMENT_SCOPE_PARAM, param_value=None)
        vacant_scope = ConnectionParam(connection_id=inactive_admin.id, param_name=MANAGEMENT_SCOPE_PARAM, param_value=None)
        inherited = ServiceFunctionState(service_id=admin.service_id, function_name="llm_call", state="disabled", enabled=False)
        mapped = ConnectionFunctionState(connection_id=voice.id, function_name="voice_call_stop", state="ask", enabled=False)
        retained = ConnectionFunctionState(connection_id=conversation.id, function_name="voice_call_stop", state="ask", enabled=False)
        completed = _action(owner, admin, "llm_call", kind="resource")
        expired = _action(owner, voice, "voice_call_start", "approved")
        expired.expires_at = datetime.now(timezone.utc) - timedelta(minutes=5)
        session.add_all((scope, archived_scope, retained_scope, vacant_scope, inherited, mapped, retained, completed, expired))
        await session.flush()
        source_services = [services[code].id for code in ("platform_admin", "voice")]
        source_accounts = [row.id for code in ("platform_admin", "voice") for row in accounts[code]]
        service_id, service_account = service.service_id, service.id
        galaris_id, galaris_account = galaris.service_id, galaris.id
        conversation_id = conversation.service_id
        tracked = (conversation.id, inactive_conversation.id, agents[2].id)
        receipts = (completed.id, expired.id)
        scope_ids = (retained_scope.id, archived_scope.id, scope.id)
        retained_policy_id = retained.id

    await reconcile()
    async with committed_database() as session:
        assert [await session.get(Service, key) for key in source_services] == [None] * 2
        assert [await session.get(Connection, key) for key in source_accounts] == [None] * 6
        assert (await session.get(ConnectionParam, scope_ids[0])).param_value == "all"
        assert (await session.get(ConnectionParam, scope_ids[0])).connection_id == service_account
        assert await session.get(ConnectionParam, scope_ids[2]) is None
        archived_scope = await session.get(ConnectionParam, scope_ids[1])
        archived_services = await session.get(Connection, archived_scope.connection_id)
        assert (archived_scope.param_value, archived_services.service_id, archived_services.agent_id, archived_services.active) == (
            "usage", service_id, tracked[2], False,
        )
        assert (await session.get(ConnectionFunctionState, retained_policy_id)).state == "ask"
        assert await session.scalar(select(ServiceFunctionState.state).where(
            ServiceFunctionState.service_id == galaris_id, ServiceFunctionState.function_name == "llm_call",
        )) == "disabled"
        voice_policies = (await session.execute(select(ConnectionFunctionState.connection_id, ConnectionFunctionState.state)
            .where(ConnectionFunctionState.connection_id.in_(tracked[:2]), ConnectionFunctionState.function_name == "voice_call_start"))).all()
        assert dict(voice_policies) == {tracked[0]: "ask", tracked[1]: "disabled"}
        enabled_voice_targets = (await session.execute(select(Connection.agent_id, Connection.active, ConnectionParam.param_value)
            .join(ConnectionParam).where(Connection.service_id == conversation_id,
                ConnectionParam.param_name == VOICE_AUTO_ANSWER_PARAM).order_by(Connection.agent_id))).all()
        assert len(enabled_voice_targets) == 2
        assert enabled_voice_targets[1] == (tracked[2], False, "true")
        assert enabled_voice_targets[0][1:] == (True, "true")
        history = [await session.get(ActionAuthorization, key) for key in receipts]
        assert [(row.service_id, row.connection_id, row.status, row.capability_kind, row.encrypted_receipt) for row in history] == [
            (galaris_id, galaris_account, "completed", "resource", "synthetic-receipt"),
            (conversation_id, tracked[0], "approved", "tool", None),
        ]
        assert all(row.fingerprint == "synthetic-fingerprint" for row in history)
        snapshot = await _snapshot(session)

    await reconcile()
    async with committed_database() as session:
        assert await _snapshot(session) == snapshot


@pytest.mark.asyncio
@pytest.mark.parametrize(("obstacle", "message"), [
    ("scope-conflict", "Conflicting Galaris and Services management scopes"),
    ("scope-activation", "Conflicting Galaris and Services activation"),
    ("unknown-param", "connection parameter requires an explicit destination"),
    ("dependent", "connection_oauth still references the retired Service"),
    ("pending", "an action authorization is still in progress"),
    ("unmapped-history", "an unknown action authorization needs an explicit destination"),
    ("conflicting-policy", "conflicting policies for voice_call_stop"),
    ("custom", "custom Service settings require an explicit destination"),
])
async def test_native_builtin_retirement_rolls_back_both_sources_and_management_scope(committed_database, reconcile, obstacle, message):
    async with committed_database.begin() as session:
        owner, services, _, accounts = await _accounts(session)
        [admin], [voice], [galaris], [destination], [chat] = (accounts[code] for code in ("platform_admin", "voice", "galaris", "service", "chat"))
        session.add(ConnectionParam(connection_id=admin.id, param_name=MANAGEMENT_SCOPE_PARAM, param_value="all"))
        if obstacle == "scope-conflict":
            session.add(ConnectionParam(connection_id=destination.id, param_name=MANAGEMENT_SCOPE_PARAM, param_value="usage"))
        elif obstacle == "scope-activation":
            destination.active = False
        elif obstacle == "unknown-param":
            session.add(ConnectionParam(connection_id=voice.id, param_name="unmapped", param_value="synthetic"))
        elif obstacle == "dependent":
            await session.execute(text('INSERT INTO connection_oauth (connection_id, "grant") VALUES (:id, :proof)'),
                                  {"id": voice.id, "proof": "synthetic-grant"})
        elif obstacle == "pending":
            session.add(_action(owner, voice, "voice_call_stop", "pending"))
        elif obstacle == "unmapped-history":
            session.add(_action(owner, voice, "unmapped_tool"))
        elif obstacle == "custom":
            services["voice"].conversation_tools = {"synthetic": ["not_owned_by_the_transfer"]}
        else:
            session.add(ConnectionFunctionState(connection_id=chat.id, function_name="voice_call_stop", state="disabled", enabled=False))
        await session.flush()
        snapshot = await _snapshot(session)
        voice_id = voice.id

    with pytest.raises(NativePostgresError, match=message):
        await reconcile()
    async with committed_database() as session:
        assert await _snapshot(session) == snapshot
        if obstacle == "dependent":
            assert await session.scalar(text('SELECT "grant" FROM connection_oauth WHERE connection_id = :id'),
                                        {"id": voice_id}) == "synthetic-grant"
