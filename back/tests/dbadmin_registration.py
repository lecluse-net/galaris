"""Discover historical contributions for test assertions, never for startup."""

import importlib

from core.dbadmin import DbAdminRegistry
from modules import MODULES, load_llm_provider_modules


def load_dbadmin_contributions(registry: DbAdminRegistry) -> None:
    load_llm_provider_modules()
    for module_name in MODULES:
        try:
            contribution = importlib.import_module(f"{module_name}.dbadmin")
        except ModuleNotFoundError as exc:
            if exc.name in {module_name, f"{module_name}.dbadmin"}:
                continue
            raise
        register = getattr(contribution, "register_dbadmin", None)
        if register is not None:
            register(registry)

    composition = importlib.import_module("dbadmin_composition")
    composition.register_dbadmin(registry)
