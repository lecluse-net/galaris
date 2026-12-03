"""The library's personal folder catalogue is private and ordered in both servers."""

from base64 import b64encode
from datetime import datetime, timezone
from uuid import UUID

import httpx
import pytest
from sqlalchemy import delete, select

from app.document.models import DocumentTag
from core.authorize.models import Assignment, Privilege, Role, RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password


_ROUTE = "/api/documents/tags"
_PASSWORD = "Synthetic credential for the Document folders test"
_SVG = "data:image/svg+xml;base64," + b64encode(
    b'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><path d="M0 0L10 10"/></svg>',
).decode("ascii")


@pytest.mark.asyncio
async def test_native_personal_folders_match_fastapi_under_the_current_role(committed_database, monkeypatch):
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    async with committed_database.begin() as writer:
        codes = ("DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN", "AGENT_MANAGE_ALL", "SERVICE_ACCESS")
        privileges = {p.code: p for p in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        names = ("reader", "editor", "global", "denied")
        grants = ((codes[0],), (codes[1],), (codes[2], codes[3]), (codes[4],))
        roles = [Role(code=f"synthetic-folder-catalogue-{name}", privileges=[privileges[code] for code in assigned])
                 for name, assigned in zip(names, grants, strict=True)]
        password = encrypt_password(_PASSWORD)
        accounts = [User(email=f"synthetic-folder-catalogue-{name}@example.com", hashed_password=password, is_active=True)
                    for name in names]
        reader, editor, global_user, denied = accounts
        writer.add_all([*roles, *accounts])
        await writer.flush()
        writer.add_all([Assignment(user_id=user.id, role_id=role.id, is_default=True)
                        for user, role in zip(accounts, roles, strict=True)])
        first = UUID("00000000-0000-4000-8000-000000000101")
        second = UUID("00000000-0000-4000-8000-000000000102")
        root = DocumentTag(id=first, user_id=reader.id, name="Notebook", icon="folder:green", position=2)
        writer.add(root)
        await writer.flush()
        child = DocumentTag(id=second, user_id=reader.id, name="notebook", parent_id=root.id,
                            icon="/tag-icons/openmoji/2764-FE0F.svg", position=2)
        sibling = DocumentTag(user_id=reader.id, name="Zebra", icon="font:mdi:folder", position=2)
        owned = DocumentTag(user_id=reader.id, name="Aperture", icon=_SVG, position=5)
        earlier = DocumentTag(user_id=reader.id, name="Synthetic preceding folder", position=1)
        tombstone = DocumentTag(user_id=reader.id, name="Synthetic retired folder", position=0,
                                deleted_at=datetime(2026, 1, 21, tzinfo=timezone.utc))
        foreign = DocumentTag(user_id=global_user.id, name="Synthetic private manager folder", position=0)
        writer.add_all([child, sibling, owned, earlier, tombstone, foreign])
        await writer.flush()
        read_role_id, read_privilege_id = roles[0].id, privileges[codes[0]].id
        owner_id, global_id, editor_id = reader.id, global_user.id, editor.id
        expected_ids = earlier.id, root.id, child.id, sibling.id, owned.id
        foreign_id, archived_id = str(foreign.id), str(tombstone.id)

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app, raise_app_exceptions=False),
                          base_url="http://localhost") as legacy,
    ):
        async def token_for(account):
            signed = await native.post("/api/auth/login-json", json={"email": account.email, "password": _PASSWORD})
            assert signed.status_code == 200, signed.text
            native.cookies.clear()
            return {"Authorization": f"Bearer {signed.json()['access_token']}"}

        async def compare(headers, status=200, suffix=""):
            old = await legacy.get(_ROUTE + suffix, headers=headers)
            new = await native.get(_ROUTE + suffix, headers=headers)
            assert old.status_code == new.status_code == status, (old.text, new.text)
            assert old.json() == new.json(), (old.json(), new.json())
            if status == 200:
                assert new.headers["cache-control"] == "private, no-store"
            return new.json()

        owner_headers, editor_headers, admin_headers, denied_headers = [await token_for(user) for user in accounts]
        result = await compare(owner_headers)
        assert result["user_id"] == owner_id
        assert [tag["id"] for tag in result["tags"]] == list(map(str, expected_ids))
        assert [tag["icon"] for tag in result["tags"]] == [None, "folder:green", "emoji:2764", "font:mdi:folder", _SVG]
        assert result["tags"][2]["parent_id"] == str(first)
        assert all(tag["memory_item_id"] is None for tag in result["tags"])
        assert all(tag["id"] not in (foreign_id, archived_id) for tag in result["tags"])
        assert await compare(editor_headers) == {"user_id": editor_id, "tags": []}
        global_catalogue = await compare(admin_headers, suffix=f"?user_id={owner_id}")
        assert global_catalogue["user_id"] == global_id and [tag["id"] for tag in global_catalogue["tags"]] == [foreign_id]
        await compare({}, 401)
        await compare(denied_headers, 403)
        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(RolePrivilege.role_id == read_role_id,
                                                              RolePrivilege.privilege_id == read_privilege_id))
        await compare(owner_headers, 403)
