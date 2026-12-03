"""Task-owned needs at the Browser resource boundary."""

from collections.abc import Awaitable, Callable
from dataclasses import dataclass
from uuid import UUID


@dataclass(frozen=True, slots=True)
class TaskBrowserPort:
    matches_receipt: Callable[[int, UUID, str, int], Awaitable[bool]]
    close_owner: Callable[[int, UUID], Awaitable[None]]


_port: TaskBrowserPort | None = None


def register_task_browser_port(port: TaskBrowserPort) -> None:
    global _port
    _port = port


def task_browser_port() -> TaskBrowserPort:
    if _port is None:
        raise RuntimeError("The Task browser resource port is not configured.")
    return _port
