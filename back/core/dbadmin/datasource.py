"""Programmatic sources compiled into permanent database datasets."""

from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass, field

from .dataset import DbAdminAfterMerge, DbAdminDataset


@dataclass(frozen=True, slots=True)
class DbAdminNativeDataset:
    """Reference to a permanent contribution declared and executed in Rust."""

    key: str
    depends_on: tuple[str, ...] = ()
    required: bool = True
    protected_environment: Callable[[], dict[str, str]] | None = field(default=None, repr=False, compare=False)
    # Transitional caches only. The native dataset already committed its database effect.
    after_commit: DbAdminAfterMerge | None = field(default=None, repr=False, compare=False)


@dataclass(frozen=True, slots=True)
class DbAdminNativeReconciler:
    """Reference to a Rust-owned derived-state repair."""

    key: str
    depends_on: tuple[str, ...] = ()
    required: bool = True
    protected_environment: Callable[[], dict[str, str]] | None = field(default=None, repr=False, compare=False)


type DatasetContribution = DbAdminDataset | DbAdminNativeDataset
DbAdminDatasetFactory = Callable[[], tuple[DatasetContribution, ...]]


@dataclass(frozen=True, slots=True)
class DbAdminDataSource:
    """Module-owned factory producing one or more datasets.

    A source is compiled only after every active module has contributed.  The
    produced datasets remain lazy: their row providers are evaluated just
    before their merge, after their declared dependencies have converged.
    """

    key: str
    factory: DbAdminDatasetFactory

    def compile(self) -> tuple[DatasetContribution, ...]:
        return self.factory()
