from __future__ import annotations

import pytest
from sqlalchemy import Column, Integer, MetaData, Table

from core.dbadmin import DbAdminDataSource, DbAdminDataset, DbAdminNativeDataset, DbAdminReconciler, DbAdminRegistry
from core.dbadmin.registry import DbAdminNativeAction
from core.dbadmin.datasource import DbAdminNativeReconciler
from modules import load_dbadmin_contributions


_TABLE = Table("registry_probe", MetaData(), Column("id", Integer, primary_key=True))


def _dataset(key: str, *depends_on: str) -> DbAdminDataset:
    return DbAdminDataset(
        key=key,
        table=_TABLE,
        natural_key=("id",),
        rows=(),
        depends_on=depends_on,
    )


def _source(key: str, *datasets: DbAdminDataset) -> DbAdminDataSource:
    return DbAdminDataSource(key=key, factory=lambda: datasets)


def test_module_data_sources_compile_and_topologically_order_datasets() -> None:
    registry = DbAdminRegistry()
    registry.register_data_source(
        _source(
            "module.reference",
            _dataset("last", "middle"),
            _dataset("first"),
            _dataset("middle", "first"),
        )
    )

    assert [dataset.key for dataset in registry.datasets] == [
        "first",
        "middle",
        "last",
    ]


def test_duplicate_dataset_from_two_sources_is_rejected() -> None:
    registry = DbAdminRegistry()
    registry.register_data_source(_source("one", _dataset("shared")))
    registry.register_data_source(_source("two", _dataset("shared")))

    with pytest.raises(ValueError, match="Duplicate DbAdmin dataset key 'shared'"):
        _ = registry.datasets


def test_unknown_dataset_dependency_is_rejected() -> None:
    registry = DbAdminRegistry()
    registry.register_data_source(_source("module", _dataset("dependent", "missing")))

    with pytest.raises(ValueError, match="unknown keys: missing"):
        _ = registry.datasets


def test_dataset_dependency_cycle_is_rejected() -> None:
    registry = DbAdminRegistry()
    registry.register_data_source(
        _source("module", _dataset("one", "two"), _dataset("two", "one"))
    )

    with pytest.raises(ValueError, match="dependency cycle: one, two"):
        _ = registry.datasets


def test_native_and_python_contributions_build_one_dependency_graph() -> None:
    registry = DbAdminRegistry()
    registry.register_native_datasets("core.authorize")
    registry.register_native_reconcilers("app.services")
    registry.register_data_source(_source("test.reference", _dataset("first", "core.authorize.admin_grants")))

    async def unused(_session: object) -> None:
        raise AssertionError("A dependency plan cannot execute a contributor")

    registry.register_reconciler(DbAdminReconciler(
        "second", unused, depends_on=("first", "app.services.keep_open_action_authorizations"),
    ))
    assert [dataset.key for dataset in registry.datasets] == [
        "core.authorize.admin_role", "core.authorize.privileges", "core.authorize.admin_grants",
        "core.authorize.default_privilege_lists", "first",
    ]
    assert [item.key for item in registry.reconcilers] == ["app.services.keep_open_action_authorizations", "second"]


def test_a_python_dataset_cannot_replace_a_compiled_key() -> None:
    registry = DbAdminRegistry()
    registry.register_data_source(_source("test.reference", _dataset("core.authorize.privileges")))
    with pytest.raises(ValueError, match="must use its compiled declaration"):
        _ = registry.datasets


def test_composition_compiles_every_permanent_dataset_and_reconciler() -> None:
    registry = DbAdminRegistry()

    load_dbadmin_contributions(registry)

    llm_actions = tuple(action for action in registry.actions if action.key.startswith("app.llm."))
    assert {
        "app.llm.initial_configuration", "app.llm.profile_codes",
        "app.llm.consolidate_call_costs", "app.llm.attribute_call_users",
    } <= {action.key for action in llm_actions}
    assert all(isinstance(action, DbAdminNativeAction) for action in llm_actions)

    source_keys = {source.key for source in registry.data_sources}
    assert {
        "app.llm",
        "app.skill",
        "app.services.builtin",
        "core.authorize",
        "core.params",
    } <= source_keys
    # Additional active modules may contribute their own domain datasets; this
    # contract owns the permanent DbAdmin foundation listed below.
    dataset_keys = {dataset.key for dataset in registry.datasets}
    assert all(isinstance(dataset, DbAdminNativeDataset) for dataset in registry.datasets)
    assert any(item.key == "app.services.standard_params" and isinstance(item, DbAdminNativeReconciler)
        and item.depends_on == ("app.services.mandatory.services",) for item in registry.reconcilers)
    assert any(item.key == "app.services.galaris_function_policies" and isinstance(item, DbAdminNativeReconciler)
        and item.depends_on == ("app.services.mandatory.connections",) for item in registry.reconcilers)
    assert any(item.key == "app.services.merge_media_and_search" and isinstance(item, DbAdminNativeReconciler)
        and item.depends_on == ("app.services.mandatory.connections",) for item in registry.reconcilers)
    services = [item for item in registry.reconcilers if item.key.startswith("app.services.")]
    assert {item.key for item in services} >= {
        "app.services.merge_builtin_services", "app.services.merge_conversation_into_chat",
        "app.services.rename_chat_tools", "app.services.rename_domain_tools",
    }
    assert all(isinstance(item, DbAdminNativeReconciler) for item in services)
    assistant = next(item for item in registry.reconcilers if item.key == "app.agent.initial_galaris")
    assert isinstance(assistant, DbAdminNativeReconciler)
    assert {"app.services.rename_domain_tools", "app.services.merge_media_and_search"} <= set(assistant.depends_on)
    assert {
        "app.llm.current_profile",
        "app.llm.default_profile",
        "app.skill.assignments",
        "app.skill.installed",
        "app.skill.system",
        "app.services.mandatory.connections",
        "app.services.mandatory.services",
        "app.services.bridge_descriptions",
        "core.authorize.admin_grants",
        "core.authorize.admin_role",
        "core.authorize.privileges",
        "core.params.declarations",
    } <= dataset_keys
    # Module-local tests own additional contributions. Adding an independent
    # reconciler must not invalidate the existing composition contract.
    assert {
        "app.dream.topic_assignments",
        "app.harnesses.catalogue_runtime_backfill",
        "app.memory.goal_document_paths",
        "app.memory.semantic_index",
        "app.memory.source_projections",
        "app.messenger.agent_identities",
        "app.messenger.contact_memory",
        "bridge.hermes.data_env_encryption",
        "bridge.hermes.session_bindings",
    } <= {reconciler.key for reconciler in registry.reconcilers}
