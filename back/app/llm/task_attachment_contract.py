"""Content-free identities of attachments admitted to a native Task inference."""

from typing import Annotated, Self

from pydantic import BaseModel, ConfigDict, Field, NonNegativeInt, StrictBool, StrictStr, field_validator, model_validator

from core.util import ResourceUriError, parse_resource_uri


def canonical_task_attachment_uri(value: str) -> str:
    """Return a cacheable reference and exclude raw Web URLs, including signed ones."""
    try:
        reference = parse_resource_uri(value)
    except ResourceUriError:
        raise ValueError("A Task attachment requires an exact canonical resource URI.") from None
    if reference.is_collection or reference.scheme in {"http", "https"}:
        raise ValueError("A Task attachment requires an individual resource from a configured provider.")
    return reference.uri


class TaskAttachmentRefGroup(BaseModel):
    """One position in the Task transcript, or the current turn when the index is absent."""

    model_config = ConfigDict(extra="forbid", frozen=True, hide_input_in_errors=True)

    history_index: NonNegativeInt | None
    uris: tuple[StrictStr, ...] = Field(repr=False)
    unavailable: StrictBool = False

    @field_validator("history_index", mode="before")
    @classmethod
    def require_index(cls, value: object) -> object:
        if value is not None and type(value) is not int:
            raise ValueError("A historical attachment requires a nonnegative message index.")
        return value

    @field_validator("uris")
    @classmethod
    def require_canonical_uris(cls, values: tuple[str, ...]) -> tuple[str, ...]:
        for uri in values:
            if canonical_task_attachment_uri(uri) != uri:
                raise ValueError("A saved Task attachment URI must be canonical.")
        return values


class TaskAttachmentManifest(BaseModel):
    """Only resource references and transcript positions cross the inference journal."""

    model_config = ConfigDict(extra="forbid", frozen=True, hide_input_in_errors=True)
    history_size: Annotated[int, Field(ge=0, strict=True)] = 0
    groups: tuple[TaskAttachmentRefGroup, ...]

    @model_validator(mode="after")
    def require_order_and_unique_references(self) -> Self:
        seen: set[str] = set()
        previous = -1
        current = False
        for group in self.groups:
            if current or (group.history_index is not None and group.history_index <= previous):
                raise ValueError("Task attachment groups must follow transcript order.")
            if group.history_index is None:
                current = True
            else:
                if group.history_index >= self.history_size:
                    raise ValueError("A Task attachment group points outside the transcript.")
                previous = group.history_index
            if not group.uris and not group.unavailable:
                raise ValueError("An empty Task attachment group is not meaningful.")
            for uri in group.uris:
                if uri in seen:
                    raise ValueError("A Task attachment reference must appear in only one group.")
                seen.add(uri)
        return self
