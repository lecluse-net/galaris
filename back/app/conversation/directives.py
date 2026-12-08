"""Deterministic directives understood before conversation model dispatch."""

from __future__ import annotations

import re
from dataclasses import dataclass
from typing import Literal, cast


ChatDirective = Literal[
    "work",
    "exec",
    "plan",
    "standard",
    "high",
    "effort",
    "approve",
]
DirectWorkError = Literal[
    "missing_objective",
    "conflicting_route",
    "conflicting_effort",
]
ForcedRoute = Literal["EXEC", "PLAN"]
ForcedEffort = Literal["standard", "high"]

_DIRECTIVE_RE = re.compile(
    r"(?<!\w)@(?P<tag>work|exec|plan|standard|high|effort|approve)\b",
    re.IGNORECASE,
)
_TOPIC_DIRECTIVE_RE = re.compile(r"(?<!\w)@topic(?!\w)[ \t]*", re.IGNORECASE)


def standard_composer_text(value: str, *, strip_topic: bool, has_attachments: bool) -> str:
    """Apply the standard Chat composer rules to a message already routed to standard Chat."""
    text = value.strip()
    if not strip_topic:
        return text
    normalized = _TOPIC_DIRECTIVE_RE.sub("", text).strip()
    # A standalone @topic still carries a message when there are no attachments.
    return normalized if normalized or has_attachments else text


@dataclass(frozen=True)
class DirectWorkDirective:
    """A direct Work request parsed without consulting a language model."""

    objective: str
    forced_route: ForcedRoute | None = None
    forced_effort: ForcedEffort | None = None
    auto_approve: bool = False
    error: DirectWorkError | None = None


def available_chat_directives(agent_driver: str) -> tuple[ChatDirective, ...]:
    """Expose only directives that make sense for the selected work item driver."""

    common: tuple[ChatDirective, ...] = (
        "work",
        "standard",
        "high",
        "effort",
        "approve",
    )
    if agent_driver.strip().casefold() != "internal":
        return common
    return (
        "work",
        "exec",
        "plan",
        "standard",
        "high",
        "effort",
        "approve",
    )


async def get_agent_chat_directives(
    agent_id: int,
) -> tuple[ChatDirective, ...] | None:
    """Resolve a command catalog through the conversation domain's public surface."""

    from app.agent import get_agent_record

    agent = await get_agent_record(agent_id)
    if agent is None:
        return None
    return available_chat_directives(agent.agent_driver)


def parse_direct_work_directive(
    value: str,
    *,
    work_requested: bool = False,
) -> DirectWorkDirective | None:
    """Parse a direct Work requested by metadata, ``@work``, ``@plan`` or ``@effort``."""

    tags = [
        cast(ChatDirective, match.group("tag").casefold())
        for match in _DIRECTIVE_RE.finditer(value)
    ]

    if not ({"work", "plan", "effort"} & set(tags)) and not work_requested:
        return None

    objective = re.sub(r"[ \t]+", " ", _DIRECTIVE_RE.sub("", value)).strip()
    routes = {tag for tag in tags if tag in {"exec", "plan"}}
    efforts = {tag for tag in tags if tag in {"standard", "high"}}
    if len(routes) > 1:
        return DirectWorkDirective(objective=objective, error="conflicting_route")
    if len(efforts) > 1:
        return DirectWorkDirective(objective=objective, error="conflicting_effort")
    if routes & {"plan"} and "standard" in efforts:
        return DirectWorkDirective(objective=objective, error="conflicting_effort")
    if not objective:
        return DirectWorkDirective(objective="", error="missing_objective")

    route = next(iter(routes), None)
    effort = next(iter(efforts), None)
    forced_route: ForcedRoute | None = None
    if route == "exec":
        forced_route = "EXEC"
    elif route == "plan":
        forced_route = "PLAN"
    forced_effort: ForcedEffort | None = None
    if effort == "standard":
        forced_effort = "standard"
    elif effort == "high":
        forced_effort = "high"
    if route in {"plan"}:
        forced_effort = "high"
    return DirectWorkDirective(
        objective=objective,
        forced_route=forced_route,
        forced_effort=forced_effort,
        auto_approve="approve" in tags,
    )


__all__ = [
    "ChatDirective",
    "DirectWorkDirective",
    "available_chat_directives",
    "get_agent_chat_directives",
    "parse_direct_work_directive",
]
