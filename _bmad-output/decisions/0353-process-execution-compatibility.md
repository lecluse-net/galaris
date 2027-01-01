# 0353 — Preserve existing Galaris process journeys

Date: 2026-12-26
Status: accepted

## Revision of 2027-01-01

Process has never been released. Only `galaris.bpmn/v2` graphs are supported.
The XML namespace is independent of the graph version. HTTP and MCP launches
use the same scheduler for REST sequences and all other activities. This
supersedes the former compatibility requirement for pre-release graphs.

## Scope

Galaris defines its process concepts. Keep the existing XML, schema names
and stored definitions compatible. The exchange format does not determine
which concepts must be added to the product. This correction restores
existing journeys without adding editor controls, engines or providers.

## Execution

- Keep the [conversation dossier](0270-conversation-process-input-dossiers.md)
  and its single reserved run. Bind each assessment to the current revision
  and verify it after inference. Manual changes win over stale answers.
  Until reservation, keep input provenance with the conversation. After
  reservation, preserve the original definition through later editor saves
  and continue to check current access on every read and launch.
  A declared null default is distinct from an omitted answer. Navigation
  receipts identify possible files. Recheck access and file metadata before
  use. A reference never grants access.
- Preserve the [Messenger wait](0192-process-human-interactions-through-messaging.md).
  Validate the sender, active attempt, output types and files. Assess a
  free-form reply against the existing human request using the agent's
  decision model when configured. An incomplete reply leaves the same
  request open. A negative decision can be a complete reply. Direct choices
  and Work clarification questions keep their own contracts.
- Scope this judgment to the human request. It does not evaluate Work
  success or repeat tools. A Work that asked a question resumes with
  the same execution identity and cannot reuse a previous mutation.
- Retain the [FOREACH](0322-process-foreach.md) gateway and saved FOR and
  WHILE bodies. Persist the loop position and local bindings with each
  occurrence. A list is captured once. WHILE reads current values at each
  test. The next occurrence commits with the receipt it depends on.
  The existing IF return remains the only explicit cycle in this plan.

See the [targeted checks](../audits/2026-12-26-process-stability.md).
