"""Bounded snapshot explicitly sent with an internal Chat message."""

from typing import Annotated, Literal

from pydantic import BaseModel, ConfigDict, Field


PROCESS_EDITOR_CONTEXT_KEY = "process_editor_context"


class ProcessEditorContext(BaseModel):
    model_config = ConfigDict(extra="forbid")

    code: str | None = Field(default=None, max_length=255)
    revision: int | None = Field(default=None, ge=1)
    title: str = Field(max_length=512)
    description: str = Field(max_length=2000)
    scope_path: list[Annotated[str, Field(max_length=256)]] = Field(max_length=32)
    selected_node_id: str | None = Field(default=None, max_length=256)
    selected_node_title: str | None = Field(default=None, max_length=512)
    selected_node_kind: str | None = Field(default=None, max_length=80)
    selected_flow_id: str | None = Field(default=None, max_length=256)
    diagram_format: Literal["graph", "scope_summary", "bpmn_xml", "omitted"]
    diagram: str = Field(max_length=24_000)
