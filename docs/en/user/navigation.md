<p align="right"><a href="../../fr/user/navigation.md">Français</a> · <strong>English</strong></p>

# Finding your way around Galaris: menus, screens and workflows

The **Dashboard** uses `DASHBOARD_ACCESS`. **Contacts** uses `CONTACT_ACCESS` or `CONTACT_EDIT`,
independently of memories. **Roles & authorizations** tabs follow their own privileges:
privileges, roles and assignments can be viewed or administered separately. An unauthorized
tab does not load its catalogues.

In **Users**, role assignments and teams appear below the account fields according to your
privileges. For a new account, add assignments and teams, then click **Create** to save them
with the account. For an existing account, additions, removals, and changes to the **Default**
role take effect immediately. The role is activated at the next sign-in and also appears
in **My profile**.

Providers, Available models and Models in use have their own rights. Preferences settings
can also be delegated by function. The [privilege guide](../admin/privileges.md) lists rights
and scopes; changing roles can therefore change the available tabs and actions.

**Knowledge → Documents** contains Text and Data documents. The type filter finds JSON documents. See the [Data journey](datasets.md).

Use this guide to locate a feature in the application. The
[menu map generated from the frontend](../architecture/generated/navigation.md)
provides exact labels, routes, descriptions and access conditions for the shipped version.
Paths below are relative to your Galaris instance.

For milestones, plans, questions and recovery, see the [Work guide](work.md).

The [Windows/Linux client](desktop.md) uses these same menus, with tabs and a separate session
for each HTTPS server. Its installation and updates are independent of the server's.

## Find work and take action

The member home shows your teams, the agents you can contact, and links to the spaces available
to your role. Select an agent to see their profile. work items, waits, failures and recovery commands
remain under **Monitor → Activity → Work**. Approvals remain under **Monitor → Permissions**.

Search within the relevant screens: Documents, Discussion, Activity, Goals, Files and Memory.
Welcome (`/welcome`) offers **Complete your first mission** after setup, to prepare a request
and follow its document. See the [discovery guide](README.md).

For the Administrator role, Welcome remains the default home page until you select
**Setup complete — open home**, even on a preconfigured instance. After confirmation, the
administrator home shows unread conversations, usage indicators, and **Recent activity**.
Confirmation belongs to your account. `/welcome` remains available for setup steps your role can view.

In **Services → Connections**, **Scopes and permissions** opens Permissions for the filtered agent,
or lets you select one. **Refresh tools** reloads connected service catalogues and rebuilds their
search index. The result stays visible afterwards, including partial refreshes. A failed refresh
can be retried without losing the connection list.

During Dream acquisition, complementary information may enrich an editable personal memory
while preserving its content, keywords and sources. A contradiction remains a separate memory
linked to the previous one; it does not erase the old information. A concurrent edit blocks
enrichment against a stale revision. Documents and managed projections cannot be enriched by
this operation. Examine content, sources and relations in Memory and correct them under your rights.

A loading indicator may briefly appear when opening a tab or editor for the first time.
The rest of the page stays usable. If loading fails, **Retry** attempts to open the view
again without reloading the page or discarding current input. A persistent error leaves
that view unavailable; other actions remain accessible.

Catalogues and preferences display their own loading failure: a successful unrelated
action does not hide that diagnostic. Use **Retry** in the relevant banner.
In Discussion, Work details stay open while messages synchronize; changing conversations
closes them.

Data trees group branches with more than 100 entries into numbered virtual folders,
identified by a cyan zipped-folder icon. Expand the required range to display its
entries. Very large collections add grouping levels. Skill files and Mail folders remain
directly accessible, without numbered groups. The file browser (`/files`) also displays
real directories directly and loads further entries as you scroll.

## Opening the menus

The **About** page (`/about`) shows the version, features and a **Technologies and
acknowledgements** section with logos, roles and links to the main projects used,
including LibreOffice and VS Code through code-server. The **License** button opens
Galaris licensing information and available third-party notices.

Once signed in, use the left sidebar. If only icons are visible, expand it with the menu
button. Below 1024 CSS pixels in viewport width, the top toolbar's menu button opens the
navigation drawer. The sections stay the same; visibility depends on the active role and
available features. The sidebar logo leads to the home page `/`.

Open the account menu by clicking your name or avatar at the top right. It contains your
profile, personal API tokens, language, theme, assignments for switching roles, and sign out.
The role displayed below your name identifies the current context. Personal language and
theme preferences are separate from the instance's administrative **Preferences**.

## The main sections

Documents, files, attachments, goals, work items and topics also offer actions through right-click.
With the keyboard, focus the item or one of its controls and press **Shift+F10**. Available
commands follow your permissions and the resource state; confirmations still apply.
In Documents, the **…** button on folders and documents also opens this menu. **Copy
folder URL** or **Copy document URL** copies the resource reference.
Chat messages and conversation list items keep the browser menu.
The Chat work menu also expands or collapses a work item without opening its details.
Contextual submenus open on hover and stay open while the pointer moves toward their commands.
Click, touch and keyboard access remain available; opening a sibling submenu closes the previous one.
Clicking or tapping outside a menu immediately closes its entire submenu chain, including
inside the original source area or embedded content. The clicked control remains usable.

In development mode only (`APP_ENV=dev`), **Developers** appears directly after **Administer**
as a section at the same level. **Developers → Visual reference** opens
`/graphic-reference`. This page brings together the Solaire palette, form controls,
buttons, an embedded mini dialog and its openable version, open/closed folders at their
display sizes, navigation, resizable splitters, states, content and editors. Interactions
use synthetic data and save nothing. Theme changes are temporary, and Reset restores the
examples. The searchable glyph table includes bundled artwork and document icon catalogues;
the component inventory lists consumer files. Personal user icons are not loaded.
The route is excluded from builds for other environments.

**Developers → Tool inventory** (`/tool-inventory`) lists Galaris built-in
services and their native tools. Search by service or tool name. Each row shows
conversation access, the software default permission, and any service rule.
Each service shows the automatic connection state, connection parameters,
software defaults, and configured service values. The default scope and
available options appear for services that declare `services.management_scope`.
Secret values are masked. Viewing
requires `SERVICE_ACCESS` or `SERVICE_EDIT`.

| Section | Contents |
|---|---|
| **Configure** | Providers & models, Agents, Services & connections, Skills |
| **Act** | Chat, Goals, [Project management](project.md), Processes |
| **Knowledge** | Documents, Files, Memory, Agenda, Mail, Contacts, Thematic dossiers |
| **Monitor** | Dashboard, Activity, Usage, Dream, Permissions, Failure journal |
| **Administer** | Preferences, Laboratory, Console, Users & Permissions, Plugins |
| **Developers** (dev mode only) | Visual reference, Tool inventory |

Technical documentation may refer to “work items”, “Conversations” or “AI Lab”. work items and
conversation histories are tabs inside **Activity**; the AI Lab is **Laboratory**.
They are not additional sidebar menus. Use the generated map for labels in each language.

## Agenda and Mail

**Knowledge → Agenda** (`/calendar`) opens on **Me**, even if you have no agents.
Use the same selector to open your agents’ calendars and track their work items.
Month, Week, Day and Schedule views are available for all these calendars.
Reading requires `CALENDAR_ACCESS` or `CALENDAR_EDIT`. Editing requires `CALENDAR_EDIT`. Connection creation remains under
Services & connections. See [Agenda and Work launches](calendar.md). The former
`/connection/calendars` link opens the same workspace. Agenda appears directly below Memory.
[Knowledge → Mail](work.md#mail-journal) opens at `/mail`. The old `/connection/mail` link redirects there.
Reading requires
`MAIL_ACCESS` or `MAIL_EDIT`; send decisions also require `PERMISSION_DECIDE` and the
designated approver identity.

## Providers, models and agents

**Configure → Providers & models** (`/llm`) offers:

| Tab | Purpose | Direct link |
|---|---|---|
| Providers | Configure model services and browse their catalogs | `/llm?tab=providers` |
| Available models | Manage models exposed to Galaris | `/llm?tab=models` |
| Models in use | Assign models by profile and set the primary and default fallback profiles | `/llm?tab=usage` |

Configured model input, output and cache-read prices refresh nightly around 3 a.m.
in the installation timezone. In a model's edit dialog, disable **Update prices
every night** to retain manual or negotiated prices. The dialog shows the source
and date of each imported rate. Provider API prices take precedence, supplemented
by models.dev for the same provider and exact model identifier. Missing fields
remain unchanged; an explicit zero remains zero. Failed checks preserve previous
prices and dates and retry after 30 minutes. Missed checks are caught up after a
restart. Historical costs are never recalculated. Freshness depends on the
information published by the sources.

Provider configuration is saved automatically after a successful connection test, on each
change while the provider is active and required fields are complete, and when disabling
the provider, even with incomplete fields. Changes to an already inactive provider remain
a draft until a successful test or a manual save. If saving fails, your input is preserved;
use **Save** to retry.

API key fields stay masked while typing and have no eye icon. Stored keys are encrypted
and never displayed again: an empty field shows the fixed `**********` indicator.
The label stays visible in small text inside the field.
Leave it empty to retain a key, or enter a new key to replace it. The small remove button
inside the field asks for confirmation, then deletes the stored key. Removing a required
key deactivates the provider; removing an optional key preserves its active state. This
behavior applies to both model keys and OpenRouter’s optional management key.

**Monitor → Usage** shows **My usage limits** in its own section. Select **Change my limits**
there if your role allows it. The table lists other accounts with three limit columns. A blank
cell means usage is unlimited. The menu's progress bars open this page.
[Inference usage limits](usage.md)

For supported providers, **Usage and credits** in provider settings displays service-reported
limits: ChatGPT windows and additional credits, ElevenLabs credits, Mammouth AI and OpenRouter key spending,
DeepSeek balances and SunoAPI.org credits. These figures refresh automatically every five
minutes while the panel is open. **Refresh limits** reads the service without
generation. The panel identifies account-wide or API-key scope, including use outside
Galaris. A gauge appears only when a reported ceiling permits a percentage. Amounts retain
their units, zero values and overages; failed reads can be retried. Mammouth application
quotas are separate from API credits. OpenRouter displays only the remaining amount, without
a gauge or percentage based on cumulative purchases. Without a management key, this amount
is the available API-key budget; the account balance requires a management key.
**Management key (optional)** stores this second key encrypted
in the database without replacing the model API key. **Create a management key on OpenRouter**
opens the provider’s dedicated page. This key grants administrative permissions; Galaris uses
it only to read account credits and usage. Saved keys stay hidden; entering a new value replaces
the key, and **Remove management key** restores the remaining amount for the API key.
The ElevenLabs key needs **User → Read** permission to
read subscription usage. Missing values remain unknown.
The **OpenAI — ChatGPT** catalog offers a **Fast** variant for each model advertising
this mode for the connected account. Add it as a separate LLM, then assign it to the
desired usages; the standard model remains available separately. The Fast variant retains
the original model's capabilities and reasoning setting, with higher subscription usage.
An explicit rejection of this mode by OpenAI remains visible as an error.

Under **Configure → Providers & models → Providers → OpenAI — ChatGPT**, each connection
has its own card. Choose **Add a connection** and select a **User**, or leave the field blank
to assign it later. Each user may have only one connection. Provider editors can choose
**Connect account** before or after selecting the user. The OpenAI code can be shared with
the holder. Changing or clearing the **User** field does not disconnect the account. An
unassigned connection cannot be used for calls. **Delete** removes the connection without
removing configured models. Users can also connect their own accounts under **My profile → My
ChatGPT subscription**. Choose **Refresh connections** to see changes made in another session.
Every connected card shows its own quota and credits, even while unassigned or disabled.
Use **Connection enabled** on each card to switch it on or off.

The **Concurrent calls** setting applies to all ChatGPT connections together. It is
independent of each subscription's quota, and 0 means no Galaris limit.

For ChatGPT, the additional credit balance appears in credits, without a gauge, alongside
subscription windows. A zero balance remains visible; a missing amount or unlimited
entitlement is not shown as zero. These credits are separate from OpenAI API credits.

Fireworks AI settings display no balance or usage panel because the prepaid balance
cannot be read with the API key.
The [provider availability survey](../dev/provider-quotas.md) distinguishes integrated readers
from APIs requiring additional integration or permissions.

Under **Providers → Available resources**, the **Resource type** dropdown keeps the icons
and filters the provider catalog. **Documents / PDF** lists chat models declaring file
input and text output. Add a model, then assign it to **Document analysis model** under
**Models in use**. Incomplete provider metadata may leave a compatible model out of this list.

Each tab uses its own privileges: `LLM_PROVIDER_ACCESS`/`LLM_PROVIDER_EDIT` for **Providers**,
`LLM_MODEL_ACCESS`/`LLM_MODEL_EDIT` for **Available models**, and
`LLM_PROFILE_ACCESS`/`LLM_PROFILE_EDIT` for **Models in use**. The page selects an authorized
tab, including after a role change. Read-only selection catalogues do not permit editing
provider configuration.

### Create an agent

To check existing profiles before assisted creation, the agent can use `agent_list`:
it must follow every page of this compact directory, then use `agent_get` to read
relevant profiles. A short page does not mean the list is complete; its continuation
cursor identifies the next page.

The **Galaris** assistant proposed at installation uses a dedicated avatar: a blue and green G
over a starry network background.
Its [product knowledge guide](../admin/product-knowledge.md) loads automatically for text
and turn-based voice replies and internal work items, subject to existing access rights.
You can customize or remove its avatar; updates preserve your choice.
Renaming or deleting this assistant never causes an update to recreate it.

**Configure → Agents** (`/agent`) contains **Agents**, **Teams** and **Titles**, according
to permissions. **Agents** shows the agents you manage and those on your teams.
**All agents** brings those profiles together when several team tabs are available.
To create an agent, open **Agents**, then **New Agent**. Open an existing
agent's record from the list to edit it. Tabs in that record differ from page tabs:
they include general settings, models and MCP according to permissions. Choose the work item
engine in the agent's record. The form appears as soon as it opens; selectors load afterward.
In **General**, the Harness selection follows the identity fields.
The default is **Internal harness + Claude Agent**.
Rig handles ordinary conversation rounds and simple model calls.
Claude Agent runs agentic work and `@deep` sessions with a compatible Anthropic model.
Each enabled external harness appears as a separate option.
Wait for active work items to finish before switching harnesses. If only paused
work items block the switch and you can edit them, the dialog offers two choices.
**Cancel** keeps them paused. **Terminate work items and continue** marks them
as failed and invalidates their pending approval requests before saving the
change.
To create or replace a portrait, click **Generate avatar**, enter instructions in the
dialog (appearance, style, framing), then submit generation. You can request a realistic
human portrait. A failure preserves the current avatar and the instructions for a retry.
This button requires an image model configured in the default LLM profile and a saved record.
Profiles and voices refresh when **Models** opens. Administer harnesses under
**Administer → Preferences → Harnesses** (`/params/harnesses`). Harness entries depend
on the server catalog: use the displayed link without inventing an identifier.

The Rust server uses Rig and Claude Agent. Independently operated OpenAI Messages endpoints remain available under **Administer → Preferences → Harnesses → External harnesses**.
On the **Internal harness** tab, one form sets the limits shared by both embedded engines.

Under **Models**, choose the **Primary profile** and, if needed, a
**Secondary profile (fallback)**, then save the record. An empty primary selection follows
the current profile. The secondary selector offers **Default fallback profile (name)** when
the instance has one, and **No fallback profile** otherwise. An explicit secondary profile
takes precedence. Assign a different model for the same usage in the fallback profile.
[Configure the default fallback profile](README.md#fallback-profile-setup)

When an eligible provider failure occurs, the internal Harness can switch to the fallback
while preserving the results of tools already executed. The call details under
**Monitor → Activity → LLM activity** show the reason for failover. An external Harness using the
Galaris gateway benefits before its response is published; an already published stream
keeps its provider. Models explicitly selected through the profile API and native voice
follow their own contracts.

To delegate this administration to an agent, enable its optional **Agent** connection
under **Services & connections**. It starts active when the **Galaris** assistant is created;
later deactivation is preserved. Its 31 functions remain limited to its human manager’s rights
and scope. Generated portraits use the caller’s image model; wait for registration
to be confirmed, then reopen the target’s record. See the
[Agent contract](../dev/agent-admin.md) for connections, teams and Harnesses.
When an agent avatar is saved, the image is converted to JPEG and reduced to at most
500 × 500 pixels, preserving its proportions without enlarging small images.

In a saved agent's record, **General → Generate avatar** creates an avatar from its names,
the gender specified by its title, personality and job description. Its form and artistic
style are unrestricted, with a visually identifiable AI nature. The canvas remains square,
without a circular mask or crop. The button appears only
when the **default LLM profile** has an active, configured image model. Save profile changes
before generation. Galaris requests a 1024 × 1024 image and adapts the dimensions
to the model, then saves the result like any other avatar. An error preserves the previous
avatar; any Agent update during generation prevents its replacement, including an avatar
replaced and then restored.

## Services, connections and skills

**Configure → Services & connections** (`/services`) separates three needs:

| Tab | Purpose | Direct link |
|---|---|---|
| Services | Browse Services and their functions | `/services` |
| Connections | Configure connections associated with agents | `/services?tab=connections` |
| Authorizations | Administer access rules for services and functions | `/services?tab=authorizations` |

In **Connections**, connections belonging to historized agents are hidden. Parameters
refresh after saving and whenever you return to the tab. Filters apply to the loaded
list; if loading fails, use **Retry**.
**Filter by agent** includes agents on your teams and agents you manage. The table shows
the matching connections. For a teammate’s agent managed by someone else, **View connection**
opens a read-only view with the agent, service and status. Parameters and management actions
require management access.

On a connection row, **Permissions** shows its **Management scope**. For a built-in service
without a **Settings** tab, such as **Work**, this is also where you change the scope. Your
active role must allow editing connections and managing all agents. For **Work**, leave
management on **Personal** to limit it to the agent's own and requested work. **Work delegation**
is separate and defaults to **Team**. Both settings stay local to the connection and are
independent of function permissions.

In the list, Console connections you manage flag a missing or outdated `galaris-exec`
helper. If the SSH check fails, `galaris-exec` appears as unverified.
**Install or update galaris-exec** is available directly in SSH settings. The package
includes VS Code for opening the agent’s repositories in Chat.

When you start a Work item with your agent and **Internal harness + Claude Agent**, Console
can run commands on the configured SSH account. With the default permissions,
open the approval details to check the command and its working directory
before answering. Declining prevents execution. With `galaris-exec` v2 or v3,
the agent can follow a long-running command within that Work item. Reading
output is enabled by default. Sending input and stopping the command require
approval. If a command’s reply is lost, check the machine’s state before
asking the agent to repeat it.

Under **Services**, **Galaris built-in services** groups integrated definitions protected by the
software. Created or imported Services remain under **Custom services**, including those
using a dedicated bridge such as Nextcloud or AFFiNE. A bridge name does not determine
Service origin. n8n is not created as a standard Service; an existing n8n entry is preserved
as a custom Service with its process references.

In **Authorizations**, only connections belonging to non-historized agents are offered.
Each function has **Global (all)** and **This connection** columns offering Enabled,
Disabled and Ask. The selected column identifies the applicable rule. Choosing a global mode
returns this agent's connection to inheritance without removing other agents' exceptions.
Saving follows successive choices and reports errors.

The Grav bridge has been removed. It is no longer offered in file-sharing configuration;
existing Grav configurations are rejected as an unknown service.

For compatible file providers and the SSH Console, **File indexing** defaults to
**Only files already known**. Files and directories returned by `file_share` listings and
searches become private Memory entries; Dream can later enrich supported files.
**Discovery and indexing** also delegates traversal to Dream: one directory per work item,
without an LLM, while Galaris is idle. **Preferences > Dream > File rescanning** controls
periodic refresh, every Monday at midnight by default.
Existing settings, including explicit disabling, are preserved. See the
[indexing journey](../admin/service-administration.md).

Dream groups identical file copies **per agent**, using SHA-256 over their complete bytes.
The shared entry retains its locations and one common summary. Its primary preview URL
stays stable when a copy is discovered and follows a moved or deleted source.
In an entry or the graph's
file inspector, **File locations** provides thumbnails and original downloads, plus fullscreen
previews for formats with a viewer. Each source's permissions still apply; changing one copy does not replace the others.

In a custom Service definition, each connection parameter can have a label, description and
default value. For text or integers, **Add a fixed choice** defines allowed values and their
display labels: the form then shows a dropdown. The technical code stays visible below the
label. Agent connections, global parameters and MCP tests share these controls. Parameters
without choices remain free text; passwords stay masked. YAML export and import preserve
choices and labels.

To delegate catalogue and connection management, explicitly enable **Services** and follow
the [delegated administration journey](../admin/service-administration.md).
The Galaris assistant receives this active connection when first created; later deactivation
is preserved. Prepare an MCP
candidate under **Services → New Service → Test connection**; send only its temporary reference
to the agent, keeping secrets server-side.

Authorization requests explain the proposed action, the parameters to review and the scope
of the decision. Goals, file operations and Harness commands have descriptive titles.
The **Permissions** list also supports searching for these titles.
For an email, review the recipients, Cc and Bcc, subject, message and attachments of the
prepared email. Its HTML version is available as source text. A proposed Goal description
or tracking update keeps its formatting in **Permissions** and in new **Chat** requests.
In **Permissions**, **Technical details** reveals the JSON parameters. Shortened notifications are marked: open the
request to read its complete content.

A configurable MCP function request, such as `topic_create`, offers **Allow this action**,
**Deny this action**, **Always allow this function** and **Always deny this function**. Permanent choices save the decision for
that function on this agent's connection, with any arguments in future calls. Other functions
keep their policies. Set the function back to **Ask** in the connection's permissions to
require confirmation again. Requests use the manager's language (French, English, or Chinese),
falling back to the instance's default language when their profile has none.
In internal Chat, the “Answer to…” sentence for button responses follows the interface
language, including after reopening or changing languages. The request title and selected
option label retain the wording of the original request. Once an answer is recorded, the
authorization card in **Chat** and the request details in **Permissions** show only the
chosen button.

For an action requested by a configured OpenAI Messages Harness, choose
**Always allow this action type** or **Always deny this action type**. The decision applies to this agent, Harness and exact action
name, with any arguments, including future work_items. For example, allowing `write_file` does not
allow command execution. Other pending requests still require a decision; a permanent denial also
blocks already approved actions that have not started.
In **Permissions**, **Harness action type decisions** lets you remove either decision.
A change of Harness, configuration or manager requires new consent. Revocation prevents
future dispatches; an action that has already started may finish.
The internal Harness is excluded from this Harness action-type consent mechanism.

For browser access, open the agent's **Browser** connection. **Public sites allowed** is the
initial choice for new installations: public HTTP methods and WebSocket pass without per-site
consent, subject to filters and explicit denials. Existing instances keep their policy; a previously
absent parameter becomes **Per-site approval**. Local networking is blocked by default; enable
`allow_local_network` to allow a separate permission request. Public mode permits no local access.
A configuration block creates no permission request: no approval button awaits your answer
while that setting blocks access. Attached files can be read through their source URI without
opening their page in the browser. Destination filters stay
authoritative. Answer through messaging or the internal-chat buttons: both approvals and denials
are remembered per agent, access type and origin (domain, protocol, port). Public GET requests
need no question with the default settings. **Always allow all sites**
saves consent for all domains, protocols, ports and paths, with configured HTTP methods and
WebSocket, for this agent. New web destinations no longer require site permission requests.
Filters, explicit denials and separate local-network permissions still apply.
**Always deny all sites** saves a denial with the same scope: configured methods and WebSocket
are blocked without further questions, including in public access mode. Methods that need no
permission, such as GET by default, keep their current policy.
**Allow and remember** and **Deny and remember** remain limited to the requested access type.
In **Per-site approval** mode, delete the all-sites agreement to require a choice again for those
accesses. Returning to that mode creates no implicit grant. Existing
single-site agreements keep their original scope.
**Monitor → Permissions** (`/permissions`) opens an agent dashboard without tabs. Select the agent,
then search and filter all sections: pending approvals, Services and functions, Harness action types,
contacts and network access. The list has two levels: each agent Service, then its functions and prompts.
Inactive connections remain available for reactivation; unconnected Services are excluded.
This page offers activation and authorization controls without technical configuration or a connect
button. Skills and resource access remain on their dedicated pages.
Review unanswered requests, then allow the action, deny it or choose **Always allow** or
**Always deny** when available. A permanent decision applies to this connection's function or
this agent's Harness action type, with any arguments and in future work_items. Changing the Harness,
configuration or manager makes the Harness decision stale.
Pending network requests can also be answered here. The Agent filter applies to the
whole page. Answered requests leave the list; expired action requests are excluded.
A one-time approval creates no permanent permission.

The sections show approvals, denials, defaults and inherited policies. Connections display the effective
`services.management_scope` rule and a toggle with that Service’s supported choices. A global manager with
connection editing privileges can change the scope or reset its default. This setting stays local
to the connection. **Service functions and prompts** lists functions from every connected Service,
including denied and on-request functions. Select a Service from the list on the left to
view its functions and permissions on the right. Scope and activation controls appear
at the top of that panel. On mobile, the list precedes the selected Service's details.
The left list displays every matching Service, without pagination or internal scrolling.
The **Allowed**, **Denied**, **On request** and **Pending** counters filter the whole page;
click the active counter again to restore all states. They replace the decision selector and
combine with search. Functions on the right remain paginated, defaulting to 50 items.
**Custom settings** shows agent-level function rules on active Services, local scopes whose values
differ from inherited rules, and remembered Harness, contact and network decisions. Global rules
are excluded. A disabled Service counts once at connection level; its functions are neither listed
nor counted in this filter. Pending requests
are hidden in this view. **Reset filters** clears search, the state filter and the custom settings
filter without changing the selected agent.
The custom settings count follows the current search across all pages and remains available
when this filter is turned off.
Every decision uses a multi-state toggle with its current position selected.
Buttons use icons like skill authorizations: green for allow, red for deny, orange for ask
or pending, gray for inherit. A tooltip describes each choice; double check and block
symbols distinguish permanent decisions. For functions, choose
**Allow**, **Deny**, **On request** or **Inherit**. Selection reflects the local rule; the separately
displayed effective state also accounts for Service activation. A failed save keeps the stored selection.
**On request** requires approval even if the global policy is active; **Inherit** restores the global
or software rule. Remembered Harness, contact and network decisions can also be changed or withdrawn.
An unavailable external catalog shows a warning and keeps known policies visible; unseen Harness
action types remain on request. Future requests
follow the current policy. Removing a denial creates no approval and replays no blocked action.
Technical execution records remain available internally
to prevent duplicate execution and support work recovery; this page does not present them as grants.
For browser access, a blocked action requires a new attempt after your reply; forms are not
resubmitted automatically.

To give an agent product knowledge, start in **Authorizations**, find its **Galaris**
connection, then follow the [product knowledge guide](../admin/product-knowledge.md).
A skill provides instructions; actual function access also depends on authorized Services and connections.

**Configure → Skills** (`/skill`) contains **Skills** (`?tab=skills`), **Personal skills**
(`?tab=personal`), including packages learned during retrospectives, and **Authorizations** (`?tab=authorizations`)
with `SKILL_ASSIGN`. Skill assignments do not replace Service permissions or human account roles.

The personal tab supports reading/editing managed agents' packages, activation, deletion,
owner changes and, with global management, conversion between personal and generic.
The [Skills guide](skills.md) explains revisions, quotas and local `skills` Service delegation.
Administration does not grant usage of another agent's personal package.

New Skills connections default to **Use skills and manage own personal skills** (`personal`),
allowing agents to create and maintain their own packages without changing or reassigning
administered general skills. Existing deactivations and explicit scopes remain authoritative;
change them in **Services & connections → Connections** when needed.

Its **Global (all)**, **Category** and **This agent** columns offer Active/Blocked and highlight
the applicable rule. Category rules concern the selected agent. Agent skill exceptions take
precedence over that agent's category rules, then global settings.
Changing a global or category rule preserves more specific exceptions.
In the **Skills** catalogue, **Disable for everyone** suspends a generic package despite
those exceptions, including a system package. This requires skill editing and global agent
management; files, assignments and administrative MCP management remain available.

The bundled **Galaris**, **Galaris Lab**, and **Connaissance de Galaris** skills belong to
the **Galaris** category by default. Synchronization also groups existing uncategorized
skills while preserving your custom classifications.

## Chatting, tracking work and finding results

Use **Act → Chat** (`/chat`) to talk with an agent, **Act → Goals** (`/goal`) for a durable
objective, and **Act → Processes** (`/process`) for predefined workflows. Attachment and
large-report analyses remain available through the request made to the agent and do
not create entries in this workflow catalogue. The
[user guide](README.md) explains when to choose a conversation, Work or Goal.

In a Goal form, **Frequency** can be set in seconds, minutes, hours, days, weeks, months
or years. These units represent fixed durations: a week is 7 days, a month 30 days and
a year 365 days. They do not select a calendar date; allowed time windows still apply.

Below **Who supervises?**, **Action to trigger** lists the processes available to the
responsible agent. Choose one that can start with its default inputs. Manual and automatic
cycles wait for the run to finish. Select **View process run** under **Cycles** to open it.
The default option is **No process, start a work**.

**Next cycle** shows the first time allowed by both the global and individual windows,
after the delay has elapsed. Dates use the schedule timezone shown at the top of the page.
A cycle due outside these windows remains pending until opening; changing the windows
recalculates its announced time. If the windows do not overlap or the system is globally
paused, no next automatic time is announced. **Run a cycle now** retains its exception
to the time windows.

A Goal description is a simple HTML field. Its tracking is an unclassified Document,
visible in the Documents list but outside the tree until you classify it. No Goal folder
is imposed. Existing folders retain their names and behave as ordinary editable folders,
without translation or automatic renaming.

Each new cycle Work receives the tracking Document link, to read in bounded pages as
needed, and the previous cycle's Work result. Tracking remains editable; monitoring never
rewrites it. Only the profile's decision model can choose `CONTINUE` or `STOP`. Without
that model, work items continue on schedule without automatic completion. A blocker or monitoring
outage does not pause the Goal. Human pauses and referrer questions retain their behavior.

If the agent asks you a question about a Goal, reply in the conversation. Include the
question reference if there is any ambiguity. The thread shows an acknowledgement
and then the outcome of the cycle. If the original cycle failed, Galaris passes your answer
to the next eligible cycle. The follow-up shows whether the Goal is complete or still
needs work.

The **Processes** page shows internal business processes. Execution details and their diagram load only when you open an execution;
you can close its dialog during loading and reopen it.

**Processes** use the engine selected by their assigned definition.
**Preferences → Processes** currently configures n8n; other software requires an
installed bridge. The [external engine guide](../dev/process-engines.md)
explains that preparation for administrators and developers.

In conversation composers, **Add an internal attachment** sits inside the file drop area,
outside the text field. Local files and selected internal resources appear together in
that area, remain draft attachments and can be removed
before sending, including messages without text. Their cards and thumbnails appear below
the published message. Files retain their source URI (`file://`, `console://` or the service's
scheme), without copying or replacing it with a Galaris page URL. Source permissions and
the receiving agent's access still apply. A compatible model receives the image, PDF,
audio or video directly. Otherwise, configured specialists supply a textual description
or transcription; unavailable analysis and incomplete coverage are reported explicitly.

The Chat home screen shows all conversations, like the chat window's **Conversations** section,
then agents. Older and empty conversations are included, with the same filters and usual pagination.

To configure the internal channel per agent, open **Services & connections → Connections**,
edit the agent’s **Chat** connection and change **Internal channel**. External messaging uses
its own connections.

Compatible MCP tools display a table below the reply in internal Chat. **Filter** opens
the service's form and refreshes the table on request. On desktop, open an editable Text
Document next to the chat and choose **Insert into document**. The displayed rows are added
as editable HTML with the source name. [Insert an MCP table](documents.md#mcp-tables)

During a response, **Pause response** gives you time to compose a supplement.
Sending it automatically continues with both your original request and the supplement.
**Resume response** continues without a new message; **Stop response** abandons the current
reply. An already running tool finishes before the pause or stop takes effect.

On phones and tablets, **Return** inserts a newline. Use the send button to post the message
while keeping the input focused and the keyboard open. On computers, **Enter** sends and
**Shift+Enter** inserts a newline, including in a narrow window.

When opening a conversation, messages appear without waiting for the command catalogue
or call status. Link previews and document thumbnails load progressively near the visible
area; you can read and compose while they load, and open a document before its thumbnail
is ready.
Attachment previews, including Markdown, also load as they approach the screen.
Recent previews are reused while browsing history, within a bounded memory budget;
an older preview may reload when revisited. Visible, opened and playing media remains
available. Switching conversations cancels pending transfers. If a preview fails,
use its reload action; the original file remains
available for download.
In long conversations, the reading position is preserved when earlier messages load
and when resizing. After focusing the history, use **Home**, **End** and **Page Up/Down**
to navigate loaded messages. **Ctrl+F** (or **Cmd+F**) makes these messages available
to the browser's search. Playing media stays active while scrolling.
Link cards and their thumbnails are briefly reused when revisiting a message.
Received document updates and deletions refresh them, including while the message
is offscreen.
Messages from the same agent share its avatar load; initials remain visible while the
image is unavailable.
Avatars are also briefly reused across other screens. Replacing or deleting one in the app
invalidates its cache; signing out clears it.

In chat, deleting a document immediately removes it from the **Documents** section and closes
its pane or dialog, preserving the message draft. The **Source code** section groups
repositories linked to the discussion and discovers those in the agent’s SSH home when opened,
provided you own its active Console. Full paths from the home, such as `work/galaris`, distinguish
repositories with the same name. Click to open the internal VS Code editor; **Refresh repositories**
runs discovery again. The section collapses like the other sidebar sections.

Agent lists are reused for one minute; titles, groups and parameters for five minutes.
Saving these resources invalidates the corresponding cache. To immediately see a change
made from another session, reload the page with **F5**: all these memory caches start empty.

Monitor work in **Monitor → Activity** (`/work`):

| Tab | Contents | Direct link |
|---|---|---|
| Text conversations | Short exchanges and rounds | `/work?tab=conversations` |
| Phone calls | Voice history | `/work?tab=voice` |
| work items | Durable work, status and execution details | `/work?tab=work` |
| LLM activity | Model calls | `/work?tab=llm` |
| Processes | Workflow runs, with `PROCESS_READ` | `/work?tab=processes` |

There is no separate sidebar menu for work items or conversation histories: these are tabs
inside **Activity**. **Chat** is for interaction; **Activity** is for monitoring executions.
The thinking-head icon marks **Work items**, including in **Activity** and **Chat**.
Access to the screen does not grant access to every conversation or agent.

Work, conversation round and voice turn references open their details in a dialog on the
current page. If you opened the reference from another dialog, closing the details returns
you to the same tab and draft.

For a plan that must produce and deliver a file, the agent's reported result is checked
against recorded production and delivery. A different file already delivered cannot
validate the plan; a stale file or unconfirmed send may leave the work in error. Check
the cause in work details. If the final file is preserved and no send to the requested
destination has been attempted, recovery can be limited to delivery. A send with an
uncertain outcome must be checked before repeating it.

When you request a saved report even if work fails, the plan can retain that closing action.
The work item remains in error with its cause and report; failed work waits for your retry decision.
A manual retry also updates the report.

In **LLM activity** and work details, **Stop this LLM call** interrupts a running
inference with `LLM_CALL_CONTROL`, within your managed agents. Confirm the request, then wait
for its terminal state: acceptance does not yet confirm that the provider has stopped.
The trace and costs are retained; these inferences do not offer a delete button.
The waiting work or conversation may report an interruption. To suspend work while
keeping it resumable, use the work item’s pause action instead.

Under **Preferences → Work**, **Maximum LLM call duration (minutes)** defaults to 30.
A call without a terminal result is interrupted and marked as an error at that deadline,
even if the model keeps reasoning or producing a partial answer. Calls are timed separately:
a work item with multiple calls may run for hours. Changes apply to new calls.

## Documents and knowledge

The [document library guide](documents.md) covers creation, folders, sub-documents,
lists, bulk actions and keyboard shortcuts.

**Knowledge → Documents** (`/documents`) holds and creates Text (HTML), Data (JSON) and Mind map documents.
In development, **Drawing (Sample)** provides brush, eraser, undo and PNG saving.
Use History to review revisions. See the [sample guide](../dev/plugin-authoring.md).
The editor toolbar's **Conversation** icon opens an existing conversation or starts one with an agent
on the same page. The document remains the focus of the work; **Chat** continues to
focus on conversations and activity monitoring.
The **Create document** button and context menus offer the available formats.
Legacy `/dataset` links redirect to this library filtered to Data.
**Knowledge → Memory** (`/memory`) offers **List** and **Graph**: open the
page and select the tab without assuming a URL parameter. Contacts are at
`/memory/contacts`; thematic groupings are under **Knowledge → Thematic dossiers** (`/topic`).
Sharing a link does not grant access to its content.

Legacy `/memory/documents` links redirect to `/documents`, preserving the selected document
and attachment. Legacy HTML forms remain accessible in the library.

Click a dossier row, or its mobile card, to open its content. Within a dossier, work,
text round, voice round, space, document and memory rows open their target in a dialog
without leaving the dossier. Keyboard activation is also available. Close the dialog
with its close button or by clicking outside it. The **Back** button below the dossier
title returns to the list.

A discussion opened in a dialog starts at the latest messages. Scroll to the top to load
earlier messages automatically while keeping your reading position. Scroll back to the bottom
to refresh the latest messages, or use the downward arrow.

Deleted documents disappear from the chat document list. Their old references in messages
display **Document deleted**, without allowing access to their content.

Both tabs place the agent and search on the first row, followed by the thematic dossier
and interlocutor below. In **List**, the target date and its apply button complete the
filters. The fields rearrange on smaller screens.

In **Graph**, memories load without a time range filter or a global node cap.
The overview loads memories and directories in batches of up to 4,000 nodes.
The graph uses smaller batches for densely connected nodes. Zooming reveals
indexed files. Generating a missing preview may contact the remote service. A moved or deleted file
may therefore remain visible until the next synchronization. Opening the resource
checks its availability and access permissions.
The node and relationship counts include all loaded data that matches the filters.
One symbol on screen can represent several nodes.
In the overview, nearby nodes of the same kind form groups in dense areas. Directories
stay separate by share. Zoom in or open a group to reveal its contents.
Each group unfolds based on its own distance from the camera and the space available.
Internal links appear as their endpoints separate.
For nodes with up to 100 children, all children are eligible for display. Above that count,
the overview fraction gradually decreases to 5% at 10,000 children and stays there.
This fraction applies to the visible part of the branch. In Automatic mode, a large
branch shows at most 100 symbols initially and up to 140 as you zoom in.
Beyond 100 individual markers in view, the graph gradually hides overlapping
markers across branches and their links. It favors the selection, then structural
nodes and, for equal priorities, the closest nodes.
Moving closer reveals more children as space opens up. The selected node keeps
priority. Zooming out reduces the number of symbols again.
Use **Graph density** next to the zoom controls to choose **Sparse** for fewer symbols
or **Detailed** for more. The initial setting is **Automatic**. Thicker links between
groups can represent several relationships of the same kind, direction and status.
Selecting a node highlights its neighborhood.
Below the graph header, the legend groups node kinds, relationships, then age markers
and zoom and fullscreen controls.
Node size and opacity follow a linear scale of last activity relative to the oldest and
most recent nodes in the loaded graph. The legend shows both dates; hiding a node kind
does not change this scale. Older nodes remain visible and their labels retain their contrast.
Items hidden by a filter, folding or framing contribute to the size of their visible
representatives, up to four times their normal diameter. Their weight is shared between the
nearest linked representatives and follows hidden parents; known children that have not loaded
yet also contribute. The hidden-item count remains visible even if some have no representative.
Their reappearance removes that weight without moving nodes.
The graph is exclusively 3D. Dense views limit the number of labels.
Hover over a symbol or select it with the arrow keys to read its title. If WebGL is
unavailable, a message offers a retry.
Auto refresh applies additions, updates and deletions in the background every five minutes
while the tab is visible. It preserves the camera, positions, filters and open branches,
including after reconnection. Previously loaded directories are also refreshed. A temporary
failure leaves the graph usable; session or access changes still remove protected data.
When zoomed out, titles prioritize structural nodes and those with the most connections.
Symbols shrink with distance. Each off-screen neighbor of a visible node remains
connected to it by a link ending at a small colored dot on the graph boundary.
Click the dot or select it with the arrow keys and press Enter.
Beyond the near zoom threshold,
further zoom spreads their positions without enlarging them. Other titles remain filtered to
avoid overlaps, including at maximum zoom; hovering or selecting reveals them.
Memories with exactly the same relationships to topics, contacts or other structural
anchors are grouped with a count. Minimum zoom fits the entire
graph to the window and always centers it after panning; zoom can reach one million times
this framing. As you approach a node, the graph reuses its thumbnail or requests one.
Each image appears as soon as it is ready and there is room for it.
Each preview replaces its icon at the same size and retains its proportions.
Hiding a kind reframes the remaining nodes while keeping their 3D positions.
Root directories keep their titles visible even when zoomed out. Memory stores the Service's
label as their title, falling back to its scheme, such as `nextcloud://`, when no label exists.
Synchronization repairs old “.” and “/” titles while preserving valid custom titles.
The graph uses this stored title.

In **List**, documents, attachments and indexed files display their thumbnail when
available. Click the row or card to open its details; write permissions determine
whether its content can be edited.

In **List**, edit **Target date and time**, then apply the filter to find memories matching
that date. Input and matches use Galaris's configured global timezone (`TZ`), even when
your browser uses another timezone. A memory's calendar fields have no timezone selector.

Item details separate **Memory**, **Links and relations** and **History**.
In **Memory**, previews of associated content appear before keywords and content, followed
by compact calendar fields. The title displays the memory kind, last activity, access count
and revision. Protected deletion appears as a warning badge with an explanatory tooltip.
Standalone memories are private to their agent, with no title input or sharing control.
Dream automatically merges compatible duplicates during idle time when they reach the
configured similarity threshold, initially **92%**. Set this threshold in
**Preferences > Memory**; merging no longer has a mode selector. Updates remove the
old modes while preserving custom thresholds. Disabling Dream suspends this treatment
along with its other maintenance work.
Dream can also retain a durable fact from a transcribed audio message or an attachment already
analysed in a work item linked to the conversation. It preserves evidence and coverage limits;
an unanalysed attachment cannot establish a fact. Late evidence can add memories.
For new memories produced by this treatment, removing the source, correcting the transcript
or revoking the connection removes the fact from recall unless another independent valid
source supports it.
For a document, this content is an optional synthesis:
**Open document** opens a second modal to edit its title, full content and sharing while
preserving the memory details and draft. This memory cannot be forgotten separately:
deleting the document from its editor also deletes its summary and content versions. Revoking
sharing removes it from the affected agent's memories while preserving it for the owner
and other authorized readers. Attachments and indexed files open in fullscreen
when a viewer supports their format; audio files have a player directly in their preview.
Office documents, spreadsheets and other formats without a viewer retain their thumbnail
when available and only offer original downloads, with no fullscreen action. A notice indicates
when the document has changed since the synthesis. Search always uses both full
content and synthesis and returns one result. A locked resource displays **Read-only**
as a status, without a lock control.
The document and its Memory details share the same keywords. You can edit them from
either view with document write access. Changes refresh the other open view without
losing its content draft or creating a synthesis version. If the same keywords changed
elsewhere during editing, saving reports a conflict and preserves your draft.
Summary and keywords remain current metadata without separate history; restoring old content
preserves them.
Dream actions and the other footer buttons share a row aligned to the right. Each button
keeps its content on one line; the row can wrap according to the available width.
Close the details with the cross
or backdrop; there is no longer a Cancel button.
**Links and relations** groups provenance, graph neighbors and explicit relations. You can add a relation according to
your permissions. Switching tabs preserves the draft; **Save** remains available in
the first two tabs.

Clicking a node opens its modal directly. It retains graph metadata (kind,
last activity and access count) and navigation to neighbors, including folders and
conversations. The close button or backdrop returns to the graph.

The modal offers buttons for Dream treatments compatible with the node: generate its
description, **Regenerate thumbnail** for a file, attachment or HTML document, analyze PDF
or Office content with the document model, check
memories, or **Synchronize graph links**. For a document, this last action updates its
attachments, references and folder links. For a folder, it updates folders and their
parent-child links across your entire folder tree. These buttons require Memory editing rights and
resource ownership. They run immediately, even when automatic Dream is disabled or waiting.
A new analysis replaces the generated description; personal catalogue file notes and
revision history remain preserved. Save your edits before running an action. Failures can
be retried, and concurrent edits take precedence over the analysis. Regenerating a thumbnail
reruns rendering even when an image is already cached; failures preserve the previous image.

The graph folds branches with at least eight exclusive leaves into an anchor and a count.
Zoom in or click the group to see its items, then zoom out to fold
them. Shared nodes retain their relationships. The server computes and saves 3D
positions the first time each page loads, retaining existing horizontal and vertical
coordinates. Hidden and folded nodes keep their places. Subsequent visits reuse those
coordinates and the server positions newcomers near known anchors.
Each user keeps their own positions, hidden kinds, open branches and camera for each
agent and search/Topic/contact context. New nodes of a hidden kind stay hidden.
Invalid or incompatible saved state is automatically discarded: positions are rebuilt and
saved without changing Memory data. Network failures offer a retry without closing or
moving the graph; subsequent interactions also resume saving.
The **Reset node positions** button to the left of **Auto refresh** discards saved positions for
the current context, rebuilds the automatic layout and fits the view. Node kind filters
remain active; the new layout is saved for subsequent visits.
Zooming, unfolding and closing node details preserve positions. Zooming out also simplifies links and titles.
Large maps place items near their anchors before settling and load all pages matching the filters.
Server-side regional loading is described
in the [multi-level memory graph proposal](../../../_bmad-output/backlog/story-graphe-memoire-multiechelle.md) in the BMAD backlog (in French).

## Preferences, monitoring and account

**Administer → Plugins** (`/plugin`) shows a card for each plugin with its icon,
release, status, description and capabilities. With management rights, import
a signed archive, then use the **Activation** switch on its card. The header is
muted while the plugin is inactive.
Open **Releases and history** on the card to review recent operations and select
another release. Presets appear after activation in **Configure → Services &
connections → New service**. Saving a preset creates a local Service.
Deactivation withdraws the preset from the catalogue. Uninstallation keeps the
Services and connections already created.
If the signed catalogue revokes a release, its card shows why activation is blocked
and its history records the deactivation. Saved content remains available under
its existing access rights.

**Catalogue** lists signed archives supplied by the operator. Select a release to
open preview and installation. An approved signed editor adds its format to Documents
after activation. For a data template, use **Download template** on the card and
import the JSON in Documents.

In development, the **Activation** switch is also available on the bundled samples.
Their state survives a restart. Deactivating **Drawing (Sample)** withdraws the format
from the creation menu and preserves access to saved PNG files. Use the samples
in Documents and Services. [Sample guide](../dev/plugin-authoring.md)

**Administer → Preferences** (`/params`) presents a section grid and submenus for System,
Language, Messaging, Memory, Dream, Voice, Processes, work items and execution,
Harnesses, Search, Browser, Janus, Instructions and Logs. The
[generated map](../architecture/generated/navigation.md) provides each route.

Meeting report and YouTube video summary prompts, including their advanced settings, are
under **Preferences → Instructions** (`/params/instructions`). The former `/params/audio`
link redirects there; existing values and Audio permissions are preserved.

**Insert an IF in an agent prompt**

In **Preferences → Instructions**, open the prompt you want to edit. Select an instruction
or place the cursor where you want to add one. Under **Insert IF**, choose a condition.

- **Execution stage** lists the stages for the current prompt by name and code.
- **Active service connection** lets you search for a service by name or code.
  The list depends on your permissions. You can also enter the exact service code.
  Galaris checks the agent’s active connections at runtime.

The editor wraps your selection or inserts an empty block for you to fill in. Save
the customization. Nest blocks to combine conditions. For example, this instruction
applies only in Chat when the agent has an active connection to the service with
the code `calendar`.

```text
{{#if stage:chat}}
{{#if service:calendar}}
Check existing events before proposing a time.
{{/if}}
{{/if}}
```

Put each tag on a separate line. Text outside blocks applies to every stage in the prompt.
A condition grants no additional permissions. Customizing a field replaces its full contents.
Keep the blocks that should remain active.

| Prompt | Available stages (`stage`) |
| --- | --- |
| Work executor | `work`, `dispatcher`, `step`, `synthesis`, `service-skill`, `mail-review`, `calendar`, `plan-recovery`, `document-analysis`, `process-activity`, `goal-cycle`, `goal-review`, `document-summary` |
| Text conversation executor | `chat`, `process-inputs`, `conversation-memory`, `contact-owner`, `contact-match`, `memory-deduplication` |
| Voice executor | `voice`, `voice-greeting` |
| Galaris operating knowledge | `work`, `chat`, `voice` |
| Conversation action policy | `chat`, `voice` |
| Planning | `planner` |
| Work objective | `work-objective` |
| Goal tracking | `goal-tracking` |
| Topic resolution and continuity | `topic` |

In **Preferences → Messaging** and a Service’s **Messaging** tab, network notices help prepare
[bridge tests from a local instance](../bridges/telegram-whatsapp.md).
Telegram, Matrix and Nextcloud Talk do not require a public Galaris URL for messages.
WhatsApp requires a public HTTPS webhook; its warning appears for a local or private address
or one without HTTPS. OneBot needs an address reachable from the adapter, including through
a local network or VPN. These warnings use the browser address and do not block saving.

The **OneBot 11** and **WhatsApp** preference tabs display an **Experimental messaging**
notice. If you encounter a problem, use **Report a problem on GitHub** to provide feedback
in the [project issues](https://github.com/lecluse-net/galaris/issues).

Under **work items and execution → Planner**, planning is bounded by maximum depth and maximum leaves.
There is no separate limit on the total number of steps.

Agents execute simple actions directly. For long or complex work, durable tracking retains
milestones and the next action while keeping one coherent deliverable together. If the scope
or expected depth is ambiguous, the agent asks in the conversation and waits before starting.
An unanswered question fails at its deadline; silence does not select a course of action.
Tracking is available through `work_get`.

Useful distinctions:

- **Monitor → Dream** (`/dream`) shows activity; **Preferences → Dream** (`/params/dream`)
  configures its behavior.
  Dream opens **Tracking** by default, showing indicators and action progress.
  **History** groups operations and their filters.
  **Preferences → Files** (`/params/files`) lets you select an agent, inspect traversals,
  start or cancel indexing, and retry repairs.
- **Monitor → Failure journal** (`/incident`) supports diagnosis. With purge permission,
  the trash icon in **Grouped patterns** deletes the selected pattern, all its occurrences,
  and their traces after confirmation. Other patterns remain in the journal.
  **Empty the error log** permanently deletes occurrences, their traces, and their patterns
  after confirmation. **Preferences → Logs** (`/params/logs`) configures retention and also
  offers this purge.
  An authorized agent can read this journal through **Galaris** with `incidents_list`
  filters and paginates errors, then `incident_get` opens one occurrence's trace.
  Activate the connection and delegate personal, team or all scope as needed.
  Only all scope exposes incidents without an agent and global pattern diagnostics.
- **Administer → Laboratory** (`/lab`) groups work analysis and mechanism evaluations,
  filtered by permissions. The menu appears when the active role grants access to at
  least one entry. See the [Lab guide](lab-ai.md).
- The account menu opens your profile (`/authorize/profile`) and **My API Tokens**
  (`/user/tokens`). It also changes language, theme and active role.
  Managing personal tokens and agents' MCP tokens requires an authenticated web
  session. An API token cannot list, create, update or delete them, or obtain a web
  JWT through renewal or role switching, even when its owner is an administrator.
  Passwords, profiles, avatars, MFA, dismissed help, the default role and personal
  LLM/voice preferences are also managed through a web session. API tokens cannot
  create, update or delete accounts through administrative routes. The usual
  privileges are still required in the web application.
- **Administer → Users & Permissions** (`/users`) groups accounts, teams and roles.
  On **Users**, search by name or email and combine the **Role**, **Team** and **Status**
  filters. Manage assignments in the account editor. To create an account, enter and
  confirm its password or enable **Send an invitation by email**. Recipients have
  24 hours to choose their password and activate the account. In a pending account,
  **Resend invitation** sends a new link and replaces the previous one. Configure
  the mail server in **Administer → Preferences → System → Platform SMTP**.
  Choose the connection security and authentication offered by your relay, then enter a
  recipient and select **Send test email**. On the
  **Roles** tab, select a role at the top of the page and click a privilege row or its
  switch to change it. Each change is saved immediately. The role buttons stay visible
  while the list scrolls. The **Privileges** tab for organizing
  categories is available in development mode. Open **Teams** (`/users?tab=teams`)
  to manage [teams, their members and leads](teams.md). The account dialog also offers a
  **Team lead** checkbox for each selected team.

<a id="missing-action"></a>
## A menu or button is missing

First check the active role in the account menu. The generated map lists visibility
privileges: one privilege within a group is sufficient; ancestor requirements also apply.
Creation, editing, sharing and deletion may require additional privileges enforced by the API.

Some entries have availability conditions: **Chat** can be disabled globally; the
**Mail** needs an available mail service; the **Console** depends on the embedded
executor; **Preferences → Browser** depends on browser availability. Harness submenus come
from the server catalog. A section with no visible entries disappears. A direct link bypasses no permissions.

An agent guiding you should give **section → screen → tab → action**, using labels in
your language and explaining relevant prerequisites. If it does not know your role or
configuration, it should ask for the displayed label or message instead of concluding a
feature does not exist. Documentation describes the software's possibilities; it is not
an observation of your session.
When conversation replaces durable work, its successor waits for confirmed termination
of associated work items and processes. Uncertain remote stop remains pending and never
starts a duplicate. An active Goal requires its own coordination. Independent work and
your manual holds remain preserved. If a destination differs from the request, the agent
may ask for clarification on the same work before sending or changing a resource.
