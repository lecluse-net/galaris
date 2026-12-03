"""Registration surface for permanent datasets and conditional upgrade actions."""

from __future__ import annotations

from collections.abc import Awaitable, Callable
from dataclasses import dataclass, field, replace

from sqlalchemy.ext.asyncio import AsyncSession

from .contracts import DbAdminPhase, SchemaTransitionSet
from .dataset import DbAdminAfterMerge
from .datasource import DatasetContribution, DbAdminDataSource, DbAdminNativeReconciler


DbAdminPredicate = Callable[[SchemaTransitionSet], bool]
DbAdminHandler = Callable[[AsyncSession, SchemaTransitionSet], Awaitable[None]]
DbAdminPostcondition = Callable[
    [AsyncSession, SchemaTransitionSet], Awaitable[bool]
]
DbAdminReconcilerHandler = Callable[[AsyncSession], Awaitable[None]]


@dataclass(frozen=True, slots=True)
class DbAdminAction:
    """Idempotent state-conditioned transformation contributed by a module."""

    key: str
    phase: DbAdminPhase
    checksum: str
    predicate: DbAdminPredicate
    handler: DbAdminHandler
    postcondition: DbAdminPostcondition
    required: bool = True
    # Explicit assertion that this handler/postcondition safely resumes each
    # listed unfinished implementation, including its partially written data.
    compatible_checksums: frozenset[str] = frozenset()
    # public table names or table.column names needed by both the handler and
    # its postcondition. Historical optional sources must still be inspected by
    # the action itself; destination columns must be listed here.
    requires_schema: frozenset[str] = frozenset()


@dataclass(frozen=True, slots=True)
class DbAdminNativeAction:
    """A reference to a compiled Rust action, not an executable declaration."""

    key: str
    phase: DbAdminPhase
    required: bool
    uses_schema_definitions: bool = False
    protected_environment: Callable[[], dict[str, str]] | None = field(default=None, repr=False, compare=False)


type ActionContribution = DbAdminAction | DbAdminNativeAction


@dataclass(frozen=True, slots=True)
class DbAdminReconciler:
    """Derived-state repair that is deliberately not presented as a dataset."""

    key: str
    handler: DbAdminReconcilerHandler
    depends_on: tuple[str, ...] = ()
    required: bool = True


type ReconcilerContribution = DbAdminReconciler | DbAdminNativeReconciler


@dataclass(frozen=True, slots=True)
class DbAdminEnumMapping:
    """Developer-owned mapping used when an enum label disappears or is renamed."""

    enum_name: str
    values: dict[str, str]


class DbAdminRegistry:
    """Mutable only during bootstrap; duplicate keys are rejected immediately."""

    def __init__(self) -> None:
        self._actions: dict[str, ActionContribution] = {}
        self._native_action_groups: dict[str, Callable[[], dict[str, str]] | None] = {}
        self._data_sources: dict[str, DbAdminDataSource] = {}
        self._compiled_datasets: dict[str, DatasetContribution] | None = None
        self._reconcilers: dict[str, DbAdminReconciler] = {}
        self._native_reconciler_groups: dict[str, Callable[[], dict[str, str]] | None] = {}
        self._data_order: tuple[tuple[DatasetContribution, ...], tuple[ReconcilerContribution, ...]] | None = None
        self._enum_mappings: dict[str, DbAdminEnumMapping] = {}

    def register_action(self, action: ActionContribution) -> None:
        if action.key in self._actions:
            raise ValueError(f"Duplicate DbAdmin action key: {action.key}")
        if isinstance(action, DbAdminNativeAction):
            # A scoped registry can reuse a reference selected from another
            # registry, but it cannot override any compiled metadata.
            from ._internal.native_action_catalogue import native_action

            action = replace(native_action(action.key), protected_environment=action.protected_environment)
        elif any(
            not name or len(name.split(".")) > 2 or any(not part for part in name.split("."))
            for name in action.requires_schema
        ):
            raise ValueError(f"Invalid public schema requirement for DbAdmin action {action.key}")
        self._actions[action.key] = action

    def register_native_actions(
        self, group: str, *, protected_environment: Callable[[], dict[str, str]] | None = None,
    ) -> None:
        if group in self._native_action_groups:
            raise ValueError(f"Duplicate compiled DbAdmin action group: {group}")
        self._native_action_groups[group] = protected_environment

    def native_action_keys(self, group: str) -> frozenset[str]:
        from ._internal.native_action_catalogue import native_action_keys

        return native_action_keys(group)

    def register_data_source(self, source: DbAdminDataSource) -> None:
        if source.key in self._data_sources:
            raise ValueError(f"Duplicate DbAdmin data source key: {source.key}")
        self._data_sources[source.key] = source
        self._compiled_datasets = None
        self._data_order = None

    def native_dataset_keys(self, group: str) -> frozenset[str]:
        """Inspect an optional transitional group without accepting a missing compiled declaration."""
        from ._internal.native_data import native_dataset_keys

        return native_dataset_keys(group)

    def register_native_datasets(
        self, group: str, *, protected_environment: Callable[[], dict[str, str]] | None = None,
        after_commit: Callable[[str], DbAdminAfterMerge | None] | None = None,
    ) -> None:
        from ._internal.native_data import native_datasets

        self.register_data_source(DbAdminDataSource(
            key=group, factory=lambda: native_datasets(
                group, protected_environment=protected_environment, after_commit=after_commit,
            ),
        ))

    def register_reconciler(self, reconciler: DbAdminReconciler) -> None:
        if reconciler.key in self._reconcilers:
            raise ValueError(f"Duplicate DbAdmin reconciler key: {reconciler.key}")
        self._reconcilers[reconciler.key] = reconciler
        self._data_order = None

    def native_reconciler_keys(self, group: str) -> frozenset[str]:
        """Check exact catalogue support during a mixed-image upgrade."""
        from ._internal.native_data import native_reconciler_keys

        return native_reconciler_keys(group)

    def register_native_reconcilers(
        self, group: str, *, protected_environment: Callable[[], dict[str, str]] | None = None,
    ) -> None:
        if group in self._native_reconciler_groups:
            raise ValueError(f"Duplicate compiled DbAdmin reconciler group: {group}")
        self._native_reconciler_groups[group] = protected_environment
        self._data_order = None

    def register_enum_mapping(self, mapping: DbAdminEnumMapping) -> None:
        if mapping.enum_name in self._enum_mappings:
            raise ValueError(f"Duplicate DbAdmin enum mapping: {mapping.enum_name}")
        self._enum_mappings[mapping.enum_name] = mapping

    @property
    def actions(self) -> tuple[ActionContribution, ...]:
        from ._internal.native_action_catalogue import native_actions

        actions: dict[str, ActionContribution] = dict(self._actions)
        for group, protected_environment in sorted(self._native_action_groups.items()):
            for action in native_actions(group):
                if action.key in actions:
                    raise ValueError(f"Duplicate DbAdmin action key: {action.key}")
                actions[action.key] = replace(action, protected_environment=protected_environment)
        return tuple(actions[key] for key in sorted(actions))

    @property
    def data_sources(self) -> tuple[DbAdminDataSource, ...]:
        return tuple(self._data_sources[key] for key in sorted(self._data_sources))

    def _compile_datasets(self) -> dict[str, DatasetContribution]:
        if self._compiled_datasets is not None:
            return self._compiled_datasets
        compiled: dict[str, DatasetContribution] = {}
        owners: dict[str, str] = {}
        for source in self.data_sources:
            for dataset in source.compile():
                if dataset.key in compiled:
                    raise ValueError(
                        f"Duplicate DbAdmin dataset key {dataset.key!r} from "
                        f"{owners[dataset.key]!r} and {source.key!r}"
                    )
                compiled[dataset.key] = dataset
                owners[dataset.key] = source.key
        self._compiled_datasets = compiled
        return compiled

    @property
    def datasets(self) -> tuple[DatasetContribution, ...]:
        return self._order_data()[0]

    @property
    def reconcilers(self) -> tuple[ReconcilerContribution, ...]:
        return self._order_data()[1]

    def validate_data_plan(self) -> None:
        self._order_data()

    def data_contributions(self) -> tuple[dict[str, DatasetContribution], dict[str, ReconcilerContribution]]:
        from ._internal.native_data import native_reconcilers

        reconcilers: dict[str, ReconcilerContribution] = dict(self._reconcilers)
        for group, protected_environment in sorted(self._native_reconciler_groups.items()):
            for item in native_reconcilers(group, protected_environment=protected_environment):
                if item.key in reconcilers:
                    raise ValueError(f"Duplicate DbAdmin reconciler key: {item.key}")
                reconcilers[item.key] = item
        return self._compile_datasets(), reconcilers

    def _order_data(self) -> tuple[tuple[DatasetContribution, ...], tuple[ReconcilerContribution, ...]]:
        from ._internal.native_data import data_plan

        if self._data_order is None:
            datasets, reconcilers = self.data_contributions()
            order = data_plan(datasets, reconcilers)
            self._data_order = (
                tuple(datasets[key] for key in order["datasets"]),
                tuple(reconcilers[key] for key in order["reconcilers"]),
            )
        return self._data_order

    def enum_mapping(self, enum_name: str) -> DbAdminEnumMapping | None:
        return self._enum_mappings.get(enum_name)


registry = DbAdminRegistry()
