"""Privilege presentation edits never change a role's effective rights."""

import httpx
import pytest
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from core.authorize.models import Assignment, Privilege, PrivilegeList, Role, RolePrivilege
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_privilege_group_editor_preserves_live_grants(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "Synthetic privilege editor 729"
    hashed = encrypt_password(password)
    async with committed_database.begin() as writer:
        manage = await writer.scalar(select(Privilege).where(Privilege.code == "MANAGE_PRIVILEGE"))
        assert manage is not None
        admin_privilege = await writer.scalar(select(RolePrivilege.privilege_id).join(
            Role, Role.id == RolePrivilege.role_id,
        ).where(Role.code == "admin").limit(1))
        assert admin_privilege is not None
        removable = Privilege(code="SYNTHETIC_LIVE_COLOUR")
        original = PrivilegeList(display_name="Synthetic original group", translation_key="synthetic.groups.original")
        editor_role = Role(code="synthetic-privilege-editor", privileges=[manage])
        member_role = Role(code="synthetic-privilege-member", privileges=[removable])
        editor = User(email="privilege-editor@example.com", hashed_password=hashed, is_active=True)
        member = User(email="privilege-member@example.com", hashed_password=hashed, is_active=True)
        writer.add_all([removable, original, editor_role, member_role, editor, member])
        await writer.flush()
        removable.privilege_list_id = original.id
        writer.add_all([
            Assignment(user_id=editor.id, role_id=editor_role.id, is_default=True),
            Assignment(user_id=member.id, role_id=member_role.id, is_default=True),
        ])
        group_id, grant_id = original.id, removable.id
        editor_email, member_email = editor.email, member.email

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app, raise_app_exceptions=False),
                          base_url="http://localhost") as legacy,
    ):
        async def token(email: str) -> dict[str, str]:
            native.cookies.clear()  # Independent browser sessions for the two accounts.
            login = await native.post("/api/auth/login-json", json={"email": email, "password": password})
            assert login.status_code == 200, login.text
            return {"Authorization": f"Bearer {login.json()['access_token']}"}

        async def calls(method: str, resource: str, expected: int, *, data: object = None,
                        headers: dict[str, str] | None = None, server: httpx.AsyncClient = native) -> httpx.Response:
            result = await server.request(method, f"/api/authorize/{resource}",
                                          headers=editor_token if headers is None else headers, json=data)
            assert result.status_code == expected, result.text
            return result

        editor_token, member_token = await token(editor_email), await token(member_email)
        await calls("POST", "privilege-lists", 403, data={"display_name": "Forbidden"}, headers=member_token)
        protected = f"privileges/{admin_privilege}"
        assert (await calls("DELETE", protected, 409)).json() == (
            await calls("DELETE", protected, 409, server=legacy)
        ).json()
        definitions = "privileges"
        legacy_value = (await calls("POST", definitions, 201, server=legacy,
                                    data={"code": "SYNTHETIC_ORACLE_COLOUR"})).json()
        new_value = (await calls("POST", definitions, 201, data={"code": "SYNTHETIC_NEW_COLOUR"})).json()
        assert {k: v for k, v in new_value.items() if k not in {"id", "code"}} == {
            k: v for k, v in legacy_value.items() if k not in {"id", "code"}
        }
        await calls("POST", definitions, 400, data={"code": new_value["code"]})
        new_group = (await calls("POST", "privilege-lists", 201,
                                 data={"display_name": "Synthetic moved group"})).json()
        assert new_group["privileges"] == [] and new_group["translation_key"] is None
        await calls("POST", "privilege-lists", 400, data={"display_name": new_group["display_name"]})
        renamed = (await calls("PUT", f"privilege-lists/{group_id}", 200,
                               data={"display_name": "Synthetic renamed group"})).json()
        assert renamed["translation_key"] is None
        assert [row["id"] for row in renamed["privileges"]] == [grant_id]

        group_path = f"privilege-lists/{new_group['id']}"
        members = {"privilege_ids": [grant_id]}
        moved = (await calls("POST", f"{group_path}/privileges", 200, data=members)).json()
        assert [row["id"] for row in moved["privileges"]] == [grant_id]
        emptied = (await calls("DELETE", f"privilege-lists/{group_id}/privileges", 200, data=members)).json()
        assert emptied["privileges"] == []
        assert (await calls("GET", "my-privileges", 200, headers=member_token)).json() == ["SYNTHETIC_LIVE_COLOUR"]
        assert not (await calls("DELETE", group_path, 204)).content
        async with committed_database() as db:
            row = await db.get(Privilege, grant_id)
            assert row is not None and row.privilege_list_id is None
        assert (await calls("GET", "my-privileges", 200, headers=member_token)).json() == ["SYNTHETIC_LIVE_COLOUR"]
        assert not (await calls("DELETE", f"privileges/{grant_id}", 204)).content
        await calls("DELETE", f"privileges/{grant_id}", 404)
        assert (await calls("GET", "my-privileges", 200, headers=member_token)).json() == []
