"""Public contracts for configurable agent harnesses.

The internal Pydantic AI harness deliberately does not implement these protocols: the
absence of an agent selection chooses it and requires no provisioned runtime.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Literal
from uuid import UUID
from app.agent.contracts import HarnessCapability as HarnessCapability


type HarnessLifecycleStatus = Literal[
    "absent",
    "provisioning",
    "ready",
    "deprovisioning",
    "error",
]
@dataclass(frozen=True)
class HarnessTarget:
    """Secret-free assignment and catalogue target consumed by ``app.agent``."""

    id: UUID
    harness_id: UUID
    agent_id: int
    name: str
    provider_code: str
    driver_code: str
    base_url: str | None
    model: str | None
    revision: int
    status: HarnessLifecycleStatus
    max_parallel_work_items: int | None = 1
    last_error: str | None = None
    capabilities: frozenset[HarnessCapability] = frozenset()
    metadata: dict[str, str | int | float | bool | None] = field(
        default_factory=lambda: {}
    )


@dataclass(frozen=True)
class HarnessCredentials:
    """Private execution coordinates; never serialize this object into a work item."""

    harness_id: UUID
    catalogue_harness_id: UUID
    base_url: str
    model: str
    token: str | None


@dataclass(frozen=True)
class HarnessProbeConfiguration:
    base_url: str
    model: str
