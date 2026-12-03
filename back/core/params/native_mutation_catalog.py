"""Export validation rules understood by the standalone Rust Params writer."""

import json
from pathlib import Path
from typing import Literal, get_args, get_origin

from .access import PARAMETER_WRITE_PRIVILEGES
from .consts import DEFAULT_PARAMS, INTERNAL_PARAMS, Params
from .params_service import normalize
from .runtime_settings import RuntimeSettings


_SCALAR_KINDS: dict[object, str] = {str: "plain", int: "integer", float: "float", bool: "boolean"}


def render_native_mutation_catalog() -> str:
    # Field-specific validators stay out of the candidate until explicitly ported.
    # Use the declarations rather than a second manually maintained list of fields.
    custom_fields = {
        field
        for validator in RuntimeSettings.__pydantic_decorators__.field_validators.values()
        for field in validator.info.fields
    }
    policies: dict[str, dict[str, object]] = {}
    for name, config in sorted(DEFAULT_PARAMS.items()):
        if name in INTERNAL_PARAMS or name == Params.GOAL_RUNTIME_SETTINGS:
            continue
        field_name = config.get("runtime_field")
        # Without a runtime field, the existing service stores text verbatim.
        rule: dict[str, object] = {
            "kind": "plain",
            "empty_uses_default": config.get("empty_uses_default", False),
        }
        if field_name is not None:
            field = RuntimeSettings.model_fields[field_name]
            annotation = field.annotation
            if field_name == "LOGFIRE_TOKEN":
                kind = "logfire_token"
            elif field_name == "WEB_PUSH_VAPID_SUBJECT":
                kind = "web_push_subject"
            elif field_name in custom_fields:
                continue
            elif get_origin(annotation) is Literal:
                kind = "choice"
                choices = config.get("choices", get_args(annotation))
                if not all(isinstance(choice, str) for choice in choices):
                    raise ValueError(f"Unsupported non-text choice: {name}")
                rule["choices"] = choices
            else:
                kind = _SCALAR_KINDS.get(annotation)
                if kind is None:
                    raise ValueError(f"Unsupported native parameter type: {name}")
            rule["kind"] = kind
            # Every staged rule uses the same canonical reset value as the runtime.
            rule["default"] = normalize(name, config["value"])
            for constraint in field.metadata:
                for attr in ("ge", "gt", "le", "lt", "min_length", "max_length", "allow_inf_nan"):
                    boundary = getattr(constraint, attr, None)
                    if boundary is not None:
                        rule[attr] = boundary
        policies[name] = rule
    return json.dumps(
        {"write_privileges": PARAMETER_WRITE_PRIVILEGES, "params": policies},
        ensure_ascii=False, sort_keys=True, indent=2,
    ) + "\n"


if __name__ == "__main__":
    Path(__file__).with_name("native_mutation_catalog.json").write_text(
        render_native_mutation_catalog(), encoding="utf-8",
    )
