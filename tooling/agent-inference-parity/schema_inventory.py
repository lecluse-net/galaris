"""Compare the active PostgreSQL schemas independently converged by both DbAdmin runtimes."""

import re

import asyncpg


type Inventory = dict[str, set[tuple]]


QUERIES = {
    "tables":
        """SELECT table_name FROM information_schema.tables
           WHERE table_schema='public' AND table_type='BASE TABLE'""",
    "privilege codes": "SELECT code FROM public.privileges",
    "columns":
        """SELECT c.table_name, c.column_name, c.udt_schema, c.udt_name, c.is_nullable,
                  c.character_maximum_length, c.numeric_precision, c.numeric_scale
           FROM information_schema.columns c
           JOIN information_schema.tables t USING(table_catalog, table_schema, table_name)
           WHERE c.table_schema='public' AND t.table_type='BASE TABLE'""",
    "constraints":
        # PostgreSQL strips redundant grouping itself when deparsing CHECK.
        """SELECT relation.relname, c.conname, c.contype::text,
                  c.convalidated, c.condeferrable, c.condeferred, c.connoinherit,
                  pg_get_constraintdef(c.oid, c.contype='c')
           FROM pg_constraint c
           JOIN pg_class relation ON relation.oid=c.conrelid
           JOIN pg_namespace n ON n.oid=relation.relnamespace
           WHERE n.nspname='public' AND relation.relkind IN ('r','p')
             AND c.contype IN ('p','f','u','c','x')""",
    "indexes":
        """SELECT relation.relname, idx.relname, i.indisvalid, i.indisready, i.indisreplident,
                  pg_get_indexdef(i.indexrelid)
           FROM pg_index i
           JOIN pg_class relation ON relation.oid=i.indrelid
           JOIN pg_class idx ON idx.oid=i.indexrelid
           JOIN pg_namespace n ON n.oid=relation.relnamespace
           WHERE n.nspname='public' AND relation.relkind IN ('r','p')""",
    "column expressions":
        # Compare plain nonnegative numeric defaults with the same literal
        # explicitly cast to its own destination type. Preserve other expressions.
        """WITH expressions AS (
               SELECT relation.relname, a.attname, a.attidentity::text, a.attgenerated::text,
                      typ.typname, typ.typnamespace,
                      pg_get_expr(d.adbin, d.adrelid) AS definition
               FROM pg_attribute a
               JOIN pg_class relation ON relation.oid=a.attrelid
               JOIN pg_namespace n ON n.oid=relation.relnamespace
               JOIN pg_type typ ON typ.oid=a.atttypid
               LEFT JOIN pg_attrdef d ON d.adrelid=a.attrelid AND d.adnum=a.attnum
               WHERE n.nspname='public' AND relation.relkind IN ('r','p')
                 AND a.attnum>0 AND NOT a.attisdropped
                 AND (d.oid IS NOT NULL OR a.attidentity<>'' OR a.attgenerated<>'')
           )
           SELECT relname, attname, attidentity, attgenerated,
                  COALESCE(
                      CASE WHEN attgenerated='' AND typnamespace='pg_catalog'::regnamespace
                           THEN CASE typname
                               WHEN 'int8' THEN substring(definition FROM '^''([0-9]+)''::bigint$')
                               WHEN 'float8' THEN substring(definition FROM '^''([0-9]+(?:[.][0-9]+)?)''::double precision$')
                           END
                      END,
                      definition
                  )
           FROM expressions""",
}


async def read(db: asyncpg.Connection) -> Inventory:
    async with db.transaction(readonly=True):
        # Use the same qualification for deparsed object names in both databases.
        await db.execute("SET LOCAL search_path TO pg_catalog")
        return {label: {tuple(row) for row in await db.fetch(query)} for label, query in QUERIES.items()}


def project_legacy_work(inventory: Inventory) -> Inventory:
    """Compare the pre-rename Python reference using the canonical Work names."""
    if ("tasks",) not in inventory["tables"] or ("work",) in inventory["tables"]:
        return inventory

    exceptions = {
        "ix_tasks_agent_recent": "ix_work_items_agent_recent",
        "ix_tasks_recent": "ix_work_items_recent",
        "lab_tasks": "lab_work_items",
        "taskstatus": "workstatus",
    }
    exact_names = re.compile(r"(?<![A-Za-z0-9])(?:" + "|".join(exceptions) + r")(?![A-Za-z0-9])")
    domain_names = re.compile(r"(?<![A-Za-z0-9])(?:tasks?|TASK)(?![A-Za-z0-9])")

    def project_value(value: object) -> object:
        if not isinstance(value, str):
            return value
        value = exact_names.sub(lambda match: exceptions[match[0]], value)
        return domain_names.sub(lambda match: "WORK" if match[0] == "TASK" else "work", value)

    projected = {}
    for label, rows in inventory.items():
        renamed = {tuple(map(project_value, row)) for row in rows}
        assert len(renamed) == len(rows), f"Conflicting legacy Work names in PostgreSQL {label}"
        projected[label] = renamed
    return projected


def compare(python: Inventory, rust: Inventory) -> None:
    for label, expected in project_legacy_work(python).items():
        actual = rust[label]
        assert expected == actual, (
            f"Public PostgreSQL {label} differ",
            {"python_only": sorted(expected - actual), "rust_only": sorted(actual - expected)},
        )
    counts = ", ".join(f"{len(rows)} {label}" for label, rows in python.items())
    print(f"PostgreSQL inventories match ({counts}).")
