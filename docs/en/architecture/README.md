<p align="right"><a href="../../fr/architecture/README.md">Français</a> · <strong>English</strong></p>

# Galaris Architecture

This directory complements the [developer guide](../dev/README.md) with two forms of
knowledge: invariants explained by humans and a map automatically reconstructed from the code.

The installed server is `back`. Its modules are declared in
`back/modules.rs`.

## Recommended Path

| Need | Document |
|---|---|
| Understand non-negotiable rules | [Invariants](invariants.md) |
| Follow a work item and its driver | [Agentic Execution](flows/agent-execution.md) |
| Follow a message and its bridge | [Messaging](flows/messaging.md) |
| Embed a conversation and its tools | [Embedded conversations](flows/conversations.md) |
| Audit the internal Messenger | [Architecture and Data Validation](chat-validation.md) |
| Understand session, recall, and consolidation | [Memory](flows/memory.md) |
| Understand opportunistic background maintenance | [Dream](flows/dream.md) |
| Follow a business workflow and its engine | [Processes](flows/process.md) |
| Follow a media generation or a Lab operation | [Multimedia](../components/multimedia.md) and [AI Lab](ai-lab-evaluation.md) |
| Understand calendars and their triggers | [Calendars](flows/calendar.md) |
| Understand browser sessions and outputs | [Browser](flows/browser.md) |
| Understand files, media, and resources | [Media and Resources](flows/media-resources.md) |
| Understand the scores, rubrics, and biases of the AI Lab | [AI Lab Evaluation](ai-lab-evaluation.md) |
| Verify durable states | [State Machines](state-machines.md) |
| Find modules, routes, tables, and tools | [Generated Map](generated/project-map.md) |
| Connect frontend menus, screens, routes and permissions | [Frontend navigation](frontend-navigation.md) and [menu map](generated/navigation.md) |
| Understand why a boundary exists | [Decisions](../../../_bmad-output/decisions/) |
| Evaluate a proposal not yet delivered | [BMAD initiative](../../../_bmad-output/initiative-galaris/initiative-galaris.md) |

## What Is Authoritative

The generated map is a static index, not a business specification. The order of
confidence remains: contracts and tests, configuration, developer guide and accepted decisions,
generated map, then BMAD tickets.

Files in `generated/` are never edited by hand:

```bash
make project-context
make project-context-check
make architecture-check
```

The first rebuilds the JSON and Markdown outputs. The second detects drift. The
third also verifies dependency boundaries, skills, required documents, and links between the BMAD initiative, its epics and the backlog.

Module capabilities are derived from source files. Empty directories and local caches do not
change the map: a Git snapshot must produce the same results.

The map estimates dependencies, direct cycles and strongly connected components
for Rust and TypeScript/Vue. Rust checks enforce the `core` boundary and Agent’s
use of a port for Work. After reducing frontend dependencies or cycles,
`make architecture-baseline` updates `front/architecture-baseline.json`.
An increase should be accepted only with an explicit architecture justification in
the review and, if the durable boundary changes, a decision.

## Maintaining This Knowledge

- Modify a state or transition: update `state-machines.md` and its matrix test.
- Modify a cross-domain flow: update the corresponding file in `flows/`.
- Change a durable boundary: add or amend a decision in `_bmad-output/decisions/`.
- Add a module, route, model, MCP tool, setting, or page: regenerate the
  map.
- Remove a dependency or private import: reduce the manifest and baseline without restoring
  their former ceiling.
- Track changes in the corresponding BMAD ticket. Link each ticket published with `documentation: true` from the initiative.
