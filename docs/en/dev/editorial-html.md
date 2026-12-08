<p align="right"><a href="../../fr/dev/editorial-html.md">Français</a> · <strong>English</strong></p>

# Editorial HTML contract

The [Link, Card and Embed contract](document-references.md) defines display attributes, how switching modes preserves occurrence properties, and fallback rendering.

Both profiles support equations as escaped LaTeX text:
`<span data-math="inline">x^2</span>` within a paragraph and
`<p data-math="block">\frac{a}{b}</p>` for a block. These nodes contain text only,
with a limit of 10,000 characters per formula. MathLive loads on demand; its rendering
DOM, controls and fonts never enter the stored body. Print/PDF/HTML snapshots include
static rendering and embedded local fonts without scripts or external downloads.
See [decision 0203](../../../project/decisions/0203-tiptap-html-editor.md).

An internal Process citation uses a titled link to `galaris://processes/<code>` or
`galaris://processes/runs/<uuid>`. To display its diagram in a Document, retain the
link inside
`<blockquote class="galaris-link-card galaris-process-diagram"><p><a href="URI">Title</a></p></blockquote>`.
The canvas, zoom controls and thumbnails are supplied at rendering time, never saved
in the HTML. Process owns definitions, runs and their access policy. Citations are stored
in HTML without attachment membership or a copy of the target. The attachment list and
Document file collection expose uploaded files only. Historical internal manifests
remain readable through their compatibility APIs.
An agent card stores `galaris://agent/<id>`, its name and job title inside
`blockquote.galaris-link-card.galaris-agent-card`. Its avatar loads at rendering time
with the reader's access rights, without a saved blob or new attachment. Opening a modal
and providing a card are independent contribution capabilities.
A folder card retains a `document://folders/<uuid>/` link inside
`blockquote.galaris-link-card`. Its icon loads at rendering time with the reader's rights;
no image or copy of its documents is saved in the HTML.

A Contact card stores only its name and `galaris://contact/<uuid>` URI inside
`blockquote.galaris-link-card.galaris-contact-card`. Inserting through **Galaris link** and
converting an existing link produce the same HTML. Identities, phone numbers and addresses
load through the Contact API under the reader's `CONTACT_ACCESS`/`CONTACT_EDIT` privileges
and management scope; sharing a Document never grants access to the directory. Clicking opens
the existing Contact dialog, editable with `CONTACT_EDIT`. Session and privilege changes
discard loaded data. Exports capture a static rendering after rechecking access; coordinates
never enter the stored editorial body.

[Decision 0080](../../../project/decisions/0080-editorial-html.md) defines the scope.
For editorial fields and `html` documents, the authoritative body is a UTF-8 `text/html` fragment with `content_profile_version: 1`.
The `rich-text` profile covers all six Memory categories, Goal descriptions/tracking,
Work objectives and Agent job descriptions/personalities. The `document` profile adds
attachment images, forms, CSS and JavaScript to ordinary working documents. Goal descriptions
use `rich-text` in Goal-owned columns, without Documents or text history. Their sole tracking
Document also uses `rich-text`, including in the library. Native binary/JSON/code resources and all skills
retain their formats.

Agents write memories through `fact={subject_ref,predicate,value,negated?,unit?}`, with one
typed raw value per fact. The server retains structure and links, then generates the HTML
display fragment. Structured input does not change the stored content profile. Historical
human notes remain editable; agents no longer author paragraphs in `memory_remember`.
See [decision 0257](../../../project/decisions/0257-atomic-memory-facts-and-source-priority.md).

The content profile is independent of `toolbarMode` (`full` or `simple`). `DocumentEditor`
enforces `full` for a document body in the library, Chat, previews and Goal tracking;
the resource retains its own rights and content profile. Memories, Goal descriptions,
Agent profiles, Work objectives and summaries use `simple`: essential text commands,
inline and block code, checklists, tables, separators and Galaris links, with one wrapping
row per group. Fullscreen, attachments and equation insertion remain in full mode.
Common commands stay in the toolbar. Documents append actions specific to the selection
as a group that wraps with the other groups and disappears when there are no actions.
Right-click and long press remain native. Existing content
is preserved; this UI choice changes neither storage format nor HTML sanitization.
Full mode retains its layout below 1024 px; simple mode keeps its wrapping groups.
Both examples are available in the Visual reference.
Both content profiles preserve checklist checked state in their HTML.

### Full editor inside a host

Configure `RichTextEditor` with `profile="document"`, `toolbar-mode="full"` and
`surface="embedded"` to edit a fragment inside a host such as a branch body.
The profile selects the HTML and its commands. `toolbar-mode` selects the toolbar
presentation, including **More tools** on mobile. `surface` selects the geometry and
the availability of page commands. With `embedded`, content follows the host’s
dimensions, and page layout, fullscreen, printing and export belong to the host.
The toolbar, keyboard help and shortcuts share this filter.

`toolbar-target` and `context-toolbar-target` point to mounted containers.
Use the `toolbar-leading` slot for a host command such as **Return to map**.
On the embedded surface, the editor emits `request-exit` on **Escape** when search is closed.
File and reference operations use `uploadFile`, `uploadImage`, `resolveImage` and
`pickResources` under the resource’s access rules. The `embedded-code` slot is the
host’s explicit integration point for the interactive HTML runtime. In a mind map,
the node saves its fragment in `body_html`. Reference selection keeps the reader
mounted, and editing the body makes the full editorial toolbar available.

A chart is an HTML figure with `data-galaris-chart`. The attribute contains
URI-component-encoded JSON with `version: 1`, the type (`bar`, `line` or `pie`), the title,
and `{label, value}` rows. Editors, readers and export snapshots use the same ECharts
renderer. Existing SVGs with this attribute remain readable and editable. Text documents
and mind map nodes (`body_html`) share this format.
Generic server-only HTML conversions include the text caption with its values.

`document_chart` validates the values and returns the HTML block to insert. Agents save
it through file commands. For a branch's HTML, `file_write` uses the `<id>/body_html`
selector and the map's expected revision.

## Documents as the information hub

Agent profiles are virtual `galaris://agent/<id>` resources, without documents or folders
in the library. `agent_list`, `agent_get` and the Agent API's `resource_uri` field return
this URI. `file_read` reads the current personality and job description directly, preserving
their `rich-text` HTML inside the JSON snapshot and applying existing access rights.

`app.document` owns **Text** (HTML, `document://`) and **Data** (JSON, `data://`) documents,
with common metadata, rights, classification and revision contracts in **Knowledge → Documents**.
`app.document.text` and `app.document.data` supply content behaviour; `app.dataset` remains
a compatibility relay. Document creation requires no Memory item. Verified legacy Dataset
Document aliases remain valid; `data://` retains the same document UUID.
UTF-8 JSON is validated before saving without rewriting
its formatting; invalid input remains a recoverable draft and is never converted to HTML.
Any valid JSON root is supported; NaN and Infinity are rejected. The configurable
`MEMORY_RESOURCE_MAX_BYTES` resource quota applies, without a separate 2 MB document cap.
See [decision 0252](../../../project/decisions/0252-typed-documents.md)
and the [Data contract](datasets.md).

Create directly with
`file_create(path="data://", name="Scenarios", content='{"scenarios": []}')`.
The `content` argument must contain complete JSON; omitted or empty content is rejected before
creation. The old `document_format="dataset"` option at `document://` remains an adapter and
creates a Data document and also returns `data://`.
Dataset `file_read` offsets count characters; `file_edit` ranges count lines. The complete
result must remain valid JSON. `file_write`, `file_edit` and `file_append` require the observed
revision. Prefer replacement or line editing to JSON concatenation. Copying an
`application/json` source to `data://` creates a new private Dataset.
Text documents use their static snapshot for PDF/HTML exports. Other formats declare their
capabilities and fallback through the [format contract](document-formats.md).
[Interactive HTML](document-apps.md) now allows forms and declared Dataset access inside
an isolated document runtime; history and exports remain inert.

The common Work, conversation and voice executor policy asks Agents to consider a Dataset
for structured data reused across documents, calculations or work items: company details with
share capital and currency, product catalogs, or comparable figures. Prefer a relevant
existing Dataset and read its current data before drafting dependent content. Preserve
units, dates, sources and uncertainty without inventing missing values or replacing an
authoritative business record. The choice remains proportional to its use: no systematic
search or write is required for an isolated fact or self-contained answer. Current action
policies and access rights still apply; a Dataset link does not automatically refresh
previously saved prose.

Create or revise a document when the requested outcome calls for durable authored content to
retain, revise or share. A work item does not in itself require a document: self-contained answers and
completion confirmations stay in the conversation, operational state in the relevant business
record. Do not add a document solely to record an action or demonstrate completion. Preserve the
requested resource type; explain an unavailable operation instead of substituting a document.

Galaris documents are the canonical home for this durable content. Document, Memory and File Sharing are
mandatory system services, alongside Galaris and Chat. Their definitions and connections
remain protected and active. Humans can configure Enabled, Disabled, Ask and global/local
inheritance for their functions. The effective catalog still applies context restrictions and
resource ACLs; optional bridges can still be disabled.

With the required functions available, search for and revise the relevant document.
Create a new document only when the content needs a separate home, using
`file_create(path="document://", name="Title", content="<p>HTML content.</p>")`.
Its URI remains the reference across research, drafting, review, work items
and conversations. Keep sources and links to related documents in it; media remain canonical
resources or attachments. Conversations carry discussion and concise handoffs without maintaining
a competing copy of the document body.

For prose updates, integrate corrections into the relevant passages within the requested scope
and merge repetition.
Preserve useful facts, sources, qualifications, open questions, decision rationale and the
meaning of contributions. Add distinct information; retain chronology when it serves the
document, including journals, meeting minutes and audits. Revisions keep prior versions, so
the body need not reproduce its edit history. Operational progress stays in work items or Goals
unless it is part of the requested document. Prefer a focused `file_edit`; a complete
replacement with `file_write` requires reading all content needed to preserve it. Adapt
concision to the purpose without systematic shortening or full rewrites. This editorial
guidance does not call for compacting Dataset entries or code.

Check contributors' claims against their cited sources before adopting them in the document or
reply. A contradiction requires incompatible statements about the same subject, time and scope.
A hypothesis or missing information remains an unknown; a contradictions section may correctly
contain none.
Missing evidence does not refute a claim: a contributor's unsupported inference remains unsupported,
not a contradiction, unless a source establishes an incompatible fact.

A new document is private. `document_sharing` resolves the human, agent or team recipient and
the sharing version; `document_share` grants `read` or `edit` before handoff. A link or
`document_show` grants no rights. External delivery is a separate operation whose success
must be confirmed by the transport.

Standalone Markdown/HTML files remain appropriate for an explicitly requested format, source
code or an interactive page. Short conversational answers stay in chat; concise durable facts
belong in `memory_remember`. Service-produced technical artifacts, including transcripts and
`.summary.md` files, keep their contracts; authored synthesis from those sources prefers a
document. A temporary failure is not deactivation and does not justify silently replacing
the document with a file.

This policy guides agents; it neither converts existing files nor changes existing resource
ACLs. `document_show` remains independent of the Memory connection. See
[decision 0104](../../../project/decisions/0104-documents-information-hub.md).

## Inputs and normalization

Editorial HTTP writes require `X-Editorial-Profile-Version: 1`. Cached clients receive 409
and must preserve their draft before loading the new application. Internal services/tools
use explicit HTML contracts. Memory rejects downgrades from HTML to Markdown and format
changes without a replacement body. Imports call `convert_to_html` with the declared source MIME.

`core.util.rich_text` validates structures before nh3 and serializes deterministically.
The `rich-text` profile limits content to 2,000,000 serialized bytes and 500,000 visible
characters. Text documents follow the configurable `MEMORY_RESOURCE_MAX_BYTES` quota,
without a separate 2 MB or 500,000-visible-character document cap.
Both profiles retain the structural limits of 50,000 elements and depth 64.
Goal tracking is exempt from the `rich-text` length caps. Tracking and judgement text
(reason, summary, evidence) have no application-level character or evidence-count cap and
are never truncated. Concision is model guidance: synthesize the current state without
losing useful information. The tracking document retains the shared document storage quota
and HTML security checks. Colors accept
hexadecimal, RGB/HSL and an explicit set of CSS names; alignment is left/center/right/justify.
Styles are restricted to typography, colors, dimensions and table properties. CSS dimensions
are bounded to 1,600 units or 100%; natural image dimensions to 16,000 pixels.
Links support HTTP(S), mailto and implemented
internal references. The `rich-text` profile rejects scripts, event handlers, SVG and arbitrary
styles. Ordinary documents accept these and forms through an isolated runtime; see
[interactive HTML](document-apps.md). Iframes and remote images remain forbidden. API writes
are validated before a revision is created.

Tiptap holds the temporary editing tree. Its HTML passes through the frontend sanitizer before
emission; backend validation remains authoritative. There is no HTML/Markdown round trip.
Historical readers use each revision's MIME. Active HTML artifacts remain separate from the
editorial reader. Existing Markdown readers and files remain available for skills.

`RichTextEditor` exposes two modes through `profile`: `rich-text`, the default simple mode
for enriched multiline fields, and `document`, the full mode with page layout, images,
attachments and exports. Non-document fields keep the simple mode. Both modes include the
Reading group with Fullscreen; Source is limited to `rich-text`. Full width is available only in document mode,
which has a page layout. The active `app.llm` module's `editorVoice.ts` contribution supplies
dictation and speech playback to both modes through the `core.util` `EditorVoiceProvider`
contract. Screens need no additional wiring. Changing the presentation does not emit content
changes. Replacing the external value, recreating or closing the editor cancels requests and
releases audio resources.

Table presets use the explicitly allowed classes `galaris-table-{blue,iris,green,orange,salmon,gray}`
and `galaris-table-{contrast,striped,minimal}` in both frontend and backend filters. Editing,
reading and PDF/HTML exports share their CSS and the Solaire variables embedded in standalone
documents. Presets retain column attributes, merged cells and custom cell styles.

## Source code view

The Source view, available only for `rich-text`, uses a 12 px monospace font.
Documents expose neither its command nor its mode, including on mobile and in read-only views.
`EditorialSource` highlights HTML and
embedded JavaScript/CSS with highlight.js, using the Solaire palette in both themes. Highlighting
is a separate visual layer over the native input: it changes neither the selection, typing
history nor saved HTML. The highlighting engine escapes source text, which is never executed
in this view.

## Code blocks inside documents

Code blocks and inline code use a 12 px monospace font. Blocks use Solaire syntax colors
while editing, reading and printing. The block language guides highlight.js; unlabelled
and plain-text blocks use automatic detection limited to common languages. Unknown languages
and blocks exceeding 50,000 characters remain readable without highlighting.

`tiptapContent` uses temporary ProseMirror decorations converted only to the editing view,
without affecting data or undo history. Only changed blocks are highlighted again. Reading
and printing highlight a copy of sanitized HTML; syntax classes are never saved in documents.

In document editing, selecting a block exposes its language, line numbers, wrapping and
copy commands above the element on desktop and mobile. Changing the language targets
that block without inserting or merging blocks. Other `rich-text` fields retain their
right-click and `Shift+F10` menus. Read-only documents have no contextual toolbar or application
context menu. Native selection and
context menus remain available, including in read-only views. Copying remains available through
the keyboard and the block's dedicated copy button.

Options persist on `<code>` as `data-code-lines="true"` and `data-code-nowrap="true"`,
validated by both HTML filters. Line numbers are temporary display elements, excluded from
copied text, saved content and the semantic index. They follow logical lines even when a long
line wraps on screen.

## Revisions and agentic reads

Editorial checklists use `<ul class="galaris-checklist">` containing
`<li data-checked="true">` or `false`, with paragraphs and nested lists. Editor controls
are never serialized. State belongs to the versioned HTML, without a Dataset, script or
additional permission. Readers and exports display the saved states without read-only mutations.

The outline is a temporary projection of Tiptap headings, without injected identifiers or
additional revisions. The Documents conversation panel reuses chat state in a scope
independent of the Chat page, through its public component. It waits for saves before
sending `displayed_document_id`, never forwards an unloaded document and does not change ACLs.

MCP sharing uses `document_sharing` to discover recipients and the current `lock_version`,
then `document_share` with exactly one `agent_id`, `user_id` or `team_id`.
To deliver a document to the human who requested the current root work item, the agent can
pass `recipient="requester"`. Galaris resolves the recipient from the work item and defaults to
`read` access.
Access is `read`, `edit`, or `none` to remove that specific grant. Teams include their current
human and AI members. Sharing changes neither the HTML nor its content revision:
`expected_lock_version` protects ACL changes, while `expected_revision` protects content
writes. The Galaris system skill provides complete examples.

`file_read` returns HTML, profile, revision, `offset_unit: block`, numbered blocks and
`next_offset`. Offsets count blocks; block numbers start at 1 and belong to the observed
revision. The default budget remains 20,000 characters. An indivisible oversized block reports
its required size; an explicit read can request up to 2,000,000 characters. A cut tag is never
returned as an HTML fragment.

For document:// only, `file_edit` interprets `start_line`/`end_line` as block numbers.
Match the first and last replacement blocks to the observed bounds. A heading is a separate
block: if it lies outside that range, do not repeat it in the replacement. Check the assembled
passage with its retained neighbours before submitting the edit.
`expected_revision` is mandatory for edits, replacements and appends. Text replacement matches
one unique occurrence in a text node, never an attribute. Immediate repeated appends by the
same author/work are idempotent. Canonically unchanged saves do not create another revision.

Each revision retains its MIME and `content_images` manifest. Removing an image from the body
does not remove its attachment. Explicit attachment deletion hides it from the current list,
but retains bytes until the document is forgotten. Restoration creates a compatible new
revision without restoring historical ACLs. Downloads apply current rights and use
`private, no-store`; temporary blob URLs exist only in memory and are revoked on unmount.

Uploads decode PNG/JPEG/WebP/GIF with Pillow and enforce existing attachment quotas, at most
40 million pixels and 16,000 pixels per dimension. Cancellation before publication cleans up
the unpublished resource. A published attachment whose body save failed remains available for
retry. Never purge a file merely because the current body no longer references it.

## PDF export

`POST /documents/{document_id}/export-pdf` checks read access and the `document`
profile, then passes a static copy of the current content to `core.preview.render_html_pdf`.
The frontend shares print styles and embeds authorized images as data URIs; exporting does
not save the document. Chromium in `browser-executor` prints a temporary page with JavaScript
and network access disabled, then closes its context. Limits are 12 MiB of HTML including
images, 16 MiB of PDF, 30 seconds of rendering and two concurrent exports. Rebuild the
rendering service when its code changes.

## Attachments, link cards and portable export

Attachments require write access to their parent Document, including Goal tracking
Documents with the `rich-text` profile. Adding one creates no body revision and changes
neither title, owner nor Goal association. The body profile still rejects executable HTML.
Both profiles retain links to any canonical File Sharing URI, including Chat, Console,
managed files, collections and connected Services. The shared URI parser checks syntax
without consulting connections or granting access. Opaque locators survive sanitization.
Known business references keep their usual views; other links open Files with their exact
URI, retained while selecting an agent. Access is checked on opening and reopening.
Citing a source requires no copy; explicit archiving remains a separate operation.
Document imports retain these references, and Markdown readers use the same application
routing without changing canonical URIs stored by legacy editors.

Documents support forms and scripts in isolation, retaining the usual toolbar and editable
prose, without a Source view. History and exports stay inert. Restoration and surrounding
prose edits retain stored HTML/CSS/JavaScript, including content supplied by tools and agents.

Pasting HTML source or content copied from a page into the body directly imports editable
blocks, without a dialog or isolated page block. Headings, paragraphs, lists, links and tables
are preserved; styles included in the clipboard become supported editorial formatting.
Scripts, interactive controls and external stylesheets are not imported. Pasting into a code
block remains literal. Pasted Markdown also becomes editable HTML: headings, lists,
quotations, tables, emphasis, links and code blocks. Already formatted HTML takes precedence;
plain source wrappers copied from a source editor do not prevent Markdown conversion.
Ordinary prose, inline code, code blocks and input in Source mode retain their literal
behavior. Markdown images follow the same attachment import path.
Embedded base64 raster images use attachment uploads. Public HTTPS
images use `POST /documents/{document_id}/import-image`: user scope and write access
are checked before downloading through `core.preview.read_web_image` and File Share's
transport, which rejects private addresses and internal redirects. Downloads are bounded to
10 MB and 15 seconds, then validated and stored as attachments. Each source is imported once
per paste (at most 50 sources), and the body only retains its canonical
`document://…/attachments/…` URI. Unavailable images retain their descriptions and trigger a
warning without losing text. Cancellation or a document change prevents late responses from
changing the body; attachments already created remain available.

HTML files are accepted as attachments and opened by the existing isolated resource viewer.
Canonical attachment links are supported in `<a href>`. The attachment `/info` endpoint also
resolves retained files under current document permissions.

`POST /documents/{document_id}/link-card` checks managed-agent scope and write access
before fetching. `app.file_share.web_metadata` shares Open Graph and YouTube oEmbed extraction
with Messenger through the public HTTPS transport, including its private-address and redirect
checks. Documents uses the `core.preview.preview_web_link` port, whose Browser adapter
reuses this transport and the shared capture cache. Pages are bounded to 1 MiB and 15 seconds;
thumbnails to 5 MiB and 40 million pixels. The returned
`blockquote.galaris-link-card.galaris-web-card` contains static text and the source URL,
without a persisted image or technical attachment. WebP thumbnails (at most 320 × 320)
remain in the shared `core.preview.thumbnails` cache. `POST /documents/link-card/thumbnail`
requires document access privileges and checks the requested agent's scope before reading
the cache or regenerating a public preview. Rendering adds a temporary image; print, PDF
and ZIP snapshots embed it. Missing or failed previews preserve the text card. Only inserting
the card into the body creates a content revision. Old cards with attached images remain
readable without modifying their history.

Print and PDF exports contain only the document body. The `/export-bundle` POST endpoint
requires document read access and returns `document.html` plus attachments in a ZIP, without
creating a revision. Input is bounded to 64 MiB, including up to 12 MiB for the snapshot.
UUID-prefixed filenames avoid collisions; links become encoded relative paths. Removed files
still referenced by the text are included. External dependencies are not automatically embedded.

## Migration and operations

```bash
# Read-only format inventory and sampled conversion diagnostics.
docker compose exec backend python -m app.memory.html_migration
# Development: DbAdmin actions and reconciliation without restart.
make sync-db
# Production: new application and convergence before availability.
make update
```

The actions are `app.memory.editorial_html`, `app.agent.editorial_html` and
`app.work.editorial_html`. They are triggered by their owned column deltas, process at most
500 objects per batch and remain deferred until their postconditions hold. Repeat synchronization
for larger inventories. Memory preserves immutable source revisions; `objective_legacy_source`
retains previous work item fields. Agent profiles are always HTML, without separate stored format
or legacy source columns. DbAdmin converts remaining profiles before removing these columns.
Invalid legacy links become
non-clickable with a warning and their original destination preserved in the source revision.
Unmigratable images remain explicit exceptions and prevent convergence of the affected action.

Agent/Goal projections have their own rebuild version. Embeddings remain asynchronous and their
fingerprint depends on visible text instead of HTML styles. Monitor `scanned`, `queued`, `current`;
conversion does not invoke an LLM. Stop old workers during this transition's production deployment.
A rollback must preserve the HTML reader, new writes and images. Use preserved sources for
targeted restoration, never to overwrite the entire store with an earlier snapshot.

## Verification

```bash
make tests ARGS='core/util/tests/test_rich_text.py app/memory/tests/test_editorial_html.py app/memory/tests/test_html_migration.py app/agent/tests/test_prompt_tree.py'
make tests-front-components ARGS='rich-text.spec.mjs galaris-links.spec.mjs memory.spec.mjs skills.spec.mjs'
make typecheck
make architecture-check
make project-context-check
```

Browser tests run real Tiptap/Quasar components with explicit mocked APIs. They complement
DB persistence, authorization, restoration and concurrency tests; they do not qualify an
external provider. Check small viewports, both themes, keyboard use and the reference corpus
before changing the content schema.

The end-to-end recipe is `make tests-e2e ARGS='editorial-html.spec.mjs'`: ephemeral PostgreSQL,
the real API and a compiled frontend. It checks all six categories, rejects an outdated client,
and verifies document persistence after table editing and reloading. Prompt unit tests exercise
simulated transports and Hermes; they do not claim to run a real external provider.

Tiptap replacement qualification uses `tiptap-preservation.spec.mjs`, the existing editing,
attachment, voice, history and export journeys, and
`make tests-e2e ARGS='editorial-html.spec.mjs document-apps.spec.mjs'` for Chromium,
Firefox and WebKit with real storage. Reports under `artifacts/` record executed results;
an older CKEditor qualification does not qualify the replacement editor.
Replacing the editor requires no rewrite of stored documents or revisions.

## Business object references

Work items, Goals, Topics, discussions, text rounds, voice calls and voice turns can be copied
from their context menus or detail views and pasted as titled links. The **Galaris link →
Galaris objects** picker also searches these objects. Native URIs and URLs from this
installation are normalized before insertion. The contextual toolbar offers the Link,
Card and Embed modes supported by the type. A left click selects a link or card; **Open** and
**Ctrl/Cmd+click** follow its target. In read-only or viewing mode, left-clicking a link or
card background opens its target; right-click remains native and contextual toolbars are absent. These references
open their detail modal with the reader's current rights, keeping the containing Document
in place.

Cards are portable HTML snapshots of essential metadata: title, Agent, date, state and
channel as applicable. Work, text-round and voice-turn cards never store a summary,
objective, transcript or response. Topic cards may include their description and keywords.
Saved state does not refresh automatically; the modal reads the current resource.
References neither create attachments nor grant access. The navigation identities
`galaris://topic/<uuid>`, `galaris://room/<uuid>` and `galaris://voice_session/<uuid>`
declare no new file-provider capabilities. See
[decision 0209](../../../project/decisions/0209-business-document-references.md).
