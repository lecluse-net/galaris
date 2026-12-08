<p align="right"><a href="../../../fr/architecture/flows/media-resources.md">Français</a> · <strong>English</strong></p>

# Media and Resource Flow

Document and discussion thumbnails share `core.preview.thumbnails`. Each canonical URL/URI
maps to one SHA-256 key and a lossless WebP file under
`GALARIS_THUMBNAIL_ROOT/<first 2 characters>/<next 2>/<hash>.webp`, with optional
page metadata in a JSON file under the same key. Legacy flat PNG thumbnails are converted
and relocated on read without overwriting a newer capture. Images fit within 320 × 320, preserving
aspect ratio and transparency without padding. HTML uses the shared browser renderer;
`.url` shortcuts reuse their target URL's thumbnail. Each domain checks access before
reading the cache. Deleting a shortcut does not delete its target's preview.

HTML files are ordinary attachments: their bytes, authorization, storage and downloads
follow the same contracts as other files. Thumbnails are WebP images in the shared cache.
Chat no longer reuploads their content to create a copy or an access ticket; attachment
and resource viewers all use the shared file renderer. Its fixed shells load the file
in an isolated frame without `allow-same-origin`; only the trusted rendering shells keep
the application origin. Their CSP permits interactive rendering without relaxing the app
policy. Server-side static shells retain no user content. Ingesting an HTML file neither
downloads its URL dependencies nor rewrites its content.
Document captures show the entire first page. `documents.thumbnail_id` names the single
current WebP file under
`documents/<first 2 document UUID characters>/<next 2>/<document UUID>/<thumbnail_id>.webp`.
No JSON sidecar or thumbnail history is retained. DbAdmin synchronization removes legacy
revision sidecars and captures; the next view regenerates them.

Office attachments use the isolated `core.document` worker in preview mode: LibreOffice
exports only the first page to PDF, then the worker rasterizes it without text extraction,
OCR or an LLM call. XLS, XLSX and ODS use the workbook’s first printed page without forcing
every sheet onto one page. The source stays intact. Conversion temporaries are removed
after generation, failure or cancellation; only the WebP enters the shared cache. This mode
limits input to 64 MiB, conversion to 90 seconds and the worker to 120 seconds after acquiring
one of the two slots shared with document analysis. Its checkpoints are separate from full
analysis checkpoints. Failures publish no cache and allow another attempt.

Backend PDF renders share a critical section across threads:
[PDFium forbids simultaneous calls](https://pypdfium2.readthedocs.io/en/stable/python_api.html#incompatibility-with-threading),
even for different documents. The section covers opening, rendering and explicit page/bitmap
closure. Browser captures can remain parallel; the conversion worker owns a separate isolated
process. Format, proportions and storage stay the same. The concurrency test in
`app/memory/tests/test_document_thumbnails.py` runs the real library in a child process
to detect a native crash without stopping the rest of the suite.

In the UI, message resource cards wait until they approach the viewport before loading
metadata. Their images and document thumbnails (chat and library) share a queue of two
concurrent loads, deferred until after the initial render. Leaving the visible area cancels
pending loads; context and session changes also invalidate late responses. Explicitly
opening a document bypasses this queue. For document thumbnails, the server checks access
and revision without reading the content or history again: the client already supplies the
print snapshot. The identifier incorporates the content and snapshot hashes to isolate
snapshots submitted by different readers. Mutations clear the pointer and file. Publication
rechecks access and the current version under row locks without creating a document revision.
A new capture replaces the old one; late responses cannot republish an obsolete version.

The graph displays the shared thumbnail bytes directly, without resizing or recompressing
them. Its cache counts the compressed bytes and an estimated RGBA decoded surface
(4 bytes per pixel). The visible budget is 128 or 256 images on desktop and 32 or 96 on
mobile, depending on client capabilities; the cache retains at most twice that number.

Chat and management avatar services keep blobs in memory for up to 60 seconds of reuse,
each limited to 64 entries and 16 MiB. Endpoints remain separate according to their access
rules; only simultaneous calls to the same endpoint and agent share a request. Network
reads join the secondary preview queue, while fresh cache hits return directly.
Local agent or avatar mutations invalidate affected entries in both services. Session
changes clear caches and reject late responses. Changes from another client become visible
on the next read after expiry. Failures are not retained between reads; no persistent browser
cache is used.

Each `getAvatarBlobUrl` caller still owns its object URL: revoking it cannot break another
screen. Chat bubbles share a URL while mounted. Cancelling one reader preserves the others;
the last cancellation aborts transport. Agent selections share only simultaneous reads,
partitioned by scope (`management`, `dialogue`, `teams`), with no retained result between openings.

Galaris separates a resource's canonical identity, its bounded transfer, and the strictly technical temporary files required by certain libraries.

## Nextcloud files

The WebDAV bridge preserves decoded names; the facade encodes each segment once when producing
a URI. Listing and search walk folders with `Depth: 1`, without depending on `Depth: infinity`.
Cursors are bound to the account, folder and traversal mode; search also binds the agent and
query. An entry fingerprint prevents silently continuing a page whose folder changed.
DAV metadata responses are limited to 8 MiB; one page visits at most 64 folders and 64 levels.
A collection whose response exceeds this limit produces an explicit error.

Creation and copying without replacement use `If-None-Match: *`. Replacements, edits and text
appends use a strong ETag and `If-Match`. `file_read` and `file_info` expose `etag`, which is
passed as `expected_etag` to mutations. Without an explicit token, an edit still protects its
own read-modify-write cycle. Reads intended for the model are bounded to 16 MB; edits are
bounded to 500,000 characters. Transfers retain their separate byte budget. A Nextcloud source
changed during a move to another provider is preserved: the result reports that only the copy
succeeded.

Generic Nextcloud operations neither delete nor relocate directories. Calls have finite
deadlines, interrupted downloads remove their temporary file, and mutations are not retried
automatically after an ambiguous network outcome. An OCS sharing response must confirm success
and supply a usable link before being reported successful. Text search reports skipped files
that are unreadable, binary or too large.

## Source search

`search_web` calls SearXNG through asynchronous HTTP with a client owned by the call:
network waits and cancellation do not block other conversations' event loop. The normalized
response retains useful sources alongside provider coverage limitations. Unavailable engines
or unreadable entries produce a degraded search while preserving partial results; they do not
establish that relevant sources do not exist. An invalid envelope, timeout or HTTP rejection
is a distinct search failure. Diagnostics copy neither queries, response bodies nor raw exceptions.

The query, result order and `SEARCH_DEFAULT_LANGUAGE` are preserved. Diagnostic language does
not implicitly change engine language. No lexical relevance filter is applied.
`SearchClient.search()` keeps its list for synchronous consumers; `search_response()` and
`asearch_response()` also expose coverage limitations. Browser includes `search_web` and the
`browser_*` tools, with individual function permissions. HTTPS file transport has its own policy.

## Browser sessions and tool authorization

Executor error codes are restricted to the public protocol. Invalid envelopes or unknown
codes become `executor_failed`, without copying external messages or signed URLs.
An expired session remains an explicit failure; its action is not replayed in a new
session. The agent may explicitly open a new navigation session.

Every native call rechecks the current authorization projection before its effect, even
when its MCP server predates a revocation. Reactivation permits an already mounted function
to run again; it does not implicitly mount new functions in the run.

## Incoming Attachment

```text
Canonical attachment
  → <service.code>://<room-locator-provider>/<attachment-uuid-local>
  → prompt and tools with this exact URI
  → bounded temporary materialization only if a consumer requires bytes
  → deletion of the temporary file
```

Input staging never changes the identity presented to the model. The internal harness may download an image or document into a temporary file in order to construct a multimodal input, but this path is neither addressable by the agent, nor durable, nor recorded in the Working
Set. Media not transmitted natively remains with the provider and is consumed through its URI.

Embedded Claude uses the shared media preparation for both current and historical messages.
Images and PDFs reach the model as native blocks when the model and budget allow them. Other
formats use the applicable preparation or analysis path. Prepared blocks are removed from
saved SDK transcripts. Deep starts again from canonical message references and rechecks
access before sending their contents.
Image analysis, transcription and video analysis keep their specialist model and purpose.
Their `LLMCall` belongs to the work item attempt, round or Deep submission that requested
preparation. Galaris verifies the lease again after waiting for provider capacity and
before dispatch.

`console://` exists only when a console is attached to the run and designates its home. Without a console, no local filesystem is announced: the agent can manipulate only resources from the current Messenger and file-share-compatible providers returned by
`file_schemes`. Creation then requires an explicit provider destination.

For Hermes, the bridge streams binaries over the `raw` channel of the generic harness manager to this agent's instance volume. It never uses `/api/files`, whose Hermes limit of 100 MiB is not part of the Galaris contract. Messaging-channel or media-domain limits still apply; the runtime's internal transport does not add a fixed limit.

## Outgoing Attachment

`MessengerFileTransport` resolves a room or direct recipient, then delegates to the
`Messenger`. An attachment search is bounded to recent history. Bridges that support large files override upload/download to stream the bytes.

For a conversational resend request, the model selects the attachment and destination, then
calls an authorized tool with its canonical reference. The transport checks access and size
before copying existing bytes without regeneration. No keyword shortcut triggers delivery or
blocks Work creation for a broader request.

In a work item, each produced file is registered with the exact URI of the provider that owns it.
A successful delivery preserves the source, the final artifact at the destination provider, and a receipt (tool, destination, and source). Messenger sending is an outgoing copy and never deletes the source. File labels and names remain untrusted data; only identifiers and references validated by the server are reinjected into subsequent steps.

## Resource URIs

Managed internal files use `file://<uuid>`, independent of their name and physical disk.
`core.storage` owns the registry and disk driver; File Sharing applies ownership or the
referring Document/Chat authorization. Historical attachment aliases keep their domain
access checks. The [verified migration](../../dev/file-storage.md) moves only internal
bytes and never opens an external provider.

For a staged copy, a source download failure precedes any upload and is reported to the harness
as a rejection with no destination effect. The agent can correct the source and continue.
Once uploading begins, or during direct streaming, an error retains an uncertain outcome and
prevents blind replay. The staging file is removed in either case.

The reference exchanged between tools, work items, and providers is canonical: `console://path`,
`galaris://processes/runs/<uuid>` for a read-only JSON run snapshot,
`galaris://processes/runs/<uuid>/data` for its variables and
`galaris://processes/runs/<uuid>/attachments/<file-uuid>` for managed run attachments,
`<code-tool>://room-provider/attachment-uuid`, `memory://uuid`, `document://uuid`,
`document://uuid/attachments/attachment-uuid`,
`galaris://process/workflow-id`, `galaris://skill/skill-code/SKILL.md`, `https://host/path`, or
`<code-tool>://locator`. `file_schemes`
and the other `file_*` functions belong to the built-in `file_sharing` Service, even for the
`galaris://` provider. `file_schemes` announces the effective capabilities, `file_write` writes complete UTF-8 or base64-encoded binary content, and `file_copy` streams between two schemes. Relative paths and former implicit local schemes are rejected: no implicit conversion chooses storage on behalf of the agent.
The `galaris://` provider exposes only name and text search; semantic search belongs to `memory://`. A copy from `galaris://`, `memory://`, or `document://`
uses the file's general binary limit rather than the limit for a single text write.

On `document://`, `file_search(mode="name")` filters titles and filenames under ACLs,
with SQL pagination and compact metadata without body excerpts or passages. Modes `text`
and `semantic` retain content search; `memory://` retains hybrid recall in every mode.
Name discovery does not load the embedding model.

AFFiNE images and attachments use `<tool-code>://<workspace-id>/<blob-key>`:
the key comes from the block's `sourceId`, and the workspace belongs to the source document.
The `<workspace-id>/blob/<blob-key>` and `<workspace-id>/blobs/<blob-key>` variants
are accepted; `blob/<blob-key>` alone does not identify a workspace.
The bridge checks remote access and metadata for `file_info` and rejects application HTML
returned with HTTP 200 instead of a blob. HTML files explicitly served as attachments
remain downloadable.

This HTTP transport belongs to the Galaris bridge and does not depend on the external
AFFiNE MCP server's lifecycle. Calls reuse cookies for ten minutes per AFFiNE instance
and credentials, in a cache limited to 128 sessions. Concurrent clients share their
login. HTTP 401 invalidates the session for the next explicit call, without replaying
a download or upload. Other failures retain their HTTP status in the tool diagnostic
without exposing the remote response body, so HTTP 429 remains identifiable as a rate limit.
A rate-limited login defers new authentication according to `Retry-After` in seconds
(60 seconds by default, at most ten minutes), without blocking waits or automatic replay.

A collection destination of `file_copy` or `file_move` preserves the source name. Provider metadata makes it possible to recognize an existing directory even when the caller omits the trailing `/`. A provider space such as an AFFiNE workspace or a Messenger room is likewise completed with the source name; `/` remains necessary to unambiguously declare a collection that does not yet exist. A move rejects, before copying, any source that the generic façade cannot delete, so as never to produce a partial move presented as a failure.

The preserved name is that of the source `ResourceDescriptor`, not necessarily the last segment of the locator: an attachment addressed by UUID thus retains its actual name. Specialized image, audio, and Messenger tools also receive canonical URIs. If they require a local path, they call `materialize_resource` into a bounded temporary file that they delete after the call. A `nextcloud://`, `console://`, HTTPS, Mail, or Messenger URI is therefore consumed directly. Outputs are written by `resource_create`/`resource_write`
and expose the canonical URI that was created or delivered.

`image_from_pdf` renders one physical PDF page as a faithful PNG without inference or OCR.
It materializes at most 64 MB of an authorized source, runs PDFium in a child process bounded
by time, memory and output size, then creates the image through `resource_create` at an explicit
destination. The whole page is retained at up to 144 dpi, with a 3000-pixel longest side.
The result includes source and derivative URIs, page, page count, dimensions and MIME.
The source is unchanged and existing destinations are never overwritten. Cancellation kills
and drains the worker before removing temporaries. The tool runs in a work item and checks the
Multimedia function grant and both resources' permissions. A Process requiring `image/*` receives the PNG URI,
never a renamed PDF.

In work items, File Sharing also exposes `file_to_pdf` for raster images (all frames,
up to 100), Office/OpenDocument and RTF, HTML/SVG/Markdown or UTF-8/UTF-16 text, CSV/TSV and
JSON/XML/YAML. Existing PDFs are validated and copied without reencoding. Native conversions
run in a bounded child-process group; Office exports reuse document preparation's converter
with macros disabled. HTML uses the isolated static Chromium renderer without scripts or
external resources. Output is validated as PDF before publication through `resource_create`,
returning source and derivative URIs, page count, size and warnings. Limits are 64 MB source/output,
8 MB text and 2000 pages; renderer limits still apply. Office PDFs reflect printable layout,
particularly for spreadsheets. Archives, audio/video, corrupt sources and unsupported formats
are rejected explicitly. Source and access rights remain intact; existing destinations are
never overwritten and cancellation drains converters before cleanup.

Descriptors distinguish `name`, the displayed source filename or title, from `entry_name`,
the navigation key within the canonical parent. `entry_name` is the final decoded URI segment:
the actual filename for a path provider, or the identifier for a document or attachment.
Distinct resources in the same parent therefore do not share a key because their source names
or titles match. This key depends on neither the listing page nor other visible resources.
Recursive listings retain the URI hierarchy rather than defining a flattened directory.
Copies and deliveries still preserve `name`, and operations use the complete canonical URI.
This distinction does not install a FUSE mount.

`console://` always designates the SSH user's home. The forms `~/path`, the absolute home path, and its form without a slash after URI parsing are rebased to this home; they are never concatenated a second time onto the root path. No virtual `main/` segment is added:
`console://mon_fichier` reads or writes exactly `~/mon_fichier`.
Agents manage only announced local storage: `console://` when available. Multimodal staging and specialized materializations remain server-side temporary files that are cleaned up, with no URI and no persistence after the call.

Filenames carry no identity. An attachment is resolved by its UUID in the authorized room; a document by its UUID and ACLs; an external provider by an active agent connection. HTTPS URLs are read-only and their network destination is revalidated on every redirect. `http://` is never downloaded.

A document's attachments form the collection
`document://<document-uuid>/attachments/`. `file_list`, `file_info`, `file_read`, and specialized tools that materialize a URI require read permission on the parent document. `file_create`, `file_copy` to this collection, and `file_delete` require write permission on it. A document attachment is immutable: replacing it consists of creating a new one and then, if necessary, deleting the old one. These mutations create no content revision of the document.

Chat and internal work items share native attachment preparation: current messages first, then recent
history, deduplicated by URI. Media stays with its original message; files from an assistant
message follow it immediately with explicit provenance. `app.file_share` rechecks access and
metadata on each new run. Temporary files disappear before inference, including on failure or
cancellation. Checkpoint resume reuses its multimodal history without adding duplicate files.

Admission intersects model `input_*` flags with transport formats. PNG/JPEG/WebP/GIF and PDF use
the SDK. WAV/MP3 audio attachments, and AIFF/AAC/OGG/FLAC/M4A on OpenRouter, are converted to
96 kbit/s MP3 before native delivery through Chat Completions. OpenRouter also accepts
MP4/MPEG/MOV/WebM video. Other video transports use a specialist text fallback.
Unknown formats and unavailable files remain explicit references. Hermes retains its
text/image transport and existing fallbacks.

When the model or transport cannot accept the media, preparation automatically supplies
an image description from the configured vision model, a transcript from a 96 kbit/s MP3 copy, or a specialist
video analysis. The conversation model stays unchanged. For PDFs and Office documents without
compatible file input, it supplies extracted/OCR text and at most eight rendered pages:
images when vision is available, otherwise textual descriptions from the vision specialist.
Incomplete visual coverage is explicit. Video analysis requires a video track and a duration
of at most twenty minutes.

Automatic preparation and `image_read`, `audio_transcribe`, `audio_listen`, and `video_read`
check Memory before running inference. Results are private to the agent and tied to the
canonical URI, the file's byte fingerprint, and the analysis parameters. The harness and
`image_read` share the default image description for the same language. Document preparation
can also reuse descriptions of rendered pages. Source access, including access to external
subtitles, is checked again on retrieval. `audio_transcribe` can export the same result to
a new destination. `video_read` can reuse the transcript when only the visual prompt changes.
When the video uses speech-to-text, both tools can reuse the same complete segments for the
same file and language.

The Multimedia `video_read` tool enriches analysis with spoken text: an explicitly supplied
SRT/WebVTT `subtitles_uri` (authorized canonical URI, at most 1 MB), then embedded text
subtitles, then isolated `app.audio` normalization and the Agent's STT model. Temporary files
and segments are removed after success, error or cancellation. Subtitle authorization denials
stop the call; unreadable tracks can fall back. Image subtitle tracks and burned-in captions
are not OCRed. The result preserves `analysis` and adds `transcript`: timestamped text,
provenance, language, status and warnings. Text is bounded to 120,000 characters with explicit
truncation. A quoted, untrusted-data excerpt is added within the specialist's existing
10,000-character prompt limit; `specialist_context_truncated` signals reduced coverage.
Without audio, without an STT model or after STT failure, visual analysis remains available
with an explicit status. The STT fallback has a five-minute total timeout and retains segments
already transcribed after a later failure. `cost` covers media analysis only; STT calls have
their own LLM accounting. This addition concerns the `video_read` tool; native attachment
preparation retains its existing contract.

During model discovery, an absent modality stays unknown until catalog enrichment. Chat defaults
must not fabricate image, file, audio or video refusals; explicit provider values take precedence.
The API exposes known modalities separately from booleans filled with response defaults.

Reading a catalog never changes configured models. In the model editor, “Refresh capabilities”
reloads metadata and previews differences. “Apply to form”, followed by saving the resource,
makes those choices effective. Unknown modalities keep their saved values. Prices, context limits
and other settings are preserved. Newly created models use the discovered capabilities directly.
No schema change or automatic migration is required.

`PYDANTIC_AI_BINARY_INPUT_MAX_BYTES` bounds the total unique native bytes per run (20,000,000 by
default), including media staged for specialist fallback. Non-document media transcripts are limited to 120,000
characters per run, prioritizing current messages. Oversized or inaccessible files,
unavailable fallback and empty analysis carry an explicit notice.
`image_read`, `audio_listen`, `video_read`, `audio_transcribe` and appropriate file
readers remain available with their existing effects, including image descriptions in Memory.
A URI alone is never treated as already observed content. Automatic STT is skipped only for
audio whose format and declared size qualify for native input. Preflight counting reserves an
approximate 4096 tokens per media item instead of counting base64 as prose; actual consumption
comes from the provider's reported usage.

PDF, Office and text documents are prepared before admission. The reader locally compares
their complete text and visual pages against the model's context capacity, after conversation,
static tools, output and a 20% margin. Unknown capacity uses a 32,000-token fallback.
A complete document is supplied when it fits; otherwise RAG selects cited passages within
an input budget shared between files. No LLM decides this routing. Configured embeddings
complement lexical ranking; failure retains lexical retrieval with a warning. Selected
passages are not exhaustive evidence. `document_analyze` retains resumable full traversal
and visual analysis.

`app.llm` owns ranking and `app.file_share` enforces the exact URI's permissions.
For managed files, `core.storage.file_derivatives` stores a replaceable passage/vector index
tied to the immutable source and embedding generation. A short independent transaction
publishes this cache without committing its caller's business changes. Reference retirement
purges the index in the same transaction. A shared source lock prevents publication after
deletion; rollback preserves the previous index. Remote files without a storage identity
and inline gateway inputs use request-local indexes. Preparation workspaces follow source
retirement through a composition-bound cleanup port. Active conversion is cancelled and
drained before deletion; short source-locked registration prevents late workspace creation.
Cleanup callbacks run no SQL. Cache eviction on rollback is rebuildable. Immutable reads
reuse the manifest after checking access, metadata and the file fingerprint (size, inode,
device and modification/change timestamps). Changed fingerprints and remote sources require
fresh materialization. Prepared text stays in RAM only during a read; disk cache is bounded
by seven days, 2 GiB and 256 entries per agent. See decision 0261.

`file_search` also accepts an exact documentary file URI with `mode="semantic"` or
`mode="text"`, allowing follow-up questions without attaching the source again.
One result represents the file and its structured passages (physical page, character
offsets and text), within a 1,800-token budget before the JSON envelope. Lexical
search makes no embedding calls and does not replace the vector index. Collection
searches and Document/Memory/Data body searches retain their existing contracts.
`file_info` advertises `content_search` for managed documentary files, and automatic
RAG inputs explain how to query their source URI again. Access is rechecked after
retrieval; a shared index grants no permission. These paths create no memories.
Application composition binds the reader port, without a File Sharing business
dependency on the LLM domain. Removing a current attachment retains its source for
revisions; deleting the owning Document retires these references and purges its index.

Semantic ranking filters candidates below cosine 0.5; lexical matches remain independently
eligible. Rank alone is not relevance or answer evidence. A `file_read` base64 result does
not prove decoded text or exhaustive coverage. Confirmed external deletion retains
`state=deleted` if extraction cleanup fails, with `indexing_status=failed`, so callers
are not encouraged to replay the source mutation.

In history, an attachment remains nested in the message that transported it and exposes its URI constructed with the exact Service code, the room's provider locator, and the file's local UUID. The projection provided to runtimes prefixes the message with its posting timestamp, sender, and human or AI nature; this rule applies to conversational executions, work items, and audio-turn history. Messenger and file-share are capabilities and create no schemes. File-only messages are not eliminated by session or runtime projections.

Internal resources attached from a Chat composer are stored in the message's
`resource_uris` metadata and exposed separately from its text. Publication checks the
human's privileges and the receiving agent's access to each canonical URI without
copying bytes. `WorkMessage` snapshots retain these structured references for media
preparation alongside their presence in `conversation_text`.
Previews allow these explicit references, including inbound
ones, without granting access to private links merely typed into the text.

Shared instructions for Work, text and voice executors explain direct URI use with compatible
tools without waiting for a skill to load. A `console://` URI addresses the connected SSH home,
not the Harness filesystem. A `/files` interface route is not a public download URL.
Work objective preparation must not turn “open/read this file” into mandatory browser rendering,
a screenshot or a local copy unless the user explicitly requested that method or deliverable.

## Voice Notes

The common normalization:

1. verifies the source size;
2. requires an audio track;
3. limits the duration both by metadata and by the number of decoded samples;
4. transcodes to mono 48 kHz OGG/Opus;
5. verifies the output size;
6. always deletes the temporary file.

The common size limit comes from `MESSENGER_CONTENT_MAX_MB`, expressed in decimal megabytes
(1 MB = 1,000,000 bytes), is 1,000 MB by default, and cannot exceed this value. It applies to attachments as well as voice notes. The duration
of voice notes remains bounded separately, in minutes, by
`MESSENGER_VOICE_MAX_DURATION_MINUTES`.

## Security Invariants

- Reject `..`, injected separators, and paths escaping the root.
- Bound size, duration, history, and the number of listed entries.
- Do not infer security from a file extension alone.
- Do not log secrets or binary content.
- Clean up temporary files in a `finally` block or after a stream failure.
- Test isolation between two agents and symbolic links/path traversal.

Entry points: `back/app/file_share/resource_uri.py`, `resource_service.py`,
`messenger_transport.py`, and `back/app/messenger/media.py`.
