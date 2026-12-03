"""Content-free Chat attachment locations for one admitted round inference."""

from typing import Self

from pydantic import BaseModel, ConfigDict, Field, StrictBool, StrictInt, StrictStr, field_validator, model_validator

from core.util import ResourceUriError, parse_resource_uri


def canonical_round_attachment_uri(value: str) -> str:
    try:
        resource = parse_resource_uri(value)
    except ResourceUriError:
        raise ValueError("A Chat attachment requires a canonical resource reference.") from None
    if resource.is_collection or resource.scheme in {"http", "https"}:
        raise ValueError("A Chat attachment requires a configured provider's individual resource.")
    return resource.uri


class RoundAttachmentGroup(BaseModel):
    """Append content to one historical message or after a current prompt span."""

    model_config = ConfigDict(frozen=True, extra="forbid", hide_input_in_errors=True)
    history_index: StrictInt | None = Field(default=None, ge=0)
    prompt_offset: StrictInt | None = Field(default=None, ge=1)
    uris: tuple[StrictStr, ...] = Field(repr=False)
    unavailable: StrictBool = False

    @field_validator("uris")
    @classmethod
    def canonical_uris(cls, values: tuple[str, ...]) -> tuple[str, ...]:
        if any(canonical_round_attachment_uri(uri) != uri for uri in values):
            raise ValueError("A saved Chat attachment URI must be canonical.")
        return values

    @model_validator(mode="after")
    def valid_location(self) -> Self:
        if (self.history_index is None) == (self.prompt_offset is None) or (not self.uris and not self.unavailable):
            raise ValueError("A Chat attachment requires a message location and a reference or notice.")
        return self


class RoundAttachmentManifest(BaseModel):
    model_config = ConfigDict(frozen=True, extra="forbid", hide_input_in_errors=True)
    language: StrictStr = Field(min_length=1, max_length=64)
    history_size: StrictInt = Field(ge=0)
    groups: tuple[RoundAttachmentGroup, ...] = Field(min_length=1)

    @model_validator(mode="after")
    def valid_order(self) -> Self:
        previous_history = previous_offset = -1
        seen: set[str] = set()
        for group in self.groups:
            if group.history_index is not None:
                if previous_offset >= 0 or not previous_history < group.history_index < self.history_size:
                    raise ValueError("A historical Chat attachment points outside its ordered transcript.")
                previous_history = group.history_index
            else:
                assert group.prompt_offset is not None
                if group.prompt_offset <= previous_offset:
                    raise ValueError("Current Chat attachments must follow prompt order.")
                previous_offset = group.prompt_offset
            for uri in group.uris:
                if uri in seen:
                    raise ValueError("A Chat attachment must have one authoritative location.")
                seen.add(uri)
        return self
