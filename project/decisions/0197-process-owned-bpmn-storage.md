# 0197 — Process-owned BPMN definitions

Date: 2026-10-17
Status: accepted
Supersedes the definition-storage choice in [0174](0174-native-document-backed-business-processes.md).

## Decision

A Document is editorial HTML. A Dataset is JSON. A Process definition is BPMN and is
stored directly in `process_definitions.bpmn_xml`, never in the Documents domain.
Process owns definition revisions and collaborator grants in its own tables. Shared
picker presentation and collaborator-directory DTOs do not confer Document ownership.

Definition creation, edits, history, restore, sharing and launch authorization use
Process-owned state. Launch snapshots freeze BPMN, the compiled graph and revision;
they contain no definition Document identifier. Document creation APIs accept HTML only,
and the Documents library and editor exclude BPMN definitions.

A Process definition can retain the complete BPMN document containing its selected
process. The saved XML records that process identity. A graph edit changes the
selected process and its presentation while retaining sibling definitions and
collaboration content in the same revision and launch snapshot.

The Process API validates and compiles the selected process before accepting
new definitions or revisions. Reading an uncompiled historical definition
returns its saved XML. Timer schedules follow the executable process in the
saved revision.

Each saved revision can include the main file’s location and the source files
reachable through its BPMN imports. The dependency set follows the revision’s
Process permissions. Changes confined to an imported file create a revision.
Ordinary edits reuse the stored sources and retain those reachable from the
resulting XML. Restoring a revision restores its sources. Launch snapshots
include the sources of the revision admitted for that run.

A Call Activity can select a Process from the frozen document or its imports.
The child run uses the registered definition’s permissions and records its
own selected XML and reachable sources. An imported child resolves locations
relative to its defining file. The parent’s run and activity attempt identify
the invocation. A standalone retry resolves the same callable process in the
current BPMN package.

A direct call from the graphical editor stores the registered target's immutable
code in the caller's BPMN revision. The picker, validation, and child admission
compare the selected typed outputs with the target's current revision. Admission
forwards the accepted inputs and uses the target's defaults. Remaining required
inputs use the caller's durable human question mechanism before child admission.
Once admitted, the child retains that resolved revision for its run.
Validation detects cycles among registered direct calls. Admission checks the run
ancestry before creating a child and caps call chains at 32 runs. Editor confirmation
binds the proposed change to the caller impact visible to the editor. When that
impact changes, the editor must show the current review before saving or archiving.

Each Lab case loads the current Process definition under the launching actor's
permissions. Live cases resolve registered subprocesses when called. Simulation
walks the current supported typed graphs using case-provided activity results. It
creates no Process run or activity effect. Cases record the revision they used.
The Lab owns test links between stable Process identities and Data documents. Listing
a link requires current read rights on both resources. A draft comparison can inject
only supported synthetic events and follows the modeled interrupting boundary when
applicable. Failed regression checks require user confirmation to save that draft.
Conversation input collection revalidates compatible answers and admits the same
waiting run against the current definition when the required inputs are complete.

The engine records confirmed typed variable changes in the transaction that accepts
them, alongside their producing occurrence and scope. Process run read permissions
apply to the paginated variable history. Existing runs have no backfilled changes.

Continuing a failed linear run launches a new run from a checkpoint when completed
activities have confirmed receipts and the failure occurred in a calculation or
a Service operation with a confirmed pre-dispatch refusal.
The checkpoint binds the reviewed revision, the failed node and the prior typed
results. The failed run stays immutable.

Graphical edits preserve the other declarations and diagrams in the saved XML.
Historical revisions retain their original source.

## Existing data

The DbAdmin `app.process.native_definition_storage` action runs after expansion of the
Process columns and history/grant tables. Each bounded transaction transfers current
BPMN, retained revisions, ownership and rights, then archives the old Document/Memory
source and nulls the legacy FK. Invalid or missing current content aborts that batch.
The postcondition checks remaining source FKs, so retries resume without duplicates.
The nullable legacy FK and archived sources remain solely for safe transfer recovery
and audit; runtime reads and writes never use them.

## Regression protection

Persistence tests check that native creation and updates create no Document rows.
Upgrade tests cover rights, revision content, idempotence and invalid-batch rollback.
The native-storage database constraint forbids a populated BPMN definition from also
referencing a Document. API tests reject Process/Dataset types in Document creation;
the assembled Process journey checks that its definition is absent from Documents.
