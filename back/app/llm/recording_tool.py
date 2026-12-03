"""Provider-independent declarations for local, effect-free recording tools."""

from collections.abc import Callable
from dataclasses import dataclass
from inspect import Parameter, signature, unwrap
from typing import Any, cast, get_type_hints

from pydantic import BaseModel, ConfigDict, JsonValue, create_model


@dataclass(frozen=True)
class RecordingTool:
    """An explicit schema whose recording callback owns argument validation."""

    name: str
    description: str
    parameters: dict[str, JsonValue]
    function: Callable[..., Any]


RecordingToolInput = RecordingTool | Callable[..., Any]


@dataclass(frozen=True)
class BoundRecordingTool:
    definition: RecordingTool
    arguments_type: type[BaseModel] | None = None
    argument_names: tuple[str, ...] = ()

    def bind(self, arguments: dict[str, Any]) -> dict[str, Any]:
        if self.arguments_type is None:
            return arguments
        validated = self.arguments_type.model_validate(arguments)
        return {name: getattr(validated, name) for name in self.argument_names}


def bind_recording_tool(tool: RecordingToolInput) -> BoundRecordingTool:
    if isinstance(tool, RecordingTool):
        return BoundRecordingTool(tool)
    original = unwrap(tool)
    hints = get_type_hints(original, include_extras=True)
    fields: dict[str, Any] = {}
    for argument in signature(tool).parameters.values():
        if argument.kind not in (Parameter.POSITIONAL_OR_KEYWORD, Parameter.KEYWORD_ONLY):
            raise TypeError("Recording callbacks with positional or variadic binding need an explicit tool schema.")
        expected = hints.get(argument.name, Any)
        default = ... if argument.default is Parameter.empty else argument.default
        fields[argument.name] = (expected, default)
    name = original.__name__
    model = create_model(name, __config__=ConfigDict(extra="forbid"), **fields)
    schema = cast(dict[str, JsonValue], model.model_json_schema())
    schema.pop("title", None)
    description = (original.__doc__ or "").strip()
    return BoundRecordingTool(RecordingTool(name, description, schema, tool), model, tuple(fields))
