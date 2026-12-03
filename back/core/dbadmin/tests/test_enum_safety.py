"""Real PostgreSQL upgrade guarantees beyond a fresh, superuser-owned schema."""

import asyncio

import pytest
import pytest_asyncio
from sqlalchemy import text

from core import settings
from core.dbadmin import DbAdminEnumMapping, DbAdminFatalError, DbAdminRegistry
from core.dbadmin.contracts import EnumTransition
from core.dbadmin._internal.enums import prepare_enum_transitions
from core.dbadmin.tests.enum_probe import enum_context


@pytest_asyncio.fixture
async def connection(committed_database):
    async with committed_database.kw["bind"].connect() as connection:
        yield connection


async def apply(connection, changes, mappings):
    await connection.commit()
    await prepare_enum_transitions(changes, mappings)


def registry(name="safety_state"):
    result = DbAdminRegistry()
    result.register_enum_mapping(DbAdminEnumMapping(name, {"old": "new"}))
    return result


def transition(name="safety_state"):
    return EnumTransition(name, ("open", "old"), ("open", "new"))


async def setup(connection):
    await connection.execute(text("CREATE TYPE public.safety_state AS ENUM ('open', 'old')"))
    await connection.execute(text("CREATE TABLE public.safety_rows (state public.safety_state DEFAULT 'old')"))
    await connection.execute(text("INSERT INTO public.safety_rows DEFAULT VALUES"))


@pytest.mark.asyncio
async def test_replacement_preserves_defaults_privileges_owner_and_replay(connection):
    await setup(connection)
    await connection.execute(text("CREATE ROLE safety_owner NOLOGIN"))
    await connection.execute(text("CREATE ROLE safety_reader NOLOGIN"))
    await connection.execute(text("ALTER TYPE public.safety_state OWNER TO safety_owner"))
    await connection.execute(text("SET LOCAL ROLE safety_owner"))
    await connection.execute(text("REVOKE USAGE ON TYPE public.safety_state FROM PUBLIC"))
    await connection.execute(text("GRANT USAGE ON TYPE public.safety_state TO safety_reader WITH GRANT OPTION"))
    await connection.execute(text("COMMENT ON TYPE public.safety_state IS 'Synthetic state'"))
    await connection.execute(text("RESET ROLE"))
    before = (await connection.execute(text(
        "SELECT pg_get_userbyid(typowner), typacl::text, obj_description(oid, 'pg_type') "
        "FROM pg_type WHERE typname='safety_state' AND typnamespace='public'::regnamespace"
    ))).one()
    await apply(connection, (transition(),), registry())
    # The default must already work before Atlas (or a failure in the next phase).
    await connection.execute(text("INSERT INTO public.safety_rows DEFAULT VALUES"))
    await apply(connection, (transition(),), registry())
    assert (await connection.execute(text("SELECT state::text FROM public.safety_rows"))).scalars().all() == ["new", "new"]
    after = (await connection.execute(text(
        "SELECT pg_get_userbyid(typowner), typacl::text, obj_description(oid, 'pg_type') "
        "FROM pg_type WHERE typname='safety_state' AND typnamespace='public'::regnamespace"
    ))).one()
    assert after == before


@pytest.mark.asyncio
async def test_stale_snapshot_cannot_silently_null_an_unexpected_label(connection):
    await connection.execute(text("CREATE TYPE public.safety_state AS ENUM ('open', 'old', 'unexpected')"))
    await connection.execute(text("CREATE TABLE public.safety_rows (state public.safety_state)"))
    await connection.execute(text("INSERT INTO public.safety_rows VALUES ('unexpected')"))
    with pytest.raises(DbAdminFatalError, match="changed since inspection"):
        await apply(connection, (transition(),), registry())
    assert await connection.scalar(text("SELECT state::text FROM public.safety_rows")) == "unexpected"


@pytest.mark.asyncio
@pytest.mark.parametrize("dependency", [
    "CREATE VIEW public.safety_view AS SELECT state FROM public.safety_rows",
    "ALTER TABLE public.safety_rows ADD CHECK (state <> 'open'::public.safety_state)",
    "CREATE TABLE public.safety_arrays (states public.safety_state[])",
    "CREATE FUNCTION public.safety_fn() RETURNS public.safety_state LANGUAGE sql AS $$ SELECT 'old'::public.safety_state $$",
    "CREATE INDEX safety_partial ON public.safety_rows(state) WHERE state IS NOT NULL",
    "ALTER TABLE public.safety_rows ALTER COLUMN state SET DEFAULT (('o'::text || 'ld'::text)::public.safety_state)",
    "ALTER TABLE public.safety_rows ADD COLUMN label text GENERATED ALWAYS AS (CASE WHEN state IS NULL THEN 'empty' ELSE 'set' END) STORED",
    "CREATE DOMAIN public.safety_domain AS public.safety_state",
    "CREATE TABLE public.safety_child () INHERITS (public.safety_rows)",
    "CREATE TABLE pg_temp.safety_external (state public.safety_state)",
    "CREATE TABLE public.safety_partitioned (state public.safety_state) PARTITION BY LIST (state)",
    "ALTER TABLE public.safety_rows ADD UNIQUE (state), ADD FOREIGN KEY (state) REFERENCES public.safety_rows (state)",
])
async def test_unsupported_dependencies_leave_source_unchanged(connection, dependency):
    await setup(connection)
    await connection.execute(text(dependency))
    with pytest.raises(DbAdminFatalError, match="dependency"):
        await apply(connection, (transition(),), registry())
    assert await connection.scalar(text("SELECT state::text FROM public.safety_rows")) == "old"


@pytest.mark.asyncio
async def test_long_enum_name_and_shadow_schema_do_not_redirect_ddl(connection):
    name = "safety_" + "x" * 56  # PostgreSQL's 63-byte identifier limit.
    await connection.execute(text(f'CREATE TYPE public."{name}" AS ENUM (\'open\', \'old\')'))
    await connection.execute(text(f'CREATE TABLE public.safety_rows (state public."{name}")'))
    await connection.execute(text("INSERT INTO public.safety_rows VALUES ('old')"))
    await connection.execute(text("CREATE SCHEMA safety_shadow"))
    await connection.execute(text(f'CREATE TYPE safety_shadow."{name}" AS ENUM (\'untouched\')'))
    database = (await enum_context(connection))["database_name"]
    await connection.execute(text(f'ALTER DATABASE "{database}" SET search_path TO safety_shadow, public'))
    await apply(connection, (transition(name),), registry(name))
    assert await connection.scalar(text("SELECT state::text FROM public.safety_rows")) == "new"
    assert await connection.scalar(text(f"SELECT 'untouched'::safety_shadow.\"{name}\"::text")) == "untouched"


@pytest.mark.asyncio
async def test_shared_enum_reordering_preserves_indexes_nulls_and_defaults(connection):
    await setup(connection)
    await connection.execute(text("CREATE INDEX safety_index ON public.safety_rows(state)"))
    await connection.execute(text("CREATE TABLE public.safety_more (state public.safety_state UNIQUE DEFAULT 'open')"))
    await connection.execute(text("INSERT INTO public.safety_more VALUES ('old'), (NULL)"))
    change = EnumTransition("safety_state", ("open", "old"), ("new", "open"))
    await apply(connection, (change,), registry())
    await connection.execute(text("INSERT INTO public.safety_more DEFAULT VALUES"))
    assert (await connection.execute(text("SELECT state::text FROM public.safety_more ORDER BY state"))).scalars().all() == ["new", "open", None]
    assert await connection.scalar(text("SELECT indisvalid FROM pg_index WHERE indexrelid='public.safety_index'::regclass"))


@pytest.mark.asyncio
async def test_many_to_one_mapping_cannot_break_a_unique_key(connection):
    await setup(connection)
    await connection.execute(text("ALTER TABLE public.safety_rows ADD UNIQUE (state)"))
    await connection.execute(text("INSERT INTO public.safety_rows VALUES ('open')"))
    mappings = DbAdminRegistry()
    mappings.register_enum_mapping(DbAdminEnumMapping("safety_state", {"old": "open"}))
    with pytest.raises(DbAdminFatalError, match="dependency"):
        await apply(connection, (EnumTransition("safety_state", ("open", "old"), ("open",)),), mappings)
    assert await connection.scalar(text("SELECT count(DISTINCT state) FROM public.safety_rows")) == 2


@pytest.mark.asyncio
@pytest.mark.parametrize("interruption", ["error", "cancel"])
async def test_failed_batch_rolls_back_ddl_defaults_and_rows_then_retries(connection, interruption):
    await setup(connection)
    await connection.execute(text("CREATE TYPE public.safety_second AS ENUM ('open', 'old')"))
    await connection.execute(text("CREATE TABLE public.safety_second_rows (state public.safety_second DEFAULT 'old')"))
    await connection.execute(text("INSERT INTO public.safety_second_rows DEFAULT VALUES"))
    await connection.execute(text("CREATE TYPE public.safety_add AS ENUM ('open')"))
    changes = (EnumTransition("safety_add", ("open",), ("open", "extra")), transition(), transition("safety_second"))
    mappings = registry()
    mappings.register_enum_mapping(DbAdminEnumMapping("safety_second", {"old": "new"}))

    # Inject a failure after earlier native changes, without mocking any DDL.
    barrier = 432918
    effect = (
        f"PERFORM pg_advisory_xact_lock({barrier});" if interruption == "cancel"
        else "RAISE EXCEPTION 'synthetic interruption';"
    )
    await connection.execute(text(f"""
        CREATE FUNCTION public.safety_interrupt() RETURNS event_trigger LANGUAGE plpgsql AS $$
        BEGIN
            IF EXISTS (
                SELECT 1 FROM pg_event_trigger_ddl_commands()
                WHERE objid = 'public.safety_second_rows'::regclass
            ) THEN
                IF NOT EXISTS (SELECT 1 FROM public.safety_rows WHERE state::text = 'new')
                OR NOT EXISTS (
                    SELECT 1 FROM pg_enum WHERE enumtypid = 'public.safety_add'::regtype AND enumlabel = 'extra'
                ) THEN
                    RAISE EXCEPTION 'batch did not reach the interruption after earlier changes';
                END IF;
                {effect}
            END IF;
        END
        $$
    """))
    await connection.execute(text(
        "CREATE EVENT TRIGGER safety_interrupt ON ddl_command_end WHEN TAG IN ('ALTER TABLE') "
        "EXECUTE FUNCTION public.safety_interrupt()"
    ))
    await connection.commit()
    if interruption == "error":
        with pytest.raises(DbAdminFatalError, match="synthetic interruption"):
            await prepare_enum_transitions(changes, mappings)
    else:
        await connection.execute(text(f"SELECT pg_advisory_lock({barrier})"))
        migrating = asyncio.create_task(prepare_enum_transitions(changes, mappings))
        try:
            async with asyncio.timeout(10):
                while not await connection.scalar(text(
                    "SELECT EXISTS(SELECT 1 FROM pg_locks WHERE locktype='advisory' AND NOT granted "
                    f"AND objid={barrier} AND database=(SELECT oid FROM pg_database WHERE datname=current_database()))"
                )):
                    if migrating.done():
                        await migrating
                        pytest.fail("Native ENUM batch finished before cancellation")
                    await asyncio.sleep(0.02)
            migrating.cancel()
            with pytest.raises(asyncio.CancelledError):
                await migrating
        finally:
            if not migrating.done():
                migrating.cancel()
                await asyncio.gather(migrating, return_exceptions=True)
            await connection.execute(text(f"SELECT pg_advisory_unlock({barrier})"))
        # A terminated process cannot commit. Acquiring a conflicting table lock
        # also waits until PostgreSQL has discarded its open transaction.
        await connection.execute(text("LOCK TABLE public.safety_rows IN ACCESS SHARE MODE"))
    await connection.execute(text("DROP EVENT TRIGGER safety_interrupt"))
    assert await connection.scalar(text("SELECT state::text FROM public.safety_rows")) == "old"
    await connection.execute(text("INSERT INTO public.safety_rows DEFAULT VALUES"))
    assert await connection.scalar(text("SELECT count(*) FROM public.safety_rows WHERE state='old'")) == 2
    assert await connection.scalar(text("SELECT count(*) FROM pg_type WHERE typname LIKE 'dbadmin_enum_%' OR typname LIKE 'dbadmin_old_%'")) == 0
    assert await connection.scalar(text("SELECT count(*) FROM pg_enum e JOIN pg_type t ON t.oid=e.enumtypid WHERE t.typname='safety_add'")) == 1
    await apply(connection, changes, mappings)
    assert await connection.scalar(text("SELECT state::text FROM public.safety_second_rows")) == "new"


@pytest.mark.asyncio
@pytest.mark.parametrize("label", [":parameter", "quote'and\\slash", "été"])
async def test_label_conversion_preserves_literals(connection, label):
    await setup(connection)
    change = EnumTransition("safety_state", ("open", "old"), ("open", label))
    mappings = DbAdminRegistry()
    mappings.register_enum_mapping(DbAdminEnumMapping("safety_state", {"old": label}))
    await apply(connection, (change,), mappings)
    await connection.execute(text("INSERT INTO public.safety_rows DEFAULT VALUES"))
    assert (await connection.execute(text("SELECT state::text FROM public.safety_rows"))).scalars().all() == [label, label]
    # A later release must recognize and preserve that quoted constant default.
    mappings = DbAdminRegistry()
    mappings.register_enum_mapping(DbAdminEnumMapping("safety_state", {label: "final"}))
    await apply(connection, (EnumTransition("safety_state", ("open", label), ("open", "final")),), mappings)
    await connection.execute(text("INSERT INTO public.safety_rows DEFAULT VALUES"))
    assert (await connection.execute(text("SELECT state::text FROM public.safety_rows"))).scalars().all() == ["final"] * 3


@pytest.mark.asyncio
async def test_lock_timeout_leaves_upgrade_replayable(connection, monkeypatch):
    await setup(connection)
    await connection.commit()
    async with connection.begin():
        await connection.execute(text("LOCK TABLE public.safety_rows IN ACCESS SHARE MODE"))
        monkeypatch.setattr(settings, "DB_LOCK_TIMEOUT_MS", 50)
        with pytest.raises(DbAdminFatalError, match="lock timeout"):
            await prepare_enum_transitions((transition(),), registry())
        assert await connection.scalar(text("SELECT state::text FROM public.safety_rows")) == "old"
    await prepare_enum_transitions((transition(),), registry())
    await connection.execute(text("INSERT INTO public.safety_rows DEFAULT VALUES"))
    assert await connection.scalar(text("SELECT count(*) FROM public.safety_rows WHERE state='new'")) == 2
