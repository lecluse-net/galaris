"""Effect-free scenario inputs shared by the Process editor and Lab."""

from typing import Literal

from pydantic import BaseModel, ConfigDict, Field


class SimulationEvent(BaseModel):
    model_config = ConfigDict(extra="forbid")
    kind: Literal["service_refused", "rest_denied", "human_timeout", "missing_output"]
    boundary_id: str | None = Field(default=None, min_length=1, max_length=255)
