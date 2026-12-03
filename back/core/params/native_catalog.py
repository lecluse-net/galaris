"""Generate Rust listing and bootstrap metadata from the Python declarations."""

import json
from pathlib import Path

from ._bootstrap_policy import LEGACY_OPERATION_PARAMS, MOVED_SKILL_PARAMS, SIZE_DEFAULT_UPGRADES
from .access import PARAMETER_DOMAINS, PARAMETER_READ_PRIVILEGES, parameter_domain
from .consts import DEFAULT_PARAMS, INTERNAL_PARAMS, SECRET_PARAMS, Params
from .params_service import is_prompt, normalize
from .runtime_settings import RuntimeSettings


def _bootstrap_catalogue() -> dict[str, dict[str, object]]:
    fields = RuntimeSettings.model_fields
    result: dict[str, dict[str, object]] = {}
    for name, config in sorted(DEFAULT_PARAMS.items()):
        parameter_domain(name)
        default = normalize(name, config["value"])
        if name in SECRET_PARAMS and default:
            raise ValueError(f"Cannot package a secret default for {name}")
        declaration: dict[str, object] = {"value": default}
        if is_prompt(name):
            declaration["prompt"] = True
        if name in SIZE_DEFAULT_UPGRADES:
            declaration["obsolete_defaults"] = SIZE_DEFAULT_UPGRADES[name]
        if name in LEGACY_OPERATION_PARAMS:
            kind = config.get("kind")
            bounds: dict[str, int | float] = {}
            if kind in {"integer", "float"}:
                field = config.get("runtime_field")
                if field is None or field not in fields:
                    raise ValueError(f"Missing legacy preference field for {name}")
                for constraint in fields[field].metadata:
                    for attr, key in (("ge", "minimum"), ("le", "maximum")):
                        boundary = getattr(constraint, attr, None)
                        if isinstance(boundary, (int, float)):
                            bounds[key] = boundary
            elif name == Params.LOGFIRE_TOKEN:
                kind = "logfire_token"
            elif name == Params.HARNESS_MANAGER_SECRET:
                kind = "fernet_key"
            elif name in {Params.HARNESS_MANAGER_URL, Params.HARNESS_MANAGER_GALARIS_API_URL}:
                kind = "manager_url"
            else:
                raise ValueError(f"No native legacy preference validator for {name}")
            declaration["legacy_environment"] = {"kind": kind, **bounds}
        result[name] = declaration
    for old_name, name in MOVED_SKILL_PARAMS.items():
        result[name]["legacy_parameter"] = old_name
    return result


def render_native_catalog() -> str:
    # Keep one policy and one copy of Markdown prompts during the coexistence.
    parameters: dict[str, dict[str, str | bool | None]] = {}
    for name, config in DEFAULT_PARAMS.items():
        if name in INTERNAL_PARAMS:
            continue
        parameter: dict[str, str | bool | None] = {"domain": parameter_domain(name)}
        if name in SECRET_PARAMS:
            parameter["secret"] = True
        if config.get("kind") == "prompt":
            parameter["prompt"] = True
        if config.get("display_default"):
            parameter["display_default"] = True
        if (parameter.get("prompt") or parameter.get("display_default")) and config["value"] is not None:
            parameter["literal_default"] = config["value"]
        parameters[name] = parameter
    return json.dumps(
        {"domains": PARAMETER_DOMAINS, "parameters": parameters, "read_privileges": PARAMETER_READ_PRIVILEGES,
         "bootstrap": _bootstrap_catalogue()},
        ensure_ascii=False,
        sort_keys=True,
        indent=2,
    ) + "\n"


if __name__ == "__main__":
    Path(__file__).with_name("native_catalog.json").write_text(render_native_catalog(), encoding="utf-8")
