# 0336 — Work is the durable unit assigned to an agent

This adopts the Work contract from decision 0334 on the development branch.

## Decision

Use **Work** for a bounded request assigned to an agent. The French interface shows
**Travail** or **Travaux**, and the Simplified Chinese interface uses **工作事项**
for a record and **智能体工作** for the activity tab. Reserve Task for project
management and for external concepts that already use the term, such as a BPMN Task.

A Goal cycle, calendar trigger, conversation or BPMN activity can start a Work.
The source owns its own lifecycle. A retry or resume continues the same Work and
may add an attempt. A later trigger starts a different Work. A Work can use several
tools, run through several steps or delegate child Work without becoming a Process.

The public resource is `galaris://work/<uuid>`. The collection API is `/api/work`,
the Chat directive is `@work`, and the built-in Work Service has the code `work`
and exposes the `work_*` tools. No former Task routes, tools, URI prefixes or Chat
directives are accepted as aliases for this rename.

## Upgrade

DbAdmin runs the Work migration before applying the new model schema.
It renames tables, work references and the state enum in place, preserving primary
keys, foreign keys, attempts, service identities and privilege assignments. The same
transaction rewrites selected stored Work references and system policies. A conflicting
destination aborts the transaction instead of merging unrelated data.

Use the standard update path with a backup. Deploy the application and its first-party
executors and managed agent images as a matching set. Update external callers and
private bookmarks to the new names. Links copied into free text are not API aliases.
Operations awaiting authorization and their checkpoints should be reviewed before
switching over, since signed continuations bind the former request contract. No separate
SQL command is needed.
