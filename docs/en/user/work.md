<p align="right"><a href="../../fr/user/work.md">Français</a> · <strong>English</strong></p>

# Assigning and following a work item

A work item records a request assigned to an agent, its progress, and its result. This guide explains methods,
milestones, plans, questions and recovery. To create your first request, follow the
[user guide](README.md); to find commands, see the [menus and workflows](navigation.md).

To find work started in Chat, open the work item from the conversation or under **Monitor → Activity → Work**. Compare the original request with the result. For a delivery, inspect its receipt when available. For a document, open the link and check its content using your account.

The stored text of an agent's response uses native URIs such as `file://…` or
`galaris://work/…` for recognized resources on this installation. The Markdown reader
can turn these references into navigation links for this installation when displaying
the response. External addresses and access permissions stay unchanged.

| What you see | What to do |
|---|---|
| The agent needs more information | Use **Reply** on the [Work’s question](#reply-to-work). |
| An operation needs your approval | [Review the action](#action-approval) and its arguments before deciding. |
| The work started with an email | Open the incoming message in [Mail](#mail-journal) and expand **Agent activity**. |
| The work item has finished and you cannot find the document | Read the report, then [find the document and check sharing](documents.md#find-deliverable). |
| A milestone is blocked or an attempt failed | [Read the work item status and report](#work-status) before choosing how to resume. |

During text or voice conversations, the agent can start a work item when dialogue tools are insufficient.
The work item may explore the method and available means: this uncertainty does not require you to do
the work yourself. Admission confirms that work was accepted, not that the outcome succeeded.
Permissions and required approvals still apply; an essential human preference must be clarified
before starting the work.

**Activities** tabs are independent: work items use `WORK_ACCESS`/`WORK_EDIT`, text conversations
use `CONVERSATION_ACCESS`/`CONVERSATION_CONTROL`, voice uses
`VOICE_HISTORY_ACCESS`/`VOICE_HISTORY_CONTROL`, LLM calls use `LLM_CALL_ACCESS`/`LLM_CALL_CONTROL`,
and Processes use `PROCESS_READ`/`PROCESS_ADMIN`. The page opens an authorized tab and adapts
its actions to the active role. Reading one activity does not open the other histories.

On a development instance running in Rust mode, the equivalent grants are
`WORK_ACCESS` and `WORK_EDIT`. The tab also displays Work migrated from Python and
its latest attempt. Copied references use `galaris://work/`. Viewing an earlier
attempt does not restart it.

In Rust mode, a Work budget also counts archived calls from its lineage. If the
budget prevents the next phase from starting, the Work waits without repeating
the dispatch decision. Permanently deleting processed Work requires `WORK_PURGE`
and preserves results another Work still needs.

The activity view of Work migrated from Python shows recorded milestones and
journaled call durations. It does not estimate a milestone that was never
recorded.

After LLM trace retention clears the detailed trace, the call detail shows up to 500 characters of its prompt.
Manually archiving a call removes it from the log. Its cost still counts in the totals
under **Activity → LLM calls** and in the work item cost report.

A link to the Work tab or a work item retains its target while your permissions are checked.
Content opens once access is confirmed; unauthorized tabs remain absent.

Conversation context includes the agent's active work items and Processes, including work started
in another discussion: queued, running or waiting, with the known question or dependency.
Old waits remain visible until resolved. Finished work, cancellation requests and manual holds
are excluded. Replying to a question or sending the requested file gives the agent context
to recognize that contribution. If several waits match, it must ask for clarification; replies
remain subject to the permissions and validation of the relevant resumption mechanism.

The same projection is available for monitoring through
`GET /api/conversations/agents/{agent_id}/active-work?page=1&page_size=50`.
It combines work items and internal and external process runs with their operational states,
waits and references. The response contains `items`, `total`, `page`, `page_size` and
`observed_at`; `kind` distinguishes `work` from `process`, and `engine_code` identifies
the process engine. Access requires `WORK_ACCESS`, `PROCESS_READ` and management scope
over the agent; process read permissions still apply. Pagination accepts up to 500 items.

## Inspect recorded costs

In Work details, open **Details**, then expand **Cost accounting** in the usage area.
The report loads this work item and its authorized descendants on demand, counting each
physical call once and grouping by purpose. Failed calls and retries remain included;
parent work item totals are not added to child totals.

Reported, estimated and unknown amounts remain distinct. **—** means missing evidence,
not a free call. Subscription billing per call is zero; inference value stays separate.
New billing evidence survives detailed trace deletion. Previously deleted historical
data and untraced operations cannot be reconstructed. **Refresh** rereads the evidence;
changing work items clears the previous report. Successful status alone does not independently
verify a business outcome, so no business cost-per-success is inferred from it.

## Memory useful for work

Dream may retain durable facts from successful work items, their child work items and Goal cycles.
Instructions prepared by an agent remain attributed to AI; they are not personal
statements by the user. A Work's capture opt-out also applies to its descendants.

Memories are private to each agent. Documents and their shared summaries, Datasets and
Process definitions retain their own content and permissions. Learned procedures belong
to Skills. Similarity alone cannot discard complementary information; an explicit
disagreement preserves both facts.

Automatic context protects up to half its slots for ordinary memories when calendar matches
fill the other slots. Nearby results do not prove that the agent knows the answer: it must
check sources and identify missing information. A recalled conflict carries sources and
dates; the newest claim is not automatically treated as true.

## Standard and High

The effort level does not refer to two different architectures. The same driver executes the
Work, but Galaris can select a more powerful model. Work method and coordination across work items
are separate decisions from effort level.

| Level | Best for | Expected effect |
|---|---|---|
| `standard` | conversation, simple research, bounded and deterministic operations, including an explicitly authorized destructive action | fast and economical response; ordinary safeguards unchanged |
| `high` | genuine ambiguity, substantial context to reconstruct, complex diagnosis or recovery, highly coupled decisions, demanding technical or creative creation | more robust execution model |

Operational risk alone does not determine effort: deleting a precisely identified file or resetting an exact repository after explicit authorization can remain `standard`. Scope controls, confirmations, and protections against destructive effects remain applicable regardless of the level.

You can let Galaris choose. The `@standard` and `@high` directives force the level when they are available in your channel. `@exec` and `@plan` force the route, but a driver that prohibits the planner cannot be forced to use it.

For a single document, research, chapters, and reviews stay within one execution to preserve
consistency. Separate deliverables that can be accepted and resumed individually may use `PLAN`,
even when they must run sequentially and share a progress log. A small mechanical batch does not
by itself require a plan.

In native Chat, placing `@work` anywhere in the message immediately creates a durable Work with the remaining text as its objective, without calling the conversational LLM. For the internal Galaris harness, `@plan` is also sufficient to create the work item and force its planning, without adding `@work`. These directives can be combined, in any order, with `@standard` and `@high`. `@approve` grants no agreement. Sensitive actions use [authorization requests](../admin/service-administration.md). Chat retains the round and immediately publishes a deterministic confirmation in the room; the work item result will be published there when it terminates. The composer’s `@` button displays only the directives compatible with the selected Agent’s driver.

The result automatically returns to the discussion even if a tool or attachment failed. If the
Agent already sent that exact result to this discussion, Galaris does not send it again. An
unavailable attachment does not prevent the text from being published.

After human approval of an action from a compatible external harness, the same Work resumes the same call
once its executor has regained ownership. Agreement remains recorded during this wait;
do not create another work item to bypass a resumption refusal or repeat the action.
A manual pause still takes precedence.

A work item can continue for several hours while it makes progress and stays within the time,
model request, and tool limits configured by the administrator.

## Change an instruction during contributions

When a Work started from Chat requests a contribution from another agent,
the parent waits while that agent processes the instruction. The final result
returns to the original conversation. If access to the contribution is
revoked while the colleague replies or during synthesis, Galaris stops the
Work without publishing that content.

In the same conversation, state what changes and what remains valid, for example:
“The budget changes to EUR 6,800; commitments remain EUR 6,300.”
When the agent accepts this change for the current work item, it can remain pending while colleagues
finish their contributions. The leader must then resume synthesis with the new constraint and
preserve facts that remain valid. A queued acknowledgment does not mean the deliverable has
already been corrected. Manual pauses retain priority; this path does not reopen a terminal Work.

## What Happens After Submission

A request continuing existing work can reuse its tracking document without repeating
its URI in the latest message. Galaris resolves that reference from context and retains
the evidence supporting its update. This does not authorize updates to other documents
mentioned in the discussion; their access controls still apply.

1. The request created on this screen becomes a durable Work.
2. The Dispatcher selects the route, effort and work organization.
3. Missing clarification can suspend the request; the planner prepares decomposable work.
4. The driver executes the Agent with its authorized Services.
5. Galaris records the trace and result, then resumes any parent work items.

Text and voice conversations follow their own configured controller and executor. They do not go through the work item Dispatcher; when they need durable work, they explicitly create a linked Work.

In native voice mode, you can speak again during a slow lookup. The agent interrupts its
response and does not automatically resume the old sentence when the result arrives.
Actions already performed remain recorded.

If the agent's profile configures a Decision model, the text conversation dispatcher helps
match your message to pending or active work and select a new business process to launch.
The agent then performs the action through the usual checks. Without this model, or when
analysis cannot conclude, the agent must identify the pending request and select and launch
the appropriate process itself when needed. A progress request does not answer a pending question.

## Force-terminating a work item

**Force terminate** makes the work item terminal with an error and revokes its execution lease,
even if its revision changed after opening the details. An active attempt is cancelled
without waiting for the harness to cooperate. A late worker can no longer save its result.
Edit permissions and management scope over the agent remain required.

The stop commits before Goal cycle cleanup and notifications. These followups have bounded
waits: failures are logged and cannot undo the stop. Repeating the command preserves the
terminal state and retries cleanup of any cycle still open. Effects already sent to an
external system are not undone retroactively.

## A method suited to the work

A bounded action, such as renaming a precisely identified file, runs directly.
A long or complex mission can keep milestones within the same Work: preparation,
acceptance criteria, observed results, resources and the next action. This tracking helps
resume work without losing context or repeating effects already completed. It does not
create child work items for each phase of one deliverable.

In a conversation, a follow-up such as “and its limit?” can reuse the recent human subject
to search memories, including when vector search is unavailable. “New topic” excludes that
former subject from automatic search. Permissions and contact scope still apply; a subject
from history does not constitute evidence.

Work details show activity, tools and results. The agent can retrieve saved tracking with
`work_get` and send changes for its active Work to `work_update`. It supplies the milestone
key and the fields to change. The server keeps the rest of the plan and returns the previous
active milestone to pending when the agent starts another. The receipt confirms the saved plan
and explains any omitted changes. Version checking is available for deliberate corrections or
replacement. Tracking retains up to twenty milestones. A completed milestone expresses the
agent's declared progress. Resources and action receipts establish fulfillment and delivery.
If execution completes normally with a required milestone blocked, the work item shows
**Completed · objective unmet**. The milestone label and partial report remain available, with
the reason and next action when supplied. An open wait keeps the work item waiting. Plan steps that
depend on the missing result are skipped.
**Retry** resumes blocked work and preserves successfully completed steps.
In conversation, ask the agent to continue the same Work. `work_resume` chooses between
releasing a user pause and starting another attempt based on the saved state.
The `resumed` receipt confirms that the user pause was lifted. The `retried`
receipt confirms that a new attempt was queued. Open the Work to check the
execution result. Repeating the request does not queue a duplicate. An
`unchanged` receipt explains what prevented a restart, such as a pending
clarification or an action whose result remains uncertain.

To resume a historical Rig execution linked to a project task, check that the task
is active and that your role lets you edit both the work item and the task.
If you lose that access after requesting a resume, the work item returns to its
paused state before another model call starts. Once access is restored, resume
the same work item again. A retry of a failed execution remains in error if
access is missing when the retry is due to start.

An unavailable optional addition, such as a conditional document note, does not fail the main
reply. The agent explains its omission in the report; it is excluded from applicable milestones
in progress without being declared completed. Write permissions are still required.
A terminal Work cannot be amended: to authorize remaining targets outside its scope,
submit a new explicit request referencing the work already completed.

To update documents in a folder already identified in the conversation, you can refer to that
folder without listing every document. Galaris checks membership and permissions for each edit;
this request does not authorize deleting documents or sending them elsewhere.

In Chat, tool names appear next to **Details**. Open **Reasoning steps** and expand the tool
to see its status. If you have LLM call access and the receipt remains available, you can
inspect the arguments and returned content, including after reconnecting. Previews have a
size limit and secrets are redacted. Rejected calls retain their outcome without exposing
the rejected arguments.

To find a Work created by `work_run`, open **LLM calls** in the Chat reply and expand the
call that invoked the tool. Its `resource_uri` identifies the Work. To see the routing
decision, open **Details** on that Work and choose **Execution result → LLM calls**.
Each decision has an entry with the model, prompt and answer, including while the Work
waits for clarification.

When the agent amends a running Work, its trace retains previously executed tool calls. The agent
resumes with the revised instruction and the outcomes recorded in its checkpoint.

During long reasoning, intermediate saves are spaced out so execution can keep moving.
Service results, errors and block completions are still saved immediately; reopening the
Work restores its latest saved activity.

When scope or expected depth substantially changes the work, Galaris can ask a question
before starting. Reply in the conversation linked to the request. A technical unknown
that the agent can resolve through authorized inspection belongs to its preparation.

## Planner: Decomposing Coordinated Work

The planner breaks down only an objective that requires several coordinated blocks of work. Each leaf of the plan is a real Work. A step is not intended to “think” or “write the final response”: it must produce a verifiable part of the result.

The preferred decomposition repeats the same complete treatment across independent items:
one file to process means one work item that reads, transforms, verifies and records its result.
A unique work stays whole even when complex: its research, construction and validation phases
do not become delegated work items. This also applies to `@plan`, which selects orchestration without
replacing the requested work with writing a plan.

For repeated work on many documents or records, the planner can create a collection: Galaris
identifies its items from the inventory, then creates one work item per item in bounded waves.
“One workspace after another” preserves that order while keeping documents separate. The
progress total becomes more precise as each collection is discovered. After a failure,
**Retry** on the plan resumes failed work and preserves successful items. Existing saved
plans are not automatically decomposed again.

When the internal agent repeats its reasoning without progress, Galaris interrupts that
generation and asks it to change approach, preserving completed tool results. Recovery is
bounded: a persistent loop leaves the work item unfinished with a diagnostic. Retrying a failed
plan resumes its first unfinished step, including nested groups, without replaying successful
items. A document still requiring checks or tracking updates remains in the work inventory.

In Work details and the conversation work panel, a warning appears after two minutes without
received activity: reasoning, text, generated tool arguments or tool results. It clears when
activity resumes and cancels neither the call nor the work item. Long reasoning remains allowed.
Declared pauses and waits do not trigger it; an unavailable connection is reported separately.

For a work item using the internal harness, users allowed to edit the work item can select
**Interrupt call and resume** to request guided recovery. The runtime closes the current
generation call and continues the same Work, preserving tool results and the original budget.
It refuses interruption while a tool is running or its effect is uncertain. The activity view
shows whether recovery is requested, accepted or refused; late responses after changing Work
or attempt do not affect the current view.

If you requested a saved report even after failure, an independent closing action can
produce it after the failed work. Other dependent steps are skipped. A successful report
preserves the plan's error; a manual retry resumes unfinished work and refreshes the
report while preserving other successful results.

For managed network harnesses, **Retry** starts a new inference with the same Work
parameters. The work item and its previous attempts remain available; no new-Work dialog is
required, including when the previous runtime has no resumable state. Galaris retires the
previous operation and issues a new runtime identity and authority. Previous tool receipts
remain available to check effects already performed. Automatic recovery after an interruption
still observes the existing operation.

A small mechanical batch of up to five known items can remain one work item, such as renaming
three documents to supplied names. Reading, transforming and verifying each document remains
per-document work, even for a small batch. Multiple targets alone do not trigger the planner.


These aids are enabled per driver. In the current configuration:

| Driver | Planner |
|---|---:|
| Internal (Rig Core) | yes |
| Hermès | no |

Hermès therefore retains its own capabilities without being confined to a second harness.

<a id="reply-to-work"></a>
## When Galaris Asks a Question

Essential information may be missing: recipient, file, period, authorization, or an irreversible choice. The Agent must then ask a short question and wait rather than guess. A question is a valid result of the current turn; reply in the same conversation to continue.

In a private Chat, type your answer directly when the Work question or its reminder
is the latest message and only one answer is pending. This also works for a follow-up
question. If several questions are pending or the conversation has moved on, use
**Reply** on the relevant question or its reminder, or include its `#…` reference
with your answer. An ambiguous reply stays in your draft so you can select the question.
New Planner clarification requests prompt reminders in the same conversation after about
4 hours and 24 hours. These requests expire after three days.
When a Process Work asks a question during an activity, the reminders are spaced further apart,
after about one day and three days. Reminders carry the original question reference and stop
once the answer is recorded.

The Work retains your answers. Chat shows the question written by the model.
If essential information is still missing, the model can ask a distinct follow-up.
The server never supplies a default question. An old reply cannot resolve the new
question. A question that cannot be delivered or expires unanswered ends the work item in error
without work or automatic retry. An explicit retry goes through routing again. When clarifying an already
selected plan, the Planner may ask one series of questions and resume at expiry with
explicit assumptions. Expiration never grants approval for a sensitive action.

If a step reports that a document is outside its admitted scope, changing tools or retrying
does not grant permission to modify it. To authorize the change, include the document's exact
URI in an amendment to the root work item. The Agent receives a diagnostic distinct from invalid
arguments; this refusal does not automatically create an approval request or a waiting state.

<a id="action-approval"></a>
## Review an action authorization

In **Monitor → Permissions**, select the agent and open its pending request. Check what the agent wants to do and which resource it will affect. To decide just this request, allow or deny the action. The “Always” options also apply to future requests within the indicated scope.

When a function such as `image_generate` needs your approval, the Work shows
**Waiting** and **Waiting for authorization**. This wait never triggers an inactivity
warning. The prompt goes to the private conversation where the Work started if you
and the agent are still its only participants. Otherwise Galaris reuses your most
recent active private conversation with the agent or starts one if necessary.

In Chat, **Allow once** and **Deny once** apply to the displayed call. **Always allow**
and **Always deny** change the rule for that function on that connection, including
future calls with different arguments. A delegated email reviewer may decide only
whether to send that message. You can reopen Chat during the wait. Once your decision
is saved, the message shows the selected choice.

To create and then extend a document, the agent can request creation approval and hand the
continuation to a background Work using the same document. If writing is set to **Ask**, a
second approval covers the prepared update. You can close and reopen Chat while waiting.
Denying creation creates no document; denying the update preserves the existing content.
One-time approval does not change the policy for subsequent calls.

In **MCP function authorizations**, **Global (all)** offers **Enabled**, **Ask**
or **Disabled** as joined buttons: a green check, a yellow question mark, and a red cross.
The selected button has a solid background; each button describes its effect in a tooltip.
Without a saved global rule, this column displays the software policy when the connection inherits it.
Selecting a **This connection** button creates an override: the global buttons in that row
appear unselected and remain clickable. Clicking a **Global (all)** button saves that rule
and returns this connection to inheritance; its local buttons all become unselected.
Other connections keep their overrides.
Selections change immediately and buttons remain clickable while saving.
Successive choices for the same capability are saved in order. If saving fails,
a message alerts you and Galaris reloads the stored rules.

While a Browser action awaits your approval, the work item keeps its private
session and can resume on the open page. The Browser idle timeout still
applies. The session closes when the work ends.

For web browsing, **Public sites allowed** is the initial choice in the Browser parameters for new installations,
globally or for one agent: new public sites then stop triggering per-site network requests.
Existing instances keep their behaviour; **Per-site approval** remains available. Localhost and private networks remain blocked by
default; filters and explicit denials stay active. See [Browser administration](../admin/service-administration.md).

<a id="mail-journal"></a>
## Read and compose mail

In **Knowledge → Mail**, the account selector groups your mailboxes under **Me**
and those of agents you manage under **Agents**. Each account shows its owner’s
avatar or initials. Other people's mailboxes stay out of this selector even if
you administer their connections.

Galaris temporarily stores encrypted copies of recently viewed lists and
messages in the database. Attachments remain with the provider. When you
return to a folder, you can read the last available list while it updates.
**Refresh** requests current data from the provider. A warning indicates
when the list may be out of date after a failed sync. Shared items are
checked live.

When viewing your inbox or a managed agent’s inbox, Galaris listens for
changes if the provider supports IMAP IDLE and a listener is available.
The 30-second check can then confirm an unchanged list without contacting
the provider. Browser checks pause in hidden tabs and resume on return.
Multiple tabs share a single listener.

After you close the reader, Galaris refreshes the first page of the visited
inbox every 15 minutes. After a day without a visit this drops to hourly,
then every six hours after three days. This refresh never marks messages
as read or starts agent work.

On a small screen, use the back arrow to return to the list. Search the current
folder or enable **All folders in this mailbox** in the filters to search accessible
folders. Try `from:alex subject:"meeting notes" is:unread has:attachment`.
Use `after:2026-03-01` and `before:2026-04-01` to specify a date range.
Read filtered HTML, switch to plain text or download attachments. Remote images
are blocked by default. Displaying them can reveal that you opened the message.
Mark a message as read, star it or move it. Select several messages
or the current page to apply an action to the selection. Archiving depends on
the folders available at the provider.

In **Mailbox preferences**, set the list density, group conversations on the current
page, enable shortcuts or set a read delay. By default, opening a message preserves
its read status. Snoozing hides it from your folder view until the selected time.
Open **Snoozed** to find it sooner. Color labels use the provider’s IMAP keywords.
You can undo a move if the provider returns a destination reference. Use Shift and
Ctrl (Cmd on Mac) to select several rows and drag them to a writable folder.

**Quick reply** opens the editor below the message. Set up a signature and templates
in preferences. Schedule delivery at a specific time or set a cancellation period.
Before the server picks up the message, use **Undo** in the notification or **Cancel send**
in Drafts. Account or permission changes may block delivery. If delivery is uncertain,
check your sent mail before sending again.

In your mailbox or a managed agent’s mailbox, open **…** in the reader. Depending on
your permissions, you can add a sender to contacts, prepare an event or task, create
a personal document or copy an attachment to an agent’s files. Review the calendar,
date, destination and proposed text before saving. An ellipsis indicates a shortened message.

To delegate, summarize, extract information or prepare a reply, review the Work objective
and select an agent. You can also launch a process with editable JSON input. These actions
copy the approved data without granting mailbox access. Use sharing rules to grant
access to the original message. Track the result under **Agent activity**.

On desktop, drag either handle between folders, messages and the reader. You can also
focus a handle with Tab and use the left and right arrow keys. Right-click a folder or
message or use **…** to open its actions. When managing a mailbox without folder
restrictions, use **New folder** or create a subfolder from its parent. You can rename
or move a custom folder with its contents. Direct shares follow the move and inherited
access follows the new parent. Special folders are protected. Deleting a folder without
subfolders permanently deletes its messages and their sharing rules.

If you manage the mailbox, open **…** on the folder designated by the IMAP server
and select **Empty trash** or **Empty spam**. Check the mailbox and folder before
confirming. Deletion is permanent and includes messages hidden by filters. Subfolders
and folder sharing rules are preserved. The server must support targeted deletion by UID.

**Compose**, **Reply**, **Reply all** and **Forward** open the HTML editor with its toolbar.
Attach files as you would in a project task. Check
the sender account before sending. Forwarding includes attachments. To resume editing,
select **Drafts** in the same mailbox. Galaris automatically saves and encrypts the text
and files for your private use, including in an agent mailbox. These drafts stay in
Galaris. **IMAP drafts** displays messages stored at the provider. If delivery is
uncertain, check Sent before retrying. An accepted message can fail to save its IMAP copy.

In your personal mailbox, open **… → Sharing rules** to share a folder, its messages
and its subfolders. Open the parent folder’s rules to change inherited access at its
source. Use **Share message** to limit access to one email. Sharing with a person,
agent or team does not allow sending from your address or emptying trash or spam.
To read shared folders or messages, open **Shared with me** using the shared folder
icon and choose a source. This works even without a personal mailbox.
**Sharing rules** shows your access level for the folder.

### Track agent activity

In an agent mailbox message, expand **Agent activity**.
Open a processing work item, delegated work item or process run to see its details.
Only recorded links for this message and resources you can access appear here.
The list can be empty. Reading the email yourself does not authorize agent processing.

With Work read access, open
the work item under **Agent activity** to see its progress, result, or error. The work item
receives the exact account and message reference. Dream can retain durable facts from successful
processing. If you ask for a current status, such as parcel delivery, the agent can start a work item
from Chat to check the source mailbox.

Webmail synchronization refreshes the displayed mailbox. New arrivals do not start a work
item automatically. To start a work item from an authorized receipt, the agent owner needs
both `MAIL_EDIT` and `WORK_EDIT` and must call `POST /api/mail/inbound/{receipt_id}/admit`
with `{"paused":false}`. Repeating the request for the same receipt returns the existing work item.

By default, an exact email identity in this agent’s **Contacts** allows processing directly.
A display name, another address or another agent’s directory cannot grant this permission.
Unknown senders require the agent manager’s common authorization, available in private Chat
and **Permissions**. Denial or expiration causes neither reading nor Work
creation. Consent allows the agent to resume the requested read.

The **mail_process** function uses the same global and local policies as other functions:
**Enabled** processes every sender; **Ask** requires consent for every email, including contacts;
**Blocked** prevents processing. Without an explicit policy, contacts are accepted and unknown
senders require consent. **Always process emails** enables the function only on this agent’s
connection. **Always deny email processing** blocks it for every sender on this connection,
without reading subsequent emails or creating work items. Remove either decision in
the agent’s **Permissions** dashboard. Sending permissions remain independent of reading and
processing permission. For an agent, only inbox (`INBOX`) messages and their attachments can be processed,
read or admitted as work items. Searches in Sent, Trash, Archive or subfolders may return headers,
but create no reception entry or processing request. Historical entries outside INBOX cannot
resume processing. The journal covers INBOX messages discovered by the agent’s tools.
Human IMAP browsing in [Files](files.md) is separate: users can read other folders without
authorizing the agent to process their messages.

If a Mail connection requires human approval, its designated approver receives a private Chat
request for each prepared email. Review the recipients, subject, content preview, and attachment
list, then allow or deny the action. You can also respond in **Permissions**. Approval covers only this email and lets the work item resume its prepared call: a recorded
approval does not yet mean the email was sent. Without a response it stays unsent; an expired
authorization requires a new request.

After SMTP accepts the email, Galaris stores a copy in the Sent mailbox configured or
advertised by your server. If archiving fails, the receipt reports it without undoing
the actual send. A replay with the same key and content repairs the copy without
sending a second email.

<a id="work-status"></a>
## Reading a work item’s Status

Chat text continues to appear during generation. LLM call supervision refreshes at most
four times per second and automatically recovers a missed update. The final response and
persisted costs remain complete.

| Displayed status | Practical meaning |
|---|---|
| Creation / dispatch | the request is being routed |
| Execution | the Agent is working or calling Services |
| Plan | Galaris is creating or advancing through the steps |
| Waiting | the work item needs an answer, an authorization, a colleague or a step to finish. Open its details to see which. |
| Paused | the work item has been paused. Resume it when you want work to continue. |
| Completed | execution ended and no required blocker was reported |
| Completed · objective unmet | execution ended and a required milestone remains blocked |
| Error | the attempt failed or was interrupted after the authorized retries |

The **Text conversations** and **Phone Calls** tabs use their own statuses. “Up to date” means that all known messages have been processed; “Waiting” means that a new round can be claimed; “In progress” means that a controller is currently responding.

Technical success does not guarantee that the content is perfect. For an important action, verify the deliverable, destination, and Services called.

Pausing preserves work; resuming follows the available evidence. Explicit replacement waits
for confirmed stops of the previous work item, its descendants and associated processes.
Acknowledged stop requests, network errors and logical completion do not always prove a
remote stop. Goals and unsupported waits remain refused by this path; independent work
is preserved.

When further work depends on a colleague's answer, an Agent can request an immediate wait:
it finishes engaged tool calls and resumes with the answer without sending the request again.
By default it can continue independent work and contact more colleagues before the end of
the turn. Delegation retains this behavior. An effect with an uncertain
outcome must be reconciled first.

## Writing a Reliable Request

A good request contains four elements:

1. the final result: “produce a CSV,” “reply to Paul,” “correct the document”;
2. the exact inputs: period, files, URLs, identifiers, and recipients;
3. the constraints: language, format, limits, and elements not to modify;
4. the expected check: verified totals, shared file, confirmed response.

Prefer:

> Analyze the June invoices in `nextcloud://compta/2026-06/`, create `synthese.csv` with the columns
> supplier, net, VAT, and gross, verify that net + VAT = gross, then share the file in the
> Accounting room. Do not modify the source files.

To:

> Take care of the invoices.

## If the Result Is Unexpected

- Verify that the correct Agent and room were used.
- Open the work item details and check the Services actually called.
- Rephrase the exact target rather than adding “be careful.”
- If the action may have side effects, request verification before repeating it.
- Give the administrator the work item identifier visible in the interface; it allows the traces to be found without sharing your secrets.

Never copy an API key or password into a conversation. Secrets are configured in the administration interface or in the environment intended for that purpose.
