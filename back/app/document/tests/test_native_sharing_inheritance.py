"""Reconcile the same committed documentary graph in Python and Rust."""

import asyncio
from collections import deque
import json
import os
from unittest.mock import AsyncMock
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import delete, select, text

from app.document import Document, DocumentNesting, DocumentTag, DocumentTagAssignment, dbadmin
from app.document.effective_sharing import project_document_access
from app.document.models import DocumentSharingIntent
from app.document.sharing_inheritance import reconcile_sharing
from app.share import ShareConfig, ShareEffectiveAccess, ShareGrant
from core import settings
from core.database import NativePostgresError, get_db_session, run_postgres_command
from core.dbadmin import DbAdminReconciler, DbAdminRegistry, DbAdminVerdict, orchestrator
from core.native_runtime import RuntimeFeature, runtime_binary
from core.team import TeamModel, TeamUserModel
from core.user import UserModel
from modules import load_dbadmin_contributions


def human(label, *, active=True):
    return UserModel(email=f"{label}-{uuid4().hex}@example.test", hashed_password="unused", is_active=active)


def item(label, owner, *, read_only=False):
    return Document(title=label, owner_user_id=owner, provider_code="native", resource_id=str(uuid4()),
                    content="<p>Synthetic</p>", content_hash="0" * 64, read_only=read_only)


async def snapshot(db, share_ids):
    statements = {
        "policies": """SELECT id, global_access, group_access, revision FROM share_configs
                       WHERE id=ANY(CAST(:shares AS uuid[])) ORDER BY id""",
        "intents": """SELECT share_id,global_access,group_access,grants FROM document_sharing_intents
                      WHERE share_id=ANY(CAST(:shares AS uuid[])) ORDER BY share_id""",
        "nodes": """SELECT share_id, lock_version, visibility FROM documents WHERE share_id=ANY(CAST(:shares AS uuid[]))
                    UNION ALL SELECT share_id, lock_version, NULL FROM document_tags
                    WHERE share_id=ANY(CAST(:shares AS uuid[])) ORDER BY share_id""",
        "grants": """SELECT share_id,agent_id,user_id,team_id,can_write FROM share_grants
                     WHERE share_id=ANY(CAST(:shares AS uuid[])) ORDER BY share_id,agent_id,user_id,team_id""",
        "effective": """SELECT share_id,agent_id,user_id,can_write FROM share_effective_access
                        WHERE share_id=ANY(CAST(:shares AS uuid[])) ORDER BY share_id,agent_id,user_id""",
    }
    return {key: list((await db.execute(text(statement), {"shares": list(share_ids)})).tuples())
            for key, statement in statements.items()}


async def native():
    binary = runtime_binary(RuntimeFeature.DOCUMENT_SHARING_INHERITANCE)
    assert binary is not None
    await run_postgres_command(binary, "document-reconcile-sharing-inheritance", {})


@pytest.mark.asyncio
async def test_native_inheritance_matches_python_and_keeps_scope_revisions_and_grant_identity(committed_database, monkeypatch):
    registry = DbAdminRegistry()
    load_dbadmin_contributions(registry)
    sharing = DbAdminRegistry()
    dbadmin.register_sharing_reconcilers(sharing)
    assert [item.key for item in sharing.reconcilers] == [
        "app.document.sharing_inheritance", "app.document.effective_access",
    ]
    assert {item.key for item in sharing.reconcilers} <= {item.key for item in registry.reconcilers}
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda _: None)

    async def synchronize():
        result = await orchestrator.synchronize_database(target_registry=sharing)
        assert result.verdict is DbAdminVerdict.CONVERGED, result.issues

    async with get_db_session() as db:
        owner, other, writer, reader, intruder, inactive = (
            human("owner"), human("other"), human("writer"), human("reader"),
            human("intruder"), human("inactive", active=False),
        )
        team = TeamModel(name="Synthetic owner team")
        db.add_all([owner, other, writer, reader, intruder, inactive, team])
        await db.flush()
        owner_id, other_id, writer_id, reader_id, intruder_id, inactive_id = (
            user.id for user in (owner, other, writer, reader, intruder, inactive)
        )
        team_id = team.id
        db.add(TeamUserModel(team_id=team_id, user_id=owner_id))
        db.add(TeamUserModel(team_id=team_id, user_id=reader_id))
        root = DocumentTag(name="Synthetic root", user_id=owner_id)
        received = item("Synthetic received", other_id)
        readonly = item("Synthetic read-only", owner_id, read_only=True)
        child = item("Synthetic child", owner_id)
        cycle_a, cycle_b = item("Synthetic cycle A", owner_id), item("Synthetic cycle B", owner_id)
        deleted_tag = DocumentTag(name="Synthetic deleted", user_id=owner_id)
        deleted_tag.soft_delete()
        disconnected = item("Synthetic disconnected", owner_id)
        legacy = item("Synthetic first capture", owner_id)
        docs = [root, received, readonly, child, cycle_a, cycle_b, deleted_tag, disconnected, legacy]
        db.add_all(docs)
        await db.flush()
        ids = tuple(node.share_id for node in docs)
        (
            root_share, received_share, readonly_share, child_share, a_share,
            b_share, deleted_share, disconnected_share, legacy_share,
        ) = ids
        db.add_all([
            DocumentTagAssignment(tag_id=root.id, document_id=received.id),
            DocumentTagAssignment(tag_id=deleted_tag.id, document_id=disconnected.id),
            DocumentNesting(user_id=owner_id, document_id=readonly.id, parent_document_id=received.id),
            DocumentNesting(user_id=owner_id, document_id=child.id, parent_document_id=readonly.id),
            DocumentNesting(user_id=owner_id, document_id=cycle_a.id, parent_document_id=cycle_b.id),
            DocumentNesting(user_id=owner_id, document_id=cycle_b.id, parent_document_id=cycle_a.id),
            DocumentSharingIntent(share_id=root_share, group_access=1, grants=[
                {"kind": "user", "id": writer_id, "can_write": True},
                {"kind": "agent", "id": 2147483647, "can_write": True},  # physically absent
            ]),
            DocumentSharingIntent(share_id=received_share, grants=[{"kind": "user", "id": owner_id}]),
            DocumentSharingIntent(share_id=child_share, grants=[
                {"kind": "user", "id": inactive_id, "can_write": True},
            ]),
            DocumentSharingIntent(share_id=a_share, grants=[{"kind": "user", "id": reader_id}]),
            DocumentSharingIntent(share_id=b_share, grants=[{"kind": "user", "id": reader_id, "can_write": True}]),
            DocumentSharingIntent(share_id=deleted_share, global_access=2),
            ShareGrant(share_id=child_share, user_id=intruder_id, can_write=True),
            ShareGrant(share_id=legacy_share, user_id=reader_id, can_write=False),
        ])
        surviving = ShareGrant(share_id=child_share, user_id=writer_id, can_write=False)
        db.add(surviving)
        await db.flush()
        surviving_id = surviving.id

    # First compute the reference under its real transaction, then rollback.
    # Rust starts from precisely the same synthetic durable state and IDs.
    async with get_db_session() as db:
        initial = await snapshot(db, ids)
        assert await reconcile_sharing() > 0
        await project_document_access(db)
        expected = await snapshot(db, ids)
        await db.rollback()
    async with get_db_session() as db:
        assert await snapshot(db, ids) == initial

    await synchronize()
    async with get_db_session() as db:
        actual = await snapshot(db, ids)
        assert actual == expected
        inherited = {(share, user): write for share, _agent, user, write in actual["effective"] if user is not None}
        assert inherited[child_share, writer_id] is True and inherited[child_share, reader_id] is False
        assert (child_share, intruder_id) not in inherited and (child_share, inactive_id) not in inherited
        assert (received_share, writer_id) not in inherited and (readonly_share, writer_id) not in inherited
        assert (disconnected_share, other_id) not in inherited
        assert inherited[a_share, reader_id] is True and inherited[b_share, reader_id] is True
        still_same = await db.get(ShareGrant, surviving_id)
        assert still_same is not None and still_same.can_write
        group_grant = next(row for row in actual["grants"] if row.share_id == child_share and row.team_id == team_id)
        assert not group_grant.can_write
    await synchronize()
    async with get_db_session() as db:
        assert await snapshot(db, ids) == expected

    # Revoke the ancestor's own intent and keep yesterday's inherited rows.
    # A repair must start from the new intent rather than recycling them.
    async with get_db_session() as db:
        intent = await db.get(DocumentSharingIntent, root_share)
        assert intent is not None
        intent.grants = []
        intent.group_access = 0
    async with get_db_session() as db:
        assert await reconcile_sharing() > 0
        revoked = await snapshot(db, ids)
        await db.rollback()
    await native()
    async with get_db_session() as db:
        actual = await snapshot(db, ids)
        assert actual == revoked
        assert not any(row.share_id == child_share and row.user_id in (writer_id, reader_id)
                       for row in actual["effective"])
        assert await db.get(ShareGrant, surviving_id) is None


@pytest.mark.asyncio
async def test_native_inheritance_failure_rolls_back_policy_and_visibility_changes(committed_database):
    async with get_db_session() as db:
        owner, reader = human("owner"), human("reader")
        db.add_all([owner, reader])
        await db.flush()
        document = item("Synthetic rejected visibility change", owner.id)
        db.add(document)
        await db.flush()
        share_id = document.share_id
        db.add(DocumentSharingIntent(share_id=share_id, grants=[{"kind": "user", "id": reader.id, "can_write": True}]))
    # The fixture's deferred ownership FK has to commit before DDL may alter
    # the table. The constraint only rejects the later native visibility write.
    async with get_db_session() as db:
        await db.execute(text("""ALTER TABLE documents ADD CONSTRAINT synthetic_reject_sharing
                                 CHECK (visibility <> 'shared') NOT VALID"""))

    with pytest.raises(NativePostgresError, match="update Document sharing visibility"):
        await native()
    async with get_db_session() as db:
        config = await db.get(ShareConfig, share_id)
        assert config is not None and config.revision == 1
        assert await db.scalar(select(ShareGrant.id).where(ShareGrant.share_id == share_id)) is None
        assert (await db.execute(select(Document.lock_version, Document.visibility)
                                 .where(Document.share_id == share_id))).one() == (1, "private")
        await db.execute(text("ALTER TABLE documents DROP CONSTRAINT synthetic_reject_sharing"))
    await native()
    async with get_db_session() as db:
        assert (await db.execute(select(Document.lock_version, Document.visibility)
                                 .where(Document.share_id == share_id))).one() == (2, "shared")


@pytest.mark.asyncio
async def test_mixed_preparation_blocks_native_and_host_writes_after_failed_inheritance(committed_database, monkeypatch):
    async with get_db_session() as db:
        owner, reader = human("owner"), human("reader")
        db.add_all([owner, reader])
        await db.flush()
        invalid = item("Synthetic invalid source", owner.id)
        private = item("Synthetic unrelated projection", owner.id)
        db.add_all([invalid, private])
        await db.flush()
        db.add(DocumentSharingIntent(share_id=invalid.share_id, grants=[{"kind": "invalid", "id": reader.id}]))
        stale = ShareEffectiveAccess(share_id=private.share_id, user_id=reader.id, can_write=True)
        db.add(stale)
        await db.flush()
        stale_id = stale.id

    registry = DbAdminRegistry()
    dbadmin.register_sharing_reconcilers(registry)

    async def would_write(db):
        await db.execute(delete(ShareEffectiveAccess).where(ShareEffectiveAccess.id == stale_id))

    independent = AsyncMock()
    registry.register_reconciler(DbAdminReconciler(
        key="test.optional_dependent", required=False, handler=would_write,
        depends_on=("app.document.sharing_inheritance",),
    ))
    registry.register_reconciler(DbAdminReconciler(key="test.independent", handler=independent))
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda _: None)
    result = await orchestrator.synchronize_database(target_registry=registry)
    assert result.verdict is DbAdminVerdict.FATAL
    issues = {issue.object_name: issue for issue in result.issues}
    inheritance = issues["app.document.sharing_inheritance"]
    assert inheritance.fatal and "invalid Document sharing intent grants" in inheritance.message
    for key, fatal in (("app.document.effective_access", True), ("test.optional_dependent", False)):
        assert issues[key].fatal is fatal and "blocked by app.document.sharing_inheritance" in issues[key].message
    independent.assert_awaited_once()
    async with get_db_session() as db:
        assert await db.get(ShareEffectiveAccess, stale_id) is not None


@pytest.mark.asyncio
@pytest.mark.parametrize("direct_commands", [False, True])
async def test_previous_runtime_routes_both_ordered_reconcilers_without_compiled_discovery(
    monkeypatch, direct_commands,
):
    from app.document import effective_sharing, sharing_inheritance

    binary = runtime_binary(RuntimeFeature.DOCUMENT_SHARING_INHERITANCE)
    assert binary is not None
    available = {RuntimeFeature.DOCUMENT_EFFECTIVE_ACCESS, RuntimeFeature.DOCUMENT_SHARING_INHERITANCE}
    monkeypatch.setattr(dbadmin, "runtime_binary", lambda feature: binary if direct_commands and feature in available else None)
    inheritance = AsyncMock(return_value=0)
    access = AsyncMock()
    monkeypatch.setattr(sharing_inheritance, "reconcile_sharing", inheritance)
    monkeypatch.setattr(effective_sharing, "project_document_access", access)
    commands = AsyncMock(side_effect=[b'{"status":"reconciled","changed":0}', b'{"status":"reconciled"}'])
    monkeypatch.setattr(dbadmin, "run_postgres_command", commands)
    registered: list[DbAdminReconciler] = []
    registry = DbAdminRegistry()
    monkeypatch.setattr(registry, "register_reconciler", registered.append)

    def unexpected_group(*args):
        pytest.fail("An older runtime must not be asked for the compiled Document group")

    monkeypatch.setattr(registry, "register_native_reconcilers", unexpected_group)
    dbadmin.register_sharing_reconcilers(registry)
    prerequisite, dependent = registered
    assert prerequisite.key == "app.document.sharing_inheritance" and prerequisite.depends_on == ()
    assert dependent.key == "app.document.effective_access" and dependent.depends_on == (prerequisite.key,)
    session = object()
    await prerequisite.handler(session)
    await dependent.handler(session)
    if direct_commands:
        assert [call.args[1] for call in commands.await_args_list] == [
            "document-reconcile-sharing-inheritance", "document-reconcile-effective-access",
        ]
        inheritance.assert_not_awaited()
        access.assert_not_awaited()
    else:
        inheritance.assert_awaited_once_with()
        access.assert_awaited_once_with(session)
        commands.assert_not_awaited()


@pytest.mark.asyncio
async def test_standalone_preparation_repairs_document_inheritance_then_full_effective_access(committed_database):
    assert settings.APP_ENV == "test" and settings.POSTGRES_DB.startswith("test_concurrency_")
    async with get_db_session() as db:
        owner, reader, intruder = human("owner"), human("reader"), human("intruder")
        db.add_all([owner, reader, intruder])
        await db.flush()
        folder = DocumentTag(name="Synthetic root", user_id=owner.id)
        child, unrelated = item("Synthetic descendant", owner.id), item("Synthetic private", owner.id)
        db.add_all([folder, child, unrelated])
        await db.flush()
        child_share, unrelated_share, reader_id, intruder_id = child.share_id, unrelated.share_id, reader.id, intruder.id
        db.add_all([
            DocumentTagAssignment(tag_id=folder.id, document_id=child.id),
            DocumentSharingIntent(share_id=folder.share_id,
                                  grants=[{"kind": "user", "id": reader_id, "can_write": True}]),
            # Only the full second phase touches this unchanged private document.
            ShareEffectiveAccess(share_id=unrelated_share, user_id=intruder_id, can_write=True),
        ])

    binary = runtime_binary(RuntimeFeature.DOCUMENT_SHARING_CATALOGUE)
    assert binary is not None
    server = await asyncio.create_subprocess_exec(
        binary, "serve-native-http", "--bootstrap-compiled", "127.0.0.1:0",
        env={**os.environ, "PATH": "/nonexistent", "POSTGRES_DB": settings.POSTGRES_DB},
        stdout=asyncio.subprocess.DEVNULL, stderr=asyncio.subprocess.PIPE,
    )
    ready = False
    try:
        assert server.stderr is not None
        diagnostics: deque[bytes] = deque(maxlen=8)
        async with asyncio.timeout(90):
            receipt = None
            while line := await server.stderr.readline():
                diagnostics.append(line)
                if line.startswith(b"Native DbAdmin bootstrap "):
                    receipt = json.loads(line.removeprefix(b"Native DbAdmin bootstrap "))
                if line.startswith(b"Native HTTP listening on "):
                    address = line.removeprefix(b"Native HTTP listening on ").strip().decode("ascii")
                    break
            else:
                pytest.fail(f"Standalone Document preparation closed before readiness "
                            f"(exit {await server.wait()}): {b''.join(diagnostics).decode(errors='replace')}")
            assert receipt is not None and receipt["schema"] == "current"
            keys = [entry["key"] for entry in receipt["compiled_data"]]
            assert keys.index("app.document.sharing_inheritance") < keys.index("app.document.effective_access")
            async with httpx.AsyncClient(base_url=f"http://{address}", timeout=5, trust_env=False) as client:
                assert (await client.get("/api/health/ready")).status_code == 200
            ready = True
            async with get_db_session() as db:
                assert await db.scalar(select(ShareEffectiveAccess.can_write).where(
                    ShareEffectiveAccess.share_id == child_share, ShareEffectiveAccess.user_id == reader_id,
                )) is True
                assert await db.scalar(select(ShareEffectiveAccess.id).where(
                    ShareEffectiveAccess.share_id == unrelated_share, ShareEffectiveAccess.user_id == intruder_id,
                )) is None
    finally:
        if server.returncode is None:
            server.terminate()
        try:
            _, stderr = await asyncio.wait_for(server.communicate(), 10)
            if ready:
                assert server.returncode == 0, stderr
        finally:
            if server.returncode is None:
                server.kill()
                await server.wait()
