"""Compare compiled Nextcloud identity repair to the established projection."""

from datetime import datetime, timezone
from uuid import UUID, uuid4

import pytest
from sqlalchemy import select, text, update
from sqlalchemy.ext.asyncio import AsyncSession

from app.agent.models import Agent, Title
from app.connection.models import Connection, ConnectionParam
from app.file_share import available_bridges, bridges, prepare_plugin_file_share_bridges
from app.file_share.native_http_files import prepare_native_http_files
from app.messenger.models import MessengerUser
from app.messenger.user_service import reconcile_nextcloud_agent_identities
from app.services.contracts import FILE_INDEXING_PARAM
from app.services.models import Service
from core.dbadmin import DbAdminRegistry
from core.dbadmin._internal.dataset_merge import run_native_reconciler
from core.dbadmin.datasource import DbAdminNativeReconciler
from core.user import UserModel
from core.util import get_encryption_service
from modules import load_dbadmin_contributions


_AUDIT_MARK = datetime(2020, 1, 1, tzinfo=timezone.utc)


async def _snapshot(db: AsyncSession, identities):
    rows = (await db.execute(select(MessengerUser.__table__).where(
        MessengerUser.id.in_(identity.id for identity in identities.values()),
    ))).mappings()
    by_id = {row["id"]: dict(row) for row in rows}
    return {name: by_id[identity.id] for name, identity in identities.items()}


@pytest.mark.asyncio
async def test_compiled_identity_repair_preserves_authority_and_audit(
    dbadmin_db: AsyncSession, monkeypatch: pytest.MonkeyPatch,
) -> None:
    db = dbadmin_db
    plugin_provider = prepare_native_http_files(
        "synthetic-http-provider", "Synthetic read-only files",
        b'{"protocol": "http_files", "files": ["note.txt"]}',
    )
    monkeypatch.setattr(bridges, "_plugin_bridges", {})
    prepare_plugin_file_share_bridges([plugin_provider])()
    providers = {bridge.service: bridge.indexing_modes for bridge in available_bridges()}
    assert "recursive" in providers["nextcloud"]
    assert providers[plugin_provider.service] == ("excluded",)

    owner = UserModel(email="native-nextcloud-repair@example.test", hashed_password="synthetic")
    title = Title(label="Messenger identity repair", gender="X")
    db.add_all([owner, title])
    await db.flush()
    agents = [
        Agent(user_id=owner.id, title_id=title.id, first_name=name,
              last_name="Synthetic", code=f"nextcloud-native-{name.lower()}")
        for name in ("Lyra", "Orion", "Ambiguous", "Deleted")
    ]
    agents[3].deleted_at = _AUDIT_MARK
    db.add_all(agents)

    def service(code: str, *, kind: str = "nextcloud_talk", global_value: str | None = None,
                forced: bool = False, encrypted: bool = False, parameter: str = "account_login",
                file_provider: str | None = None) -> Service:
        value = get_encryption_service().encrypt(global_value) if encrypted and global_value is not None else global_value
        parameter_type = "password" if encrypted else "string"
        return Service(
            code=code, label="Synthetic Nextcloud identity", description="",
            connection_schema={"params": {parameter: {"type": parameter_type}}},
            messenger_config={"service": kind, "param_map": {"login": parameter}},
            file_share_config={"service": file_provider, "base_url": "https://example.test/"} if file_provider else None,
            global_params={parameter: {"value": value, "forced": forced}} if value is not None else {},
        )

    local = service("synthetic-nextcloud-local")
    inherited = service("synthetic-nextcloud-inherited", global_value="inherited")
    imposed = service("synthetic-nextcloud-imposed", global_value="protected", forced=True, encrypted=True)
    indexing = service("synthetic-nextcloud-indexing", global_value="recursive", forced=True,
                       parameter=FILE_INDEXING_PARAM, file_provider="nextcloud")
    plugin = service("synthetic-nextcloud-plugin-indexing", global_value="recursive", forced=True,
                     parameter=FILE_INDEXING_PARAM, file_provider=plugin_provider.service)
    unrelated = service("synthetic-nextcloud-alias", kind="nextcloud")
    db.add_all([local, inherited, imposed, indexing, plugin, unrelated])
    await db.flush()

    async def connect(service: Service, agent: Agent, login: str, *,
                      active: bool = True, singleton: int | None = 0,
                      parameter: str = "account_login") -> None:
        account = Connection(service_id=service.id, agent_id=agent.id, active=active, singleton_key=singleton)
        db.add(account)
        await db.flush()
        db.add(ConnectionParam(connection_id=account.id, param_name=parameter, param_value=login))

    await connect(local, agents[0], "Lyra", active=False)
    await connect(local, agents[0], "Lyra", active=False, singleton=None)
    await connect(local, agents[1], "collision")
    await connect(local, agents[2], "collision")
    await connect(local, agents[3], "former")
    await connect(inherited, agents[0], "")
    await connect(inherited, agents[1], "overridden")
    await connect(imposed, agents[1], "ignored-local")
    await connect(indexing, agents[0], "ignored-index", parameter=FILE_INDEXING_PARAM)
    await connect(plugin, agents[1], "plugin-local", parameter=FILE_INDEXING_PARAM)
    await connect(unrelated, agents[0], "not-exact-tool")

    def identity(service: Service, external: str, *, agent: Agent | None = None,
                 deleted: bool = False, human: bool = False, identifier: UUID | None = None) -> MessengerUser:
        return MessengerUser(
            id=identifier or uuid4(), service_id=service.id, external_id=external, display_name=f"Preserve {external}",
            agent_id=agent.id if agent is not None else None, is_ai=agent is not None,
            galaris_user_id=owner.id if human else None,
            updated_at=_AUDIT_MARK, updated_by=owner.id,
            deleted_at=_AUDIT_MARK if deleted else None, deleted_by=owner.id if deleted else None,
        )

    identities = {
        "mapped": identity(local, "Lyra", agent=agents[1], identifier=UUID(int=1)),
        "case": identity(local, "lyra", agent=agents[1]),
        "ambiguous": identity(local, "collision", agent=agents[2]),
        "deleted_identity": identity(local, "former", deleted=True),
        "intentional_human": identity(local, "known-human", human=True),
        "inherited": identity(inherited, "inherited"),
        "local_override": identity(inherited, "overridden"),
        "forced_secret": identity(imposed, "protected", identifier=UUID(int=2**128 - 1)),
        "forced_invalidates": identity(imposed, "ignored-local", agent=agents[1]),
        "forced_live_file_indexing": identity(indexing, "recursive"),
        "plugin_ignores_removed_indexing": identity(plugin, "plugin-local"),
        "plugin_does_not_inherit_removed_indexing": identity(plugin, "recursive"),
        "unrelated": identity(unrelated, "not-exact-tool", agent=agents[1]),
    }
    db.add_all(identities.values())
    # Keep one real repair before the failure page. A rollback of only the
    # failing UPDATE cannot satisfy the original transaction contract.
    db.add_all([
        identity(local, f"unconfigured-{index}", identifier=UUID(int=index))
        for index in range(2, 502)
    ])
    await db.commit()
    baseline = await _snapshot(db, identities)

    def normalize_timestamps(result):
        return {name: {**row, "updated_at": row["updated_at"] == _AUDIT_MARK} for name, row in result.items()}

    await reconcile_nextcloud_agent_identities()
    await db.commit()
    expected = normalize_timestamps(baseline)
    for name, agent in ({
        "mapped": agents[0], "case": None, "ambiguous": None,
        "deleted_identity": agents[3], "inherited": agents[0], "local_override": agents[1],
        "forced_secret": agents[1], "forced_invalidates": None,
        "forced_live_file_indexing": agents[0], "plugin_ignores_removed_indexing": agents[1],
    }).items():
        expected[name].update(
            agent_id=agent.id if agent is not None else None, is_ai=True, updated_at=False,
        )
    legacy = await _snapshot(db, identities)
    assert normalize_timestamps(legacy) == expected

    async def reset_changed() -> None:
        for name, row in baseline.items():
            if expected[name]["updated_at"]:
                continue
            await db.execute(update(MessengerUser).where(MessengerUser.id == row["id"])
                             .values(agent_id=row["agent_id"], is_ai=row["is_ai"], updated_at=_AUDIT_MARK))
        await db.commit()

    await reset_changed()
    registry = DbAdminRegistry()
    load_dbadmin_contributions(registry)
    compiled = next(item for item in registry.reconcilers if item.key == "app.messenger.agent_identities")
    assert isinstance(compiled, DbAdminNativeReconciler)
    assert compiled.depends_on == ("app.services.mandatory.connections",)
    await run_native_reconciler(compiled)
    restored = await _snapshot(db, identities)
    assert normalize_timestamps(restored) == expected
    await run_native_reconciler(compiled)
    assert await _snapshot(db, identities) == restored

    await reset_changed()
    await db.execute(text(
        "ALTER TABLE public.messenger_users ADD CONSTRAINT synthetic_identity_repair_failure "
        "CHECK (external_id <> 'protected' OR agent_id IS NULL)"
    ))
    await db.commit()
    with pytest.raises(RuntimeError, match=r"repair Messenger identity links: .*violates check constraint"):
        await run_native_reconciler(compiled)
    assert await _snapshot(db, identities) == baseline
