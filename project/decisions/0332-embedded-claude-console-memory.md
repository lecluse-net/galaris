# 0332 — Persist embedded Claude notes through the agent Console

Status: Accepted

The embedded Claude driver uses the active Console connection resolved for its
agent on both Tasks and direct Deep submissions. The durable copy of Claude's
native Markdown notes is an encrypted snapshot under `console://.claude/memory/`.
Each snapshot is bound to the agent and the authenticated requester or resolved
contact. Autonomous work without a human or delegated origin has its own scope.
The Console home already provides persistence and backup for the embedded SSH
executor. External Consoles use the exact configured SSH account.

The driver copies the selected snapshot through File Sharing into a new private
directory for the bundled CLI. It explicitly enables SDK auto memory there.
Native Read, Write and Edit can address only regular Markdown notes in that
directory. A different Console binding cannot publish to the old or the new
home from an in-flight execution. PostgreSQL serializes publication for the
same scope. Concurrent changes to different files can merge, while incompatible
edits to the same file preserve the earlier commit. The whole snapshot is
published as one file. An SSH server that cannot replace the file atomically
keeps the previous snapshot and reports the failed save. An unavailable Console
leaves the Galaris tools usable.

The native notes are intended for working methods and technical conventions.
Facts about people, preferences and decisions use the governed Galaris Memory
with its existing retrieval and source rules. Embedded Deep builds its
automatic recall for the authenticated contact, passes it in the system prompt
and sends the user input literally. It uses the same contact for explicit
Memory operations and records Deep submissions as their sources. The encrypted
SDK transcript remains bound to its own Deep session.
