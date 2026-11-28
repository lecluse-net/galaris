# 0331 — Shared actors in native Processes

Status: accepted.

A native Process declares its roles once, at the root of its graph. Embedded
subprocesses inherit the declarations. A called Process uses its own roles.
The launcher, its responsible human and the human participant in the initiating
conversation are relative roles with reserved IDs. The latter binds to the authenticated
sender independently of launch authorization, including when inputs are collected first.
For a Goal cycle, the identified human supervisor fills the conversation role.
For other Task launches, it uses the identified requester of the original Task.
Additional roles declare an agent or human type, an optional predefined assignee
and a Solaire accent color.

The diagram identifies each responsible actor with a color dot. REST, MCP,
code activities and code decisions use automatic execution. Galaris stores role
declarations and assignments in BPMN extensions and stops generating actor lanes.

Admission resolves relative roles from the launch context. Named roles without an
explicit assignee default to the launching agent or the identified human participant
according to their type. Human roles without a contextual assignee require an explicit
assignment. Admission checks management scope and active
human identities, then freezes the assignees in the run snapshot. A prepared run
reuses those assignments when released and rechecks its launch scope. Role
assignments do not expand the launcher's management scope or sharing rights.

Existing BPMN definitions and execution snapshots still load. Legacy local
role declarations are inherited or promoted where their identifiers agree.
Conflicting historical declarations retain scoped lookup for BPMN performers.
The legacy default execution agent remains available for existing definitions.
