"""Exercise the compiled Conversation → Chat migration on persisted legacy rows."""

import json
from datetime import datetime, timedelta, timezone
from uuid import uuid4

import pytest
from sqlalchemy import select, text

from app.agent import Agent, Title
from app.connection import Connection, ConnectionFunctionState, ConnectionParam, ServiceFunctionState
from app.services.authorization_models import ActionAuthorization
from app.services.contracts import CHAT_CHANNEL_PARAM, VOICE_AUTO_ANSWER_PARAM
from app.services.models import Service
from core.database import NativePostgresError, run_postgres_command
from core.dbadmin import DbAdminReconciler, DbAdminRegistry
from core.native_runtime import RuntimeFeature, runtime_binary
from core.user import UserModel
from modules import load_dbadmin_contributions


_KEY = "app.services.merge_conversation_into_chat"


@pytest.fixture
def reconcile():
    binary = runtime_binary(RuntimeFeature.NATIVE_DBADMIN_CATALOGUES)
    assert binary is not None
    registry = DbAdminRegistry()
    load_dbadmin_contributions(registry)
    nodes = {item.key: item for item in registry.reconcilers}
    order = list(nodes)
    assert not isinstance(nodes[_KEY], DbAdminReconciler)
    assert order.index("app.services.merge_builtin_services") < order.index(_KEY)
    assert order.index("app.services.galaris_function_policies") < order.index(_KEY)
    assert order.index(_KEY) < order.index("app.services.rename_chat_tools")

    async def run():
        response = await run_postgres_command(binary, "dbadmin-run-native-data", {"key": _KEY}, timeout=30)
        assert json.loads(response) == {"kind": "reconciler"}

    return run


async def _services(session, *, archived_and_unlinked=False):
    suffix = uuid4().hex[:12]
    owner = UserModel(email=f"merge-{suffix}@example.test", hashed_password="synthetic", is_active=True)
    title = Title(label="Synthetic Conversation merge", gender="X")
    source = Service(code="conversation", label="Synthetic Conversation", conversation_tools={"unused": []})
    chat = await session.scalar(select(Service).where(Service.code == "chat"))
    assert chat is not None
    session.add_all((owner, title, source))
    await session.flush()
    agents = [Agent(user_id=owner.id, title_id=title.id, code=f"merge-{suffix}-{index}", first_name="Synthetic",
                    last_name="Actor", deleted_at=datetime.now(timezone.utc) if index == 2 else None)
              for index in range(4 if archived_and_unlinked else 1)]
    session.add_all(agents)
    await session.flush()
    origins = [Connection(service_id=source.id, agent_id=agent.id, active=index in (0, 2))
               for index, agent in enumerate(agents[:3])]
    existing = [Connection(service_id=chat.id, agent_id=agent.id, active=index != 0)
                for index, agent in enumerate(agents) if index != 2]
    session.add_all((*origins, *existing))
    await session.flush()
    return owner, source, chat, agents, origins, existing


def _authorization(owner, origin, status, *, pointer="both", agent=None, expiry=None):
    return ActionAuthorization(
        operation_key=f"synthetic-{uuid4().hex}", agent_id=origin.agent_id if agent is None else agent,
        approver_user_id=owner.id, service_id=None if pointer == "connection" else origin.service_id,
        connection_id=None if pointer == "service" else origin.id, source="mcp",
        capability_kind="tool", capability_name="voice_call_stop", runtime="internal",
        context_key="principal:synthetic", fingerprint="synthetic-fingerprint",
        configuration_fingerprint="synthetic-configuration", mode="ask", status=status,
        policy_source="tool", policy_version=1, preview="Synthetic action", expires_at=expiry,
        encrypted_receipt="synthetic-receipt" if status == "completed" else None,
    )


async def _snapshot(session, chat):
    result = []
    for model, predicate in (
        (Connection, Connection.service_id == chat),
        (ConnectionParam, ConnectionParam.connection_id.in_(select(Connection.id).where(Connection.service_id == chat))),
        (ConnectionFunctionState, ConnectionFunctionState.connection_id.in_(select(Connection.id).where(Connection.service_id == chat))),
        (ServiceFunctionState, ServiceFunctionState.service_id == chat),
        (ActionAuthorization, ActionAuthorization.service_id == chat),
    ):
        rows = await session.execute(select(*model.__table__.columns).where(predicate).order_by(model.id))
        result.append([tuple(row) for row in rows])
    return result


@pytest.mark.asyncio
async def test_native_conversation_merge_keeps_chat_identity_history_and_the_prior_reachable_tools(
    committed_database, reconcile,
):
    async with committed_database.begin() as session:
        owner, source, chat, agents, origins, existing = await _services(session, archived_and_unlinked=True)
        origin, inactive, archived = origins
        target, inactive_target, unlinked_target = existing
        stored = [ConnectionParam(connection_id=row.id, param_name=VOICE_AUTO_ANSWER_PARAM, param_value="true")
                  for row in origins]
        custom = ConnectionParam(connection_id=target.id, param_name="synthetic-credential", param_value="opaque-value")
        intentional_transport = ConnectionParam(connection_id=inactive_target.id, param_name=CHAT_CHANNEL_PARAM, param_value="true")
        global_policy = ServiceFunctionState(service_id=chat.id, function_name="conversation_round_get", enabled=False, state=None)
        same_policy = ServiceFunctionState(service_id=source.id, function_name="conversation_round_get", enabled=False, state="disabled")
        explicit = ConnectionFunctionState(connection_id=target.id, function_name="voice_call_stop", enabled=False, state="ask")
        same_explicit = ConnectionFunctionState(connection_id=origin.id, function_name="voice_call_stop", enabled=False, state="ask")
        unapplied = ConnectionFunctionState(connection_id=inactive.id, function_name="voice_call_stop", enabled=True, state="enabled")
        resource = ConnectionFunctionState(connection_id=inactive_target.id, function_name="voice_call_stop", enabled=True,
                                            state="enabled", capability_kind="resource")
        completed = _authorization(owner, origin, "completed", pointer="connection")
        expired = _authorization(owner, inactive, "approved", expiry=datetime.now(timezone.utc) - timedelta(minutes=5))
        archived_history = _authorization(owner, archived, "completed", pointer="service", agent=agents[2].id)
        session.add_all((*stored, custom, intentional_transport, global_policy, same_policy, explicit, same_explicit,
                         unapplied, resource, completed, expired, archived_history))
        await session.flush()
        source_id, chat_id = source.id, chat.id
        old_ids = [row.id for row in origins]
        target_ids = [row.id for row in existing]
        voice_ids = [row.id for row in stored]
        custom_id, transport_id, resource_id, global_id, explicit_id = (
            custom.id, intentional_transport.id, resource.id, global_policy.id, explicit.id,
        )
        history_ids = [item.id for item in (completed, expired, archived_history)]
        archived_agent = agents[2].id
        original_deadline = expired.expires_at
        unrelated_target_id = unlinked_target.id

    await reconcile()
    async with committed_database() as session:
        assert await session.get(Service, source_id) is None
        assert (await session.get(Service, chat_id)).code == "chat"
        assert [await session.get(Connection, key) for key in old_ids] == [None] * 3
        assert all([ (await session.get(Connection, key)).active for key in target_ids ])
        archived_target = await session.scalar(select(Connection).where(Connection.service_id == chat_id, Connection.agent_id == archived_agent))
        assert archived_target is not None and not archived_target.active
        assert archived_target.id not in old_ids
        params = [await session.get(ConnectionParam, key) for key in voice_ids]
        assert [(row.connection_id, row.param_value) for row in params] == [
            (target_ids[0], "true"), (target_ids[1], "false"), (archived_target.id, "true"),
        ]
        assert (await session.get(ConnectionParam, custom_id)).param_value == "opaque-value"
        assert (await session.get(ConnectionParam, transport_id)).param_value == "true"
        assert await session.scalar(select(ConnectionParam.param_value).where(
            ConnectionParam.connection_id == target_ids[0], ConnectionParam.param_name == CHAT_CHANNEL_PARAM,
        )) == "false"
        assert (await session.get(ServiceFunctionState, global_id)).state is None
        assert (await session.get(ConnectionFunctionState, explicit_id)).state == "ask"
        assert (await session.get(ConnectionFunctionState, resource_id)).state == "enabled"
        projected = (await session.execute(select(ConnectionFunctionState.connection_id, ConnectionFunctionState.state)
            .where(ConnectionFunctionState.connection_id.in_((target_ids[1], unrelated_target_id)),
                   ConnectionFunctionState.function_name == "voice_call_stop", ConnectionFunctionState.capability_kind == "tool"))).all()
        assert sorted(projected) == sorted([(target_ids[1], "disabled"), (unrelated_target_id, "disabled")])
        history = [await session.get(ActionAuthorization, key) for key in history_ids]
        assert [(row.service_id, row.connection_id, row.status, row.encrypted_receipt) for row in history] == [
            (chat_id, target_ids[0], "completed", "synthetic-receipt"),
            (chat_id, target_ids[1], "approved", None),
            (chat_id, archived_target.id, "completed", "synthetic-receipt"),
        ]
        assert all(row.fingerprint == "synthetic-fingerprint" for row in history)
        assert history[1].expires_at == original_deadline
        snapshot = await _snapshot(session, chat_id)

    await reconcile()
    async with committed_database() as session:
        assert await _snapshot(session, chat_id) == snapshot


@pytest.mark.asyncio
@pytest.mark.parametrize("status", ["pending", "approved", "executing"])
async def test_native_conversation_merge_defers_in_progress_actions_without_partial_writes(
    committed_database, reconcile, status,
):
    expired = datetime.now(timezone.utc) - timedelta(minutes=5)
    async with committed_database.begin() as session:
        owner, source, chat, _, [origin], [target] = await _services(session)
        policy = ConnectionFunctionState(connection_id=origin.id, function_name="voice_call_stop", enabled=False, state="ask")
        param = ConnectionParam(connection_id=origin.id, param_name=VOICE_AUTO_ANSWER_PARAM, param_value="true")
        action = _authorization(owner, origin, status, pointer="connection", expiry=expired if status == "executing" else None)
        session.add_all((policy, param, action))
        await session.flush()
        source_id, chat_id, origin_id, target_id = source.id, chat.id, origin.id, target.id
        action_id, param_id, policy_id = action.id, param.id, policy.id
        snapshot = await _snapshot(session, chat_id)

    with pytest.raises(NativePostgresError, match="an action authorization is still in progress"):
        await reconcile()
    async with committed_database.begin() as session:
        assert await session.get(Service, source_id) is not None
        assert await _snapshot(session, chat_id) == snapshot
        assert (await session.get(ConnectionParam, param_id)).connection_id == origin_id
        assert (await session.get(ConnectionFunctionState, policy_id)).connection_id == origin_id
        action = await session.get(ActionAuthorization, action_id)
        assert (action.service_id, action.connection_id, action.status) == (None, origin_id, status)
        action.expires_at = expired
        if status == "executing":
            action.status = "failed"

    await reconcile()
    async with committed_database() as session:
        action = await session.get(ActionAuthorization, action_id)
        assert (action.service_id, action.connection_id, action.status) == (chat_id, target_id, "failed" if status == "executing" else status)
        assert (await session.get(ConnectionParam, param_id)).connection_id == target_id


@pytest.mark.asyncio
@pytest.mark.parametrize(("obstacle", "message"), [
    ("predecessor", "before the Administration and Voice transfers"),
    ("configuration", "custom Service settings require an explicit destination"),
    ("slot", "more than one connection slot"),
    ("dependent", "connection_oauth still references the retired Service"),
    ("parameter", "connection parameter requires an explicit destination"),
    ("conflict", "conflicting automatic voice answer settings"),
    ("unknown", "unknown local function policy would be lost"),
])
async def test_native_conversation_merge_refuses_ambiguous_or_unowned_data(committed_database, reconcile, obstacle, message):
    async with committed_database.begin() as session:
        _, source, chat, _, [origin], [target] = await _services(session)
        if obstacle == "predecessor":
            session.add(Service(code="voice", label="Synthetic Voice"))
        elif obstacle == "configuration":
            source.conversation_tools = {"synthetic": ["not_owned_by_the_transfer"]}
        elif obstacle == "slot":
            await session.execute(text("UPDATE connections SET singleton_key = NULL WHERE id = :id"), {"id": origin.id})
        elif obstacle == "dependent":
            await session.execute(text('INSERT INTO connection_oauth (connection_id, "grant") VALUES (:id, :proof)'),
                                  {"id": origin.id, "proof": "synthetic-grant"})
        elif obstacle == "parameter":
            session.add(ConnectionParam(connection_id=origin.id, param_name="unknown", param_value="synthetic"))
        elif obstacle == "conflict":
            session.add_all((ConnectionParam(connection_id=origin.id, param_name=VOICE_AUTO_ANSWER_PARAM, param_value="true"),
                             ConnectionParam(connection_id=target.id, param_name=VOICE_AUTO_ANSWER_PARAM, param_value="false")))
        else:
            session.add(ConnectionFunctionState(connection_id=origin.id, function_name="voice_call_stop", capability_kind="resource",
                                                enabled=False, state="disabled"))
        await session.flush()
        source_id, chat_id, origin_id = source.id, chat.id, origin.id
        snapshot = await _snapshot(session, chat_id)

    with pytest.raises(NativePostgresError, match=message):
        await reconcile()
    async with committed_database() as session:
        assert await session.get(Service, source_id) is not None
        assert await session.get(Connection, origin_id) is not None
        assert await _snapshot(session, chat_id) == snapshot
        if obstacle == "dependent":
            assert await session.scalar(text('SELECT "grant" FROM connection_oauth WHERE connection_id = :id'),
                                        {"id": origin_id}) == "synthetic-grant"
