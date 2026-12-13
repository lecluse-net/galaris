<p align="right"><a href="../../../fr/architecture/flows/conversations.md">Français</a> · <strong>English</strong></p>

# Embedded conversations

## Shared contract

The host passes the current Galaris object URL (`objectUri`) and optional
supplementary text (`contextText`) to `EmbeddedConversationPanel`. A callback
can supply the latest selection at send time. Business rules stay in the
owning domain. A conversation without an object keeps its usual catalogue.

Internal Chat and the embedded panel both mount `ConversationMessages`.
This area owns scrolling, history loading and read receipts. It renders
bubbles through `MessageTimeline`, which uses `InteractionChoice` for decisions
and `DeepExecutionTrace` for Deep requests. Changes to this display belong
in the shared components. Both views also use the same `Composer`.

| Object | URL | Service |
|---|---|---|
| Task | `galaris://project_task/<id>` | `project` |
| Document | `document://<uuid>` | `document` |
| Process | `galaris://processes/<code>` | `process` |

## Opening and resuming

The server resolves the URL in `back/app/chat/context.rs`. The room picker
and the **+** button use the same authorized readers. The domain checks caller
privileges and looks up sharing rights in `share_effective_access`. A missing
row denies access. Tasks use their project's share. Share updates the cache in
the transaction that changes the rights.

The last displayed room is stored per user and object. On reopening, the
server discards inaccessible selections. Late responses for the previous
object must leave the current selection intact.

## Sending and tools

The server adds the reference and supplementary text to the prompt, keeps
the typed message for display and binds retries to the same context.
Sending grants no access and requires no sharing confirmation.
A toast reports send failures and the draft remains available.

In standard native text conversations the latest input determines the service.
The server reads this information from message metadata. Typing a URL or
instructions into the message cannot select a service.

**The catalogue includes tools of the associated service that can run in this
conversation, including those set to Ask.** The server excludes disabled tools.
The service declaration defines membership. Host views maintain no tool lists.

For example, the agent can read a task version with `project_get`, then propose
a description change with `project_edit`. Under Ask, the server records the
proposal in `service_action_authorizations`. The agent manager receives the
usual buttons in the original conversation if they initiated the request,
otherwise in their own private chat. Approval covers a single call with the
proposed arguments. Denial or expiry after five minutes leaves the task
unchanged. An interrupted round cannot transfer approval to a later round.

The agent account, privileges, target rights
and approval rules still apply to every operation. A reference grants no
authority. The server checks context again on execution and result delivery
without replaying mutations.

Actions requiring Work-specific approval remain in Work. Deep retains its own
scope. Task associations with topics and work are reserved for [Dream](dream.md)
automation. Removing the three manual tools schedules no background processing.

## Adding an object type

1. Register its URL prefix, service and reader resolver in Chat.
2. Reuse the domain's sharing cache and register tools in the service catalogue.
3. Pass the URL and optional text to the shared panel.
4. Test filtering, revocation, reopening and switching context in the same room.
   Verify discovery and execution of the tools.

See also [Messaging](messaging.md) and [Agent execution](agent-execution.md).
