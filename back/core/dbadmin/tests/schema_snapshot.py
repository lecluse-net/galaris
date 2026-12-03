"""PostgreSQL and SQLAlchemy snapshots used to compute safe transitions."""

from __future__ import annotations

from dataclasses import dataclass, field
import json
import re
from typing import Any, Literal, TypedDict, cast
from pydantic import TypeAdapter, ValidationError
from sqlalchemy import Enum as SqlEnum
from sqlalchemy import ARRAY, Column, DefaultClause, MetaData, Table, text
from sqlalchemy.dialects.postgresql import dialect
from core.native_runtime import run_core_rule
from sqlalchemy.ext.asyncio import AsyncConnection

from .._internal.native_postgres import postgres_operation
from ..contracts import DbAdminFatalError, EnumTransition, RequiredColumnTransition, SchemaObjectTransition, SchemaTransitionSet


class _ForeignKeyOptions(TypedDict, total=False):
    onupdate: str
    ondelete: str
    deferrable: bool
    initially: str
    match: str


class _IndexElement(TypedDict):
    name: str
    expression: bool
    flags: int
    opclass: str | None
    default_opclass: bool | None


class _IndexDefinition(TypedDict):
    elements: list[_IndexElement]
    unique: bool
    where: str
    using: str
    include: list[str]
    storage: list[str]
    nulls_not_distinct: bool


class _CatalogFrame(TypedDict):
    columns: list[tuple[str, str, bool, str | None]]
    enums: list[tuple[str, str]]
    constraints: list[tuple[str, str, Literal["c", "x"], str, bool]]
    defaults: list[tuple[str, str, str]]
    foreign_keys: list[tuple[str, str, list[str], str, list[str], _ForeignKeyOptions]]
    indexes: list[tuple[str, str, _IndexDefinition]]


class _TransitionFrame(TypedDict):
    added_tables: frozenset[str]
    removed_tables: frozenset[str]
    added_columns: frozenset[str]
    removed_columns: frozenset[str]
    required_columns: tuple[RequiredColumnTransition, ...]
    enums: tuple[EnumTransition, ...]
    definitions: tuple[SchemaObjectTransition, ...]


_TRANSITIONS = TypeAdapter(_TransitionFrame)
_CATALOG = TypeAdapter(_CatalogFrame)
_SEQUENCE_DEFAULT = re.compile(r"(nextval\(')([^']+)('.*$)")


@dataclass(frozen=True, slots=True)
class LiveConstraint:
    """PostgreSQL's exact expression, not a guessed semantic SQL equivalence."""

    kind: str
    definition: str
    validated: bool


@dataclass(frozen=True, slots=True)
class LiveTable:
    name: str
    columns: frozenset[str]
    nullable_columns: frozenset[str] = frozenset()
    definitions: dict[tuple[str, str], str] = field(default_factory=lambda: dict[tuple[str, str], str]())
    constraints: dict[str, LiveConstraint] = field(default_factory=lambda: dict[str, LiveConstraint]())


@dataclass(frozen=True, slots=True)
class SchemaSnapshot:
    """The subset of the live public schema required for DbAdmin decisions."""

    tables: dict[str, LiveTable]
    enums: dict[str, tuple[str, ...]]


def _index_definition(index: _IndexDefinition) -> str:
    """Describe the live index in the format expected by transition consumers."""
    elements = index["elements"]
    sorting: dict[str, list[str]] = {}
    for element in elements:
        # PostgreSQL indoption uses bit 0 for DESC and bit 1 for NULLS FIRST.
        flags = element["flags"]
        if flags & 1:
            sorting[element["name"]] = ["desc"] if flags & 2 else ["desc", "nulls_last"]
        elif flags & 2:
            sorting[element["name"]] = ["nulls_first"]

    storage: dict[str, str] = {}
    for option in index["storage"]:
        name, separator, value = option.partition("=")
        if not separator:
            raise DbAdminFatalError("Native DbAdmin returned an invalid index storage option")
        storage[name] = value
    names = [None if item["expression"] else item["name"] for item in elements]
    return json.dumps({
        "columns": names,
        "unique": index["unique"],
        "where": index["where"],
        "expressions": [item["name"] for item in elements] if None in names else None,
        "sorting": sorting,
        "using": index["using"],
        "include": index["include"],
        "ops": {
            item["name"]: item["opclass"] for item in elements if not item["default_opclass"]
        },
        "with": storage,
        "nulls_not_distinct": index["nulls_not_distinct"],
    }, sort_keys=True)


def _column_default(expression: str) -> str:
    """Keep the established public-schema notation for sequence defaults."""
    sequence = _SEQUENCE_DEFAULT.search(expression)
    if sequence is not None and "." not in sequence[2]:
        expression = f'{sequence[1]}"public".{sequence[2]}{sequence[3]}'
    return expression.strip()


async def inspect_public_schema(connection: AsyncConnection) -> SchemaSnapshot:
    """Inspect only ``public``; other schemas are deliberately invisible here."""

    database_name, login, role, search_path = (await connection.execute(text(
        "SELECT pg_catalog.current_database(), session_user, "
        "pg_catalog.current_setting('role'), pg_catalog.current_setting('search_path')"
    ))).one()
    frame = await postgres_operation("schema-catalog", {
        "database_name": str(database_name),
        "login": str(login),
        "role": str(role),
        "search_path": str(search_path),
    })
    try:
        catalog = _CATALOG.validate_json(frame, strict=True)
    except ValidationError:
        raise DbAdminFatalError("Native DbAdmin returned an incomplete or invalid schema catalog") from None

    types_by_table: dict[str, dict[str, str | None]] = {}
    nullable_by_table: dict[str, set[str]] = {}
    for table, column, is_nullable, definition in catalog["columns"]:
        types_by_table.setdefault(table, {})[column] = definition
        if is_nullable:
            nullable_by_table.setdefault(table, set()).add(column)
    tables = {
        table: LiveTable(
            table,
            frozenset(columns),
            frozenset(nullable_by_table.get(table, ())),
            definitions={
                ("column_type", column): definition.upper()
                for column, definition in columns.items()
                if definition is not None
            },
        )
        for table, columns in types_by_table.items()
    }
    enum_values: dict[str, list[str]] = {}
    for name, value in catalog["enums"]:
        enum_values.setdefault(name, []).append(value)
    for table, name, kind, definition, validated in catalog["constraints"]:
        live_table = tables.get(table)
        if live_table is not None:
            live_table.constraints[name] = LiveConstraint(
                "check" if kind == "c" else "exclusion", definition, validated,
            )
    for table, column, expression in catalog["defaults"]:
        live_table = tables.get(table)
        if live_table is not None:
            live_table.definitions[("column_default", column)] = _column_default(expression)
    for table, name, columns, remote_table, remote_columns, options in catalog["foreign_keys"]:
        live_table = tables.get(table)
        if live_table is not None:
            live_table.definitions[("foreign_key", name)] = json.dumps({
                "columns": columns, "table": remote_table,
                "remote": remote_columns, "options": options,
            }, sort_keys=True)
    for table, name, definition in catalog["indexes"]:
        live_table = tables.get(table)
        if live_table is not None:
            live_table.definitions[("index", name)] = _index_definition(definition)
    return SchemaSnapshot(
        tables=tables,
        enums={name: tuple(values) for name, values in enum_values.items()},
    )


def target_enum_values(metadata: MetaData) -> dict[str, tuple[str, ...]]:
    """Collect native PostgreSQL enum targets from SQLAlchemy metadata."""

    result: dict[str, tuple[str, ...]] = {}
    for table in metadata.tables.values():
        for column in table.columns:
            column_type = column.type
            enum_type = cast(ARRAY[object], column_type).item_type if isinstance(column_type, ARRAY) else column_type
            if not isinstance(enum_type, SqlEnum) or not enum_type.native_enum:
                continue
            enum_schema: object = getattr(enum_type, "schema", None)
            if enum_schema not in {None, "public"}:
                raise ValueError(f"DbAdmin target contains enum outside public: {enum_schema}.{enum_type.name}")
            if enum_type.name is None:
                continue
            name = str(enum_type.name)
            values = tuple(str(value) for value in enum_type.enums)
            previous = result.setdefault(name, values)
            if previous != values:
                raise ValueError(
                    f"SQLAlchemy enum {name!r} has contradictory declarations"
                )
    return result


def compute_transitions(
    live: SchemaSnapshot,
    target: MetaData,
) -> SchemaTransitionSet:
    """Compare live public objects to the authoritative SQLAlchemy target."""

    target_tables = {
        table.name: table
        for table in target.tables.values()
        if table.schema in {None, "public"}
    }
    target_enums = target_enum_values(target)
    result = run_core_rule("dbadmin-transitions", {
        "live_tables": {
            name: {
                "columns": sorted(table.columns),
                "nullable_columns": sorted(table.nullable_columns),
                "definitions": list(table.definitions.items()),
            }
            for name, table in live.tables.items()
        },
        "target_tables": {
            name: {
                "columns": {
                    column.name: {
                        "nullable": column.nullable,
                        "has_server_default": column.server_default is not None,
                        "implicit_sequence_default": column.primary_key and column.autoincrement in (True, "auto"),
                    }
                    for column in table.columns
                },
                "definitions": list(_target_definitions(table).items()) if name in live.tables else [],
            }
            for name, table in target_tables.items()
        },
        "live_enums": live.enums,
        "target_enums": target_enums,
    })
    return SchemaTransitionSet(**_TRANSITIONS.validate_json(result, strict=True))


def _target_definitions(table: Table) -> dict[tuple[str, str], str]:
    """Render the definitions in the same dialect used by the live snapshot."""
    wanted: dict[tuple[str, str], str] = {}
    for column in table.columns:
        wanted[("column_type", column.name)] = str(column.type.compile(dialect=dialect())).upper()
        if isinstance(column.server_default, DefaultClause):
            wanted[("column_default", column.name)] = str(column.server_default.arg).strip()
    for index in table.indexes:
        options = index.dialect_options["postgresql"]
        predicate = options.get("where")
        expressions = [expression if isinstance(expression, str) else str(expression.compile(dialect=dialect(), compile_kwargs={"include_table": False, "literal_binds": True})) for expression in index.expressions]
        columns = [expression.name if isinstance(expression, Column) else None for expression in index.expressions]
        wanted[("index", str(index.name))] = json.dumps({
            "columns": columns, "unique": bool(index.unique),
            "where": str(predicate) if predicate is not None else "",
            "expressions": expressions if None in columns else None,
            "sorting": {},
            "using": options.get("using") or "btree",
            "include": options.get("include") or [],
            "ops": options.get("ops") or {},
            "with": {str(key): str(value) for key, value in cast(dict[str, Any], options.get("with") or {}).items()},
            "nulls_not_distinct": bool(options.get("nulls_not_distinct")),
        }, sort_keys=True)
    for key in table.foreign_key_constraints:
        wanted[("foreign_key", str(key.name))] = json.dumps({
            "columns": list(key.column_keys), "table": key.referred_table.name,
            "remote": [element.column.name for element in key.elements],
            "options": {name: value for name, value in {
                "ondelete": key.ondelete, "onupdate": key.onupdate,
                "deferrable": key.deferrable, "initially": key.initially,
            }.items() if value is not None},
        }, sort_keys=True)
    return wanted


def validate_target_schema(metadata: MetaData) -> None:
    """Fail before Atlas when a model escapes the authoritative public schema."""

    invalid = sorted(
        table.fullname
        for table in metadata.tables.values()
        if table.schema not in {None, "public"}
    )
    if invalid:
        raise ValueError(
            "DbAdmin target contains tables outside public: " + ", ".join(invalid)
        )
    target_enum_values(metadata)  # Also reject foreign or contradictory enum declarations.
