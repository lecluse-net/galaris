<p align="right"><a href="../../../fr/architecture/flows/mail.md">Français</a> · <strong>English</strong></p>

# Mail IMAP/SMTP Protocol Flow

The `bridge.mail` adapts an external mailbox to Galaris's Service and Messenger contracts.
A custom provider Service selects `imap_smtp.mail` in `capabilities`, enables `mail_config`,
and can combine different capabilities, each using a single protocol. Mail is no
longer a built-in Service. The agent invokes MCP functions scoped to an active provider connection;
`service_code` explicitly selects the connection when several providers are active.
Authorization and execution use that same connection; ambiguous or foreign selections are rejected. The
canonical listener also polls INBOX, journals headers and admits authorized emails as
dedicated work items after the `mail_process` gate.

The single **IMAP & SMTP** entry has two sections. `mail_config.settings` stores servers and
fixed settings; `mail_config.param_map` references standard connection parameters for the
email address, usernames, passwords, folders and approver. Both authentications may share
`login` and `password` or use different parameters. Enabling the protocol creates no parameters.
Empty legacy configurations retain existing global and local values.

An agent may create several connections to the same Mail Service, for example two mailboxes
at one provider. Each connection retains its own parameters, secrets, folder restrictions,
permissions and polling cursors. MCP calls use `service_code` and, for several mailboxes at one provider, `account_email`.
An ambiguous selection fails before the provider is called. Other Services retain one connection per agent.
Removing the Mail protocol requires removing additional connections for the same agent first.
The MCP `services_list` catalogue presents each account's address, `service_code` and authorized
functions. The Galaris system skill and MCP parameter descriptions explain account selection
and keeping message references with their source account.

New attachment URIs include `account/<connection_id>/` after the provider scheme (and after
`mail/` when file sharing also exists). The browser lists accounts separately when several
mailboxes are active. Legacy URIs without an account remain usable when a single connection
can be selected; they never choose an arbitrary mailbox among multiple accounts.

```text
Agent / Work
   → mail_* MCP functions
   → effective parameters: connection override, otherwise the Service's global value
   → agent's active Mail connection
   ├── IMAP TLS/STARTTLS: folders, search, read, flags, move, trash
   ├── SMTP TLS/STARTTLS: send, reply, forward
   ├── mail_outbound_deliveries: MIME content + envelope + validation + durable outcome
   ├── app.messenger → Memory: one private contact per observed account
   └── app.file_share: read-only <service.code>:// resources

Active Mail connection
   → IMAP polling every poll_interval_s
   → durable UIDVALIDITY + UID cursor in app.messenger
   → durable header-only Mail receipt before cursor advancement
   → mail_process: function policy, exact Contacts and consent where required
   → canonical Messenger journal and deduplication
   → dedicated Work requesting mail_get for the opaque reference
```

## Webmail synchronization

Only an interactive inbox visit with full access enables synchronization.
Visible tabs renew a shared IMAP IDLE listener every 30 seconds. Each server
allows four listeners. It uses EXAMINE, groups events and notifies authorized
readers over WebSocket. A checkpoint binds the page, its contents and the
listener generation. An unchanged page younger than five minutes avoids an
IMAP check and recount. Without IDLE the periodic check queries the provider.
A 75-second lease checked every 15 seconds releases unused listeners.

The `mail_sync_targets` table stores one deadline per visited connection.
One job at a time refreshes the first 50 messages with previews. It checks
privileges, ownership and configuration before and after IMAP. Loss of access
removes the target. Provider failures slow retries. This is separate from
agent polling and never creates a receipt.

## Reception and polling

Inbound processing is restricted to the exact `INBOX` folder (case insensitive), excluding
subfolders. Searches in other folders return their results without recording reception entries.
Receipt creation, authorization, body reads and attachment downloads enforce this boundary
before accessing content. It also applies to historical receipts and consent recovery: a receipt
outside INBOX cannot trigger a work item, even if previously authorized.

`poll_interval_minutes` references an integer connection parameter from 1 to 1,440 minutes.
Polling defaults to 10 minutes. An existing seconds setting remains the fallback for connections
without an effective value in minutes. The parameter follows the usual global and
local inheritance. The first activation establishes a baseline on `UIDNEXT` without turning
the history already present into work items. Subsequent UIDs are processed in ascending order, in
batches capped at 50.

The cursor persists `UIDVALIDITY + UID` in `messenger_listener_state`. A change in
`UIDVALIDITY` establishes a new baseline instead of replaying a reconstructed mailbox. Each email
is first journaled by `app.messenger`, then directly admitted as a work item; it does not pass through
the short conversational controller. The work item does not automatically deliver its terminal text
to the sender: any reply or mutation requires an explicit call to `mail_reply`,
`mail_send`, `mail_move`, `mail_set_flags`, or `mail_trash`.

## Identity and inbound content

`mail_process` has a prepared authorization boundary. Its software default accepts senders
already in this agent's Contacts and asks for unknown senders. Explicit On request asks for
everyone; Active accepts all and Blocked rejects processing. Display names or another agent's
contacts confer no trust. Bodies and attachments stay on IMAP before consent; denial adds
no contact and admits no Work. Recovery uses the same receipt and rechecks connection,
configuration and identity. Processing consent never authorizes SMTP sending. Private Chat
and Permissions share common decisions.
See [0221](../../../../_bmad-output/decisions/0221-mail-inbound-consent-and-journal.md).

## Indexing authorized messages

The first body page read after authorization and its attachment references enter the agent's
private catalogue. Dream indexes the available text (up to 50,000 characters) without generative AI.
Attachment names are searchable as soon as they are catalogued. Attachment content analysis follows
Dream's media settings. Each entry is tied to the exact Service, IMAP account, message and
authorization generation. Search checks the current permission and verifies that the message is
still in `INBOX`. **File indexing** controls this behaviour per connection. Mailbox history is
not crawled automatically.

The MCP `mail_search` schema exposes `has_attachments=true` to require an attachment,
and omission or `null` to disable this filter. `false` is rejected before IMAP: the bridge
does not advertise a search without attachments that it cannot perform within bounds.
`mail_set_flags` requires `seen` or `flagged` before requesting consent; `false` clears
the corresponding flag. An empty call creates neither a human wait nor an uncertain effect.

A message reference opaquely encodes the `mailbox + UIDVALIDITY + UID` tuple. The
bridge rejects the reference when `UIDVALIDITY` has changed, so it can never act on another
message after a mailbox reconstruction. Bodies are paginated in the MCP response, the RFC822
size is checked before the complete download, and the number of MIME parts is capped.
The content of an email remains marked as external and untrusted; it never constitutes a
system instruction for the agent.

After journaling, the human sender is projected into Memory with the canonical identity
`(mail, normalized address)`. The MIME display name is preserved when present. The projection's
unique constraint makes observation idempotent, including when two messages from the same
account arrive concurrently.

An attachment receives a URI
`mail://attachment/<message-ref>/<part-id>/<filename>`. The two opaque identifiers are
authoritative; the name is descriptive only. The `file_*` facade allows `info`, `list`, `read`,
and `copy`, but rejects create, write, move, and delete.

## Sending and AI transparency

`mail_send`, `mail_reply`, and `mail_forward` require an idempotency key. The corresponding
row is created before any submission with the agent, sender, recipients, subject, bodies,
attachment metadata, and final MIME message. It therefore remains accessible after a
connection is deleted; the raw MIME required for deferred validation is never exposed
through the administration API. The row is locked before submission: a concurrent call sees
the `submitting` state instead of launching a second SMTP submission. A disconnection with an
unknown outcome produces `uncertain` and is not blindly replayed; the bridge only attempts
reconciliation by `Message-ID` in Sent.

New MCP calls use Enabled/Disabled/Ask modes and the common authorization journal. The final
MIME and attachments are prepared before asking; after agreement, only those persisted bytes
are submitted. Only the designated Mail approver may answer. The Mail row references this
authorization through `authorization_id`. The Mail journal projects its pending state and
decision: accepting or rejecting there calls `app.services.answer_action`, like the conversation
choice. Approval wakes the original caller; the journal does not submit the message to SMTP
itself. Its receipt distinguishes a recorded approval from an actual SMTP acceptance.
The SMTP journal still handles duplicates and unknown outcomes. Repeating the same decision
has no additional effect; an opposite or expired decision is rejected.

DbAdmin links previously prepared rows to their common authorization in bounded pages,
checking the agent and connection. This repair preserves MIME bytes and transport state;
it neither decides requests nor triggers sends.

For historical requests created with `approval_required`, the first claim transitions to
`pending_approval` and immediately returns this receipt to the agent without contacting SMTP.
The effective `approver_user_id` is fixed on the row: only that authenticated USER, with access
to the connections, can approve or reject the message. An approval locks the row and then sends
exactly the persisted MIME; a rejection is terminal and preserves the optional reason. A later
change to the connection policy does not affect an email already awaiting approval.

Each historical pending email also produces a `mail_approval` choice in a private internal Chat conversation
with that approver. The request shows To/Cc/Bcc recipients, the subject, each body preview limited
to 6,000 characters, and attachment metadata; the Mail journal retains the full content.
**Allow sending** and **Reject** call the same domain operations as the journal. Identity,
active user status, `MAIL_EDIT`, `PERMISSION_DECIDE`, and agent management scope are checked before notification
and again when deciding. Approval applies to the prepared MIME, never to future emails.

A failed notification leaves the email pending. A job in the existing scheduler retries bounded
batches using a durable lease and a per-email interaction key. Captured answers can be replayed
after interruption; reloading the Mail state under a lock prevents a second SMTP submission.
A journal decision expires an unanswered choice. After seven days the Chat choice expires without
sending or rejecting the email automatically; the approver can still decide from the journal.

The server always appends, after the content provided by the model, the following signature in the
text part and its HTML equivalent:

```text
---
Ce message a été envoyé par un agent d'intelligence artificielle via Galaris.
```

This signature is neither a connection parameter nor an MCP argument, so an agent cannot disable
it. `Bcc` is passed to the SMTP envelope without being written to the MIME headers.

After SMTP acceptance, the bridge archives the exact durable MIME through IMAP in the
configured or advertised Sent mailbox. It first searches for its `Message-ID`: a provider
copy or an earlier APPEND whose response was lost is not duplicated. Replays are serialized
through the durable delivery row. Archive failure remains explicit in the receipt detail,
preserves `sent`, and never resubmits to SMTP; replaying the same idempotency key and content
can repair only the Sent copy.

A durably `sent` submission also projects each distinct recipient from `To`, `Cc`, and
`Bcc` as a private contact. An idempotent replay refreshes this projection without creating a
duplicate; an `error` or `uncertain` send creates no contact. Two different addresses remain two
items, even if their display name is identical. Dream may later link them to the same individual
through non-destructive links, without merging or rewriting the source identities.

When `mail_send`, `file_search`, and `file_read` are all authorized, the Service registry
automatically asks the agent to search `memory://` if the recipient is provided only by name.
An address explicitly provided in the request is used as provided after validation. The agent
never guesses an address: zero or multiple matches trigger a request for clarification. The two
read functions remain within the scope of a scheduled Work that exposes `mail_send`.

## Configuration and security

`allowed_mailboxes` restricts IMAP access to exact names. The connection editor loads folders
through `GET /mail/connections/{id}/mailboxes` and presents checkboxes. This administrative
discovery requires a web session, `CONNECTION_EDIT` and the agent's management scope; it includes
excluded folders for selection without reading any messages. Labels decode IMAP UTF-7 while
stored values retain exact server names. The editor saves a JSON array to preserve commas in
names; legacy comma-separated lists remain supported. Missing, empty or `[]` allows all folders.
The editor rejects a restricted selection with no checked folders. List each subfolder
explicitly; only `INBOX` is case-insensitive. This setting follows global/local overrides
and forced values. Excluded folders are hidden from discovery; searches, reads, MIME exports,
attachments, flags and moves (both source and destination) are denied, including old references.
Navigation can retain a structural parent to reach an allowed subfolder without granting access
to the parent's messages. Excluding `INBOX` suspends polling and receipt resumption; historical
receipts cannot bypass the restriction, even after consent. This list does not extend inbound
processing beyond `INBOX`. SMTP sending remains available, but IMAP verification and archiving
in Sent require that folder to be allowed; failures remain explicit in the receipt without
replaying SMTP.

The connection accepts only the mailbox address and a password shared by IMAP and SMTP.
The address also serves as the identifier with both servers. Hosts, ports, security, timeouts,
and the polling interval are configurable globally on the Service; attachment limits are expressed
there in MB and then converted to bytes at the bridge boundary. A connection can customize them
unless a value is imposed. All `password` parameters, global or local, remain encrypted
at rest. Only implicit TLS and STARTTLS with certificate validation are accepted. The form
allows IMAP and SMTP to be tested after registration. `approver_user_id` follows the global/local
override cascade. Function modes replace `approval_required`: DbAdmin converts old opt-ins
to Ask without enabling blocked functions. An active policy without an active USER is rejected
before the mail is created. The Service is not auto-connected and remains absent from an agent's
catalog until an administrator has created and activated its connection.

Scheduling or cancelling a draft publishes `mail_schedule.wake` when the
transaction commits. The signal carries no message data. The server reads
up to twenty identifiers and delays, then waits for a signal or the next
deadline. It discovers pending deliveries on restart and reconnection.
The fallback check runs after five minutes when idle, or after five seconds
while disconnected or retrying a batch. Dispatch locks the due draft and
verifies the account, revision and permissions before reserving a single send.

The `/mail` page requires `MAIL_ACCESS` or `MAIL_EDIT` and opens the viewer’s available mailboxes.
The selector uses owner avatars from the authorized account catalogue.
The journal API retains the pending and historical delivery lists. Both lists use server-side pagination capped
at 500, an agent filter, and a search across the agent, sender, recipients, subject, and
body. The details expose the relevant content, reviewer, and SMTP outcome, but never the raw
MIME payload. The Mail navigation entry is visible only if at least one active Mail connection
exists; the page privilege continues to be checked independently. Approval and rejection
routes add a contextual assertion: the current USER must be the official approver fixed on the
mail, in addition to possessing `MAIL_EDIT` and `PERMISSION_DECIDE` in a web session.
