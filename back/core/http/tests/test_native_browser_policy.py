"""Exercise the browser boundary on the assembled standalone API."""

import httpx
import pytest
from sqlalchemy import update
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from core.http.tests.test_native_http import _standalone
from core.params.consts import Params
from core.params.models import Param
from core.settings import settings


@pytest.mark.asyncio
@pytest.mark.usefixtures("committed_database")
async def test_frontend_origin_can_preflight_without_widening_other_origins() -> None:
    from main import app

    origin = settings.APP_HOST
    foreign = "https://synthetic-foreign-origin.example.com"
    preflight = {
        "Access-Control-Request-Method": "PUT",
        "Access-Control-Request-Headers": "authorization, content-type, x-request-id",
    }
    names = (
        "access-control-allow-credentials", "access-control-allow-methods", "access-control-allow-headers",
        "access-control-max-age", "access-control-allow-origin", "vary",
    )
    async with (
        _standalone(settings.POSTGRES_DB, app_host=origin) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app, raise_app_exceptions=False),
                          base_url="http://localhost") as legacy,
    ):
        for requested_origin, method, private, status_code in (
            (origin, "PUT", False, 200), (origin, "QUERY", False, 200), (foreign, "PUT", False, 400),
            (origin, "TRACE", False, 400), (origin, "PUT", True, 400),
        ):
            headers = {**preflight, "Origin": requested_origin, "Access-Control-Request-Method": method}
            if private:
                headers["Access-Control-Request-Private-Network"] = "true"
            reference = await legacy.options("/api/health/live", headers=headers)
            result = await native.options("/api/health/live", headers=headers)
            assert result.status_code == reference.status_code == status_code
            assert result.text == reference.text
            assert {name: result.headers.get(name) for name in names} == {
                name: reference.headers.get(name) for name in names
            }
        for path, code in (("/api/health/live", 200), ("/api/synthetic-not-found", 404)):
            allowed = await native.get(path, headers={"Origin": origin})
            assert allowed.status_code == code
            assert allowed.headers["access-control-allow-origin"] == origin
            assert allowed.headers["access-control-allow-credentials"] == "true"
            assert "Origin" in allowed.headers["vary"]
            assert allowed.headers["x-content-type-options"] == "nosniff"
            denied = await native.get(path, headers={"Origin": foreign})
            assert denied.status_code == code
            anonymous_origin = await native.get(path)
            for result in (denied, anonymous_origin):
                assert "access-control-allow-origin" not in result.headers
                assert "Origin" in result.headers["vary"]
        no_preflight = await native.options("/api/health/live", headers={"Origin": origin})
        assert no_preflight.status_code == 405
        assert "access-control-allow-methods" not in no_preflight.headers


@pytest.mark.asyncio
async def test_http_accepts_only_configured_hosts_and_the_current_runtime_alias(
    committed_database: async_sessionmaker[AsyncSession],
) -> None:
    async def set_runtime_host(host: str) -> None:
        async with committed_database.begin() as writer:
            await writer.execute(update(Param).where(Param.name == Params.HARNESS_MANAGER_GALARIS_API_URL)
                                 .values(value=f"https://{host}/api"))

    first, second = "first-runtime.example.com", "second-runtime.example.com"
    await set_runtime_host(first)
    async with _standalone(settings.POSTGRES_DB, app_host="https://public.example.com:8443",
                           allowed_hosts="partner.example.com, *.mesh.example.com") as native:
        for host in ("backend", "PUBLIC.example.com:8443", "partner.example.com", "node.mesh.example.com", first):
            response = await native.get("/api/health/live", headers={"Host": host})
            assert response.status_code == 200, (host, response.text)
        for host in ("mesh.example.com", "public.example.com.untrusted.test", second):
            response = await native.get("/api/health/live", headers={
                "Host": host, "X-Forwarded-Host": "public.example.com",
            })
            assert response.status_code == 400 and response.text == "Invalid host header"
        await set_runtime_host(second)
        assert (await native.get("/api/health/live", headers={"Host": second})).status_code == 200
        assert (await native.get("/api/health/live", headers={"Host": first})).status_code == 400
