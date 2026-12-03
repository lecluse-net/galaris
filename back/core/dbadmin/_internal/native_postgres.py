"""Use the packaged native PostgreSQL client for DbAdmin operations."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Annotated, TypedDict
from uuid import uuid4

from pydantic import StringConstraints, TypeAdapter, ValidationError

from core import settings
from core.database import NativePostgresError, run_postgres_command
from core.native_runtime import RuntimeFeature, runtime_binary

from ..contracts import (
    DbAdminFatalError, EnumTransition, RequiredColumnTransition, SchemaObjectTransition, SchemaTransitionSet,
)


_COMMIT_ACK = TypeAdapter(bool)
_COLUMN_CHECKS = TypeAdapter(list[bool])
_UNSUPPORTED_OBJECTS = TypeAdapter(list[str])


class _TransitionPayload(TypedDict):
    added_tables: frozenset[str]
    removed_tables: frozenset[str]
    added_columns: frozenset[str]
    removed_columns: frozenset[str]
    required_columns: tuple[RequiredColumnTransition, ...]
    enums: tuple[EnumTransition, ...]
    definitions: tuple[SchemaObjectTransition, ...]


class _SchemaPlanPayload(TypedDict):
    fingerprint: Annotated[str, StringConstraints(pattern=r"^[0-9a-f]{64}$")]
    transitions: _TransitionPayload


_SCHEMA_PLAN = TypeAdapter(_SchemaPlanPayload)
NATIVE_RUNTIME = "/usr/local/bin/galaris-runtime"
_VERSIONED_OPERATIONS = {
    "schema-catalog": (RuntimeFeature.DBADMIN_CATALOG_TYPES, "schema catalog with column types"),
    "materialize-target": (RuntimeFeature.DBADMIN_ATLAS_TARGET, "Atlas target materialization"),
}


def parse_schema_plan(output: bytes | str) -> tuple[str, SchemaTransitionSet]:
    try:
        plan = _SCHEMA_PLAN.validate_json(output, strict=True)
    except ValidationError:
        raise DbAdminFatalError("Native DbAdmin returned an incomplete or invalid schema plan") from None
    return plan["fingerprint"], SchemaTransitionSet(**plan["transitions"])


@dataclass(frozen=True, slots=True)
class SchemaTarget:
    """The packaged Rust catalog. Only isolated schema tests supply replacement DDL."""

    ddl_override: str | None = None

    async def plan(self) -> tuple[str, SchemaTransitionSet]:
        output = await postgres_operation("schema-plan", {
            "schema": f"dbadmin_dev_{uuid4().hex}",
            "target_sql": self.ddl_override,
            "statement_timeout_ms": int(settings.DBADMIN_COMMAND_TIMEOUT_SECONDS * 1000),
        })
        return parse_schema_plan(output)


async def bootstrap_journal() -> None:
    output = await postgres_operation("bootstrap-journal", {})
    try:
        committed = _COMMIT_ACK.validate_json(output, strict=True)
    except ValidationError:
        raise DbAdminFatalError("Native DbAdmin returned an invalid journal acknowledgement") from None
    if not committed:
        raise DbAdminFatalError("Native DbAdmin did not confirm the journal bootstrap")


async def materialize_atlas_target(
    schema: str, target_sql: str | None, nullable_columns: tuple[RequiredColumnTransition, ...] = (),
) -> None:
    output = await postgres_operation("materialize-target", {
        "schema": schema,
        "target_sql": target_sql,
        **({"nullable_columns": [
            {"table": column.table_name, "column": column.column_name} for column in nullable_columns
        ]} if nullable_columns else {}),
        "statement_timeout_ms": int(settings.DBADMIN_COMMAND_TIMEOUT_SECONDS * 1000),
    })
    try:
        committed = _COMMIT_ACK.validate_json(output, strict=True)
    except ValidationError:
        raise DbAdminFatalError("Native DbAdmin returned an invalid Atlas target acknowledgement") from None
    if not committed:
        raise DbAdminFatalError("Native DbAdmin did not confirm the Atlas target commit")


async def remaining_required_columns(
    columns: tuple[RequiredColumnTransition, ...],
) -> tuple[RequiredColumnTransition, ...]:
    if not columns:
        return ()
    output = await postgres_operation("required-columns", {"columns": [
        {"table": column.table_name, "column": column.column_name} for column in columns
    ]})
    try:
        checks = _COLUMN_CHECKS.validate_json(output, strict=True)
    except ValidationError:
        raise DbAdminFatalError("Native DbAdmin returned invalid required-column checks") from None
    if len(checks) != len(columns):
        raise DbAdminFatalError("Native DbAdmin did not check every required column")
    return tuple(column for column, has_null in zip(columns, checks, strict=True) if has_null)


async def remove_atlas_target(schema: str) -> None:
    output = await postgres_operation("clean-target", {"schema": schema})
    try:
        if _COMMIT_ACK.validate_json(output, strict=True):
            return
    except ValidationError:
        pass
    raise DbAdminFatalError("Native DbAdmin did not confirm the Atlas comparison schema cleanup")


async def validate_supported_objects() -> None:
    output = await postgres_operation("unsupported-objects", {})
    try:
        objects = _UNSUPPORTED_OBJECTS.validate_json(output, strict=True)
    except ValidationError:
        raise DbAdminFatalError("Native DbAdmin returned an invalid PostgreSQL catalog result") from None
    if objects:
        raise DbAdminFatalError(
            "Cannot verify complete public schema: SQL objects are absent from the declared "
            "Atlas target: " + ", ".join(objects)
        )


async def postgres_operation(
    operation: str, payload: dict[str, object], *,
    timeout: float | None = None, termination_grace: float = 0.0,
    protected_environment: dict[str, str] | None = None,
) -> bytes:
    binary = NATIVE_RUNTIME
    if (versioned := _VERSIONED_OPERATIONS.get(operation)) is not None:
        feature, description = versioned
        native_binary = runtime_binary(feature)
        if native_binary is None:
            raise DbAdminFatalError(f"Native DbAdmin {description} is unavailable")
        binary = str(native_binary)
    try:
        return await run_postgres_command(
            binary, f"dbadmin-{operation}", payload,
            timeout=settings.DBADMIN_COMMAND_TIMEOUT_SECONDS if timeout is None else timeout,
            termination_grace=termination_grace,
            protected_environment=protected_environment,
        )
    except NativePostgresError as exc:
        raise DbAdminFatalError(str(exc)) from exc
