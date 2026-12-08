<p align="right"><a href="../../fr/dev/dbadmin.md">Français</a> · <strong>English</strong></p>

# `core.dbadmin` — database evolution

This document describes the developer contract for `core.dbadmin`, Galaris's sole path for evolving the PostgreSQL `public` schema and permanent data. The
[contracts and tests](../../../back/core/dbadmin/) remain authoritative if this document diverges from the code.

## Principles

- Active SQLAlchemy models fully describe the target `public` schema.
- DbAdmin uses Atlas as a private implementation detail to converge the database toward that target.
- DbAdmin prepares `vector` and `pg_trgm` before declared indexes: trigrams accelerate
  literal Memory searches without changing permissions or results.
- Galaris uses neither Alembic, numbered migrations, nor a linear version history.
- Each synchronization compares the current database with the target of the current branch.
- Special transformations are idempotent actions triggered by the current delta, not by an already-applied revision number.
- Datasets and reconcilers converge the data after the schema; they must not be duplicated in the FastAPI lifespan.

This architecture is intentionally **versionless**. Switching from one branch to another produces a new delta between the local database and the models on that branch, without imposing a global `v1 → v2 → v3` chain.

## Commands and environments

After modifying a model or permanent data during development:

```bash
make sync-db
```

This target is reserved for `APP_ENV=dev` and calls `python -m core.dbadmin synchronize` in the backend container. In production, do not call it separately: `make update` restarts the backend, whose entrypoint runs DbAdmin before Uvicorn.

The useful internal commands are:

```bash
python -m core.dbadmin synchronize --dry-run
python -m core.dbadmin status --latest
```

They must also be run in the container. The dry run displays the Atlas plan, but executes no actions, datasets, or reconcilers and does not persist a run.

## What DbAdmin compares

DbAdmin inspects the tables, columns, nullability, and ENUMs of the PostgreSQL `public` schema, then compares them with the SQLAlchemy metadata. The resulting `SchemaTransitionSet` exposes:

| Signal | Content |
|---|---|
| `added_tables` | tables present in the target but absent from the database |
| `removed_tables` | tables present in the database but absent from the target |
| `added_columns` | `table.column` keys added to an existing table |
| `removed_columns` | `table.column` keys removed from an existing table |
| `required_columns` | new or existing columns that must become `NOT NULL` |
| `enums` | ENUMs whose values or order differ |
| `definitions` | before/after definitions for types, defaults, indexes and foreign keys |

The `table_added()` and `column_added()` helpers cover the two most common cases. The other sets can be queried directly by an action predicate.

Index definitions also carry access method, expressions, observed ordering, included columns,
operator classes, storage options and `NULLS NOT DISTINCT`. Differences are observations,
not proof of a lossless conversion. CHECK/exclusion constraints and other constructs outside
this contract remain in the Atlas plan; no new automatic transformation depends on them.

## Synchronization lifecycle

A non-dry synchronization follows this order:

1. load the `<module>.dbadmin` contributions from active modules;
2. wait for PostgreSQL and acquire a global advisory lock;
3. inspect `public`, calculate the delta toward the canonical target, and preflight ENUM changes;
4. create the DbAdmin journal tables if necessary;
5. check unfinished actions and explicitly compatible successors, then journal every
   obligation from the delta before any DDL;
6. execute `BEFORE_EXPAND` actions;
7. prepare ENUM changes;
8. apply with Atlas a target in which new required columns are temporarily nullable;
9. execute `AFTER_EXPAND` actions;
10. converge the datasets, then the reconcilers;
11. execute `AFTER_DATASET` actions;
12. make the columns whose backfill is complete `NOT NULL` and reapply the Atlas target;
13. execute `AFTER_CONTRACT` actions;
14. release the lock, calculate the verdict, and persist a bounded summary.

All phases receive the same `SchemaTransitionSet`, calculated before the first Atlas application. An `AFTER_EXPAND` action can react to a planned column removal while the source column is still available for data transfer.

### Action phases

| Phase | Timing | Typical use |
|---|---|---|
| `BEFORE_EXPAND` | before any Atlas intervention | preserve threatened data or prepare a transformation |
| `AFTER_EXPAND` | after the new structure is created | backfill or reinsert into the new model |
| `AFTER_DATASET` | after the datasets and reconcilers | use freshly converged permanent references |
| `AFTER_CONTRACT` | after the final Atlas pass | verify or clean up a transitional state |

The first Atlas pass prevents table and column drops and temporarily keeps the relevant required columns nullable. This does not make type conversions lossless: those still require an appropriate action. A failed indispensable pre-expansion action stops DDL. Deferred contributions preserve source data while allowing additions. Destructive contraction and `AFTER_CONTRACT` actions wait for preparation and required-column backfills to complete.

Changes to existing foreign keys also wait for contraction. A reference redirected to a new
table therefore retains its source target until actions have copied the data. This also
prevents Atlas from replacing a constraint before creating its new target table when the
delta contains cyclic dependencies. Foreign keys on new tables are created during expansion.

A column removed from the model can remain during this phase and block new inserts if it is
still `NOT NULL` without a default. The Memory/Document transition handles this with a
`BEFORE_EXPAND` action: after verifying the archive, the old `share_id` and `share_kind`
columns become nullable until Atlas removes them. Upgrade tests retain the historical
constraints and have the real contact reconciler create a contact before contraction.

## Modifying the schema

For an ordinary evolution:

1. modify the SQLAlchemy model under `back/core`, `back/app`, or `back/bridge`;
2. verify that the module is active in `back/modules.py` and that its model is imported;
3. add an action only if existing data requires a special transformation;
4. run `make sync-db`;
5. inspect the result and test the modified contract.

Never:

- run Atlas directly;
- create an Alembic migration;
- execute `public` DDL during FastAPI startup;
- define an application table outside `public` in the `Base` metadata;
- keep a technical table in `public` that is absent from the SQLAlchemy target.

### New required column

An incomplete backfill preserves the nullable column for recovery, but `STAGED` returns a
nonzero exit code and blocks startup. Its DbAdmin action must finish before serving traffic.
A failed contraction is fatal. An incomplete schema is never a successful update.

A new `NOT NULL` column without a server default is initially created nullable. An `AFTER_EXPAND` action fills existing rows. DbAdmin tightens the column only when no `NULL` value remains.

```python
from typing import cast

from sqlalchemy import Table, func, select, update
from sqlalchemy.ext.asyncio import AsyncSession

from core.dbadmin import (
    DbAdminAction,
    DbAdminPhase,
    DbAdminRegistry,
    SchemaTransitionSet,
)


def _needs_backfill(transitions: SchemaTransitionSet) -> bool:
    return any(item.key == "widgets.owner_id" for item in transitions.required_columns)


async def _backfill(
    session: AsyncSession,
    _transitions: SchemaTransitionSet,
) -> None:
    widgets = cast(Table, Widget.__table__)
    await session.execute(
        update(widgets)
        .where(widgets.c.owner_id.is_(None))
        .values(owner_id=widgets.c.created_by)
    )


async def _is_complete(
    session: AsyncSession,
    _transitions: SchemaTransitionSet,
) -> bool:
    widgets = cast(Table, Widget.__table__)
    missing = await session.scalar(
        select(func.count()).select_from(widgets).where(widgets.c.owner_id.is_(None))
    )
    return int(missing or 0) == 0


def register_dbadmin(registry: DbAdminRegistry) -> None:
    registry.register_action(
        DbAdminAction(
            key="app.widget.backfill_owners",
            phase=DbAdminPhase.AFTER_EXPAND,
            checksum="v1-created-by",
            predicate=_needs_backfill,
            handler=_backfill,
            postcondition=_is_complete,
        )
    )
```

The checksum is a stable developer fingerprint of the expected behavior. It is neither a migration number nor a global ordering.

### ENUM

Adding an ENUM value is automatic. Removing, renaming, or reordering values requires a complete `DbAdminEnumMapping` for each old value that does not remain valid. DbAdmin prepares the conversion before Atlas and rejects an incomplete destructive transformation.

Before any action, including in dry-run mode, DbAdmin checks that the current PostgreSQL role
can alter every affected enum. Direct ownership, immediately inherited owner privileges and
superusers are accepted; type `USAGE` alone or membership allowing only `SET ROLE` is insufficient.
A denial identifies the type, its owner and the current role, then stops synchronization before
data cleanup or transformations. The diagnostic may be saved to an existing DbAdmin journal.
A PostgreSQL administrator must correct ownership or inherited privileges before retrying
`make update` in production. DbAdmin neither changes owners nor elevates its privileges.
Rights are checked again on the DDL connection immediately before conversion; this does not
replace PostgreSQL's checks if an administrator changes permissions during the operation.

Preflight also checks table ownership, the privileges needed to recreate the type and restore
its owner, and PostgreSQL dependencies. It never evaluates a computed default to guess its value.
Automatic replacement supports scalar columns in ordinary `public` tables, constant or `NULL`
defaults, and simple indexes. Unique indexes require an injective mapping: two old labels cannot
map to the same label. Enums used only inside arrays are also discovered in the models; adding
labels remains supported, while replacing an enum with array consumers is rejected.

Views, functions, domains, arrays, foreign keys, CHECK constraints, partial or expression indexes,
generated columns, inherited/partitioned tables, and dependencies outside `public` are not rebuilt
automatically. A diagnostic identifies the blocking dependency before business actions. Grants
issued by the owner are preserved, including grant options and revoked `PUBLIC` access; grant
chains issued by other roles are explicitly rejected. Such cases need a transition across
multiple releases or an extension to DbAdmin with a PostgreSQL contract test, never `DROP CASCADE`.

Conversion restores constant defaults (using the same mapping as rows), ownership, grants and
the type comment **inside the enum transaction**, before Atlas. All DDL names explicitly target
`public`. Temporary names stay below PostgreSQL's identifier limit even for a maximum-length
original name; quotes, colons and backslashes in labels remain literal.

A savepoint protects the entire enum batch: an error or cancellation also rolls back enums already
converted in that batch. Tables are locked in a stable order and checks run again after acquisition;
existing `DB_LOCK_TIMEOUT_MS` and `DB_STATEMENT_TIMEOUT_MS` limits apply. State that differs from the
inspected snapshot is rejected; state already matching the target is skipped on replay. Unexpected
labels are never implicitly replaced with `NULL`. Failed conversion commits no temporary types.

This guarantee covers the enum batch, not the entire upgrade: previously committed actions and
Atlas phases have separate transactions. Concurrent administrator changes, locks acquired after
preflight, or a later Atlas failure remain possible. Destructive transitions still need the
preparation and recovery strategy below. Complete removal of a type absent from the models remains
managed by Atlas.

## Conditional actions

A `DbAdminAction` declares:

| Field | Contract |
|---|---|
| `key` | stable global identity, generally prefixed by the module |
| `phase` | single execution phase |
| `checksum` | behavior identity as long as the action remains unfinished |
| `predicate` | pure decision based on the current delta |
| `handler` | async transformation receiving an `AsyncSession` |
| `postcondition` | async proof that the desired state has been reached |
| `required` | does an exception make the verdict fatal; true by default |

Before the handler, DbAdmin evaluates the postcondition. If it is already true, the action becomes `already_satisfied`. Otherwise, the handler and the second postcondition check run in the same transaction: success is validated by commit, and an exception is canceled by rollback. A crash after the commit but before the status is written can be recovered from through the postcondition on the next run.

The handler must therefore:

- be idempotent;
- process a bounded volume or use an explicit recovery strategy;
- never depend on the journaled status as a business source of truth;
- not write secrets to logs or errors;
- let the postcondition verify the actual state, not merely that the code ran;
- use only the public `core.dbadmin` surface, never `core.dbadmin._internal`.

An action belongs to a single phase. To bracket Atlas, register two distinct actions with their own keys and postconditions.

When a transfer initializes mutable state (text, memberships or permissions), its
postcondition must distinguish transfer evidence from current business values.
Commit a verified copy and its marker atomically; replay must preserve later edits
and revoked permissions. To resume a published import without per-row markers,
`action_previously_completed(session, key)` exposes historical success retained by
the journal, including after staging the obligation again. This information alone
does not prove current data validity or replace transfer verification. Retirement
of `agents.group_id` illustrates the transition to per-row source archives.

## Temporary backup and reinsertion

A complex transformation may require preserving the old representation before building the new one:

```text
BEFORE_EXPAND
  old structure
        ↓ idempotent copy
  galaris_migration.widget_backup

first Atlas application
        ↓
AFTER_EXPAND
  read the backup
        ↓ transformation
  write to the new public model

final Atlas pass
        ↓
AFTER_CONTRACT
  final validation or explicit cleanup
```

Two different sessions execute the actions before and after Atlas. A PostgreSQL `TEMP` table therefore cannot carry data between phases. A temporary table not declared in `public` would also be removed by Atlas.

For a durable backup between phases:

- use a schema outside the target, such as `galaris_migration`;
- create the table and copy the data idempotently;
- do not add it to the SQLAlchemy `Base` metadata, which accepts only `public`;
- define a key that allows resumption without duplicates;
- verify completeness and integrity in the postcondition;
- explicitly decide whether the backup is retained for auditing or deleted after validation.

The two actions can share a predicate based on the initial delta:

```python
def _moves_legacy_payload(transitions: SchemaTransitionSet) -> bool:
    return (
        "records.payload" in transitions.removed_columns
        and "records.document_id" in transitions.added_columns
    )
```

### Effective barriers and limits

An exception from a `required=True` action in `BEFORE_EXPAND` stops the pipeline before Atlas.
A postcondition that is still false produces a deferred state: expansion can create
new objects while preserving source tables and columns. After expansion or datasets, an
indispensable failure prevents contraction; a non-fatal issue preserves sources and keeps the
schema available for recovery without permitting startup. `AFTER_CONTRACT` waits for convergence.

These barriers and recovery are tested on PostgreSQL. They are not a global transaction:
a successful expansion remains applied if a later phase fails. Type changes can also lose data;
preventing table/column drops does not make those changes safe. Keep the old representation,
back up and backfill before removing it in a subsequent release for these transformations.

## Datasets, reconcilers, or actions?

| Need | Contract |
|---|---|
| permanent set of rows described by a natural key | `DbAdminDataset` |
| fully reconstructible derived projection | `DbAdminReconciler` |
| transformation conditioned on a schema change | `DbAdminAction` |
| table, column, index, or constraint change | SQLAlchemy model, applied by Atlas |

Datasets are ordered by `depends_on`. Reconcilers then run and may also depend on datasets or other reconcilers. Actions have no dependency graph: their primary order is their phase, then their sorted key in the registry. If two transformations must be atomically ordered within the same phase, combine them in a coherent handler instead of artificially relying on lexical sorting.

### Initial data subsequently owned by administrators

The `app.agent.initial_galaris` dataset proposes **Galaris** once, managed by the
first active administrator, with its dedicated avatar bundled in the backend, the internal Harness,
and the current default LLM profile. At creation, the assistant receives the catalog's
automatically provisioned built-in connections, with their functions enabled, plus Topics.
Services, Agent and Skills receive `all` scope. Chat receives `all` for inter-agent messaging
and enables automatic answers. Agenda, Contact, Documents, Goals, Processes and work items retain
personal scope. The assistant receives an individual authorization for `galaris-lab`,
`galaris-knowledge` and `galaris-plugin-development`. These skills remain globally disabled by default.

DbAdmin proposes the agent after transferring legacy Services. Its initial permissions apply
to the consolidated catalogue. If a Service still awaits transfer, the proposal waits for the
next synchronization.

Renaming built-in Services preserves their identifiers and connection references. DbAdmin
moves function settings and authorization history with relocated tools, including the merges into
Chat, Galaris, Multimedia and Browser and the transfers to Documents, work items and Processes.
Different settings for the same function abort the transfer transaction
and preserve both values.
If no administrator exists yet, the first signup replays the same dataset.
The internal global `galaris.agent_id` parameter retains the agent's ID after renaming and deletion:
later synchronizations neither recreate the agent nor reset its settings or revoked
grants. Existing installations also receive this proposal. See
[decision 0135](../../../project/decisions/0135-default-galaris-agent.md).

The `app.skill.galaris_category` and `app.skill.galaris_category_assignments` datasets
create the **Galaris** category and assign uncategorized Galaris system skills to it.
Assignments use `update_only_null=True` to preserve custom classifications.
Global and individual authorizations are preserved; any existing Galaris category rules
apply to skills joining that category.

`app.skill.assignments` adds the initial `galaris-plugin-development` authorization to the recorded
assistant when no assignment exists. Synchronization preserves existing assignment states,
including explicit revocation.

Agent titles (`titles`) are initialized with i18n keys `agent_titles.mr` (`M`) and
`agent_titles.ms` (`F`) in the existing `label` field by
`app.agent.initial_titles`, in the `AFTER_EXPAND` phase, only when the table is first created.
This is not a permanent dataset: `update_columns=()` would preserve values but recreate
deleted or renamed rows on later synchronizations. Subsequent starts and updates therefore
leave this reference data unchanged, even when all rows have been removed. Databases where
the table already exists are not seeded retroactively. PostgreSQL assigns the identifiers;
no title identifier is imposed.
The interface displays **Mr/Ms**, **Monsieur/Madame**, or **先生/女士** according to its locale.
Saving without changing the label preserves its key; renaming replaces it with literal text
displayed in every language. Translation belongs exclusively to the frontend; the backend
stores and exposes raw values.

## Journal, resumption, and branch changes

DbAdmin retains:

- a summary of each run in `dbadmin_runs`;
- up to one hundred bounded issues in `dbadmin_issues`;
- the latest state of each action in `dbadmin_actions`.

Action statuses are `running`, `deferred`, `failed`, `applied`, and `already_satisfied`.
Applicable actions are first journaled as `deferred` before Atlas, including actions
whose phase comes later. An interruption between committed expansion and the first
handler cannot lose the obligation when the initial delta disappears.
When an action is `running`, `deferred`, or `failed`:

- its code must remain registered;
- its checksum must not change;
- its postcondition must allow idempotent resumption.
- it remains applicable to subsequent synchronizations even when the initial schema delta has disappeared; the durable journal then carries the obligation until the postcondition is validated.

Removing or incompatibly changing an unfinished required action stops synchronization.
For an optional action, DbAdmin reports a non-blocking issue, preserves its old journal and
source data, and permits expansion without executing the incompatible handler. A successor
declares resumable old checksums in `compatible_checksums` and rechecks its postcondition.
`dbadmin_action_revisions` records the criticality of admitted behavior. For legacy journals,
the current declaration supplies criticality; a missing action of unknown criticality remains
blocking. Compatibility is an explicit guarantee about partially transformed data, never
permission to bypass destructive-transition checks. Completed actions may run again when
the current delta and postcondition require it, including after switching branches.

The PostgreSQL advisory lock prevents two concurrent DbAdmin synchronizations. Each action, dataset, and reconciler uses its own transaction; they do not form a global transaction with Atlas.

## Verdicts

| Verdict | Meaning |
|---|---|
| `converged` | no anomaly and no required column pending |
| `staged` | no anomaly, but a column remains nullable because backfill is incomplete |
| `degraded` | at least one non-fatal anomaly |
| `fatal` | at least one fatal anomaly; the command returns a nonzero code |

The verdict describes the final result of the run. A fatal verdict after expansion does not undo
successful intermediate changes; see the barriers and limits above.

Only `converged` returns zero. All other verdicts block Uvicorn and fail the update.
Atlas verifies expansion before subsequent actions, then compares the live schema with
the unfiltered canonical target after `AFTER_CONTRACT`. Any remaining delta blocks success.

Actions declare the tables and columns needed by both their handler and postcondition in
`requires_schema`, for example `frozenset({"documents.summary_generated"})`. DbAdmin verifies
their presence before invoking either callback. Historical archives must not depend on new
destination columns. Upgrade tests must seed data with the actual old binary; a reconstructed
schema retaining newer columns can hide incorrect action placement.

The current target describes SQLAlchemy tables, columns, constraints and indexes. User-defined
functions, triggers and other unrepresented SQL objects explicitly block synchronization;
they cannot silently pass complete-schema verification. Extension-owned objects are treated
separately. Declarative function and trigger management requires a separate tooling decision.

## Testing and validation

An evolution must test at minimum:

- the predicate on an applicable and non-applicable `SchemaTransitionSet`;
- handler idempotence;
- the postcondition before and after the transformation;
- rollback in the event of an exception;
- the actual PostgreSQL scenario for any sensitive expansion/contraction;
- data preservation during a relevant round trip between schema states.

Then run:

```bash
make tests ARGS='core/dbadmin/tests app/<module>/tests/test_dbadmin.py'
make typecheck
make architecture-check
git diff --check
```

Backend tests always go through `make tests` and its ephemeral PostgreSQL database. Never run `pytest` in the development container.

## Code references

- [public contracts](../../../back/core/dbadmin/contracts.py) ;
- [action and reconciler registry](../../../back/core/dbadmin/registry.py) ;
- [delta calculation](../../../back/core/dbadmin/snapshot.py) ;
- [orchestrator](../../../back/core/dbadmin/orchestrator.py) ;
- [action execution and tracking](../../../back/core/dbadmin/actions.py) ;
- [datasets](../../../back/core/dbadmin/dataset.py) ;
- [adapted SQLAlchemy target](../../../back/core/dbadmin/_internal/target.py) ;
- [PostgreSQL tests](../../../back/core/dbadmin/tests/test_postgresql_transitions.py).

## Observed definitions

`SchemaTransitionSet.definitions` records observed before/after changes to column types,
server defaults, indexes and foreign keys. These are informational: textual SQL differences may
be representational and do not prove SQL-expression equivalence. They grant no new
conversion or deletion authority; Atlas and preservation barriers still own application.
Multimedia JSON checkpoints separately use a versioned schema; an unsupported future version
fails its own run, not global application startup.

## DbAdmin Rust

The PostgreSQL driver lives in `back-rust/src/core/dbadmin/driver/postgresql/`.
It handles the SQLx connection, catalogue queries, row formatting, and SQL
quoting. The table, dataset, and DDL managers use this driver. PostgreSQL is
the sole driver shipped.

In an isolated instance with `BACK_MODE=rust`, `make sync-db` derives its target
from the active modules’ Rust models. The engine compares PostgreSQL catalogues and
preserves tables outside the model catalogue. Run the following commands in the Rust
container as `galaris-backend dbadmin COMMAND`.

With `BACK_MODE=rust`, `make update` runs the same native DbAdmin without Atlas
after stopping the old backend and its frontend. The new frontend and Rust
server start only after the candidate has converged. The health probe then
checks PostgreSQL connectivity. When the server is ready, the Rust CLI checks
the packaged guides against the prepared revision and refreshes the index.
A mismatch preserves the previous index and fails the update. Failed convergence
leaves both application services stopped and retains redacted diagnostics in
`artifacts/updates/`. Successful convergence alone does not qualify catalogue
or API parity.

Before an experimental cutover from Python, keep a verified backup, its matching
encryption settings, and the original file store. To roll back, restore that
backup and the matching file mount before restarting Python. Do not point the
earlier binary at the already migrated schema, especially after the Task-to-Work
rename. Exercise the update and recovery path with disposable
PostgreSQL using
`make tests-rust-deployment RUST_DBADMIN_LEGACY_IMAGE=<local-python-image> RUST_DEPLOYMENT_TEST_IMAGE=<local-rust-image>`.
This test uses two exact local images and a stand-in frontend. It does not qualify
the frontend proxy or stored files.

`synchronize --dry-run` calculates the plan from the catalogue projected by
modules. When upgrading from Python 0.3.1, it simulates the Services, connections,
calendar, and Work preparations in a rolled-back transaction. The `schema_projections`
field lists the preparations it simulated. Application checks, data merges, and
journal writes take place during the actual upgrade. Calendar data can therefore
block an upgrade after a successful structural preview. When the PostgreSQL role
can change `event_triggers`, DbAdmin disables event triggers for the simulation.
Otherwise, an enabled DDL event trigger blocks the preview.
PostgreSQL releases the locks acquired for the simulation when it rolls back.

The Work rename preserves the PostgreSQL identities of existing tables, renamed indexes,
and the state enum. Actual synchronization updates structured references and installed privileges.
If the destination name is already in use, DbAdmin stops the upgrade without merging the
tables. See the [Work decision](../../../project/decisions/0336-work-domain.md).

The registry in `back-rust/src/modules.rs` mirrors the modules declared in Python.
Each module owns any tables, ENUM types and privilege codes it declares. DbAdmin
registers these codes and grants them to the administrator role. Application and
bridge modules can prepare their storage ahead of the API and reference data ports.

Modules can also declare collations, sequences, domains, composite types,
views, materialized views, functions, procedures, and triggers in `Module.objects`.
PostgreSQL compiles collations before the types that use them, then sequences
and types before tables.
A materialized view declaration sets its population state. The `ddl models`
filters include each declared object's identity, including overloaded routine
signatures.

`Object::sequence` accepts the integer type, increment, bounds, start,
cache, and cycle. A column can reference the sequence in its default.
`owned_by` binds a sequence to a column in the model catalogue. Reconciliation
preserves the sequence identity and current counter when it changes compatible
options. A sequence already owned by a column outside the catalogue blocks
reconciliation.

`Object::collation` supports the PostgreSQL `builtin`, `libc`, and `icu`
providers. Domains, composite attributes, and columns can reference those
collations. DDL generated by `ddl models` sets
`preserve_unspecified_comments` to retain comments the models omit. JSON
files without the marker retain the historical comment replacement semantics.

`Object::trigger` declares a trigger's table and PostgreSQL firing mode.
The compiler creates it after the table and the called routine. For triggers
and policies, `ddl models` selects only the declared identities. It preserves
objects added directly to the same table, including when the declared trigger
list is empty.

Model compilation and JSON rename simulation use the same event trigger
protection. Actual DDL runs with the PostgreSQL session's trigger setting.

`repair-sequences` also handles unowned legacy sequences named `<table>_id_seq`
in the same schema as a table with an integer `id`. A default on another
column referencing that sequence prevents repair based on the name alone.

| Command | Effect |
| --- | --- |
| `ddl models` | Builds the reference JSON DDL from the active modules’ Rust models and includes the managed table scope. |
| `ddl filters FILE` | Derives an explicit filter for the objects in a JSON snapshot. |
| `ddl positions DDL` | Extracts column positions as schema → table → list of names. |
| `ddl reorder DDL POSITIONS` | Applies a column order to a JSON snapshot and writes the resulting DDL. |
| `ddl split FILE DIRECTORY [--update]` and `ddl assemble DIRECTORY` | Split the DDL into JSON fragments and reassemble the snapshot. On Linux, `--update` atomically refreshes a complete existing export. Unexpected files or missing fragments prevent the update. |
| `ddl export [SCHEMA...] [--filters FILE] [--column-positions FILE]` | Exports JSON DDL from one PostgreSQL catalogue snapshot, with optional filters and column positions. With no schema, exports accessible user schemas. |
| `ddl filter DDL FILTERS` | Filters a JSON DDL file or directory offline. The output fixes the retained identities within the source scope. Other objects remain outside the scope when replaying with `--prune`. |
| `ddl compare FILE [--prune] [--sql]` | Compares two snapshots offline. The file contains `source` and `target` keys. `--sql` writes a transactional PostgreSQL script for supported plans. |
| `ddl suggest-renames FILE` | Reads the same keys and suggests unambiguous renames of simple ordinary tables. The command runs offline and prints a JSON list for `renames`. Filtered snapshots and snapshots with unrecognized dependencies yield an empty list. |
| `ddl diff FILE` | Previews operations and blockers. Declared renames are simulated in a rolled-back transaction. Also accepts a DDL directory. |
| `ddl apply FILE` | Applies operations in a transaction and checks convergence. `--prune` authorizes declared removals and supported type changes. Also accepts a DDL directory. |
| `ddl clear SCHEMA... --filters FILE [--drop-schemas] [--apply]` | Rehearses a scoped removal in a transaction and rolls it back by default. `--apply` commits it. `--drop-schemas` also removes the selected empty namespaces, except `public`. |
| `dataset export SCHEMA TABLE KEY... [--options FILE]` | Exports JSON reference data. Options can omit columns and archived rows, filter rows and transform exported values. |
| `dataset diff FILE` and `dataset apply FILE` | Preview and perform a merge with filters, writable columns and history rules. |
| `dataset make MANIFEST [--output-dir DIRECTORY]` | Produces a JSON source for multiple tables from one PostgreSQL snapshot. |
| `table select SCHEMA TABLE [FILE] [FORMAT]` | Reads rows with optional typed filtering, sorting, limit, and offset. |
| `table load SCHEMA TABLE FILE` | Appends NDJSON rows to an existing table in one transaction. |
| `table copy-from SCHEMA TABLE [FILE]` and `table copy-to SCHEMA TABLE [FILE]` | Copy selected rows into an existing table between the current connection and `DBADMIN_PEER_DATABASE_URL`. |
| `table insert`, `table update`, and `table delete` | Accept `SCHEMA TABLE FILE` and return the inserted, modified, or deleted rows. |
| `table truncate SCHEMA TABLE [--restart-identity]` | Empties the table and can restart its sequences. PostgreSQL enforces foreign keys. |
| `migration inspect NAME DDL` and `migration rehearse NAME DDL` | Check whether a named migration applies. Rehearsal runs the DDL and that migration's hooks, then rolls back the transaction. |
| `migration test NAME PHASE DDL` | Tests `utile`, `before`, `after`, or `after-dataset` for a single migration against the current database. |
| `sequence next SCHEMA NAME` | Reserves the next sequence value and prints a signed 64-bit integer. PostgreSQL checks `USAGE` or `UPDATE` privileges. |
| `triggers enable\|disable SCHEMA... [--filters FILE] [--dry-run]` | Enables or disables the selected user triggers in a transaction. Foreign-key triggers remain active. |
| `repair-sequences SCHEMA... [--filters FILE]` | Advances column sequences when their next value could reuse an existing value. Filters can select tables or sequences. |
| `refresh-views SCHEMA... [--filters FILE]` | Refreshes the selected materialized views in dependency order. |
| `backup save SCHEMA... [--filters FILE]` and `backup restore FILE [--filters FILE]` | Save and restore DDL, rows and sequence state in JSON. Restore requires absent or empty schemas. |
| `backup copy-to SCHEMA... [--filters FILE]` and `backup copy-from SCHEMA... [--filters FILE]` | Copy schemas between the current connection and the database specified by `DBADMIN_PEER_DATABASE_URL`. The destination must be absent or empty. |
| `roles export ROLE...` | Exports named role attributes and direct memberships, including the grantor of each membership. |
| `roles diff FILE` and `roles apply FILE` | Preview and apply a role manifest for the PostgreSQL instance. |

Use `-` as the filename to read standard input. Dataset exports and backups can
contain sensitive values. The DDL and restore commands expect trusted documents
approved by the database administrator.

`ddl filter` first applies the scope already recorded in the DDL.
`ddl filters` then preserves the exact scope of the filtered snapshot.
Adding a filter requires a schema snapshot without actions such as
renames, migrations, or datasets.

Run the `ddl compare --sql` script against a database whose catalogue
matches the `source` snapshot.

```bash
galaris-backend dbadmin ddl compare comparison.json --sql > script.sql
psql -X -v ON_ERROR_STOP=1 -f script.sql
```

The script runs the steps in fixed order in a transaction that acquires the
DbAdmin lock. An unavailable dependency rolls back the transaction.
A recursive table change is refused if the table has descendants.
Renames, migrations, data merges, sequence repairs, and changes that need
native catalogue checks use `ddl apply`, which also retries dependencies.

`ddl clear` requires named schemas and a JSON filter with `explicit: true`.
To remove a table, also select its attached objects, for example with
`table_dependencies: true`. The rehearsal acquires the locks needed by the
removal, runs the operations with event triggers disabled, and rolls back.

The command covers ordinary tables, views, sequences,
functions, procedures, aggregates, ENUMs, domains, composites, shell types,
collations, conversions, indexes, constraints, triggers, rules, policies,
extended statistics, and text search objects. It protects extensions, base
and range types, operators, materialized views, and database-wide families. Foreign, typed,
inherited, and partitioned tables are outside this scope. A PostgreSQL
dependency, publication, or attached object outside the selection blocks
removal without cascading.

Both maintenance commands read the same JSON filters as `ddl export`.
An explicit filter such as `{"explicit":true,"materialized-view":"reporting.daily"}`
selects one materialized view. Dependencies outside the selection keep their
current contents. If a refresh fails, PostgreSQL rolls back the other refreshes
in the same command.

The `table` commands interpret JSON values according to each column's
PostgreSQL type. A `select` document may contain `where`, `order_by`,
`limit`, and `offset`. Each `order_by` entry supplies a `column`
and an optional `descending` flag. For `insert`, the document contains
the row values. Omitted columns use their PostgreSQL defaults. `update`
expects `values` and `where`, while `delete` expects `where`. An empty
`where` filter covers all rows in the table.
The `select`, `update`, and `delete` operations can combine `where`
with a typed `condition` using `compare`, `in`, `all`, `any`, or
`not`. To transform a `where` value, map its column to a scalar `SELECT`
in `filter_transformers`. For example,
`{"where":{"status_id":"active"},"filter_transformers":{"status_id":"SELECT id FROM statuses WHERE code = input.value"}}`
resolves a code before comparing the identifier. A SQL NULL result matches
zero rows. `select` also accepts a read-only `custom_select` that returns
each table column. The JSON from `query_parameters` is available in
`parameters.data`.
With `--ndjson`, the command emits one JSON line per row as it reads. The
JSON array remains the default format. An error during the read produces
a nonzero exit status even if some rows have already been emitted.
`--one` returns the first row after filtering, sorting, and offset, or
`null` for an empty selection. An explicit limit of zero is preserved.
`--key COLUMN...` returns a JSON object indexed by the specified columns.
Each member name is the JSON encoding of the value for a single column
or the array of values for multiple columns in the specified order. A
numeric identifier `42` gives the key `"42"`, and the pair `["A",2]` gives
the key `"[\"A\",2]"`. Duplicate keys cause the command to fail before
emitting the object. An empty selection gives `{}`.

`table load` uses PostgreSQL defaults for omitted fields and recomputes
generated columns on the destination table. A read or insert error rolls
back the load. To transfer a complete export, check that the export
succeeded before loading the file. A pipe closed after a producer error
can deliver a valid prefix to the loader.
For a direct transfer, `table copy-from` and `table copy-to` accept the
same JSON selection fields as `table select`. The source streams rows in a read-only
transaction. The destination commits its inserts after the complete
read succeeds. A source or destination error rolls back the inserts.
`table select --ndjson`, `table load`, `table copy-from`, and `table copy-to` accept
`--row-transform FILE`. The JSON document contains `row_transform`,
a scalar `SELECT` that receives each row in `input.row`. It returns
a JSON object to export or insert, or `NULL` to skip the row. Select and copy
evaluate the query against selected rows in the source database. Load uses a read-only
connection to the destination database. A transformation error rolls
back the operation's inserts.

`insert`, `update`, `table load`, `table copy-from`, and `table copy-to`
can read write metadata through `--metadata FILE`. During a load or copy,
DbAdmin applies metadata to each row in the destination transaction after
any `--row-transform`. Only one input can read from standard input, including
the selection, NDJSON stream, and option files.
The `audit` field sets the actor and history columns to populate, using
the legacy column names by default. Explicit values take precedence. The
`import` field assigns the source on insert when the row omits that value
or contains `null`.

In write metadata, `transformers` maps column names to scalar `SELECT`
queries. A query receives the bound value as text in `input.value`.
For example, `{"transformers":{"status_id":"SELECT id FROM statuses WHERE code = input.value"}}`
resolves a code before writing it to an integer column. A `null` input
is passed as SQL NULL. Omitted fields follow their usual behavior.
PostgreSQL casts the result to the column type and rolls back the write
if a query returns multiple rows or a constraint fails.

On a legacy table whose identifier has no PostgreSQL default,
`{"legacy_sequence":{}}` reserves an identifier on insert from the
dedicated `<table>_id_seq` sequence in the same schema. This applies when
the identifier is omitted or null, before its column transformer runs. The
`column` field selects a column other than `id`. Explicit values and
native PostgreSQL defaults keep their usual behavior.

In a dataset, `history.timestamp` sets the timestamp for inserts, updates,
and archival. DbAdmin defaults to the transaction start time. A new row
keeps supplied history values, including explicit nulls. For an existing
row, DbAdmin compares business fields and stamps updates and archival.
A source row with an archive timestamp remains archived on replay.
`history.restore: false` disables automatic restoration for the entire dataset.

The `dataset make` manifest has a `tables` list. Each entry supplies
`schema` and `table` and may include `key` and the same `options` as
`dataset export`. The table's primary key is the default. The JSON
output is keyed by schema and table and can feed a `file` or `inline`
source in the merge manifest. With `--output-dir`, the result is a
`directory` source holding `<schema>/<table>.json`. The destination
directory must be absent.
`options.row_transform` accepts a scalar `SELECT` that receives the row
in `input.row` after column transforms. It may return a JSON object or
`NULL` to omit the row. DbAdmin then validates key uniqueness and filter
scope.

Set `"bddadmin_projection": true` in the export options to reproduce
the BddAdmin dataset projection. When all six conventional `histo_*`
columns exist, DbAdmin omits them and exports only rows with a null
`histo_destruction`. An explicit `archived_at` takes precedence. Use
`archived_at` and `omit_columns` for alternative history conventions.
After the configured transforms, DbAdmin omits null fields and trims
native PostgreSQL text and character values. It retains key, identifier,
filter and comparison values verbatim so the result can be merged again.
Nested JSON, JSON string values, arrays and typed timestamps retain their
PostgreSQL representation. With the mode disabled, exports use their
usual projection.

In BddAdmin mode, column transformers skip empty source values. An empty
transformer result on a required column drops the row, including when a
PostgreSQL domain requires a value. The check precedes whitespace trimming
and `row_transform`. SQL null, false, the empty string and a scalar
represented by `0` count as empty. A nullable column may become empty.
Scalar transformers can change retained business fields and keep their
typed results. To keep the dataset mergeable, keys, identifiers, filters
and comparison columns cannot have scalar transformers in this mode.

A migration can declare temporary copies in `snapshots`. Each entry
specifies the `table` in the migration schema and the copy's `name`.
DbAdmin creates the copy before the `before` hook. Hooks access the copy
through `pg_temp.name`. The transaction drops the copies when it ends.
Rehearsal runs the named migration's hooks. Calls to external systems or
explicit sequence advances may survive rollback.
The `exists` condition checks for an object in the `before` catalogue or
the desired `after` state. `not` reverses a condition's result.

`migration test NAME PHASE DDL` selects an exact name or a unique
case-sensitive substring. `utile` evaluates `when` in a read-only
transaction. The other phases run the selected hooks once against the
current database even when `when` or `after_dataset_when` would skip them
during apply. For these phases, DbAdmin creates `snapshots` from the
current tables, honors migration listeners, and rolls back the transaction.
The report includes the phase, the number of statements run, and
`rolled_back`. The command skips other phases, the target DDL, and any
datasets. It disables PostgreSQL event triggers for the test or refuses to
run if an active trigger cannot be disabled. External or nontransactional
effects of the hook SQL may survive the test.

When a `before` hook applies, `ddl apply` reads the catalogue again after
the hook and recalculates the DDL inside the same transaction. `ddl diff`
and `migration inspect` leave the hooks unexecuted. The `provisional_schema`
field marks a structural plan built from the catalogue before the hook.
Changes that could be resolved by the hook appear in `provisional_blockers`.

A DDL document with `repair_sequences: true` advances the sequences linked
to selected local tables after the DDL and before datasets. Repair uses the
same transaction and respects the filters. An apply result lists sequences
that were advanced in `repaired_sequences`. A migration failure rolls back
the repair.
Listeners use the `sequence` type and the `alter` action. A `no-exec`
listener blocks the `RESTART` and rolls back the migration. Events matched
by `record` appear in `sequence_repair_events`.

The role manifest has a `roles` object keyed by name and an optional `memberships`
list. Each membership specifies `role`, `member`, `grantor`, and the boolean
`admin`, `inherit`, and `set` options. The member must appear in `roles`. Other
referenced roles may already exist on the destination. Omitted role attributes
use PostgreSQL creation defaults. The optional `settings` and
`database_settings` fields manage global role settings and settings for
each named database. An empty object resets the specified scope. Omitting
a database or either field preserves its settings. The manifest excludes
passwords. A new role with
`login` can receive its credentials through the instance’s provisioning process.
The optional `rename_roles` field maps each old name to its new name.
The new name must appear in `roles`. PostgreSQL retains the role identity
and memberships. DbAdmin rejects collisions and renames that would clear
an MD5 password.

With `--prune`, DbAdmin revokes omitted memberships for members listed in
`roles` and drops roles explicitly named in `remove_roles`. PostgreSQL rejects
removal of roles that still own objects and revocations that would cascade to
out-of-scope memberships. The entire manifest is applied in a transaction.
Every database in the PostgreSQL instance shares these roles and memberships.

A JSON DDL document has a `schemas` key. Each schema contains tables, columns
and other managed objects. Primary, unique, foreign-key, check and exclusion
constraints are represented separately from tables. Sequences, views, materialized
views, functions, procedures, indexes and triggers have their own object types.
Function signatures distinguish overloads. The catalogue also covers extensions,
ENUMs, domains, composite types, ranges and partition hierarchies. Changing the
parent or bounds of an existing partition requires an explicit migration.

An incomplete partitioned index is exported with its existing attachments.
Replay creates the indexed leaves and attaches them to their parent indexes.
Unindexed leaves keep their state and incomplete parents remain invalid.
Changing an existing index topology requires an explicit migration.
Restore rolls back a filtered selection if PostgreSQL would make a parent
index valid when the archive records it as invalid.

An ordinary trigger definition changes through `CREATE OR REPLACE TRIGGER`.
The trigger keeps its identity and comments. DbAdmin restores the requested
firing mode after replacement. A mode change on an existing trigger targets its
own relation and preserves each clone's mode. A trigger definition on a
partitioned table can change while retaining its firing level. For a row
trigger, the selection must cover every partition and clone. DbAdmin preserves
each clone's identity, firing mode and comment. Switching between row and
statement triggers requires an explicit migration.
[PostgreSQL 17 CREATE TRIGGER](https://www.postgresql.org/docs/17/sql-createtrigger.html)

DDL exports and schema backups record each clone's firing mode and comment in
`partition_trigger_clones`. The selection must include the root trigger and
the clone's physical table. DbAdmin verifies that the clone belongs to that
trigger before restoring its settings. Backup restore loads rows before
creating triggers, then restores the archived settings. Older backups remain
readable. Their new clones receive the settings produced when the root trigger
is created and its mode is applied.

A positions file puts named columns that exist on the table first. The remaining
columns keep their original order. Table creation follows the JSON order.
Applying the DDL to an existing table preserves physical positions and appends
new columns in the requested order. The `persistence` property switches an
ordinary table between `LOGGED` and `UNLOGGED`. PostgreSQL checks dependencies
and updates linked sequences. The `change-persistence` condition lets migrations
run before and after the change.
[PostgreSQL 17 ALTER TABLE](https://www.postgresql.org/docs/17/sql-altertable.html)

A stored generated column can change its expression. PostgreSQL recomputes
the rows and rebuilds affected indexes inside the transaction. Dropping the
expression keeps the stored values and allows an ordinary default. In a
partitioned or inherited tree, every affected descendant must be in scope and
declare the same removal. The parents of a shared inherited child must
also agree on the target state. Converting an ordinary column to a
generated column requires an explicit migration.

DDL records `builtin`, `libc`, and `icu` collations and extended statistics,
including expressions, targets, comments, and owners. A statistics object can
belong to a different schema than its table. PostgreSQL records the collation
version at the destination and builds statistical samples with `ANALYZE`.
Changing an existing collation definition requires an explicit migration of its
dependencies.
[PostgreSQL 17 collations](https://www.postgresql.org/docs/17/sql-createcollation.html)
[PostgreSQL 17 extended statistics](https://www.postgresql.org/docs/17/sql-createstatistics.html)

Custom aggregates are stored as `aggregate` objects. The catalogue records the
PostgreSQL signature, state and result functions, moving-window and parallel
settings, and ordered-set and hypothetical-set variants. It also handles
variadic and zero-argument aggregates. Changes supported by PostgreSQL preserve
the existing object through `CREATE OR REPLACE AGGREGATE`. Window functions
retain their `WINDOW` attribute in function definitions.

Backup records the owner, comment, and `EXECUTE` privileges, including delegated
grants. It restores schema privileges before delegated aggregate grants.
The roles named in the backup must exist at the destination, and the restore
role must be able to assume the granting roles.
[PostgreSQL 17 CREATE AGGREGATE](https://www.postgresql.org/docs/17/sql-createaggregate.html)

The optional `routine_access` field on a function, window function, or
procedure records its owner, comment, and `EXECUTE` grants to roles or
`PUBLIC`, including delegations. Filters select grants by overload signature.
A DDL document that omits this field preserves existing grants. The
`change-routine-access` migration condition accepts an object selector with
`identity_arguments`. Its `after` hook runs once the privileges are applied.
[PostgreSQL 17 GRANT](https://www.postgresql.org/docs/17/sql-grant.html)

For a domain, composite, or range, `type_access` preserves ownership,
comments, and delegated `USAGE` privileges. Generated arrays and multiranges
inherit the base type's privileges and keep their own comments. The
`change-type-access` condition runs its `after` hook once the privileges
are applied.

A DDL can change an existing domain’s default, `NOT NULL`, and named
`CHECK` constraints in place. The domain keeps its identity and the
columns that use it remain in place. DDL and backups preserve the
validation state of `CHECK NOT VALID` constraints. Changing the base
type or collation requires an explicit migration.

For a composite type, DbAdmin adds or drops attributes with `ALTER TYPE`,
preserving the type’s identity. Dropping an attribute requires `--prune`.
Declare a rename in `renames` with `kind: "composite-attribute"` and the
`schema`, `composite`, `from`, and `to` fields. The rename preserves the
attribute value. Reordering attributes or making a change incompatible
with dependents blocks convergence.

An incomplete type created with `CREATE TYPE name` appears as `shell-type`.
Export and restore preserve its owner and comment. A DDL that completes
the type retains its PostgreSQL identity and the routines that reference
it. Renaming its schema preserves that identity. PostgreSQL rejects
renaming an incomplete type directly.

A range may reference `CANONICAL` and `SUBTYPE_DIFF` functions in other
schemas. Backup selects the matching overloads with the range. Restore
prepares the shell type and the functions before defining the range.
PostgreSQL creates the range and multirange constructors. DbAdmin restores
their comments and privileges. Dropping an object with remaining dependencies
is blocked.

The DDL supports full-text search parsers, templates, dictionaries, and
configurations. Their filter types are `text-search-parser`,
`text-search-template`, `text-search-dictionary`, and
`text-search-configuration`. DbAdmin preserves the order in which PostgreSQL
consults dictionaries for each token type. It can change dictionary options
and configuration mappings in place. Dictionaries that use server-side
files need those same files at the destination.
[PostgreSQL 17 full-text search configuration](https://www.postgresql.org/docs/17/textsearch-configuration.html)

`casts` records explicit, assignment, or implicit conversions by source
and target type. The DDL preserves the PostgreSQL method (`function`,
`inout`, or `binary`) and comments. The `cast` filter selects conversions.
A schema backup keeps conversions whose dependencies fall within scope,
including any built-in PostgreSQL types they use.

`conversion` objects describe PostgreSQL encoding conversions. The `conversion`
filter selects these objects by name. The DDL preserves the source and target
encodings, function, `DEFAULT` flag, owner, and comment.

`event_triggers` covers database event triggers, including their functions,
tags, enabled modes, owners, and comments. The `event-trigger` filter
selects them in a database export. Schema backups leave those triggers
to the destination database. Explicit removal uses `remove_event_triggers`
with `--prune`. New triggers are enabled after the DDL has been replayed.

The `storage_options` field describes storage settings for a table, leaf
partition, or materialized view. It maps option names to strings, for example
`{"fillfactor":"75","toast.autovacuum_enabled":"off"}`. Omission preserves
the existing settings. An empty object resets them. Rust model synchronization
preserves storage options set by the administrator.

Ordinary views export `view_metadata` with `security_barrier`,
`security_invoker`, `check_option` (`local` or `cascaded`), `comment`, and
`column_comments` keyed by column name. Omitting a field preserves its value
when replaying the DDL or replacing the view query. Use `null` to reset an
option or remove a comment. The booleans `true` and `false` set explicit values.
[ALTER VIEW in PostgreSQL 17](https://www.postgresql.org/docs/17/sql-alterview.html)

Each column can define `options` with `storage`, `compression`,
`statistics_target`, and `planner_options`. Omitting a setting preserves
its existing value. Reset storage or compression with `"default"`,
the statistics target with `-1`, or a named planner option with `null`.
DbAdmin applies the settings to the named relation, including individual
leaf partitions. PostgreSQL does not support column compression on foreign tables.
Rust modules can declare these settings through the `storage`,
`compression`, `statistics_target`, and `planner_options` methods on
`model::Column`. Declared values appear in `ddl models`, including explicit resets.
When replacing an ENUM rewrites a column, DbAdmin restores its storage
and compression settings. When rebuilding a tree that uses that ENUM as
a partition key, DbAdmin keeps omitted table and column settings and
applies explicit settings for each relation.

A schema’s `access` field records its owner, comment, and PostgreSQL `USAGE`
and `CREATE` privileges, including each grantor and grant option. A schema’s
`default_privileges` field captures default grants for future objects created
in that schema. The same field at the DDL root captures database-wide rules.
These fields are optional. An empty list of rules restores the PostgreSQL
defaults for that scope. These rules apply to objects created after the
transaction commits.

A full export without filters includes database-wide default grants. A scoped
export or schema backup includes the selected schema’s privileges and rules.
A table-only filter leaves schema privileges and rules outside its scope.
Older DDL snapshots and backups that omit the fields preserve the destination’s
privileges and rules.
[PostgreSQL 17 default privileges](https://www.postgresql.org/docs/17/sql-alterdefaultprivileges.html)

For a table using `INHERITS`, the `inherits` field lists its direct parents in
PostgreSQL order. An inherited column records how many parents declare it and
whether it also has a local declaration. Backup reads only the rows stored in
each table. Restoring a child by itself requires parents outside the backup to
exist already. Recursive changes require affected descendants in scope, and
detaching a parent requires `--prune`.
A dataset covers the rows stored in the named table. When it targets a
partitioned table, it covers the rows in its partitions.
[PostgreSQL 17 inheritance](https://www.postgresql.org/docs/17/ddl-inherit.html)

DDL also covers rewrite rules, row-level policies and RLS settings. Backup fails
when the active role cannot read every protected row.

A module can declare a policy with `Object::policy` and set its table's
mode with `Module.row_security`. The available modes are `Disabled`,
`Enabled`, and `Forced`. When a module leaves the mode unspecified,
`ddl models` sets `row_security.preserve` so filtering and replay retain
the current settings. Historical snapshots retain their handling of omitted
values.
DbAdmin changes roles and `USING` or `WITH CHECK` expressions with
`ALTER POLICY`. The policy retains its identity and the table retains its
grants. A change to the command or permissiveness, or removal of an expression,
requires recreation in the same transaction. JSON DDL needs `--prune` to
authorize recreation. A module can recreate policies it declares. Exports
include policy comments. A DDL document that omits a comment preserves the
existing one.
[ALTER POLICY in PostgreSQL 17](https://www.postgresql.org/docs/17/sql-alterpolicy.html)

Each schema exports `relation_access` for ordinary, partitioned, and foreign
tables, views, materialized views, and sequences, including `SERIAL` and
`IDENTITY` sequences. Entries preserve owners and privileges. The `columns`
field holds column-level grants. Grants retain their grantor, grant option,
and any access granted to `PUBLIC`. Object filters also limit which access
entries are exported and changed. A DDL document can omit a relation's entry
to preserve its existing access.

The `change-relation-access` migration condition takes the relation's `name`
in its schema. It runs its `after` hook once ownership and privileges have
been applied. Backup restoration reapplies these settings after loading rows.

Restore refreshes previously populated materialized views after restoring
their owners and the privileges and row policies of their sources.
PostgreSQL runs each query with the view owner's privileges. Views archived
without data remain unpopulated. A refresh failure rolls back the entire
restore.

Foreign tables describe their server, wrapper and column options. A scoped export
includes the servers and user mappings used by the selected tables. An export
without schemas or filters also includes detached servers. The `foreign_data`
field declares these objects and their explicit removal with `--prune`.
PostgreSQL blocks removal of a server that still serves a foreign table.
[PostgreSQL 17 foreign data](https://www.postgresql.org/docs/17/ddl-foreign-data.html)

`foreign-data-wrapper`, `foreign-server`, and `user-mapping` independently
select SQL/MED objects for export and reconciliation. Server and wrapper
filters use PostgreSQL names. Mapping filters use identities such as
`FOR PUBLIC SERVER "directory"` or `FOR "reader" SERVER "directory"`. The
pattern `FOR % SERVER "directory"` selects that server's mappings. `ddl filters`
can also derive exact identities from a snapshot.

A targeted export includes dependencies of selected foreign tables by default.
When a family has its own filter, `table_dependencies: true` includes those
dependencies subject to exclusions. During apply, a table or mapping can
reference an existing server outside the change scope. PostgreSQL rejects
removal of a server that an out-of-scope mapping still uses.

Exports and backups include an `access` field for the wrappers and servers they
contain. It holds the owner, comment, and `USAGE` privileges, including grantors,
grant options, and any grants to `PUBLIC`. A declaration can omit `access` to
preserve the existing object's settings. Referenced roles must exist on the
destination database. Conditions `change-foreign-data-wrapper-access` and
`change-foreign-server-access` take the object's `name` and run their `after`
hooks once ownership and privileges have been applied. Failure in that phase
stops the migration before the `after` hooks run.

Protected option values appear as `null` in JSON. Applying the document to a
configured database preserves them. Provision them in PostgreSQL before restoring
to another database. Backup includes foreign-table definitions only and rejects
restoring populated materialized views whose catalog dependencies include remote data.

Logical replication publications appear in `publications`. JSON preserves
published tables and schemas, column lists, row filters, operations and the
partition root setting, along with ownership and comments. A table's
`replica_identity` accepts `"default"`, `"nothing"`, `"full"` or
`{"index":"index_name"}`. A declaration without `replica_identity` preserves
an existing table's setting. An export limited to schemas or tables includes
publications whose membership is fully in scope, including implicit partitions.
A database-wide export can include `FOR ALL TABLES` publications. The
`publication` filter selects them by name.

A schema backup restores its publications after loading data. It refuses to
change a same-name publication with memberships outside the backup.
`remove_publications` and changes to `FOR ALL TABLES` require `--prune`.
The `add-publication`, `change-publication`, and `remove-publication` migration
conditions can run statements before or after a publication changes.
[PostgreSQL 17 publications](https://www.postgresql.org/docs/17/sql-createpublication.html)

Database-wide exports include `subscriptions`. Use the `subscription` filter
to select them by name. Schema backups leave them in the database. The
`service` field names a libpq service configured on the subscriber.
DbAdmin exports only that alias when it can read it. Existing connections
expressed in another form or hidden by PostgreSQL appear with a `null` service.

Setup spans both databases.

1. On the publisher, create the logical slot with `dbadmin replication create-slot NAME`.
   The `--two-phase` and `--failover` options configure the slot at creation.
2. On the subscriber, apply the DDL with `enabled: false`, the service, slot,
   and publications. This step runs without connecting to the publisher.
3. Apply the DDL with `enabled: true`, then run `dbadmin replication refresh NAME`.
   Add `--copy-data` to request the initial copy for newly subscribed tables.

Change failover with `dbadmin replication failover NAME on` or `off`.
Changing `two_phase` on an existing subscription requires recreating it under
PostgreSQL 17. `dbadmin replication slots` lists logical slots in the current
database. `remove_subscriptions` with `--prune` removes a subscription once its
initial synchronization has finished and leaves its publisher slot in place.
Run `dbadmin replication drop-slot NAME` on the publisher to remove it explicitly.
[PostgreSQL 17 CREATE SUBSCRIPTION](https://www.postgresql.org/docs/17/sql-createsubscription.html)
[PostgreSQL 17 ALTER SUBSCRIPTION](https://www.postgresql.org/docs/17/sql-altersubscription.html)

`ddl models` uses the same target generator as `make sync-db`. PostgreSQL
normalizes definitions in a comparison schema created in a transaction that rolls
back. The export is independent of the installed tables’ contents. Applying this
JSON synchronizes the schema and installs the `vector` and `pg_trgm` extensions in
`public` as needed. `make sync-db` also runs the modules’ declared data contributions.

Replacing an existing `CHECK` validates the new rule against all rows before
removing the old rule. If a row violates the new rule, the transaction preserves
the previous constraint and data.

Optional fields describe how to apply a schema change.

- `filters` selects schemas, tables, ENUMs and other objects using `includes`
  and `excludes`. `%` matches any number of characters, `_` matches one, and a
  backslash escapes those characters. With `explicit: true`, the
  filter selects only types with matching objects. Each type filter accepts a
  string, a list, an object, or `null` for an empty filter. Set `table_dependencies: true` to
  include objects attached to selected tables, such as their indexes, constraints,
  triggers and owned sequences. Explicit exclusions take precedence.
- Backup, copy, and restore accept the same filter file as DDL export.
  The operation omits objects attached to tables excluded within the
  selected schemas. Filters also apply to rows local to each table or
  partition and to sequence state. Excluded dependencies, such as argument
  types or referenced tables, must exist at the destination.
- `backup save --large-objects` saves PostgreSQL large objects on their own.
  Pass the same option with schemas or a copy command to include them in the
  transfer. An unfiltered restore replays large objects present in the archive.
  With `--filters`, add `--large-objects` to include them. The archive preserves
  OIDs, binary contents, sparse regions, ownership, comments, and privileges.
  An OID with different contents or privileges aborts the restore. The export
  role needs access to `pg_catalog.pg_largeobject`.
  [PostgreSQL 17 large object storage](https://www.postgresql.org/docs/17/catalog-pg-largeobject.html)
- The `--transforms FILE` option works on backup, copy, and restore. The JSON
  maps a scalar `SELECT` to each table within its schema. The `SELECT` gets
  the JSON row in `input.row` and returns a JSON object to load or `NULL` to
  omit the row. PostgreSQL uses defaults for omitted fields. DbAdmin adjusts
  owned sequences when transformed identifiers require it. Backup and copy
  run transforms in a read-only transaction on the source. Restore runs
  transforms in the transaction that loads the rows. One of the archive,
  filters, and transforms may use `-` to read from standard input.
- `database_filters` adds include and exclude rules to the common scope for
  `ddl compare`, `ddl diff` and `ddl apply`. Export uses the rules passed with
  `--filters`. Filters generated by `ddl filters` store exact identities,
  including routine signatures and names containing a dot.
- `scope_from_target: true` scopes reconciliation to the objects in the target
  and objects attached to its tables. Filters can extend this scope or exclude
  objects from it. Within this scope, `--prune` authorizes removing live objects
  that are absent from the target.
- `renames` describes schema, table, column or object renames.
- `remove_schemas` lists schemas to remove. It requires `--prune` and protects
  the `public` schema.
- `migrations` runs SQL statements before or after a table, column, ENUM or other
  object change. Conditions can be combined. Before hooks see the old names.
  For an added required column, the engine creates it as nullable, runs the backfill
  and then sets `NOT NULL`. Access change conditions such as
  `change-schema-access` and `change-routine-access` run the `after` hook once
  privileges and owners have been applied.
  An error rolls back the transaction.
- `datasets` applies reference datasets in their declared order and in the same
  transaction as the DDL. Preview lists the affected tables. An `after_dataset`
  migration hook sees the loaded data and the final schema. It can still read
  copies declared in `snapshots`. A failure rolls back the DDL and the writes.
- `after_dataset_when` adds a condition to a migration's `after_dataset`
  phase. DbAdmin still evaluates `when` against the initial and target schemas.
  After merging the data, it evaluates `after_dataset_when` in the migration's
  schema just before its first `after_dataset` hook. The condition is a scalar
  `SELECT` without a trailing semicolon that returns one non-null Boolean.
  `true` runs every hook in the phase. `false` skips those hooks and their events.
  Preview shows the query. Apply and rehearsal report the decision in
  `after_dataset_decisions.<name>.applied` and include an `event` if a `record`
  listener matched. A `no-exec` veto in this phase applies when the condition
  is true and rolls back the transaction. A query failure also rolls back the
  transaction.
- `ddl diff`, `ddl apply`, `migration inspect`, and `migration rehearse` accept
  `--datasets ACTION MANIFEST`. The `dataset run` manifest selects installation
  or update data. Relative file and directory paths resolve from the manifest.
  Preview lists tables without loading sources. Apply merges rows before
  `after_dataset` and reports the selected source and merge counts for each
  table. Manifest tables must be local and within the DDL scope. A table cannot
  appear in both the manifest and the inline DDL datasets.
- `listeners` observes DDL operations by sender, action, schema, object or parent
  table. The `record` effect associates the listener name with the operation in
  the plan. The `no-exec` effect blocks the transaction.

Datasets can declare `transformers` for individual columns. Each transformer is
an administrator-approved scalar `SELECT` that receives the original value as text
in `$1`. Import converts the result to the PostgreSQL column type before comparing
keys and values. Export writes the result in JSON. A query returning more than one
row raises an error. Export and merge preview run in read-only transactions.

The `custom_select` option takes an administrator-approved PostgreSQL `SELECT`
with a named column for each component of the natural key. It selects existing
rows in scope, together with `filter`. The diff reads stored values by default.
With `compare_columns`, values computed by `custom_select` for those columns
are cast to their PostgreSQL types and used for comparison and export. Conflicting
projections for the same key stop the operation. Keys, filters, history, and
`update_only_null` use stored values.
If a dataset row matches an existing key excluded by the selection,
DbAdmin stops the merge. New rows must satisfy `filter`. Export can use the same
`custom_select` and includes it with `compare_columns` in the resulting JSON.

A dataset can set `"bddadmin_float_tolerance": true` to suppress updates
when two finite values differ by at most `1e-10` in absolute terms. This
applies to the PostgreSQL types `real`, `double precision` and domains
over them, which PDO PostgreSQL exposes as floats in PHP 8.4. DbAdmin
compares after casting source and projected values to the column type.
This option leaves keys, filters, exact `numeric` decimals, integers,
arrays and JSON under their usual comparison rules. Nulls, infinities,
and `NaN` also use the usual comparison. A suppressed change leaves
the stored value intact. The update timestamp stays the same when
the row has no other changes. By default DbAdmin uses its exact
comparison for all types.

When a row matches an existing business key, the merge keeps the existing
row identifier even if the source specifies one. The protected column is
`id` by default. Set `id_column` to select another column. An inserted row
can supply its identifier or use the PostgreSQL default.

The `import` option, for example `{"id":42}`, attributes inserted rows with
an omitted or null `source_id` if the table has both `source_id` and
`source_code`. It keeps explicit sources and leaves the code untouched.
Set `column` and `code_column` in `import` to use other names.

With `return_insert_data: true`, `dataset apply` returns `insert_data`, a list
of natural and primary keys for the rows actually inserted, including IDs
generated by PostgreSQL. `dataset diff` returns the planned counts.

The `events` option observes an applied merge. With `report: true`,
`dataset apply` and `dataset run` include events in their responses.
`channel` publishes the same events to PostgreSQL sessions listening at
commit, including for a dataset executed by `ddl apply`. Each event
includes the schema, table, natural key, merge ID, and position. Its
`actions` distinguish `insert`, `update`, `delete`, `archive`, and `restore`.
A write that updates and restores a row emits one event with both actions.

`include_unchanged: true` adds `same` events. `include_data: true` includes
the row returned by PostgreSQL, including values computed by triggers.
For a deletion this is the deleted row. Enable channel data only for
content that database sessions may read. PostgreSQL enforces its
notification payload limit. A publication error rolls back the merge.

`dbadmin dataset plan ACTION MANIFEST` previews a batch.
`dbadmin dataset run ACTION MANIFEST` applies it in one transaction. Append
`SCHEMA TABLE` to target a single table. The manifest lists its `tables` in
execution order, each with its `actions` and a `dataset` without `rows`.
The primary key supplies the key when the dataset omits `key`. The default
actions are `install` and `update`.

Each table takes its rows from the first applicable entry in `sources`.
An empty array is a complete source. A JSON `null` or an absent table falls
through to the next source. The report includes the position of
the selected source, starting at 1. Relative paths resolve from the
manifest directory, or from the current directory when reading it from
standard input.

| `kind` | Content |
| --- | --- |
| `inline` | `tables` is an object keyed by schema and table, with a row array for each table. |
| `file` | `path` points to a JSON file with the same format as `tables`. |
| `directory` | `path` contains `SCHEMA/TABLE.json` files, each holding a row array. |
| `query` | `tables` maps each table to a `SELECT` returning a JSON array. The optional `$1::text` parameter receives the action name. A `NULL` result falls through to the next source. |

An invalid source or a table with no source rolls back the batch. During
`run`, queries can read writes from earlier tables. `plan` reads the
stored state in a read-only snapshot.

PostgreSQL arrays with a lower bound other than 1 are exported as strings,
for example `"[0:1]={ready,closed}"`. Arrays with default bounds use JSON
arrays. Import preserves the bounds of keys, filters, and values produced by
transformers. Arrays with the same elements and different bounds are distinct.
DDL and data replay interpret `NULL` elements using standard PostgreSQL array
syntax.

Adding a label to an existing ENUM preserves its type and dependencies. To rename
a label, provide `enum_mappings` as schema → type → old label → new label. Removing
or reordering labels replaces the type transactionally and requires an explicit
mapping, which can be empty if all labels remain valid. Replacement covers scalar
and array columns of ordinary and partitioned tables that use the type, including
tables in other schemas. It locks the tables during conversion and preserves
local defaults at each partition level and simple indexes. PostgreSQL reparses
computed defaults against the new ENUM and evaluates them on subsequent writes.
If an expression uses a removed label, the same DDL can change the column's
`default` field within the managed scope. Comparison uses the SQL form exported
by PostgreSQL. JSON `null` removes the default. Array mappings preserve
dimensions, bounds, `NULL` values, and empty arrays. A native label rename
keeps the existing type and updates the existing bounds. To replace an ENUM
used in a direct `LIST`, `RANGE`, or `HASH` key, declare the entire tree and its target
bounds in the DDL. DbAdmin rebuilds the tree within the transaction and inserts
the rows through its root for PostgreSQL to route. Each leaf recomputes generated
columns with its own expressions, including when a row moves to another partition.
Replay restores supported
indexes, identity values, grants, policies, and triggers. Dependencies such
as views or publication membership block the rebuild when they use the tree.
DbAdmin reattaches supported foreign keys, including `NOT VALID` references to
the root. Multiple foreign keys between the same tables retain their actions
and comments. Replay restores custom partition constraint names, including
swapped names. A `NOT VALID` reference to a branch that could lose rows blocks the
rebuild.
For an ordinary view whose output columns keep their types, DbAdmin temporarily
replaces its query within the transaction, then restores its definition and
options. This preserves the view's identity, owner, and grants. A view whose
output exposes the ENUM, its array, or the row type of a rebuilt view receives
a new PostgreSQL identity. DbAdmin rebuilds these views in dependency order
and replays options, column defaults, comments, ownership, grants, rules, and
triggers. Literal defaults of the ENUM type follow the mapping. DbAdmin also
rebuilds materialized views and their indexes. It refreshes populated views
as their original owners and leaves unpopulated views in that state. A refresh
that reads a foreign table or an incompatible dependency, such as a function
taking the row type of a rebuilt view, blocks replacement. A failure rolls
back the transaction.
[PostgreSQL 17 CREATE VIEW](https://www.postgresql.org/docs/17/sql-createview.html)
The optional `access` field captures the owner, direct privileges, delegated
`USAGE` grants, and any revocation from `PUBLIC`. Applying DDL or restoring a
backup replays this field. DDL that omits it preserves the live ENUM’s
privileges. The role applying the DDL must be able to assume the granting roles.
PostgreSQL makes a label added to an existing ENUM
available after commit. An empty mapping requests replacement when the same transaction needs
to use an added label.

Backup uses PostgreSQL array syntax for columns with a lower bound other than 1,
for example `[0:1]={ready,closed}`. Restore preserves those bounds, including
for a domain over an array. It also accepts JSON arrays from older backups.

JSON backups include rows and sequence state that a PostgreSQL extension
registers as configuration. Filters follow the physical schema of each table
and sequence. Restore checks the version and condition in the target catalogue,
loads tables in foreign-key order, and preserves extension-provided rows outside
the condition. Tables in a cycle load in a single statement so PostgreSQL can
still check immediate foreign keys. DbAdmin verifies that existing rows are
preserved and that the final filter includes every imported row, even when
selection depends on another table. A configuration-only archive requires the
matching extension and dependent relations on the target. Catalogue mismatches
and missing references roll back the restore.

JSON backups hold data in memory. Objects outside the catalogue require the
existing PostgreSQL backup path. Qualification of Galaris’s existing upgrade
actions and the Rust APIs follows the
[progressive migration plan](../../../project/plans/migration-progressive-rust.md).

`make tests-rust-dbadmin` runs DbAdmin unit and integration tests against the
Rust backend and disposable PostgreSQL, without a frontend. Set
`RUST_DBADMIN_LEGACY_IMAGE` to a local Python image to
also initialize a database using that image, preview the upgrade when the
historical Services catalogue is present, and synchronize twice with Rust.
The test checks catalogue preservation after preview and replay, contention on
the lock shared with Python, settings, the signing key, and a Work item with its
attempt and lease.
For just this upgrade scenario, run
`make tests-rust-upgrade RUST_DBADMIN_LEGACY_IMAGE=<local-python-image>`.
This target requires an existing Python image, pins its immutable identity and
runs both binaries on an internal Docker network. It qualifies DbAdmin
convergence and does not replace the `make update` journey.
