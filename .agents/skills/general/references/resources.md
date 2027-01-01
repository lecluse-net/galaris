# Resource domain boundaries

Use the [resource directives](directives.md#ressources) for live references, Memory,
Dream, calendar context and document navigation. Use the [process directives](directives.md#processus)
for variable ownership and run data.

`app.document` owns [Text and Data documents](../../../../_bmad-output/decisions/0252-typed-documents.md).
Both types use the same identity, access, classification, metadata and revision model.
Text uses HTML in `documents.content`. Binary content references an immutable
`core.storage` file retained by its revisions. Data uses JSON and the canonical
`data://` URI. The old Dataset interface in `app.dataset` delegates to Document.
Personal memories belong to one agent in `app.memory` and cannot be shared. A native
graph reference may point to an authorized Document, but never owns its content or permissions.
Galaris stores internal process definitions as XML in `process_definitions.bpmn_xml`,
with Process-owned history and grants. Never persist a Process definition as a Document
or add its executable editor to the Documents library. Data documents belong in that
library alongside Text documents. A Text document may reference Data values or attach a
Data URI with independent rights; a reference never grants access. Legacy transfer adapters are
migration mechanisms, never a template for new consumers. Cover these boundaries with
persistence and API tests whenever resource creation, storage or listing changes.
