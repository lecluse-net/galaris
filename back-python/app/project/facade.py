"""Signed coexistence calls to the Rust project facade."""

import hmac
import json
import time
from typing import Any, cast
from urllib.parse import urlsplit

import httpx

from core import settings
from core.authorize import role_id_ctx
from core.user import get_current_user_id
from app.services.facade import approved_connection, has_active_native_function


class ProjectError(ValueError):
    """The project service cannot return an authorized result."""


async def _send(path: str, body: bytes, headers: dict[str, str]) -> dict[str, Any]:
    # Connect over the internal network, preserving the installation's HTTP
    # authority just like the public proxy. The Docker service name is private.
    authority = urlsplit(settings.APP_HOST).netloc
    if not authority or "@" in authority:
        raise ProjectError("Invalid project host configuration.")
    try:
        async with httpx.AsyncClient(
            base_url="http://rust-backend:8000", trust_env=False, timeout=15
        ) as client:
            response = await client.post(
                path, content=body, headers={"Host": authority, "Content-Type": "application/json", **headers}
            )
            response.raise_for_status()
            result = response.json()
    except httpx.HTTPStatusError as exc:
        if exc.response.status_code == 409:
            raise ProjectError("Project conflict. Read the current task before retrying.") from exc
        raise ProjectError("Project operation denied or invalid.") from exc
    except (httpx.HTTPError, ValueError) as exc:
        raise ProjectError("Project service unavailable.") from exc
    if not isinstance(result, dict):
        raise ProjectError("Invalid project response.")
    return cast(dict[str, Any], result)


async def project_for_user(authorization: str, id: int) -> dict[str, Any]:
    if not authorization.startswith("Bearer "):
        raise ProjectError("A user session is required.")
    return await _send(
        "/api/project/get", json.dumps({"id": id}).encode(), {"Authorization": authorization}
    )


async def project_request(
    agent_id: int,
    action: str,
    payload: dict[str, Any],
    *,
    browser: bool = False,
) -> dict[str, Any]:
    if not settings.ENCRYPTION_MASTER_KEY:
        raise ProjectError("Project service unavailable.")
    if browser:
        # A browser's selected agent cannot grant project access to its user.
        user = get_current_user_id()
        if user is None or action not in {"list", "get"}:
            raise ProjectError("Project resource unavailable.")
        identity = {"user_id": user, "role_id": role_id_ctx.get()}
    elif await has_active_native_function(agent_id, f"project_{action}"):
        identity = {
            "agent_id": agent_id,
            "approved_connection": await approved_connection(agent_id, f"project_{action}"),
        }
    else:
        raise ProjectError("Project function unavailable.")
    body = json.dumps(
        {
            "timestamp": int(time.time()),
            **identity,
            "action": action,
            "payload": payload,
        },
        ensure_ascii=False,
        allow_nan=False,
    ).encode()
    mac = hmac.new(settings.ENCRYPTION_MASTER_KEY.encode(), b"project-relay-v1\0" + body, "sha256")
    return await _send("/internal/project", body, {"X-Project-Signature": mac.hexdigest()})


async def read_project_resource(
    task_id: int, agent_id: int, browser: bool
) -> dict[str, object] | None:
    try:
        return await project_request(agent_id, "get", {"id": task_id}, browser=browser)
    except ProjectError:
        return None


async def list_project_resources(
    agent_id: int, query: str, offset: int, limit: int, browser: bool
) -> list[dict[str, object]]:
    # File Share asks for one extra result to decide whether to issue a cursor.
    page_size = min(500, limit)
    page, skip = divmod(offset, page_size)
    items: list[dict[str, object]] = []
    try:
        while len(items) < limit:
            page += 1
            result = await project_request(
                agent_id,
                "list",
                {
                    "page": page,
                    "page_size": page_size,
                    "search": query,
                },
                browser=browser,
            )
            items.extend(result["items"][skip:])
            if page * page_size >= result["total"] or not result["items"]:
                break
            skip = 0
    except ProjectError:
        return []
    return items[:limit]
