"""Remembered permissions are scoped before search, counts and pagination."""

from datetime import datetime, timedelta, timezone
from uuid import UUID

import httpx
import pytest
from sqlalchemy import delete, select, update

from app.agent import Agent, AgentTeamModel, Title
from app.messenger.models import Interaction, PermissionDecision
from core.authorize import Assignment, Privilege, Role, RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.team import TeamModel, TeamUserModel
from core.user import UserModel, create_access_token


@pytest.mark.asyncio
async def test_remembered_permission_page_matches_python_and_live_management_scope(
    committed_database, monkeypatch,
):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    stamp = datetime(2026, 5, 1, 10, 0, 0, 123456, tzinfo=timezone.utc)
    now = datetime.now(timezone.utc)
    async with committed_database.begin() as writer:
        codes = ("PERMISSION_ACCESS", "PERMISSION_REVOKE", "AGENT_MANAGE_ALL", "CHAT_ACCESS")
        privileges = {p.code: p for p in (await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))).all()}
        owner = UserModel(email="synthetic-decision-owner@example.test", display_name="Synthetic approver", hashed_password="unused", is_active=True, language="en")
        peer = UserModel(email="synthetic-decision-peer@example.test", display_name="", hashed_password="unused", is_active=True, language="en")
        team_reader = UserModel(email="synthetic-decision-team@example.test", hashed_password="unused", is_active=True, language="en")
        basic, global_, revoke, denied = (
            Role(code="synthetic-decision-reader", privileges=[privileges["PERMISSION_ACCESS"]]),
            Role(code="synthetic-decision-global", privileges=[privileges["PERMISSION_ACCESS"], privileges["AGENT_MANAGE_ALL"]]),
            Role(code="synthetic-decision-revoker", privileges=[privileges["PERMISSION_REVOKE"]]),
            Role(code="synthetic-decision-denied", privileges=[privileges["CHAT_ACCESS"]]),
        )
        title = Title(label="Synthetic permission fixture", gender="F")
        team = TeamModel(name="Synthetic dialogue is not management")
        writer.add_all([owner, peer, team_reader, basic, global_, revoke, denied, title, team])
        await writer.flush()
        for user, role in [(owner, basic), (owner, global_), (owner, denied), (peer, revoke), (team_reader, basic)]:
            writer.add(Assignment(user_id=user.id, role_id=role.id, is_default=(role == basic or role == revoke)))
        def agent(code, manager, retired=False):
            return Agent(code=code, user_id=manager.id, title_id=title.id, first_name="Synthetic", last_name="Agent",
                         deleted_at=stamp if retired else None)

        local = agent("synthetic-permission-local", owner)
        external = agent("synthetic-permission-peer", peer)
        retired = agent("synthetic-permission-retired", owner, retired=True)
        writer.add_all([local, external, retired])
        await writer.flush()
        writer.add_all([AgentTeamModel(agent_id=external.id, team_id=team.id), TeamUserModel(team_id=team.id, user_id=owner.id),
                        TeamUserModel(team_id=team.id, user_id=team_reader.id)])
        options = [{"id": "allow", "label": "Permit", "aliases": ["not exposed"]}, {"id": "deny", "label": "Deny"}]
        # A question belongs to one PermissionDecision. Messenger's _notify
        # keys it to that decision, and _answer demands the same linked ID.
        interactions = {serial: Interaction(
            reference=f"perm-{serial}", kind="remembered_permission", title="Synthetic request", body=body,
            status=status, expires_at=expiry, options=options,
            metadata_={"permission_decision_id": str(UUID(int=9000 + serial))},
        ) for serial, body, status, expiry in [
            (1, "Visible prompt body", "PENDING", None),
            (2, "Expired prompt body", "PENDING", now - timedelta(days=1)),
            (3, "Resolved prompt body", "RESOLVED", now + timedelta(days=1)),
            (4, "Already answered prompt", "RESOLVED", now + timedelta(days=1)),
            (7, "Private peer prompt", "PENDING", now + timedelta(days=1)),
        ]}
        writer.add_all(list(interactions.values()))
        await writer.flush()

        def decision(serial, target, approver, value, question, key, *, interaction=None, deleted=False):
            return PermissionDecision(id=UUID(int=9000 + serial), agent_id=target.id, approver_user_id=approver.id,
                allowed=value, question=question, permission_key=key, interaction_id=interaction.id if interaction else None,
                created_at=stamp, answered_at=None if value is None else stamp.replace(microsecond=0),
                deleted_at=stamp if deleted else None)

        records = [
            decision(1, local, owner, None, "Risk %_ requested", "request-one", interaction=interactions[1]),
            decision(2, local, owner, None, "Risk not a wildcard", "request-two", interaction=interactions[2]),
            decision(3, local, owner, None, "Resolved but not set", "Scope %_ three", interaction=interactions[3]),
            decision(4, local, owner, True, "Settled grant", "accepted", interaction=interactions[4]),
            decision(5, local, owner, False, "Settled denial", "denied"),
            decision(6, local, peer, True, "Previous manager's grant", "old-approver"),
            decision(7, external, peer, None, "Peer-only original", "peer", interaction=interactions[7]),
            decision(8, retired, owner, True, "Retired agent", "retired"),
            decision(9, local, owner, True, "Soft-deleted permission", "deleted", deleted=True),
        ]
        writer.add_all(records)

        def credential(user, role):
            token = create_access_token({"sub": user.email, "user_id": user.id, "role_id": role.id,
                                         "auth_version": user.auth_version})
            return {"Authorization": f"Bearer {token}"}

        scoped, worldwide, outsider, peer_token, nope = (credential(owner, basic), credential(owner, global_),
            credential(team_reader, basic), credential(peer, revoke), credential(owner, denied))
        local_id, peer_agent, peer_user = local.id, external.id, peer.id
        role_id, privilege_id = basic.id, privileges["PERMISSION_ACCESS"].id
        ids = [str(record.id) for record in records]

    url = "/api/messenger/permissions"
    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app, raise_app_exceptions=False),
                          base_url="http://localhost") as legacy,
    ):
        async def same(headers=scoped, status=200, **params):
            old = await legacy.get(url, headers=headers, params=params)
            assert old.status_code == status, old.text
            new = await native.get(url, headers=headers, params=params)
            assert new.status_code == status, new.text
            expected, actual = old.json(), new.json()
            if expected != actual and status == 200:
                assert {k: v for k, v in actual.items() if k != "items"} == {
                    k: v for k, v in expected.items() if k != "items"
                }
                assert [row["id"] for row in actual["items"]] == [row["id"] for row in expected["items"]]
                for a, e in zip(actual["items"], expected["items"], strict=True):
                    changed = {key: (e.get(key), a.get(key)) for key in e.keys() | a.keys()
                               if key not in e or key not in a or e[key] != a[key]}
                    assert not changed, f"{e['permission_key']} differs (FastAPI, Rust): {changed!r}"
            assert actual == expected
            return actual

        all_ = await same()
        assert all_["total"] == 6 and all_["counts"] == {"allowed": 2, "denied": 1, "pending": 3}
        assert [row["id"] for row in all_["items"]] == ids[:6]
        one, expired, resolved, allowed, denied_row, stale = all_["items"]
        assert one["question"] == "Visible prompt body" and one["can_answer"] and not one["can_decide"]
        assert one["options"] == [{"id": option["id"], "label": option["label"]} for option in options]
        assert expired["question"] == "Expired prompt body" and not expired["can_answer"] and not expired["options"]
        assert resolved["question"] == "Resolved prompt body" and not resolved["can_answer"]
        assert allowed["question"] == "Settled grant" and allowed["can_decide"] and denied_row["can_decide"]
        assert not allowed["can_answer"] and not allowed["options"]
        assert stale["approver_label"] == str(peer_user) and not stale["active"] and not stale["can_decide"]
        second = await same(pending="yes", offset="1.0", limit=1)
        assert second["total"] == 3 and second["counts"] == all_["counts"] and second["items"] == [expired]
        assert (await same(allowed="false", pending="no"))["items"] == [denied_row]
        assert (await same(allowed="true", pending="true"))["total"] == 0
        page = await same(offset=2, limit=2)
        assert page["total"] == all_["total"] and page["counts"] == all_["counts"] and page["items"] == [resolved, allowed]
        assert (await same(offset=501))["items"] == []
        assert (await same(q="  %_ "))["items"] == [one, resolved]
        assert (await same(q="visible prompt body"))["total"] == 0
        assert (await same(agent_id=peer_agent))["total"] == 0
        assert (await same(outsider))["total"] == 0
        assert (await same(peer_token))["items"][0]["can_answer"]
        full = await same(worldwide, limit=500)
        assert [row["id"] for row in full["items"]] == ids[:8]
        assert not full["items"][-1]["active"] and not full["items"][-2]["can_answer"]
        await same(nope, 403)
        await same(None, 401)
        await same(status=422, agent_id=0, allowed="secretish", pending="invalid", q="x" * 501, offset=-1, limit=501)

        async with committed_database.begin() as writer:
            await writer.execute(update(Agent).where(Agent.id == local_id).values(user_id=peer_user))
        assert (await same())["total"] == 0
        assert not (await same(worldwide, agent_id=local_id))["items"][0]["can_answer"]
        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(RolePrivilege.role_id == role_id, RolePrivilege.privilege_id == privilege_id))
        await same(scoped, 403)
