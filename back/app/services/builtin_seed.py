"""Generate the Rust DbAdmin seed from the existing static Service declarations.

Run `python -m app.services.builtin_seed` in the packaged backend to emit the
checked-in `builtin_seed.json`. This calculation does not read PostgreSQL,
the running Messenger settings or secret connection values.
"""

import json
import sys
from typing import get_args

from core.params import RuntimeSettings

from .mandatory_services import (
    AUTO_CONNECTED_INTEGRATED_SERVICE_CODES,
    DEFAULT_ACTIVE_INTEGRATED_SERVICE_CODES,
    SYSTEM_SERVICE_CODES,
    mandatory_service_rows,
)


LEGACY_NAMES = (
    ("agenda", "calendar", "Agenda"),
    ("galaris_admin", "platform_admin", "Administration"),
    ("process_admin", "process", "Processes"),
    ("goal_management", "goal", "Goals"),
    ("agent_admin", "agent", "Agent"),
    ("service_admin", "service", "Services"),
)


def build_builtin_seed() -> dict[str, object]:
    field = RuntimeSettings.model_fields["MESSENGER_DRIVER"]
    variants = tuple(value for value in get_args(field.annotation) if isinstance(value, str))
    default = field.default
    if not isinstance(default, str) or default not in variants:
        raise ValueError("A declared Messenger driver default is required")
    base = mandatory_service_rows(messenger_driver=default)
    for driver in variants:
        if mandatory_service_rows(messenger_driver=driver) != base:
            raise ValueError("The built-in seed must encode the new per-driver Service rows")
    connections = {
        code: {
            "default_active": code in SYSTEM_SERVICE_CODES or code in DEFAULT_ACTIVE_INTEGRATED_SERVICE_CODES,
            "mandatory": code in SYSTEM_SERVICE_CODES,
        }
        for code in sorted(AUTO_CONNECTED_INTEGRATED_SERVICE_CODES)
    }
    return {"services": base, "legacy_names": LEGACY_NAMES, "connections": connections}


def render_builtin_seed() -> str:
    return json.dumps(build_builtin_seed(), ensure_ascii=False, indent=2, sort_keys=True) + "\n"


if __name__ == "__main__":
    sys.stdout.write(render_builtin_seed())
