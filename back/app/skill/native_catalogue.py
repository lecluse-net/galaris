"""Generate the Rust Skill bootstrap metadata from activated Python contracts."""

import json
from dataclasses import asdict
from pathlib import Path

from app.agent import list_driver_specs
from core.params import Params

from .contracts import SKILL_CATALOGUE_LOCK
from .dbadmin import INITIAL_CATEGORY_LABEL
from .storage import PLUGIN_DEVELOPMENT_SKILL_CODE, SYSTEM_SKILLS


def render_bootstrap_catalogue() -> str:
    drivers = sorted(spec.code for spec in list_driver_specs())
    if not drivers:
        raise ValueError("Skill bootstrap catalogue requires registered agent drivers")
    return json.dumps({
        "lock": SKILL_CATALOGUE_LOCK,
        "category": INITIAL_CATEGORY_LABEL,
        "installation_agent_marker": Params.GALARIS_AGENT_ID,
        "plugin_development": PLUGIN_DEVELOPMENT_SKILL_CODE,
        "drivers": drivers,
        "skills": [asdict(skill) for skill in SYSTEM_SKILLS],
    }, ensure_ascii=False, sort_keys=True, indent=2) + "\n"


if __name__ == "__main__":
    Path(__file__).with_name("bootstrap_catalogue.json").write_text(render_bootstrap_catalogue(), encoding="utf-8")
