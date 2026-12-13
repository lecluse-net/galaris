"""A committed change invalidates views without revealing a task or an actor."""

from collections.abc import Mapping

from core import websocket
from core.user import UserModel


async def _authorize(_user: UserModel, action: str, data: Mapping[str, object]) -> bool:
    return action == "invalidate" and not data


def register_events() -> None:
    websocket.register_event_authorization("project", _authorize)
