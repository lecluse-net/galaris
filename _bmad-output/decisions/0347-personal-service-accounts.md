# 0347 — Personal service accounts and resource delegation

Server decision on 2026-12-19. Extends [0339](0339-effective-sharing-access.md)
and [0285](0285-calendar-provider-authorization.md).

## Ownership

Each connection belongs to exactly one user or agent. Existing agents keep
their accounts and identifiers. An authenticated user can select their own
user ID when creating an account through `POST /api/connections`. The
personal collection uses `/api/connections/personal`. Agent administration
never implies access to another person's credentials. Personal calendars
and address books use the same Services, connection parameters and secret
handling as other accounts.

Native contacts belong to an address book. Agent memories stay private.
External address books remain with their CardDAV provider. The Service
selects a trusted HTTPS origin and maps login, password and optionally
the per-account collection URL. The latter must remain on that origin.
An existing Nextcloud collection can be used from Galaris and mobile DAV
clients. Writes use the provider's ETag and retain the complete vCard.
This server acts as a DAV client.

## Delegation

The connection owner manages a policy through
`/api/connections/{id}/sharing?kind=…&locator=…`. Each
`connection_resource_shares` row binds a canonical resource to one
`share_configs` row. The shared policy editor, revision, team membership
triggers, `share_grants` and `share_effective_access` remain authoritative.
A recipient discovers grants with `/api/connections/shared?kind=…`.
Agent operations also require authorization for the corresponding tool.

| Kind | Locator within the connection |
| --- | --- |
| `calendar`, `calendar_event` | Feed ID or event UUID |
| `address_book`, `contact` | Connection ID, native UUID or CardDAV resource segment |
| `file_folder`, `file` | Decoded relative path, with `/` for the root |
| `mail_folder`, `mail_message` | IMAP mailbox name or message reference containing mailbox, UIDVALIDITY and UID |

A container grant covers its children. The server derives eligible ancestors
from path components or the provider's IMAP hierarchy delimiter. A direct
item grant leaves its siblings private. A resource grant conveys no right
to view account parameters, alter credentials, administer sharing, run an
agent action on a personal calendar or send mail as its owner.

File and mailbox grants follow locations. Reusing an external path therefore
reuses its grant. Revoke existing grants before changing a personal account's
connection parameters. When removing a connection, removal of its sharing
policies and the connection is transactional. Existing native resources can
prevent deletion.

## Personal mail

`GET /api/connections/{id}/mail` lists visible mailboxes, searches a selected
mailbox with a cursor or reads an exact message reference. Attachment URLs
repeat the access checks on download. The server verifies the connection and
the effective grant again before returning content after remote I/O.
`PATCH` updates flags, moves a message between writable folders or sends it
to the owner's provider-selected Trash. A delegated agent can request flag
changes under the Service's existing approval policy. Approval and execution
both check the current grant and the original arguments.

`GET /api/mail/accounts` lists personal accounts, accounts of managed agents
and shared resources. Administering another person's connection never grants
mailbox access. Each IMAP operation rechecks the manager or effective sharing
grant. Message lists use headers only, including individually shared messages.

`/api/connections/{id}/mail/drafts` stores private, encrypted Galaris drafts
by author and connection. Saves and deletes check the revision. SMTP acceptance
removes only the submitted revision. Provider drafts remain separate.

`GET /api/mail/operations` uses the incoming receipt or exact connection
and message reference to find processing Work and its visible descendants.
Process runs use the Process domain's existing live access policy.

`POST /api/connections/{id}/mail/send` requires a web session, mail editing
rights and either ownership or management of the account's agent. The human
initiates the send. Autonomous agent actions retain their approval workflow.
The endpoint accepts a message, optional base64 file
attachments, an optional `reply_to_ref` for threading and a required
`idempotency_key`. The sender is resolved from the connection.
The server reserves the key before SMTP and keeps a private receipt in
`mail_personal_submissions` with a keyed fingerprint, identifiers, delivery
outcome and archive status. The receipt contains neither the body nor the
recipient list. A lost final SMTP reply leaves an uncertain outcome. A
repeat with the same key never resubmits the message. An accepted message
remains sent even if saving its IMAP copy fails.
