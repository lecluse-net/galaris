<p align="right"><a href="../../fr/dev/memory-text-storage.md">Français</a> · <strong>English</strong></p>

# Text content in the database

Native text lives directly in the tables owning its state and revisions. Content,
metadata and history share one PostgreSQL transaction; new text writes create no file.

| Table and column | Content |
|---|---|
| `memory_items.content` | Current private memory |
| `documents.content` | Current Text or Data document content |
| `memory_revisions.content` | Private memory history |
| `document_revisions.content` | Document history |
| `documents.summary_content` | Current shared summary |
| `goals.description` | Current Goal description HTML, without text history |

Document summaries and keywords are current metadata, without separate history.
Restoring document content preserves them. Previous summary versions are archived
before their table is retired, with verified hashes and retained file references.
See the [Data contracts](datasets.md) for legacy Dataset migration and shared storage
with Text documents.

Columns use `TEXT` without normalizing line endings. `NULL` remains possible for
binary resources or external providers. Metadata lists and history pages exclude full payloads.
Resource URIs, access rules and update conflicts retain their current guarantees.

Contacts are an exception: `memory_items.content` and their
`memory_revisions.content` remain `NULL`. Every read rebuilds JSON from the private
directory's canonical metadata and identities, including requests for an old Memory
revision. Search indexes remain projections; they never supply the read payload.
The DbAdmin reconciler `app.memory.live_contacts` removes previous copies without
changing identities or linked memories.

## Upgrading older installations

Back up the complete database and volumes together before upgrading.
Synchronization removes the `galaris_migration` schema, including historical
text copies. Current content and revisions remain in application tables.
Source files under `/data/memory` stay on disk. Forget operations check live
references to protect shared files.

See [rich content](../user/rich-content.md) and
[decision 0188](../../../_bmad-output/decisions/0188-inline-memory-and-document-text.md).
