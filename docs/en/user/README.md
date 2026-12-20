<p align="right"><a href="../../fr/user/README.md">Français</a> · <strong>English</strong></p>

# User and Discovery Guide

This guide introduces Galaris without requiring knowledge of models, APIs or Docker.
Visible screens depend on your account's permissions. For an overview, start with the
[feature tour](../features.md).

**After an update**, reopen Chat and check the work item's status before
resubmitting a request. Galaris now runs exclusively on the Rust server.
If an older job stays pending, send its link to your administrator to check
the [migration](../admin/installation.md). A second request could repeat an
action that already ran.

| Your need | Guide |
|---|---|
| Activate my account and find an agent | [First login](#first-login) |
| Ask about a screen or a permission | [Get help in Chat](#ask-about-galaris) |
| Try Galaris with my own notes | [Start a first mission and open its document](#first-mission) |
| Track my limits and request temporary credit | [Usage and credits](usage.md#request-credit) |
| Review an agent’s results and learned skills | [Self-learning](skills.md) |
| Show an agent a window on my computer | [Desktop client](desktop.md) |
| Add a service from the catalog | [Services](services.md) |
| Find a menu or screen | [Navigation and workflows](navigation.md), [generated map](../architecture/generated/navigation.md) |
| Assign and track work | [work items, milestones and recovery](work.md) |
| Organize authored content | [Document library](documents.md) |
| Write, link, share and export | [Rich content](rich-content.md) |
| Manage JSON data | [Data documents](datasets.md) |
| Set up my mail, calendar, contact or file accounts | [Services & connections](services.md) |
| Browse my files, shared items and agent locations | [Files](files.md) |
| Edit a repository with an agent | [Conversational Git editor](code-editor.md) |
| Build and observe a workflow | [Internal business processes](internal-processes.md) |
| Organize agent access | [Teams and dialogue permissions](teams.md) |

Detail, form and Lab benchmark windows scroll their content while keeping the title
and close control accessible.

## Galaris, Simply

A Galaris Agent is a software collaborator with:

- a required first name, an optional last name, a role, and behavioral instructions;
- a language model for understanding and drafting;
- authorized tools for searching, reading, creating, sending, or running a Process;
- governed memory, Working Set documents, and an activity history;
- an execution driver, that is, the concrete way its work is executed.

Galaris is the orchestrator around these Agents. It receives a request, chooses an Agent, retains the work item, supervises its execution, and returns the result. A model can make mistakes: the interface therefore shows the steps, tools used, and failures instead of pretending that every response is necessarily a successful action.

<a id="first-login"></a>
## First Login and Orientation

1. Open your most recent invitation within 24 hours. On the activation page, choose a password, confirm it and select **Activate my account**.

   ![Account activation form with fields to choose and confirm a password.](screenshots/activate-account.png)

2. Once activation succeeds, the sign-in screen opens. Use the email address that received the invitation and the password you just chose.

   ![Sign-in form for the invited email address and the password just set.](screenshots/sign-in.png)

3. On Home, check **Your teams**, then open a profile under **Agents you can contact** to read the agent’s job description and see its connected tools. To send a message, open **Chat** under **What you can do**, start a conversation and select the agent. [Try a first mission](#first-mission)

   ![Member home with a team, a list of agents and buttons to open Chat or Documents.](screenshots/member-home.png)

   In this example, **Alice Example** opens the agent’s profile. **Open Chat** opens messaging.

The profile also shows the agent’s photo and personality. If your role grants access to Documents, the **Documents** card on Home opens the library where you can find shared results.

| Where you are stuck | What to do |
|---|---|
| Your link has expired or is invalid | Ask the person who invited you to resend the invitation from your account record. Open the latest email. |
| Activation shows a temporary error | Keep the page open and try again. The form keeps what you entered. |
| Home says you do not belong to a team | Ask the person managing teams to check your membership in the agent’s team. [Teams and chat access](teams.md) |
| You can see the team but cannot start a conversation | Check your active role in the account menu. Your administrator can check Chat access, permission to create conversations and send messages, and whether the channel is available. [Find a missing menu or button](navigation.md#missing-action) |

If you already have an account, sign in directly with your email and password. If registration is open, you can create an account from the sign-in screen. The administrator can then assign your roles and teams.

### Set up a new instance as an administrator

On an instance with no accounts, the first signup creates the administrator. Registration
then closes by default. **Preferences → System → Allow users to create their own accounts**
reopens it immediately; new accounts have no permissions until a role is assigned.
Disabling this setting closes the signup form and API while existing accounts can still log in.

With the Administrator role, Home displays Welcome until you confirm setup, even on a
preconfigured instance. Set the default language, configure a usable LLM and an agent, and select
**Setup complete — open home**. This choice is saved for your account across devices. If saving
fails, the journey stays visible and you can retry. If a required item later becomes unavailable,
the journey reappears. You can also reopen `/welcome` to see the setup steps available to your role.

The LLM step opens **Providers & models**. It is complete only when a conversational model
belongs to an active provider with its required credentials configured. OpenRouter is enabled
by default, but its API key must be entered. A local provider that does not require a key can
complete the step without one; an OAuth provider must be connected. This check uses the saved
configuration; test the connection to verify that the credentials are valid.

The welcome journey numbers the steps visible to your role. Select a step to display its content
below, or use **Previous step** and **Next step**. The first step, **Default language**, uses the
same presentation: if the language is unset, users with parameter management permissions can
choose it directly; otherwise, the saved language is displayed. The choice saves automatically;
the profile language still takes precedence. In the other steps, the configuration button opens
the corresponding screen according to your permissions.

### Find your way around

The sidebar shows only the screens authorized by your role:

| Screen | What it is for |
|---|---|
| Home | find your teams, the agents you can contact, and the spaces available to your role |
| Agents | learn the role, personality, and capabilities of each Agent |
| Activity | separately track text conversations, calls, work items, Processes, and LLM calls in real time |
| Goals | track long-running missions, their cycles, evidence, and results |
| [Project management](project.md) | assign tasks and track branches, dates and time |
| Topics | find global topics and related knowledge across multiple channels |
| Memory | search, read and correct an Agent’s private memories and authorised document syntheses; forget only standalone memories |
| [Files](files.md) | choose a personal account, shared location or agent, browse folders and share my resources |
| Dream | track background work, inspect its history, and manage file indexing per agent |
| AI Lab | analyze a work item and measure AI mechanisms on reproducible case sets |
| Processes | build and track an internal BPMN workflow, or launch an external workflow such as n8n |
| Services & connections | manage my accounts and authorized agents’ connections, and view MCP and REST API capabilities according to my permissions |

The **Services** list opens on **Custom services**, followed by **Galaris built-in services**.
A connection's **Service** field also groups choices under **Galaris** and **Custom**.
In **New service**, enable at least one protocol to make **Create** available.
A Service represents the provider, for example **Ionos**, and can combine API, MCP, file sharing,
messaging, listener, Mail and Calendar. Mail and CalDAV are optional provider protocols.
Every agent also has a default internal **Personal agenda** without an external connection.
Ask the agent to book an appointment or set a reminder; it uses its authorized agenda functions.
Goals retain their own work cycles: a reminder must not duplicate an
already scheduled Goal cycle.
For Ionos Mail, create **Ionos**, enable **Mail**, enter servers in its global parameters,
then create an Ionos connection for each agent with its email address and password.
Existing Mail and Calendar connections migrate automatically to custom Services while keeping
their parameters and history.

For a **CalDAV** source, map its URL and HTTP credentials to standard `url`, `login` and
`password` parameters in the protocol tab, then enter their values in the user or agent connection.
The URL uses the password type because it may contain a private token.
**Knowledge → Agenda** opens on **Me**. Manage your appointments and recurring events in Month,
Week, Day or Schedule view. Select an agent from the same list to see their calendars and
track work linked to their events. See [Agenda and Work launches](calendar.md).
Appointments are read from a local replica; remote changes synchronize in the background.
A pending write is not yet confirmed by the provider. Source kind iCalendar also permits a
read-only subscription. Only agent calendars can launch work automatically. Launches are
enabled by default and saved deactivations are preserved. Without a specific action, each event launches a work item at
its start. Configured VALARM alarms or actions replace that default for the occurrence.
**Execution history** follows each occurrence separately with
its work item link and state. Only a successfully completed Work is marked processed. The work item
may start a Process when needed, subject to its ordinary tool permissions.

To configure a REST integration, an administrator enables **API** on the Service, then
enters its address directly in the **REST API** tab. All Service connections share this address.
Credentials are entered in global parameters or the agent's connection.
API permissions come from the token at the third-party service. See
[Service administration](../admin/service-administration.md).

In driver parameter lists, **New parameter…** creates a parameter and assigns it to the
current field automatically. Save the Service to keep this addition.
Deleting a parameter in use requires confirmation; cancelling preserves its assignments.

To connect an account to an MCP server, open the agent connection and click
**Connect account**. The provider asks for consent directly; Galaris retrieves the token
without technical fields to fill in. OAuth belongs only to the connection, never the Service.
Each connection owns its authorization and its disconnect button. Tokens refresh
automatically when supported by the provider. See the
[Service guide](../admin/service-administration.md).

In **Providers**, an administrator can adjust concurrent LLM calls for each connection.
Voice conversations take priority, followed by text conversations and background work;
with a single place, the current call must still finish before the next one starts.

In **Users & Permissions**, privilege categories supplied at installation follow the
interface language. Custom names stay as entered; administrators can rename or delete
these categories without an update restoring them.

The LLM, settings, users, and permissions sections are administrative. Their absence from your menu is normal. In **Profile**, choose Français, English or 简体中文; this choice translates the interface and also becomes the reference language for your new work items. Your account menu lets you change your assignment if you have been assigned multiple roles. The permissions displayed change immediately with the active role.

Before login, the interface follows a supported browser language: French, English or
Chinese. English remains usable if that language cannot be loaded. After login, your
profile preference takes precedence.

The profile also lets you enable two-factor authentication with a TOTP application. Keep the recovery codes displayed during activation in a separate, secure location: they will not be displayed again, and each one works only once. After several incorrect passwords or codes, Galaris temporarily slows down new login attempts.

<a id="fallback-profile-setup"></a>

## Choosing a fallback profile

1. Open **Configure → Providers & models → Models in use** with permission to edit profiles.
2. Use **Displayed profile** to open the profile you want to use for failover. Assign a different
   model for each usage you want to cover. For ChatGPT subscription refusals, use models from
   active API providers outside the subscription.
3. Select that profile in **Default fallback profile**. Galaris saves the choice immediately.
   Agents without a secondary profile inherit it. Clear the selection to remove the shared fallback.

Agent managers can choose a **Primary profile** and an optional **Secondary profile (fallback)**
in **Agents → Edit → Models**. This secondary profile takes precedence over the shared setting.
Failover uses the model assigned to the same use in the fallback profile, when configured.
The conversation or Work retains completed work. With the embedded harnesses, a work item continues
on the fallback model after a tool result while that model is available in the fallback profile.
A high-effort Work that starts on the standard model because no high-tier model is configured
uses the standard fallback. A new work item evaluates its primary profile again. LLM call logs show
the failover details.
[Fallback rules](../reference/functional-catalogue.md#fallback-profiles)

## Installing Galaris on Windows or Linux

The [desktop client](desktop.md) opens your Galaris server in a dedicated window.
Releases offering it include a Windows installer and Linux AppImage with update downloads
and a chosen restart. The optional Debian package requires manual upgrades.
A server and network connection are still required.

## Installing Galaris on Android or iPhone

Galaris is a Progressive Web App (PWA): it can be added to the home screen and launched from its own icon, like an application installed from a store. After an initial login from this icon, the session is automatically restored for 30 days of inactivity by default.

- on Android, installation is done from the Chrome menu;
- on iPhone, it is done in Safari using **Share**, then **Add to Home Screen**.

The address must be provided over HTTPS by the administrator. The PWA caches its interface, but conversations, work items, and other data remain online: Galaris is not an offline business application.

The [detailed PWA guide](pwa.md) describes installation step by step, updates, session security, and solutions to common problems.

<a id="ask-about-galaris"></a>
## Ask about Galaris in Chat

Open **Chat** and choose the **Galaris** assistant if it appears among your contacts, or another agent your team has given documentation access. Say what you want to do and which screen you are on. For example:

> I’m in Documents. How can I give a colleague read access to a private document? Tell me where to click and cite the section of the guide for the installed version.

For this example, the answer should point you to **Sharing** in the editor, then to the recipient search and the eye icon for read access. You can compare the steps with the [sharing guide](rich-content.md#share-document).

If a menu is missing, tell the agent your active role and which controls you can see. The [navigation guide](navigation.md#missing-action) explains what makes a menu visible. If the agent says it cannot consult the guides, the person who configures it can [check its documentation access](../admin/product-knowledge.md#enable-documentation).

<a id="first-mission"></a>
## Complete a guided first document

Try this with a few notes you would like an agent to turn into a document. After initial setup, open the Welcome page (`/welcome`) and find **Complete your first mission**. You need an active agent you can contact in Chat, permission to create a conversation and send messages, and access to Work monitoring and Document reading.

1. Select the agent, then **Summarize notes**. Replace the sample notes with your own. You can also choose **Prepare a document** or **Organize a project**.
2. Read the request and select **Start mission**. Galaris opens a conversation and assigns the work to the agent. The mission uses your configured models and may incur a cost.
3. If the agent needs clarification or approval, select **Open discussion**. Return to Welcome in the same browser tab and select **Refresh progress**.
4. When the document link appears, open it and review the summary. If the work item is finished and the link is missing, inspect the result in the discussion, check that the agent could save the document and that you can read it, then refresh progress.

If creating the conversation fails, first check whether it already appears in Chat. If only the send is unconfirmed, **Retry** reuses the same message to avoid starting a second mission.

## Creating Your First Work in the Interface

1. Open **Monitor → Activity → Work**, then **New Work**.
2. Give it a short label, such as “June invoice summary.”
3. Choose the Agent whose area of expertise matches the need.
4. Put the complete instruction in **Objective**: expected result, inputs, constraints, and desired verification.
5. Leave **Mode** and **Effort** set to **Auto** for a first attempt.
6. Click **Create & run**. **Create** alone saves a paused Work, which is useful for preparing or having the request reviewed before launch.

Service functions use Active, Blocked or On request policies. Handle one-time and permanent
approvals and **Always deny** decisions under **Monitor → Permissions**. Both can be removed
in the per-agent dashboard (`/permissions`); there is no global auto-approval mode. Consent
remains limited to its connection or action type and does not automatically authorize
agents receiving delegated work.
Conversation progress displays **Waiting for authorization** while approval is pending,
without presenting this suspension as an execution failure.
With the default policy, a screenshot requested in Chat needs tool approval first.
Then choose the screen or window to share on the desktop that sent the message.

From the list, click a work item to open its details. There you will find the current phase, delegated work items, Service calls, related Processes, known LLM costs, and final response. The pause and resume buttons act on the work tree. **Force finish** is an administrative recovery action for a genuinely blocked execution: it marks the work item as failed and releases its lease; it is not an ordinary cancellation of the external work.

A temporary provider error in DeepSeek triggers automatic continuation in the same session,
retaining recorded work. Work retry limits apply; an action whose outcome remains unknown
requires reconciliation before continuing. Partial text after an error does not complete a work item.

New executions and model messages wake their observers as soon as they are saved. For an
internal inference, pause and stop remain responsive even when the provider stops producing
text. Reopening monitoring reads the saved events without restarting generation; closing
a monitoring view alone does not stop it.

Executions without an explicit response budget automatically request the model's published
output capacity when known. Existing configured models need no extra setting. This avoids
small provider defaults; their physical limit still applies, and a cut-off response does
not complete the work item successfully.

If you replace work running on an external harness that acknowledges cancellations,
the new work waits for confirmation that its
predecessor has stopped. A network outage or Galaris restart does not automatically launch
the replacement: verification resumes from the saved information. A pause you requested
still applies after confirmation.

With the internal harness, three identical errors or three repeated calls without progress
prompt the agent to change approach, reread relevant skills, or check arguments. Services remain
available so the agent can continue; if it cannot proceed, it explains the repeated errors
and what remains blocked. Overall execution limits still apply.

With this harness, a tool error may remain visible while the agent continues working: it can verify the
state, correct the call, or choose another method. A failed external response does not
prove that a write had no effect; the agent must verify it before repeating it. Very
long results may reach the model as explicitly partial previews, with available
pagination information. Such a preview proves neither missing source data nor work success.

If the Agent invents a top-level parameter for a tool whose schema strictly lists its
accepted parameters, Galaris ignores it and tells the Agent which parameters are available
in the result. Nested objects and composed schemas retain their validation. A missing required parameter or an
invalid value still rejects the call; the Agent must correct it. Services that accept
free-form parameters retain them.

For a Hermès Agent configured with its own LLM provider, the work item and its result remain visible, but Galaris cannot display intermediate LLM calls or their detailed cost. This does not mean the work item was lost: these calls take place directly within Hermès.

When an agent delegates work, it checks the recipient's access to cited documents.
Missing access prevents work creation and identifies the recipient and required right.
The parent waits for child results before resuming consolidation; work items with matching
labels remain distinguishable by their references. An authorization answered from the
permissions page also displays its decision in Chat.

In Chat and in the authorization request details, recognized items appear by name.
When the name is interactive, click it to open the item in a dialog, subject to your
read permissions.

## The Three Forms of Request

### Discuss

Ask a question as you would ask a colleague. A short request with no external action is normally handled immediately in `standard` mode.

Example: “Explain the difference between a quote and an invoice.”

### Perform an Action

Specify the expected result, target, and useful constraints. If a Service is required, the Agent must actually call it; a simple statement such as “done” with no Service trace does not validate the action.

Example: “Send the `reunion.md` meeting report to the Alpha Project room.”

### Delegate a Long-Running Goal

Describe the final deliverable rather than a step-by-step conversation. When the driver allows it and the work contains several distinct units, the dispatcher may ask the planner to create a durable plan.

Example: “Compare these three offers, produce a reasoned table, verify the totals, and share the file in the Purchasing room.”

A planned Work remains finite work: it ends after the requested delivery. A **durable Goal** is different: Galaris launches successive cycles, evaluates progress after each cycle, and continues until success or explicit termination.

You may provide the desired outcome without knowing the method. The Agent can research,
experiment, improve existing work without external news and consult colleagues. It freely
organizes strategy and approaches in tracking, preserving reasons for decisions and rejected
approaches. After each work item, only the profile's decision model may choose to continue or finish.
It does not rewrite tracking or create reviews. A blocker keeps the Goal active for reassessment
on its schedule. Without a decision model, cycles continue without monitoring or automatic
completion. A model outage retains its diagnostic without stopping work. Each work item result is
passed to the next cycle. Human pauses and reply waits remain authoritative. Success depends on the original
criteria and available evidence; this mechanism does not guarantee solving every objective.

When a cycle depends on an unmade human choice, the Agent can ask the referrer and wait
for the reply. An already recorded decision should be read from its source; a fact needed
to make the choice should be checked before asking. Waiting does not mean the Goal is achieved.

The **Goals** tab lists regular Goals and shows the responsible agent’s avatar and name.
You can ask an authorized agent to run a native process on each cycle by giving it the exact
process code. The `goal_create` and `goal_update` tools take that code in `process_code`.
The responsible agent needs access to the process and must have `process_start` enabled
to select it. To return to ordinary work items, use `clear_process=true` in `goal_update`.
In **Cycles**, each cycle shows the applied decision, monitoring state and recorded evidence.
No review-opening action is offered.
Each agent receives a **Self-learning** Goal. The **Self-learning** tab uses the same layout
and filters. In **Edit**, choose a cadence in days, weeks, months or years. Cycles run once a
week by default. Tracking shows lessons from work during that period, access gaps and changes
applied to the agent's [personal skills](skills.md).
**Pause all** suspends new cycles in the current tab, including manual runs. Running cycles
can finish, and individual pauses remain in effect.

**Fixed dates in the agenda** supports recurrence in a chosen timezone. The **Goals** layer
in the [Agenda](calendar.md) shows future passages, then the exact cycle
and Work for each elapsed passage. Configuration changes preserve the past and replace
only future planning.
Opening details does not load the full history: the **Cycles** tab retrieves its page when
opened. Live updates preserve the selection and previously displayed information. If loading
fails, an error message and **Retry** let you recover. A concurrent edit does not replace your
draft: saving reports the revision conflict to prevent overwriting a newer version.
With Goal editing privileges, the **Categories** tab lets you create, rename and delete
personal categories. Choose an optional category when creating or editing a Goal, then use
the **Category** filter to find classified Goals or **Uncategorized**. Each Goal has at most
one category. The list groups Goals under category headings, always in alphabetical order,
with **Uncategorized** last. Clicking the **Agent** column sorts Agents within each category
without changing the category order, including across result pages.
Only its creator can see and edit a category, including between administrators;
classification does not change access to the Goal. Category deletion is audited and retains
the Goals while removing their classification.

All sub-goals inherit their root Goal’s classification, even when they have their own category
or the root is uncategorized. Filtering and sorting use this inherited classification and keep
each parent before its descendants. A sub-goal retains its own category, which applies again
when detached from its parent. Changing the root’s category therefore reclassifies its entire
branch without overwriting individual categories.

Each work item result retains its evidence and useful context for the next cycle. Monitoring does
not rewrite the tracking Document. A requested delivery still requires its authorized action.

In **Preferences → Instructions**, authorized users can customize the `CONTINUE`/`STOP`
decision prompt. Changes apply to subsequent judgements and cannot enable text synthesis
or reviews. **Restore default** restores the Galaris instructions.

When an Agentic HR Agent has the corresponding management capabilities, you can ask it, for example:

> Give the Sales Agent the durable Goal “Structure prospect tracking,” with the Management Agent as the referent, then tell me how it is progressing.

The HR Agent can then create the Goal with a distinct owner and referent, list or search an Agent’s Goals, view their tracking and cycles, modify them, pause them, resume them, trigger a cycle immediately, close them, or delete them when no cycle is in progress. Sensitive changes use the Goal’s current revision so as not to overwrite a concurrent change.

The single **Skills** Service has four server-owned scopes: `usage` to use authorized generic
packages and active personal packages; `personal` to manage the agent's own packages; and
`team` to also manage packages and generic permissions for agents in any of its teams;
`all` to administer the entire catalogue and all permissions. Writes require an active Skills
connection. Agents cannot increase their own scope. `skill_read` reads the central `SKILL.md`;
references and other files use File Sharing.
To ask an agent to create its own skill, describe the desired procedure: it creates a valid
`SKILL.md` with `file_create` in its personal namespace without requiring advance approval
of a package URI that does not exist yet. File Sharing delegates to Skills, which checks the
management scope and enables the package for its owner only. This private creation grants
neither generic publication nor access to the services described in the procedure.
A personal package uses
`galaris://skill/personnal/<agent_id>/<code>/` and stays private: even an administrator cannot
assign it to another agent. Explicit ownership release requires a revision and operation ID,
turns it into a generic package and enables it for nobody. Replaying the operation preserves
permissions configured since conversion. Loading changes apply to the next execution;
instructions already loaded remain in the current context.

In the **Skills** and **Personal skills** lists, left-click a row or card to open the skill for reading.
Right-click opens its action menu; Shift+F10 from a row action button also opens it.
Choose **View** to read the skill, its files and references. Available actions respect your
permissions; direct action buttons keep their own behavior.
With skill editing and global agent management privileges, **Disable for everyone** hides a
generic package, including a system package, from every agent's usable skills regardless of
their grants. Files and assignments are preserved for reactivation; MCP management remains
available with the required permissions and administrative view.
With skill editing and global agent management privileges, **Make personal** lets you select
one owner for a non-system skill. Confirmation removes all its individual authorizations,
global activation and category, then enables it only for that owner. Files and the label are
preserved. If the owner already has the same code, choose another code; no skill is overwritten.

In **Skills → Personal skills**, inspect private packages owned by agents within your
management scope, even when Dream is disabled. The list shows the owner, activation,
validity, files and last modification. Filter by agent or search by name/code, then use
**View** to read `SKILL.md` and its references. Configure the scope in **Services → Connections →
edit the Skills connection → Management scope**, choosing `usage`, `personal`, `team` or `all`.
This parameter belongs to the connection and has no global inheritance; editing it requires
connection editing and global agent management. An agent in three teams can administer agents
included in at least one of those teams. With skill editing privileges, the detail view
lets you edit the label and text files, enable/disable the package for its owner, and
delete it after confirmation. In a row or card menu, **Edit** opens the detail directly
for editing; **View** opens the content for reading. With editing privileges, the label is
editable immediately: **Save** can store it alone without changing any file. **Edit** also
enables content editing and preserves the label already entered. Text files use the code
editor with syntax highlighting for their extension. **Save** then stores label and content
together; **Cancel** discards changes. A revision conflict preserves your draft: copy it if needed,
then close and reopen the detail before continuing. The **Owner agent**
field uses the standard selector for agents within your management scope. Select another agent,
save any pending label/content edits, then confirm **Change owner**. Transfer preserves the content
and enables the skill only for the new owner, revoking the previous owner's access. A code already
used by the recipient is rejected without overwriting: choose another code in the confirmation.
A global administrator can **Convert
to generic skill**, choose an available code, and confirm ownership release. Conversion
enables it for nobody; configure distribution in the generic library afterwards. Retrying
conversion preserves the same receipt while its confirmation stays open. Personal creation
remains an agent action. Personal packages cannot be shared.

### Delegating administration to an agent

When first created, the **Galaris** assistant receives global management scope (`all`) for
Services, Agent and Skills. On Chat, `all` sets the inter-agent communication scope.
These connections start active.
Other internal services without a separately configured external account, including Topics,
also start active, with native functions enabled. Model prerequisites and resource permissions
still apply.
Later synchronizations preserve your restrictions and deactivations; configure an
already initialized assistant through each connection's form.

Other agents cannot exchange messages, files or work items with this assistant, even with global
scope or a shared team: they receive an explicit permission refusal. Its internal identity
survives renaming; naming another agent “Galaris” does not protect that agent.

In **Services → Authorizations → Management scope**,
`services.management_scope` sets delegation for the services that offer it.
Available levels depend on the service and include `usage` (no administration),
`personal` (own resources), `team` (agents sharing an active team) and `all` (global).
Only a human with connection editing and global agent management may change this local
value. Function permissions still apply. Team removals take effect on the next call.
**Processes** and **Goals** start active for every agent with personal scope.
**Agent** and **Services** start active in `usage` mode for directory and tool discovery.
Their administrative commands require explicit delegation.

In service administration, personal and team scopes apply to connections. Shared definitions
and global settings require `all`. The **Services** scope also applies to conversations,
model calls and incidents. **Work** and **Documents** have their own personal scope by default.
Process definitions follow their assigned agent, runs their launcher
and Goals their responsible agent.

Agent only offers `usage`, `team`, `all`. Team scope allows creation in an explicitly
selected team of the caller, bounded by the human manager's rights. Even with global
scope, an agent cannot administer itself or indirectly change its own title or team
through a shared-reference mutation. Administrative delegation remains human-only.

An inactive connection grants no administration. Without a local setting, an active
connection uses its service's default. See the [service administration guide](../admin/service-administration.md#built-in-service-scopes)
for each service's scope.

### Using a Messaging System

By default, the **Galaris** Agent receives `galaris-lab`, `galaris-knowledge` and
`galaris-plugin-development` individually. Global assignment for these skills is disabled.
Permissions remain configurable, and updates preserve previously saved choices.

The **Messenger** entry opens Galaris’s native messaging system when it is enabled and your role has the necessary permissions. You can create separate direct conversations with an Agent, search rooms, track unread messages, reply, attach a file, record a voice note, and start a browser call. The **Activity** panel shows publishable steps and Services from the round. Archiving a conversation removes it from the current list without deleting its history; you can find it again in the archives. Internal messaging does not offer group creation or participant management.

In a text conversation, you can ask the agent about its goals, work items, processes, and
upcoming appointments. It uses the available context and authorized operations to
verify details.

On Android, including the installed PWA, use the phone’s physical buttons to adjust system
volume during a call. Galaris retains Web Audio playback and echo reduction; output opens
after microphone activation to follow Android’s communication mode. Galaris no longer has
an internal volume setting, and previous local settings are ignored. If playback is blocked,
tap **Enable audio**. Android and the browser still manage actual volume routing and Bluetooth profiles.

Switching conversations updates the browser address. **Back** and **Forward** return to
visited conversations; going back before the first opening returns to the Chat home.
Selecting the current conversation again does not add a visit. Any open document is saved
before switching; if saving fails, the conversation and document draft stay open.

If the HTTP response is lost after you send a message, Chat looks for the message in recent history or recognizes its live event. Finding the message confirms delivery and preserves your next draft.

Text and selected attachments remain in the composer until sending is confirmed. After an
error, you can retry without entering them again; an unchanged retry keeps the message identity
to avoid a second admission if the first send was already received. Once confirmed, a slow or
unavailable conversation refresh does not block the next send or attachment selection.
Text is saved immediately in browser local storage, files in IndexedDB, and the draft
is synchronized to the server every two seconds while editing. Attachment uploads start
when selected. **Post** uses local bytes and already uploaded attachments without waiting
for autosave. Reloading, switching conversations or returning from a document restores the
draft for that login session, account and conversation. Saving outages and conflicts recover
in the background, without error messages or confirmation; a nonempty local draft takes
priority when the server holds a different version. Login sessions have separate drafts.
Each current draft has no history; its saved content is cleared after confirmed sending while preserving
edits made during that send. Clearing browser data removes edits that have not yet reached
the server.

In messages, clicking a work item, Contact, Goal, Topic or conversation card opens its usual
dialog. This also works for resources added as internal attachments. Existing read and
edit permissions still apply.

In native Chat, the small buttons beside “Thinking” control that response: **Pause** saves
progress, **Resume** continues from it, and **Stop** removes the Agent’s response from the
round, including its provisional text. Your message remains visible. **Reply now** requests an answer using available
information, without new tools. An already running tool finishes before stopping; completed
actions are preserved. Resuming uncertain previous effects is refused. Paused responses
remain visible after reopening; stopped responses remain absent, and you can send a new
request. Background work items and Processes have their own controls.

After your message is admitted, “Thinking” appears as soon as the interface
receives the queued round, before its first fragments. A response already in
progress remains visible if you send another request.

In a private conversation, send `@deep` on its own to turn the mode on or off.
You can also start a message with `@deep` to enable the mode and send your request
directly to the selected harness. The harness receives the text as entered, with
the optional activation prefix removed. If you use dictation, Chat transcribes the
audio before sending. The command is available in the composer menu. The header
shows **Deep** while the mode is enabled. If another tab changes the mode before you send,
Chat updates the badge and keeps your draft, including a standalone `@deep` command.
Check the displayed mode before sending again. A new Deep message replaces the previous
request if no final reply has been recorded. An action already underway may take a short
time to stop.
Received fragments appear in the agent’s
bubble even while the harness pauses.
Deep replies keep their **Deep** badge right after **Details** when the mode is
turned off. The bar shows recent actions. Expand it to see earlier actions and
any available approvals. If an execution fails, the available reason
appears below the bar. Chat resumes displaying activity after reconnecting. See
[Deep conversations in the catalogue](../reference/functional-catalogue.md#deep-conversations) for
tool activity and links from LLM calls.

With **Claude Agent**, Deep uses Galaris Memory to recall your preferences and decisions.
If the agent has an active SSH Console, Claude can also recover its working notes in
a new session with the same requester. You can explicitly ask it to retain a lasting
fact in Galaris Memory. See the [Claude Agent guide](../components/claude-agent.md).

- When you link a Console checkout to the conversation, Claude reads its root `CLAUDE.md` on each new Deep turn.
- During a turn, send `@steer` followed by the new instruction. Claude waits for any action already underway to settle, interrupts the turn when possible, and handles the instruction in the same session. Pending approvals follow their usual flow.
- On a completed response, choose **Branch from this response**. A new Deep conversation picks up the history at that point. It reuses the checkout if you and the agent still have edit access.

Before you select a conversation, the Chat home screen first shows **Conversations**,
with the same list as the chat window's **Conversations** section, including older and empty
ones, with the usual pagination. From a conversation, use the **Chat home** button (arrow and grid)
at the top left of the panel above the list. On mobile, open **Details** first.
On desktop, agents remain below the conversations. On mobile, use the **Contacts** tab to go
straight to **Who would you like to talk to?**. An animated indicator updates in real time
when an agent is working on a conversation you can access or a work item you have permission to see.
Click an agent to open a new conversation with that agent preselected, then confirm its name
and preferences. The suggested name accounts for your existing conversations with that agent,
including archived ones: if the name is already taken, Galaris adds **(2)**, **(3)**, and so on.
You can edit the name; availability is checked again on creation and a suffix is added if needed.
**Conversations** appear as cards with the agent, unread messages and
the date of the last message. Previews respect your privacy preference. On this home screen,
search and filters remain visible. Use **With whom?** to find conversations with a selected
agent or person. **View conversations as** switches to an agent’s own view when you have permission.
The external-channel and archive filters are still available. Cards adapt to the available
width and use one column on phones.
The **Unread conversations** button shows the menu count and lists unarchived internal chat
conversations with unread messages. It clears the current search. Click it again to return
to the previous filters. Archived conversations are excluded from unread and pending question
counts and display neither badge, even when you choose to show them in the list.
Agents and conversations load in pages of 50. Each list shows pagination only above
50 results, with a choice of 10, 20, 50, 100 or 500 items per page. Changing a filter returns
conversations to the first page.

The panel sections appear in this order: **Conversations, Documents, work items, Processes**.
They open automatically when they contain items and collapse when empty. You can collapse them
manually; an ordinary refresh does not reopen them.
The search button in the **Documents** header finds accessible documents.
The conversation bell opens a menu to enable or disable notifications on this device
and mute or restore notifications for the conversation.
The conversation actually displayed stays silent in both Chat and Documents: no sound,
toast or system push. Opening a conversation also closes its existing notifications.
Visible messages are marked as read; other conversations keep notifying according to
your preferences.
The **+** button in the same header creates a document even when the section
is collapsed, provided you have edit permission.

On desktop, when a document is open alongside the conversation, each message also gives the
Agent the last text selection in that document, the last cursor position, and an excerpt of
the area visible when you send. Select a passage with the mouse or keyboard, then write
“rephrase this passage”; moving to the message field preserves that reference. The same
mechanism works from Documents on desktop and mobile. Context includes the document UUID,
saved revision and start/end offsets in the displayed text. Read-only documents also support
this. Datasets have their own editor. Long excerpts are truncated.
Switching documents or replacing content invalidates previous positions; closing the pane stops
sending this context. The internals of embedded applications are not inspected. The Agent’s
document permissions remain unchanged.

In the **Conversations** header, the filter button to the left of **+** shows or hides
the **Me / agents** selector, search field, and external and archived conversation checkboxes.
This area is hidden by default; hiding it preserves the filters. **+** creates a conversation
subject to your permissions.
On the Chat home page and in the conversation list, the orange **Reply needed** badge
marks rooms with a question waiting for your reply. It stays visible after reading and
disappears when the question is handled or expires.
In the sidebar, the orange **Chat** counter shows how many questions need your reply.
It appears to the left of the unread-message counter.
The **Work** section retains work items linked to the displayed messages and their delegated work items.
It also shows the Agent’s ongoing work items and work items awaiting a reply, including work created
elsewhere or before the visible messages, even in an empty conversation. Queued work items and
automatic waits remain visible; completed or manually paused work from elsewhere is not
added. The list updates live, and clicking a work item opens its details, subject to your read permissions.

Requesting work again does not systematically retry an older failed Work. The Agent must inspect
the error and partial results: it can retry the same Work when you explicitly request it or the
failure's cause has been corrected. If the approach or instructions must change, it prefers a new
Work taking the failure and your corrections into account, through a channel that allows work items.
Manual retry also remains available from the work item detail view.

A native conversation never opens a work item, even if the message explicitly requests it. It can, however, launch a configured Process. To delegate durable work to a work item, use the work items page or another channel whose admission policy allows it.

If your organization connects Nextcloud Talk, Matrix, OneBot, Telegram, or WhatsApp Business, send your request to the Agent’s account in the designated room. Configured platforms can operate simultaneously, and the response returns through the original connection and conversation. Avoid resending a slow request multiple times: instead, open the created Work or Process, or ask for its status.

Goal-cycle messages use the messaging connection selected for the Goal's referrer. Keeping
Nextcloud Talk active therefore does not redirect messages from a Goal assigned to internal Chat.
For an outgoing message without a fixed channel, Galaris uses the recipient's latest inbound
exchange, then internal Chat by default. The Agent may explicitly request another channel.

In **Services → Connections → edit the messaging connection**, a global manager can set
**Inter-agent communication** (`services.management_scope`): **None** (`none`),
**Agents in its teams** (`team`) or **All agents** (`all`). The default `team` preserves
sending to agents who share at least one team. On every channel, the sender's scope determines
which colleagues they can contact. The recipient needs an active connection to the same Service,
set to `team` or `all`. External channels use their own connections even when internal Chat
is disabled. Human contacts follow their own policy.

When a work item asks another Agent for help over the internal channel, it creates a tracked request
and waits for its result, without requiring a conversation with a human. Follow the request
through its work item link. Acceptance confirms neither the colleague's reply nor completion of the
requested action; contact and sharing permissions still apply.

Attachments remain files. Specify their name and the expected action: “read,” “modify,” “compare,” “return,” or “share.” For a large file, the Agent may transfer it without loading all its content into the model.

In a writable internal discussion, **Rename** changes an attachment’s name before or
after sending it. Documents offer the same action on their attachments when you can
edit them. Enter the complete name including the extension; file links and content
are preserved. Closing the form without confirming discards the draft.

To exchange files with agents from your PC, use a Nextcloud folder accessible to the agent's
connected account, synchronized or mounted on your computer. Specify the folder and file.
Names containing accents, spaces, `#`, `?`, and `%` are preserved. If you change a file while
the agent is editing it, the concurrent edit is rejected: the agent must read your version
before continuing. Search may continue across several pages; content search reports files it
could not examine. Generic deletion only removes individual files, never an entire folder.
An active connection with incomplete configuration remains unusable.

Samba and Windows shares are also available through the **Samba / SMB 2–3** bridge.
See the [Samba setup and usage journey](samba.md) to connect a share and manipulate
its files through the same File sharing functions.

The Agent interprets a resend request and selects the file and destination before sending.
A document open beside the chat provides context; its words never trigger automatic redelivery.
Attaching an image to a document and sending it back in the chat are separate requests.

### Understanding Short Conversations and Background Work

An unavailable conversation function does not prove that work items lack that capability.
For work beyond the conversation, the agent can start a work item to discover available means
and attempt the requested outcome, even when the method is still unknown. A matching assigned
Process retains priority. Rights, denials and pending approvals still apply; an unresolved
human choice requires clarification. This policy is shared by text, turn-based Voice and
native realtime Voice.

During an update or restart, an ongoing conversation automatically continues from its saved
state. You do not need to resend the message. Confirmed actions are retained and interruptions
do not consume attempts reserved for errors. If an external action or delivery remains
uncertain, execution tracking reports it for verification before repeating it.

An Agent can consult the agent directory during a conversation to identify a colleague and
their role, without creating a work item. Asking for a colleague's contribution follows the usual
action policy and contact permissions; reading a profile does not itself contact that Agent.

Conversations can use MCP tools that are enabled for conversation access. Galaris defines
the list for built-in Services. For custom Services, an administrator enables individual tools
from **Conversation tools** on its card under **Configure → Services & connections → Services**. Ordinary permissions
still apply, and work items use their own tool catalogue.

If a work item waits for your consent to read an email, answer its authorization request.
The Harness continues reading the same message once the work item resumes; denial keeps
its content private. Reading consent does not authorize sending an email.
If a Mail settings change blocked a work item, select **Retry** on that work item. If Galaris requests a
new approval, answer it to continue processing the original email. The result appears on the work item.
For work items created by inbound Mail polling and their child work items, Galaris routes calls that
would use a personal ChatGPT subscription to an eligible API model for the same usage.
It uses the agent’s secondary profile if set, or the default fallback profile otherwise.
A banner on the work item shows whether failover occurred or what to configure if no model is
suitable. The email sender remains visible as a contact in the journal.
To browse an agent’s mailbox yourself, open **Knowledge → Files**, select the provider Service
with the Mail protocol, then an IMAP folder
and a message. Your reading does not authorize the agent to process the email.

In a connection with the **Mail** protocol, **Allowed mail folders** lists the saved mailbox's folders with
checkboxes. Select the accessible folders or enable **Access to all folders** (the default).
**Reload folders** refreshes the list; the filter finds folders by name. Select each subfolder
separately. Save the connection to apply your selection. Loading failures preserve your choices.
The global setting can be overridden per connection unless forced.
Excluding `INBOX` suspends automatic polling. To archive sent messages, also
allow your server's Sent folder.

Reading a Skill already available in the DeepSeek Harness does not request mutation consent.
Operations that modify files retain their authorization requirement.

A received message is no longer systematically turned into a work item. The conversational controller aggregates messages arriving in bursts, reconstructs the useful history, and prepares a short response. When a Service must produce a lasting effect or work will take time, it creates a background Work or Process and gives you its reference.

In **Monitor → Activity → Text conversations**, you can see processed or pending messages, rounds, their attempts, LLM calls, delivery, and any errors. A response between two Agents is admitted only when a fresh request is waiting for it; this safeguard prevents automatic loops of polite exchanges.

Execution details show time to the first observed text or tool call, split into time within
and between LLM calls. For work items, preparation, admission and waiting before the first claim
remain separate. “Not measured” means the required evidence is missing; these server timings
do not prove delivery.

### Talking to an Agent in Real Time

When Matrix or Nextcloud Talk and a voice capability are configured, an Agent can participate in a call. Depending on the voice selected on its profile, Galaris uses either the transcription → Agent → synthesis pipeline or a low-latency native audio session. The second mode may retain no intermediate transcription: the absence of text in a native turn therefore does not indicate a lost call.

Agent hangup requires the `voice_call_stop` permission. Open **Services → Authorizations**,
select the **Chat** connection, search for `voice_call_stop`, and choose **Active**
for this connection or
under **Global (all)**. Explicit **Ask** and **Blocked** choices still override the
software default. An approval request also offers **Always allow this function**,
limited to that connection.

For incoming calls, set **Automatically answer voice calls** on the Chat connection.

In transcription → Agent → synthesis mode, listening stays active during transcription:
you can speak again without waiting for its result. Local speech detection limits noise
activations while preserving natural pauses. An empty transcript creates neither a message
nor an Agent response.
If a noise still triggers detection during playback, audio pauses. An empty
transcript resumes playback at the interrupted position. A nonempty final
transcript stops the old playback and starts the response to the new message.

In chat, a **Listening** bubble appears as soon as speech is detected. With a realtime
transcription model such as Scribe v2 Realtime, its text updates while you speak.
Otherwise, the text appears all at once when transcription is ready. The final
message replaces the listening bubble.

The **Phone Calls** tab shows active or completed calls, their turns, interruptions, responses, LLM calls, and errors. A voice turn can also create a background Work; it then appears in the **Work** tab and continues after the call ends.

The voice selected in the Agent record determines the call mode. A realtime voice opens a native
audio session with its provider. A speech synthesis resource uses Rig Core between transcription
and synthesis.

In a turn's detail in **Phone Calls**, agent managers with Work edit permission can
**Force hangup** audio processing. Confirmation retains history; pending teardown
remains explicit. Deleting a turn retains its content until audio cleanup completes.
Reopening follows the persisted request through temporary service interruptions.

### Composing a Track with Eleven Music

With an Eleven Music model in the agent's Multimedia profile, ask for a track and provide the
sections, their durations, the lyrics to use, and a file destination. The agent tracks the
generation until the file is saved there. A temporary tracking failure leaves the generation
waiting while Galaris retries. See the [Multimedia guide](../components/multimedia.md).

### Generating a Video from Images with Seedance

With a BytePlus Seedance model in the agent's Multimedia profile, attach an opening image
and optionally an ending image. Describe the scene and specify the file destination.
The agent uses the attachment URIs and tracks generation until the video is delivered.
See the [Multimedia guide](../components/multimedia.md).

### Summarizing Audio, Video, or a YouTube Video

With the Multimedia Service and a configured video specialist, the Agent can analyse both
the visuals and speech of a meeting recording in one `video_read` call. Attach the video and,
when available, its SRT or WebVTT subtitle file: the Agent supplies it as `subtitles_uri`.
This file takes priority, followed by embedded text subtitles, then transcription using the
Agent's configured speech-to-text model. The result supplies visual analysis and text separately,
with provenance, available timestamps and coverage limitations. Subtitles burned into video
frames are not extracted by this pipeline. Without audio or when transcription is unavailable,
visual analysis remains possible and the missing text is explicit. Video reading is limited to
32 MB and twenty minutes; for longer meetings or a complete saved transcript, use the Audio
journey below. The video specialist receives an excerpt bounded by its prompt budget; text
returned to the Agent is limited to 120,000 characters, with an explicit truncation indicator.
Speech-to-text calls are accounted separately from the video analysis cost.

In conversation, the agent's LLM profile needs the corresponding model. Use `audio_listen` for
sounds, music or tone of voice and `audio_transcribe` for spoken words. If the transcription tool
is available and authorized, attach the recording and request the expected deliverable. For example:

> Transcribe `reunion-projet.mp4`, then summarize the topics discussed, decisions, owners, and actions with their deadlines. Also retain the complete transcription.

To process only the beginning, ask for example “Transcribe only the first two minutes”. The Agent
uses `audio_transcribe(..., minutes=2)`; `minutes=0.5` means thirty seconds. Without a limit, the
entire source is processed. Audio is cropped before upload to the transcription model and the
original remains unchanged. A limit longer than the recording simply processes all available
content. For YouTube, selection follows caption timestamps; a caption spanning the cutoff
remains complete.

The same Service accepts a public YouTube URL directly. You therefore only need to ask, for example:

> Summarize this video in French, identify its main ideas, and retain the useful timestamps:
> `https://www.youtube.com/watch?v=…`

Galaris processes the media as a large resource: it retains the original Service URI without copying its bytes into the conversation, temporarily materializes it, extracts its first audio track, ignores the video, and normalizes the sound to mono 32 kHz MP3 at 96 kbit/s. The transcription model receives this normalized audio file, and Galaris writes its result to a `.txt` file.

Beyond approximately 10 minutes, Galaris warns you that processing will take longer, splits the audio into segments, transcribes and summarizes each segment, then merges these summaries into an overall `.summary.md` summary. The Agent reads this short summary to respond to you; the complete verbatim remains available without being loaded in full into its context. If the meeting is extremely long, several levels of reduction are applied automatically.

For a YouTube URL, Galaris does not download the video and does not use the transcription model. It retrieves an already available subtitle track, preferring manual subtitles in the requested language and then accepting automatic subtitles or another language. The `youtube-<identifier>.txt` file indicates the language, whether the track is manual or automatic, the source, and the timestamps. A long video also produces `youtube-<identifier>.summary.md`, which the Agent uses to respond without loading the entire text.

HTTPS URLs for `youtube.com/watch`, `youtu.be`, `shorts`, `live`, and `embed` are recognized. The video must be public and provide accessible subtitles. A private, restricted, or subtitle-free video produces an explicit error; Galaris does not automatically download its audio track as a fallback.

The main audio and video formats recognized by PyAV are accepted; a corrupted, unreadable file or a file without an audio track produces an explicit error. You can specify the language of the recording, but automatic detection remains available.

Normalization greatly reduces the size of a video, WAV, or high-bitrate media. It does not necessarily reduce the transcription provider’s charge when the provider bills based on recording duration rather than transmitted volume.

### Analysing a large document source

Attach the file or supply an accessible URI and ask a precise question with the expected references:

> Analyse this report in batches, identify decisions and figures in its last pages,
> cite source pages and state which parts could not be read.

The agent can start a durable document analysis, read progress and coverage and request cancellation.
Completed batches are retained; interrupted billable inference is never automatically replayed.
The analysis belongs to the model service and does not appear as a business Process. Source access
and version remain checked; moving or modifying the file can invalidate results. Coverage describes
units supplied to the model without certifying answer accuracy. See
[reading formats and limits](../dev/document-qualification.md).

For an important table, amount or quotation, request page references and check them
against the original file, even when coverage includes every page. Attachments inside
an EML email or archive are not analysed recursively; attach the files to examine separately.

### Launching a Business Process

The **Processes** page shows internal BPMN processes and their runs.
Ask the agent to launch a Process with the required information and files. Internal Process
pages are for editing and monitoring; launch takes place through Chat without a manual launch
form. Human activities ask through messaging, and an answer continues the existing run.

To ask for a file to be added to a compatible execution, provide the run URI and the desired
file. The agent resolves its attachments collection from the authorized run; Process
permissions and the execution's current state still apply.

The [internal Process guide](internal-processes.md) explains actors, variables, branches,
run data and controls. Administrators integrating external software use the
[engine guide](../dev/process-engines.md).

Technical tool catalogue refresh does not appear on this screen. If the Agent reports a
partially refreshed catalogue, ask it to retry refresh for the indicated agents without
repeating the configuration change that was already saved.

A local cancellation does not always guarantee that the external engine will stop immediately. When the interface indicates that the remote execution may continue, check the target service before relaunching the Process.

## Memory, Documents, and Topics

During a conversation, the agent can answer without adding memories when the evidence is
weak. A specific question or a document title helps retrieve the relevant passage. To return
to the most recently used document, ask “Reopen our last document”. You can also give its
exact URI.

When you ask where an organization meets, memory favors passages connecting the
organization to the venue, including passages in French. For a question such as
“Who is Inès Castor?”, a group note that does not mention her can stay out of the context.

When you ask how to resume a job, the agent can retrieve the steps and a prerequisite
recorded in a separate memory. For a question about last week, a date at the start
of a short memory can identify when the event took place, even if it was recorded later.

Each agent-produced memory contains one structured fact: for example, a contact link,
the property `preferred_language` and the value `en`. Author and source evidence stay separate.
Emails, phones, addresses and messaging identifiers belong in **Contacts**; agents can still
search those cards. Direct resource representations are managed through their source resource.
An ordinary memory linked to a card remains forgettable in Memory.

In conversation, “my email” refers to the identified correspondent's card. A short “yes” or
“thanks” does not replace the person mentioned before a follow-up. You can also cite a
`document://` or `memory://` link inside a sentence; it remains usable after a long preamble,
subject to the agent's current access rights.

Files uploaded to Documents and Chat use shared internal storage. Existing links and access
rights remain valid after migration. An agent can also create an independent private file
with `file_create`, `path="file://"` and a readable name. External references such as Nextcloud
retain their provider and are never imported by migration. See
[storage and backups](../dev/file-storage.md).

To personalise a document icon, click its icon in the editor header.
In the list and tree, clicking the icon simply opens the document.
For a folder, open its icon picker. Use the **+** button to
upload an image in Text or Data documents: SVG, PNG, JPEG, GIF, WebP, AVIF, BMP or ICO.
Other recognised formats, such as TIFF, are converted to PNG. Icons have no specific
file size limit. SVGs containing scripts, external content or stylesheets remain prohibited.
Import and save failures stay visible in the picker so you can retry.

Agent selectors follow alphabetical order by first name, then last name. The last selected
agent is kept in frontend memory and offered when moving to another page, including between
**Memory** and **Contacts**, provided it remains available and authorized. An empty choice
or **All agents** does not replace the remembered agent. An explicit selection, including
one in a link, takes precedence. A full reload or logout clears this choice.

Memory search preserves the current contact context in text conversations, voice calls and their
associated work items. Memory commands and agent searches use the same context.

Recent conversation memory is reconstructed automatically. For durable context, Galaris can inject a bounded reminder of relevant memories before execution. If semantic search is unavailable, the interface indicates the fallback to lexical search.

For resumed projects, prior decisions or preferences, agents are instructed to search for missing
evidence before answering. The temporal agenda and ordinary Memory brief have separate budgets;
further occurrences remain accessible. Corrections preserve old evidence unless erasure is explicit.

A memory's details include **Temporality (optional)**. Enter only meaningful components:
day, month, year, weekday, hour and minute. Empty fields are unrestricted: day 27 and month 9
mean every September 27; adding a year restricts the match to that year. A date without a time
matches the whole day. Hour 9 without a minute matches 9:00–9:59. The timezone is configured globally for Galaris (`TZ`);
it cannot be changed in this form. An interpretation appears below the fields;
**Remove temporality** preserves the memory and its content.

Current and upcoming matches appear in the Agenda’s **Memory** source and the shared agent temporal
context under the same access and contact rules. **Preferences → Memory → Agent temporal context**
configures the horizon and maximum occurrence count (10 days and 10 events across sources by default).
The ordinary Memory brief no longer injects these items separately. Calendar tools inspect other
periods; `memory_upcoming` retains its compatibility read. No Work, notification, availability
reservation or expiration is created. Agents and Dream reserve anchors for intended reminders (appointments,
birthdays or habits). A historical date stays in the prose and does not itself justify an anchor.
Adding an anchor reserves automatic presentation for the temporal agenda.
Undated memories continue through ordinary relevance search.

In **Memory → List**, the temporal filter always applies, starting with the first search. A single
date and time field is prefilled with the current instant in Galaris's global timezone. Edit it and click **Apply**
to check that exact instant, with no lookahead or timezone to enter. The list unites two independent
selections: **undated memories** matching text, topic and interlocutor filters, and **dated memories**
matching the target time regardless of those other filters. Dated memories outside their period are excluded.
The target date appears in the filter; dated results display their matching time in Galaris's global timezone, independently of the browser.
The field is required and the filter cannot be disabled. The simulation
uses current memories, validity and access rights; it does not reconstruct historical state.

Search is integrated into **List**; the two tabs are **List** and **Graph**.
A text query uses lexical and semantic recall under the selected filters. Relevant results
are bounded to 500 undated memories. Calendar matches are added independently of that limit.
The combined results can be paginated and sorted without duplicates; calendar matches appear first by default. A message asks you
to refine the search when this selection is truncated and indicates fallback to matching words
when semantic search is unavailable. With no text, the list browses all undated memories matching
the filters, plus calendar matches.

At a close zoom, visible files, attachments and HTML documents show their thumbnail instead of
the turquoise square, at a larger size. Ready previews load first; missing previews are
generated progressively. Image counts adapt to client capabilities;
distant images are hidden and cached for reuse when returning nearby. Unavailable previews
keep the square. A preview obtained in the details also appears in the graph.
Thumbnails retain their proportions within 320 × 320 pixels; the graph displays these
images directly without recompressing them. Loading thumbnails preserves node positions.
Audio files display a musical note inside their turquoise square. Datasets keep their
document symbol.

Clicking a node opens its modal directly, showing its kind, visibility, access count and
last activity. Graph links open neighboring nodes; folders and conversations have a modal
for their metadata and relationships. Closing with the button or backdrop returns to the
graph with its viewport preserved.

The **Graph** tab displays the 3D map exclusively.
3D displays pages as they arrive, starting with File Share roots, topics and contacts,
then folders/directories, documents and details. All known directories load on opening.
Approach a directory to load its known files, in pages of at most 500;
visited branches return when reopening. Their depth follows
local distances rather than distant fixed levels. A link disappears when either node
passes behind the camera. The map uses folder SVGs, file and media glyphs, borders,
relation colors, curves and relative widths. Links are thicker for visibility, and long links use
more segments to preserve their curve. Labels have no background.
Distant nodes are roughly half the size of nearby nodes.
In 3D, a left click without movement opens the node. Hold the left button and drag to
orbit the pointed node without centering it on screen. If the press starts on the background,
dragging pans the graph until release without rotating. Panning follows mouse movement near
nodes even after zoom, with a stable speed throughout the drag. Releasing after moving never opens a modal, even when returning
to the starting point. Right-drag pans. The wheel moves the camera toward the pointer:
the aimed point stays under the cursor while approaching or backing away, without rotation.
Pinch and zoom buttons move along the central viewing axis. You can pass a node and keep travelling through the graph. Moving
back to the overview shows the entire graph centered. 3D framing fills the available
space according to width, height and depth, with a margin to keep glyphs fully visible.
Arrow keys select a visible node, **Enter** opens its details, and **Home** centers the
whole graph. The camera is saved for reopening. If 3D rendering is unavailable,
a message offers to check WebGL support and retry.
Dense areas can also show a **Group of N items**, even without a shared Topic.
Click its marker to approach and reveal the members; moving back groups them again.
These display groups do not change memories or their relationships.

Items hidden by a filter, folding or framing enlarge their visible representatives, up to
**four times their normal diameter**, with diminishing growth. Their weight follows confirmed
links and hidden parents; it is shared between the nearest representatives when there are
several. Known directory children that have not loaded yet also contribute. Captions of
representatives with hidden items always remain visible, including distant and dense views.
As items reappear,
their contribution disappears without changing their coordinates. The **hidden items** count
also reports items without a visible representative; hover captions indicate the hidden items
linked to a node. Inaccessible resources do not contribute to the calculation.

In **Graph**, branches with at least eight items exclusively linked to the same anchor are
represented by a larger anchor and a count. Zoom in or click the group to see its items;
the **Zoom in** and **Zoom out** buttons are keyboard accessible.
**Reset node positions**, to the left of **Auto refresh**, replaces saved positions for the
current context with an automatic layout and fits the view. Node kind filters are kept;
the new positions are saved for reopening. Zooming out and **Fit graph to viewport**
fold the branches. Zooming, unfolding and closing node details preserve positions.
A worker prepares placement; orbiting and zooming start no simulation. Clicking a group
frames its anchor. Zooming out hides detailed links and some ordinary titles; zoom back
in to restore them.
Memories sharing exactly the same relationships to structural anchors are also grouped;
each group retains connections to every anchor. Symbols have two base display sizes,
distant and near: further zoom beyond the near threshold spreads their positions without
enlarging them. Previews grow later, depending on the space between neighbors, up to the
thumbnail's actual pixel dimensions, never beyond them. Ordinary titles remain limited to avoid overlaps and remain available on hover or
selection; representatives of hidden items always retain their captions. All pages matching the filters load without a global node cap;
exclusive branches are folded on opening. Large maps place items near their anchors before
settling. The minimum zoom always fits and centers the entire graph, including after panning.
Zoom can then reach one million times this framing. Only nodes in the visible region are
drawn. Hiding a kind reorganizes and frames the remaining items; showing all kinds restores
the saved positions. All pages still load; network loading by visible region remains planned.

A document used with the same Agent remains a recall candidate after many ordinary exchanges.
The Agent recovers its reference, current title and revision, subject to current access rights.
Deleted or newly private documents are excluded. Recall remains bounded: provide an exact URI
if an older document cannot be found.

Each standalone memory remains private to its Agent and displays keywords, provenance and a
label derived from its content. A document retains its title, full content and access rights; its Memory
details show its current summary without separate history. **Open document** lets you edit
full content and sharing. The synthesis inherits current document permissions.
The list can be filtered by text, Topic, interlocutor and date; the graph shows memories
alongside documents, files, folders, contacts and Topics.

In **Memory**, authorized accounts can:

- search an Agent’s memories directly in List;
- view content, revisions, provenance, relationships, and uses;
- correct or archive an ordinary memory;
- share a document for reading or editing from its editor;
- create HTML working documents that evolve across multiple work items;
- explore the graph over a given period;
- permanently forget an item, an irreversible action reserved for the appropriate permissions.

Agents are encouraged to consider a Dataset when structured data can serve several
documents, calculations or work items. For example, a company record can hold its share capital
and currency for reuse in a presentation or budget. Agents prefer an existing Dataset,
preserve sources and uncertainty, and read current data when drafting. The choice remains
suited to the need: an isolated fact or short answer does not systematically require a
Dataset. Prose drafted from this data does not automatically update when the Dataset changes.

Agent profiles, Goals, and cycles are read-only projections: modify their source rather than their memory copy. Contacts retain the required messaging identity and manually entered coordinates and remain private to the owning Agent.

Agents have `contact_list`, `contact_get`, `contact_create` and `contact_update` in the
**Galaris** MCP service, in work items and conversations, subject to function permissions.
They can search and read their own cards, create a contact with an email, phone number or
postal address, then edit its name, phones and postal addresses. Updates preserve omitted
coordinates; empty lists clear them. Existing email and messaging identities are preserved.
Creation and updates require approval by default. Saving an email makes it a known contact
under the default inbound Mail policy.

With `messenger_search_users`, an agent can also discover every other agent and every active
Galaris user, even without prior exchanges. It can search by name, email, agent code or job title,
or an `agent:<ID>` / `user:<ID>` address. Multiple terms can be supplied in any order. This search
creates no private address-book entry and grants no permission to send; contact and conversation
access rules still apply.

In **Knowledge → Contacts**, select an agent and click a contact or its pencil action to edit
its display name. One display name applies to the entire contact. The dialog offers neither
direct account attachment nor account deletion: to group accounts, select two contacts with
the checkboxes and use **Merge two contacts**.
To separate an account, use **Split** in the contact dialog, then save. Each selected account
gets a separate contact with the same initial name and is preserved. Keep at least one account
on the original contact. Memories and history remain on that original contact; future messages
from the separated account resolve to its new contact. Cancel discards staged splitting.
A concurrent edit requires reopening the contact before retrying.

**Add contact** accepts a name and at least an email, phone number or postal address. You can store
multiple phone numbers and addresses, each with a label and country; an address contains street
and additional details, postal code, city and region. The country defaults to the explicit country
in **Preferences → Agent location**, for example “Lyon, France”, and remains editable for each entry.
If no explicit country is recognized, the field stays empty; language and timezone do not supply a
country. Later location changes do not rewrite existing entries. This address book remains private
to the selected agent: the correspondent does not need to be a user or an agent. Creation sends
no email, creates no account, and grants no access. An email address already in this agent’s address
book is rejected regardless of case. These actions require `CONTACT_EDIT` and management access to that agent.
Forgetting a contact and its linked memories also requires `MEMORY_EDIT`.

Phone numbers and addresses can also be edited on existing contacts and are included in contact
search. Merging retains distinct coordinates from both contacts. Splitting leaves them on the
original contact with its history; it does not automatically attribute them to the separated
identity. Incoming messages do not replace manually entered coordinates.

**Save detected contact details**, in Memory settings, enriches the private directory from human
or AI messages: emails, phone numbers, recognized postal addresses and explicit messaging identities.
Phone parsing uses the application's location country. Known coordinates trigger no model call.
For new coordinates, conversation context identifies the owner, then a decision selects an existing
contact or a new person. Processing runs in the background independently from the agent's reply and
requires the profile's decision and ultra-low text models. Postal addresses retain their complete
notation; patterns cover common French and English forms without guaranteeing every address.
Uncertain ownership creates no contact and never defaults to the sender.

While idle, Dream reviews possible duplicates above the **Shared similarity threshold**,
configured in Memory settings and defaulting to 92%. Memory acquisition, recall, duplicates and
contradictions use that same value. The model must establish the same person: a matching name or shared family address
is insufficient. Merging preserves coordinates, identities and conversation references. Dream
monitoring shows **Duplicate contact reconciliation**. Learned details remain private to the agent
and grant no additional resource access.

For internal Chat, the **Galaris user** identity is sufficient: no second internal messaging
identity is created. DbAdmin synchronization removes existing redundant internal aliases
without deleting the contact or its memories.

Manually created and split contacts retain their names and accounts across future messages.
Split contacts can be reunited by merging. If saving fails, the draft remains available for retry.
Cancel closes the dialog without saving the draft.

File entries remain empty until they have notes or a useful description.
Their technical metadata (URI, size, type, date, fingerprint) does not fill the description.

**Topics** group knowledge around a global subject, even if it comes from different rooms, work items, or calls. Dream performs this classification in the background; authorized accounts can also correct an item’s assignment. Dream can consolidate memories and separately analyze Work results to strengthen Skills specific to the Agent. A self-learned Skill is added to future executions only after reaching the configured evidence and score thresholds; the **Skills → Personal skills** page lets you view its evidence, edit its `SKILL.md`, and disable it.

Dream also associates documents and Datasets with topics. A topic's **Linked content** tab appears
first and opens by default, letting you open associated conversations, documents and Datasets you can read.
Work items have their own tab, and the **Memories** tab gathers linked memories with their previews and details.
Counters cover conversations, work items, memories, documents and Datasets; text and voice rounds are no longer shown separately.
Merging topics preserves these associations; deleting a topic preserves its resources. Topic creation follows the existing
Dream setting; in proposal mode, these resources only reuse existing topics.

Document and Dataset editor headers show the UUID followed by the same topic badge as Chat.
Click the badge (or **No topic**) to inspect the assignment and change it with resource editing
and Topic editing rights. The open draft is preserved; concurrent changes require a refresh
before retrying. The document reference button still copies the complete address.

## Organizing and following work

Galaris distinguishes effort level, work method and coordination. A simple action can run
directly; a long mission keeps milestones within one work item; several independent results
can form a plan. Ambiguous scope requires clarification before execution.

The [Work guide](work.md) explains Chat directives, milestones, progress, questions,
authorizations and recovery after failure.

## Measuring Quality with the AI Lab

Authorized accounts have access to an **AI Lab** that separates two uses: full analysis of a real Work and reproducible benchmarks for the Dispatcher, Planner, and Work/Conversation/Voice executors, as well as Dream/Goal mechanisms.

The [complete AI Lab guide](lab-ai.md) explains how to import a real case, build a reference, run a candidate model, assess relevance, and calibrate the automatic judge. A percentage in the Lab is never sufficient proof on its own: it must be interpreted together with the dimensions, coverage, errors, and dataset.

## Agent operating knowledge

With instruction-configuration privileges, open **Administer → Preferences → Instructions** and
**Galaris operating knowledge**. This common prompt explains tools, native Goal management,
Work items, Processes, Documents, data, Memory, files and collaboration. Work, text-conversation
and voice executors, including realtime, receive it before their executor-specific additions.
Changing this guide grants no additional permissions.

Edit the text and save. Saving an empty value disables the common guide; **Reset** restores
the packaged default. Lab benchmark datasets retain their frozen prompt after these changes.

## Connect an external Codex or Claude Code client

To select usages such as `profile1/text/high` from a shared catalog of all profiles,
see the [profile API guide](profile-api.md).

These guides provide configuration examples, user API token authentication, and
verification commands:

- [Codex CLI](codex.md): `~/.codex/config.toml`, Responses provider at `/api/profile/openai`.
- [Claude Code](claude-code.md): `.claude/settings.json`, four tier aliases and catalog at `/api/profile/anthropic`.

All profiles share the URLs; the `model` field carries the complete selector.

The default mode combines Rig and **Claude Agent**. Claude Agent uses the embedded SDK
to execute work items with the agent’s models, Skills and authorized tools.
See the [Claude Agent guide](../components/claude-agent.md).

- [Writing and linking rich content](rich-content.md): editor, links, document images and history.
