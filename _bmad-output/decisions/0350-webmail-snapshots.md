# 0350 — Encrypted webmail snapshots

Accepted on 2026-12-20.

## Context

The interactive inbox used a separate blocking IMAP FETCH for each message.
Reopening a folder repeated all provider work. Agents, browser sessions, and
delegated resources have different authorization and freshness requirements.

## Decision

Keep the provider authoritative. The bridge owns a disposable PostgreSQL table
of encrypted snapshots for folders, unread counts, ordered header pages and
bounded rendered message slices. The page carries its generation, cursor, UID
references, flags and previews. This keeps one database read per projection.
Store no raw MIME or attachment bytes. Restrict reuse to a full mailbox reader
after checking the live session, privileges, owner or agent management scope,
connection and configuration fingerprint. Rebuild folder permissions from the
current sharing policies. Delegated resources and agent tool reads stay live.

Bound the cache to 64 entries per connection, each up to 1 MiB before encryption.
Expire old entries in batches after 24 hours. Never deliver a message slice over
60 seconds old. A visible reader can display its last authorized folder tree
and page for up to 24 hours while revalidating. Revalidate a tree after 90
seconds and a page after 15 seconds. Other callers retain the original 90-second
tree and five-minute page limits. Visible clients also
check every 30 seconds. An unchanged IDLE checkpoint suppresses the remote
read and folder recount until the page expires. Pause checks on hidden pages.
Explicit refresh bypasses the displayed snapshot.

Coalesce simultaneous opens without holding a database transaction during IMAP.
Compare revisions before publishing a result. Invalidate affected projections
on writes and inform authorized clients through a committed connection event.
No email content travels over the event channel. Use the current UID search
for page membership and fetch flags for known UIDs. Batch new headers by 100.
Never reuse headers after UIDVALIDITY changes. Search beyond cached membership
still runs on the provider. No background scan of unrelated mailboxes is needed.

Keep one read-only IDLE listener per visible inbox, capped at four per server
and outside foreground admission after login. Renew the lease only through
authorized reads. Coalesce arrivals and flag changes, rotate the checkpoint
and wake readers. After a disconnect, use polling while reconnection backs off.
Only previously visited full inboxes have a durable synchronization deadline.
Refresh their first page serially after 15 minutes, one hour or six hours
depending on the last visit. Recheck the original viewer's grants and exact
binding before and after I/O. Never create inbound receipts from these reads.
