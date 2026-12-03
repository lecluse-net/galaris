<p align="right"><a href="../../fr/dev/dbadmin.md">Français</a> · <strong>English</strong></p>

# `core.dbadmin` — database evolution

This document describes the developer contract for `core.dbadmin`, Galaris's sole path for evolving the PostgreSQL `public` schema and permanent data. The
[contracts and tests](../../../back/core/dbadmin/) remain authoritative if this document diverges from the code.

## Principles

- The declarative SQL in `back/core/dbadmin/schema/` is the sole target for `public`.
  It is embedded in `galaris-runtime`. SQLAlchemy mappings consume the schema and do not supply DDL.
- DbAdmin uses Atlas as a private implementation detail to converge the database toward that target.
- Rust creates the comparison schema and loads the declared DDL in a SQLx
  transaction. Atlas starts after the commit is acknowledged. A DDL error
  rolls back creation of the comparison schema.
- The Rust driver directly owns materialization, the Atlas plan, scope validation,
  application and cleanup of the comparison schema. It retains the exit status and
  terminates Atlas on timeout or cancellation.
- DbAdmin prepares `vector` and `pg_trgm` before declared indexes: trigrams accelerate
  literal Memory searches without changing permissions or results.
- Galaris uses neither Alembic, numbered migrations, nor a linear version history.
- Each synchronization compares the current database with the target of the current branch.
- Special transformations are idempotent actions triggered by the current delta, not by an already-applied revision number.
- Rust waits for PostgreSQL, inspects the schema, checks and applies ENUM conversions,
  and verifies required columns. It also owns phase order, contraction authorization,
  and the verdict. The same driver runs migration actions, permanent datasets, and
  reconcilers. The synchronization entry point does not start Python. The historical
  driver remains available for compatibility tests. Convergence is not duplicated in
  the FastAPI lifespan.

This architecture is intentionally **versionless**. Switching from one branch to another produces a new delta between the local database and the catalog shipped by that branch, without imposing a global `v1 → v2 → v3` chain.

## Commands and environments

A change to the SQL target requires rebuilding the image, for example with `APP_ENV=dev make update`.
Python hot reload does not change the embedded Rust catalog. For permanent data changes that do
not alter the catalog in development:

```bash
make sync-db
```

This target is reserved for `APP_ENV=dev` and calls `galaris-runtime dbadmin-synchronize` in the backend container.
In production, `make update` restarts the backend and `galaris-runtime serve` runs DbAdmin before Uvicorn.

Run `galaris-runtime dbadmin-release-obligations` in the container to inspect
the release catalogue without connecting to PostgreSQL. To inspect a database,
`dbadmin-upgrade-preflight` takes connection settings on standard input and
commits no DDL, journal changes, or data contributions. `dbadmin-latest-summary`
reads the most recent journal summary without updating it.

## What DbAdmin compares

Rust inspects `public` and materializes the embedded catalog in a comparison schema. Both sides
use the same PostgreSQL catalog query. The inspection transaction is then rolled back. The
resulting `SchemaTransitionSet` exposes:

| Signal | Content |
|---|---|
| `added_tables` | tables present in the target but absent from the database |
| `removed_tables` | tables present in the database but absent from the target |
| `added_columns` | `table.column` keys added to an existing table |
| `removed_columns` | `table.column` keys removed from an existing table |
| `required_columns` | new or existing columns that must become `NOT NULL` |
| `enums` | ENUMs whose values or order differ |
| `definitions` | before/after definitions for types, defaults, generated columns, indexes, foreign keys, and CHECK/exclusion constraints |

The `table_added()` and `column_added()` helpers cover the two most common cases. The other sets can be queried directly by an action predicate.

Index definitions also carry access method, expressions, observed ordering, included columns,
operator classes, storage options and `NULLS NOT DISTINCT`. Differences are observations,
not proof of a lossless conversion. Atlas remains responsible for applying and verifying changes.
The inspection does not authorize destructive changes by itself.

Rust and SQLx read visible columns, their types, nullability and defaults, ordered enum
values, and constraints in the selected schema from one PostgreSQL snapshot under the
DbAdmin role. Foreign-key evidence retains column
order and constraint options. Index evidence comes from the same snapshot and
excludes indexes that PostgreSQL uses to implement a constraint.

DbAdmin also checks the catalog through Rust before DDL and after final verification.
A routine, user trigger, relation or policy outside the target
in `public` prevents a `converged` verdict. Extension members and internal constraint
triggers are handled by their owners.

## Synchronization lifecycle

A non-dry synchronization follows this order:

1. build the compiled catalogues and verify the release owners;
2. wait for PostgreSQL and let the Rust process acquire the global advisory lock;
3. inspect `public`, calculate the delta toward the canonical target, and preflight ENUM changes;
4. create missing DbAdmin journal tables in a Rust-owned PostgreSQL transaction,
   using the journal definitions embedded in the canonical catalog;
5. check unfinished actions and explicitly compatible successors, then journal every
   obligation from the delta before any DDL;
6. execute `BEFORE_EXPAND` actions;
7. prepare ENUM changes;
8. apply with Atlas a target in which new required columns are temporarily nullable, then
   verify that expansion converged;
9. execute `AFTER_EXPAND` actions;
10. converge the datasets, then the reconcilers;
11. execute `AFTER_DATASET` actions;
12. make the columns whose backfill is complete `NOT NULL` and reapply the Atlas target;
13. execute `AFTER_CONTRACT` actions, then verify the canonical target and public scope;
14. calculate the verdict in Rust, release the lock, and persist a bounded summary.

The Rust driver executes PostgreSQL and Atlas schema operations itself. It stages durable
obligations before expansion and runs compiled actions in phase and key order. It validates
the data graph before expansion and runs compiled datasets and reconcilers in the same process,
without starting a worker for each contribution. Deployment settings remain in the
driver's environment and are not passed to Atlas.
Losing the driver or the lock
cancels the active step, blocks startup, and leaves committed operations resumable. A missing
or invalid protocol receipt never authorizes another step.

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

1. modify the SQL definition in `back/core/dbadmin/schema/` without qualifying tables with `public`;
2. keep SQLAlchemy mappings compatible if the domain still consumes the schema from Python;
3. add an action only if existing data requires a special transformation;
4. rebuild the backend image and exercise convergence, for example with `APP_ENV=dev make update`;
5. inspect the result and test the modified contract.

Never:

- run Atlas directly;
- create an Alembic migration;
- execute `public` DDL during FastAPI startup;
- define an application table outside `public` in the `Base` metadata;
- keep a technical table in `public` that is absent from the declared SQL catalog.

### New required column

An incomplete backfill preserves the nullable column for recovery, but `STAGED` returns a
nonzero exit code and blocks startup. Its DbAdmin action must finish before serving traffic.
A failed contraction is fatal. An incomplete schema is never a successful update.

Before restoring `NOT NULL` constraints, DbAdmin checks remaining nulls with the read-only
Rust PostgreSQL client while it holds the synchronization advisory lock. An incomplete
check blocks contraction.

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

Adding an ENUM value is automatic. When removing, renaming, or reordering values, declare a
destination for every old value that does not remain valid in `back/core/dbadmin/schema/enum_mappings.json`.
DbAdmin embeds that mapping in Rust, prepares the conversion before Atlas, and rejects an incomplete
destructive transformation.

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
map to the same label. Enums used only inside arrays are also discovered in PostgreSQL; adding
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

Rust owns the PostgreSQL transaction for the enum batch. An error or interruption before commit
also rolls back enums already converted in that batch. Tables are locked in a stable order and
checks run again after acquisition;
existing `DB_LOCK_TIMEOUT_MS` and `DB_STATEMENT_TIMEOUT_MS` limits apply. State that differs from the
inspected snapshot is rejected; state already matching the target is skipped on replay. Unexpected
labels are never implicitly replaced with `NULL`. Failed conversion commits no temporary types.

This guarantee covers the enum batch, not the entire upgrade: previously committed actions and
Atlas phases have separate transactions. Concurrent administrator changes, locks acquired after
preflight, or a later Atlas failure remain possible. Destructive transitions still need the
preparation and recovery strategy below. Complete removal of a type absent from the catalog remains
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

Rust manages the action journal with SQLx. Triggered obligations are staged in one
transaction before application DDL. An open obligation remains eligible even when its
original delta is gone. Rust checks checksum compatibility against the journal and
verifies schema prerequisites before calling the Python contribution. A new declaration
does not change the recorded criticality of an existing revision.

Before the handler, DbAdmin evaluates the postcondition. If it is already true, the action becomes `already_satisfied`. Otherwise, the handler and the second postcondition check run in the same transaction: success is validated by commit, and an exception is canceled by rollback. For Python actions, a crash after the commit but before the status is written is recovered through the postcondition on the next run.

A native action's Rust module registers its key, phase, checksum, prerequisites,
triggers, effect and postcondition. Rust evaluates the delta and the journal before
staging or resuming the action. During the transition, the Python bridge activates
compiled module groups but does not dispatch their actions. SQLx commits
business changes and the journal receipt together. A failed effect is rolled back
and can leave a failed receipt. If writing the receipt fails, the effects roll back
as well. An unmet postcondition leaves a deferred obligation with the progress made.
Published revisions remain recognized during the transition.

Agent title seeding, team memberships, assistant identity and human-manager backfill
all use this path. Documents also uses it for the old format transfer and role
capabilities, retaining the archive between phases. Authorize uses it for both
historical privilege splits. A direct upgrade can apply both projections in one
transaction without reinstating grants revoked after a completed transfer.

Connection runs the former Boolean function-policy migration and the Mail approval
setting retirement as Rust actions. The transfer preserves denials and archives
the original values. If the conversion committed before Mail retirement was
interrupted, retrying retirement preserves any later choices.

The Mail bridge restores the agent snapshot and authorization link for historical
deliveries through two Rust actions. Services decrypts receipts page by page and
returns only the identifiers the bridge needs. Linking requires the same agent
and connection, preserves newer decisions, and never reopens a completed delivery.

Documents runs sharing inheritance and then effective access in Rust. A separate
Rust action retires automatic Goal filing without touching personal folders or their
assignments. Process restores missing participants from the graph frozen at launch,
without consulting the current definition. An invalid page rolls back the entire
reconciliation, including earlier pages.

Rust retires the obsolete avatar and catalogue-refresh workflows. Authorization
settlement, resolution of waiting tasks, and deletion of legacy runs share
one transaction. On its next scan, the scheduler finds the committed
continuations. Existing receipts are preserved, and uncertain outcomes stay
uncertain without new evidence.

Rust also moves legacy document analyses from Process to their LLM-owned
storage, preserving identifiers, paid receipts and results. To resume work,
it uses the authority of the inference pinned by the checkpoint if it belongs
to the same Process run. Otherwise it uses the earliest persisted inference
in creation order. It never merges authority across inferences. A checkpoint
bound to a different Process run stops the transfer without writes. The
transfer and resolution of the waiting Task commit together.

Compiled actions convert historical Task objectives and Agent profiles,
including archived rows. Converted Tasks keep their exact sources. Invalid
sources stay intact and leave the action open while valid objectives in the
batch can advance. For Agents, an unconvertible profile rolls back the entire
batch and stops Atlas from removing the legacy fields. Rendering preserves
recognized historical links, tab indentation and the table padding limit
without changing the policy for editing current HTML.

Calendar initializes its four tool policies in Rust after creating the built-in
Service. This contribution adds missing entries without rewriting existing
choices, including disabled and approval-required settings.

The current registry no longer loads permanent Python datasets. Rust fills
empty bridge Service descriptions and upgrades former built-in short defaults
from the same catalogue used by the API. DbAdmin preserves customized text.

Rust transfers the legacy LLM cost register into physical calls before Atlas
drops it. A contradictory reference blocks transfer and keeps attribution
pending. After correction, the same pass preserves existing traces, restores
orphaned costs and assigns calls from their provenance without overwriting
existing attribution.

Rust also initializes the LLM catalogue before permanent datasets when all
three LLM tables are added together. The bundled catalogue carries nine
reference models without credentials or prices. A retry fills the empty
initial profile without replacing a customized one. On older databases, only
missing profile codes are generated before Atlas makes the column mandatory.

Rust restores OAuth mode for a remote MCP Service when an MCP grant exists
and no explicit mode overrides it. The action does not read grant contents,
contact a server, or treat calendar grants as evidence. The capability backfill
preserves configuration, existing protocol selections and extension identifiers.
Unreadable historical settings stop the backfill until corrected.

Rust also adopts the legacy Mail and Calendar Services when the protocol
columns are added. Connections, encrypted parameters, function policies and
historical records keep their identifiers. The API and DbAdmin share the
parameter catalogue. A retry preserves an already configured protocol.

Rust then reconciles connection definitions and fills only missing global
settings. Forced values, referenced encrypted parameters and legacy indexing
preferences are preserved. Built-in bridge indexing limits share a catalogue
with the API. A concurrent edit of the same Service aborts reconciliation
without overwriting the edit. Already converged rows are not rewritten.

Rust moves historical Galaris and Conversation tool policies to their destination
Services. Denials and approval requirements remain in place. Conflicting
policies or an authorization still in progress roll back the transfer.
Terminal authorizations retain their decision and receipt. A connection created
for an archived agent remains inactive.

Rust retires the old Audio, Image and Search Services without opening access
to other Multimedia or Browser tools. Unmapped settings, open authorizations
and live foreign-key references block retirement, even when PostgreSQL would
allow a cascading delete. Transferred authorizations keep their decisions
and receipts. Archived agents remain inactive.

Rust also retires the old Administration and Voice Services. Management
delegations move to Services without replacing a different delegation or
activating it accidentally. Auto-answer settings and historical decisions
follow their destination account. A conflict or open authorization rolls
back the batch. Standalone Rust startup can follow the full Service merge
and rename chain in dependency order.

Before Atlas drops the old Memory type, a Rust action removes only the
obsolete machine fields in affected snapshots. Authored content, schema
examples, exact JSON numbers and Lab experiments for other mechanisms remain
intact. A failure rolls back normalization and leaves the source available
for retry.

When Atlas installs or changes a Memory URL or Task reference constraint,
Rust rebinds file observations to the canonical URL and archives references
to missing Tasks. Conflicting audit identities stop the upgrade. After the
file columns have been added, Rust fills in missing file metadata without
replacing existing values or changing the authored content.

The transfer of legacy text into its owning PostgreSQL rows is compiled as
well. DbAdmin verifies SHA-256, UTF-8 and the absence of NUL bytes before
publishing the text and its audit copy in one transaction. The action never
removes the source files. If Atlas expansion already installed the columns,
the journaled action can resume on that schema.

Rust creates the historical Memory-to-Documents archive before Atlas
expansion. It retains original rows, revisions and grants, plus pointers to
current and retained attachments. Subsequent runs verify digests and the
manifest without rewriting the archive. If a previously verified archive is
missing or damaged, DbAdmin refuses to reconstruct it from current data.
After expansion, Rust transfers documents, summaries, revisions, URLs and
grants under their original identities. A source change after preservation
aborts the transfer. Once the transfer is verified, replay neither restores
revoked permissions nor replaces later document edits.
After contraction, Rust retires original rows only after verifying the
transfer. An unarchived automation job or a transferred job whose content
differs from the original blocks retirement.

Rust also promotes historical JSON documents to Data documents after
expansion. It retains their identities, revision bytes and hashes, attachment
references, sharing, and app permissions. The transfer and its receipt are
atomic. Replay does not replace a Data document that has already been promoted.

Hermes transfers historical Agent settings in Rust, including those of archived
agents, before Atlas drops the source columns. Existing bridge configurations
and the choice whether to use Galaris models are preserved. Reconciliation
encrypts plaintext environment values without changing existing ciphertext.
A failed transfer leaves the source columns in place.
Rust also repairs session bindings. A legacy room is scoped to a connection
only when Tasks or the Messenger journal identify one connection for the same
agent and platform. Ambiguous routes stay unscoped. An alias cannot replace an
existing canonical pointer, and shared or room-derived transcript IDs are
replaced with opaque IDs.

The Rust privilege-category dataset initializes each category in the same transaction
as its assignments and receipt. Later runs preserve administrator edits, including
renamed or deleted categories and moved privileges.

The privilege dataset reads the [catalogue embedded in Rust](../../../back/core/authorize/privileges.catalog).
It owns codes and label translation keys, not the categories administrators choose.
Removing a code also removes its obsolete grants without deleting roles or categories.
`APP_ENV=dev make privileges-prepare` separately regenerates accessors from the same
source catalogue without opening a PostgreSQL session.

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
`action_previously_completed(key)` exposes historical success retained by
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
| permanent set of rows supplied and merged by a Rust module | `DbAdminNativeDataset` |
| fully reconstructible derived projection | `DbAdminReconciler` |
| derived projection executed directly by a Rust module | compiled reconciler reference |
| transformation conditioned on a schema change | `DbAdminAction` |
| table, column, index, or constraint change | SQL catalog embedded in Rust, applied by Atlas |

Rust plans one graph for native and Python contributions. Datasets are ordered by
`depends_on`. Reconcilers then run and may depend on datasets or other reconcilers.
Missing keys, duplicates and cycles block synchronization before expansion. A native
contribution's key, criticality and dependencies are compiled into the binary. The
transitional Python registry enables its group and can refresh a Python cache after a dataset's
receipt without replaying the database effect. Actions have no dependency graph:
their primary order is phase, then sorted key. Combine transformations in one handler
if they need to be atomically ordered within a phase.

Rust merges static `public` datasets that have no Python provider or callback.
PostgreSQL defines the columns and key types. Ambiguous keys are rejected before writes,
omitted values retain database defaults, and converged rows are not rewritten.
Each merge is one transaction, covering restoration or removal when requested.
The administrator role and its grants also resolve desired rows in Rust in that same
transaction. Other Python providers, custom merges and callbacks retain their shared
transaction until they are ported. The service-authorization deadline reconciler runs
in Rust. It atomically preserves open authorizations, eligible Chat choices and task
grants, without reopening closed authorizations.

Storage registers two Rust reconcilers in the same catalogue. The required volume
check compares its marker with the identity in PostgreSQL. Purge recovery processes
only verified, retired files, in pages of 500 rows. It reports progress after each
committed page and streams per-file deferral notices. Referenced files and files
that fail integrity checks keep their bytes and derived records.

The Rust catalogue repairs titles of tracking documents linked to Goals that
have not been archived. Content, filing, revisions and access
grants stay unchanged. Standalone startup applies Memory projection retention
after this reconciliation.

Two Memory reconcilers are also compiled. One rebuilds searchable text and
its fingerprint without changing bodies or revisions. It skips documentary
references that do not own any content. The other removes only the old
generated descriptor from file catalogue entries. Notes, URLs and the source
revision remain available, including when historical bytes are still on disk.
A transactional marker prevents a replay from removing a note that has the
same JSON shape as the descriptor. Both contributions still run after their
Memory projection dependencies.

### Initial data subsequently owned by administrators

The Rust `app.agent.initial_galaris` reconciler proposes **Galaris** once, managed by the
first active administrator, with its dedicated avatar bundled in the backend, the internal Harness,
and the current default LLM profile. At creation, the assistant receives the catalog's
automatically provisioned built-in connections, with their functions enabled, plus Topics.
Services, Agent and Skills receive `all` scope. Chat receives `all` for inter-agent messaging
and enables automatic answers. Agenda, Contact, Documents, Goals, Processes and Tasks retain
personal scope. The assistant receives an individual authorization for `galaris-lab`,
`galaris-knowledge` and `galaris-plugin-development`. These skills remain globally disabled by default.

DbAdmin proposes the agent after transferring legacy Services. Its initial permissions apply
to the consolidated catalogue. If a Service still awaits transfer, the proposal waits for the
next synchronization. The agent, installation marker, connections, skills,
and access to globally shared documents commit in a single transaction. An
error rolls back the entire proposal so the next synchronization can retry it.

Renaming built-in Services preserves their identifiers and connection references. DbAdmin
moves function settings and authorization history with relocated tools, including the merges into
Chat, Galaris, Multimedia and Browser and the transfers to Documents, Tasks and Processes.
Different settings for the same function abort the transfer transaction
and preserve both values.
If no administrator exists yet, the first signup triggers the same proposal.
Standalone HTTP uses the same Rust transaction as DbAdmin.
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

Rust saves the run summary and its issues in the same PostgreSQL transaction.
The summary counts all issues, and the first one hundred are stored with bounded
messages. `status --latest` uses SQLx to read the most recently started run and
preserves the operator format for historical summaries. Journal failures report
the failing stage and preserve the synchronization verdict.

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

The Rust process holds the advisory lock on one SQLx session until the synchronization phases finish.
The PostgreSQL key remains compatible with older images. If the parent stops, closing the channel
releases the session. If the session or Rust process is lost during an update, DbAdmin interrupts
the active phase without proceeding under a new lock. An unconfirmed release cannot yield a
successful update either.

Each action, dataset, and reconciler keeps its own transaction. Interrupting a phase does not
undo already committed phases, and the lock does not create a global transaction with Atlas.

The standalone Rust candidate provides `dbadmin-upgrade-preflight` to inspect a database
without Python. Under the same lock, it compares the schema with the embedded target,
checks ENUM transitions, and reports unfinished actions even when the legacy journal
has no revisions table. It commits neither the comparison schema nor any journal changes
and omits historical error messages. A `preflight_only` result covers the compiled
catalogues and does not authorize an upgrade.
While the release catalogue is incomplete, the `standalone_bootstrap` plan
excludes Rust reconcilers marked as mixed because they still follow a legacy
predecessor. The hybrid plan keeps those dependency edges. A standalone
contribution depending on an excluded reconciler causes the standalone plan to
fail. Once every owner and dependency is compiled, startup and preflight use
the full graph, including the formerly mixed contributions.
The `release_obligations` field compares every known release effect with the
catalogue used by the native operator. It distinguishes missing action or data
owners from unresolved data dependencies. The preflight declarations and
triggered actions still use the compatibility catalogue when preparing a hybrid
expansion. This prevents scheduling two owners for the same action. The report
neither validates caller-supplied preparation nor establishes a convergence verdict.
`dbadmin-prepare-native-upgrade` builds version 2 preparations directly from the
Rust catalogues and schema fingerprints observed under the lock. It refuses
missing owners before accessing PostgreSQL and incompatible receipts before
returning a preparation. It applies neither expansion nor contraction.
The qualification command `dbadmin-stage-compiled-upgrade` records triggered
compiled actions in a single transaction. An incompatible unfinished receipt
blocks the write. The command runs neither Atlas nor the actions and emits no
convergence verdict. Standalone startup rejects an unfinished journal even if
the schema is already current.
On an existing schema verified by Atlas, the `dbadmin-resume-compiled-actions`
candidate resumes `after_expand` actions explicitly declared independent of retired
legacy sources. It checks every unfinished receipt before the first write.
Title initialization is admitted. An action depending on a legacy column is not,
even when its target table exists. Recovery does not install a schema, run datasets,
or declare convergence.

Expansion alone is qualified using two executables from the same release. The hybrid
runtime emits the remaining legacy action declarations and trigger results with
`python -m core.dbadmin prepare-expansion`. This read-only evidence has no connection
credentials. The Rust executable receives it in `preparation`, with PostgreSQL
settings and DbAdmin timeouts in `connection`, over standard input to
`dbadmin-expand-prepared-upgrade` as one JSON object on a single line.
The command rejects stale source or target schema fingerprints and a different
compiled action catalogue. An applicable legacy `before_expand` action or an
incompatible open receipt blocks expansion. Other obligations are journaled before
compiled prerequisite actions and Atlas. Phase failures leave a diagnostic under
`/data/update-diagnostics`. The `expanded_only` result does not run later actions,
datasets or contraction, does not make the server ready, and does not replace
`make update`.

With `run_compiled_after_expand: true`, the same candidate checks before
its first write that no admitted `after_expand` action still needs the
legacy runtime. After Atlas verifies expansion, Rust records the effective
schema fingerprint and admitted actions in a `staged` run, then executes
those compiled actions. Resubmit the same preparation to resume a failed
action. A newer run, a changed schema, or a missing action receipt blocks
recovery. A terminal receipt is not replayed even if the data later changes.
This passage does not run datasets by default and does not contract the schema.

The qualification mode `run_compiled_data: true` also requires
`run_compiled_after_expand: true` and the version 2 evidence produced by
`python -m core.dbadmin prepare-expansion --include-data`. It contains the
effective dataset and reconciler graph without its secrets. A remaining Python
contribution, a different catalogue, or an incomplete graph blocks this mode
before any writes. When all contributions are compiled, Rust runs them after
the `after_expand` actions in dependency order under the same lock. A failure
leaves the phase resumable with the same evidence and idempotent handlers,
without replaying completed actions. The data receipt skips the graph after
success. The `expanded_with_compiled_data` result remains `staged`. It does not
run `after_dataset` actions, contract the schema, or make the server ready.

The `run_compiled_after_dataset: true` option extends this mode. Before any
writes, it requires all selected `after_dataset` actions to be compiled.
It freezes their set in the original expansion receipt and runs only unfinished
actions after the durable data receipt. An older expansion receipt without the
sealed set cannot be promoted. `expanded_with_compiled_after_dataset` remains
`staged`.

`run_compiled_contraction: true` requests the full upgrade. It requires all
previous phases and a complete compiled release catalogue. It forbids legacy
declarations and must be selected before expansion. DbAdmin stores the
preparation without connection credentials and seals the actions from the
original delta. Each early action and the ENUM batch commit their recovery
fingerprint with their effects. For expansion, Atlas supplies the structured
source-preserving plan. Rust applies its statements and records the receipt
in one PostgreSQL transaction. A second Atlas plan must show no changes
before later actions run.

DbAdmin then verifies earlier receipts and required columns, and records
the contraction intent before the full Atlas pass.
After contraction, only open `after_contract` actions run. The journal
records `converged` after a final Atlas plan finds no changes.

After an interruption, `dbadmin-resume-native-upgrade` accepts the same
connection object as preflight, without a preparation or phase flags. It
retrieves the original plan under the lock and verifies its digest against
the journal. A regenerated plan cannot replace an open native upgrade.
Recovery starts from the last committed checkpoint without replaying
completed data work. If Atlas already contracted the schema, recovery requires durable
intent and a match with the canonical target. An unknown intermediate state,
a missing receipt, or a new obligation blocks success. Replaying an intact
final receipt verifies the target without rewriting data or the receipt.

`dbadmin-synchronize-native --environment` runs these paths under one lock.
It reads deployment settings without passing secrets on the command line.
Without `--environment`, it reads the preflight connection object on standard
input. It first resumes any open native plan, then distinguishes a fresh
installation, a historic schema, and an already current schema. A current
schema still runs permanent datasets and reconcilers, without opening a schema
upgrade or rewriting a satisfied action with the same checksum. Installation
retains its receipt through the final Atlas check. Development synchronization
and backend startup during an update both call `galaris-runtime dbadmin-synchronize`.
A missing owner or dependency blocks the command before it connects. A synchronization
error never retries the operation with the historical driver.

`app.skill.personal_learning` verifies the archives in Rust before any publication.
It transfers Skills, their owners, suspension state and evidence in batches. It never replaces
an existing file. A renamed archive that has already been published can be reused if its body and
metadata match, even if a YAML set was serialized in a different order. A conflict keeps the
historical sources available for recovery.

Rust contact replay resolves historical Mail addresses with a display name or in Unicode
or ASCII IDNA form to the same private identity, without querying DNS. It checks both
local and inherited Service accounts before projecting a human contact. It retains the
original spelling in the journal. For an existing projection, replay keeps the manually
chosen name, phone numbers and postal addresses used by contact search.
Historical contact names stored as JSON values keep their original rendering.
Only metadata fields owned by the projection are rewritten. PostgreSQL retains the
precision of other values, including in revisions and provenance.

`app.memory.editorial_html` keeps the historical conversion receipt. Rust
reads the native source and retains its revision before publishing HTML.
For a Memory item linked to a Document, the new revision belongs to the
Document. Its content is not copied into Memory and its sharing grants
are unchanged. Fragments that cannot be converted are kept intact and
leave the receipt open for recovery.

`make tests-dbadmin-native` qualifies the coordinator and Memory's semantic
index preparation with packaged Atlas and disposable PostgreSQL 17, without
a Python interpreter or external network access. Index preparation publishes
fingerprints and missing jobs in PostgreSQL batches. It reads no provider
credentials and performs no inference. The test requires a complete catalogue,
installs it through the packaged operator and replays startup without Python.
The editorial scenario covers an injected publication failure, recovery and a
replay with no writes.
The Process scenario also transfers a definition and its history from the
legacy disk store. A mismatch with the recorded digest rolls back the
transfer. The test verifies revisions, grants and original files after
retry. It does not yet cover every BPMN graph accepted by the historical
compiler.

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

The current target describes application tables, columns, constraints and indexes. User-defined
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
- [delta calculation](../../../back/core/dbadmin/schema_plan.rs) ;
- [Rust orchestrator](../../../back/core/dbadmin/orchestration.rs) ;
- [Python effect adapter](../../../back/core/dbadmin/orchestrator.py) ;
- [action execution and tracking](../../../back/core/dbadmin/actions.py) ;
- [Rust action and receipt transaction](../../../back/core/dbadmin/native_action.rs) ;
- [datasets](../../../back/core/dbadmin/dataset.py) ;
- [SQL target materialization](../../../back/core/dbadmin/atlas_target.rs) ;
- [complete Atlas pass](../../../back/core/dbadmin/atlas_sync.rs) ;
- [PostgreSQL tests](../../../back/core/dbadmin/tests/test_postgresql_transitions.py).

## Observed definitions

`SchemaTransitionSet.definitions` records observed before/after changes to column types,
server defaults, indexes and foreign keys. These are informational: textual SQL differences may
be representational and do not prove SQL-expression equivalence. They grant no new
conversion or deletion authority; Atlas and preservation barriers still own application.
Multimedia JSON checkpoints separately use a versioned schema; an unsupported future version
fails its own run, not global application startup.
