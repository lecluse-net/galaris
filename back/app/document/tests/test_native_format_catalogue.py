"""Keep the built-in editor identity available behind the real Document RBAC."""

import httpx
import pytest
from sqlalchemy import delete, select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from core.authorize.models import Assignment, Privilege, Role, RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password


_ROUTE = "/api/documents/formats"


@pytest.mark.asyncio
async def test_standalone_advertises_the_builtin_text_editor_under_live_document_privileges(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "Synthetic credential for the Document format catalogue"
    privileges = ("DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN", "SERVICE_ACCESS")
    actors: list[User] = []
    role_ids: list[int] = []
    async with committed_database.begin() as writer:
        codes = {entry.code: entry for entry in await writer.scalars(select(Privilege).where(Privilege.code.in_(privileges)))}
        assert set(codes) == set(privileges)
        hashed = encrypt_password(password)
        for index, code in enumerate(privileges):
            user = User(email=f"synthetic-document-formats-{index}@example.com", hashed_password=hashed, is_active=True)
            role = Role(code=f"synthetic-document-formats-{index}", privileges=[codes[code]])
            writer.add_all([user, role])
            await writer.flush()
            writer.add(Assignment(user_id=user.id, role_id=role.id, is_default=True))
            actors.append(user)
            role_ids.append(role.id)
        read_privilege_id = codes["DOCUMENT_ACCESS"].id

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app, raise_app_exceptions=False),
                          base_url="http://localhost") as legacy,
    ):
        async def token_for(account: User) -> dict[str, str]:
            login = await native.post("/api/auth/login-json", json={"email": account.email, "password": password})
            assert login.status_code == 200, login.text
            native.cookies.clear()
            return {"Authorization": f"Bearer {login.json()['access_token']}"}

        async def compare_status(headers: dict[str, str], status: int) -> tuple[httpx.Response, httpx.Response]:
            old = await legacy.get(_ROUTE, headers=headers)
            new = await native.get(_ROUTE, headers=headers)
            assert old.status_code == new.status_code == status, (old.text, new.text)
            if status != 200:
                assert old.json() == new.json()
            return old, new

        reader, editor, administrator, outsider = [await token_for(user) for user in actors]
        await compare_status({}, 401)
        await compare_status(outsider, 403)
        for bearer in (reader, editor, administrator):
            old, new = await compare_status(bearer, 200)
            [text, data, mindmap] = old.json()
            assert [item["code"] for item in (text, data, mindmap)] == ["text", "data", "mindmap"]
            assert (text["code"], text["version"], text["provider"]) == ("text", 1, "galaris")
            assert text["capability_complete"] and all(value == "native" for value in text["capabilities"].values())
            # The bundled Text editor and ordinary inline reads are served. Import,
            # export and thumbnail routes have not moved with this editor.
            capabilities = {name: "native" if name in {"editor", "preview", "embed"} else "unavailable"
                            for name in text["capabilities"]}
            assert new.json() == [{**text, "capabilities": capabilities, "capability_complete": False, "import_extensions": []}]

        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(RolePrivilege.role_id == role_ids[0],
                                                              RolePrivilege.privilege_id == read_privilege_id))
        await compare_status(reader, 403)
        await compare_status(editor, 200)
