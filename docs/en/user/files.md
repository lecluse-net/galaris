<p align="right"><a href="../../fr/user/files.md">Français</a> · <strong>English</strong></p>

# Browse files

## Choose an account and share files

In **Knowledge → Files**, choose a personal account, a location shared with you
or an agent. **Switch account** returns to the picker. To add a Nextcloud or
SMB account, open [Connections](services.md) under **Services & connections**.

Open a folder to browse it or a file to download it. Use the breadcrumbs to
return to accessible folders. With write access you can rename an item in a
writable folder and delete a file after confirmation.

On your account, use the sharing icon for the open folder or an individual row.
Select users, agents or teams and grant read or write access. Sharing a folder
includes its contents and subfolders. A single shared file appears directly
under **Shared with me**. Recipients can retain access through their team or a
parent folder after a direct grant is revoked. Shares stay at the original path
after a rename. Remove them before reusing that path.

<a id="browse-files"></a>
## Open a location and find a file

In **Knowledge → Files**, click an agent card to open their browser. Use the selector
to change agents without clearing the current selection. The counter to its right shows
the items loaded in the current directory. The tree presents the known schemes of
their virtual filesystem: SSH console, documents, Galaris resources and
connected providers. It respects the agents you can manage and each resource’s own
access rules.

When no location is selected, the central grid displays available schemes as folders.
Click one to open its root, then a directory in the tree or the central grid. Use the breadcrumbs
or parent directory button to go back up. Files have a thumbnail when their format
can be rendered and an icon otherwise. Click a file to preview it, or a Document,
Work, Dataset or conversation to open its existing domain view. Formats without an
integrated viewer are downloaded.

On mobile, **Show locations**, next to the breadcrumbs, reveals the tree.
Navigate using locations, directories and breadcrumbs. Providers without a
continuation cursor report that limitation; open an available
subdirectory to continue.

Your browser's **Back** and **Forward** buttons restore previously visited Agents,
locations and directories. Breadcrumbs and the parent-directory button use the same
history. The URL retains the current Agent and location, so copying it or reloading
the page restores them subject to your access rights. Navigation inside the attachment
picker remains local to its dialog.
If an open Dataset contains an unsaved draft, browser traversal asks for confirmation
before closing it; cancelling preserves both the draft and the current location.

Subdirectories appear as the listing loads. All file pages load automatically, then
the files appear and thumbnails load near the visible area. The tree shows only
the subdirectories received so far. After an error, **Retry** continues loading while preserving
the files already displayed. **Refresh** rereads the current directory. Changing
agents closes previews and immediately removes the previous agent’s files.

Schemes open as accordion sections without arrows. The tree contains only visible
directories. Status messages and errors appear in the central file area; errors
and their **Retry** button are highlighted in red. Hidden files and directories
whose names start with a dot are omitted. Only schemes that can list files at their
root are displayed. Other schemes remain accessible through their URIs.

**Files** requires `FILE_ACCESS` or `FILE_EDIT`; the latter also permits file mutations.
Documents, Datasets and memories retain their own privileges: Files access does not open
them, and reading an attachment through its domain does not require global Files access.
Agent scopes and resource ACLs still apply. **Preferences → Files** (`/params/files`)
groups file indexing: select an agent to inspect traversals, start or cancel indexing,
and retry repairs. This page separately requires `FILE_INDEX_ACCESS` or `FILE_INDEX_RUN`;
the latter allows actions. Neither file browsing nor Dream access is required.

On a Samba or Nextcloud connection in recursive mode, start a traversal
of the desired folder. The request waits while Dream is disabled or other
activity prevents it from starting. Dream saves progress in pages of up to
500 entries. A partial result means a limit prevented a full traversal.
Previously saved pages remain available. If you cancel the traversal, Dream
discards the result of any read still in progress.

When a remote listing is incomplete or access is denied, files missing from the
response stay in the index. An index entry grants no read access. Cancelling the
same traversal twice preserves the first result.

On a Samba share, if the new folder name is already taken, choose another name
and try again. After a successful rename, indexed files keep their identity
when the catalogue updates their paths.

<a id="file-actions"></a>
## Preview, rename or delete a file

While an internal file preview (`file://`) is open, Files checks access again
when you return to the tab, when the connection resumes and every minute
while the tab is visible. A sharing notification can trigger an earlier check.
The preview closes if the server confirms that access has ended. Another
active share can preserve access. Previously downloaded copies remain on
your device.

Right-click a file or directory to open its context menu, or use **Shift+F10** while
the item has focus. On mobile, a long press opens this menu; icons are smaller and
the **⋮** button is hidden. On desktop, this button provides the same actions in the grid.
**Rename** and **Delete** appear according to your edit access and the
provider's capabilities. SSH console, Nextcloud and Samba directories support both
actions; their roots remain protected.

For a Git repository under `console://`, the context menu also offers **Open in the code editor**
with the `CODE_ACCESS` privilege. Checkouts and worktrees are detected when the menu opens.
Use the folder's menu or right-click the file area inside an open repository.
Clicking rechecks repository access and opens the editor without creating a conversation.
Closing and reopening the editor preserves unsaved buffers in the browser.

To rename an item, enter its complete name, including the extension for a file, then
confirm. Content is preserved and existing items are never overwritten. Internal files
and attachments retain their URI; external files and directories change their path.
An error preserves your draft for retry. Internal filenames are shared across domain
views, previews and downloads.

Deletion requires confirmation and includes all contents when deleting a directory.
Only the Agent's independent internal files can be deleted from `file://`; attachments
owned by a domain retain that domain's deletion rules. Business snapshots and read-only
sources do not offer mutations. The grid and tree refresh after an action. Deleting the
open directory returns to its parent. If deletion fails partway through, refresh to
inspect the remaining entries before retrying.

Videos from Samba, Nextcloud/WebDAV, AFFiNE, the SSH console and internal files play
progressively, without waiting for a complete download. The player can request a
different portion when seeking; the 512 MiB downloaded-preview limit does not apply
to this path. Your browser must support the format and codecs. Public HTTPS links
also use this playback when their size is known; if the remote server ignores byte
ranges, seeking may require rereading preceding bytes. Other providers keep their
usual preview.

<a id="agent-locations"></a>
## Find the agent’s documents, contacts and other resources

The `file://` root contains independent internal files owned by the selected agent
and attachments they can access. Each file appears once, even when it has several
references. Attachments retain their owning domain’s permissions; revoked access
takes effect on the next load. The console appears only when the agent
has an active SSH connection and stays inside its home directory. This page adds
no permissions and creates no persistent file copies.

In **Documents** (`document://`), folders appear directly at the root alongside files that
are not classified in any accessible folder. Opening a folder shows its subfolders and
files, without mixing in files from deeper folders. A file classified in several folders
appears in each of them with the same URL. Breadcrumbs follow folder names, including
when opening a direct link. Folders become visible as soon as their branch contains a readable
document, even without explicitly sharing the folder. All users' classifications are included;
other files retain their own access rules.

Text and Data documents share this location. Text documents display a thumbnail and Data
documents their dedicated icon. Files no longer shows a separate `data://` location;
existing `data://…` URIs remain usable.

Under **Galaris → Goals**, click a Goal to open its dialog directly. Cycles are not
displayed in Files listings or search; view them from the Goal. Goals without cycles
remain accessible.

Under **Galaris → Contacts**, browse the selected agent's private address book.
Each entry uses the contact's name. Clicking opens its usual dialog: `CONTACT_EDIT` lets you
edit the name, phone numbers and postal addresses; `CONTACT_ACCESS` displays the same fields
read-only. Search matches names and coordinates.
This requires `CONTACT_ACCESS` or `CONTACT_EDIT` in addition to Files access.
In a Text document, **Galaris link** lets you select this contact from the same browser and
insert its dedicated card. An existing Contact link can also become a card through **Show card**
in its context menu. Clicking the card opens the same dialog. The document stores the name and
URI; coordinates are loaded with the reader's rights rather than copied into its content.
Sharing the document does not share the address book.
Agents discover their contacts with `file_list` or `file_search` under `galaris://contact/`.
The `galaris://contact/<uuid>` URIs support reading, exporting and editing through the owning
agent's File Sharing tools. After `file_read` or `file_info`, pass the returned `etag` as
`expected_etag` to `file_write` or `file_edit`. The JSON can change `display_name` and
`coordinates` (phone numbers and postal addresses). Omitted fields and lists are preserved;
supplied lists replace the existing lists, and empty lists clear them. A stale version is rejected:
read the contact again before retrying. Identities, metadata and other agents' directories
remain protected.
Every contact read, through its URI or Memory, produces JSON from the current
directory entry; memories keep no copy of its content.

Under **Galaris → Skills**, click a generic or personal skill to open its reading dialog,
with `SKILL.md` displayed first. Its files remain available inside the dialog. Generic
skills are grouped into virtual folders named after their category; **Uncategorized**
contains skills without a category. Only categories containing accessible skills appear.
Grouping moves no files and preserves skill links after renaming or reclassification.
**Personal skills** retains owner folders showing each agent's first and last name.
The attachment picker still lets you browse the skill's files.

Under **Galaris → Code repositories**, click a repository path to open the code editor.
This requires `CODE_ACCESS` and the repository's own access rights. Closing the dialog
hides the editor; reopening it preserves unsaved files.

<a id="browse-mail"></a>
## Read an email or retrieve its attachment

An agent can have several mailboxes at the same provider: create several connections to the
same Mail-enabled Service, with separate addresses and credentials. The provider browser lists
accounts separately when several mailboxes are active.

In **Mail**, IMAP folders follow the connected agent’s mailbox hierarchy, including parent folders
without messages. Open a folder to see its subfolders and messages, newest first. The list loads
50 entries at a time as you scroll and shows the subject, sender, date and read/unread state.
Click a message to read its headers and text; **Read more** loads the next page of long messages.
Attachments can be previewed or downloaded from the reader, and the message menu downloads
the original `.eml`.

Browsing requires `MAIL_ACCESS` or `MAIL_EDIT` in addition to Files access and respects the
managed-agent scope. It does not mark messages as read, create a work item or authorize agent
processing. Users can browse Sent, Archive and Trash folders. HTML emails appear as text,
without executing their content or loading remote images. Mail search and IMAP mutations
are not offered in this browser.

`INBOX` messages that the agent is authorized to process become searchable in **Memory** after
Dream indexes them. Results remain linked to the original Mail account. Attachment names are
searchable as soon as the catalogue records them. Dream media settings control attachment
content analysis.

The Mail **Allowed mail folders** (`allowed_mailboxes`) parameter also applies to browsing
and downloads: only listed folders can be accessed. A parent may appear to reach an allowed
subfolder without exposing its own messages. An empty list allows all folders.

To see whether an incoming email started a work item or track an outgoing email awaiting approval, open the [Mail journal](work.md#mail-journal).

## Search indexed resources

An agent searching `memory://` can find a personal memory or a passage from a
Document, a documentary file, an admitted email or a completed business Work.
Each result follows the source's current access rules. Email follows the mailbox
permissions and the message's processing admission. Readers of a shared Document
can use the same analysis.
Ranking compares memories and resources using exact references, the requested type
of document and passages that answer the query.

A question such as “When is invoice FCT-714 due?” finds the due date passage even
when the reference is in the title or another passage of the source. Searches for
amounts and due dates verify the exact reference and report insufficient evidence
when accessible resources contain no matching passage.

“Last week” filters the search from Monday through Sunday in Galaris’s configured
time zone. Results include the source or event date and the search period. An
explicit title date, an email date, or a memory’s complete calendar anchor can
provide the date. A title such as “Annual review 2021” identifies the period
covered. Adding or reindexing it in 2026 leaves it available as a historical source.
“Recent” covers the last 30 days, including today.

Each text turn that prepares a response with Memory ranks memories and shared
index excerpts together for the eight default recall slots. General documents remain available when
the interlocutor is unknown. For “my latest blood test” or “my invoice,” search
requires an explicit link between the subject of the document and the current
contact. A name or the recipient role alone provides insufficient evidence.
The search enforces read permissions before selecting excerpts.

For an indexed source, `file_info` includes keywords, a summary and a Topic when
available. A Document's edited summary takes priority. A quote, invoice and delivery
note can appear as related pieces if the sources provide the same order reference
and issuer, and the agent can read each piece. Exact `file_search` queries can cite
passages from the current content.

When deletion is confirmed, or indexing detects that an external file has disappeared,
its linked Memory item is deleted with its content and indexes if no other resource
URI remains. An outage or access denial does not trigger erasure. An item shared
between multiple locations is retained until its last location disappears.

## Convert a file to PDF

Ask the agent to convert a readable file to PDF. Its `file_to_pdf` tool accepts PNG/JPEG/WebP/
GIF/TIFF/BMP images, Word/Excel/PowerPoint, OpenDocument, RTF, HTML, SVG, Markdown and text
content, including CSV, JSON and XML. From Chat, a conversion request runs in a work item with
access to `file_to_pdf`. The tool creates a file with its own URI without a generation model
or console. The original stays intact and existing destinations are never overwritten.

Multipage images retain all frames, up to 100. Office files follow printable layout; hidden
or non-printing cells may therefore be absent. HTML is rendered without scripts or external
resources. The agent receives conversion warnings. Source/output are limited to 64 MB, text to
8 MB and PDF output to 2000 pages; renderer limits still apply. Archives, audio, video,
unsupported formats and corrupt files are rejected explicitly.

## Large documents supplied to an agent

When reading a Galaris HTML document with `file_read`, the agent continues at
`next_offset` on the same revision. If a work item keeps rereading a page, the harness supplies
the exact cursor. A stop for repeated reads shows that continuation point in the work item.

In automatic mode, Galaris locally estimates whether the complete document fits the
selected model's context after the conversation, tools and output reserve. A document
that fits is supplied completely; otherwise RAG searches its extracted text and supplies
selected passages with source pages and positions. No LLM call makes this decision.
Unknown model capacity uses a conservative 32,000-token fallback.

Retrieval combines words and embeddings when an embedding model is configured.
If embeddings are unavailable, lexical retrieval remains available with an explicit
notice. For full coverage of the pages or their figures, request analysis in a work item with
access to `document_analyze`. The analysis reports pages without extractable text.

The agent can ask further questions about the same file with
`file_search(uri="file://…", query="specific question", mode="semantic")`, or use the
exact URI of a Document attachment or a readable remote file. A public HTTPS URL ending
in `/` can also identify a specific page. Each query rechecks
current access and reuses the available index, returning selected passages with
source pages and positions. `mode="text"` searches lexically without embedding calls.
Managed documentary file metadata advertises this capability to the agent. These
queries create neither personal memories nor a copy of the file in Galaris Memory.

A Galaris-managed uploaded file's RAG index follows its access rules and lifetime.
Deleting the file purges its indexed passages and vectors; an ongoing indexing job
cannot recreate them after deletion. Removing a reference also purges this cache;
another still-authorized reference may rebuild it. Remote files and inline gateway
file inputs without a Galaris storage identity use request-local indexes.

Temporary extractions follow source deletion too; an active conversion is stopped
before its files are removed. Subsequent questions on managed immutable files reuse
preparation without rereading all source bytes, after rechecking access and file identity.
Remote sources without an immutable identity are still reread to avoid stale content.

Semantically distant passages are excluded. Results remain contextual evidence:
retrieving nothing does not prove that the information is absent from the document.
Receiving base64 PDF bytes does not establish decoded text or complete page reading.

## Agent photos

An agent can read another agent's photo when its profile is accessible in the shared directory.
`agent_list` and `agent_get` expose its `avatar_uri` when a photo exists:
`galaris://agent/<id>/avatar`. This resource follows the profile's read access without
granting dialogue or administration rights.

To view or analyze the photo, pass this URI directly to `image_read(file=…)`.
The agent can reuse its description from Memory in a later exchange. Audio and video tools
also reuse results when the file and parameters match and the agent still has source access.
`file_info` provides the image type and size; `file_read` returns small images as base64,
and `file_copy` copies them to an authorized destination. Replacing the photo keeps the
same URI, which always serves the current image. Without a photo, or after the agent is
deleted, the resource is unavailable. These reads do not create Documents.
