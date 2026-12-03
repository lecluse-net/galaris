"""Exercise the application-level Document canaries through both HTTP servers."""

from uuid import uuid4

import httpx
import pytest
from sqlalchemy import delete, select

from app.agent.models import Agent, Title
from app.document import document_service, resource_service
from app.document.data import service as datasets
from app.document.schemas import DocumentPayload, DocumentSourceCreate, DocumentUpdate
from app.share import ShareGrant
from core.authorize import Assignment, Privilege, Role
from core.database import get_db_session
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password

FIRST = "<p>Synthetic terrarium · première version.</p>"
CURRENT = "<p>Synthetic terrarium · deuxième version.</p>"
SUMMARY = "<p>Description synthétique à conserver.</p>"
FIRST_DATA = ' {"fixture": [false, "é", null]}\n'
CURRENT_DATA = '{\n  "fixture": [true, "é", null]\n}\n'
PASSWORD = "Synthetic document restore fixture 47"


@pytest.mark.asyncio
async def test_native_document_restore_reads_match_real_python_and_recheck_shares(committed_database, monkeypatch):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    async with get_db_session() as writer:
        grants = {p.code: p for p in await writer.scalars(select(Privilege).where(
            Privilege.code == "DOCUMENT_ACCESS",
        ))}
        role = Role(code="synthetic-document-restore-reader", privileges=[grants["DOCUMENT_ACCESS"]])
        passhash = encrypt_password(PASSWORD)
        owner, unrelated, blocked = [
            User(email=f"synthetic-native-document-{label}@example.com", display_name=label,
                 hashed_password=passhash, is_active=True, language="en")
            for label in ("owner", "unrelated", "blocked")
        ]
        title = Title(label="Synthetic document restore title", gender="X")
        writer.add_all([owner, unrelated, blocked, title, role])
        await writer.flush()
        writer.add_all([Assignment(user_id=owner.id, role_id=role.id, is_default=True),
                        Assignment(user_id=unrelated.id, role_id=role.id, is_default=True)])
        agent = Agent(user_id=owner.id, title_id=title.id, code="synthetic-document-restore-agent",
                      first_name="Synthetic", last_name="Archive", agent_driver="internal")
        writer.add(agent)
        await writer.commit()
        agent_id = agent.id
        document = await document_service.create_document(
            owner_agent_id=agent_id, title="Synthetic terrarium", content=FIRST, task_id=None,
        )
        await resource_service.update_item(document.id, DocumentUpdate(
            expected_revision=1, payload=DocumentPayload(text=CURRENT),
        ), actor_agent_id=agent_id)
        await resource_service.update_summary(document.id, DocumentUpdate(
            payload=DocumentPayload(text=SUMMARY), keywords=["synthetic", "terrarium"],
        ), actor_agent_id=agent_id)
        await resource_service.add_item_source(document.id, DocumentSourceCreate(
            source_kind="fixture", source_ref="synthetic-restore-origin",
        ), actor_agent_id=agent_id)
        # A Dataset keeps its source JSON text, including formatting, in
        # canonical Document rows. Use its owner API to create both versions.
        data = await datasets.create(agent_id, title="Synthetic data archive", content=FIRST_DATA)
        await datasets.replace(data.id, agent_id, content=CURRENT_DATA, expected_revision=1)
        await writer.commit()
        doc_id, data_id = document.id, data.id
        doc_share, data_share = document.share_id, data.share_id
        people = owner.email, unrelated.email, blocked.email
        unrelated_id = unrelated.id

    document = f"/api/documents/{doc_id}"
    summary = f"{document}/summary?agent_id={agent_id}"
    history = f"{document}/content-revisions/1"
    dataset = f"/api/datasets/{data_id}"
    data_history = f"{dataset}/revisions/1"
    paths = (document, summary, history, dataset, data_history)

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(email):
            native.cookies.clear()
            opened = await native.post("/api/auth/login-json", json={"email": email, "password": PASSWORD})
            assert opened.status_code == 200, opened.text
            return {"Authorization": f"Bearer {opened.json()['access_token']}"}

        owner_headers, unrelated_headers, blocked_headers = [await login(email) for email in people]

        async def compare(url, headers=owner_headers, *, status=200):
            reference = await legacy.get(url, headers=headers)
            assert reference.status_code == status, reference.text
            response = await native.get(url, headers={**headers, "If-None-Match": '"obsolete-restore-fixture"'})
            assert response.status_code == status, response.text
            assert response.json() == reference.json(), (response.json(), reference.json())
            assert "no-store" in response.headers["cache-control"]
            return response.json()

        detail = await compare(document)
        assert detail["agent_id"] == agent_id and detail["item"]["revision"] == 2
        assert detail["item"]["payload"] == {"text": CURRENT, "base64": None}
        assert detail["item"]["source_refs"] == ["synthetic-restore-origin"]
        await compare(f"{document}?agent_id={agent_id}")
        described = await compare(summary)
        assert described["payload"]["text"] == SUMMARY and described["keywords"] == ["synthetic", "terrarium"]
        assert (await compare(history))["content"] == FIRST
        assert (await compare(dataset))["content"] == CURRENT_DATA
        assert (await compare(data_history))["content"] == FIRST_DATA
        await compare(f"/api/documents/{data_id}")
        await compare(f"{document}/content-revisions/95", status=404)
        await compare(f"{dataset}/revisions/95", status=404)
        await compare(f"/api/datasets/{doc_id}", status=404)
        await compare(f"/api/datasets/{uuid4()}", status=404)
        await compare(f"{document}/summary", status=403)

        for path, denied in zip(paths, (403, 404, 403, 404, 404), strict=True):
            await compare(path, unrelated_headers, status=denied)
            await compare(path, blocked_headers, status=403)

        # A human share changes the direct actor, but never confers control
        # of the other user's Agent. Revocation applies to retained history.
        async with committed_database.begin() as writer:
            writer.add_all([ShareGrant(share_id=share, user_id=unrelated_id, can_write=False)
                            for share in (doc_share, data_share)])
        direct = await compare(document, unrelated_headers)
        assert direct["agent_id"] is None and not direct["item"]["access"]["can_write"]
        await compare(history, unrelated_headers)
        assert (await compare(f"{document}/summary", unrelated_headers))["payload"]["text"] == SUMMARY
        await compare(summary, unrelated_headers, status=404)
        shared = await compare(dataset, unrelated_headers)
        assert not shared["can_write"] and not shared["can_manage"]
        await compare(data_history, unrelated_headers)
        async with committed_database.begin() as writer:
            await writer.execute(delete(ShareGrant).where(ShareGrant.user_id == unrelated_id))
        for path, denied in zip(paths, (403, 404, 403, 404, 404), strict=True):
            await compare(path, unrelated_headers, status=denied)
