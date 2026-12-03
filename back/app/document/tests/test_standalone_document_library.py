"""Exercise the browser's real read-only POST against Rust and FastAPI."""

from datetime import datetime, timezone
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import delete, select, text

from app.agent.models import Agent, AgentTeam, Title
from app.document import document_service
from app.document.models import DocumentListPosition, DocumentNesting, DocumentTag, DocumentTagAssignment, DocumentURL
from app.share import ShareGrant
from app.topic.models import Topic
from core.authorize import Assignment, Privilege, Role
from core.database import get_db_session
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.team.models import Team, TeamUser
from core.user.models import User
from core.user.user_service import encrypt_password


_ROUTE = "/api/documents/library"
_PASSWORD = "Synthetic password for the Document library"
_HIDDEN = "Synthetic invisible library document"
_ORPHAN = "synthetic-orphan-facet"
_BODY = "<p>Synthetic terrarium with unique moss article</p>"


@pytest.mark.asyncio
async def test_standalone_library_uses_live_rights_and_real_browser_filters(committed_database, monkeypatch):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    async with get_db_session() as writer:
        codes = ("DOCUMENT_ACCESS", "AGENT_MANAGE_ALL", "SERVICE_ACCESS")
        privileges = {p.code: p for p in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        role = Role(code="synthetic-library-reader", privileges=[privileges[codes[0]]])
        manager = Role(code="synthetic-library-global", privileges=[privileges[c] for c in codes[:2]])
        unrelated = Role(code="synthetic-library-unrelated", privileges=[privileges[codes[2]]])
        password = encrypt_password(_PASSWORD)
        caller, peer, admin = [User(email=f"synthetic-library-{name}@example.com", display_name=f"Synthetic {name}",
                                    hashed_password=password, is_active=True) for name in ("reader", "peer", "manager")]
        title = Title(label="Synthetic document bookkeeper", gender="N")
        team = Team(name="Synthetic document sharing team")
        topic = Topic(title="Synthetic moss research")
        writer.add_all([role, manager, unrelated, caller, peer, admin, title, team, topic])
        await writer.flush()
        writer.add_all(Assignment(user_id=user.id, role_id=assigned.id, is_default=True)
                       for user, assigned in ((caller, role), (peer, unrelated), (admin, manager)))
        managed, external, retired = [Agent(user_id=user.id, title_id=title.id, code=f"synthetic-library-{name}",
                                            first_name="Synthetic", last_name=name, agent_driver="internal")
                                      for user, name in ((caller, "managed"), (peer, "external"), (peer, "retired"))]
        writer.add_all([managed, external, retired, TeamUser(team_id=team.id, user_id=caller.id)])
        await writer.flush()
        writer.add(AgentTeam(agent_id=managed.id, team_id=team.id))
        await writer.commit()

        parent = await document_service.create_user_document(owner_user_id=caller.id, editor_agent_id=None,
                                                             title="Alpha Notebook", content=_BODY)
        data = await document_service.create_document(owner_agent_id=managed.id, title="Beta Data", content='{"synthetic": true}',
                                                       task_id=None, document_format="data", keywords=["Moss"])
        shared = await document_service.create_document(owner_agent_id=external.id, title="Gamma shared", content=_BODY,
                                                         task_id=None, keywords=["Fieldwork"])
        direct = await document_service.create_user_document(owner_user_id=peer.id, editor_agent_id=None,
                                                             title="Delta direct human", content=_BODY)
        hidden = await document_service.create_document(owner_agent_id=external.id, title=_HIDDEN, content=_BODY,
                                                         task_id=None, keywords=["hidden-facet"])
        orphan = await document_service.create_document(owner_agent_id=retired.id, title="Retired-only document", content=_BODY,
                                                         task_id=None, keywords=[_ORPHAN])
        expired = await document_service.create_user_document(owner_user_id=caller.id, editor_agent_id=None,
                                                              title="Should not appear after expiry", content=_BODY)
        now = datetime(2026, 1, 21, 12, 0, tzinfo=timezone.utc)
        parent.topic_id = topic.id
        expired.valid_until = now
        retired.deleted_at = now
        folder = DocumentTag(user_id=caller.id, name="Synthetic owned folder")
        private_folder = DocumentTag(user_id=peer.id, name="Synthetic private folder")
        writer.add_all([folder, private_folder])
        await writer.flush()
        subfolder = DocumentTag(user_id=caller.id, name="Synthetic nested folder", parent_id=folder.id)
        writer.add(subfolder)
        await writer.flush()
        writer.add_all([
            ShareGrant(share_id=shared.share_id, team_id=team.id, can_write=False),
            ShareGrant(share_id=direct.share_id, user_id=caller.id, can_write=True),
            ShareGrant(share_id=direct.share_id, agent_id=managed.id, can_write=False),
            DocumentListPosition(user_id=caller.id, document_id=shared.id, at_root=True, position=4),
            DocumentTagAssignment(tag_id=subfolder.id, document_id=parent.id, position=2),
            DocumentTagAssignment(tag_id=private_folder.id, document_id=direct.id, position=9),
            DocumentNesting(user_id=caller.id, document_id=data.id, parent_document_id=parent.id, position=3),
            DocumentURL(document_id=parent.id, url="https://example.test/synthetic-library-source"),
        ])
        await writer.commit()
        for item, moment in ((parent, 3), (data, 2), (shared, 1), (direct, 0)):
            await writer.execute(text("UPDATE documents SET created_at=:value,updated_at=NULL WHERE id=:id"),
                                 {"value": now.replace(hour=moment), "id": item.id})
        await writer.commit()
        alpha, beta, gamma, delta, hidden_id, orphan_id = map(str, (parent.id, data.id, shared.id, direct.id, hidden.id, orphan.id))
        branch, secret_branch = str(folder.id), str(private_folder.id)
        users = caller.email, peer.email, admin.email
        managed_id, caller_id, share, team_id = managed.id, caller.id, shared.share_id, team.id
        topic_id = str(topic.id)

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app, raise_app_exceptions=False),
                          base_url="http://localhost") as legacy,
    ):
        async def token_for(email):
            signed = await native.post("/api/auth/login-json", json={"email": email, "password": _PASSWORD})
            assert signed.status_code == 200, signed.text
            native.cookies.clear()
            return {"Authorization": f"Bearer {signed.json()['access_token']}"}

        actor, blocked, global_actor = [await token_for(email) for email in users]

        async def compare(filters, headers=actor, *, status=200):
            old = await legacy.post(_ROUTE, json=filters, headers=headers)
            new = await native.post(_ROUTE, json=filters, headers=headers)
            assert old.status_code == new.status_code == status, (old.text, new.text)
            if status != 422:
                assert old.json() == new.json(), (filters, old.json(), new.json())
            if status == 200:
                assert "no-store" in new.headers["cache-control"]
                assert _BODY not in new.text
            return new.json()

        def ids(page):
            return [entry["item"]["id"] for entry in page["entries"]]

        # Exact ordinary flat library request, with facets on the initial page.
        main_filters = {"query": "", "keyword": None, "limit": 50, "offset": 0, "classification": "all",
                        "topic_classification": "all", "agent_classification": "all", "tag_id": None,
                        "include_owners": True, "include_keywords": True, "sort_by": "title", "sort_desc": False}
        first = await compare(main_filters)
        assert ids(first) == [alpha, beta, delta, gamma]
        assert first["keywords"] == ["Fieldwork", "Moss"] and first["total"] == 4
        by_id = {entry["item"]["id"]: entry for entry in first["entries"]}
        assert by_id[alpha]["user_access"] == {"can_read": True, "can_write": True}
        assert by_id[beta]["writable_agent_ids"] == [managed_id] and not by_id[beta]["user_access"]["can_read"]
        assert by_id[gamma]["agent_ids"] == [managed_id] and not by_id[gamma]["item"]["access"]["can_write"]
        assert by_id[delta]["item"]["access"]["can_write"] and by_id[delta]["tags"] == []
        assert by_id[alpha]["children_count"] == 1 and by_id[beta]["parent_document_id"] == alpha
        assert any(owner["id"] == caller_id and owner["is_current_user"] for owner in first["owners"])

        await compare({}, {}, status=401)
        await compare({}, blocked, status=403)
        await compare({"limit": 501}, status=422)
        await compare({"created_from": "2026-01-21"}, status=422)
        await compare({"tag_id": secret_branch}, status=404)
        await compare({"parent_document_id": hidden_id}, status=404)
        await compare({"tag_id": branch, "parent_document_id": alpha}, status=422)

        page = await compare({"include_keywords": False, "limit": 1, "offset": 1, "sort_by": "created_at", "sort_desc": True})
        assert ids(page) == [beta] and page["has_more"] and page["keywords"] == []
        assert ids(await compare({"limit": 1, "offset": 4, "include_owners": True})) == []
        assert ids(await compare({"query": "  moss article  ", "keyword": " Fieldwork "})) == [gamma]
        assert ids(await compare({"document_ids": [alpha, hidden_id]})) == [alpha]
        assert ids(await compare({"document_ids": []})) == []
        assert ids(await compare({"topic_id": topic_id, "topic_classification": "classified"})) == [alpha]
        assert ids(await compare({"agent_classification": "classified", "document_format": "data"})) == [beta]
        assert ids(await compare({"without_keywords": True, "owner_kind": "user", "owner": caller_id})) == [alpha]
        assert ids(await compare({"updated_from": "2026-01-21T02:00:00Z", "updated_until": "2026-01-21T03:00:00Z"})) == [beta]
        assert ids(await compare({"classification": "root", "sort_by": "position", "include_tree_ranges": True})) == [gamma]
        assert ids(await compare({"classification": "unclassified"})) == [delta]
        assert ids(await compare({"tag_id": branch, "include_descendants": True})) == [alpha, beta]
        assert ids(await compare({"tag_id": branch, "include_descendants": False})) == []
        assert ids(await compare({"parent_document_id": alpha, "include_descendants": False})) == [beta]

        # Management of every *live* Agent is not a grant to a retired owner.
        # The historical global prefilter does count that row and its facet,
        # but even FastAPI does not return the inaccessible entry itself.
        old = await legacy.post(_ROUTE, json={}, headers=global_actor)
        new = await native.post(_ROUTE, json={}, headers=global_actor)
        assert old.status_code == new.status_code == 200, (old.text, new.text)
        assert ids(old.json()) == ids(new.json()) and orphan_id not in ids(new.json())
        assert old.json()["total"] == new.json()["total"] + 1 and _ORPHAN in old.json()["keywords"]
        assert _ORPHAN not in new.text

        async with committed_database.begin() as writer:
            await writer.execute(delete(ShareGrant).where(ShareGrant.share_id == share, ShareGrant.team_id == team_id))
            # Seed metadata only for the virtual ranges. This test never loads
            # content or revisions for the rows that make up the boundaries.
            await writer.execute(text("""
                WITH seeds AS MATERIALIZED (
                  SELECT gen_random_uuid() AS id, gen_random_uuid() AS share_id, i FROM generate_series(1,101) i
                ), shares AS (
                  INSERT INTO share_configs(id,resource_kind) SELECT share_id,'document' FROM seeds RETURNING id
                )
                INSERT INTO documents(id,owner_user_id,share_id,share_kind,title,provider_code,resource_id,content_hash)
                SELECT s.id,:owner,s.share_id,'document','Synthetic range '||lpad(s.i::text,3,'0'),'native',s.id::text,repeat('0',64)
                FROM seeds s JOIN shares h ON h.id=s.share_id
            """), {"owner": caller_id})
        assert ids(await compare({"document_ids": [gamma]})) == []
        ranges = await compare({"query": "Synthetic range", "limit": 1, "include_tree_ranges": True})
        assert ranges["total"] == 101 and ranges["has_more"]
        assert ranges["tree_ranges"] == [
            {"offset": 0, "size": 100, "first_title": "Synthetic range 001", "last_title": "Synthetic range 100"},
            {"offset": 100, "size": 100, "first_title": "Synthetic range 101", "last_title": "Synthetic range 101"},
        ]
