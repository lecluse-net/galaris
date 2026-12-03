"""Verify the bundled Service seed and its real PostgreSQL upgrade contract."""

import json
from datetime import datetime, timezone
from pathlib import Path
from uuid import uuid4

import pytest
from sqlalchemy import delete, select

from app.agent import Agent, Title
from app.connection.models import Connection, ConnectionFunctionState, ConnectionParam
from app.services import dbadmin as service_dbadmin
from app.services.builtin_merge import merge_conversation_into_chat
from app.services.builtin_seed import render_builtin_seed
from app.services.contracts import CHAT_CHANNEL_PARAM
from app.services.dbadmin import datasets
from app.services.models import Service
from core.database import NativePostgresError, run_postgres_command
from core.dbadmin import DbAdminFatalError, DbAdminNativeDataset, DbAdminRegistry, reconcile_dataset
from core.native_runtime import RuntimeFeature, runtime_binary
from core.user import UserModel
from modules import load_dbadmin_contributions


_LEGACY_CONNECTIONS = "app.services.legacy_default_connections"
_LEGACY_CALENDAR = "app.services.legacy_calendar_provider"
_LEGACY_NAMES = "app.services.builtin_names"
_MANDATORY = "app.services.mandatory.services"
_MANDATORY_CONNECTIONS = "app.services.mandatory.connections"
_BRIDGE_DESCRIPTIONS = "app.services.bridge_descriptions"
_IDENTITY_KEYS = frozenset({_LEGACY_CONNECTIONS, _LEGACY_CALENDAR, _LEGACY_NAMES, _MANDATORY})
_CONNECTION_KEYS = _IDENTITY_KEYS | {_MANDATORY_CONNECTIONS}
_ALL_NATIVE_KEYS = _CONNECTION_KEYS | {_BRIDGE_DESCRIPTIONS}
_ZERO = {"inserted": 0, "updated": 0, "restored": 0, "removed": 0}
_INDEXING = "services.fileindexing"


def test_packaged_seed_equals_the_declarations_for_every_driver():
    # The generator deliberately computes every declared Messenger driver
    # independently of the test container's runtime settings.
    packaged = Path(__file__).parents[1] / "builtin_seed.json"
    assert packaged.read_text(encoding="utf-8") == render_builtin_seed()


@pytest.mark.parametrize(("feature", "compiled_keys", "compatible"), [
    (None, frozenset(), True),
    (RuntimeFeature.BUILTIN_SERVICE_DATASETS, frozenset(), True),
    (RuntimeFeature.BUILTIN_SERVICE_DATASETS, _IDENTITY_KEYS, True),
    (RuntimeFeature.BUILTIN_SERVICE_CONNECTIONS, _CONNECTION_KEYS, True),
    (RuntimeFeature.BUILTIN_SERVICE_CONNECTIONS, _ALL_NATIVE_KEYS, True),
    (RuntimeFeature.BUILTIN_SERVICE_DATASETS, _ALL_NATIVE_KEYS, False),
    (RuntimeFeature.BUILTIN_SERVICE_CONNECTIONS, _IDENTITY_KEYS, False),
    (RuntimeFeature.BUILTIN_SERVICE_CONNECTIONS, frozenset(), False),
    (RuntimeFeature.BUILTIN_SERVICE_DATASETS, frozenset({_MANDATORY}), False),
])
def test_builtin_registration_requires_one_coherent_owner_per_key(monkeypatch, feature, compiled_keys, compatible):
    registry = DbAdminRegistry()
    native_groups, python_sources = [], []
    monkeypatch.setattr(service_dbadmin, "runtime_binary", lambda requested: (
        Path("/synthetic-runtime") if feature is not None and feature >= requested else None
    ))
    monkeypatch.setattr(registry, "native_dataset_keys", lambda _group: compiled_keys)
    monkeypatch.setattr(registry, "register_native_datasets", native_groups.append)
    monkeypatch.setattr(registry, "register_data_source", python_sources.append)

    if not compatible:
        with pytest.raises(DbAdminFatalError, match="datasets do not match this backend version"):
            service_dbadmin._register_builtin_datasets(registry)
        assert not native_groups and not python_sources
        return

    service_dbadmin._register_builtin_datasets(registry)
    assert native_groups == (["app.services.builtin"] if compiled_keys else [])
    expected_python = _ALL_NATIVE_KEYS - compiled_keys
    assert len(python_sources) == bool(expected_python)
    assert {item.key for source in python_sources for item in source.compile()} == expected_python


@pytest.fixture
def native_builtins():
    binary = runtime_binary(RuntimeFeature.BUILTIN_SERVICE_CONNECTIONS)
    if binary is None:
        pytest.skip("This image has no compiled Service datasets")
    registry = DbAdminRegistry()
    load_dbadmin_contributions(registry)
    order = [item.key for item in registry.datasets]
    assert order.index(_LEGACY_CONNECTIONS) < order.index(_LEGACY_NAMES) < order.index(_MANDATORY)
    assert order.index(_LEGACY_CALENDAR) < order.index(_LEGACY_NAMES)
    assert order.index("core.params.declarations") < order.index(_MANDATORY) < order.index(_MANDATORY_CONNECTIONS)
    assert order.index(_MANDATORY_CONNECTIONS) < order.index("app.skill.system")
    assert order.index(_MANDATORY) < order.index(_BRIDGE_DESCRIPTIONS)
    assert all(isinstance(item, DbAdminNativeDataset) for item in registry.datasets
               if item.key in _ALL_NATIVE_KEYS)

    async def execute(key):
        frame = json.loads(await run_postgres_command(binary, "dbadmin-run-native-data", {"key": key}, timeout=15))
        assert frame["kind"] == "dataset"
        return frame["counts"]

    return execute


async def _seed_agents(db, *cases):
    title = Title(label="Synthetic connections", gender="X")
    owner = UserModel(email=f"connection-seed-{uuid4().hex}@example.test", hashed_password="synthetic")
    db.add_all([title, owner])
    await db.flush()
    agents = [Agent(user_id=owner.id, title_id=title.id, code=f"dbadmin-connections-{case}",
                    first_name="Synthetic", last_name=case,
                    deleted_at=datetime.now(timezone.utc) if case == "archived" else None)
              for case in cases]
    db.add_all(agents)
    await db.flush()
    return [agent.id for agent in agents]


async def _connection_snapshot(db, agent_ids):
    return (await db.execute(select(Connection.agent_id, Service.code, Connection.active, Connection.singleton_key)
        .join(Service, Service.id == Connection.service_id)
        .where(Connection.agent_id.in_(agent_ids))
        .order_by(Connection.agent_id, Service.code, Connection.active, Connection.singleton_key))).all()


@pytest.mark.asyncio
@pytest.mark.parametrize("legacy_chat", [False, True])
async def test_default_connections_match_contextual_dataset_and_preserve_chat_upgrade(
    committed_database, native_builtins, legacy_chat,
):
    async with committed_database.begin() as db:
        existing, empty, archived = agent_ids = await _seed_agents(db, "existing", "empty", "archived")
        service_ids = dict((await db.execute(select(Service.code, Service.id))).all())
        chat = Connection(agent_id=existing, service_id=service_ids["chat"], active=False)
        db.add_all([chat,
            Connection(agent_id=existing, service_id=service_ids["task"], active=False),
            Connection(agent_id=existing, service_id=service_ids["browser"], active=False),
            Connection(agent_id=existing, service_id=service_ids["lab"], active=True),
            Connection(agent_id=archived, service_id=service_ids["task"], active=False),
        ])
        await db.flush()
        chat_id = chat.id
        db.add(ConnectionFunctionState(connection_id=chat_id, function_name="messenger_list_rooms",
                                       enabled=False, state="disabled"))
        if legacy_chat:
            legacy = Service(code="conversation", label="Synthetic legacy conversation")
            db.add(legacy)
            await db.flush()
            db.add(Connection(agent_id=existing, service_id=legacy.id, active=True))

    # Compare both implementations using the same actual PostgreSQL input,
    # rolling back the contextual merge before running the native command.
    contextual_dataset = next(item for item in datasets() if item.key == _MANDATORY_CONNECTIONS)
    async with committed_database() as db:
        transaction = await db.begin()
        contextual = await reconcile_dataset(db, contextual_dataset)
        expected = await _connection_snapshot(db, agent_ids)
        await transaction.rollback()

    assert await native_builtins(_MANDATORY_CONNECTIONS) == {
        **_ZERO, "inserted": contextual.inserted, "updated": contextual.updated,
    }
    assert await native_builtins(_MANDATORY_CONNECTIONS) == _ZERO
    async with committed_database.begin() as db:
        actual = await _connection_snapshot(db, agent_ids)
        assert actual == expected
        state = {(agent_id, code): active for agent_id, code, active, _slot in actual}
        assert state[existing, "chat"] is not legacy_chat
        assert state[existing, "task"] is True
        assert state[existing, "browser"] is False
        assert state[existing, "lab"] is True
        assert state[empty, "lab"] is False
        assert state[empty, "chat"] is True
        assert {code for agent_id, code in state if agent_id == archived} == {"task"}
        assert state[archived, "task"] is False
        assert {code for _agent_id, code in state}.isdisjoint({"console", "mail", "topic"})
        if legacy_chat:
            await merge_conversation_into_chat(db)
            assert await db.scalar(select(Service.id).where(Service.code == "conversation")) is None
            assert (await db.get(Connection, chat_id)).active is True
            assert await db.scalar(select(ConnectionParam.param_value).where(
                ConnectionParam.connection_id == chat_id, ConnectionParam.param_name == CHAT_CHANNEL_PARAM,
            )) == "false"
        assert await db.scalar(select(ConnectionFunctionState.state).where(
            ConnectionFunctionState.connection_id == chat_id,
            ConnectionFunctionState.function_name == "messenger_list_rooms",
        )) == "disabled"


@pytest.mark.asyncio
@pytest.mark.parametrize("case", ["live", "archived", "legacy_chat", "optional"])
async def test_ambiguous_pairs_are_refused_only_when_the_dataset_would_enforce_activation(
    committed_database, native_builtins, case,
):
    async with committed_database.begin() as db:
        owner, unaffected = await _seed_agents(db, "archived" if case == "archived" else "live", "unaffected")
        code = {"legacy_chat": "chat", "optional": "browser"}.get(case, "task")
        service_id = await db.scalar(select(Service.id).where(Service.code == code))
        db.add_all([Connection(agent_id=owner, service_id=service_id, active=False, singleton_key=slot)
                    for slot in (0, None)])
        if case == "legacy_chat":
            db.add(Service(code="conversation", label="Synthetic legacy conversation"))

    if case == "live":
        with pytest.raises(NativePostgresError, match="Cannot activate a mandatory Service with multiple connections"):
            await native_builtins(_MANDATORY_CONNECTIONS)
    else:
        assert (await native_builtins(_MANDATORY_CONNECTIONS))["inserted"] > 0
    async with committed_database() as db:
        records = await _connection_snapshot(db, (owner, unaffected))
        assert [row.active for row in records if row.agent_id == owner and row.code == code] == [False, False]
        assert any(row.agent_id == unaffected for row in records) is (case != "live")


@pytest.mark.asyncio
@pytest.mark.parametrize("mail_only", [False, True])
async def test_mandatory_seed_keeps_editable_configuration_and_install_defaults(
    committed_database, native_builtins, mail_only,
):
    async with committed_database.begin() as db:
        await db.execute(delete(Service).where(Service.code == "browser"))
        memory = await db.scalar(select(Service).where(Service.code == "memory"))
        memory.messenger_config = {"service": "synthetic-retained", "settings": {"label": "Synthetic"}}
        memory_id = memory.id
        console = await db.scalar(select(Service).where(Service.code == "console"))
        console.file_indexing_mode = "excluded"
        console.global_params = {"login": {"value": "synthetic-admin", "forced": True}, "future_setting": None}
        if mail_only:
            console.file_share_config = {"service": "mail"}
            console.mail_config = {"settings": {"label": "Synthetic"}}
        arbitrary = Service(code=f"retained-{uuid4().hex}", label="Unrelated", description="Synthetic", mcp_config=None)
        db.add(arbitrary)
        await db.flush()
        arbitrary_id = arbitrary.id

    counts = await native_builtins(_MANDATORY)
    assert counts["inserted"] == 1
    async with committed_database.begin() as db:
        browser = await db.scalar(select(Service).where(Service.code == "browser"))
        assert browser.global_params["public_access_mode"] == {"value": "allow", "forced": False}
        browser.global_params = {"future_setting": {"value": "synthetic", "forced": True}}
        assert (await db.get(Service, memory_id)).messenger_config == {
            "service": "synthetic-retained", "settings": {"label": "Synthetic"},
        }
        console = await db.scalar(select(Service).where(Service.code == "console"))
        assert console.global_params[_INDEXING]["value"] == ("known_uris" if mail_only else "excluded")
        assert console.global_params["login"] == {"value": "synthetic-admin", "forced": True}
        assert console.global_params["future_setting"] is None
        assert (await db.get(Service, arbitrary_id)).label == "Unrelated"
    assert await native_builtins(_MANDATORY) == {**_ZERO, "updated": 1}
    async with committed_database() as db:
        globals_ = await db.scalar(select(Service.global_params).where(Service.code == "browser"))
        assert globals_["public_access_mode"] == {"value": "ask", "forced": False}
        assert globals_["future_setting"] == {"value": "synthetic", "forced": True}
    assert await native_builtins(_MANDATORY) == _ZERO


@pytest.mark.asyncio
async def test_legacy_names_keep_identities_connections_and_revoked_functions(
    committed_database, native_builtins,
):
    async with committed_database.begin() as db:
        agenda = await db.scalar(select(Service).where(Service.code == "calendar"))
        agenda.code = "agenda"
        goal = await db.scalar(select(Service).where(Service.code == "goal"))
        goal.code = "goal_management"
        await db.flush()
        custom = Service(code="calendar", label="External synthetic",
            mcp_config={"type": "http", "url": "https://synthetic.invalid/mcp"}, can_disable=True)
        db.add_all([custom, Service(code="calendar-provider", label="Reserved synthetic")])
        title = Title(label="Synthetic", gender="X")
        user = UserModel(email=f"builtin-{uuid4().hex}@example.test", is_active=True, hashed_password="synthetic")
        db.add_all([title, user])
        await db.flush()
        created = []
        for case in ("default", "override", "archived"):
            agent = Agent(user_id=user.id, title_id=title.id, code=f"builtin-{case}",
                          first_name="Synthetic", last_name=case)
            if case == "archived":
                agent.deleted_at = datetime.now(timezone.utc)
            db.add(agent)
            await db.flush()
            connection = Connection(agent_id=agent.id, service_id=goal.id, active=False)
            db.add(connection)
            await db.flush()
            created.append(connection.id)
            if case == "override":
                db.add(ConnectionParam(connection_id=connection.id, param_name="services.management_scope", param_value="personal"))
            db.add(ConnectionFunctionState(connection_id=connection.id, function_name="goal_update", enabled=False, state="disabled"))
        ids = agenda.id, goal.id, custom.id

    for key, expected in ((_LEGACY_CONNECTIONS, 1), (_LEGACY_CALENDAR, 1), (_LEGACY_NAMES, 2)):
        assert await native_builtins(key) == {**_ZERO, "updated": expected}
    await native_builtins(_MANDATORY)
    async with committed_database() as db:
        agenda, goal, custom = [await db.get(Service, identity) for identity in ids]
        assert (agenda.code, goal.code, custom.code) == ("calendar", "goal", "calendar-provider-2")
        assert custom.mcp_config["url"] == "https://synthetic.invalid/mcp"
        actual = [await db.get(Connection, identity) for identity in created]
        assert [row.active for row in actual] == [True, False, False]
        assert {row.service_id for row in actual} == {goal.id}
        policies = await db.scalars(select(ConnectionFunctionState.state).where(
            ConnectionFunctionState.connection_id.in_(created),
        ))
        assert list(policies) == ["disabled"] * len(created)
    for key in (_LEGACY_CONNECTIONS, _LEGACY_CALENDAR, _LEGACY_NAMES, _MANDATORY):
        assert await native_builtins(key) == _ZERO


@pytest.mark.asyncio
@pytest.mark.parametrize("conflict", ["rename", "mandatory"])
async def test_conflicts_abort_without_replacing_administrator_services(committed_database, native_builtins, conflict):
    async with committed_database.begin() as db:
        if conflict == "rename":
            canary = await db.scalar(select(Service).where(Service.code == "calendar"))
            canary.code = "agenda"
            custom = Service(code="process_admin", label="Conflicting synthetic")
            db.add(custom)
            key, diagnostic = _LEGACY_NAMES, "Cannot rename the process_admin Service: process already exists"
        else:
            canary = await db.scalar(select(Service).where(Service.code == "browser"))
            canary.label = "Synthetic incumbent"
            custom = await db.scalar(select(Service).where(Service.code == "contact"))
            custom.can_disable = True
            custom.description = "Administrator-owned synthetic text"
            key, diagnostic = _MANDATORY, "Cannot install the mandatory contact Service over an existing custom Service"
        await db.flush()
        expected = [(row.id, row.code, row.label, row.description, row.can_disable) for row in (canary, custom)]
    with pytest.raises(NativePostgresError, match=diagnostic):
        await native_builtins(key)
    async with committed_database() as db:
        rows = [await db.get(Service, item[0]) for item in expected]
        assert [(row.id, row.code, row.label, row.description, row.can_disable) for row in rows] == expected
