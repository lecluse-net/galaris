<p align="right"><a href="../../fr/reference/functional-catalogue.md">Français</a> · <strong>English</strong></p>

# Galaris — detailed feature and concept catalogue

Galaris is a self-hosted platform for building a team of AI agents, giving them tools to act and
following their work over time. Conversations, work items, goals, documents, memory, models and
integrations form a common system. An agent can converse, consult authorized information,
produce deliverables, involve colleagues, trigger external workflows and retain useful knowledge.

Each chapter describes a use case, the permissions it requires and its limits. The catalogue covers the source revision you are reading, which can include features added after your installed version. Access depends on your role, connected Services and configured models.

| What do you need? | Where to look |
|---|---|
| An example you can follow from request to result | [Complete journeys](#parcours) |
| An explanation for an unavailable feature | [Availability and limits](#limites) |
| The name and purpose of a tool an agent can call | [MCP function inventory](#mcp) |
| The module that owns a feature and its sources | [Module index](#couverture) · [Generated project map](../architecture/generated/project-map.md) |

Release checks appear under [Operations](#exploitation). The [plan register](../../../project/plans/README.md) records proposed changes and their status.

## Contents

1. [Concepts and relationships](#concepts)
2. [Getting started and shared interface](#interface)
3. [Accounts, roles and teams](#comptes)
4. [Agent identity and management](#agents)
5. [AI models, profiles and providers](#modeles)
6. [Harnesses and execution environments](#harnais)
7. [Conversations and native chat](#chat)
8. [External messaging and contacts](#messageries)
9. [Voice and live calls](#voix)
10. [work items, planning and collaboration](#taches)
11. [Durable goals](#objectifs)
12. [Memory and knowledge retrieval](#memoire)
13. [Documents, mind maps, Datasets and applications](#documents)
14. [Topics](#sujets)
15. [Dream and learning](#dream)
16. [Skill library](#skills)
17. [Services, connections and MCP server](#outils)
18. [Files and resources](#fichiers)
19. [Web search and browser](#web)
20. [Console, Linux environment and source code](#console)
21. [Images, audio, music and video](#medias)
22. [Email](#mail)
23. [Calendars and triggers](#calendrier)
24. [Business processes, n8n and webhooks](#processus)
25. [AI Lab and evaluation](#lab)
26. [Activity, costs and incidents](#supervision)
27. [Settings, hosting and operations](#exploitation)
28. [Complete example journeys](#parcours)
29. [Availability and limitations](#limites)
30. [Inventory of agent-accessible functions](#mcp)
31. [Module coverage and sources](#couverture)

<a id="concepts"></a>
## 1. Concepts and relationships

### Objects you work with

| Concept | Meaning | Role in Galaris |
|---|---|---|
| **User** | A person with an account | Signs in, manages preferences, converses, supervises agents and receives granted access. |
| **Agent** | A durable AI identity | Has a name, personality, job description, human manager, models, tools, skills and memory. |
| **Team** | People and agents grouped together | Organizes membership, authorizes supported conversations and can receive document shares. |
| **Model / AI resource** | Provider inference capability | Produces text, embeddings, images, transcription, speech or media according to capabilities. |
| **Model profile** | Coherent AI resource selection | Assigns four text levels and specialized uses; may be current, agent-specific or selected by a person. |
| **Decision model** | Closed-choice resource | Selects allowed answers for routing, topics or memory; writing stays with the same profile's text model. |
| **Harness** | The program running an agent | Executes the model–tool loop, reports progress and returns a result. |
| **Service** | Integration or capability set | Declares functions, parameters and optional messaging, file or event services. |
| **Connection** | An agent's access to a Service | Holds activation, configuration, credentials and allowed functions; the eight system-service connections are mandatory and protected. |
| **Durable inference** | Model request recorded before execution | Freezes request/authority, retains attempts/results and supports reading, subscription, pause, stop, resume and replay. |
| **Skill** | Packaged instructions and resources | Describes a reusable method, possibly with files; grants no Service permissions. |
| **Conversation / room** | An exchange on a channel | Retains messages, authors, files, topics and resulting work. |
| **Round** | Processing of incoming messages | Aggregates input, executes a short response and records actions, attempts and deliveries. |
| **Work** | Work with an identifiable result | Retains a self-contained objective, agent, optional steps, attempts and durable result. |
| **Plan / child work item** | Real decomposition of work | Each step becomes tracked work with dependencies, criteria and deliverables. |
| **Goal** | Objective pursued over cycles | Triggers work by frequency or parent goal, evaluates progress and maintains follow-up. |
| **Goal cycle** | Work-and-evaluation pass | Links a work item to a verdict and prepares the next Goal step. |
| **Process** | Internal BPMN or external business workflow | Owns its definition and tracked runs; the native engine coordinates AI, humans, tools, code, branches and child Processes. |
| **Process actor** | Named human or agent role | Assigns activities to executors; input/output variables define each activity's contract. |
| **Code repository** | Git checkout on the SSH Console | Opens in VS Code OSS from chat, with its own rights and a `galaris://code/<uuid>` reference. |
| **Internal file** | Immutable bytes under `file://<uuid>` | Has a mutable name, metadata and business references; access follows its owners or retaining resources. |
| **Run / attempt** | A concrete execution | Distinguishes a try, recovery and new execution, with costs and errors. |
| **Personal memory** | Durable knowledge private to an agent | Searchable, revisable and sourced; managing the agent does not share its memories with other agents. |
| **Document** | Text (HTML) or Data (JSON) resource | Common identity, title, owner, versions, current summary and shares; a Text page may combine media and interactive applications. |
| **Dataset / Data document** | JSON document under `data://` | Shares the Text document library and contracts; each resource retains its rights and history independently of referencing pages. |
| **Application in a document** | HTML, CSS and JavaScript running in the page | Forms, simulators and visualizations; Dataset access requires reader rights and personal consent for the document revision. |
| **Personal document folder** | User-specific classification with a stable reference | Organizes accessible documents; automatic sharing can grant additional rights on its owner's documents without changing anyone else's organization. |
| **Attachment memory** | A file's textual/documentary companion | Retains attachment identity, metadata, descriptions and links to documents using it. |
| **Topic** | Subject shared across activities | Links conversations, work items, documents, memories and participants beyond one channel. |
| **Contact** | Person observed by an agent | Links messaging identities and knowledge within the agent's scope. |
| **Resource URI** | Canonical object/file address | Lets tools read and transmit the same resource without inventing local paths. |
| **Dream** | Platform background work | Classifies topics, extracts knowledge and maintains memory. |
| **AI Lab** | Experimentation workspace | Captures cases, compares models and measures mechanisms with judgments and evidence. |
| **Galaris knowledge** | Installed-version documentation searchable by authorized agents | Guides, navigation, architecture, decisions and plans with provenance; plans remain prospective. |
| **Incident** | Recorded failure | Links error/context, groups occurrences and retains diagnosis/remediation. |

### From a message to a result

```mermaid
flowchart TD
    H[Human or external event] --> C[Conversation]
    C --> R[Short reply]
    C --> T[Durable Work]
    H --> G[Goal]
    G --> Y[Cycle]
    Y --> T
    T --> P[Plan and child_work_items]
    T --> O[Services and colleagues]
    C --> X[BPMN or external process]
    O --> X
    O --> D[Documents and files]
    T --> F[Result and delivery]
    X --> F
    F --> C
    F --> J[Goal judgment]
    J --> G
    C --> B[Journal and evidence]
    T --> B
    B --> M[Dream and memory]
    M --> C
    M --> T
```

Conversation remains available during background work. Goal cycles reread follow-up and previous
results rather than merely repeating prompts. A Process can continue in n8n while Galaris tracks
it. Documents support successive contributions; memory retains knowledge worth recalling.
**Production, delivery and evidence** are separate: “file sent” in prose does not replace a
transport result. Resource origins, executed tools, results and available delivery receipts persist.

<a id="interface"></a>
## 2. Getting started and shared interface

- **Welcome journey.** Seven selectable setup steps include the default language. The timeline
  wraps to the available width, provides previous/next navigation and links to configuration
  screens under the user's rights; language selection saves automatically.
  For the Administrator role, Welcome remains the account's home page until explicitly confirmed, including on a
  preconfigured instance. The Galaris logo returns there while it is pending; a failed save
  keeps the journey visible and offers retry.
- **Guided home page:** discovery panels check usable chat models, agents, tools, active
  messaging, skills and processes, respecting rights and existing configuration.
- **Guided first mission:** once essential setup is complete, Welcome offers a notes summary,
  project presentation or work plan with editable synthetic examples. It creates a conversation,
  submits a durable Work to the chosen agent and retains progress in the browser tab. Sending
  again uses the same message identity. Completed work and an available document to review are
  distinct; no rights or Services are enabled, and ordinary model costs apply.
- **Contextual help:** explains domain concepts/workflows. Closing or selecting “Got it”
  dismisses help for the account across devices. Failed saves leave it visible for retry.
- **Domain navigation:** chat, agents, activity, goals, documents, memory, topics, Dream, Lab,
  incidents, processes, models and settings, sometimes as tabs/panels of shared pages.
- **French/English/Simplified Chinese UI**, light/dark themes and **Solaire** palette; interface language is
  independent of agents' working languages and content languages.
- **Environment labels:** development, test, staging and demo have distinct banners/labels;
  only `dev` enables development behavior.
- **Responsive UI:** mobile below 1024 CSS pixels, desktop above; panels/forms/editors adapt.
- **Installable PWA:** Android/iPhone home-screen installation and persistent sessions.
  Updates renew interface cache and reload tabs while preserving sessions.
- **Live updates:** messages, activity, work items, LLM calls and Dream use events; subscriptions
  target active authorized consumers and restore/resynchronize after reconnect.
  Page startup groups subscription requests to preserve live Chat updates while opening views.
- **Search/filter/pagination:** domain-specific text, agent, state, period, topic, owner and
  provider filters; default 50 items with 10, 20, 50, 100 and 500 choices.
- **Lazy selectors:** agents/topics load on opening, retain selections, allow retry and reject
  late results from previous contexts where applicable.
- **Diagnostics:** API errors show available problem, route and HTTP status, distinguishing
  timeout from network failure.
- **Long operations:** no general client HTTP deadline for Lab, document transfers or harness
  work; explicit cancellation remains. Old-session responses are rejected; server/provider/proxy limits apply.
- **Resource opening:** authorized links, Work references and attachments open appropriate
  details/viewers; relevant inspectors allow copying references and JSON.
- **Browser history:** Back/Forward restores visited conversations, Documents, Datasets and file
  locations on desktop and mobile. Drafts are protected and late responses from an old location
  cannot replace the current selection.
- **Information pages:** About provides features, credits and license; menu footer shows build
  tag, otherwise branch/short commit. Welcome and unknown-route handling complete the shell.
  Credits also list the technologies used and their licences.
- **Documented navigation:** screen/tab guide and generated frontend routes, FR/EN labels and
  visibility conditions; product-aware agents can use them to guide users.
- **Shared context menus:** applicable conversation, message, Document, file, Work, Goal and Topic
  actions support right-click/keyboard while respecting selections, typing and rights. Outside
  clicks close the menu chain without blocking the clicked target.
- **Development visual reference:** Developers shows palette, components, icons, states and editors
  with synthetic data and nonpersistent interactions. Its route/navigation are excluded outside `dev`.

### Loading, sessions and refresh

The PWA still needs the Galaris server and business services; agents are not autonomous offline.
Update checks retry even if the browser incorrectly reports offline. Development disables PWA
caching. Shared identity/agent/privilege loading coalesces requests and rejects old-session results.

French/Chinese catalogues load on first use; language switches apply after loading and discard
obsolete choices. Failed downloads remain retryable, with English available at startup. The PWA
restores its theme and signals its current colour to Chrome when returning to the foreground;
Chrome controls Android manifest/WebAPK updates. Native fallback background stays dark regardless
of the interface's current theme.

Sources: [user guide](../user/README.md), [PWA](../user/pwa.md),
[onboarding](../../../back/app/onboarding/), [shell](../../../front/app/index/),
[help](../../../back/core/user/help_service.py), [navigation](../user/navigation.md),
[first mission](../../../front/browser-tests/work-experience.spec.mjs),
[menu map](../architecture/generated/navigation.md), [HTTP waiting](../../../front/core/apiWaiting.test.mjs).

### Windows and Linux desktop client

The Electron client opens the server interface in a dedicated window. Official releases
may include a Windows NSIS installer, Linux AppImage and Debian package for x64. Users
enter their server's HTTPS origin and sign in normally. Each origin keeps separate cookies
and local data; switching servers does not revoke the previous session.

Tabs share the server session and keep page state while switching. Internal links opened in
new tabs stay in the client; external links open the usual browser. Titles follow the current
page and language. `Ctrl+T`, `Ctrl+W`, `Ctrl+Tab` and `Ctrl+Shift+Tab` create, close and switch
tabs. Tabs are not restored at restart. French/English spellchecking offers suggestions and
dictionary additions; the initial dictionary download requires Internet access.

Windows and AppImage check for client updates at startup and every six hours. Downloading
precedes an explicit restart decision; closing the client alone never installs an update.
Debian upgrades are manual. Client and server updates remain independent. Unsaved-edit
protection applies when closing, switching servers or restarting for an update.

Server pages have no Node access or preload. Microphone, camera, notifications and clipboard
reading require native consent. The server and network remain necessary; closing quits the
client. Physical peripherals, Web Push and signed upgrades between releases still require
qualification on the target platforms.

### Share a local tool or show a window from your computer

Use **Galaris → Local MCP** in the Windows/Linux client to discover or import a configuration and select the MCP server to share. With Service editing rights, enable its relay, then configure the agent’s connection and tools. Keep the computer awake and the client open. In text Chat the agent can also request a screenshot. On the device that sent the message, select a screen or window, inspect the preview and decide whether to send it for each request. [Share tools and screenshots](../user/desktop.md)

Sources: [desktop journey](../user/desktop.md),
[desktop architecture](../../../project/decisions/0292-desktop-client.md),
[desktop policies and tests](../dev/desktop.md).

<a id="comptes"></a>
## 3. Accounts, roles and teams

### Accounts and sessions

Account administration, profile, password, avatar, MFA, personal preferences and personal/agent
MCP token management require an **authenticated web session**. Even an administrator's API token
cannot perform these mutations, manage tokens or obtain a web JWT through refresh or role switching.
The usual privileges remain necessary in the web interface.

- Register the first administrator on a fresh instance. Further registrations default to
  closed; System preferences can open them. Role assignments grant new accounts their rights.
- Sign in/out and edit profiles. **My preferences** groups identity, language, security,
  models, voice, messaging identities and chat document display.
- Authorized user creation/view/edit/activation/deletion, protecting the last administrator access.
- Personal display name and avatar upload/display/removal.
- Personal model profile/voice selection, also manageable by authorized administrators,
  used notably for document dictation and read-aloud.
- **TOTP** setup/confirmation/status/disabling and regeneration of single-use backup codes.
- Repeated-login protection, rotating session tokens and session-family revocation.
- Explicit login waits for identity before closing; errors remain visible and late responses
  cannot replace the current account.
- Named personal integration tokens: create, enable, disable, delete; distinct from agent MCP tokens.

### Invite someone and prepare their home page

Under **Administer → Users & Permissions**, assign roles and teams in the account record. With platform SMTP configured, choose the email invitation. The recipient has 24 hours to follow the link and set a password. If delivery fails, the account stays pending and resending replaces the previous link. [Invite a colleague and retry a failed delivery](../admin/README.md#invite-colleague)

Members see their teams and the agents they can contact on their home page. They can open a teammate’s profile and inspect the Service and status of a team agent’s connection. Viewing parameters or changing the connection requires management access. [Navigation by role](../user/navigation.md)

### Rights and roles

**RBAC** groups privileges into assigned roles. Administration manages privileges, roles,
assignments and privilege lists. Users select active roles/default assignments within their
allowed choices. Viewing, editing, administration and particular actions have separate rights,
enforced by menus, APIs and resource access. Agent management, team membership and document
readership do not automatically grant all administrative rights.

Contacts, Files, indexing, text/voice history, LLM calls, Permissions, models, profiles and
harnesses have independent privileges. Preferences settings can also be delegated by function;
system rights do not open all settings. Initial privilege categories follow the interface
language and remain administrator-owned: renames, deletions and moves survive synchronization.
Categories grant no access. The [privilege guide](../admin/privileges.md) lists codes, scopes
and the one-time preservation of existing role grants.

Composite views retain each source domain's rights: a Topic, preview or linked Work does not
open otherwise forbidden history, Documents or Datasets. Read and edit privileges can be delegated
separately, including settings by function. Approval also requires the designated responder's
current decision privilege; restoring revoked rights does not replay an earlier answer.

### Teams and conversation permissions

- Create, rename, delete and reorder teams using drag, touch or keyboard.
- Add/remove people and agents, with multiple memberships; inspect counts/members, search
  humans and select agents.
- Shared teams permit supported dialogues. Managers retain access to their agents; global
  administrators may contact them. Each messaging connection can block agent-to-agent exchanges,
  restrict them to shared teams (the default), or allow a wider scope.
- Rights are not transitive through a third member and do not expose others' private conversations.
- Revocation blocks new exchanges/affected response fragments; admitted work items keep their lifecycle.
- Team document shares follow current membership and remain separate from chat rights.

Native calls also require `CHAT_CALL` in a personal conversation; teams are not their sole control.

Sources: [accounts](../../../back/core/user/router.py), [authorization](../../../back/core/authorize/router.py),
[teams](../user/teams.md), [team contract](../../../back/core/team/contracts.py).

<a id="agents"></a>
## 4. Agent identity and management

An agent retains identity through conversations, work items and model changes. Its profile includes:

- permanent system code, first/last name, title and avatar;
- job title, rich-text job description and personality;
- human manager and teams;
- model profile, voice and harness;
- tool connections, authorized skills and MCP access.

Profiles, avatars and titles are managed under rights. Permanent codes serve integrations and
workspaces and remain unchanged during an agent's lifetime. Deletion releases the code for a
new agent while preserving history; older archived agents also release their codes upon reuse.
An active duplicate produces an explicit error. Selectors filter by action: manageable agents,
authorized chat partners or eligible team members. Standard titles follow UI language; custom
labels, deletions and customizations survive initialization.
Avatar reads follow the selector's scope without requiring Agent administration;
uploads and deletions retain their separate permissions.

An agent can have only a first name. Creation and updates require a non-empty first name that
is not whitespace-only; the last name is optional and can be omitted or cleared.

`agent_list`/`agent_get` expose colleagues and detailed profiles. Delegation retains requester
and recipient rather than silently changing executor identity. Directory results include
`galaris://agent/<id>` for authorized rereading of current job/personality. Profiles also expose
harness state, lifecycle actions, logs, blocking work items and MCP URL/tokens for external clients.

### Delegated administration and portraits

**Agent** exposes `agent_list` and `agent_get` in its default `usage` scope. With delegation,
it can create, update and delete agents and manage teams, connections, local function permissions,
harnesses and shared references. Administrative calls check the active human manager's privileges.
The connection's
local scope intersects that human scope, which only `AGENT_MANAGE_ALL` extends globally.
Agents cannot delete themselves, change their own manager
or assign administrative connections. System services stay protected and revocation also applies
to already mounted MCP servers.

The form opens immediately while selectors load; title catalogues include subsequent pages.
Ask actions require an explicit human decision or a matching remembered permission.
Changing the manager invalidates remembered runtime permissions.
Temporary notifications can be dismissed before their expiry
and tooltips use readable contrast.

Avatars can be uploaded, read from an authorised URI or generated from the target's identity
and personality. Generation uses the caller's image model, waits for registration and creates
no Process. All paths store an optimised JPEG within **500 × 500 pixels**, preserving proportions
and orientation without enlargement or EXIF metadata. Failure, revocation or a concurrent edit
preserves the current avatar; late reads cannot replace it. Generation requires a configured
image resource and never silently falls back to a text model.
In the agent profile, **Generate avatar** opens a dialog for instructions before starting
generation with the default LLM profile. Instructions specify the style, including realistic
human portraits, and remain available after a failure. An agent uses `agent_avatar_generate`
to regenerate and replace an authorised target's portrait through Agent.

Any change to the agent while generation runs prevents replacement, including an avatar replaced
and then restored; the current state is preserved.

Sources: [Agent contract](../dev/agent-admin.md),
[delegation and MCP journeys](../../../back/app/agent/tests/test_agent_admin.py),
[permissions administration](../admin/service-administration.md).

### The Galaris assistant offered at installation

**Galaris** is offered once to help understand/configure/administer the platform. It uses the
**internal harness**, follows the **current LLM profile** and belongs to the first active
administrator. Fresh installs wait for registration; existing installs receive the offer at DB sync.

Ordinary skills/connections are initialized. At creation, Galaris receives documentation and
execution-inspection permissions. The assistant individually receives `galaris-knowledge`, `galaris-lab` and
`galaris-plugin-development`, while global assignment remains disabled. The Lab connection stays inactive: having its skill does
not grant permission to execute Lab tools.

At creation, Services, Agent and Skills start active with the `all` management scope.
Chat starts active with the `all` inter-agent communication scope.
Goals and Processes start active with personal scope. Previously initialized assistants
do not automatically receive this expansion; saved restrictions and disabled connections remain.

Identity, mission, profile, harness and permissions remain editable. Subsequent sync preserves
choices, revocations and deletion, without recreating renamed/deleted agents. A preexisting
`galaris` code results in a suffix rather than modification. A usable model and connections remain required.

Sources: [schemas](../../../back/app/agent/schemas.py), [API](../../../back/app/agent/router.py),
[UI](../../../front/app/agent/), [initialization](../../../back/app/agent/defaults.py),
[customization guarantees](../../../back/app/agent/tests/test_default_agent.py).

<a id="modeles"></a>
## 5. AI models, profiles and providers

### Connecting and discovering AI resources

Administration supports choosing catalogue providers/custom compatible servers; configuring URLs,
parameters, authentication and activation; testing connections and discovering/selecting resources;
recording stable Galaris codes, labels, technical names and capabilities; viewing/editing context
limits, modalities and pricing; refreshing metadata, including `models_dev` enrichment;
installing/removing models where supported (notably Ollama); and connecting/disconnecting
supported device-code authentication.

Resources distinguish text, decision, vision, documents, embeddings, images, transcription,
voices, audio/video understanding, music, sound effects and video generation. Provider support
does not guarantee every model's capabilities. Multiple capabilities on one resource survive
save/reopen. Discovery filters include **Documents / PDF** and **Decision**; document discovery
selects file-input/text-output resources, so incomplete metadata can hide compatible models.
Multimodal discovery retains all capabilities; explicit refresh updates metadata.

**Providers & Models** opens on **Providers** by default unless a link requests another permitted
tab. **Models in use** retains profile settings and external-client configuration. The expandable
profile-API explanation has been removed; the API and client configuration remain available.

All provider key fields stay masked without a reveal action. Stored keys use the fixed
`**********` indicator, never their actual value. Each field keeps its label visible in
small text inside the field. Empty input retains the secret; new
input replaces it; the remove button deletes it after confirmation. Removing a required key
deactivates the provider, while removing an optional key preserves its active state. These
rules cover catalog connections, custom connections and the OpenRouter management key.

Chat/Responses calls without an explicit output budget request the model's published output
capacity within the estimated remaining context. The models.dev catalogue can supplement provider
metadata; discovery is cached for five minutes and existing configurations benefit automatically.
Explicit budgets take precedence; unknown capacity keeps the provider default. Compaction and
remote Responses histories do not receive a locally calculated budget. Physically truncated output
does not count as successful Work completion.

The Responses proxy completes function arguments when the provider sends their remaining bytes
only in an argument-done or function-done event. It preserves the streamed prefix and separate
calls; contradictory arguments fail before tool execution.
See the [proxy contracts](../../../back/tests/test_llm_call_trace.py).

Provider configuration saves automatically after a successful connection test; subsequent changes
to relevant fields save without a separate save button.

### Nightly model pricing

Configured models can refresh input, output and cache-read rates nightly around **3 a.m. in the
installation timezone**, with catch-up after downtime. Provider prices take precedence; models.dev
supplements missing fields for the same provider and exact model identifier. Each imported rate
retains its source and date. Missing or invalid rates leave existing values unchanged; explicit
zero remains zero. Failed refreshes preserve prior prices and dates and retry after 30 minutes.

In the model editor, disable **Update prices every night** to retain manual or negotiated prices.
Historical calls keep their recorded rates and costs. Freshness depends on published source data.

Sources: [model configuration](../user/navigation.md),
[pricing refresh](../../../back/app/llm/pricing_sync.py),
[pricing guarantees](../../../back/app/llm/tests/test_pricing_sync.py).

### Optional initial OpenRouter configuration

A **fresh installation** receives OpenRouter without an API key, nine models and a prefilled
**Default** profile. No network call, account, secret or installation-specific pricing is supplied.
Provider access must be configured or assignments replaced before use.

| Shipped resource | Initial assignment |
|---|---|
| DeepSeek V4.1 Flash 1017 | Four text levels and vision |
| GPT 5.4 Nano | Documents |
| Whisper large v3 | Transcription |
| MiniMax Hailuo 3 Max | Video generation |
| Google Lyria 3 Clip Preview | Music generation |
| TypeSafe Jev 1.13 | Decisions |
| Qwen3 Embedding 4B | Embeddings |
| Google Nano Banana Pro / Gemini 3 Pro Image | Images |
| NVIDIA Nemotron 3 Nano Omni (free) | Audio/video understanding |

Text levels use `none`, `low`, `medium`, `high` reasoning effort respectively. Text fallback for
decisions is initially allowed. These are stored references, not commercial availability promises.
Administrator edits, renames and deletions persist. **Existing databases are not prefilled.**
Deleting the last profile requires creating a replacement, possibly empty. Prices refresh normally.

### Profiles and model selection

Profiles change model policy without reconfiguring every agent. A profile can be current,
explicitly assigned to an agent or selected in a person's preferences.

| Level | Code-assigned uses |
|---|---|
| **Ultra low** | Model-based Dream mechanisms |
| **Low** | Dispatcher and short conversations |
| **Standard** | Standard execution |
| **High** | High execution, Planner and Lab |

Each level may set provider **reasoning effort**, distinct from Work standard/high complexity.
Specialized selections cover vision, documents, audio/video, sound/music/video generation,
images, transcription and embeddings. Voice is per agent/user. Optional **Decision** selection
accepts decision-capable resources and a fallback policy; text remains for writing and unconfigured
specialization. **Explicit profiles are exclusive**: missing resources are not borrowed. Otherwise,
agents/users follow the current profile. Profiles support creation, editing, deletion and activation.

Text uses **Pydantic AI**, SDK profiles and endpoint constraints for reasoning, token limits and
sampling, without guessing profiles from model prefixes or borrowing another provider's profile.
Unknown extensions pass through. An explicit parameter rejection before generation may permit
removing that optional setting and a bounded retry, never messages, tools, budgets or output formats.
Timeouts, quota errors and partial streams do not trigger this negotiation. Functional incompatibility
remains an error; requested effort remains in activity even if translated. The
[parameter matrix](../dev/provider-parameters.md) covers simulated-transport contracts without paid calls.

<a id="fallback-profiles"></a>

### Secondary profile and provider capacity

With `LLM_PROFILE_EDIT`, select or clear the **Default fallback profile** under
**Configure → Providers & models → Models in use**. **Primary profile** sets the current
profile for the instance. **Displayed profile** selects the model assignments to view or edit.
The three selections are independent.

An agent's explicit **Secondary profile (fallback)** takes precedence for all usages.
Agents with no secondary profile inherit the instance default. After an eligible provider
failure, a text or structured inference can try the model assigned to the same usage in
the selected fallback profile once. A missing usage or identical model leaves that call
without failover. When access to the ChatGPT subscription is refused, failover requires a
non-subscription model from an active API provider. Automatic Mail work items and their child
Work items that would use a personal ChatGPT subscription follow this route. The work item details
show whether an eligible fallback was available.

The internal harness can switch during a stream and retains that choice for the run, preserving
completed tool results. Call logs record both calls, costs and the reason. Explicit Lab candidates
stay fixed; an already published raw gateway stream cannot switch provider. Content refusals,
cancellation, authorisations and budgets still apply.

Call concurrency is configurable **per provider**, shared across its models. Admission distinguishes
live voice, text conversations and background work, protects dialogue capacity and advances older
requests. Equal-priority work shares capacity across owners while retaining each owner's order.
Providers have independent queues; cancellation releases a reservation. Lowering a limit lets
engaged calls finish; zero means no application concurrency limit. Remote quotas still apply.

Live transcription receives voice priority from audio arrival; file transcription and work items launched
from conversations remain background work. Each work item has its own rotation context. Other requests
retain their round, run, Process, source, agent or requester as applicable, so users sharing a model
profile do not become one owner. Attribution changes neither priority nor permissions.

Sources: [profile settings API](../../../back/app/llm/profile_router.py),
[fallback model selection](../../../back/app/llm/llm_service.py),
[fallback tests](../../../back/tests/test_profile_fallback.py),
[agent profile contract](../../../back/app/agent/schemas.py),
[provider scheduler](../../../back/app/llm/provider_scheduler.py),
[admission guarantees](../../../back/app/llm/tests/test_provider_scheduler.py).

### Decision contracts

Closed-choice answers are validated before application. The current adapter uses OpenRouter;
decision-only resources cannot serve chat. Without Decision selection, existing text paths remain,
including a single local LLM.

| Workflow | Decision role | Retained text/code role |
|---|---|---|
| Work dispatcher and AI-peer admission | Select allowed routes, efforts and other choices | Rights, harness policy; no inference if only one route/effort remains |
| Activity/message topics | Reuse topic, detect continuity or request creation | Write new title/description/keywords and apply creation policy |
| Dream memory extraction | Ignore sources without durable facts, link covered facts or request extraction | Write/validate new or incompletely covered knowledge |
| Memory acquisition | Confirm full equivalence with a close candidate | Retrieval, rights, fact preservation and idempotent provenance linking |
| Goal monitoring | Choose `CONTINUE` or `STOP` from cycle evidence | Preserve the work item result; no generated tracking, review or text-model substitution |

Planner and learning remain generative. Without a Decision model, Goals continue on their
schedule without automatic completion. Deterministic maintenance and
transitions add no decisions. **Text fallback on failure** permits at most one call in the **same
profile**, low for Dispatcher, ultra low for Dream, or can be disabled. A personal profile lacking
specialization does not borrow the global one. Authentication, permission/payment refusal,
cancellation, stop and lease loss never become model bypasses. Low confidence alone does not
trigger fallback; absent probabilities are not invented.

Durable requests freeze choices/models/parameters. Traces distinguish specialized/fallback calls,
retain costs and identify origin/reason. Resume rejects incompatible model/connection changes.
No additional Decision-specific deadline is imposed by default; the shared LLM call duration
ceiling and explicit/workflow limits apply. Quality,
cost and latency are measured in Lab: filtering followed by writing can add a call.

Sources: [profile decisions](../../../back/app/llm/profile_decisions.py),
[decision inference](../../../back/app/llm/decision_service.py),
[workflow guarantees](../../../back/tests/test_decision_workflows.py),
[initial configuration](../../../back/app/llm/initial_configuration.py).

### Providers present in the repository

| Integration | Role |
|---|---|
| **OpenAI API** | Models/services including text, media and real-time according to resource |
| **OpenAI Codex device authentication** | Personal connection separate from API keys; authority follows its human owner |
| **Anthropic API** | Anthropic models through the provider contract |
| **Google Gemini** | Declared multimodal services, including images, embeddings and voice |
| **Google Cloud TTS** | Dedicated voice catalogue and synthesis |
| **OpenRouter** | Multiple models, discovery and registered multimodal services |
| **Mammouth AI** | Text, vision, embeddings, images and audio/video understanding |
| **DeepSeek** | Text and model-specific protocol adaptation |
| **Fireworks** | Declared text, vision, images and embeddings |
| **Groq** | Declared text/vision and transcription |
| **Mistral** | Declared text, vision and embeddings |
| **Hugging Face** | Chat and vision, embeddings, transcription, speech and images according to served models and integrated routes |
| **Together, Cerebras, xAI, NVIDIA, Cohere, Perplexity** | Dedicated discovery/adaptation bridges and their own capabilities |
| **ElevenLabs** | Synthesis, transcription, music and sound effects by selected service |
| **SunoAPI.org** | Third-party music/sound generation; account separate from a Suno subscription |
| **BytePlus LAS** | Video generation, notably Seedance |
| **Azure Speech** | Regional speech synthesis |
| **Ollama** | Local model discovery and management |
| **models.dev** | Model metadata, not an execution engine |

See [provider bridges](../architecture/flows/llm-provider-bridges.md). Commercial capabilities,
quotas and models remain those of the configured external account.

For Hugging Face, open **Models → Providers**, select the existing connection, then choose
Embeddings, Transcription, Speech or Images. Add a catalog model and assign it to the
matching profile usage. The token needs Inference Providers permission. Catalogs follow
live models on integrated routes: HF Inference and DeepInfra for embeddings/transcription,
DeepInfra for MP3 speech, HF Inference for images. Realtime voice, music, video and image
editing are not offered by this bridge. An empty list means no live model is available
on integrated routes for that category.

### Using Galaris as a model gateway

Compatible **Chat Completions**, **Responses** and **Anthropic Messages** facades include model
discovery and Anthropic token counting. External clients such as Claude Code use configured models
with Galaris traces. Explicit model codes win; family/level aliases map Haiku → ultra low,
Sonnet/Luna → low, Opus/Terra → standard and Fable/Sol → high. These are Galaris mappings, not
universal product equivalences.

Personal subscriptions retain their owners across originating-user work/delegations; technical
identities cannot borrow another person's subscription. Tracking distinguishes inference cost,
billed/estimated cost, subscription usage and missing data. Personal ChatGPT use requires explicit
stored confirmation. Revocation blocks calls despite connected authentication; ownership changes
require new confirmation.

### ChatGPT subscription limits

The account catalogue offers a separate **Fast** resource when the provider advertises that
mode for a model. It retains the standard model's capabilities and context window and can be
selected separately in profiles. It uses priority service with higher subscription consumption;
no variant is invented for models that do not advertise it. See the
[Fast variant guarantees](../../../back/bridge/openai/tests/test_fast_models.py).

Device-authenticated provider settings show account-reported **percentage used**, window duration
and reset date when available, with check time and refresh. These are **whole-account** limits,
including outside use; reading them makes no inference call. Provider-admin rights, valid owner
and usable authentication are required. Missing windows/errors remain unavailable, without invented
quotas. This is neither a per-agent budget nor API-model billing.
The account's additional credit balance appears in credits alongside subscription windows,
without a balance gauge. Zero remains visible; missing values or unlimited entitlements are
not converted into zero. Refresh reads the balance together with the windows.

Sources: [quota reading](../../../back/bridge/openai/codex_quota.py),
[checks/errors](../../../back/bridge/openai/tests/test_quota.py).

The shared **Usage and credits** panel serves providers with a registered reader: ChatGPT,
ElevenLabs, Mammouth AI, OpenRouter, DeepSeek and SunoAPI.org. It displays known amounts in
their units and identifies account/key scope. Balances without a ceiling have no gauge; zero
values and overages remain visible. Mammouth API credits are separate from application quotas;
OpenRouter account credits require a management key, otherwise remaining key funds are displayed.
OpenRouter shows only this amount, without a gauge or percentage based on cumulative purchases.
Values are read on opening, on request and **every five minutes while the panel remains open**,
without inference.
Fireworks displays no balance or usage panel because the balance cannot be read with the
API key; its monthly spending ceiling never substitutes for available funds.

Sources: [shared contracts](../../../back/app/llm/provider_facade.py),
[provider tests](../../../back/app/llm/tests/test_provider_quotas.py),
[interactions](../../../front/browser-tests/provider-quota.spec.mjs).

### Profile-based public APIs

Profiles have a stable **API Code**, preserved on rename and backfilled by DB sync. Clients select
uses rather than providers; reassignments affect subsequent calls without redirecting admitted ones.

| Selector | Use |
|---|---|
| `<profile>/text/ultra-low`, `<profile>/text/low` | Ultra low and low |
| `<profile>/text/standard`, `<profile>/text/high` | Standard and high |
| `<profile>/text/default` | Standard alias |
| `<profile>/embedding/default` | Embeddings |
| `<profile>/decision/default` | Decisions |

Bases are `/api/profile/openai` and `/api/profile/anthropic`. `/models` and `/v1/models` expose
assignments from **all profiles**, not only current; `/api/profile/models` also includes specialized
uses. Both protocols accept a Bearer **user API token** with LLM API access.

- **Text:** Chat Completions, Responses/compaction when supported, Anthropic Messages/token counting,
  ordinary responses and streams.
- **Embeddings:** `/api/profile/openai/embeddings` takes one text or 1–2,048 nonempty texts,
  preserves order and available usage, supports `float`/`base64`; dimensions depend on provider.
  Pretokenized input is unsupported.
- **Decisions:** `/api/profile/decisions` accepts closed questions/criteria and returns choices
  and specialized/text origin. Recoverable failure may use the same profile's `text/standard`
  if allowed, recording the reason.

Missing/unavailable/protocol-incompatible uses fail without profile borrowing. User-client messages
and tool results are content: Work URIs/model names inside them cannot change routing/correlation.
Legacy `/api/llm/openai` and `/api/llm/anthropic` retain concrete-model access.

### Preparing an external client in the interface

The **Claude Code / Codex** configurator, in LLM usage or user tokens, offers available profiles
and text levels. It generates `.claude/settings.json` or `~/.codex/config.toml` snippets with
instance URL/selector. Secret placement is separate: Claude local config or Codex `GALARIS_API_TOKEN`;
existing secrets are not inserted. Codex uses Responses; Claude uses Messages and family-level aliases.
Missing Claude levels explicitly reuse the selected model in generated config, not an implicit
server fallback. Users merge snippets locally; failed loading can retry and no-model states are shown.

Sources: [profile API](../user/profile-api.md), [Codex](../user/codex.md),
[Claude Code](../user/claude-code.md), [gateway tests](../../../back/tests/test_profile_gateway.py),
[client configuration](../../../front/browser-tests/client-config.spec.mjs).

### Durable inference: submitting, following and controlling a request

Text, structured and protocol requests may persist as **durable inferences** before autonomous
execution. Frozen request, requester authority, correlations, attempts, physical calls and results
are retained. Structured contracts use versioned keys/schemas/validation context; unknown or
incompatible contracts fail.

| Action | Behavior |
|---|---|
| Create | Persist before worker execution; reused admission identity requires identical request/authority |
| Prepare then start | Store the frozen request, authority and configuration without calling a provider; start the same identity later. A changed request requires a new inference |
| Read | Retrieve request, state, attempts, result and costs without recalling the model |
| Subscribe | Replay recorded messages through one terminal result; reconnect from a cursor |
| Pause | Interrupt even when the provider emits no fragment |
| Stop | Request stop while keeping recorded messages/results |
| Resume | New attempt of paused/interrupted inference from its frozen request |
| Replay | New linked inference without rewriting original history |

Authenticated `/api/llm/openai/inferences` provides creation/read/commands/SSE under requester or
management scope. Commands have idempotent identifiers. Chat/Responses expose
`X-Galaris-Inference-Id`. Closing autonomous subscriptions does not cancel execution; synchronous/
ordinary HTTP adapters keep their own cancellation behavior. Lease loss closes abandoned calls
and rejects late writes without implicit provider replay. Old attempts/results remain immutable.
Large-trace preparation does not hold finalization locks; journaling/lease renewal continue,
covered by [lifecycle tests](../../../back/tests/test_inference_lifecycle.py).

Resume resubmits and may be billed; it does not resume provider computation token by token.
This layer executes no tool effects; Multimedia generations retain their own lifecycle.

`POST /api/llm/openai/inferences?prepared=true` prepares an inference; `start` queues it.
Reads expose revision and deadline. Commands can supply `expected_revision`: stale commands fail,
while repeated command identifiers retrieve their receipt. An optional global `deadline_seconds`
starts at admission and includes preparation, queuing, pauses and resumes; resuming cannot extend
it. Expiry retains partial output and costs and stops local transport without proving physical
provider termination. Explicit replay creates another inference and may incur another charge.

Sources: [contracts](../../../back/app/llm/contracts.py), [facade](../../../back/app/llm/facade.py),
[durable controls](../../../project/decisions/0170-execution-scope-and-durable-controls.md),
[lifecycle ADR](../../../project/decisions/0097-durable-inference-lifecycle.md).

### Calling agents from compatible clients and using Janus

A separate facade exposes **agents as models**, with codes, rights and Work-backed execution.
Clients provide history and receive JSON/SSE; Process calls may correlate with workflows.
This is distinct from an LLM-only proxy. **Janus** lists accessible agents, accepts `@code`/`#code`,
and routes exchanges. Clients can change agent, `/reset` or `/restart` selection, and configure
Janus aliases. History can recover selection when conversation identity is not retained.
Preferences document URL and personal-token authentication.

Sources: [agent API](../../../back/app/agent/openai_router.py), [Janus](../../../back/app/agent/janus.py),
[provider API](../../../back/app/llm/provider_router.py), [profiles](../../../back/app/llm/profile_schemas.py),
[uses](../../../back/app/llm/model_usages.py), [subscription policy](../../../back/app/llm/subscription_policy.py).


Additional references: [Claude Code guide](../user/claude-code.md).

<a id="harnais"></a>
## 6. Harnesses and execution environments

Harnesses are replaceable while Galaris retains identity, admission, rights, work items, memory and results.

| Harness | Capabilities |
|---|---|
| **Internal Pydantic AI** | Native loop, on-demand tools, Galaris model selection, streaming, cancellation, history and effect checkpoints; no harness container |
| **Hermes** | Per-agent isolated runtime, managed Galaris models, dedicated config/files, projected skills, common memory and console |
| **Claude Agent** | SDK embedded in the backend. Select it in the Agent record for work items and direct `@deep` exchanges. |
| **Codex** | Bridge-managed runtime using common model/tool contracts and normalized execution/telemetry |
| **DeepSeek Harness** | Per-agent DSH with protocol adaptation, streamed messages/tools and terminal result |
| **Remote Chat Completions-compatible server** | Configurable URL/model/authentication/discovery; only server-exposed capabilities |

### Catalogue and lifecycle

- Browse providers; add/edit/test/enable/remove supported remote entries.
- Assign reusable entries per agent with separate instances; return to internal execution.
- Inspect availability, status, errors, actions and logs.
- Create/recreate/start/stop/update/refresh according to provider and state; long operations run in background.
- Inspect work items blocking changes; explicitly terminate paused work items where needed.
- Project parameters, skills, MCP endpoint and system tokens, separating provider defaults from agent settings.
- Manage configuration/runtime files where exposed.

Selection alone does not install an environment. Recreation or replacement may delete existing
containers and data. The interface explains this, and unfinished work items block concurrent
transitions. **Harness Manager** applies Compose definitions and provides bounded actions,
diagnostics and files. Rotating system tokens avoid distributing business credentials.

Preferences separate internal/managed/external harnesses. Manager configuration uses service URL,
Galaris callback address and encrypted shared key; diagnostics check connection/versions. Downloadable
config or installation archives prepare host installation without remote command execution.
Authenticated manager updates check version/integrity, preserve config/instances, back up code,
attempt restoration on failure, never rebuild agent containers and reject downgrades. Runtimes
are image-pinned; DSH explicitly uses **Chat Completions**. See [DSH](../components/deepseek-harness.md).

<a id="harness-multitasking"></a>
### Managed harness multitasking

One agent can run several work items at once with a qualified **Codex** or
**DeepSeek Harness** instance. The scheduler allocates available slots. In **Administer →
Preferences → Harnesses**, set **Maximum concurrent work items** to cap the number per agent for
that harness. Leave it blank to use available scheduler capacity. Hermes, generic remote
servers and older instances without verified attribution admit one work item at a time.

In **Monitor → Activity → LLM Activity**, each call from these instances links to its work item and attempt.
Galaris validates the execution grant before admitting inference. It rejects missing,
expired or conflicting contexts. Later retries preserve the original attempt for already
admitted calls. Stopping a work item revokes that Work's context. work items working on a shared
checkout still use the same files.

To enable multitasking on an older instance, wait for the agent's work items to finish, preserve
any local files you need, and select **Update** in its supervision view. This recreates the
instance and clears its local data. Galaris verifies runtime support during provisioning.
[Maintenance guide](../components/harness-manager.md#enable-multitasking)
· [Architecture decision](../../../project/decisions/0304-runtime-llm-call-attribution.md)

### Effective capabilities and execution choices

Effective support intersects implemented, configured and target-verified capabilities.

| Harness | EXEC standard | EXEC high | PLAN high |
|---|---|---|---|
| Internal | Yes | Yes | Yes |
| Managed Hermes | Yes | Yes | No |
| Managed Codex | Yes | Yes | No |
| Embedded Claude Agent | Yes | Yes | Yes |
| Managed DeepSeek Harness | Yes | Yes | No |
| Generic compatible server, including runtimes with their own API | Yes | No | No |

High requires Galaris model selection/call accounting. The managed runtimes require the
gateway, without independent-subscription mode. SDK reasoning support alone does not establish
high support. Each admitted Chat or voice round keeps its engine through completion. [Routing by harness](../components/claude-agent.md)

### Shared document reading and resumable analysis

Analysis batches and consolidation use the model's published output capacity rather than a fixed
1,600-token ceiling. Empty evidence produces a retained diagnostic and coverage without false
artefact evidence or automatic billable resubmission.

Chat/Responses gateways, agent attachments and Dream share a bounded document preparer for
PDF, Office formats, text, HTML, Markdown, EPUB and images as supported by converters. It supplies
text, rendered pages and optional OCR with explicit limits. Spreadsheets retain cells, formulas
and sheet information without recalculating formulas. Office macros are disabled; an unsupported
or unconvertible source fails explicitly.

Legacy **XLS** workbooks also receive structured extraction: original cached values, available
formulas/tokens, formats, merged cells and hidden sheets, rows and columns. Diagnostics state
reading limits; the original is neither modified nor recalculated.

Gateways offer automatic, direct and prepared modes. Fallback handles document refusals and
structured reports of incomplete reading; opened streams and tool calls are not automatically
replayed. Bounded prepared batches are consolidated. Source-unit coverage never certifies
that the model understood every page correctly.

Important figures, tables and quotations still require page references checked against the source.
EML emails and archives are not recursively analysed: supply child attachments separately.
Format support does not qualify every layout or OCR result; see the
[qualification limits](../dev/document-qualification.md).

For large sources, `document_analyze` starts a private analysis in **app.llm** and returns its
identifier. `document_analysis_get` reads progress, answers and coverage; `document_analysis_cancel`
requests cancellation. Completed batches reuse existing durable inferences and an interrupted
billable batch is never automatically replayed. Reads recheck source access and version.
The profile's document model is used with fallback to its standard text model if absent;
`model_slot="text"` selects the latter. The same profile's vision model can provide observations
for a text model without image input. These analyses create no business Process definition or run.

<a id="document-rag"></a>
### Retrieving passages from large sources

In automatic mode, a local estimate compares document input cost with model capacity after
reserving conversation, tools and output. Multiple documents share the remaining budget;
unknown capacity uses a conservative 32,000-token fallback. A fitting document can be supplied
in full. Otherwise, **document RAG** supplies bounded passages from extracted text, with physical
pages and character offsets. No LLM makes the routing decision. Explicit direct and prepared
modes remain available.

Retrieval combines words and embeddings when the vector model is available; missing or failed
embeddings produce an explicit lexical fallback. Unextractable pages and limits remain visible.
Selected passages prove neither exhaustive reading nor understanding of figures; no result
does not prove a fact absent. `document_analyze` remains the complete-analysis path, with its
coverage and its own limits.

An agent can investigate further with `file_search` on an exact PDF, Office or text file URI,
including a document attachment. `mode="semantic"` returns citable passages; `mode="text"`
uses words without embedding calls. A single file returns a bounded result without pagination;
refine the question to continue. Each search rechecks access and source version and creates
no personal memory.

Managed immutable files reuse preparation and indexes under source permissions. Retiring a
reference purges the derived index; another still-authorized reference may rebuild it. Source
deletion prevents late index publication and cleans active temporary preparations too. Remote
sources without immutable identity are reread; their indexes and inline gateway uploads remain
request-local. This index is separate from the private file catalogue and Memory.

Sources: [formats, budgets and qualification](../dev/document-qualification.md),
[retrieval journey](../user/files.md),
[RAG routing and limits](../../../project/decisions/0261-capacity-routed-source-owned-document-rag.md),
[authorized search and lifecycle](../../../back/app/file_share/tests/test_document_rag.py),
[XLS contracts](../../../back/tests/test_legacy_spreadsheets.py),
[MCP contracts](../../../back/app/llm/mcp.py),
[recovery, coverage and cancellation](../../../back/tests/test_document_analysis.py).

### Attachments understood directly by the model

Internal chat/Work harnesses can pass **images, audio, video and PDF** from current messages and
retained history directly to the model, preserving original message and canonical URI. Support
depends on model, provider and transport. Native audio/video uses the same model through compatible
protocols; video requires a declared provider adapter, notably OpenRouter. External harnesses and
provider-advertised formats do not inherit support automatically.

Media are reread under agent rights within a total byte budget, current messages before recent
history. Each URI is materialized once; temporaries are cleaned and resume reuses checkpointed
media. Refusals, format incompatibility and size limits are reported to the model. Dedicated
Multimedia tools remain available for dedicated analysis, saved descriptions and transcripts.
A URI in prose alone does not download media.

Sources: [media flow](../architecture/flows/media-resources.md),
[native capabilities](../../../back/app/llm/native_media.py),
[multimodal tests](../../../back/app/harness/tests/test_native_media.py).

### Policy, cancellation and result acceptance

- Common provider policy, including internal: governed capabilities, run/inactivity/closing
  durations and volumes. Revision checks and settings/global rights apply; stricter runtime limits win.
- Results wait for normal stream closure/cleanup. Missing/duplicate results, post-result events,
  exceptions or blocked closure fail before success is published.
- Stream budgets count messages/result. Individual progress/checkpoint bounds do not recount
  whole history; errors identify surface, volume and limit.
- Cancellation separates requested/confirmed/unknown and local/remote outcomes. Accepted requests
  do not prove remote termination; generic transport claims no unsupported cancellation protocol.
- Drivers interpret checkpoints: safe, requiring reconciliation or forbidden. Incompatible identity,
  invalid envelope or missing evidence blocks automatic restart; amendments retain effect evidence.

Sources: [common contract](../../../project/decisions/0100-harness-capability-and-recovery-contract.md),
[choices](../../../project/decisions/0102-harness-dispatch-choices.md),
[contracts](../../../back/app/harnesses/contracts.py), [API](../../../back/app/harnesses/router.py),
[manager](../components/harness-manager.md), [Hermes](../components/hermes.md),
[Claude Agent](../components/claude-agent.md), [Codex](../../../back/bridge/codex/).


Additional references: [DeepSeek Harness](../components/deepseek-harness.md).

DeepSeek Harness can continue the same session after transient provider errors with bounded
attempts and interruptible waiting. Completed tools do not replay; partial output cannot become
false success and uncertain tools prevent replay. After internal MCP transport closure, engaged
read/idempotent calls resume with their original identities; unacknowledged non-idempotent effects
require reconciliation before a new model decision.

<a id="chat"></a>
## 7. Chat and the conversational loop

<a id="deep-conversations"></a>
### Deep conversations

Send `@deep` on its own in a private Chat conversation to switch modes. Start a
message with `@deep` followed by a space and your request to enable Deep and send
the request directly to the harness. The header shows **Deep** only while new
messages go directly to the agent's harness. The room remembers the setting
across tabs and visits. Each room keeps a separate Deep session. The harness resumes its native
history when available. Harnesses that receive fallback history get only prior
Deep exchanges.
The harness receives typed or dictated text with the optional activation prefix
removed. The agent profile instructions and Console context are provided separately
from the user's text. Attachment support depends on the harness.

Text appears as it arrives in the usual agent bubble, with the agent's avatar.
Each reply carries a **Deep** badge right after **Details**, even after the mode
is turned off. The bar contains the status, stop control and harness activity.
When collapsed, it shows recent actions on one line. **…** indicates earlier
actions. You can expand it when activity or approvals are available. Quoted
messages and available failure reasons appear in the bubble below the bar.
**Deep activity** helps find in-progress submissions, failures and approvals.
On reconnection, Chat continues from the last recorded event. An execution with an
unknown outcome is shown as interrupted.

**LLM activity** marks calls recorded by Galaris and can filter by Deep conversation
or open its room. An external harness using its own provider can relay events to
Chat without creating a Galaris LLM call. Normal tool and approval permissions apply.

### Conversations and interactions

Work, Contact, Goal, Topic and conversation cards open their usual business dialogs, including
internal attachment cards, under current read/edit permissions.

Local uploads and **internal attachments** share the draft's attachment area and can be removed
before sending, including without text. Internal resources retain their source URI and rights,
without implicit copies or replacement by a page URL. Compatible models receive media directly;
otherwise configured specialists provide descriptions or transcripts, with unavailable analysis
and incomplete coverage made explicit. On phones/tablets, Return inserts a line and the send
button preserves focus and the keyboard; on computers, Enter sends and Shift+Enter inserts a line,
including in a narrow panel.

The home page prioritises recent conversations. Saved choice replies render their introduction
in the current interface language, including after reopening; the request title and chosen
label retain the original request's language.

Chat home first shows all authorised conversations matching filters, including old/empty rooms,
then agents to start an exchange with. Cards show unread counts, latest activity and previews
under the user's privacy preference. Both lists default to
50 items and offer 10/20/50/100/500. Search, archives, external conversations and agent views remain
available under their permissions. Creation preselects the agent; names already used, including
archived conversations, receive **(2)**, **(3)** and subsequent suffixes, checked again on save.

Conversations, Documents, Source code, work items and Processes expand when content appears and then respect manual
collapse. Conversation filters can be hidden without clearing them. Message-linked work items and
children are supplemented by the agent's active or waiting work, even in an empty conversation;
unrelated completed or human-paused work is excluded. A document can be created from its collapsed
section header. Selected conversations and documents remain legible in dark mode.

Authorised `agent_list` and `agent_get` directory reads are available in conversation. Identifying
a colleague neither contacts them nor creates a work item.

Heavy views, editors and tabs load when opened; failures offer **Retry** without page reload or
loss of edits. Agent selectors share concurrent reads per scope without retaining results between
openings; titles/teams/settings use bounded session caches. Relevant saves invalidate caches and
logout clears them. A full reload retrieves another session's changes
immediately. Link previews and document thumbnails load near the visible area while messages and
composition remain usable. Avatar reads are shared and invalidated on replacement/deletion. These
mechanisms do not establish a measured performance gain.

Initial Chat loading defers execution inspectors until opened and loads conversation-policy metadata
separately from full connection configuration. Message spacing adapts to the available conversation
width, including in narrow desktop panels.

The native chat supports several named conversations with an agent, including creation from an
empty list; search and rename; latest-message previews; archive/unarchive; unread counts and mute;
replies, reactions and frequently used emoji; files, voice notes and dictation; explicit reasoning
effort and Work creation; and streamed activity. It also provides speech playback, resource links
and viewers, Topic assignment and correction, and access to related work items, documents and Processes.
Users can create a working document from the conversation.

Authorised choice and approval buttons record the responder and selected answer durably and accept
an answer only once. A message's Topic can be corrected, optionally extending the correction to
following messages belonging to the same Topic.

External rooms are associated through verified user identities and can be hidden from the list.
The supervisory “view conversations of” selector respects agent-management rights: visibility does
not automatically permit sending or other mutations. Columns can be resized and the list shows the
latest message.

The sidebar groups **Conversations, Documents, Source code, work items and Processes**. Sections open when they
receive items and collapse when empty; ordinary refreshes preserve manual collapse. Header actions
create conversations/documents even when collapsed, subject to rights. Conversation filters—Me/agents,
search, external and archived rooms—start hidden and can toggle without losing their values.

The work item panel combines work linked to displayed messages and its children with the agent's
ongoing, queued and automatically waiting work items, even from elsewhere or before the visible history.
It also works in an empty conversation. Unrelated completed, deleted or manually paused work is
not added. Live updates preserve authorised detail access, and collapsed work items retain a status
indicator. The currently displayed document is marked in the list; previews remain visible and
list icons cannot be changed from Chat.

The history reading position stays stable when late content expands a partly visible
message, while older messages load and during streaming.

A failed send retains text and attachments for an explicit retry. If the server admitted a
message but its network response was lost, the canonical receipt recovers it without a second
admission. Late receipts cannot clear a newer draft or another conversation's draft. The
composer becomes available after admission even when history refresh fails; read errors remain visible.

Read markers are server-side. Web Push requires installation configuration and browser permission;
notifications respect mute settings and access rights and are cleared when read. Notification keys
are persisted, and contact notification delays are configurable.

### Working on a document alongside chat

Conversation and agent selectors offer only agents that can already read the document through
personal, team or global rights. Selecting one shares nothing; remembered conversations reopen
only while those rights remain valid.

After approved document creation, a work item can continue on that resource using its retained creation
receipt, including after recovery. On-request writing requires its own approval: refusing creation
creates nothing; refusing an edit preserves existing content. Closing and reopening Chat retains
the pending request.

The Documents library also has its own **Conversation** panel, resizable by mouse and
keyboard on desktop and presented as a dialog on mobile. Choose an existing thread or create
one. The last conversation is remembered per document and user; the panel starts closed and
loads the thread only when opened. Searching and pagination preserve the thread and draft.
Saving before sending, selection, cursor, notifications and access follow the same Chat rules.

A document opened from search, a link or a preview uses the full editor. On desktop (at least
1024 CSS pixels), it can sit beside or below the conversation, with mouse, touch and keyboard
resizing; insufficient width stacks the layout while retaining the conversation sidebar. Mobile
uses a dialog. Desktop preferences choose integrated editing by default or a dialog, and opening
in a dialog remains available.

The editor uses the library's access and save rules. Sending a message waits for the document save
and attaches the URI and visible loaded-document context separately from the message text. A failed
save retains the draft. Closing the document or losing access clears this context. Only the latest
incoming message can supply an active focus; historic messages do not silently restore it.

In the integrated desktop workspace, a message also carries the last document selection, cursor
position and an excerpt of currently visible text. This covers rendered HTML Document editing,
with the observed revision. Selecting a passage then typing “rephrase this passage”
keeps the document selection even after focus moves to the chat composer.

For a mind map, the context can identify the open document and its displayed revision.
Selection of a node or group of nodes stays in the editor. A request about a branch can give
its title or path so the agent can look up its ID before writing.

Context is bounded to 4,000 selected characters, 6,000 visible characters and 160 characters on
each side of the cursor, with truncation markers. Positions use UTF-16 units of displayed text,
not saved-HTML offsets. Changing document/content invalidates old positions; closing stops
transmission. Embedded applications are not inspected. These are client-reported contextual data,
not additional rights: the agent must check current content and revision before editing.

`document_show` lets an agent request document opening during an internal textual Conversation run.
It checks round freshness, room scope, access and the canonical URI, UUID or local URL. A dirty
editor saves before changing document. This is neither sharing nor a read receipt, and is not a
Work, voice or external-messenger command. Reconnection and delayed responses preserve the current
selection rather than reopening stale requests.

### Human controls and response continuity

In an editable native chat, users can **pause**, **resume**, **stop**, **relaunch** or request
**Answer now** for the conversational reply. Pause retains its checkpoint; Stop removes this
round's provisional text and agent reply while preserving the human message. Relaunch creates
a linked new round. Answer now uses available information without new tools or skill loading.
An engaged tool finishes before stopping; completed effects remain. Commands check the observed
attempt, room access and `CHAT_SEND`. work items, Processes and voice calls have separate controls.

Pause and stop survive reopening and reconnection. New input during a pause supersedes the waiting
round and reaggregates unconsumed input. Worker recovery does not lift a human pause. Text rounds
recover after restarts from checkpoints and receipts without consuming error retries. Non-idempotent
effects or delivery without a certain receipt require reconciliation before repetition.

Context includes the agent's **active work across discussions**: work items, internal/external Processes,
questions, authorisations and known dependencies. With a Decision model, the conversation dispatcher
can match input to a wait or suggest a suitable Process; the executor acts under normal controls.
Without a conclusive decision, it searches for the appropriate wait itself. Asking for progress
does not answer a pending question; ambiguity requires clarification. Internal peer messages use
Work items and contact permissions rather than recursive conversational replies.

Sources: [chat journey](../user/README.md), [transitions and recovery](../architecture/state-machines.md),
[active work](../user/work.md).

### Round admission and execution

The controller aggregates incoming messages and chronological attachments with contact context,
Work items, pending interactions and memory. Human messages use standard EXEC directly, without a
Dispatcher call; exchanges with AI peers choose EXEC or END to prevent loops.

Work admission preserves the original messages and attachments. Contextual supplements resolve
references and carry relevant pre-message facts without replacing the request with a lossy summary
or removing its constraints.

An ongoing or queued Work can be amended when the work retains the same primary deliverable and
acceptance criteria. Definition revisions are checked; unrelated technical progress does not
invalidate an amendment. A conflict does not create an extra Work. Independent work preserves the
previous work item. Explicit replacement creates a successor which waits for release of the previous
lease **and evidence that execution stopped**: accepting cancellation or lease expiry alone is not
proof. Replacement coordinates the descendant tree and its Process runs: every execution must
stop and release its leases. A logically terminal Process that may continue remotely still blocks
the successor. Tree changes, new runs or unknown external owners conflict; Goals and unsupported
waits are refused. Existing human pauses and independent work remain preserved.

Users can request pause, resume, retry, stop or status. Deterministic `@work`, `@plan` and `@effort`
commands persist the work item before invoking the controller and confirm only after creation; native
controls provide equivalent metadata. Other requests use automatic admission.

Planner notices retain their HTML formatting in the conversation under the normal message-rendering
controls.

A similar request must not systematically retry a failed Work. Instructions call for inspecting
the error and prior effects: an explicit retry request or a corrected cause can justify retrying;
otherwise prefer a new work item carrying the failure context and useful corrections.

### Freshness, failures and delivery

An instruction received while waiting for colleagues can enter a durable queue attached to the
Work. It applies before synthesis resumes, preserving its audit and acquired contributions.
Multiple instructions retain order and identity; recovery or concurrent colleague returns must
not apply them twice. Human pauses and harness recovery limits remain authoritative.

Rounds are serialised and check freshness before effects. New messages interrupt obsolete
preparation or generation; a tool already running can finish. Internal draft traces are not public
messages. Late UI responses cannot replace a newer view, and a recovered success supersedes an old
failure without erasing history.

The scheduler claims the ready round directly: a concurrent room update does not postpone its
start until periodic recovery. Chat already displays queued `FROZEN` work before runtime events;
a successor remains queued while its predecessor is processing.

A successful answer is not rejected merely because it contains no action or repeats information.
Actual errors use scheduler budgets; a conversational attempt has a 15-minute bound and terminal
fallbacks expose a category and useful detail while masking secrets.

Work and Process results return to the conversation. If a previous delivery receipt leaves the
outcome unknown, automatic redelivery is suppressed until explicitly resolved rather than sending
blind duplicates.


Additional evidence: [document context](../../../back/app/messenger/document_focus.py),
[context and saving tests](../../../front/browser-tests/chat-document-workspace.spec.mjs),
[panels and recovery](../../../front/browser-tests/chat-recovery.spec.mjs),
[Work projection](../../../back/app/conversation/tests/test_service.py).

Additional references: [Chat schemas](../../../back/app/chat/schemas.py),
[Chat API](../../../back/app/chat/router.py),
[Conversation contracts](../../../back/app/conversation/contracts.py),
[Conversation tools](../../../back/app/conversation/mcp.py),
[State machines](../architecture/state-machines.md),
[Messaging flow](../architecture/flows/messaging.md).

<a id="messageries"></a>
## 8. Messaging bridges and contacts

### One canonical messenger, several transports

| Channel | Implemented capabilities and conditions |
|---|---|
| Native chat | Galaris conversations, messages, activity, resources and interactions. |
| Nextcloud Talk | Messages, history, unread state, reactions, rooms and members, user search, files and voice. |
| Matrix | Messages, history, users, files, voice notes, synchronisation and live voice. |
| OneBot v11 | Reverse WebSocket messaging; file and voice capabilities are not assumed equivalent to other bridges. |
| Telegram | Polling, files, voice notes, a durable incoming journal, album grouping and recovery. |
| WhatsApp | Cloud API, signed webhooks, files and voice, available history, templates and messaging-window restrictions. |
| Mail | IMAP messages admitted as work items, with SMTP replies and optional human approval. |

### Preparing network access

New installations enable only **internal Chat**. External channels must be explicitly enabled
in **Preferences → Messaging**; upgrades preserve configured channels. **OneBot 11** and **WhatsApp**
are labelled experimental. Telegram and Matrix guides can prepare their Service when no existing
Service uses the bridge, then direct users to each agent's account configuration.

**Preferences → Messaging** and a Service's **Messaging** tab show each bridge's network requirements.
Telegram polling, Matrix and Nextcloud Talk do not require a public Galaris URL for messages.
WhatsApp requires a public HTTPS webhook; local, private or non-HTTPS addresses trigger a warning.
OneBot needs an address reachable by its adapter, including through a LAN or VPN. These notices
use the browser address and do not block saving; calls and media retain their own requirements.

Source: [testing bridges from a local instance](../bridges/telegram-whatsapp.md).

**Test reception** checks only active connections for the displayed bridge; no connection means
no test. Telegram accepts a bot token alone, subject to preserved legacy restrictions. Matrix
reuses its device session and explicitly diagnoses encrypted rooms it cannot read. OneBot keeps
journalled history but cannot guarantee recovery of events lost before admission or during a
disconnection; sends with unknown outcomes are not automatically repeated.

### Routing, search and sending

Conversation tools list rooms with canonical and external identifiers, retrieve paginated history
and chronological attachments, find users, and send text, canonical file resources or audio. The
explicitly selected channel wins, otherwise the Work/conversation route is retained. With no fixed
route, the exactly identified recipient's latest inbound message selects a channel, then internal
Chat or the oldest available connection. An unavailable explicitly selected/fixed route fails
without fallback. Each call freezes its route before authorisation; voice notes also require a
recent room on that channel. Connection testing is available.

History represents what the bridge has observed and may not include the entire remote history.
Agent-to-agent exchanges retain loop prevention. Incoming events are authenticated, normalised and
deduplicated in a durable journal before dispatch, allowing recovery after interruption. Identity
association uses verified identifiers, not display names.

An external human message without recognised contact permission remains in a **paused round**,
visible in activity with available identity information. The manager receives a persistent request,
also available in **Permissions**: allowing resumes the round; refusing closes it without a reply.
The revocable decision concerns that person on that connection and creates neither a Galaris account
nor resource access. Mail retains its own consent flow. Model attribution reads the current canonical
contact rather than an old remote name, without changing authenticated identity or permissions.

### Cross-channel contacts

Contacts are scoped to an agent. Users and agents can search identities and associated memory,
merge contacts, or forget them. Merging updates references and preserves the relevant scope;
forgetting cleans associated memory. Matching names alone do not establish that two identities
belong to the same person.

The address book also creates contacts with an email, phone number or postal address before
any message exists. Users can edit names, phones and postal addresses, including labels and
countries, and search coordinates. A default country requires an explicit country in Location
preferences. Incoming observations preserve manually entered coordinates; merging combines
distinct entries and splitting retains them on the original contact. Detaching an identity
from a merged contact restores an independent entry. Forgetting requires both Contacts and
Memory rights because it erases associated memories.

The Memory coordinate-recording option discovers coordinates in human or AI messages in the
background. Known coordinates need no inference; new ones use context, the Decision model and
ultra-light text to identify the owner. Uncertain attribution creates no contact. Dream can
reconcile duplicates after confirming identity, using the shared similarity threshold (92% by default).

Agents use `contact_list`, `contact_get`, `contact_create` and `contact_update` exclusively for
their own address book, regardless of broader administration rights. Read/search are active by
default; creation and updates ask for approval. Saving an email makes its sender known to the
default inbound Mail policy. `galaris://contact/` also exposes entries through Files and File
Sharing. Every read, including old Memory revisions, rebuilds current JSON without a stored
memory copy. Generic name/phone/address edits require the previously read `expected_etag`;
identities and metadata remain protected. Omitted lists are preserved, supplied lists replace
the previous values and empty lists clear them.

`messenger_search_users` also discovers other agents and active Galaris users before any exchange,
by name, email, agent code/job or `agent:<ID>` / `user:<ID>`, with terms in any order. Search creates
neither a private contact nor sending rights. Contact cards in documents load coordinates under
each reader's rights; sharing the document does not share the address book.

**Inter-agent communication** is configured per messaging connection: `none` blocks exchanges,
`team` restricts them to shared active teams and `all` allows other authorised agents. Sending
and receiving both enforce it; internal delegation checks both connections before admission.
Human conversation rights and permissions on cited resources remain independent.


Additional references: [Messenger interface](../../../back/app/messenger/interface.py),
[Messenger tools](../../../back/app/messenger/mcp.py),
[Messaging flow](../architecture/flows/messaging.md),
[Telegram and WhatsApp](../bridges/telegram-whatsapp.md),
[Contacts API](../../../back/app/contact/router.py).

<a id="voix"></a>
## 9. Voice notes, dictation and live calls

### Two live-conversation modes

Dictation, recorded voice notes and real-time calls are distinct capabilities. Live calls use either
speech recognition → agent → speech synthesis with configured resources, or a compatible native
real-time voice model. Native WebRTC, Matrix and Nextcloud Talk are supported according to the
connection; network traversal may require TURN, and supported channels can auto-answer.

### Actions and continuity

In transcription → agent → synthesis mode, listening continues during a slow transcription.
Local speech detection filters noise while retaining word beginnings and natural pauses. Chat
shows a **Listening** bubble from speech detection; compatible realtime transcription models
update its text while the person speaks. Batch models publish text when ready. The final message
replaces the bubble; an empty transcript creates neither a message nor an agent reply.

Detected speech pauses current playback. An empty transcript resumes from the interrupted position;
a nonempty final transcript discards old playback and starts the new response. Late fragments cannot
revive a finished utterance. Native speech-to-speech retains its own interruption behavior.

On Android, including the installed PWA, calls use physical system-volume buttons. Web Audio output
opens after microphone activation and retains echo reduction. There is no internal volume setting;
previous local settings are ignored. **Enable audio** unlocks browser-blocked playback. Actual audio
routing and Bluetooth profiles remain controlled by Android and the browser.

Agent hangup requires `voice_call_stop` on Chat. Explicit **Ask**
or **Blocked** rules remain effective. Services → Authorizations can change the Chat connection's rule;
**Always allow this function** on a request remembers consent for that connection.

Realtime voice supports interruption during slow tool calls: playback stops and the previous
phrase does not restart when results arrive. Completed effects remain recorded. Engines distinguish
requested stop from physical transport release; stale workers cannot publish after audio authority
is revoked.

Authorised managers can **Force hang up** from a voice turn, revoking session, leases, checkpoints
and pending authorisations while preserving messages/business work. Unconfirmed stop remains visible.
Deleting a turn waits for audio cleanup; a durable request tracked by the interface retries after
failure/restart before removing it. Failed transport closure never counts as acknowledged stop.

Calls support start, status, stop and interruption where the selected runtime permits it. Context
includes contacts, recent documents and tools; an agent can start a work item while speaking. Dream work
yields priority to interactive activity, and revoking a call's access stops audio promptly.

Call records expose metadata, turns and transcripts when available, the effective objective,
responses and model calls, time to first text/audio and other timings, and Topic correction. Calls
can be exported to the Lab. Evaluation concerns the available transcript, not acoustic quality.

A periodic access check runs independently from the audio packet path. Refusal, error or timeout
closes the call and clears queued audio even during silence. Hangup stops microphone capture,
transport and monitoring. ICE candidates use ordered batches of at most 50, including candidates
arriving during a send and late relay candidates. Signalling errors are visible without killing an
already working route. Onset buffering uses PCM duration rather than frame count to preserve the
beginning of spoken words.


Additional references: [Voice implementation](../../../back/app/voice/),
[Chat API](../../../back/app/chat/router.py),
[voice journey](../user/README.md),
[Messaging flow](../architecture/flows/messaging.md).

<a id="taches"></a>
## 10. work items, plans and delegation

### Admission, routing and execution context

Work items originate from the UI, conversations, mail, agents, Goals or calendar activity. They retain
a label, HTML objective, assigned agent, origin and resource references. Execution can be automatic
or explicitly select an allowed EXEC/PLAN route and standard/high effort.

Dispatch considers cognitive complexity and runtime capabilities, not simply file length. The
effective model identity is frozen for the attempt. Choices are limited to declared EXEC
standard/high and PLAN high, with inherited restrictions applied. A single
choice is deterministic and does not resolve a decision model. An unavailable model or invalid
choice selects the first allowed option with a recorded reason; no allowed option is an error,
not an invented PLAN-standard fallback. Historical LLM traces remain readable.

The execution capsule keeps original source material separate from contextual supplements,
pre-message facts and their provenance, truncation notices, role instructions, skills and tool
catalogues.

Model-authored Work objectives validate editorial HTML during structured-output retries. Invalid
content can therefore be corrected before admission rather than failing only when the work item is saved.

### Adapting the method to the mission

The Dispatcher also selects work organization in its existing routing decision: **direct**,
**tracked through milestones** or **clarify first**. Simple actions remain direct. Long or complex
work can retain a method, up to twenty milestones with acceptance criteria, observations and resource
URIs, plus its next action. Tracking does not split one coherent deliverable into artificial work items;
independent outputs still use the Planner, which passes organization to leaves.

`work_get` exposes tracking and revision; `work_update` records the current Work's milestones
only for its executor during an active, unpaused phase. An ordinary update identifies the milestone and the fields to change. The receipt confirms the saved plan and explains any omitted changes. For a version-checked correction or replacement, use `work_plan_revision` from `work_get` (initially 0) as `expected_revision`. Changing completed milestones requires an explicit reason. Declared progress does
not replace resource verification or the Work's terminal result.

Ambiguous intent, scope or expected depth triggers a durable question and suspension. The answer
restarts routing with that clarification. An undeliverable question or an unanswered expiry fails
without starting execution; inspectable technical unknowns do not alone require a human question.

Sources: [adaptive organization](../../../project/decisions/0171-adaptive-task-organization.md),
[milestone contract](../../../back/app/agent/work_contracts.py),
[persistence and concurrency](../../../back/app/work/tests/test_work_tracking.py).

### Preserving the requested scope

Authorised work on a folder follows its currently accessible members, including documents created
there. It covers neither foreign documents nor unrelated effects; ACLs and tool permissions remain
checked on every mutation.

New work items retain a sourced scope: original request, requirements, exact authorized references,
amendments and clarification answers. Children inherit their parent's scope; step prose, profiles
and memories cannot create additional grants. Plans declare requirement coverage and targets;
missing requirements and unsourced targets fail. Clarification can stay on the same Work.

Functions declaring their effects record a decision before acting and recheck scope after native
authorization. Reading does not authorize modification; an artifact created and verified for this
work can be updated. Stale revisions, stopped work items and divergent targets prevent the effect.
Functions without effect descriptors retain existing controls and record that limitation. Domain
ACLs still apply. Activity exposes a scope summary and decisions; historical work items without scopes
retain their existing path. Goal tracking creates no new grants.

Sources: [scope and provenance](../../../project/decisions/0170-execution-scope-and-durable-controls.md),
[effect guarantees](../../../back/app/work/tests/test_execution_scope.py).

### Plans and collaboration between agents

Each leaf preserves a complete work unit. For independent targets, the full procedure repeats
per target rather than one cross-target leaf per phase. The server owns effect and concurrency
policies; the model does not choose them.

The Planner either asks for clarification or creates a plan of real work items with dependencies,
deliverables and acceptance criteria. Depth and leaf counts are bounded, without a separate
total-node ceiling; defaults are **200 leaves** and three levels. A parent
synthesises child results. Internal PLAN execution is managed by Galaris; Hermes has its direct
execution path.

The Dispatcher favours PLAN for independently verifiable and resumable deliverables, even when
sequential and sharing a progress log. Phases of one document or tightly coupled work remain
direct execution; difficulty alone does not justify planning.

**Progressive collections** discover an inventory in a JSON Dataset, check completeness and access,
then freeze its revision. One work item per substantial item is materialised in waves bounded by the
leaf ceiling. Each collection permits **1,000 items** and **2,000,000 JSON characters**; depth includes
the item level. A known mechanical batch of at most five items may remain one leaf. Incomplete
inventories and excessive plans fail explicitly rather than silently flattening all work into a
leaf. Execution remains sequential, progress includes known items awaiting materialisation, and
**Retry** retains successful work and the frozen inventory to resume failed items.

Sources: [planner contracts](../../../back/app/agent/planner_contracts.py),
[collection/recovery journeys](../../../back/app/agent/tests/test_planner_collections.py).

An agent can delegate to peers, creating correlated parent/child work with deadlines and turn
limits. Waiting suspends work and a reply resumes it, while human pauses retain priority.

A failed attempt still awaiting the scheduler's retry decision does not prematurely close its
plan or a peer wait. Synthesis retains failed-step diagnostics even alongside long successful outputs.

An **explicitly requested closing action**, such as recording a report even on failure, can run
after a failed or blocked step. Other dependent steps are skipped; closing receives diagnostics.
A successful report does not make the plan successful: the parent retains its error, partial result
and requested decision. Manual retry preserves successes, resumes unfinished work and rearms
closing actions to update the report.

Sources: [closing after failure](../../../project/decisions/0172-requested-closing-actions-after-failure.md),
[recovery and reports](../../../back/app/agent/tests/test_planner_service.py).

### Clarification and approval

Clarification and approval requests are correlated to the intended interaction: ambiguous answers
do not grant permission. Grants apply to a connection function or an exact harness action type,
with a single-action check before effects; there is no global automatic approval mode.
Delegation does not transfer another agent's consent. Harnesses, including embedded Claude Agent,
check Galaris authorization and reject operations without a valid grant rather than manufacture approval.

An action authorization stays open until it is resolved. In Chat, open the card to inspect the action, its arguments and the account involved. You can open a recognized document if you have read access. Answer in Chat or under **Monitor → Permissions**. Pending reply counts include authorizations and open questions and exclude archived chats. [Respond in Chat](../user/README.md)

### Activity and operator controls

When execution ends normally with a required milestone blocked, the work item shows **Completed · objective unmet**. Read the partial report and select **Retry** to resume blocked work while preserving successful steps. An unavailable optional addition can be omitted. An open wait keeps the work item waiting. Terminal work items cannot be amended: expanding scope
requires a new explicit request. Snapshot exports retain complete evidence, including long tool outputs.

Activity provides search, filters and totals; states and operations; Goal links; Dispatcher,
Planner decisions; results, child trees and progress; tool arguments/results;
resources; attempts; errors and costs. Operators can pause/resume, cancel descendants, terminate
blocked work, retry, edit eligible definitions, logically delete, restore or permanently clean
finished work with the required privileges. Editing checks revisions and status, not just changed
text. work items have canonical `galaris://work/<uuid>` URIs and can be exported to the Lab.

Chat and Work detail restore activity on opening and reconnecting, including the latest attempt,
next retry, original requests, resources and delivery receipts. These admission records belong to
new work items and are not retroactively invented for older ones. Progress is bounded: the harness's
native mechanism is used when available, otherwise a correlated model fallback, never both.
Late progress cannot replace a terminal result. Text/reasoning blocks and live tool states remain
available while the conversational stream continues.

Forced termination releases dependencies and Goal progression. Logically deleting active work
invalidates its workers.

### Recovery and side effects

After two minutes without received reasoning, text, arguments or tool results, monitoring flags
silence without stopping work. Declared waits, pauses and disconnections remain distinct.
For the internal harness, **Interrupt call and resume** closes generation and continues the same
Work with its results and budget; an engaged tool or uncertain effect prevents interruption.
Repetitive reasoning can receive at most two guided recoveries without replaying successful writes;
a persistent loop retains an incomplete-work diagnosis. Plan retry resumes the first unfinished
step, including nested groups.

**Force terminate** makes a work item terminal and revokes its lease even if its revision changed.
Stopping commits before Goal-cycle closure and notifications; their bounded failures do not undo it.
Repeating the command can retry closure of an open cycle. Ordinary retry preserves driver-owned
opaque checkpoints and reconciles the existing execution; expired/revoked authority still fails.
Scope refusals carry a distinct diagnostic that changing arguments cannot resolve: changing a target
requires an explicit amendment. Continued work can resolve an authorised follow-up Document from
context, with provenance, without gaining access to other cited Documents.

Committed admissions and events wake schedulers and readers after database commit. Internal
inference pause/stop remains responsive while the provider is silent. Reopening monitoring reads
the journal; closing the view does not stop generation. The internal harness's inactivity control
also recognises tool-argument generation as progress, without presenting an unfinished tool call
as an executed action or acquired result.

PostgreSQL leases and heartbeats support recovery. Transient errors may retry; terminal errors do
not. Internal execution journals checkpoints before and after effects. An unknown outcome for a
non-idempotent operation blocks blind automatic replay until reconciled.

Observed tool failures return structured rejected/unknown outcomes and recovery guidance. They are
not treated as schema-validation retries, and repeated failures alone do not immediately terminate
the work item: normal budgets still apply. Saved errors are replayed without executing the tool again;
receipts can reconcile outcomes. Manual retry preserves the journal, and stale attempts cannot
write results.

The WorkingSet identifies canonical inputs, produced resources and deliverables. Delivery retry
retries transport rather than regenerating content. Successful Messenger uploads produce receipts
that prevent duplicates even when the resource is absent from the WorkingSet; explicit resending
remains possible. This does not promise atomicity between the database and a remote network, and
Git output or shell text is not delivery evidence.

Final plan validation correlates the active artifact, producing Work, source URI and recorded
destination with the native receipt. Another file, destination or Work's receipt cannot prove the
deliverable; stale or failed artifacts do not prove an available output. In-place updates require
the whole requested URI. Recovery of failed execution through an empty model response requires
the same correspondence; direct success already reported by a driver retains its terminal contract.

Source: [evidence matching](../../../back/app/agent/delivery_evidence.py).

### Observed time and retained costs

Work and conversation details distinguish waiting, preparation and first observable output,
including time within and between calls before that output. Available measurements are used; missing data remains
missing. An opening tool call can be the first output, without proving successful completion.

Timings distinguish admission, processing, waiting, pause and backoff using persisted intervals.
Older model-call records may support reconstruction; missing intervals are not invented. Accounting
includes all persisted gateway calls, including invalid Dispatcher choices, and finalises once.
Subscription usage can have zero invoiced API cost while retaining an estimate; known charges and
estimates remain distinguishable.

Work details load **Cost accounting** on demand for the work item and its authorised descendants,
grouped by purpose. Each physical call counts once, including failed attempts and retries;
parent and child rollups are not added together. Reported, estimated, partial and unknown costs
remain distinct: **—** is missing evidence, not free usage. Subscription billing and inference
value remain separate. New billing evidence survives detailed trace deletion; previously deleted
history and untraced operations cannot be reconstructed. Refresh rereads evidence, and changing
Work items clears the previous report. Successful Work status alone supplies no business cost-per-success.

Source: [Work cost inspection](../user/work.md).

### Budgets and capacity

Optional token, cost and time budgets apply to Work trees and shared Goal cycles. Phase reservations
consider the remaining budget; scheduling controls concurrency and fairness between users. They
are not guaranteed provider billing caps: an already running phase can exceed its reservation.


Additional references: [Work schemas](../../../back/app/work/schemas.py),
[Work commands](../../../back/app/work/router.py),
[Agent contracts](../../../back/app/agent/contracts.py),
[Agent execution flow](../architecture/flows/agent-execution.md),
[State machines](../architecture/state-machines.md),
[Work tests](../../../back/app/work/tests/).

<a id="objectifs"></a>
## 11. Goals and continuing objectives

A Goal gives an agent a continuing purpose and a human referrer reachable through Messenger.

### Configuring and organising Goals

Users configure its title, HTML description, agent, referrer, and a frequency, recurring fixed
dates in a chosen timezone, or a parent-Goal trigger. These modes are exclusive and parent
relationships cannot cycle. Weekly windows
intersect with global scheduling rules; each Goal keeps its own mode. Controls include pause,
resume, finish, manual cycle, pause by tab and calendar display. Definition edits check revisions;
the agent cannot change after cycles exist, and unfinished Goals cannot be deleted.
Attaching or removing a derived Memory projection preserves the edit revision; concurrent
changes to the Goal itself still cause a revision conflict.

Frequencies also accept weeks, months and years. Categories are private to their creator and
change no access rights. Subgoals inherit their root's category for filtering and sorting,
while retaining their own category if detached. The Goals layer in [Agenda](../user/calendar.md)
links each due passage to its cycle and Work; schedule edits preserve the past.

### Work, judgement and follow-up

Authorised users can customise the decision prompt in **Preferences → Instructions**, then restore
the default. Subsequent judgements use it to choose `CONTINUE` or `STOP`; monitoring generates
no tracking summary.

Completion criteria concern the intended outcome: a report, sent message or successful Work
alone does not prove that the Goal is achieved. A cycle can usefully wait for a precise
referrer decision rather than create content merely to keep working. A decision already
recorded is read from its source. Access denial remains a limit, not a request to expand
rights. The work item result preserves evidence and becomes next-cycle context; separately requested
deliveries remain actions to perform.

Each cycle creates an ordinary Work. When it ends, monitoring passes its result, recorded
observations and existing tracking to the profile's native Decision model for one
`CONTINUE`/`STOP` choice, without a text model, summary or review. Without that model, or
after a monitoring failure, cycles continue on their schedule. Blockers do not pause the
Goal; human controls and waits for answers retain their authority. Decisions, errors and
costs remain inspectable.

Descriptions are Goal-owned HTML columns without Documents or text history.
Tracking remains the sole associated Document with its editor and content revisions. Agents read
both texts through `galaris://goal/<uuid>`; tracking retains its `document://` URI. Updates through
`goal_update_suivi` remain revision-protected.
History includes paginated cycles, work items, verdicts, costs and calls. An ended Goal can resume without
losing history. Scheduling waits for a busy agent and respects configured windows.

Historical generative follow-up payloads remain readable in histories and Lab datasets.

“Run now” remains pending until a work item is actually created. It bypasses time windows and waits
while its group is paused. A monitoring-model failure preserves its diagnostic and costs, records `CONTINUE`
and leaves subsequent work eligible. The previous cycle's Work and result remain intact.

The Goal page can read scheduling availability without settings-edit rights, distinguishing a
paused group from being outside active windows and showing the next active time when known. Live changes
refresh this state. The schedule editor preserves drafts and selects whole days or hours.

### Personal tracking classification

Tracking is the Goal's only associated Document. It is created unclassified: visible in the list,
absent from the tree including its root. Each user can freely classify or unclassify it. No Goal
folder or automatic deliverable filing is imposed. Existing folders become ordinary personal
folders without automatic renaming or recreation.

### Questions to the referrer

An agent can ask its referrer a correlated question and wait. Reminders default to a 24-hour delay
and one attempt, with configuration available. An unanswered request pauses the Goal; a reply
resumes it according to its state. Ordinary progress notifications do not create a waiting state.


Additional references: [Goal schemas](../../../back/app/goal/schemas.py),
[Goal API](../../../back/app/goal/router.py),
[Goal tools](../../../back/app/goal/mcp.py),
[Goal tests](../../../back/app/goal/tests/).

<a id="memoire"></a>
## 12. Memory, recall and the knowledge graph

When a conversation changes subject, recall looks for evidence relevant to the new question. A validity date, a name or a precise document title can distinguish similar sources. A search can return no references. Results from shared documents and files remain subject to current access to the source. [Source selection and access checks](../architecture/flows/memory.md)

### Records and acquisition

New agent-acquired memories are atomic structured facts: a referenced subject, a `snake_case`
property and a scalar or reference value, with optional unit and negation. The server builds
their HTML representation and retains keywords, nature, metadata, owner and dates. Human notes
and historical memories remain readable. Each memory stays private to its agent.
Documents own their title, full content, sharing rights and optional current HTML summary, all owned by
`app.document`. They exist without a personal memory or Memory node; the graph may retain a
reconstructible reference that checks source permissions on every read. Summaries and keywords
have no separate history; restoring content preserves them. Document edits do not immediately
rewrite the summary; Dream can update automatic descriptions under the size and cumulative-change
thresholds while preserving manual summaries.
Document and synthesis share one keyword list editable from either form under document rights.
Changing keywords alone creates no content revision. Remote updates preserve drafts and conflicting
edits keep user input. The synthesis cannot be independently forgotten or merged; deleting its
document also deletes its summary and content versions.
Reconnecting or refreshing access rechecks an open detail after hiding its data. Confirmed
access restores the detail and its draft; denied access closes it.
Migration preserves existing document URIs, versions and recipients. Previously shared memories
become documents; private memories retain former titles within their content. A verified SQL
backup precedes transfer and retains referenced resources; it does not replace file-storage backups.
See the [independence decision](../../../project/decisions/0223-memory-document-independence.md) and
[preservation guarantees](../../../back/app/document/tests/test_independence_upgrade.py).
Search uses full current document content and the synthesis alongside standalone memories, returns
one result per document/synthesis pair and applies current document permissions to both contents.
Direct Document search remains available without the optional Memory index. An agent may acquire
a separate personal memory about an authorised document; that memory owns neither its shared
summary nor its permissions.
Revisions retain dates, authors and Work sources, without an arbitrary “reason for change” field.

The node's nature distinguishes memory, document, attachment, folder, file and directory.
The former cognitive categories `semantic`, `episodic`, `social`, `core` and `working` are no
longer editable types or filters. Classification uses content, node nature and provenance;
retiring these categories does not erase historical knowledge.

`memory_remember` acquires an important, uncommon fact immediately; ordinary consolidation belongs
to Dream. Users can view, create and edit records and keywords, save without closing, inspect
read-only history and retry a failed save without losing the draft. Late responses are guarded.
Document sharing supports humans, agents and teams with read/write access; the synthesis inherits
those rights. Standalone memories cannot be shared. Forgetting owned records removes
associated revisions/resources, subject to protected-domain restrictions. Automatically generated
memory is private; domain projections remain read-only and their original business object remains
authoritative.

`memory_summarize` produces attributed facts, decisions, commitments and open questions from at most
200 messages and the latest 32,000 characters, using the agent's model. It extracts multiple atomic
facts through normal acquisition, without replacing all room memories. Empty history or model failure
does not store a fake summary or a raw fallback copy. The obsolete global-overwrite argument is no
longer exposed.

`memory_remember`, Dream extraction and post-Work capture use the same atomic facts. An identical
atom in the same scope reuses its memory without a model call; another property creates another
atom. Agent memorisation tools reject free prose. Author, date and quotation remain provenance.
Personal coordinates belong in Contacts: mixed coordinate/preference proposals must be split.
Direct resource representations take precedence over copies when full equivalence is proven;
a mere citation does not protect a memory from forgetting. An explicit correction supplies its
target and expected revision, retaining both claims and their contradiction link without declaring
the earlier claim false or erasing it.

Sources: [atomic facts](../../../back/app/memory/tests/test_atomic_facts.py),
[source priority contract](../../../project/decisions/0257-atomic-memory-facts-and-source-priority.md).

Content deduplication respects validity periods: a fact confirmed for a new period does not silently
reuse an expired record. Expired records retain dates and provenance and are excluded from recall.
When the effective profile has a Decision model, a specialised choice must confirm full equivalence
before an acquisition merely attaches provenance to an existing candidate. New information,
contradiction or partial overlap remains separate. The candidate revision is rechecked after the
model call; concurrent changes preserve the incoming knowledge. Attachment adds provenance without
rewriting or deleting the existing record. Without this specialisation, existing deduplication applies.

Memory writes reject detected credentials in content or metadata, with a diagnostic asking
for redaction without echoing them. The word “secret” in ordinary prose does not itself block
the text; secret assignments, tokens and keys remain checked. Automatic capture redacts detected
material or discards content that cannot be safely retained.
See the [filtering guarantees](../../../back/app/memory/tests/test_safety.py).

### Partial temporal anchors and upcoming recall

A memory may carry an **optional temporal anchor**: year, month, day of month, weekday, hour,
and minute, interpreted in Galaris's global timezone (`TZ`). Memories store no timezone override.
Supplied components combine; missing components remain unrestricted.
Day 27 and month 9 mean every 27 September; a date without a time covers the day. The form explains
the interpretation and can remove the anchor without removing content. Creation, revisions,
`memory_remember` and Dream extraction preserve it; different anchors are not merged. Existing
records are not assigned inferred dates.

Automatic recall prioritises current/upcoming matches independently of textual similarity, Topic
and type, within access rights, interlocutor scope and the common budget. Lookahead defaults to
**24 hours**, configurable from 0 to 744 hours. Dated memories outside that window cannot enter
ordinary automatic recall. `memory_upcoming` retrieves further pages, up to 500 results per page.
Anchors express intended reminders at a date, not every historical date mentioned in prose. They
remain distinct from validity and trigger no notification, Work or expiry.

Sources: [temporal contract](../../../back/app/memory/temporal.py),
[temporal/access scenarios](../../../back/app/memory/tests/test_temporal.py),
[Memory tools](../../../back/app/memory/mcp.py).

### Hybrid search and contextual recall

Similarity proposes candidate memories; it proves neither equivalence nor sufficient evidence
for an answer. Without an affirmative duplicate decision, acquisition retains the new fact.
Another property creates a separate fact while retaining earlier evidence, keywords,
sources and temporal scope. Contradictions preserve both claims and their sources; revision
conflicts never silently overwrite current content.

Agent instructions, delegated work and Goal cycles remain attributed to AI. They cannot alone
establish human preferences or personal facts. Service evidence remains separate from final claims;
repeated extraction of one origin does not become independent corroboration. Accessible
counterclaims are exposed without automatically declaring one true. Recall protects space for
ordinary memories when calendar matches would fill the budget; additional matches remain
available through `memory_upcoming`.

Requests depending on preferences, earlier decisions or project continuity instruct the agent
to search for missing evidence before answering. A saturated calendar reserves up to half the
slots for ordinary facts. Inline `document://` and `memory://` references remain exact anchors even
after a long preamble. “My email” targets the identified correspondent; simple coordinate queries
use an exact read without embeddings. A lone “yes” or “thanks” preserves the last human subject
for follow-up; an explicit subject change is respected. The agent's Contact entries are searchable
with current coordinates, without exposing another agent's address book.

Recall combines lexical title/keyword/content matches, embedding similarity, current or preselected
Topics, confirmed relationships, provenance, freshness and configured weights, then diversifies a
bounded selection. **Rights and validity filter candidates before ranking.** Topic and global
permitted candidates are merged so a bad Topic assignment cannot hide relevant knowledge.

The best available candidates are returned up to the requested limit, without a lexical/vector
admission threshold. Query terms, rarity, exact titles and identifiers lead ranking; context is
secondary. An agent still judges usefulness: a result does not prove the corpus answers the
question, and recall can be empty when no valid authorised candidates exist.

Full document content is searchable, including distant passages. Each document contributes one
result with up to three passages, references and revision, within item/character budgets.
Complementary similar documents remain separate; redundant titles and content are limited.

Indexing preserves sections, lists, tables and code blocks where their size permits. Existing,
changed and pending content is reconciled in the background. Changing the embedding model requires
rebuilding; incomplete or differently modelled indexes are not treated as current. Rights and
revisions are checked again before return, including resumed work items. Missing embeddings or indexes
produce an explicitly explained lexical fallback. Bounded recall is not exhaustive pagination;
the administrative list also uses hybrid text recall, selecting at most 500 undated memories
and reporting truncation. Without text, it browses all undated memories matching filters.
Temporal matches are added separately.

Automatic memory context before selected runs requires no generative model call. Agents can deepen
it through `file_search` on `memory://`. Search and injection use canonical recall, supplemented
by temporal priority for automatic context.

Documents used with the same agent remain recall candidates beyond the recent-message window.
Inaccessible references, another agent's documents and irrelevant matches are excluded; retrieved
documents retain provenance and revision in the capsule.

### Documentary structure and attachment memory

A Document exists independently of Memory; the graph may retain an optional reference governed by
Document rights.

An attachment has one companion Memory identity, MIME type, size and acquired text, not a duplicate
binary. Descriptions and revisions are preserved for all accepted attachment kinds. Dream 4, off by
default, can fill empty descriptions. Folders have independent identities.

Confirmed structural relations include document `references` document, `has_attachment` for active
attachments, `uses_attachment` for embedded/linked attachments, `in_folder` for direct personal
classification, and `parent_of` for folder hierarchy. Extraction uses valid canonical/local URLs
in structured HTML links and images, not arbitrary plain strings, external URLs, missing objects or
legacy free-form paths. It requires no model or embedding call and preserves unrelated manual edges.

Updates occur transactionally before API success. DbAdmin backfills existing structure and Dream
repairs it without promising an immediate deadline. Reconciliation is idempotent and does not
reweight or reactivate deliberately removed relationships.

Graph recall explores up to four hops and 500 visible edges per level, within candidate budgets.
Query terms still matter; reachable attachment neighbours are eligible. Rights apply before limits
and inaccessible nodes cannot act as bridges. References are directional, containment works both
ways, weights decay with distance and results retain their traversal path.

### Rights and lifetime of structural relationships

Folders are personal. Agents see the readable ancestry of accessible documents, not unrelated
siblings or a separate folder permission grant. Empty/unreadable branches disappear and losing the
last readable document removes its path. Several personal classifications never duplicate a document.
Removing an attachment hides it from current structure while old revision text remains; forgetting
a document removes its attachment descriptions and versions. Deleting a folder removes classification
edges, not documents.

Invalidation events expose neither secret content nor identifiers that have become inaccessible.
Denied views revalidate, including after reconnect,
and a late response cannot refill a revoked view.

### Interlocutor scope

Contact memory keeps exact identity scope. Topic proximity or a shared fact cannot merge people;
identity merging is explicit.

Final admission rechecks content, revision, current rights and accepted relationship paths.
Records corrected, revoked or forgotten during search are omitted, including lexical fallback
and resumed frozen contexts. One occurrence cannot borrow another occurrence's permission.
Overlapping pages are checked occurrence by occurrence: each excerpt and path must match
its own snapshot. Valid repeated occurrences retain input order; deleted or suggested links
no longer prove a confirmed path.
See [recall admission guarantees](../../../back/app/memory/tests/test_recall_admission.py).

### Browsing and maintenance

Search now lives in **List**, alongside **Graph**; the separate Search tab is removed. The mandatory
temporal filter starts at the current instant in the global `TZ` timezone. **Apply** tests that instant without
lookahead: undated memories follow text/Topic/interlocutor filters, while matching dated
memories are added independently of those filters. The union is sorted and paginated without
duplicates, prioritising temporal matches by default. The text-recall ceiling does not truncate
temporal matches. Simulation uses current rights and validity rather than reconstructing history.

The graph UI supports node natures and relationships, expansion, centring and full screen.
It uses the batched Three.js **3D** view exclusively; the 2D renderer has been removed.
Unavailable WebGL shows a message with a 3D retry action. Pages appear progressively without a
global node cap or period filter. All known directories load on opening alongside File Share roots,
topics and contacts; their files load when approaching, in pages of up to 500. Dense maps spatially group
each share's directories. Depth follows local spacing rather than rigid levels.
A link is hidden if either endpoint is behind the camera. Visible markers share GPU
buffers, placement runs in a worker, and rendering stops at rest.
Dense cells fold into explorable display groups with relationships aggregated by type,
direction and status; canonical identities and links are preserved. The two base distant/near
symbol sizes preserve readability during deep zoom; authorized previews grow later up to their
native pixel dimensions. Positions, camera, filters and open branches are private to each user,
agent and context. Incompatible saved states rebuild automatically without changing Memory data;
network errors allow retry, and a retried save does not restore an obsolete camera pose.

Items hidden by filters, folding or framing enlarge their visible representatives up to four
times their normal diameter. Weight propagates through hidden parents and includes known unloaded
children; reappearance removes it without moving nodes. The counter also includes items without
representatives. Representative captions remain visible. Roots use the Service label stored in Memory,
or its scheme; synchronization corrects old “.” and “/” titles while preserving custom titles.

Every five minutes while the tab is visible, background updates apply additions, changes and
removals, including loaded directories. Camera, positions, filters and branches survive refresh
and reconnection. Temporary failures leave the map usable; session or rights changes remove
protected data. The prepared regional server map remains planned.

**Reset layout** recalculates the current context's positions and framing while retaining filters;
new positions persist for reopening. Panning, rotation, zoom and branch expansion preserve coherent
navigation after scale changes.

Memory uses a desktop table or mobile cards without horizontal overflow; titles open
details and available actions respect rights and node nature. Attachments provide acquired text and
original-file preview from lists, search, graph and detail, including full-screen viewing scoped
to the agent. Retry, agent change, closing and late responses preserve scope. Folders open browsing,
not the memory editor or a file preview.

Graph size and opacity follow relative last activity; old nodes remain visible. Directory roots
retain their labels and a collision budget limits visible titles at every zoom. Branches with at least
eight exclusive leaves collapse into counted groups; zooming or clicking unfolds them and zooming
out folds them while shared nodes remain visible. Zoom and closing details preserve positions
and framing. Client spatial loading and subgroups are available; the precomputed server map remains planned.

Documents, indexed files and attachments display available list thumbnails. Detail separates
**Memory**, **Links and relationships** and **History**, retaining drafts between tabs. From a
synthesis, **Open document** opens the document editor while preserving the Memory form.
Associated URLs also link relevant files and content without granting new access rights.
Compatible Dream actions can describe files, regenerate thumbnails, analyse documents, check
memories or synchronise links. They require ownership and edit rights and run immediately even
when automatic Dream is disabled or waiting. Save drafts first; personal notes and history survive,
concurrent changes prevail over analysis and thumbnail failures retain the previous image.

The UI localises relationship labels and suggestions and offers attachment, merge and split
operations where appropriate. Conversation memory shows content and provenance rather than an
independent summary.

Administration provides metrics, retention previews, duplicates, conflicts, ageing, suggestions,
apply/dismiss controls and off/manual/automatic policies. Ageing alone does not erase knowledge.
Targeted periodic or manual reconciliation is available; a retention preview is not deletion,
which requires an explicit forgetting operation.


Additional references: [Memory acquisition](../../../back/app/memory/acquisition_service.py),
[3D navigation and refresh](../../../front/browser-tests/memory-3d.spec.mjs),
[Decision workflow tests](../../../back/tests/test_decision_workflows.py),
[Dream mechanisms](#dream),
[Document structure contract](../../../project/decisions/0106-document-structure-memory.md),
[Structure and access tests](../../../back/app/memory/tests/test_document_structure.py),
[Memory API](../../../back/app/memory/router.py),
[Memory schemas](../../../back/app/memory/schemas.py),
[Memory browsing tests](../../../front/browser-tests/memory.spec.mjs),
[Sharing](../../../back/app/document/item_sharing.py),
[Recall and maintenance](../architecture/flows/memory.md),
[Document retrieval tests](../../../back/app/memory/tests/test_document_retrieval.py).

<a id="documents"></a>
## 13. Documents, mind maps, Datasets and applications

Documents are shared working material: text, multimedia or an application page combining editable
explanations, forms, calculations and charts. Data documents, also called Datasets, can hold
durable data shared by several pages. `app.document` owns **Text**, **Data** and **Mind Map**, with
common metadata, classification and revision contracts. `app.document.text` supplies HTML,
`app.document.data` supplies Data JSON and `app.document.mindmap` supplies structured maps.
`app.dataset` remains a compatibility relay.
Each document retains independent permissions.

| Resource | Content | Editor |
|---|---|---|
| Text | Rich HTML, media, forms, CSS and JavaScript; reports, simulators and small applications. | Tiptap with a Quasar interface, without a document Source view. |
| Data | JSON values, response arrays, simulation parameters, reference data and structured results. | JSON CodeEditor. |
| Mind Map | A tree of nodes with titles, notes, rich content, checkboxes and references. | Graphical editor in the Documents library. |

### Extensible formats and shared storage

Documents owns identity, metadata, rights, classification and revisions across formats.
The built-in formats are Text (`text`, editorial HTML), Data (`data`, JSON) and Mind Map (`mindmap`). A structured
format can use JSON without becoming Data. Text content uses `documents.content`; binary
formats reference immutable `core.storage` files retained by their revisions.

`GET /api/documents/formats` and `file_schemes` expose the catalogue. Creation and filtering
use ordinary Documents controls, without a separate Document formats button. Current and
historical source downloads retain ACL checks, including when a format is unavailable.
Unknown codes or versions are never interpreted as HTML. Nested embeds bound depth and
cycles without granting access through the host document.

Legacy `html` and `form` codes become `text`, preserving identities, content, versions, rights
and URIs. The `document_type` fields and `/documents/types` route are removed. The registry
prepares contributions. Format versions follow their compatibility contract.

Sources: [format contract and qualification](../dev/document-formats.md),
[lifecycle and permissions](../../../back/app/document/tests/test_formats.py),
[format migration](../../../back/app/document/tests/test_format_migration.py).

### Insert data and present it as a chart

In a Text document or the rich content of a mind map node, choose **Insert → Insert chart**. Enter labels and values and choose a bar, line or pie chart. Select the chart after reopening the document to edit its data. An agent can prepare the same editable chart with `document_chart` and insert it with write access. [Documents guide](../user/documents.md)

To keep tabular results from an MCP service, open a writable Text document beside Chat on desktop. Filter the table if the Service supports it, then insert the displayed rows. The table becomes part of the document’s revision history. [MCP tables](../user/documents.md#mcp-tables)

### Mind maps

#### Editing nodes and branches

- Create sibling or child branches, move between nodes, fold or unfold descendants and edit titles
  or notes in place. Typing a letter or digit on a selected text node starts editing and adds it
  to the title. Keyboard help lists the shortcuts.
- Add an icon, link or checkbox to a node. Clicking the checkbox or pressing **Space** outside
  editing toggles its saved state. A new sibling below a node with a checkbox gets an empty box.
  A new child starts without a checkbox. **Space** inserts a character while editing.
- Convert a node to rich text for formatting, lists, tables and insertions from the Text editor
  inside the node. The toolbar follows the selection. Page layout and margins belong to the
  Text document.
- Select a range with **Shift+arrow keys** or **Shift+click**, or add and remove nodes with
  **Ctrl/Cmd+click**. **Select all** includes folded branches. Batch actions cover cut, copy,
  paste within the same map, deletion and checkbox changes.
- Reorder or reparent branches by dropping them before, after or inside a node. Moves preserve
  IDs, order and descendants. Copying creates distinct branches with their descendants.
  Operations can be undone and redone.

#### Resources and clipboard

- Drop a document from the list or tree to create a child that references it. Local files and
  eligible web images become map attachments before insertion. Dropping a web link adds a reference.
- Outside editing, pasting text creates one child per line, including empty lines. A line containing
  only a URL becomes a link. The insert-link action creates a child. While editing a node, pasting
  inserts content at the current editing position.
- Select a reference to reveal contextual actions. A click keeps its preview mounted, and
  selection follows mode changes. **Ctrl/Cmd+click** or **Open** follows the reference.
  Resizable viewers save dimensions for that occurrence.

#### Search, display and interchange

- Find and replace across titles, notes and rich content, including folded branches. A match
  reveals its node. Replace All can be undone as one operation and preserves formatting and
  link destinations.
- Pan and zoom by mouse or touch, fit the whole map and reset to 100%. Fullscreen keeps the
  toolbar and document navigation buttons. Zoom, folding and fullscreen are view settings.
- Save a theme (**Solaire**, **Ocean**, **Forest** or **Monochrome**) and a custom background
  colour. Themes follow light or dark mode. A custom background keeps its colour.
- Import and export FreeMind/Freeplane (`.mm`), OPML, XMind with `content.json` and Galaris
  format (`.mindmap`). Interchange with other applications preserves branches, titles,
  plain-text notes and portable links. The native format also preserves rich content,
  checkboxes and the map's appearance.
- Export the complete diagram as PNG, print it on a landscape A4 page, or download a ZIP with
  the HTML diagram and its attachments. The diagram includes folded branches. PDF uses a text
  outline and can be shared from the system menu on mobile.

#### Agent actions

An agent can choose this format for durable work that is best organised as a hierarchy or reuse
an appropriate map. The File Sharing service can expose these tools in Chat or a work item, depending
on access and available tools.

- `file_create` creates a private `mindmap` from its JSON source.
- `file_read` reads the map or a selection. Use `/nodes` for stable IDs, an ID for the
  node JSON and `<id>/body_html` for rich content.
- `file_write` replaces a node or its HTML at the expected revision.
- `file_edit` with `/nodes` applies an atomic batch of 1 to 50 additions, edits, moves
  or removals. Removing a branch removes its descendants.

Read is enabled by default. Creation and editing are Ask by default and follow the effective
connection policy. Sharing is explicit. Internal Chat can send the URI and revision of the open
map. The user can give a node's title or path to identify it. The agent asks for clarification
if more than one branch matches.

[User guide](../user/documents.md) · [Technical contract](../dev/document-formats.md) ·
[Format and MCP tests](../../../back/app/document/tests/test_mindmap.py) ·
[Editor tests](../../../front/browser-tests/mindmap.spec.mjs) ·
[Guarantees and end-to-end journey](../dev/functional-tests.md)

### Canonical home for authored content

For prose corrections, agents reread relevant passages and integrate edits with `file_edit`,
preserving useful facts, sources, qualifications and contributors' meaning. `file_append` adds
distinct information or chronological entries where useful, such as journals and meeting minutes.
Prior versions remain in history; operational state belongs in work items or Goals.

Agents use Galaris documents for durable reports, articles, analyses, plans, notes and drafts.
They find, create or enrich the relevant document and reuse its `document://` URI through research,
writing, review, delegation and conversation. Sources and cross-references stay in the shared
content; messages discuss it and transmit its reference.

For example, `file_create(path="document://", name="Report", content="<p>HTML content.</p>")`
creates a private document. Agents identify recipients with `document_sharing` and grant access with
`document_share` before handing work over. Sending a URI or calling `document_show` grants no rights.

Short replies belong in chat and concise durable facts can become memories. A work item does not itself
require a document: actions, answers and business-object updates need no artificial report.
Explicitly requested Markdown/HTML files and separately delivered code remain valid. Interactive
pages can be native HTML documents. Technical artefacts retain their tool contracts; an authored
synthesis favours a document. Temporary failure does not justify silently creating a competing file.
This policy neither converts old files nor changes their permissions.

### Library, ownership and deletion

Users can choose Text, Data or Mind Map, select an authorised human/agent owner (retaining an editor agent
where required), search titles/content, filter by access, browse folders, move documents,
change ownership subject to its own rules, and find conversation/Goal-related documents. The library
shows owner, sharing, revision and collaborators; supports existing/new keywords; and provides
canonical `document://<uuid>` links. Protected business documents retain their restrictions.
**Knowledge → Documents** lists Text, Data and Mind Map documents; the type filter applies before pagination
and combines with other search criteria.

The library unites human access and managed-agent access without duplicating shared documents.
Displayed ownership is the actual owner, not the agent through which access is obtained. Personal
filing requires only read access. Confirmed deletion from the library/editor requires the relevant
owner-management rights; shared, protected or business-managed documents keep their restrictions.

For Text documents, deletion removes content, versions, indexes and file references. Bytes remain
protected while another resource or owner retains them. Historical chat references show
the last title and “Document deleted”, without content preview, opening or download; older deletions
without a preserved title use a generic label. The card restores no access.

The library shares the authoring workspace and contextual conversation described under
[Chat](#chat): users open the panel on demand, choose or create a thread, and send a selected
passage after saving the document. The last conversation belongs to that document and account;
no thread is loaded before the panel opens.

### Personal folders, navigation and ordering

The tree root contains only explicitly placed documents. General creation leaves documents unfiled;
**Create a document at the root** or dropping there creates a personal placement retained after reload.
Dropping into the unfiled list removes that placement without changing other users' organisation.

Each user has a folder/subfolder tree separate from global Topics. The contract permits multiple
personal associations; drag-and-drop atomically replaces that user's associations with the target
folder, leaving everyone else's filing intact. `document_path` remains a compatibility field for its
producers; human filing uses personal folders only. Unassociated documents are unfiled.
A Goal's follow-up uses the same free classification, without automatic filing.

- Create root, child or sibling folders and immediately rename the selected name. Cancelling rename
  preserves the new folder's initial name; failed creation never inserts a fictitious folder.
- Click a folder or its icon to expand/collapse. Edit opens name/icon controls; F2 renames, Enter or
  blur saves, and Escape cancels.
- Move folders without cycles. Foreign destinations and stale anchors are refused before mutation.
- Drop centrally to file, or before/after a row to order. Subfolders precede documents, with separate
  personal ordering for each category.
- Sort direct children A–Z/Z–A ignoring case/accents. This saves the current order, not an automatic
  rule for future creations. Expand/collapse an entire branch; keyboard and touch actions remain
  available without hover.
- Return to the unfiled list to remove personal associations. Reordering a list preserves filing,
  restores manual order and retains rows outside the current filter/page.
- Delete an empty folder immediately. A populated branch displays a summary before confirmation,
  then recalculates its contents and removes personal filing only: documents, rights and other
  users' folders remain intact.

A mouse/keyboard-resizable separator places the tree above the filterable list; height is remembered
per user. Opening a branch loads all direct documents in server batches of 500 without visible
pagination; subfolders load their own contents. Tree order is independent from list filters.
The tree shows titles/icons, while the list retains authors/dates and footer counts/pagination.
Updates refresh affected branches while preserving visible documents and pagination during loading.
Valid cached branches can reopen; revoked data is removed.

**Unfiled** is on by default; disabling it shows all accessible documents. Search, actual owner,
classification, branch and creation/modification date bounds apply before counting/pagination.
Dates use the local timezone and an end date includes the whole day; missing modification dates
use creation. Page sizes are 10, 20, 50, 100 or 500, default 50. Resetting filters/changing user
restores Unfiled. Errors offer retry; responses for closed branches/old sessions are ignored.
Opening an off-page link adds no fictitious search result. Revocation hides the document and
prevents filing mutations even if an old association remains.

### Subdocuments and bulk management

Personal organisation can nest Documents across several levels through **New subdocument** or
drag-and-drop, preserving content and direct shares; inherited folder/parent-document rights follow
current placement. Children can move to a folder or unfiled list;
deleting or losing access to a parent preserves readable children as unfiled. Cycles are rejected.

**Show folder as list** provides titles, thumbnails, owners and keywords, optionally including
subfolders and subdocuments. An equivalent list covers unfiled Documents. Page-scoped selection
allows confirmed deletion, ownership changes, keyword addition/removal and sharing addition,
updates or removal. Other keywords/grants remain; removing a direct grant leaves public/team
access intact. Conflicts preserve recent changes. A result summary keeps accessible failed items
selected for retry without repeating successes.

Library shortcuts rename (F2), create a Document/subdocument (F3), open (F4), create a subfolder/
subdocument (F7) and request deletion (Delete). They target the hovered/focused row, suspend during
typing and respect permissions. Context menus support right-click, action buttons and keyboard.

In the library tree and list, Ctrl/Cmd+click adds or removes a document without opening it;
Shift+click selects a visible range and Ctrl/Cmd+Shift+click adds that range. Dragging a selected
document moves the group in order into a folder, parent document or root; dropping before/after
a row preserves that position. A selected child follows its selected parent without detaching.
Other people's filing stays unchanged; inherited rights follow the destination. Failed items
remain selected for retry. Changing search, filters or page clears the selection.

Sources: [library and bulk actions](../user/navigation.md),
[bulk-management interactions](../../../front/browser-tests/document-bulk.spec.mjs).

### Sharing and citing a folder

**Automatic folder sharing** grants read or edit access to users, agents, groups or authenticated
users. It propagates to subfolders, documents and subdocuments, including future additions, only
for documents the classification owner can reshare. Contributions from multiple placements combine
with direct rights; the most permissive wins. Moving a document, deleting a folder or revoking
its sharing removes only that contribution. Updates reapply these rules idempotently.

Each folder has a stable `/documents/folders/<uuid>` page and `document://folders/<uuid>/` URI,
usable in Chat or documents as a live reference. The page searches and paginates accessible branch
contents. Agents discover folders with `file_list`, then read their JSON tree with `file_read` in
pages of up to 200 items using `next_offset`. Access to a descendant makes ancestors discoverable,
without exposing neighbours. Every read checks rights; attaching a folder grants no access.

Sources: [folder sharing](../user/documents.md),
[scope, pagination and revocation](../../../back/app/document/tests/test_folder_resources.py).

### Importing or copying a document

**New document from…** selects an accessible file: JSON becomes Data; UTF-8 HTML, Markdown and
plain text become Text. Imports use the configured resource quota without a separate 2 MB ceiling.
Unsupported formats, invalid content and denied access prevent creation. The result is an independent
copy without a source link or source attachment.

The same picker can copy existing Text or Data documents, including personal documents. Type and
content are retained; Text images and attachments receive new identities. Original history and
sharing are not copied. The new document's title, owner and placement are chosen during creation.

Source: [import and copy guarantees](../../../back/app/document/tests/test_file_import.py).

### Current summary

**View summary** reloads a Text or Data document's shared summary without showing keywords.
Editors can change and save it; **Return to document** also saves the draft. Errors and conflicts
preserve input. **Regenerate summary** requires confirmation and replaces manual or automatic text
from saved content using the Dream model, even for short documents. Content, versions and keywords
are preserved.

During idle periods, Dream can describe a document's nature and usefulness above **1,000 useful
characters**, then refresh automatic summaries after **at least 100 cumulatively changed characters**.
History groups saves after five minutes without content edits and Dream waits for this stabilization. HTML
formatting alone does not count; manual summaries are preserved. Thresholds are configurable for
Text and Data. Summaries and keywords are current metadata without their own history; restoring
content does not replace them.

Source: [current summary and keywords](../user/documents.md).

### Customising icons

Editing a folder's icon opens searchable collections and saves the entered name and icon together:
Unicode emoji in the active language, open/closed Solaire folders in 11 colours, Material Design
Icons, Font Awesome Free and private image uploads. Catalogues load on demand. SVG, PNG, JPEG,
GIF, WebP, AVIF, BMP and ICO are supported; other recognised formats such as TIFF convert to PNG.
Icons have no separate file-size limit. SVGs reject scripts, external content and stylesheets
and render as images.

Text and Data documents have per-user emoji/font/image icons, excluding folder-only pictograms. The choice appears
in library, editor, chat/previews, work items, Topics and memory details. Readers can customise their
view without changing content, revision, dates or rights. Icons survive filing changes/folder
deletion and can reset to default. Failed saves preserve the confirmed choice for retry; session
changes clear caches and old responses cannot replace newly saved icons.

### Rich editing

Floating contextual tools follow selected text or objects: links, images, tables, formulas and
resource cards. They offer applicable actions while leaving the native browser menu available
for copying, pasting and mobile selection.

The full editor supports **inline and block equations** through MathLive, with visual entry,
a symbol keyboard and synchronised LaTeX source. Double-click or Enter reopens a formula; its
context menu provides editing, copying, deletion and insertion before/after. Cancelling preserves
the previous content. Formulas remain editable and render in read-only views, printing and exports.
Editor and fonts are hosted locally. Short `rich-text` fields use a simpler toolbar; full screen,
attachments and equation insertion remain in the complete document editor.

Tiptap stores semantic HTML under a defined profile, without an editor badge. Shorter fields—memory, personality, job
description, Work objective, Goal description and summary—use a narrower rich-content profile.
A Goal's follow-up retains the full Text document editor.
HTML document editing provides headings, paragraphs, text styles/sizes, bold/italic/underline/
highlight, strikethrough, superscript/subscript, indentation, nonbreaking characters and direct-format
removal; lists, alignment, quotes, code blocks and links; tables with theme-aware styles, rows/columns, headers,
merged/split cells and adjustable widths; find/replace, undo/redo and full screen; Source is limited to non-document `rich-text` fields;
Information, Warning, Question, Error, Stop, Forbidden and Review callouts; searchable Galaris
resource links; and page/full-width display without changing saved content.

Internal links never share their target. Their label belongs to the document and stable references
survive target renaming. Page mode adapts to available width, including read-only/full-screen views,
while preserving content and manual preference. Mobile editing, formatting, voice, link, file and
sharing actions remain accessible as compact icons. **More tools** groups additional commands,
including find/replace and fullscreen. The main toolbar and context menus share GNOME icons
where a suitable icon exists. Width changes preserve typing/dictation; fixed toolbars follow
panel resizing and dialogs/backdrops appear above them.

### Data: JSON documents

A Dataset has its own title, owner, sharing, history and `data://` URI under **Knowledge → Documents**,
independent from HTML Documents that use it. Multiple pages can share responses or
parameters without duplication. Content is validated UTF-8 JSON: array, object or another JSON
value; appendable collections use a root array, usually `[]`.

The JSON editor retains invalid drafts without replacing saved data. Revision conflicts,
history and restoration retain the common Document access and version checks.

`dataset_query` queries an authorised `data://` URI using JSON pointers: AND filters,
projection, sorting, pagination and aggregates, without copying the whole source into chat.
`expected_revision` protects reads between pages. Missing and null values stay distinct;
numeric aggregates use decimal strings. Units and dates are not inferred. Semantic discovery
depends on the configured vector model and Dream indexing, with incomplete coverage visible.
Agents create one with `file_create(path="data://", name="Responses",
content="[]")`, then read/edit through file operations using the expected revision.
Reads count characters and edits address actual JSON lines, not HTML. Copying JSON to `data://`
creates a Dataset; existing targets validate incoming content. Selecting `document_format="data"`
at `document://` also returns `data://`. Only verified old Document aliases
remain valid: replacing a URI's scheme does not create an alias.

Agents may reuse a relevant Dataset for structured data shared across documents, calculations or
Work items, searching before creating a new one and retaining its URI. They read current data and
preserve units, dates, sources and uncertainty. This remains a judgment call: self-contained answers
and isolated facts do not require a Dataset. References do not automatically refresh existing prose;
business records remain authoritative and conversation/Work permissions still apply.

### Dataset browsing, ownership and lifecycle

Each user has the common personal Document folders and subfolders with names, icons, manual ordering and
alphabetical sorting. Filing readable resources changes neither JSON, revisions, ownership,
sharing nor another account's classification. Filters combine search, keywords, human/agent
ownership, dates and unfiled items. Confirmed branch deletion removes classification and returns
its Datasets to unfiled items without deleting their data; folder cycles are rejected.

The Documents library filters by Data type and owner, searches and paginates accessible resources.
Library, Chat and document cards open the same document editor with complete JSON, history,
sharing and owner controls. Legacy `/dataset/:id` links redirect to `/documents`.
Closing restores search/page; unsaved drafts require confirmation. Display
indentation does not change values. Agent reads include revision, line coordinates and partial-line
flags while retaining character-based pagination, supporting safe partial edits.

An authorised owner/administrator can transfer a Dataset to themselves, a managed agent or,
with Dataset administration, another active user. Transfer retains draft/history and the former
owner's write access; read-only state and conflicts prevent mutation. **Usages** lists authorised
Document references, Processes/runs and retained agent tool traces by category. Dynamic or purged
references can be absent; a trace does not prove successful access. Confirmed deletion removes
current access but retains history and leaves Process-owned run data intact.

Documents can cite or attach **live Dataset references** without copying JSON. Manifests and
File Sharing retain `data://`; attachment changes check Document rights, and adding requires
Dataset read access. Removing a reference preserves data. Data appears in Document listings
and search. Native JSON queries remain separate from general Memory recall, without a competing
Memory index. Verified legacy Document links open the Data document with current rights.

Sources: [Dataset journey](../user/datasets.md), [contracts and aliases](../dev/datasets.md),
[ownership](../../../back/app/dataset/tests/test_ownership.py),
[personal filing](../../../back/app/dataset/tests/test_library.py),
[usages and sharing](../../../back/app/dataset/tests/test_management.py).

`app.document.data` also provides the shared **typed-value codec**: primitives, Agent/User/File/Document/Dataset
references and recursive containers, with exact-integer, null, duplicate-key and bounds validation.
Free Dataset JSON does not require these envelopes; Process v2 retains its historical type list,
which does not accept typed Dataset references.

### Interactive content in a page

Agents can write HTML, CSS and JavaScript directly into a document: fields, buttons, forms,
calculations and visualisations. A credit simulator, questionnaire or tracker can live beside its
explanation. Canvas, SVG and browser-compatible 3D are possible within isolation constraints;
required libraries/resources must be embedded. Ordinary text documents retain their usual behaviour.

Saved code runs in an isolated context on opening. The toolbar stays visible and HTML text remains
editable. JavaScript-controlled areas are usable without promising full WYSIWYG editing; their code
stays in stored HTML without a document Source view. No additional launch/edit mode is required. Changing content
stops the affected execution; valid saving resumes rendering. Older application blocks remain
compatible. Larger applications can use linked pages and shared Datasets, without a promise of
general instantaneous synchronisation between applications.

### Connecting applications to Datasets

HTML declares up to ten bindings with `data-dataset`, `data-dataset-alias` and
`data-dataset-access`. The `galaris.datasets` SDK reads current JSON/revision, appends a value to a
root array, or replaces JSON with write access. Every mutation supplies an expected revision and
creates history. A conflict refuses the write: a form can retain input, reread and offer submission
again, but writes are not automatically retried.

Page sharing and data sharing are separate. A read-only page can contain a form writing to a Dataset
on which the reader has write access. Neither a URI nor an HTML declaration grants permission.
### Application permissions and protections

Code uses the **reader's current rights**, never the author's. Server-side personal consent is
also required. The permission icon and dialog have been removed; consent is no longer managed
through the document UI. Dataset access is denied by default, including existing documents.
Existing consent remains applicable.

Consent is stored server-side, outside HTML, for the exact content version. Content edits/restoration
require renewed consent; title-only changes do not. Consent transfers neither to another reader nor
another document; generated code and MCP cannot grant it. Without consent the page still displays,
but Dataset operations fail. Revocation blocks future calls without undoing recorded writes or
retracting already read data. Page and Dataset ACLs are checked on every operation.

Read/write permission allows append **and full replacement**, potentially on opening. Authorised
sources and destinations therefore matter together: an application authorised for both can transfer
data between Datasets.

Isolation blocks direct parent DOM, cookies and application storage, transmits no session token,
and blocks ordinary network loading and native form submission. WebRTC constructors and executable
Blob URLs are disabled; selected passive images/audio/video can use Blobs. Generic previews and
history never run application code.

Server write limits require finite JSON numbers, depth ≤32, ≤20,000 nodes and ≤2,000,000 serialised
UTF-8 bytes. This validates structure, not a business schema for form fields. Each user–Dataset pair
shares **30 writes and 4,000,000 resulting bytes per 60 seconds** across pages, tabs and workers;
reloading or renewing consent does not reset it. JavaScript can still overconsume browser CPU/memory;
these controls are not a universal guarantee against malicious code.

### Files, images and cards

Users can select/drop/paste multiple attachments with progress/cancel; insert at the cursor;
remove an embedding without necessarily deleting its file; and manage all files in the
**Attachments** area below the content, including files already referenced by images or links.
This area offers add, drop, preview, download and delete actions; insertion is available only
for files absent from the body. Images support captions, alt text, proportional resizing, wrapping and movement. PDF,
video and audio render inline, with other formats in viewers. A deliberate web-link conversion
creates a title/description/thumbnail card and can revert to a link; YouTube can display its player.
Pasted HTML/Markdown becomes directly editable content with eligible images imported as document
attachments. Interactive HTML/3D can still be attached and opened separately, or authored as a
native document application.

Embedded editorial images are restricted to ordinary documents, not memory, profiles or Work/Goal
content, including the tracking Document in the library. Remote images are not retained as editorial
dependencies: paste can import eligible public HTTPS images into attachments. SVG remains excluded
from embedded editorial images. Automatic link previews require supported public URLs.

Images open full screen without an extra title bar. Markdown attachments render; code, JSON and
text use read-only source views with copy/original download. HTML retains isolated preview rather
than injection into the editor. Failed reads can retry and stale responses for other files are ignored.

### Business links, cards and document navigation

**Galaris objects** search and **Copy reference** provide stable URIs and titles.
References include agents, documents, folders, contacts, work items, Goals, Topics, discussions, text
rounds, calls and voice turns, calendars, Process definitions and runs.
In Text documents and rich-text mind map nodes, the contextual toolbar offers the modes the
selected resource supports. Each occurrence keeps its own mode.

- **Link** shows the title and available icon. Ordinary web pages are inserted as links by default.
  Card mode for a web page depends on the preview service.
- **Card** shows a compact preview. Agent cards show the avatar, name and role. Agents, work items,
  Goals, discussions and Data documents offer Link and Card. For agents, Text documents and
  Processes, the picker defaults to Link in a Text document and Card in a mind map.
- **Embed** shows the viewer in the host document. Text and Mind Map documents, Processes and their
  runs, and supported images, media and PDFs can be embedded. Supported images are embedded by
  default. Resizable document and Process viewers retain dimensions per occurrence and scroll when
  their content overflows.

The border and shadow depend on the mode and host document. In mind maps, the node supplies the
border for cards and standalone document or Process embeds. Images have no border. The same
object can appear in several nodes with different modes and sizes. Access to the target is checked
separately. A recursive or overly deep embed falls back to a link.

Document links open in the current library, Chat panel or modal, each with back/forward history.
**Open in a modal** also preserves the current Document. Changes save before navigation; failure
keeps the draft open. Dragging a Document from the library inserts its reference without moving it.
Pasting `document://`, `data://` or a recognised local URL resolves authorised titles.

Editing provides context menus for text, lists, links, cards, images, tables,
code and applications. Clipboard commands preserve formatting when supported; before/after-block
paragraph insertion, styles, links, captions and removal follow selection. Escape, outside clicks
and keyboard close or navigate menus. Code blocks support language, indentation, copy and line
numbers, enabled by default for new blocks. Tables have theme-aware style galleries. Writer-style
shortcuts, keyboard help and heading/list/quote prefix transformations complement toolbars.
Editing menus are absent in read-only mode. While editing a Text document or mind map,
**Ctrl/Cmd+click** on a document reference opens the target. A click selects the reference.
Application previews use static copies of the current rendering without rerunning scripts.

Sources: [rich content](../user/rich-content.md), [business references](../user/navigation.md),
[modes by resource type](../dev/document-references.md), [embedded Processes](../user/internal-processes.md).

### Importing pasted content

Pasting an HTML fragment or page produces ordinary content that can be edited, saved and reopened:
headings, lists, tables, links, code and supported editorial styles. Compatible colours, backgrounds,
fonts and formatting survive; scripts, active content and external loading do not. Paste therefore
does not import an interactive application as executable code; attached HTML files retain their
separate workflow.

Recognised Markdown becomes editable HTML in documents and rich fields: headings, emphasis, quotes,
lists, tables, links and code blocks. Work checkboxes become checked/unchecked symbols. Already
formatted HTML takes precedence and ordinary prose is not reinterpreted. Inline code, code blocks
and Source mode retain literal pasted text.

PNG, JPEG, WebP and GIF can be imported from eligible public HTTPS URLs or embedded data. They become
document-owned attachments under its rights/quotas and survive reopening. Private/local addresses
and unsupported formats are refused. Unavailable images leave alt text or a label plus a warning,
preserving the pasted text. Repeated sources are reused within the import. Limits include 50 distinct
image sources, 10 MB per image, 20 million characters before image extraction, then 2 million markup
characters and 20,000 HTML elements.

Downloads show a cancellable operation and preserve typing during the wait. Insertion is one undo
step. Cancellation, document changes or becoming read-only discard late results without replacing
the new document. New documents no longer automatically receive “document” and “working” keywords;
keywords are chosen explicitly.

Sources: [HTML conversion](../../../front/core/util/pasteDocumentHtml.ts),
[Markdown conversion](../../../front/core/util/pasteMarkdown.ts),
[paste workflows](../../../front/browser-tests/markdown-paste.spec.mjs),
[images and persistence](../../../front/browser-tests/document-resources.spec.mjs),
[import permissions](../../../back/app/document/tests/test_document_resources.py).

### One current thumbnail per document

HTML cards use the entire first printed page, including snapshot styles/images. A
document has one current **lossless WebP** within **320 × 320 pixels**, preserving proportions.
A capture replaces its predecessor without thumbnail history or a new document revision.
Editing invalidates the pointer and refreshes visible previews.
Reads recheck rights, including direct human access. Off-screen previews wait until near the viewport;
old responses are ignored. Thumbnail failure never blocks opening. Cards do not add an independent
summary field.

A capture completed after a content change cannot publish a stale image.
See [decision 0163](../../../project/decisions/0163-single-document-thumbnail.md).

### Saving, history and human–agent collaboration

An invalid JSON draft never replaces saved content. Browser Back from the document dialog
offers staying to correct it or explicitly discarding the draft to restore the last saved
version. Cancel receives initial focus; dismissal without confirmation preserves the draft.

Autosave retains an in-tab draft. Expected revisions detect concurrent changes and preserve the
draft for an explicit choice. Collaboration uses saves and version control, not real-time keystroke
merging. History supports viewing, comparing and restoring content. Restoration creates a new
revision under current rights; it does not restore old sharing. Historical attachments remain
associated according to retention. Metadata/sharing have their own concurrency checks; after a
sharing conflict the form can reload its reference revision and retry without losing pending choices.

### Sharing

New resources are private. Authorised owners/managers can grant application-public read/write,
team access based on current membership, or individual human/agent access; combine recipients,
change rights, remove direct grants and inspect current sharing. “Public” does not mean anonymous
Internet publishing. Editing alone does not permit resharing; removing a direct grant does not
remove access through a team or another route. Agents use `document_share` and
`document_sharing` to discover recipient identifiers and update owner-authorised sharing.

### Shared resource permissions

Documents, Datasets and Process definitions use the **same sharing mechanism**, with an exclusive
configuration per resource. Sharing a page does not share its data or cited Processes. Grant
replacement is atomic and version checked; current group membership and revocation apply at access
time. Owners retain access after explicit grants are removed; transfer keeps the former owner as
an editor. The common owner selector presents Me, users then agents according to rights, with
search, avatars and independent pagination per type. Sharing recipients also default to 50 per page.

Source: [shared permission contract](../dev/sharing.md).

### Reading, printing and exporting

HTML editing supports cursor dictation using the personal transcription model, write permission and
microphone, bounded to five minutes/20 MiB. Personal TTS reads selection or full text with pause,
resume and stop; long text is segmented and HTML attributes are not spoken. Datasets retain their
JSON editor instead.

Print includes current unsaved content, images, tables and callouts without editor controls.
Direct PDF export produces selectable text on A4 without a new revision. Native sharing prepares
a PDF from current content and requires an explicit user action; a Galaris URL accompanies sharing
where supported but is not inserted into the PDF. Unsupported file sharing offers PDF saving.
Cancel/document changes discard stale preparation. ZIP export includes `document.html` and
`attachments/` with local links preserved after extraction; external attachment dependencies remain
external.

For an application running inside a document, print/PDF/PDF sharing/HTML archive capture current
fields, calculated results, styles, SVG and canvas images as a cleaned static copy, without rerunning
code or writing Datasets. Layout recalculates for printable width so a narrow editor does not
compress the PDF to one side. Failed capture reports an error; document changes cancel preparation.
Exports are not Dataset-connected applications. A separately opened HTML attachment is not
implicitly included in its parent document's printout.

Sources: [rich editing](../user/rich-content.md), [document API](../../../back/app/document/router.py),
[editorial contracts](../dev/editorial-html.md), [document applications](../dev/document-apps.md),
[native Dataset tests](../../../back/app/dataset/tests/test_datasets.py),
[application permissions and quotas](../../../back/app/document/tests/test_document_apps.py),
[editor/isolation/export tests](../../../front/browser-tests/document-apps.spec.mjs),
[classification](../../../front/browser-tests/document-classification.spec.mjs),
[deletion](../../../front/browser-tests/document-deletion.spec.mjs).


Additional references: [Personal filing contract](../../../project/decisions/0099-personal-document-classification.md),
[Document components](../../../front/app/document/).

<a id="sujets"></a>
## 14. Topics

A Topic groups cross-channel work. It is neither a chat room, a personal document folder nor a
security boundary. Users can create/search/edit titles and supported summary/keywords; inspect
associated messages, rooms, work items, text rounds, voice turns and accessible memory/documents;
see participating agents, people and teams plus monthly activity/cost; assign/correct an exact
item's Topic; merge while preserving linked content; split a selection; delete according to the
contract without confusing projection deletion with erasing all related memories; and explore
thematic graph relationships.

Topic dossiers separate linked content from activity and Memory views. Documents and Datasets
can be explicitly associated with a Topic, found there and opened in their own editors. This
association changes neither ownership, sharing nor content.

Automatic detection examines continuity and reuses or proposes Topics. Creation is prohibited,
human-reviewed or automatic according to policy. A fixed conversation Topic avoids needless
reclassification. Human corrections and Dream choices remain traceable.

### Classification during message admission

With a Decision model and its Dream text companion, incoming text classification can start in
parallel with common Messenger admission for chat and bridges. Replies/execution do not wait;
without specialisation, deferred Dream processing remains available. Messages within a room are
sequential, while different rooms can proceed concurrently. Shared Dream receipts avoid maintenance
reclassifying an applied result. Failure, cancellation or unavailable reservation leaves background
catch-up work; imported history excluded from admission does not trigger artificial live processing.

Results respect room Topics, manual assignments and creation policy. Older results cannot override
newer incoming entries. The latest incoming message can pass its Topic to the round and directly
created work items that do not already have one. Harnesses, memory tools and Work creation can reread a
classification arriving after round start; completed searches are not repeated, but subsequent
operations can use it. A Topic grants no access and does not replace human contact-scoped recall
with a filter excluding other authorised knowledge.

### Inheritance and selection

Agent text responses and successive audio segments inherit the latest incoming entry's Topic,
without a classifier call per output. Late transcription/classification resynchronises existing
outputs while preserving explicit choices and room resolution. Unknown remains unknown; explicitly
removed Topics are not reinvented. Lab Topics uses the same inheritance at zero classification cost
for AI messages; an initial `null` means no Topic, not an artificial folder.

Public Topics support common organisation while private content/contacts retain their rights.
The shared selector has paginated search and preserves selections beyond the first page. Creation
is offered to users with `TOPIC_EDIT` and `AGENT_MANAGE_ALL` in entry forms: new conversation,
preferences, `@topic`, reassignment, work items, text/voice rounds and merge targets. The new Topic becomes
the selection without losing the draft. Disabled/read-only fields and history filters cannot create;
merge excludes its source from targets.

Memory filters retain permitted projection identifiers for the selected agent, not raw Topic IDs.
Lab Topics remain dataset records. Cancellation, errors, revocation and context changes prevent
late responses from replacing a newer selection.

Sources: [schemas](../../../back/app/topic/schemas.py), [API](../../../back/app/topic/router.py),
[tools](../../../back/app/topic/mcp.py), [tests](../../../back/app/topic/tests/),
[live classification](../../../back/app/dream/live_topics.py),
[publication guarantees](../../../back/tests/test_live_topic_decisions.py),
[voice inheritance](../../../back/app/voice/tests/test_conversation_service.py).

<a id="dream"></a>
## 15. Dream and learning

### Sequential background work

Dream uses available time with one mechanism at a time, bounded duration and persisted receipts,
rather than independent parallel workers. Priority activity, especially voice, can interrupt it.
Settings control activation, delays, leases and attempts.

Monitoring remains available without a configured vector model; JSON indexing for Data
documents reports no newly eligible work.

The registered mechanisms cover Topic classification for messages/work items/Text and Data documents/turns; knowledge
extraction from work items, conversation rounds and voice turns; memory projection of Process definitions
and results; duplicate/conflict/ageing findings; deterministic repair of documents, attachments,
folders and references; file catalogue discovery, fingerprinting and enrichment; persistent
thumbnail preparation without AI; four optional attachment analyses (text, non-text-extractable documents,
images and video audio); confirmed contact
deduplication; current Text/Data summaries; and native JSON indexing for Data documents.

Extractors wait for required Topics and proven contact identity for conversational knowledge.
They choose CREATE for a new fact, LINK for added provenance or IGNORE. Linking does not rewrite
existing memory; server normalisation and thresholds reject insufficiently supported proposals.

With Decision configured, Dream can avoid unnecessary drafting: ignore input with no durable fact,
or link when **all** durable facts are already covered. Novelty, contradiction, partial coverage,
uncertainty or an inconsistent choice (such as LINK without a target) invokes the text extractor
with complete input. Rights and eligible targets are checked before writing. Specialised and
acquisition calls/costs remain tied to the receipt even if application fails. Admission-time
classification uses the same receipts; Dream catches up remaining messages.

### Reusing acquired evidence

Round extraction reuses persisted transcripts and successful document analyses from directly
linked work items, for the same agent and exact attachment URI. Audio-only messages can therefore yield
durable facts without new acquisition. Written messages, verbatim transcripts, extracted text and
interpretations remain distinct, with coverage, source locators and an attested or unknown version.
An unanalyzed attachment alone cannot establish a fact.

Late evidence opens a new idempotent receipt. Application revalidates sources; new derived facts
leave reads, recall and the graph when no independent valid provenance remains after source removal,
correction or access revocation. Adding provenance does not make a manual memory or existing document
depend solely on this conversational evidence. A forgotten fact is not identically reacquired from
a late revision of the same round.

Sources: [acquired evidence](../../../project/decisions/0169-conversation-memory-acquired-evidence.md),
[extraction and revalidation](../../../back/app/dream/tests/test_conversation_memory.py).

### Describing attachments with empty memory

Four independent **off-by-default** options in Preferences → Dream fill empty Memory companions
of active attachments:

| Option | Processing |
|---|---|
| Text and convertible documents | Extract text, textual PDF and supported DOCX/XLSX/PPTX/ODT/ODS/ODP, then summarise with Dream; long text is segmented and combined. |
| Non-convertible documents | Use the configured document model when extraction yields no useful text, such as scanned PDF. Convertible files use the previous option. |
| Images | Factual description using the configured vision model. |
| Video | Extract/transcribe audio, then summarise text; this does not analyse video frames. |

Each turn processes at most one attachment for the selected mechanism. Conversions are isolated
and bounded; required models must be configured. Unsupported/unusable files may remain undescribed.
Errors are recorded and recoverable without blocking other attachments. Acquired descriptions
create revisions and trigger semantic indexing. Existing text or text added during analysis is
preserved; removal or document-owner change blocks applying stale results. Receipts reuse prepared
descriptions without another model call; document rights govern companion access.

### Monitoring and recovery

Dream displays mechanism, subject, phase, coverage, cost, attempts and errors. Receipts support
search/filter, prepared-output inspection and Topic-decision inspection. They record prepared and
applied work for recovery without unnecessary model calls; visible monitoring pages receive updates.
**Tracking** opens by default with indicators and activity; **History** groups operations and
filters. **Preferences → Files** selects an agent and lets users start a file traversal, inspect coverage,
cancel it or retry observation repairs.
Opening the page does not wake background work. Deterministic document repair is hidden from
inference monitoring, while attachment analyses have separate entries.

Memory owns structural repair; Dream supplies receipted/recoverable maintenance which rereads
current sources and preserves manual edges and acquired text. No fictitious AI reasoning is added;
high-volume mechanical findings do not inflate inference gauges. Memory background computations
are isolated from interactive processing. Opportunistic Dream promises no repair deadline.

### Procedural learning

Each agent has a retrospective Goal under **Goals → Self-learning**. It runs weekly by default. Set a cadence in days, weeks, months or years. **Pause all** suspends new cycles in the selected tab. Running cycles can finish.

The retrospective reviews work outcomes for the period, records missing access and can create or revise a personal procedure. Inspect its evidence and score under **Personal skills**. By default, three distinct work items and a score of 0.75 make a candidate eligible within the active learned-skill cap. Revisions respect manual edits and explicit deactivation. [Manage personal skills](../user/skills.md)

Sources: [Dream flow](../architecture/flows/dream.md), [registry](../../../back/app/dream/registry.py),
[attachment processing](../../../back/app/dream/attachment_processing.py),
[attachment recovery tests](../../../back/app/memory/tests/test_dream_attachments.py),
[settings tests](../../../front/browser-tests/dream-settings.spec.mjs),
[learning](../../../back/app/skill/learning_service.py), [monitoring API](../../../back/app/dream/router.py).


Additional references: [Dream mechanisms](../../../back/app/dream/).

<a id="skills"></a>
## 16. Skills library

A skill package contains `SKILL.md` and optional support files, scripts, templates and references.
Skills retain Markdown, distinct from document editorial HTML. Users can create/edit/read/delete
managed skills; import/export packages and download individual files; browse/read text and inspect
file counts/size; rescan directories to discover/restore skills or identify invalid packages;
distinguish protected system packages; create/rename/delete categories and assign skills; configure
global activation, category rules and per-agent exceptions; inspect the permission matrix/effective
state/affected agents; and project permitted skills into supporting harnesses.

Agents with the relevant Skills permissions use `skills_list`, `skill_read`, `galaris://skill/` and permitted
`file_*` operations. A new package starts with valid `SKILL.md`; revisions, system files and main-file
operations retain their protections. Procedures learned through retrospectives are personal packages with evidence
and scores, becoming usable when their state and thresholds permit.

The matrix presents **Global (all)**, **Category** and **This agent** with Active/Blocked controls.
Only the applicable rule is selected: agent skill override, then that agent's category rule,
then the global setting.
No selection in a column indicates inheritance or a rule overridden at another level; it does
not mean disabled.

### Personal skills and ownership

**Personal skills** gathers private agent packages, manually created or learned through retrospectives, separately
from the generic catalogue. It offers search, an owner filter, text-file/label editing, activation and
deletion with revision checks. Authorized humans can transfer a package between managed agents.
Global management can also make a generic package personal or release personal ownership;
conversions retain identity/files, reject collisions and preserve a recovery receipt.
Administration never makes another agent's personal package usable by its administrator.
See the [Skills guide](../user/skills.md).

The single **Skills** Service (`skills`) replaces `skill_management`, preserving connections and
settings. A human delegates its local `usage`, `personal`, `team` or `all` scope. `team` follows
the union of the agent's active teams; `all` permits generic catalogue management and conversions.
Files use `galaris://skill/`, with personal packages at
`galaris://skill/personnal/<agent>/<code>/`. Personal quotas are 100 packages and 200 MiB per
owner. System packages stay protected.

New Skills connections are active by default and use `personal` when no local scope is set:
agents manage their own packages without changing generic skills. Existing disabled connections
and explicit scopes are preserved.

**Disable for everyone**, requiring skill editing and global agent management, hides a generic
package, including system packages, despite category/agent exceptions. Files and assignments are
retained for reactivation. Administrative MCP reads and management remain available under their
rights, with `administration=true` and `all` scope required to change generic activation.

### Applying changes at the next execution

Before each new work item, Galaris compares authorised skills/files with the selected managed harness's
last successful projection. Edits, imports, categories, permissions, support files and learned skills
are included without browser refresh; successive changes coalesce until the next execution.
Refresh commands persist a request rather than restart a harness beneath active work or provision
an absent runtime. Status distinguishes pending, current, error and not applicable. Interrupted or
failed copying blocks driver startup with stale skills and remains retryable. Changes during copying
trigger rechecking; continual changes can fail preparation.

Active executions retain loaded context. Checkpoint recovery also retains the skills/credentials
of the remote operation being reconciled, leaving updates for the next new execution. The internal
harness reloads capabilities normally; a network harness without projection retains bounded
`SKILL.md` injection. Availability does not guarantee the model consults a skill.

System skills `galaris-knowledge` and `galaris-lab` support product documentation and experiments.
Both are globally off by default and individually granted when the initial Galaris assistant is
created. Documentation access alone does not assign them to other agents. Updates preserve saved
assignments/revocations, and administrators can change permissions. Assignment does not replace Service
permissions, particularly the Lab connection, which remains inactive by default.

The `galaris-plugin-development` system skill guides plugin authoring and qualification.
The Galaris assistant receives it by default at creation or on upgrade if no assignment exists.
Source, signing and administration access follow their own authorizations.
[Plugin authoring guide](../dev/plugin-authoring.md)

A **Galaris** category initially groups system `galaris` and `galaris-*` skills without a category,
preserving custom classifications. Descriptions and classification/permission controls remain
usable in narrow desktop panels.

Sources: [API](../../../back/app/skill/router.py), [schemas](../../../back/app/skill/schemas.py),
[library](../../../back/app/skill/), [synchronisation](../../../back/app/harnesses/skill_sync.py),
[synchronisation tests](../../../back/app/harnesses/tests/test_skill_sync.py).

<a id="outils"></a>
## 17. Services, connections and the MCP server

### Catalogue and configuration

In development, **Developers → Tool inventory** (`/tool-inventory`) lets you search by tool or Service name. Each row describes the operation and its availability in conversation. Inspect connection parameters, defaults and supported scopes before checking the agent’s effective permissions. [Navigation](../user/navigation.md)

**Custom Services**, initially selected, is separate from **Galaris internal Services**. Connection
and authorisation selectors retain this origin, including when opening the Connections
catalogue with a restricted role; using a dedicated bridge does not make a
user-created Service internal. Creating a custom Service requires at least one active capability.

Deleting it through the interface previews dependent connections, settings, permissions,
approvals and affected business references. Human confirmation permits transactional deletion;
a stale impact preview is rejected and refreshed. Independent resources and external data
remain. This cascade is separate from Services MCP, which refuses deletion while dependencies exist.

A Service can expose MCP functions, file services, messaging and a listener. It includes parameter
schemas and may define a work item template populated from incoming-event variables. Users can browse
built-in/added Services and search functions/descriptions; open substantive role/capability/example/
limitation descriptions (no empty description links); and create/edit/delete/import/export eligible
definitions. Remote MCP supports HTTP/SSE and command-based stdio. Configuration includes URL,
command, arguments, environment, headers, timeout and bearer/custom-header/basic authentication
according to transport. Pre-save testing reports DNS, TCP, TLS, authentication, protocol, discovery
and detected functions. Conversation eligibility adds to agent connections/permissions, except
mandatory system services.

Text search also filters the catalogue by localized name, code and description, ignoring case
and accents. Clearing the search restores the list; an empty match has a dedicated message.

### Portable Service catalogue

Service cards show icons, descriptions, capabilities and connection counts. **New Service**
opens a catalogue of Qonto, Nextcloud, GitLab, Matrix, n8n, Redmine and Telegram templates.
**Configure a copy** uses the standard editor and creates a local definition only when saved;
it activates no connection and grants no rights. Several protocols can share one Service.

GitHub refresh replaces the cached catalogue atomically, preserving the previous catalogue
after failure and leaving installed Services unchanged. Offline use retains bundled templates.
YAML import/export includes the embedded icon without connection secrets. Legacy Mail and
Calendar connections migrate to custom provider Services, preserving parameters and history.

Sources: [catalogue contract](../dev/service-catalog.md),
[catalogue guarantees](../../../back/app/services/tests/test_service_catalog.py).

### Eight mandatory system services

**Galaris (`galaris`), Chat (`chat`), Documents (`document`), Memory (`memory`), File sharing
(`file_sharing`), Agenda (`calendar`), Contact (`contact`) and work items (`work`)** belong to every agent. `can_disable=false` is a software property, not a user
setting. DbAdmin creates or reactivates system connections. Definitions and
connections stay protected; humans can configure functions with the same **Active**, **Blocked**,
**On request** modes and inheritance as other Services. Historical ignored system restrictions are
archived during migration. Mandatory activation never bypasses business ACLs or harness/context limits.

Work items owns `work_*`, Processes owns `process_*`, and Documents owns
`document_show`. Availability depends on context. For example, `work_run` can also delegate a child work item during execution.
Chat also owns `chat_round_get` and `voice_turn_get`. Galaris owns `llm_call`
and `llm_calls`. Each inspection rechecks the function grant and Services scope even if discovery preceded
revocation. Synchronisation fills missing standard descriptions, updates recognised old defaults
and preserves custom descriptions.

### Optional connections and shared settings

For optional Services, users can add/activate/edit/delete agent connections, fill parameters individually
or in bulk, centralise global values with per-connection overrides unless enforced, discover/toggle
individual functions and global function rules, refresh catalogues/connections and synchronise
missing built-ins. Secrets are encrypted and masked. Per-agent diagnostics show native/external/mixed
origins, availability and discovery errors.
Function modes resolve connection override, global state, then software default; **Inherit**
removes an override. Parameter labels, descriptions and fixed choices appear consistently in
connections, global settings and MCP tests. Values outside a choice list are rejected and YAML
import/export preserves this metadata.

Connection forms display inherited global values when the reader also has Service viewing or
editing rights. Connection-only access does not reveal those values; secrets and transport
configuration remain protected. A failed catalogue refresh keeps the connection list and
diagnostic available, with retry without recreating the connection.

The **Authorizations** matrix presents Enabled/Disabled/Ask under **Global (all)** and **This connection**.
Only the rule applicable to the selected agent is highlighted. Selecting a global mode saves
that rule and atomically clears this connection's override; other agents' overrides remain.
Saving a rule requires no new remote MCP discovery. Function policies also apply to mandatory
system services, whose definitions and connections remain protected.

Browser and Multimedia connections start active. Galaris defines which tools
from its built-in Services are available in conversation. Custom Services, including Mail,
require opt-in per tool under **Conversation tools** on the Service card. Multimedia still needs compatible profile resources.

### REST APIs and MCP OAuth authentication

A configurable Service can expose **MCP and REST** together. Its REST tab configures base URL,
none/Bearer/header/Basic/query authentication, extra headers, timeout and response-size limit.
Credentials reference connection parameter names with global inheritance, overrides, encryption
and masking; no OpenAPI catalogue is required. The agent calls `rest_request` with the exact `service_code` and a path relative to the configured base URL. If multiple mailboxes share the Service, `account_email` selects the account. The function defaults to **On request** and must also be enabled for conversation use in Chat. The remote account’s rights apply to each request. HTTP errors retain their status. After a write loses its connection, check the remote result before retrying.

In a saved Service’s **REST** tab, **Generate a skill** assigns the Galaris agent a work item to research the API and draft examples. Track the work item, review the generic skill in the library and assign it to the relevant agents. [Use a REST Service](../user/services.md)

After you select **OAuth 2.0** as the Service authentication method, MCP **HTTP/SSE** connections offer **Connect account** with OAuth discovery: direct Galaris callback,
known client, public CIMD metadata or dynamic DCR registration. Device flow is attempted when direct
preparation is refused and supported; a local relay is a last resort. Pre-registered application
credentials can be supplied when automatic registration is unavailable. PKCE S256 remains required;
single-use callbacks check initiating identity, connection and expiry. HTTPS is required except
on localhost.

Tokens/secrets remain encrypted server-side and excluded from readable settings/YAML exports.
Refresh uses an available refresh token; revoked/nonrenewable access requires reconnection.
**Disconnect account** removes local tokens and pending requests. Grants belong to the agent
connection and invalidate when target/configuration changes; late callbacks cannot restore withdrawn
access. Diagnostics expose HTTP/OAuth codes without secrets. This flow covers neither stdio nor
REST and does not change Galaris function permissions.

Sources: [REST/OAuth journey](../admin/service-administration.md),
[OAuth contracts](../../../back/app/connection/tests/test_mcp_oauth.py).

### Delegating Service configuration

The **management scope** (`services.management_scope`) is local to each administrative connection:
`usage` grants no administration, `personal` covers the agent's resources, `team` the union of
its active teams and `all` the global scope. The choices and default depend on the Service.
Each call rechecks connection, scope, function permission and membership. Only an authorised
human can change the local delegation. Agent offers `usage`, `team`, `all`, also
intersects the human manager's rights and scope, and prohibits self-administration.

**Services** provides 23 functions to inspect/create/update/delete custom Services, configure shared
values and connections, set permissions and refresh catalogues. `personal` and `team` limit
management to relevant connections; global definitions, values and permissions require `all`.
Services does not inherit Agent's human scope. Built-in Services
stay protected and only humans assign administrative capabilities.

A human prepares an HTTP/SSE candidate with credentials in **Test connection**, then shares its
temporary agent-bound reference. Testing discovers functions without executing them; explicit
creation after success adopts the candidate. Secrets remain server-side and new connections start
inactive. Services cannot configure or execute `stdio`; existing definitions are redacted with
read-only settings. Mutations require `expected_version`; batches are atomic and direct dependencies
block deletion without a cascade. Conflicts require rereading and reconciliation.

Catalogue refresh runs directly with a 20-second budget and no technical Process. Results for
completed agents are retained; partial results identify connections to refresh without replaying the saved mutation.
Incomplete catalogues never trigger pruning.

Sources: [Services journey](../admin/service-administration.md),
[local scopes](../../../back/app/services/tests/test_management_scopes.py),
[delegation, secrets and conflicts](../../../back/app/services/tests/test_service_admin.py).

### Authorising an action or remembering consent

Sensitive functions default to **On request**. The manager inspects exact arguments in a localised
request and authorises or refuses the action. When available, **Always allow this function** makes
only that function Active on that connection for future arguments too. Managed external harness
actions can offer **Always allow this action type**, scoped to agent, harness, exact action name
and configuration fingerprint. The internal harness retains MCP authorisations. Manager changes
or revocation invalidate affected grants before execution. There is no global automatic approval
mode. Rights and resource preconditions remain checked: a changed
source invalidates the original operation even after permanent consent.

**Always forbid** also stores a refusal for that connection's function or the harness action type.
Permanent refusal blocks future starts, including previously approved ones; already running actions
may finish. Network decisions can cover an origin or all sites within the scope requiring consent;
filters and local-network policy retain priority. Configuration blocks create no false approval wait.

**Permissions** also handles requests without an available private channel. Expired, duplicate or
configuration-invalidated answers do not dispatch another operation. Unknown external outcomes require reconciliation.

The **Supervise → Permissions** dashboard (`/permissions`) selects an agent and gathers pending
requests, connection activation, functions/prompts, harness decisions, contacts and network rules.
Search and Allowed/Forbidden/On request/Pending counters filter the whole page. **Custom settings**
isolates local exceptions; a disabled connection counts once without its functions. Local and
effective rules stay distinct: **On request** requires consent and **Inherit** restores defaults.
Stored approvals and refusals can be changed or removed without replaying blocked actions.
Disabled connections remain available. Technical configuration, skills and resource rights retain
their own screens. An unavailable external catalogue preserves its known rules.

Sources: [requests and preconditions](../../../back/app/services/tests/test_action_authorizations.py),
[permissions](../admin/service-administration.md).

### Service arguments and correction advice

If a model adds an unknown key to a closed input schema, the MCP boundary removes it before
validation and authorization for native functions and external proxies. The result preserves
its output and adds a `galaris.tool-arguments/v1` warning listing ignored, available and required
parameter names, without ignored values. The internal harness also delivers this warning to
the model and retains it in its checkpoint, allowing replay without a new effect.

Only top-level parameters are normalized. Nested objects, open dictionaries, pattern-allowed
keys and composed or referenced schemas retain their usual validation. Missing required
parameters and invalid values remain rejections. Consent covers the arguments actually executed;
rights, revocation, credentials and preconditions remain checked.

Sources: [contract and limits](../../../project/decisions/0164-tolerant-tool-arguments.md),
[normalization](../../../back/app/services/tool_arguments.py),
[schema guarantees](../../../back/app/services/tests/test_tool_arguments.py),
[warning and replay](../../../back/app/harness/tests/test_execution_evidence.py).

### On-demand loading

Agents receive a permission/connection-filtered catalogue. On-demand discovery loads relevant
capabilities instead of injecting every detailed schema. Service search can use semantic indexing with
lexical fallback. Filtering precedes selection; indexes grant no rights. Invocation and deferred
supervisory execution recheck restrictions. `services_list` distinguishes current-run functions from
those requiring a new context. Reactivation permits a previously loaded function without silently
adding other functions to an active run. The Planner retains allowed names; assigned Processes
appear as business capabilities with input contracts, not invented tools.

### MCP access for external clients

An agent's unified Streamable HTTP MCP server combines native and connected functions under its
identity. The UI supplies URL/client configuration and named per-client tokens with activation and
revocation. Secrets appear at creation and are subsequently masked. External clients receive only
the agent's permitted scope, not implicit global administration.

Agent, Services, Lab, Goals, Skills, Topics and Processes expose specialised functions. Lab is initially inactive; its functions are inventoried below.

### Installed product documentation for agents

When the embedding provider is busy or fails, indexing backs off progressively, up to ten minutes,
and retains completed batches. New passages remain available to text search; interactive searches
need not wait for semantic indexing to catch up.

Authorised agents can explain the installed Galaris version without changing personality or mission.
A shared index covers user/admin/developer guides, navigation/architecture maps, decisions and plans.
`documentation_catalog` exposes version, languages, domains and entry points and controls access to
`galaris://documentation/`. `documentation_search` accepts question, language/domain/source-kind/path
filters and returns titles, sections, excerpts, URIs, status and fingerprints. `file_list`, `file_info`
and `file_read` browse/read permitted Markdown/JSON/HTML sources; they are read-only and specialised
search uses `documentation_search`. Long reads use zero-based Unicode-character offsets; listing
cursors are invalidated when the corpus changes.

Text/exact search needs no embedding model. A configured model progressively adds hybrid search;
missing models, errors or incomplete indexes are reported while text search remains available.
Access in Chat and work items requires the relevant Galaris documentation function permissions.
`galaris-knowledge` additionally requires `documentation_catalog` and skill/category permissions.
It can guide section → screen → tab → action from documented journeys/menus without presuming
user rights.

Execution-inspection tools are disabled by default. Revoking `documentation_catalog` blocks
reading, metadata and copying known URIs. Revoking only search
leaves permitted reads. Documentation grants no mutation, reveals no actual account configuration,
and distinguishes implemented behaviour from plans; current guides outrank historical intentions
and results preserve provenance.

The corpus ships in images and refreshes on update; development sources can refresh without restart.
Fingerprints identify sources even without a build reference. Existing chat answers are not
rewritten; new reads use refreshed sources.

Sources: [Service schemas](../../../back/app/services/schemas.py), [API](../../../back/app/services/router.py),
[connections](../../../back/app/connection/router.py), [MCP](../../../back/app/mcp/router.py),
[mandatory Services](../../../back/app/services/mandatory_services.py),
[product knowledge setup](../admin/product-knowledge.md),
[documentation contracts](../../../back/app/documentation/contracts.py),
[access/search tests](../../../back/app/documentation/tests/test_documentation.py).


Additional references: [Mandatory system services](../../../project/decisions/0105-mandatory-system-tools.md),
[Lab capabilities](#lab),
[MCP inventory](#mcp).

<a id="fichiers"></a>
## 18. Files and resources

### Stable resource identities

The file facade uses common operations across services. A URI identifies the object and the provider
controlling access; a display name is not its identity.

| URI/family | Resources |
|---|---|
| `file://<uuid>` | Independent internal files and accessible attachments, with immutable bytes and one official name. |
| `console://` | Active agent console home; advertised only when that console exists. |
| `document://` | Common library, including Text, Data and Mind Map documents. Folders at `document://folders/` and attachments at `document://<uuid>/attachments/` retain document access checks. |
| `data://` | JSON Data documents, with the common Document rights and revision contracts. |
| `memory://` | Authorised knowledge search/read. |
| `galaris://` | Exposed projections of work items, text rounds, voice turns, Goals, cycles and Processes. |
| `galaris://skill/` | Managed skill files with the specialised connection active. |
| `galaris://agent/<id>` | Permitted current agent profile, including editorial identity/mission; directory supplies the integer ID. |
| `galaris://code/<uuid>` | SSH Git repository reference; opens its current checkout under independent access rights. |
| `galaris://contact/<uuid>` | Private agent contact; current JSON reads and conditional name/coordinate edits using `expected_etag`. |
| `galaris://processes/runs/<uuid>` | Authorised native run snapshot; `data` and `attachments/` subresources follow Process/profile rules. |
| `galaris://documentation/` | Installed read-only corpus under Admin and `documentation_catalog`. |
| Connected file Service URI | Provider files/collections, such as Nextcloud or Samba / SMB 2–3; the exact Service code is the scheme. |
| Messenger attachment URI | Original Service/room retained; conversation access governs reads. |
| `mail://` | IMAP folders, messages and attachments; read/copy without generic mutation, with separate human consultation and agent processing rules. |
| Public HTTPS | Bounded web reads/transfers under provider controls. |

### Agent file explorer

**Documents** groups documents in a folder hierarchy, with unfiled documents at the root
and only direct children within each folder. There is no separate Data location; `data://` URIs
remain usable. Folder names supply breadcrumbs, including direct links. Documents may appear in
several classifications with a stable URI. Access to a descendant makes its ancestors visible.

Under **Galaris**, Goals opens an objective's dialog; cycles remain available from that Goal,
without separate Files listings/search. Skills opens a dialog with `SKILL.md` first, grouping
generic packages by category and personal ones by agent. Contacts opens the authorised read/edit
form. work items, rounds, voice turns and runs show creation dates where available. The common resource
picker supports multiple selection, removal of selected items and full-screen previews without
changing selection.

**Knowledge → Files** selects a managed agent and browses its virtual filesystem through roots,
directories, breadcrumbs, parent navigation, grids and thumbnails. Infinite loading retains existing
items on retry; Refresh rereads the directory. Switching agent removes previous files and closes
previews. On mobile, **Show locations** opens the tree. Hidden entries are omitted; providers without
root listings/continuation report that limit. Documents, work items, Datasets and exchanges open their
business view; other files open a viewer or download without persistent copying or additional rights.

The **`file://`** root combines independently owned internal files and readable attachments once
per identity, checking owner or retaining-domain rights. Console appears only with an active
connection and stays within the SSH home. **Rename** changes an authorised internal file/attachment's
complete name before/after sending, from Chat, Documents, Process or Files. Every view, preview
and download reads the same registry name; UUID, URI, bytes and references remain stable. External
references do not expose this internal-registry mutation.

Sources: [Files journey](../user/files.md), [internal registry](../dev/file-storage.md).

Right-click, **Shift+F10** and **⋮** menus also rename/delete external files and directories where
provider capabilities and rights allow, including Console, Nextcloud and Samba. Roots stay
protected and renaming never overwrites an existing target. Confirmed directory deletion
includes its contents and returns to the parent where necessary. Only independent internal
files can be deleted from `file://`; attachments keep their domain's deletion rules. After an
error, refresh to inspect what remains before retrying.

Source: [file rights and mutations](../../../back/app/file_share/tests/test_browser_mutations.py).

### Resource reads and mutations

`file_schemes` discovers capabilities. Services list collections and metadata (size/type/name/capabilities),
search names/content including hybrid Memory search, page text with a cursor or read bounded binary,
create text/binary files, replace/append/edit ranges, copy across providers, rename/move/delete where
supported, preserve source names into target collections with explicit overwrite, add/delete document
attachments with edit rights, and export business projections into writable providers.

HTML pages/offsets address complete blocks; edits require the previously read revision. Dataset
reads paginate by character; edits use real JSON lines and validate the whole result. `file_append` concatenates text under
that validation; application collection insertion uses the Dataset SDK. `file_create(path="data://",
content=..., name=...)` creates a Dataset and requires complete JSON in `content`. HTML Documents
are created separately at `document://`. Other formats
and units depend on providers. Business snapshots are read-only and use business commands for
mutation. Memory/document removal uses business forgetting, not a bypass through `file_delete`.

`file_rename` changes Text/Data titles at a stable URI using `expected_lock_version` from `file_info`,
preserving body, content versions, attachments and rights. Contacts are a governed exception to
read-only business projections: allowed fields can be edited with `expected_etag`, only by the owning agent.

On `document://`, `file_search(mode="name")` searches titles and filenames with pagination and ACLs,
returning compact metadata without body passages or loading the embedding model. Text and semantic
modes retain content search; `memory://` retains hybrid recall in every mode.

Exact documentary file URIs also support [RAG passage retrieval](#document-rag)
in text and semantic modes. Collection-search semantics and provider permissions remain unchanged.

### Convert a resource to PDF or a page to an image

A conversion request in Chat runs in a work item with access to the relevant tool.

`file_to_pdf` converts supported images, Office/OpenDocument, RTF, HTML, SVG, Markdown and
text resources into a validated PDF. Existing PDFs are validated and copied without
re-encoding. It uses an authorized source URI and explicit writable destination without
overwriting, AI inference or Console. Results expose URI, page count and warnings. HTML
runs no scripts or external resources; spreadsheets retain their printable layout. Limits
include 64 MB input/output, 8 MB text, 100 images/frames and 2,000 pages.

`image_from_pdf` renders a physical page, numbered from 1, as PNG without inference or OCR.
The source is limited to 64 MB; output retains the whole page at up to 144 dpi and 3,000 pixels
on the longest side, with dimensions and page count. These conversions can satisfy a Process
input MIME without manual handling. Ambiguous page selection requires clarification.
Converters run with isolation and limits; cancellation drains them before temporary cleanup.

Sources: [resource conversion and rights](../architecture/flows/media-resources.md),
[PDF conversion](../../../back/app/file_share/mcp.py), [PDF page rendering](../../../back/app/image/mcp.py).

### Samba and Windows shares

The **Samba / SMB 2–3** bridge exposes a server, share or subdirectory without mounting a disk.
A file-sharing Service sets `base_url` to `smb://server[/share[/directory]]`; its connection holds
login, password and optional SMB 3 encryption. The backend must reach the server, usually on TCP 445.
Agents use the Service's exact scheme and generic `file_*` functions without receiving the SMB address
or credentials. Signing is required; the remote account's permissions apply to every access.

A server root enumerates accessible disk shares through authenticated SRVSVC; servers without it
need an explicit share root. The bridge provides paginated lists, name/small UTF-8 text search,
bounded reads, file creation, replacement, append, editing, copy, move and deletion. Standard
indexing can be excluded, limited to known URIs or recursive. Edits check `etag` under a lock;
conflicts require rereading. Cross-share moves copy then delete with a version precondition,
reporting refused deletion. Interrupted replacement may leave partial content; mutations are never
automatically replayed.

Shares and directories cannot be moved or deleted through this bridge. DFS, reparse points, SMB 1,
guest access, Kerberos and public links are unsupported. Lists allow 500 results per page and
10,000 entries per directory. Grav has been removed from available services; old Grav configurations
are rejected as unknown services.

Sources: [Samba journey](../user/samba.md), [bridge contracts](../../../back/bridge/samba/file_share.py),
[access and version guarantees](../../../back/bridge/samba/tests/test_file_share.py).

### Private file catalogue and durable indexing

**File indexing** selects Disabled, **Known files only** (the compatible-provider default), or
recursive discovery where supported. Global values, connection overrides and enforced values follow
ordinary Service parameters. Nextcloud supports discovery; Console and AFFiNE use known URIs;
Mail indexes authorized `INBOX` messages and their attachments after reading, in known-files mode.
Messenger attachments enter the catalogue on receipt or history import.

Authorised listing and search immediately project observed files/directories as private Memory
records searchable by name, URI and metadata. Dream discovers one direct directory page per turn,
up to 500 entries, without an LLM, using durable traversal state, receipts and recovery. Rescans
default to Monday midnight in `TZ`, with daily/off choices; missed schedules catch up without
duplicating active traversals. Known URIs are checked without exploring their provider.

Dream hashes **all file bytes with SHA-256**, independently of the 32 MiB analysis ceiling.
Identical copies owned by one agent share a record, descriptions and locations across storage and
messaging. Personal titles, notes, relationships and sources survive. A modified copy moves to
another record; losing one location does not remove the others. Identity stays isolated by agent
and every access checks its source. Technical metadata is separate from descriptive content.

Disabling or reconfiguring a connection removes its stale search projections. Only complete lists
and proven deletions establish removal; inaccessible sources and incomplete pages do not justify
erasure. Observation repairs never replay the external operation. **Preferences → Files** starts an
eligible traversal, reports partial coverage, supports cancellation and retries repairs; terminal
diagnostics remain for 30 days. Dream media options enrich descriptions while retaining personal
notes; directories do not receive automatic summaries.

Indexing has independent viewing and control rights without requiring Dream or file-explorer
access.

Sources: [configuration and journey](../admin/service-administration.md),
[catalogue, coverage and rights](../../../back/app/memory/tests/test_file_catalogue.py),
[copy identity](../../../back/app/memory/tests/test_file_identity.py).

### Transfers and materialisation

Image, transcription and messaging tools receive source URIs directly. Galaris transfers/materialises
within size/time limits and cleans up. Server temporary paths required by libraries are neither
persistent resources nor paths given to the agent; large files are not injected into every model
message. Persistent copies require a work purpose. Without an active console, an agent uses available
service URIs and has no implicit fallback directory.

For staged copies, source-download rejection happens before upload and can be reported as an effect-free
rejection so the agent corrects the source. After upload begins, or during direct transfer, failure
can leave an unknown outcome that forbids blind replay. Both paths clean temporary files. SFTP creates
missing parents after path resolution, confined to the home; losing a response after rename publication
still leaves an uncertain outcome.

When configured through a connected Service, the **AFFiNE** file transport reads metadata, downloads
and copies workspace blobs, and uploads files. References use the Service code, workspace and blob key,
including exported `blob/` or `blobs/` prefixes. Remote headers supply MIME type/size; copying may add
an extension to the name without changing the source URI. Access refusals and download limits remain
enforced. An application HTML shell returned instead of a blob is rejected; genuine HTML attachments
remain readable. This is not general AFFiNE page synchronisation.

Sources: [AFFiNE transport](../../../back/app/file_share/bridges.py),
[read/copy guarantees](../../../back/app/file_share/tests/test_affine_blobs.py).

Nextcloud uses version preconditions for replacement and deletion and rejects implicit overwrites.
A source changed during a cross-provider move is not deleted; the result reports copy-only success.
Generic operations cannot delete or move Nextcloud directories. See
[Nextcloud guarantees](../architecture/flows/media-resources.md).

### Previews and viewers

Source files, including shebang scripts, remain inert bytes: highlighting/copy/download never
execute them. Their transport forces text/download, `nosniff` and script-free policies. HTML/SVG
retain isolated viewers. Internal, Console, Samba, WebDAV/Nextcloud and AFFiNE videos support
**HTTP byte ranges** for progressive playback/seeking without full downloads or downloaded-preview
size limits. Public HTTPS supports this with known size; servers ignoring ranges may require
rereading preceding bytes. Browser codecs, provider limits and resource permissions still apply.

Shared viewers cover images, PDF, audio, video, HTML, Markdown, code, text and 3D, with available
playback/zoom and original download. Unsupported formats remain downloadable. Attached interactive
HTML opens separately in isolation; native document applications render in their editor with their
own isolation. Markdown is recognised by extension/MIME and renders headings/lists/tables/code
without executing embedded scripts. Source/text preserves indentation in read-only highlighted
views with copy/original-byte download. Full-screen, close/reopen and context changes reject stale
loads.

3D previews support GLB, standalone glTF, OBJ, STL and PLY with rotation, pan, zoom, recentering and
full screen via mouse, keyboard or touch. Thumbnails are on demand and graphics resources are
released after use. Limits: 32 MB and two million vertices per preview; no animation playback,
external glTF dependencies, STEP/IFC/FBX or CAD replacement. Meshopt is supported; Draco/KTX2 are not.

Office documents and spreadsheets can receive a first-printed-page thumbnail without AI analysis,
OCR or full-content extraction. They remain **download-only with no full-screen viewer**.
Audio has an inline player and SVG thumbnails use vector rendering. Dream prepares supported
thumbnails and openings reuse the authorised derivative. Server thumbnails use **lossless WebP**,
within **320 × 320 pixels**, preserving proportions and transparency in durable sharded storage.
Indexed files retain versioned derivatives; documents keep one current thumbnail. Missing thumbnails
never block opening or downloading.

Sources: [file tools](../../../back/app/file_share/mcp.py),
[resource flow](../architecture/flows/media-resources.md), [3D previews](../components/resource-previews.md),
[viewers](../../../front/core/util/resourceViewer.ts).

<a id="web"></a>
## 19. Web search and browser

### Search

`search_web` uses the installation's SearXNG metasearch service, with configurable language/timeout.
It supplies search results rather than interactive page reading. Partial results remain usable when
an engine fails or an entry is unreadable, with degraded coverage reported. Timeout, HTTP refusal
and invalid responses are distinct from a successful empty search. Network waits are cancellable
and do not block other conversations. Base Compose mounts SearXNG configuration in development and
production. The service version is pinned in `compose.yaml`; `make update` pulls infrastructure
images before rebuilding and restarting in both environments.

### Interactive browsing

Interactive browsing uses a Chromium sidecar with temporary isolated contexts per agent/Work:
open HTTP(S) URLs and choose mobile/desktop viewport; navigate/back/close; read paginated accessible
content with stable element references; click, replace field content, submit, press keys/shortcuts
and scroll; capture full-page JPEG/PNG with bounded vertical slicing; inspect real dimensions and
capture limits. Image blocks can render without local storage; an active console enables contracted
saving. Reachable development services can include Docker, LAN and the host when connection
configuration and network permissions allow access.

**Local networking is blocked by default**. Enabling it on a connection permits a permission
request; destination/domain/port/network filters retain priority. New installations use **Public sites
allowed** (`public_access_mode=allow`): public HTTP methods and WebSocket require no per-site
consent, create no remembered grant and open no local network. Existing installations retain their
choice; a previously absent parameter becomes `ask` on upgrade. In **Per-site approval** (`ask`),
public GETs pass under default settings, while POST, PUT, PATCH, DELETE and WebSocket require consent.
Grants and refusals are
remembered per agent, access type and origin (scheme/domain/port). The action must be retried after
the answer. **Always allow all websites** stores agent-wide consent for future domains, schemes,
ports and paths, configured methods and WebSocket. Filters, explicit denials and separate local-network
permissions retain priority. Deleting the grant restores requests in `ask` mode; older site-only
grants retain their original scope. Mode `allow` does not override explicit denials; returning
to `ask` creates no implicit grant. Forms are not automatically resubmitted. **Monitor → Remembered permissions** lists
questions and decisions, filters by agent/answer and deletes choices to prompt again, under
connection privileges and the managed-agent scope.

Browser preferences control inactivity expiry, capacity, action timeout, viewport and read/capture
limits. Running or accepted actions protect their session from expiry; reducing capacity does not
destroy existing sessions. Expired sessions return an explicit error without replaying the action.
Sessions are not persistent personal browser profiles, and Chromium presence does not imply an
arbitrary automation API beyond the exposed actions.

Sources: [browser tools](../../../back/app/browser/mcp.py),
[browser flow](../architecture/flows/browser.md), [search](../../../back/app/services/mcp.py).

<a id="console"></a>
## 20. Console, Linux environment and source code

Console supplies computation/files through SSH/SFTP, using the bundled Debian executor or an external
machine. Creating an internal-harness agent provisions its account and activates the connection after
SSH/SFTP verification. If unavailable, the agent still exists with an inactive connection and an
administrator can retry. Existing connections—including inactive/external ones—are preserved; other
harnesses do not automatically receive SSH Console.

### Configuration and administration

Configuration covers host, port, dedicated user, private key/passphrase, pinned host key and timeouts.
Administrators can scan host keys, generate connection keys, test SSH/SFTP/home, explicitly provision
an embedded account whose login follows agent code, inspect/manage executor availability and use an
authorised UI terminal. A successful test permits installing/upgrading `galaris-exec` on a compatible
external target without root; the target needs Bash and Python 3.11+. Embedded homes/repositories
persist in the installation data volume; public keys and administration are outside writable agent
homes. External machines use the same driver logic.

### Short and long commands

| Function | Capability |
|---|---|
| `console_exec` | Run in the authorised home and wait for stdout, stderr and status. |
| `console_start` | Start a durable `galaris-exec` run. |
| `console_poll` | Read bounded new output from a cursor. |
| `console_write` | Write stdin. |
| `console_stop` | Stop the run's process group. |
| `console_status` | Inspect connection and advanced-mode support. |

Durable commands need the helper. `console://` and `file_*` are confined to the home; terminal access
is not Galaris-host administrator access.

### Receipts and recovery after a lost response

Helper v2 persists receipts for operation identities chosen
before sending. After a lost response, recovery queries the same server/operation instead of rerunning.
Detection favours v2 over a user-installed v1; the UI offers upgrade even when old helpers report
advanced mode, then verifies `operation_recovery_available`.

A `running` receipt confirms `console_start` admission, not completion of interrupted `console_exec`.
Long builds/tests use start/poll with the same ID. Without a receipt or replay policy, the outcome
remains blocked; upgrading cannot reconstruct old missing receipts.

Sources: [Console](../../../back/app/console/), [embedded executor](../components/ssh-executor.md),
[terminal](../../../front/app/console/).

### Git repositories and VS Code in Chat

Repositories also open from **Files → Galaris → Code repositories** in the full-screen editor,
with `CODE_ACCESS` and repository rights. In Console, a Git checkout/worktree's context menu,
or the background of its open directory, offers **Open in code editor** without creating a chat.
Closing and reopening retains unsaved files in the browser.

**Source code**, below Documents in Chat, retrieves repositories presented with `chat_repository_show`
and discovers SSH-home checkouts for owners of an active Console. Discovery recognises repositories/
worktrees, ignores symlinks and hidden/technical directories and flags partial results under depth,
count/time bounds. Clicking rechecks checkout/rights and links it to the discussion. A `console://`
folder card can open its repository; non-Git folders/unavailable editors produce explicit errors.

The workspace embeds **code-server / VS Code OSS** on Galaris's origin, alternating with Documents.
It opens the agent's real checkout and uncommitted changes, providing explorer, diffs, extensions and
native Git branches, staging, commit, fetch, pull, push and rebase according to permissions. The
isolated terminal reuses authorised Git identity and forge keys from the agent's home. Read-only
sessions cannot write repository/Git metadata and receive neither forge keys nor network access.
Workspace trust remains a native VS Code decision.

Repositories have **`galaris://code/<uuid>`** references and independent access rights; links, room
membership and agent management do not grant access. Humans also need `CODE_ACCESS`. Sessions check
identity, authority and checkout, expire and close revoked access. People and agents share files/
Git index with native save conflicts; unsaved buffers/cursors are not synchronised. Messages carry
the displayed repository URI and server-observed branch/HEAD, without file/selection context or
implicit approval to commit/push.

Hiding the editor, switching discussion or opening a Document preserves iframe/tabs in the browser
session. Errors preserve the window; **Retry** renews authorised access. Recovery windows retrieve
the profile and retain the previous window for copying drafts. Native profiles keep themes/settings
without automatic Galaris synchronisation. Sessions last at most 24 hours with a ten-minute idle
lease; active IDEs and stored profiles are bounded. Native Markdown preview has a Firefox limitation.

Console connections can **deploy the editor** after SSH checks; Galaris updates inspect/upgrade
managed editors on active connections, preserving repositories, profiles and grants. Open sessions
prevent replacement. Administrators can archive/restore profiles; upgrade failures retain redacted
diagnostics. Availability depends on the runtime installed on the bundled or external SSH Console.

Sources: [code journey](../user/code-editor.md), [administration](../admin/code-editor.md),
[contracts and rights](../../../back/app/code/tests/test_workspaces.py),
[code-server bridge](../../../back/bridge/code_server/).

<a id="medias"></a>
## 21. Images, audio, music and video

### Image generation, editing and understanding

If OpenRouter explicitly rejects a requested resolution, generation retries once with the provider's
default, retaining the model, framing and reference images. Results report actual dimensions;
requested dimensions remain a preference.

Agents generate with a configured image model, edit/compose using reference URIs, request preferred
dimensions (mapped to supported native sizes with actual dimensions retained), save into writable
providers and attach/deliver results. `image_read` uses the vision resource to describe/analyse images.
Calls, usage, qualified costs and errors are inspectable. Exact post-generation resizing/cropping is
not promised; editing/reference limits depend on the model. Sources may be Console, documents,
Messenger, Mail or web without an agent-prepared copy.

`image_read` persists its description before reporting success. For an active document attachment it
enriches the Memory companion's HTML with a revision and agent/Work provenance; identical descriptions
are idempotent and document rights are rechecked. Removed attachments retained only for history cannot
be enriched. Other URIs produce a stable private agent/URI memory, without sharing the source.
Storage failure fails the tool even when visual analysis succeeded.

### Transcription and long-content synthesis

`audio_transcribe` accepts audio/video resources and public YouTube URLs. Files have their useful
audio extracted and normalised with PyAV, limits checked and transcription performed with the
dedicated model. Long content is segmented; verbatim text is retained as a resource and hierarchical
synthesis avoids filling the executor context. YouTube uses available public manual/automatic
subtitles, not video download or fabricated transcription when subtitles are absent; the same long
synthesis can use that text. Separate meeting/video prompts cover segment, reduction and final
summary. Verbatim/summary URIs support rereading, report preparation and delivery.

The optional `minutes` argument selects the beginning: `2` for two minutes, `0.5` for thirty
seconds. Omit it or pass `None` for the entire source. Values must be finite and strictly
positive. Audio/video files are cropped before upload to the transcription model without
changing the original. For YouTube, selection follows caption start times; a caption spanning
the cutoff remains complete. Any summary covers only the retained portion.

### Sound and video understanding

Multimedia's `audio_listen` analyses sound, music, instruments, ambience or audible events from an URI
and question; `video_read` analyses video with an instruction. Dedicated profile models distinguish
these from speech transcription. Current materialisation is bounded to 32 MB/20 minutes. The internal
harness can also send current and retained-history attachments directly to compatible models, subject
to transport, rights and byte budgets. Specialised tools remain useful for explicit analysis, durable
transcription and unsupported native formats.

For `video_read`, optional `subtitles_uri` supplies an authorized SRT/WebVTT file; otherwise
Galaris tries embedded text subtitles, then the profile's speech-to-text model. The result
separates visual analysis from `transcript`, with timestamps, language, provenance and
coverage warnings. A bounded excerpt also reaches the video specialist. Burned-in captions
are not extracted through OCR. Without audio or after transcription failure, visual analysis
remains available with a warning; a supplied subtitle file's access denial is not bypassed.
Transcription calls retain their own LLM accounting.

### Long-running generation

| Function | Output | Integrated providers for this path |
|---|---|---|
| `sound_generate` | Sound effects | ElevenLabs, SunoAPI.org sound service |
| `music_generate` | Music | Eleven Music, Lyria through OpenRouter, SunoAPI.org |
| `video_generate` | Video | OpenRouter, Seedance through BytePlus LAS |

Each accepts instructions and a writable destination collection. Duration, lyrics, style, ratio or
resolution depend on the provider; unsupported options are rejected. Submission returns a durable
media generation, followed with `multimedia_get_run` independently of business processes, so
conversation can continue. Success requires files actually written to the destination;
final URIs link to the work item. Callbacks are authenticated and relevant provider APIs recheck status.
Invocation keys distinguish repeated requests from new variations; uncertain submissions are not
automatically repeated. Publication is currently bounded to four files of 100 MB each. Unknown
costs remain explicit.

Administrative APIs expose publication receipts and resolve uncertain delivery by attaching an
existing file whose bytes match retained output, or authorising another write after explicitly
establishing absence. Decision/evidence persist; this does not submit a new generation. Unexposed
provider features—some remixes, personas or composition plans—are outside this surface. Multimedia starts active by default, preserving explicit disablement. Functions
without a compatible resource remain absent from the agent catalogue.

Sources: [image](../../../back/app/image/mcp.py), [audio](../../../back/app/audio/mcp.py),
[Multimedia](../components/multimedia.md), [Multimedia tools](../../../back/app/multimedia/mcp.py),
[YouTube](../../../back/bridge/youtube/).

<a id="mail"></a>
## 22. Email

### Connecting and reading a mailbox

Mail uses encrypted IMAP/SMTP. Connections hold address/password; hosts, ports, security, timeouts
and limits can be global and locally overridden unless enforced. Authorised agents inspect status,
list folders, search with supported filters, read paginated messages, read/copy `mail://` attachments,
send with recipients/copies/attachments, reply/forward, change flags, move or trash messages.
Opaque references identify a message's mailbox and IMAP generation; changed mailbox identity rejects
old references rather than acting on another message.

### Automatic reception

Human consultation is available under **Files → Mail** with Files rights and `MAIL_ACCESS` or
`MAIL_EDIT`. It browses the IMAP hierarchy, including Sent, Archives and Trash, showing subject,
sender, date and read/unread state in batches of 50. The reader pages long messages, opens attachments
and downloads the original `.eml`. HTML is shown as text without remote images or execution.
Reading neither marks mail as read, creates a work item nor authorises agent processing; this browser
does not offer IMAP search or mutations.

**Always forbid mail processing** blocks `mail_process` on that connection for every sender,
without reading later bodies or creating work items. The decision can be changed or removed in Permissions,
independently of send authorisation.

The inbound journal initially retains headers only. `mail_process` controls processing before
body/attachment reading and Work admission: exact addresses in this agent's Contacts are
accepted by default; unknown senders need human consent. Explicit **On request** applies to
every sender; **Active** accepts all and **Blocked** rejects processing. Denial reads no
content and adds no contact. Only exact INBOX is eligible, excluding subfolders; searches
elsewhere create no reception. The [Mail journal](../user/work.md) separates **Reception**
and **Sending**, with decisions, errors and recovery. Processing consent never authorizes a reply.

Active connections poll INBOX every 10 minutes by default. First activation establishes a baseline
rather than importing all history as work items. New messages use a durable journal, deduplication and
cursor to create dedicated work items after processing authorization. IMAP generation changes establish a new baseline. The agent reads
through Mail; Work completion does **not** automatically reply—SMTP sending is explicit. Observed
senders/recipients enrich contacts with reception/sending evidence.

In **Mail journal → Reception**, open the message and choose **Follow work** to see its result, waits or error with Work read access. If an automatic inbound Work would use a personal ChatGPT subscription, Galaris looks for an eligible model for the same usage in the fallback profile. The work item record shows the fallback or the missing setting. To change how often a mailbox is checked, set the polling interval in minutes on its connection. [Track incoming mail](../user/work.md)

### Preparing, approving and sending

Send/reply/forward requires an idempotency key. Full sender, recipients, subject, body and attachments
persist before submission. Connections can require human approval: preparation stores a pending mail
without contacting SMTP; the reviewer fixed at creation inspects the exact content, approves or rejects
with an optional reason; approval sends that saved version. Only that reviewer with required rights
can decide; later configuration changes do not reassign pending mail.
The designated reviewer can inspect and respond in **private chat** or in the mail journal.
Failed notifications remain visible and can be retried. Both surfaces share the same controls;
concurrent decisions cannot submit the message to SMTP twice.

Mails displays pending sends then history, with agent filtering and sender/recipient/subject/body
search. Detail shows outcome/reviewer. Ambiguous SMTP failure becomes uncertain; reconciliation can
search Sent by Message-ID without blind resend. A server-added signature identifies AI-agent sending
through Galaris. Bcc remains in the SMTP envelope, not message headers. Name-only recipients require
contact lookup; missing/ambiguous matches require clarification.

Sources: [Mail flow](../architecture/flows/mail.md), [tools](../../../back/bridge/mail/mcp.py),
[approval/history](../../../back/bridge/mail/router.py).

<a id="calendrier"></a>
## 23. Agendas, calendars and reminders

Every agent has a default internal **Personal agenda** without an external account.
Agents create appointments and reminders through authorized `calendar_*` functions.
Optional connections add CalDAV, Google Calendar, Microsoft 365 / Outlook, Apple iCloud,
or a read-only private iCalendar subscription. They do not replace the personal default.
Parameters and OAuth consent belong to connections.

Set `reminder_minutes_before=0` for notification at the event time, or a positive integer for
advance notice. Moving an event preserves its relative alarm; `clear_reminder=true` removes it.
Without a specific action, an event launches a work item at its start. Configured alarms or
actions replace that default launch. New internal and synchronized agendas enable launches;
saved deactivations are preserved. Each occurrence has its own tracking without duplicate
admission. The work item may start a Process; only its success marks the action processed.

**Knowledge → Agenda** (`/calendar`, with `/connection/calendars` retained) offers Month/Week/Day/
Schedule views, recurrence and Work launches per event within management scope, requiring
`CALENDAR_ACCESS` or `CALENDAR_EDIT`. Work details keep their own
permissions. Agendas belong to their agent, and MCP function rights and source identities are
checked again at invocation.

The **Memory** layer shows dated memories and opens their complete details under Memory
permissions. It schedules no Work and reserves no availability. **Goals** and **Memory**
layers retain their original resources. Events can reference an agent's private Contact;
this local link sends no provider invitation.

`app.calendar` owns storage, events, receipts and follow-up. `bridge.calendar` provides bounded
HTTPS transport with private-network protection. Native content is encrypted and mutations use
row locks. Historical iCal identities and receipts remain intact. Reads and edits use the local
replica; an outbox synchronizes writes without overwriting conflicts. `pending` does not mean
remote confirmation. Synchronization checks run every minute and respect the connection interval:
two hours by default, configurable from 1 to 8760 hours for every agenda in the same account.
Attempt history and manual synchronization remain in Agenda details. Durable fingerprints prevent
duplicate work items during recovery.

The agenda holds dated commitments and punctual reminders. A Goal retains a durable outcome,
work cycles. Guidance prohibits duplicating a Goal cycle in a reminder,
and calendar work items do not change Goal scheduling.

Sources: [calendar flow](../architecture/flows/calendar.md), [API](../../../back/app/calendar/router.py),
[tools](../../../back/app/calendar/mcp.py).

<a id="processus"></a>
## 24. Business Processes, n8n and webhooks

### Definitions and assignments

A business process carries a workflow defined independently of the functions performing its
activities. Workflows execute in Galaris's native BPMN engine or through n8n; a standalone MCP function, media generation
or Lab operation retains its own domain state without a Process definition or run, even when long
and recoverable. Multiple engines can coexist; each definition selects its engine through its Service.
Other software requires an installed bridge conforming to the shared contract; the
[external engine guide](../dev/process-engines.md) explains that integration.

A native Process owns BPMN, revisions, owner and permissions within Process. An external Process
references an engine Service and workflow identifier, label, description and agent assignment.
Neither BPMN definitions nor run data are Documents. Users list/test engines for connectivity, authentication
and cancellation support; synchronise workflows; create definitions and edit/delete assignments.
Agents can discover and start their assigned Processes. Managing definitions and runs for all agents
requires `all` scope on the Processes connection. Assigned Processes appear in agent context so existing workflows can be reused.

### Starting and monitoring a run

Runs accept structured input, file URIs and an idempotency key according to contract, persist an input
snapshot and create the run before calling the engine. Temporary authorised references expose files.
From work items, conversations, administration or calendar, users/agents can start, immediately receive
a reference or use supported bounded waiting, inspect status/progress/events/output/resources/error,
refresh or attach a known external execution, request retained analysis, cancel/retry/delete when
allowed, export the run dossier, view operating metrics and trace originating work items and workflow
model/agent calls. UI states distinguish pending submission, running, cancelling and terminal outcomes.
Cancellation may be fully supported, best-effort or unavailable.

Work replacement coordinates associated runs. A logical terminal state with possible remote
continuation blocks the successor; a later observation can confirm the exact remote run stopped
without changing its output or replaying the effect. Network errors or missing remote references
retain uncertainty.

### Unified catalogue and native Process design

**Processes** combines internal/external definitions with search, engine/archive filters,
external-agent filtering, sorting and server pagination. Authorised summaries show description,
latest execution and active/human-waiting counts. Rows open editors; expansion loads runs on demand.
Filters, pages and expansion survive navigation during the session; events/reconnection refresh
open sublists. **Integrations** groups health, counters, external creation and n8n synchronisation.
In every environment, **Create an internal process** opens the editor for users with the
`PROCESS_EDIT` or `PROCESS_ADMIN` privilege.

The native editor provides title, description, ownership, sharing and an interactive diagram:
start/end, activity addition/insertion, links/conditions, connection dragging, layout, zoom,
fullscreen and keyboard navigation. Start, the last End, duplicates, raw cycles and unreachable
nodes are protected/rejected; loops are structured. Context forms retain drafts across reopening;
invalid JSON blocks saving. **Validate** checks the executable profile before **Save**.

**Named actors** organise human/agent lanes with fixed types and assignments. Moving activities or
reordering lanes preserves instructions/links. work items use the launching agent unless the definition
or actor assigns another. Used human actors require active users; unused actors do not block launch.
Owners can grant human/agent/group read/write access or application-public access; transfer retains
the former owner as editor. Editors cannot reshare. Paginated history supports inspection, confirmed
restoration and deletion of older saves, preserving existing runs; launches cannot select old versions.

Diagrams, thumbnails and drag previews share the drawing reference: slate actor headers,
alternating lanes and activity-specific card colours, adapted to the dark theme. Run status badges
stay distinct; True/False labels are offset from connections and IF nodes retain custom titles.
See the [internal Process journey](../user/internal-processes.md).

### Activities, variables and native execution

An **AI IF** selects **Agent Work** or **LLM inference**. The former retains its agent, tools
and human questions. The latter explicitly selects a text or decision model and receives only
instructions and frozen data, without a work item or tools. Its output must satisfy the boolean
contract; errors never become False. Recovery reuses acquired inference results; failure causes
neither automatic paid replay nor model substitution. Run monitoring retains costs and cancellation.

| Capability | Behaviour |
|---|---|
| AI work | Instructions, agent actor, authorised tools and validated structured output submitted through `process_activity_complete`. |
| Human work | Messenger question to its assigned user via Chat or a reachable channel; no AI Work solely to wait for a reply. |
| IF | True/False outputs; AI, isolated Python or human choice according to lane, selecting exactly one branch. |
| Parallel branches | Multiple outputs activate branches; convergence waits for activated predecessors and starts once. Unselected IF branches do not block it. |
| FOR / WHILE | Nested bodies, tracked iterations and durable recovery without free graph cycles. |
| Process call | Child with its own inputs, outputs and data; latest saved definition at admission, without an imposed business-depth limit. |
| MCP / REST | Existing tools/connections under the executor's identity; retained arguments/results/errors, normal MCP governance and REST credentials. |
| Code | Restricted Python through Monty in a fresh worker without network, mounts, host objects or third-party packages; preparation, calculation and integration phases. |
| Program | `program_uri` contract requiring a registered qualified executor; it does not make arbitrary JSON Documents executable. |

**`galaris.bpmn/v2`** declares Process/activity inputs and outputs with unique name, type,
nullable/notnull and optional default. Executable types are int, float, string, bool, Agent, File,
User, Document, recursive array/object. Omission, null, zero, false and empty values stay distinct;
exact integers, size/depth and duplicate JSON keys are checked. Invalid input cannot admit an
activity; invalid output cannot integrate or admit successors. Bounded mappings/expressions prepare
local values; ordinary external objects do not implicitly become typed envelopes. Legacy v1
definitions retain their contract; conversion to v2 is explicit.

Agents collect input and launch from Chat with an idempotency key; technical retry finds the same
run and answering an activity does not relaunch it. Pages provide design/monitoring, without a
manual native launch form. AI activities can ask through `process_activity_question`: the existing
Work waits and resumes with a correlated answer, without a waiting child. Received answers remain;
a deliberate new question has its own identity. Ambiguity requires clarification. Only the assigned
human can submit a human work's result; identical replies/redelivery reuse a receipt, while changed
results or late replies after cancellation fail.

Runs freeze definition/revision/graph and own variables and file links within Process, **without
creating a Dataset or Document**. V2 files retain source URIs without automatic inter-activity copying;
rights are checked when bytes are read. Validated outputs integrate atomically, preserving disjoint
updates and reporting conflicts. Technical receipts remain separate from business variables.
Process permissions and revocations also govern existing runs and files.

### Native run inspection, debugging and recovery

Chat, catalogue, Activity and internal links open the **same monitoring modal**, showing the frozen
diagram and active nodes. Node details provide occurrences, inputs/outputs, actual instructions/
prompts, attempts, tool results, errors and Work/child links. Loops/children expand on demand.
Data, downloadable/renamable attachments, latest activity, waits, duration, tokens and direct/inclusive
costs remain inspectable; inaccessible children make totals explicitly partial. Billed cost and
subscription inference value are separate. Copyable `galaris://processes/runs/<uuid>` references
are readable with `file_read` through File Sharing.

Open views follow events, reconnection and periodic active-run checks while retaining selection;
closing stops monitoring. **Pause**, **Resume**, **Step** and breakpoints persist. A step admits one
occurrence and lets its composite descendants finish. Commands reuse keys after lost replies and
check revisions, avoiding duplicate steps. Stopping withdraws human questions and awaits confirmed
termination of work items, children and engaged operations; stopped runs cannot resume.

The engine records intentions, claims, returned results and integration receipts. Slow branches do
not block others; acquired results reintegrate after interruption without repeating effects. The
first failure stops new admissions/active branches, retains data/error code and terminates after
confirmed stop. Uncertain external effects require reconciliation and have no automatic retry or
recovery handler. Only isolated pure computation may recalculate a lost result. Explicit relaunch
from a terminal run uses its inputs and the latest definition with a new idempotency key. Technical
quanta/leases are not business limits on time, cost or iterations.

Sources: [native journey](../user/internal-processes.md), [profiles and engine](../dev/native-processes.md),
[BPMN activities](../../../back/app/process/bpmn.py),
[execution contracts](../../../back/app/process/tests/test_native_bpmn.py),
[human messaging](../../../back/app/process/tests/test_human_messaging.py),
[activity questions](../../../back/app/process/tests/test_activity_controls.py).

### n8n integration and durable recovery

Preferences → Processes accepts n8n URL/API key, displays derived addresses and provides advanced
overrides plus webhook/callback authentication. Test connection saves settings and verifies API and
workflow-list access without executing a workflow; it does not qualify webhooks/callbacks. Secrets
stay masked; blank retains a saved value and a dedicated action requests deletion.

The bridge maps submission, snapshots and callbacks to Process contracts. Authenticated idempotent
callbacks cannot overwrite terminal states with late events. Submission/refresh work is bounded,
tracked and recoverable. A callback completing before submission returns preserves result, error and
remote identity even if that response is lost/late. Concurrent discoveries of one external execution
find one run; collisions with another workflow fail.

n8n model/agent calls can correlate cost/activity with the run. Completion can wake a waiting Work or
notify its conversation. Eligible definitions/results project into Memory. Operations expose pending
starts, stale active runs, recent failures and separate retention for raw snapshots, events, outputs
and runs.

### Generic webhooks

The Webhook module exposes no generic Work-creation endpoint. Dedicated Process callbacks, messaging
integrations and authenticated APIs retain their own controls; conversational input normalises and
enters through Messenger.

Sources: [API](../../../back/app/process/router.py), [schemas](../../../back/app/process/schemas.py),
[flow](../architecture/flows/process.md), [n8n](../../../back/bridge/n8n/),
[Webhook](../../../back/app/webhook/router.py), [n8n example](../n8n/README.md).

<a id="lab"></a>
## 25. AI Lab and evaluation

The Lab evaluates mechanisms used by Galaris, separating tested variables, item-specific context,
shared dataset parameters, candidate output and judgement.

### Evaluable mechanisms

| Lab | Input | Evaluation |
|---|---|---|
| Dispatcher | Request and effective harness policy | Allowed route/effort and language; inspectable deterministic decisions/local reasons. |
| Planner | Objective | Plan or clarification need. |
| Topic detection | Message sequence | Topic assigned per message. |
| Memory extraction | Exchange or Work report | CREATE/LINK/IGNORE and retained knowledge. |
| Learning | Outcome/evidence | Supported lessons/procedures. |
| Goal follow-up | Cycle result and evidence | Native `CONTINUE`/`STOP` choice, without generated tracking or text fallback. |
| Work executor | Request | Answer and tool calls. |
| Conversation executor | Current request | Answer and actions. |
| Voice executor | Transcribed request | Spoken answer and actions. |
| Work analysis | Execution dossier | Structured diagnosis. |

Executor benchmarks can restrict the catalogue to declared case capabilities, with native
schemas and simulated tool responses isolated per observation. Simulated writes can be read
back; injected denials remain authoritative. Reference `outcome_checks` stay outside candidate
context: required/forbidden actions, correct resource, revision, order, preserved facts, exact
JSON and call budgets. Plausible narration or a high judge score cannot compensate for a missing
or refused required action. Synthetic FR/EN corpora also cover missing human decisions, recorded
decisions and transfer to other wording. Simulations prove neither real persistence nor model
generalisation.

Sources: [corpora and protocol](../dev/lab-reference-corpus.md),
[outcome checks](../../../back/app/lab/tests/test_executor_outcomes.py).

### Native Process campaigns

The Lab's Process workspace also evaluates **real Process campaigns**, separately from its ten AI
mechanisms. Agents can create private Datasets of entirely synthetic input with optional exact
expected outputs, or generate **1–20 cases** from a Process input contract using the Lab model.
Campaign Datasets are JSON Data documents in the common library, with `data://` URIs and their
own rights and revisions. They remain reusable; BPMN definitions and each execution's data stay
in Process, independently from that input dataset.

Starting a campaign admits real runs with the latest saved definition at each admission; remote
calls/business effects may occur without automatic mocks. Cases retain run reference, inputs,
results, duration, cost and available exact checks. Launch permissions are revalidated and idempotent
keys/receipts prevent duplication. Inspection is paginated; cancellation also requests stopping
admitted runs, including after campaign failure. Such checks alone do not prove business quality
for every input.

Sources: [Process campaigns](../../../back/app/lab/process_evaluation.py),
[dedicated functions](../../../back/app/lab/mcp.py),
[execution evidence](../../../back/app/process/tests/test_native_bpmn.py).

### AI mechanism datasets and cases

Users create/name/edit/delete mechanism-specific datasets; define shared instructions, resources,
catalogue, corpus, limits and rubric; use adapted editors, parameter search, expandable sections and
JSON controls; and create items with label, variable, context and reference. Captures import work items,
rounds, voice turns or message sequences with provenance. Source/dataset differences are shown before
import and explicitly confirmed, retaining source settings and required review status. Item history
includes clarifications/media where relevant. Resolved inputs and actual prompts can be previewed.
Model-proposed references require review, not automatic human validation. Cases can be duplicated,
edited, removed and restored where supported.

Dataset roles separate Work, Validation and Holdout. Categories cover nominal cases, ambiguity,
incomplete context, multilingual use, robustness, security, real incidents and valid alternatives.
Incomplete cases remain drafts; captures with inseparable objective/context are not declared ready,
and voice turns without transcription are not usable voice cases. Initial loading completes before
automatic experiment creation to avoid duplicating an apparently missing experiment. Dispatcher
captures effective provider policy and production route/effort pairs, including deterministic single-choice cases; judgement follows production contracts.

### Contextual synthetic generation

All ten labs generate synthetic datasets: name, generator model, language, 1–20 cases, categories
and business situations/constraints, with at least one case per category. The form explains testable
mechanism behaviour; generation proposes shared settings, variables, contexts and references.
With a selected dataset, default-on “Reuse dataset context” retains saved settings, corpus, tools,
algorithm configuration and prompts, not its cases. Source context ID/revision are retained; stale
revisions fail. Disabling reuse creates a separate fictitious environment. Unsaved source edits must
first be saved.

Scenarios adapt to the mechanism: Topic continuity/returns, facts/corpus, plan dependencies, learning/
diagnostic evidence, Goal cycles, conversation history, delegation and transcribed voice interruption.
References must respect simulated tools/outcomes rather than turning a configured failure into an
expected success. Generation imports no real conversations or work items. The whole dataset validates
before saving; invalid cases/provider errors leave no partial dataset and preserve existing ones.
All generated cases remain drafts for review/correction/saving before benchmarking. Provenance
includes model, prompts and generation cost. Reopening the dialog recovers in-progress generation;
changing labs cannot move its result to another mechanism.

### Running, judging and comparing

Candidate and judge are independent choices. Launch freezes ready cases, settings, models and
comparison data. Dispatcher, Topics and Memory Extraction also accept Decision candidates. The
latter two freeze the required Dream text companion and fingerprint; later profile changes cannot
redirect trials and incompatible frozen models fail. Specialised-candidate text fallback is disabled
so another candidate's answer is not credited to Decision. Text candidates do not silently use the
current Decision model. Costs include all necessary choices and drafting.

Pass one publishes candidate outputs/objective checks; pass two judges them. Candidates never see
references. Judges treat a reference as an example and assess constraints, allowing several valid
answers. Detail exposes outputs, dimension scores/reasons, checks, critical failures, unjudged cases,
coverage, costs, timings, input/reference and raw data. Optional narrative analysis summarises without
rewriting scores.

Result consistency appears as a percentage. The mean is arithmetic over available scores across
all repetitions, accompanied by scored/planned counts. Zero counts; absent scores are excluded,
not replaced with zero or similarity. List filters do not change that mean; criteria remain mechanism
specific. Text previews strip HTML while editors/tests retain original inputs.

Users can cancel while retaining published results, resume remaining cases from the frozen snapshot,
rejudge retained outputs in a new campaign without rerunning candidates, inspect prior campaigns and
compare equivalent scope, repeat each item 1–20 times and inspect pass rates, judged coverage, means,
extremes and dispersion. Optional budget covers candidate/judges and stops admission at the recorded
amount without deleting results; optional narrative analysis is separate. Completion does not mean
all cases passed. Judge failure leaves scores absent; critical violations can prohibit success.
Repetition measures stability on these cases, not universal generalisation.

**Cost accounting** covers every observation, paid failures and retries, with candidate and judge
costs separate and rejudgments included. Paid calls from workers that lost their lease are reconciled
without double-counting published evidence. Candidate cost per verified benchmark success remains
unknown with incomplete execution, verification or cost evidence, or no verified success. Cost
medians/deltas exclude amounts without usable provenance. Historical costs are not repriced;
benchmark success does not prove real business effects.

Work and conversation executor cases can also carry hidden deterministic outcome checks: required
distinct calls and arguments, order, forbidden effects, call limits and exact facts/references.
Synthetic FR/EN corpora exercise human decisions, capability selection and transfer to other
missions. These checks assess recorded simulated actions without proving real external effects.

Sources: [outcome checks](../../../back/app/lab/executor_outcomes.py),
[synthetic executor guarantees](../../../back/app/lab/tests/test_executor_outcomes.py),
[cost report guarantees](../../../back/app/lab/tests/test_cost_report.py).

### Before/after comparisons and regressions

All ten labs compare evaluations, including different datasets, to examine a model, prompt or
parameter change. Identical inputs, references and repetitions are paired; responses, checks,
judgements, costs and durations appear side by side or stacked on mobile. Summaries cover full
runs independently of pagination. Ambiguous pairing anywhere in either run or incompatible
configuration blocks a misleading progression summary. Incomplete cases and missing judgements
remain explicit.

**Regressions to inspect** finds new critical failures and pass-to-fail transitions across the
whole run, with changes by shared criterion. **Latency, cost and quality** reports medians and
paired counts, including the Lab's first observed text/tool output, excluding queue and judge time.
The synthetic FR/EN corpus contains twelve scenarios per language, also run with the voice
prompt: known or unknown capabilities, prior refusals, mixed requests, verified restrictions,
human choices, Process priority and bounded reads complement the simple cases. Oracles examine
simulated calls and receipts; responses and delegated objectives also need semantic review.
This prompt campaign exercises neither STT/TTS nor real business effects. Missing values are not zero.
Comparison launches no inference, changes no production setting and establishes no statistical
superiority; rerun it after new results or judgements.

Sources: [before/after journey](../user/lab-ai.md),
[comparison protocol](../dev/lab-reference-corpus.md),
[comparison contract](../../../back/app/lab/comparison_schemas.py).

### Human review and diagnosis

The **Judge repeatability** panel reads historical rejudgments of the **same saved outputs**, without
new model calls. Per identical configuration, it reports coverage, absolute score differences and
verdict disagreement with uncertainty by equally weighted case. Judge, rubric, weight, threshold
or effort changes form separate groups; incomplete historical configurations are reported separately.
Missing/invalid judgments never count as agreement, and metrics remain unknown without an output
judged at least twice. Configuration fingerprints and source campaigns are inspectable; refresh,
retry, reopening and live publication update the report. Access uses that Lab's read/edit rights.
This measures observed judge variation without certifying correctness or fully decomposing
candidate/judge variance. See the [Lab journey](../user/lab-ai.md).

Calibration compares revealed judgements with the current user's immutable reviews in that
campaign. Agent reviews are not human references. Coverage, false passes/rejections and bias
remain explicit; unjudged results stay unknown. Repetitions sharing an input/reference form
one equally weighted case group. Compatible comparisons expose a 95% bootstrap interval
(2,000 resamples); false-pass rates use a Hoeffding bound even with none observed. Fewer than
two groups yields no interval; fewer than twenty warrants caution. Estimates remain conditional
on the corpus and judge and do not certify the product.

Blind human review can hide model identity and automatic scores until a reviewer records dimension
scores/reasons. Disagreements then become visible. Reviews are independent per person and frozen
once revealed; rejudging creates another campaign. Interactive Work diagnosis separately accepts a
dossier and human context and analyses canonical evidence without replaying the work item; its diagnosis
can become a Lab case. Simulated tool answers do not prove external effects, and voice Lab does not
evaluate audio recognition. External-service qualification remains complementary.

### Agent-operated experiments

Optional Lab connection exposes 50 MCP functions over the same UI objects; both connection
and `galaris-lab` system skill are independently off by default globally. The initial Galaris
assistant receives the skill individually at creation, without activating its Lab connection.
Experiment edits never change
production prompts/models. Authorised agents can:

- Discover ten mechanisms, schemas, rubrics, compatible models and defaults.
- Create/read/revision-edit datasets/cases, clone experiments with cases, duplicate cases, restore
  sources and delete eligible objects.
- Preview resolved inputs/prompts without inference, generate synthetic datasets and propose references.
- Discover/import evidence and preview/capture complete Topic message ranges.
- Start/monitor/cancel/resume/rejudge runs, inspect campaigns and compare on an explicit model,
  prompt or parameter axis while reporting confounding differences.
- Register existing work items, analyse/reread evidence without replay and submit attributed agent reviews
  separate from human and automatic judgement.

Real evidence and diagnostics additionally require the four inspection functions on Galaris and Chat;
documentation-only access is insufficient. Captures retain provenance and require confirmation of
source-setting differences. Truncated ranges cannot masquerade as complete captures.

Repeated invocation keys/arguments retrieve their receipt; reusing a key for different commands
conflicts. Revisions protect concurrent edits and dataset deletion waits for active benchmarks.
Rights are checked at invocation and before new work units; revocation blocks continuation without
promising interruption of an already sent provider call.

Generation, reference proposals and long analysis return durable operations to inspect/cancel.
Results are reread without new model calls; uncertain interrupted effects may remain unknown without
blind repetition. Required models/revisions are frozen; generation/analysis costs are separate from
benchmark budgets. Operation state and workers belong to the Lab without Process runs.
`lab_operation_get` reads progress/results; `lab_operation_cancel` requests stopping without
guaranteeing termination of a provider call already sent.

Lists use 50 by default and 10/20/50/100/500 choices. MCP outputs cap at 1 MB; summaries and
`lab_content_read` page large content by characters with fingerprint checks. Operation results also
provide continuation, never silent evidence truncation. Comparisons flag corpus/context/settings/
judge changes, missing outputs and ambiguous pairing. Descriptive differences alone do not establish
statistical superiority. Agents need an experimental question, budget and stopping condition;
production promotion is not automatic.

### Agent-attributed reviews

Agent reviews use a frozen rubric and submit immutable scores/reasons attributed to agent, campaign
and result. UI displays provenance separately from human/judge assessments. The review route hides
automatic judgement until that agent submits, but cannot prove the agent never read scores through
another route. Runs retain their initiating agent/Work.

Sources: [Lab guide](../user/lab-ai.md), [contracts](../../../back/app/lab/contracts.py),
[API](../../../back/app/lab/router.py), [architecture](../architecture/ai-lab-evaluation.md),
[synthetic generation](../../../back/app/lab/tests/test_synthetic_datasets.py),
[MCP](../../../back/app/lab/mcp.py), [access](../../../back/app/lab/mcp_access.py),
[agent workflows](../../../back/app/lab/tests/test_mcp.py).

<a id="supervision"></a>
## 26. Activity, costs and incidents

### Track inference limits and request credit

Under **Monitor → Usage**, the gauges show the inference value attributed to your account and when each allowance renews. Five-hour, weekly and calendar-month limits apply independently. An empty limit allows unlimited usage. Zero suspends new calls.

When you reach a limit, check its gauge and request credit for that period. Another person who leads one of your teams can review your request. Credit expires when the selected period renews. [Request credit](../user/usage.md#request-credit) · [Review a request](../user/usage.md#review-credit)

Usage counts each physical call once, including archived calls and failed attempts with a known inference value. Under a subscription, inference value can differ from the billed amount. [Windows, permissions and cost attribution](../dev/inference-budgets.md)

### Dashboard

The monthly dashboard shows authorised-scope Work counts/successes/errors, model calls/inference
failures/incidents/tokens, costs/inference cost/average duration, Work/call success rates, prior-month
comparison, month selection, daily model/provider trends and agent workload. Historical statistics
use retained cost data rather than recomputing past usage at current prices. Monthly aggregates and
recently visited months are cached; refresh/access changes invalidate affected data so old scope
cannot remain visible.

### Model and execution activity

Conversation progress shows **Waiting for authorization** while approval is pending. The suspension
remains identifiable after reopening and is not displayed as an execution failure; genuine errors
remain visible and resumption clears the wait.

Activity spans work items, conversation rounds, calls, model inference, Processes and Dream with search,
filters and adapted detail. A recovered round is successful while previous errors remain in attempt
history. Detail distinguishes completed processing, returned text and actions, including no final text.

Model-call data can include requester, agent, Work/attempt/run, conversation/Process, purpose,
provider, requested/effective model, effort, streaming, messages/system prompt, answer, publicly returned
reasoning, tools, retained raw response, finish reason, error, duration and first-token time.
User API calls retain the token's name **at call time**, even after rename/deletion. Unlabelled tokens
are identified as such; historical missing attribution is not fabricated. Decision traces distinguish
specialised calls/text fallback and costs of both. Tokens distinguish input/output/cache/reasoning
where supplied; cost qualification distinguishes estimates, known charges, subscription and partial
usage. Harness progress is separate from the authoritative terminal outcome.

Inspection can start from call ID/time range or Work/round/voice/Process. Ordinary views redact to
rights; administrative tools expose fuller dossiers. “Reasoning” means blocks actually returned by
the model/runtime, not unpublished internal thought. work items/rounds share progress, tools, results,
tokens and billed-cost presentation. Execution trace opens first; Memory operations are separate and
open the full document editor under current rights. Calls expose purpose/effort/normalised data.
Failed loads retry; stale details/snapshots cannot overwrite live activity, and saved times/costs
survive reopening. Mobile headers wrap, long tool names wrap, and header excerpts hide to preserve
status readability while expanded steps retain full content.

### Stopping an individual call and bounding its duration

LLM activity and Work details provide **Stop this LLM call** for an ongoing inference, after
confirmation, requiring `LLM_CALL_CONTROL` and managed-agent scope. Acknowledgement does not yet prove
provider termination. Traces and costs remain stored; these inferences offer no trash action.
The waiting Work or conversation may report interruption; Work pause remains the appropriate
control for work intended to resume.

**Maximum LLM call duration** defaults to **30 minutes**, configurable from 1 to 1,440 minutes.
A call without a terminal result fails at that deadline even while emitting partial text or
reasoning. Each call has its own limit, independent of retries and Work inactivity control;
multi-call work may therefore last longer. Changed settings affect new calls. Repetitive-reasoning
detection handles words and cumulative snapshots without mistaking fragments of one word for loops.

Sources: [call deadline](../../../back/app/llm/call_deadline.py),
[stop, scope and retention](../../../back/tests/test_inference_lifecycle.py),
[reasoning guard](../../../back/app/agent/tests/test_reasoning_guard.py).

### Durable incident journal

AI, tool, Work, conversation and Process failures can create durable incidents grouped by fingerprint,
with first/last occurrence, counts and review status. The Failure Journal under Supervise at `/incident`
respects view/edit rights and supports family/category/phase/severity/correlation filters; original
error/retry/recovery/causal distinction; bounded redacted/truncated traces and execution links;
diagnosis/root cause/remediation/fix commit/regression test; review states new, triaged, fix planned,
resolved, ignored or regression; and authorised retention/cleanup. It is an evidence dossier, not
automatic code repair; operational recovery and incident resolution are separate.

Agents with the function grants can inspect incidents through `incidents_list` and
`incident_get` on Galaris. Each call checks the function permission on Galaris and the
live scope on Services. Global pattern diagnostics and counts require `all` scope.

Durable round success (`SUCCEEDED`) marks its LLM/tool occurrences as recovered, preserving
diagnostics and the aggregate pattern's review status. Other runs remain unchanged. Approval waits,
interruption, supersession, lease loss, cancellation, failure and uncertain delivery do not count
as successful recovery.
See the [recovery guarantees](../../../back/app/incident/tests/test_capture.py).

Sources: [dashboard](../../../back/app/dashboard/schemas.py), [calls](../../../back/app/llm/schemas.py),
[inspection](../../../back/app/llm/call_router.py), [incidents](../../../back/app/incident/schemas.py),
[incident API](../../../back/app/incident/router.py).

<a id="exploitation"></a>
## 27. Settings, hosting and operations

### Architecture and shared contracts

| Technical foundation | Capabilities and guarantees |
|---|---|
| Modular architecture | Explicit backend/frontend activation; `core` owns infrastructure, `app` business domains and `bridge` external adapters. Public facades/contracts and composition ports govern dependencies, with static boundary/cycle/debt checks. |
| APIs | FastAPI, Pydantic validation, HTTP/WebSocket contracts, OpenAPI documentation and compatible model/agent APIs; server authentication, RBAC and resource ACLs. |
| Persistence | PostgreSQL/pgvector, async SQLAlchemy, transactions, history and optimistic locking; leases/claims distribute durable executions. DbAdmin derives schema and applies idempotent contributions. |
| Orchestration | Agent owns facade, registry, resolution, dispatcher, planner and result application; Harness runs Pydantic AI or embedded Claude Agent; Work owns states, attempts and scheduling. Drivers emit exactly one terminal result after events. |
| Messaging | Messenger owns conversations, capabilities, inbound journal and deduplication; bridges translate protocols. Attachments retain canonical URIs/provenance in chronology. |
| Resources | Document owns typed documents, Memory personal memories, Process BPMN/runs and Storage bytes. File Sharing unifies URIs without moving authority or permissions. |
| Interface | Vue/Quasar, Pinia, file-derived routes, declared navigation, domain i18n and lazy shared components; common FR/EN parity, theme and mobile boundary. |
| Live updates | Authorised domain subscriptions, post-commit events, bounded progress deltas and snapshot/cursor resynchronisation; reconnection never restores revoked rights. |
| Extensions | AI/file/preview providers, drivers, harnesses, Process engines, bridges, Dream/Lab mechanisms and DbAdmin contributions have explicit contracts; disk presence differs from activation. |
| Isolation | Separate browser/SSH executors and managed harness services; read-only/write IDE sessions, isolated Monty code, sandboxed HTML applications and bounded temporary materialisation. |

LLM stream supervision broadcasts at most four updates per second, sending output deltas without
resending input context; missing revisions reread authorised snapshots. Creation/final events and
retained results stay complete. Selectors/lists/summaries use compact projections, batched SQL reads
and on-open loading. Locale catalogues/sharing components load lazily and errors preserve drafts.
These are operating capabilities, without a global quantified performance claim.

Sources: [architecture](../architecture/README.md), [invariants](../architecture/invariants.md),
[contract map](../architecture/generated/project-map.md), [developer foundation](../dev/README.md).

### Configuring the application

Executor, conversation and voice instruction suffixes are empty by default: the common base already
provides Document, Memory, Skills and URI guidance. Instance customisations remain preserved;
new base instructions never overwrite them.

Persisted preferences use typed fields, descriptions and allowed values, grouped by purpose with
advanced options initially collapsed. Closing/reopening groups preserves prompt drafts; failed
value saves restore confirmed values. Fields respect edit rights and remain usable on mobile.

| Area | Settings |
|---|---|
| System | Registration and encrypted telemetry export configuration. |
| Language/location | Optional fallbacks, with user-profile language taking priority. |
| Messaging | Channels/bridges, incoming-file limits, voice-note duration, chat contact and notification delay. |
| Memory | Session window, context activation/size, temporal lookahead, recall candidates/weights, acquisition, duplicates, conflicts and ageing. |
| Dream | Activation, Topic creation, mechanism prompts, four attachment analyses, delays and link reconciliation. |
| Voice | Activation, auto-answer, audio and call discovery. |
| work items/execution | Scheduling, concurrency, leases, recovery, budgets, Goals, collaboration, maximum duration per LLM call, model/tool limits and capability-aware Planner depth/leaves. |
| Processes | Engine, file references, submission, refresh, waiting, idempotency, recovery and retention. |
| Harnesses | Internal/managed/external policies, technical limits, internal binary files, Compose, manager connection/distribution. |
| Browser | Sessions, inactivity, capacity, action timeout, viewport, content and capture limits. |
| Search | Language and timeout. |
| Instructions | Work/conversation/voice executor prompts, conversation action policy, Goal decision, canonical-document authoring and audio/video segment, reduction and final-synthesis prompts. |
| Janus | Agent-gateway connection guide and model aliases. |
| Logs | Automatic incident/model-trace retention, preview and manual eligible cleanup. |

Default prompts are governed: retain customisation, compare with a new default and explicitly
replace. Updates must not silently overwrite installation choices. Secrets are write-protected and
ordinary APIs do not return plaintext. User language leads conversation/Work/diagnostic language;
without an associated user, context language precedes configured fallback, then English. Fallback
language/location may be empty; no location is invented.

Displayed/input MB are decimal (1,000,000 bytes), preserving API units. Defaults include 4 MB for
embedded input attachments and 20 MB for internal-harness binary files, configurable in preferences.

### Install a plugin and use its contribution

Under **Administer → Plugins**, choose a catalogue version or inspect a signed archive. Check its publisher, supported Galaris versions and capabilities. Installation prepares an inactive version. Activate it to make its contributions available. For a Service preset, open **Configure → Services & connections → New service**, configure a copy and save it. You can then deactivate and uninstall the plugin. The saved Service retains its configuration. [Trusted publishers, formats and installation lifecycle](../dev/plugin-bundles.md)

### Hosting and durable data

- Guided setup follows `make install` → customise configuration → `make start`. The installer offers
  embedded PostgreSQL and a free port (8484 by default), prepares files/secrets without building and
  preserves existing configuration. First start builds, prepares the shared volume, initialises the
  database and waits for availability; later starts reuse containers.
- `POSTGRES_MODE` chooses embedded or external PostgreSQL with pgvector; both use the same declarative
  schema/data convergence. Compose hosts frontend, backend, database and capability-specific services.
- `make stop` preserves containers; `make build` builds only. `make start` can attempt full recovery
  for missing/unavailable services without changing source version.
- `make uninstall` is project-scoped, with three separate default-no confirmations for volumes/data,
  generated local images and orphan containers. `make uninstall FORCE` answers all three affirmatively.
  Configuration, host mounts, external resources and shared build cache remain.
- Providers can use local/remote models; a local model does not make other tools, voice or media local.
  Durable state belongs to PostgreSQL and declared volumes/providers; external resources retain URIs.
- DbAdmin derives SQLAlchemy schema and encapsulates Atlas: tables, constraints, indexes, privileges,
  reference datasets, idempotent contributions and bounded data actions. Development `make sync-db`
  converges without restart; production `make update` rebuilds/restarts and waits for convergence/health.
- `make update` also supports development. Only exact `APP_ENV=dev` enables development behaviour;
  `test`, empty, unknown and other values retain production protections. Tests adapt through isolated
  infrastructure; the environment label remains separately available.
- Normal updates reuse Docker cache and preserve HTTPS. `RELEASE_DIR` uses qualified images unchanged.
  Visible PWA tabs check versions each minute, on refocus and reconnect; save forms before deployment
  because installation reloads the page.
- Plain `make update` builds current sources, including local edits, without implicit Git operations.
  `make update VERSION=<tag-or-branch>` selects an exact tag or remote branch and refuses local source
  changes; private installation settings are preserved. `make update VERSIONS` lists available tags
  followed by branches without deploying.
- Before build and restart, `make update` pulls declared infrastructure images, including SearXNG,
  in development and production. A pull failure stops the command while preserving running
  services; an update from `RELEASE_DIR` uses the qualified package's images.
- The DbAdmin journal retains verdicts and bounded failure details. Backup/restoration covers database,
  files, executor and decryption material, with restore/upgrade rehearsal commands available.

Session-signing/Web Push keys are internally managed, encrypted and retained across restarts.
Browser-executor access uses a dedicated shared-secret file. Ordinary settings APIs do not expose
these secrets. The deployment encryption master key must accompany backups to decrypt stored secrets.

### Storage, migrations and durable diagnostics

Text/Data consolidation preserves exact JSON, authors, versions, classification and access, archiving
and checking legacy tables before finalising types. Collisions with independent documents block
migration. Recovery markers prevent restoring revoked rights or overwriting later edits. Existing
foreign-key replacements wait until contraction after data copying; new tables are created during
expansion. See the [typed document decision](../../../project/decisions/0252-typed-documents.md).

Current/historical Memory/Document text lives in PostgreSQL columns, transactionally saved with
metadata/revisions; list/summary projections avoid loading full bodies unnecessarily. Data shares
`documents` and `document_revisions` with Text; legacy sources remain archived and verified.
Summaries and keywords are current metadata without separate versions. Contacts rebuild JSON
from the canonical directory on every read, without a content copy in Memory.
Process separately owns BPMN, revisions, variables, file links and execution receipts.

**`core.storage`** owns files, SHA-256 hashes, sizes, names and aliases. The delivered disk driver
stores immutable bytes by UUID; `file://` never exposes host paths. Document/Chat/Process references
or independent owners authorise reads. Old URIs remain verified aliases; rename changes only the
official name. Files become purgeable only without protecting references; tombstones prevent UUID
reuse and reconciliation resumes interrupted deletion. Byte/thumbnail volumes can be separate
from PostgreSQL.

DbAdmin text/file/Dataset/BPMN/sharing transfers use durable obligations, transactional batches,
identity/hash checks and idempotent replay. They preserve required evidence/sources, reject
collisions/unexpected missing data and do not download external resources for migration. Initial
cutover requires old writers to stop. Coordinated backup/restore covers database, migration archives,
files and hidden store metadata, retained historical data and decryption secrets.

Source/prepared-image updates retain a **local journal independently of the application and
Logfire**: UTC time, stage, status and exit code without arbitrary arguments/output. Journal
creation failure blocks deployment. SSH editor maintenance additionally persists failed Docker
commands, bounded redacted output, cause chains and code locations in private data-volume records.
Cleanup failure cannot hide the primary cause; storage failure reports redacted evidence on stderr
and preserves failure status while independent targets continue. Git preflight/installation retain
direct diagnostics. Journals cannot guarantee a write after abrupt termination or storage loss.

Sources: [database text](../dev/memory-text-storage.md), [files/recovery](../dev/file-storage.md),
[Datasets](../dev/datasets.md), [BPMN](../dev/native-processes.md), [sharing](../dev/sharing.md),
[update operations](../dev/reliability-operations.md), [SSH editors](../admin/code-editor.md).

Supported application topology remains **one Uvicorn worker per installation**: parameter caches
and realtime connections are not distributed. Durable leases/locks alone do not constitute general
support for multiple API replicas.

### Operating, observing and verifying

The supervisor manages service loops, shutdown and restart after incidents. Probes distinguish
reachability, liveness and readiness, checking database/critical components and reporting optional
bridge degradation. Application logs and configured Logfire/OpenTelemetry add correlated traces,
errors, metrics and operating measures. Encrypted export tokens in Preferences → System can be
added/replaced/cleared without restart; no token means no remote export.

`make status` inspects the stack or `SERVICE=…`; `make restart-service SERVICE=…` restarts without
building. `logs-*` and `make status-executor` support diagnosis. The
[Make reference](../dev/make-commands.md) owns operating/test/qualification procedures.

Delivery checks include typing, architecture, ephemeral-database business tests, real components,
selected E2E, concurrency/recovery, load, mutation, security and image qualification. Their existence
is not certification of every provider combination.

- `make validate` tests an isolated snapshot including uncommitted changes, with separate services,
  source fingerprints, logs and `artifacts/validation/` summaries. Later source edits invalidate current
  worktree qualification; it neither commits nor deploys.
  The default global deadline is two hours; `make validate-stability` allows four hours and
  three E2E repetitions per browser. Override it with `VALIDATION_TIMEOUT_SECONDS` when needed.
  Read the complete summary and failures before qualifying a publication.
- `make tests-coverage` includes never-imported backend modules and reports full/critical subsets.
  The blocking 95% threshold applies to the aggregate critical subset, combining lines/branches;
  domain floors and changed-critical-branch checks complement it.
  Inventory controls also reject critical selections pointing to removed sources or selecting
  no file in a declared domain.
- Regression scenarios cover sessions/late responses, reopening selectors/tabs, document versions,
  Process concurrency, Lab publication, media, storage/transfers and DbAdmin diagnostics. Mutation
  checks reintroduce defects into disposable copies and verify previously green scenarios detect them.
- `make tests-harness-contracts` checks terminal acceptance, capabilities, policies, checkpoints,
  cancellation and boundaries; mutations target protocol/isolation/recovery regressions.
- `make tests-harness-runtimes` builds four pinned images and exercises actual SDKs/binaries against
  a deterministic local model without provider accounts/production secrets, retaining versions,
  digests and fingerprints. Included in `make validate`, it does not qualify real subscriptions or
  guarantee third-party services.
- `make tests-recovery` covers lost SSH acknowledgements, PostgreSQL rereads, receipts and avoiding
  repeated mutations with unknown outcomes.
- Documentation preparation uses dedicated tooling containers without starting the application,
  accessing PostgreSQL or requiring host Python/Node. After tooling-image builds, analysis runs
  offline on a bounded read-only source snapshot; only designated generated files are published,
  after checking sources remained unchanged. Maps are checkout-path-independent.
  `make docs-prepare` regenerates project/menu maps
  and checks freshness, FR/EN guides, active corpus, boundaries and links; `make docs-check` checks
  without regeneration. These detect missing translations, not automatically validate their meaning.
- **Real team qualification:** `make agent-team-pilot` prepares an isolated stack and synthetic
  data, then can submit a Chat mission using real models. It retains contributions, deliverables,
  costs and recovery evidence for missing-information, conflict, amendment, colleague-failure
  and restart scenarios. Team/solo comparison uses the same mission. Calls incur costs and
  evidence still needs review: a successful status proves neither business quality nor a team
  advantage. See the [qualification protocol](../dev/agent-team-qualification.md).
- **File Share navigation experiment:** `make file-share-navigation` compares MCP access with a
  read-only directory copy of the same synthetic corpus through the real Hermes SDK. Pilot and
  held-out campaigns retain tool evidence, token/cost accounting and paired measurements under
  frozen sources. This installs no FUSE mount and creates no application business resource;
  instrumentation tests do not replace a real model campaign. See the
  [experiment and limits](../dev/file-share-navigation.md).
- Development `make docs-update` prepares sources, checks agreement with the live backend, synchronises
  shared text search and verifies FR/EN journey search/read. It changes no agent rights/skills;
  stale mounts/images fail explicitly.
- Maps are generated and checked in development with `make docs-prepare`, then committed
  with their source changes. In every environment, source-based `make update` packages the
  prepared docs without generation or static checks, then refreshes/verifies the common index.
  `RELEASE_DIR` uses the qualified embedded corpus. Documentary failure prevents success reporting,
  but does not automatically restore a replaced version. Vector indexing progresses separately
  without blocking text search or update completion.

Sources: [settings presentation](../../../front/core/params/presentation.ts),
[field catalogue](../../../front/core/params/settingsCatalog.ts), [parameters](../../../back/core/params/),
[administration](../admin/README.md), [installation](../admin/installation.md),
[DbAdmin](../dev/dbadmin.md), [operations](../dev/reliability-operations.md),
[functional guarantees](../dev/functional-tests.md), [testing](../dev/testing.md),
[product knowledge](../admin/product-knowledge.md).


Additional references: [Functional guarantees](../dev/functional-tests.md).

<a id="parcours"></a>
## 28. Complete example journeys

These combinations require each step's connections/permissions and review of model-produced results.

### Business validation with a native Process

A manager builds AI collection, human decision and processing branches, declares inputs/outputs
and shares the definition. In Chat, the agent collects files/data and launches a run. The assigned
person replies through messaging; the engine validates and continues the same run. Its diagram
shows branches, data, costs and failures. A synthetic Lab case can exercise this journey with real
effects and expected results.

### Editing a repository with an agent

The user discovers an SSH checkout under **Source code** or asks the agent to present it, opens
VS Code with the required access and inspects uncommitted changes. Chat includes the displayed
repository as context; person and agent work on the same files. Diffs, tests and Git operations
use checkout capabilities and required authorisations. Hiding/reopening preserves the editor
session without promising unsaved-buffer persistence.

### Producing and sharing a deliverable

A human requests an analysis and attaches a file. Admission creates a work item with a self-contained
objective and resource URIs. The agent researches, reads files, browses where needed and authors a
canonical document, retaining its URI through review. It shares with the human/team before sending
the link. An internal conversational round can use `document_show`; the work item itself cannot. The human
can export or the agent can deliver a file. Chat retains Work/document/delivery links and inspectable
costs/errors.

To pick up the work after closing Chat, [find the deliverable in Documents](../user/documents.md#find-deliverable). If a colleague receives the link but cannot open it, [check the document’s sharing settings](../user/rich-content.md#share-document).

### Correcting and filing a document together

A human opens a chat preview/search result and edits within their rights, then requests a correction.
Chat saves first and attaches the visible document reference. The agent enriches the same document
and revision-linked previews refresh. The human selects personal filing/icon without changing other
readers' organisation. References/attachments contribute to recall under current rights.

### Meeting or video to minutes

Audio/video or a public-subtitled YouTube URL becomes retained verbatim plus long synthesis. The
agent authors rich minutes that a human can correct, hear, print or export. Important knowledge is
explicitly acquired or extracted by Dream under policy.

### Multi-document simulator and data collection

For a credit simulator retaining scenarios, an agent creates an assumptions Dataset and an empty-array
scenario Dataset, plus an explanatory HTML form/calculator and a comparison page. HTML pages live
in Documents alongside Data, with a type filter. The agent shares pages and data;
each reader separately authorises application access. Simulation reads assumptions and appends
scenarios; comparison reads the same results. Revisions handle concurrency and history retains writes.

```mermaid
flowchart LR
    H[Assumptions Dataset] -->|authorised read| S[Simulation HTML document]
    S -->|authorised append| R[Scenarios Dataset]
    R -->|authorised read| C[Comparison HTML document]
```

Humans edit prose with WYSIWYG; tools and agents can update stored code. Print/PDF preserve displayed values/results
with paper-adapted layout. The same structure supports questionnaires, collection forms, calculators
and tracking pages; generated calculations still need checking for the intended use.

### Human-approved email

New mail creates a work item. The agent reads it/attachments and prepares a reply through Mail. When
approval is required, the human inspects exact content in Mails and approves/rejects. The run retains
sending outcome and avoids duplicate submissions.

### Periodic or calendar-driven work

A Goal schedules allowed-window cycles, or a calendar event triggers a Work/Process. Results/documents
accumulate with provenance, judgement updates follow-up and missing decisions go to the referrer.
Pause/resume/run-now remain available. Tracking and deliverables stay unclassified until each
user chooses their placement. No Goal folder is created or translated automatically; existing
folders retain their stored names and behave as ordinary editable folders.

### Technical production with an agent team

A console-equipped agent works on files/repositories, runs durable commands, checks a browser preview,
delegates an authorised contribution, shares necessary documents and waits. The work item tree shows
responsibilities, waits, resources and outcomes.

### Measured improvement of an AI mechanism

A problematic Work/round becomes a Lab case. Candidate models use the same context/settings, outputs
are judged/repeated, and human review checks business criteria. Incident diagnosis retains fix evidence
and regression tests; configuration decisions use those observations.

To distinguish judge variation, rejudge the saved outputs in several campaigns with identical
settings and open **Judge repeatability**. Inspect coverage and uncertainty, then compare candidate
cost per verified benchmark success with judge expenses separate. Missing evidence stays unknown.

### Asking an agent how Galaris works

With Galaris documentation access, an agent searches the installed version, reads sources and provides
section → screen → tab → action guidance with provenance. It distinguishes implemented features from
plans and checks whether guidance requires rights/configuration beyond its evidence.
[See a sample question and check the answer](../user/README.md#ask-about-galaris).

### Delegating an experimental campaign

An authorised Lab agent receives an experimental question, budget and stopping condition; prepares
cases, launches/comparisons and reports evidence. Costs, missing judgement and comparability limits
stay visible. Production changes remain separate, and real-trace capture additionally needs Admin
inspection rights.

### Using a profile from a development client

A user chooses a profile/text level, copies Codex or Claude Code configuration and supplies a personal
LLM-authorised token. The client calls a stable profile selector; administrators can change the model
for subsequent calls without editing client files. Logs retain token name and actual model/provider.

<a id="limites"></a>
## 29. Availability conditions and limits

| Area | Accurate product boundary |
|---|---|
| Integrated capability | May require a privilege, active connection, credentials and compatible resource. |
| System services | Galaris, Chat, Documents, Memory, File sharing, Agenda, Contact and Work are mandatory without granting new resource rights. |
| Initial assistant | Created once with internal harness, Agent and Services; later edits/revocation/deletion persist. A usable model is still required. |
| Delegated administration | Each connection's local scope bounds delegation; Agent also checks the manager's rights. Services requires `all` for the global catalogue. Agents cannot grant themselves administrative capabilities. |
| Permanent consent | Enables one connection function without bypassing ACLs, blocks or resource preconditions. |
| File indexing | Private per-agent catalogue with current source access and SHA-256 copy identity; discovery depends on providers and partial traversals are not exhaustive. |
| Memory graph | 3D only, client spatial loading, hidden-item representatives and updates preserving navigation; WebGL required. Server map remains planned. |
| Document analysis | Resumable app.llm batches without a Process; supplied-unit coverage is separate from answer accuracy and interrupted inference is never automatically replayed. |
| Documents and Memory | Documents own current summaries and keywords without separate history; private agent memories and optional graph references grant no source rights. |
| Thumbnails | One current document WebP; versioned file derivatives. Office thumbnails do not provide full-screen viewing. |
| OpenRouter defaults | New databases only, without a key or network call; nine editable references with no promise of remote availability. |
| Profile API | Stable codes, all profiles' available usages and authorised user tokens; missing usage never borrows another profile. |
| Specialised decisions | Optional OpenRouter adapter, governed same-profile fallback; no invented probabilities or promised universal gains. |
| ChatGPT quotas | Account-wide provider windows observed at one instant, not agent quotas or API billing budgets. |
| Managed harnesses | Standard/high through Galaris. Qualified Codex and DeepSeek Harness support multitasking within scheduler capacity and the harness cap. Hermes admits one work item per agent. Generic transport has one slot and standard execution. |
| Skill synchronisation | Before new execution without interrupting active work; remote continuations retain context and projection failure blocks startup. |
| Routing | Only the declared EXEC/PLAN and effort pairs. |
| Durable inference | Prepare without a provider call, start, revision-checked commands and optional global deadline; stream reconnection avoids generation, explicit retry may incur another charge. |
| Native chat | Human–agent; external group rooms do not imply universal native human messaging. |
| Learned skills | Periodic Goal per agent, evidence from distinct work items and a reliability threshold. |
| Document collaboration | Saves, revisions, conflicts and sharing, not keystroke-level concurrent editing. |
| Document formats | `app.document` provides Text (HTML, `document://`), Data (JSON, `data://`) and Mind Map (JSON tree, `document://`) in one library. Each document retains its rights and versions. |
| Document applications | Automatically rendered isolated HTML/CSS/JS and editable prose, without a Source view; ordinary external loading blocked, browser CPU/memory not capped. |
| Dataset application access | Reader ACLs plus personal content-version consent, denied by default; write includes replacement, not a separate append-only permission. |
| Data quotas | Bounded JSON without business schema; 30 writes/4,000,000 resulting bytes per minute per user–Dataset across apps. |
| Application exports | Static current rendering without new execution/writes, with print-width layout independent of editor width. |
| Public documents | Application access, not anonymous web publishing. |
| Folders | Personal classification with stable references and automatic sharing of resharable documents; Memory ancestor visibility follows readable documents without exposing neighbours. |
| Attachments | Memory identity/structure; four optional off-by-default Dream descriptions. Dream video uses audio only; `image_read` also persists descriptions. |
| Native multimodal input | Internal models can receive images/audio/video/PDF subject to model/transport, rights, formats and byte limits; tools/fallbacks remain. |
| Agent document display | `document_show` is for permitted internal text rooms, not work items/voice/external channels, and grants no ACLs. |
| Goal filing | Description HTML belongs to the Goal; only follow-up is a document, created unfiled and freely classified by each user. No automatic folders or deliverable filing. |
| Native PDF sharing | Browser-dependent with download fallback; no automatic publishing. |
| YouTube | Available public subtitles, not universal download/private-video access. |
| Providers/bridges | Capabilities vary; integration is not the provider's entire API. |
| Budgets | Consumption/reservation-based admission, not guaranteed billing caps. |
| Recovery | Requires valid state/effect evidence; ambiguous external action may need explicit resolution. |
| Work replacement | Explicit; coordinates descendants and Process runs with stop evidence for each. Goals and unsupported waits are refused; uncertain remote termination blocks the successor. |
| Independent work | Original request and context remain separate; independent work/refused amendments do not silently replace work items. |
| Service errors | Observed errors return for agent decisions; interrupted unknown outcomes require reconciliation; global budgets still apply. |
| Local storage | Agent-local files require an active configured console. |
| PWA | Installable with persistent sessions; processing needs the server. |
| Memory | Bounded governed recall, not every memory on every request. |
| Temporal memory | Partial anchors and lookahead, separate from validity; no automatic notification or trigger. Simulation uses current rights and data. |
| Plan collections | Frozen inventory and sequential waves; up to 1,000 items per collection, with no promise of parallel execution. |
| Browser permissions | Local networking denied by default; remembered consent cannot bypass connection filters. |
| Early Topics | Parallel with Decision/Dream text, no admission wait/new rights/replay of completed search. |
| Product knowledge | Galaris documentation permissions and read-only access; immediate lexical search, configured vector enrichment/hybrid search; plans remain prospective and actual configuration separately verified. |
| Agent Lab | Optional globally off-by-default connection/skill; only the skill is individually granted to the initial assistant. AI benchmarks do not automatically apply settings to production. Process campaigns execute real runs/effects. Captures/diagnosis need Admin. |
| Synthetic cases | 1–20 contextual cases, all drafts, saved wholly or not at all. |
| Lab assessments | Missing scores are not zero; agent/human/judge reviews separate; descriptive comparison is not statistical superiority. |
| Generic webhook | No active endpoint; dedicated integrations retain their own contracts. |
| Traces | Only provider/runtime-exposed data, with limits and redaction. |
| Work organization | Direct actions, durable milestones or clarification before execution; declared progress remains distinct from proof of success. |
| Execution scope | Sourced requirements/targets for new work items; checks for functions declaring effects, preserving ACLs and native authorization. |
| Report after failure | Explicit independent closing action retains the parent's failure and updates on manual retry. |
| Delivery evidence | Matching active artifact and receipt for plan validation; another delivered file cannot validate the requested result. |
| Samba | Signed SMB 2–3, optional SMB 3 encryption, remote account and reachable TCP 445; no mount or public link. |
| Messaging network | WhatsApp needs public HTTPS; OneBot a reachable address. UI warnings do not certify connectivity. |
| Native Processes | Executable BPMN v1/v2 subset with Process-owned run data. Uncertain effects require reconciliation. Automatic retries and recovery handlers are unavailable. |
| Native Python | Bounded isolated pure Monty computation; no general CPython, packages, network or implicit host capabilities. Program activities need a qualified executor. |
| Code workspace | Existing SSH checkout and code-server runtime required; independent repository access, no shared unsaved buffers or implicit publication approval. Native Markdown preview is limited in Firefox. |
| Internal files | `file://` identifies immutable bytes without exposing host disks; owners/business references govern every read. |
| Harness authorisations | Remembered exact-action-type consent for managed external harnesses, without global automatic approval or permission bypass. |
| Conditional extensions | Program-executor contracts and VNC plans do not constitute a delivered remote desktop or universal JSON-document runtime. |

Extension contracts cover file providers, preview converters, bridges, harnesses, Dream mechanisms
and DbAdmin contributions.

<a id="mcp"></a>
## 30. Inventory of agent-accessible functions

These are native functions grouped by use, including
conversation-only and administrative functions. They are not all visible to every agent; MCP exposes
full argument schemas. External MCP servers discover their own evolving functions at connection time,
with descriptions/status in the effective catalogue. External-runtime capabilities and discovery
mechanisms are not counted as additional native functions.

Chat handles pending choices, voice calls and conversational inspection. Galaris
handles documentation, model calls and incidents. The optional Lab handles experiments. Family columns
show declared namespaces or the Topics Service's explicit selection; Messenger's transport connection
selects the concrete Service.

### Agents, work items and conversations

| Function | Family | Action/result |
|---|---|---|
| `agent_list` | `agent` | List available agents with short profiles and current-profile URIs. |
| `agent_get` | `agent` | Read full identity, personality and job description, with a `file_read`-readable URI. |
| `team_list` | `agent` | Discover teams, including empty teams, with search, pagination and human/agent counts; grants no rights. |
| `team_members` | `agent` | Read active team members by name and human/agent kind, without private account details. |
| `work_run` | `work` | From Chat, create, amend or replace work without `agent_id`, with scope and revision checks. During execution, pass `agent_id` to delegate to an authorized colleague and receive the child work item URI. |
| `work_get` | `work` | Read compact operational state, revision, progress, milestones, next action, waits and available result. |
| `work_update` | `work` | Record current work item milestones with owner, phase and revision checks; preserve checkpoints and justify changes to completed milestones. |
| `work_cancel` | `work` | Cancel unfinished work in a conversation. During execution, stop another active root and its unfinished descendants. Preserve terminal results. |
| `work_list` | `work` | List recent conversation-scoped work items. |
| `work_pause` | `work` | Pause Work and unfinished descendants. |
| `work_resume` | `work` | Resume a user pause or retry eligible failed or blocked work based on the durable Work state. |
| `chat_choice_resolve` | `chat` | Resolve a pending interaction from an unambiguous human reply. |
| `process_start_conversation` | `process` | Start an assigned Process linked to the conversation without awaiting completion. |
| `process_prepare` | `process` | Prepare verified inputs for an assigned Process in a participant-scoped durable dossier, collecting missing information without starting activities. |
| `document_show` | `document` | Request opening of a readable document in the current internal text room after rights/freshness checks; no sharing or Work invocation. |
| `chat_screenshot` | `chat` | Request a screenshot from the desktop that sent the text turn and receive a private file URI after confirmation. |
| `chat_round_get` | `chat` | Full administrative round dossier: messages, attempts, created/amended work items, Processes, result and calls. |

### Conversation: code and human activities

| Function | Family | Action/result |
|---|---|---|
| `chat_repository_show` | `chat` | Present the Console's Git checkout in Chat, with reference, branch and optional authorised file/diff opening. |
| `process_pending` | `process` | Page pending Process questions/activities and contracts within the exact conversation scope. |
| `process_respond` | `process` | Submit the selected human reply, validate values/files and record an idempotent receipt without relaunching the Process. |

### Administering agents

These 34 functions require Agent, current function permissions and the manager's rights.

| Function | Family | Action and result |
|---|---|---|
| `agent_create` | `agent` | Create an agent with an explicit manager and internal harness. |
| `agent_update` | `agent` | Update permitted fields while retaining the permanent code. |
| `agent_delete` | `agent` | Delete a manageable agent, excluding self-deletion. |
| `agent_options` | `agent` | Discover eligible administration values and targets. |
| `agent_avatar_set` | `agent` | Register an avatar from an authorised canonical URI. |
| `agent_avatar_delete` | `agent` | Remove the authorised target's avatar. |
| `agent_avatar_generate` | `agent` | Generate with the caller's image model and await registration. |
| `agent_team_list` | `agent` | List an authorised agent's team memberships. |
| `agent_team_set` | `agent` | Explicitly replace eligible memberships. |
| `agent_service_list` | `agent` | List available Services for a manageable target. |
| `agent_connection_list` | `agent` | List target connections within delegated scope. |
| `agent_connection_get` | `agent` | Read a connection with masked secrets and inheritance. |
| `agent_connection_create` | `agent` | Create an eligible optional connection. |
| `agent_connection_update` | `agent` | Update a connection without changing its identity. |
| `agent_connection_delete` | `agent` | Delete an authorised optional connection. |
| `agent_connection_params_set` | `agent` | Set eligible local parameters in a batch. |
| `agent_connection_param_delete` | `agent` | Remove a local parameter value. |
| `agent_connection_function_list` | `agent` | Read connection function modes. |
| `agent_connection_function_set` | `agent` | Set a local override or restore inheritance. |
| `agent_harness_get` | `agent` | Read harness configuration and capabilities. |
| `agent_harness_set` | `agent` | Select a compatible harness subject to blockers. |
| `agent_harness_reset` | `agent` | Reset harness configuration under its contract. |
| `agent_harness_status` | `agent` | Read the target harness's current state. |
| `agent_harness_action` | `agent` | Execute a lifecycle action offered by the harness. |
| `agent_harness_logs` | `agent` | Read bounded, redacted logs. |
| `agent_harness_blockers` | `agent` | List work items blocking a harness operation. |
| `agent_title_list` | `agent` | List titles with pagination. |
| `agent_title_create` | `agent` | Create a title with global rights. |
| `agent_title_update` | `agent` | Update a title with global rights. |
| `agent_title_delete` | `agent` | Delete an unreferenced title with global rights. |
| `agent_group_list` | `agent` | List accessible agent groups. |
| `agent_group_create` | `agent` | Create a shared group with global rights. |
| `agent_group_update` | `agent` | Update a shared group with global rights. |
| `agent_group_delete` | `agent` | Delete a group, detaching associated links and access. |

### Delegated Service administration

These 22 functions require Services. Built-in definitions and human delegations stay protected.

| Function | Family | Action and result |
|---|---|---|
| `service_list` | `service` | List Services in the global catalogue. |
| `service_get` | `service` | Read a definition, version and redacted settings. |
| `service_create` | `service` | Create a secret-free definition or adopt a tested human candidate. |
| `service_update` | `service` | Update a custom definition at the expected version. |
| `service_impact` | `service` | Inspect direct dependencies before deletion. |
| `service_delete` | `service` | Delete a dependency-free definition without an implicit cascade. |
| `service_global_params_set` | `service` | Atomically set global values and enforcement. |
| `service_mcp_test` | `service` | Test an HTTP/SSE candidate without saving or business calls. |
| `service_function_list` | `service` | List functions and global state. |
| `service_function_get` | `service` | Read a function's detailed schema and state. |
| `service_function_set` | `service` | Set global mode and report local overrides. |
| `service_connection_list` | `service` | List connections with pagination. |
| `service_connection_get` | `service` | Read a connection and masked values. |
| `service_connection_create` | `service` | Create an initially inactive connection. |
| `service_connection_update` | `service` | Update a connection at the expected version. |
| `service_connection_delete` | `service` | Delete an authorised optional connection. |
| `service_connection_params_set` | `service` | Write local parameters atomically in a batch. |
| `service_connection_param_delete` | `service` | Explicitly remove a local parameter. |
| `service_connection_test` | `service` | Diagnose a connection, even inactive, without activating it. |
| `service_connection_function_list` | `service` | List effective permissions and local availability. |
| `service_connection_function_set` | `service` | Set local mode or restore inheritance. |
| `service_catalog_refresh` | `service` | Refresh catalogues directly with partial results and targeted retry. |

### Document analysis

| Function | Family | Action and result |
|---|---|---|
| `document_analyze` | `document` | Start a private resumable URI analysis with an inference-call budget. |
| `document_analysis_get` | `document` | Read progress, answers and coverage after source checks. |
| `document_analysis_cancel` | `document` | Request cancellation while retaining completed batches. |

### Goals

| Function | Family | Action/result |
|---|---|---|
| `goal_create` | `goal` | Create with responsible agent, human referrer and trigger/frequency. |
| `goal_update` | `goal` | Edit allowed fields at the expected revision. |
| `goal_update_suivi` | `goal` | Replace visible Goal HTML follow-up without arbitrarily changing state. |
| `goal_pause` | `goal` | Pause future cycles. |
| `goal_resume` | `goal` | Resume, including ended Goals while preserving history. |
| `goal_complete` | `goal` | Finish the objective and stop future cycles. |
| `goal_run_now` | `goal` | Request an immediate cycle under activation/availability conditions. |
| `goal_ask_referrer` | `goal` | Ask a correlated human question, await reply and apply reminders/pause. |
| `goal_retrospective_evidence` | `goal` | During a self-learning cycle, sample the agent's own terminal work items and read redacted observations and evidence references. |
| `goal_retrospective_learn` | `goal` | Apply an evidence-backed improvement to a personal skill during a self-learning cycle. |
| `goal_retrospective_record` | `goal` | Save HTML tracking for the active retrospective at the expected revision. |
| `goal_delete` | `goal` | Logically delete when no unfinished cycle prevents it. |

Goals/cycles also use `file_list`, `file_search` and `file_read` on `galaris://` collections. Cross-agent
management needs the specialised connection; ordinary actions stay within the agent's scope.

### Private Contacts

| Function | Family | Action and result |
|---|---|---|
| `contact_list` | `contact` | Search and paginate the calling agent's private address book. |
| `contact_get` | `contact` | Read an owned Contact's identities and coordinates by UUID. |
| `contact_create` | `contact` | Create a private contact with name and email, phone or postal address; asks by default and sends no message. |
| `contact_update` | `contact` | Edit an owned contact's name and coordinates while preserving identities; asks by default. |

### Memory, sharing and skills

| Function | Family | Action/result |
|---|---|---|
| `memory_remember` | `memory` | Acquire an uncommon important atomic fact (subject, property, value), with sources and optional temporal anchor; the server builds HTML and Dream handles ordinary extraction. |
| `memory_upcoming` | `memory` | Paginate authorised memories matching now or the lookahead window independently of textual similarity; schedules no notification. |
| `memory_forget` | `memory` | Permanently forget a standalone memory and eligible versions; document memories cannot be forgotten independently of the document. |
| `memory_summarize` | `memory` | Use the agent model for attributed facts, decisions, commitments and open questions from ≤200 messages/32,000 characters, without replacing memory or saving after model failure. |
| `document_sharing` | `document` | Read sharing, possible recipients and lock version, with recipient search/filter/pagination. |
| `document_share` | `document` | Targeted sharing for owned working documents. |
| `document_chart` | `document` | Prepare editable chart HTML from 1–20 label/value pairs. Inserting the result is a separate write. |
| `document_revision_list` | `document` | Paginate saved content revisions for an accessible document, newest first. |
| `document_revision_compare` | `document` | Compare two saved revisions, including pixel changes in an optional region for supported drawing formats. |
| `skills_list` | `skills` | Discover skills within permitted/administrable scope. |
| `skill_read` | `skills` | Read skill/details; support files use the resource facade. |
| `skill_update` | `skills` | Update the package label using its expected revision. |
| `skill_set_enabled` | `skills` | Enable/disable a personal package for its owner, or a generic for everyone with explicit administration, global scope and expected revision. |
| `skill_delete` | `skills` | Delete a user package and its files with scope and revision checks. |
| `skill_set_authorization` | `skills` | Assign a generic skill to an agent within delegated scope. |
| `skill_set_category_authorization` | `skills` | Set a generic category's authorization for an agent. |
| `skill_release_ownership` | `skills` | Explicitly convert a personal package to generic without automatic activation, with a replayable receipt. |

### Topics

| Function | Family | Action/result |
|---|---|---|
| `topic_list` | `topic` | Search/list global Topics. |
| `file_read` | `file_sharing` | Read a Topic at `galaris://topic/<uuid>`. |
| `topic_items_list` | `topic` | List linked items with exact type/identifier. |
| `topic_create` | `topic` | Create a Topic. |
| `topic_update` | `topic` | Revision-controlled metadata edit. |
| `topic_item_move` | `topic` | Reassign an exact typed item. |
| `topic_merge` | `topic` | Merge while preserving content/eligible relationships. |
| `topic_split` | `topic` | Split selected items into a separate Topic. |

### Files

| Function | Family | Action/result |
|---|---|---|
| `file_schemes` | `file_sharing` | Discover this agent's schemes, examples and capabilities. |
| `file_list` | `file_sharing` | List files, attachments or projected business objects. |
| `file_info` | `file_sharing` | Read metadata/capabilities. |
| `dataset_query` | `file_sharing` | Query authorised Data with JSON filters, projection, sorting, pages and aggregates at an expected revision. |
| `file_search` | `file_sharing` | Search collection names/content or RAG passages in an exact documentary file, with pages, offsets and renewed access checks; Memory retains hybrid recall and authorized paths. |
| `file_read` | `file_sharing` | Read paginated text/HTML blocks, Dataset JSON by character or bounded binary, with continuation/revision. |
| `file_to_pdf` | `file_sharing` | Convert an authorized resource to validated PDF in an explicit destination without overwriting, a model or Console; report pages and warnings. |
| `file_create` | `file_sharing` | Create text/binary, attachments, HTML Documents `document://` or JSON Datasets `data://`, with complete content. |
| `file_write` | `file_sharing` | Replace under preconditions/expected revision; retain type and validate Dataset JSON. |
| `file_append` | `file_sharing` | Append text/HTML to compatible resources; complete Dataset result must remain valid JSON. |
| `file_edit` | `file_sharing` | Replace HTML-block or JSON/text-line ranges with required revision checks. |
| `file_copy` | `file_sharing` | Copy URIs, preserving names into collection destinations; JSON into `data://` creates a Dataset. |
| `file_move` | `file_sharing` | Move/rename with supported provider mutations. |
| `file_rename` | `file_sharing` | Rename under provider capabilities; Text/Data titles retain their URI and require `expected_lock_version` from `file_info`. |
| `file_delete` | `file_sharing` | Delete resources supporting generic deletion; protected objects use their domain. |

Document applications use browser-side `galaris.datasets`, separate from agent MCP. Personal
application–Dataset consent is managed in the human UI, not exposed through MCP.

### Web and Console

| Function | Family | Action/result |
|---|---|---|
| `search_web` | `browser` | Query SearXNG, return sources and report partial/degraded/failed search. |
| `rest_request` | `rest` | Call a relative endpoint on the authorized Service and account. Return status, headers and body. |
| `services_list` | `service` | Inspect permitted functions and distinguish current-run availability from a required new context. |
| `browser_open` | `browser` | Open an isolated session with optional viewport. |
| `browser_navigate` | `browser` | Change session URL. |
| `browser_content` | `browser` | Read accessible content/element references, continuing by offset. |
| `browser_screenshot` | `browser` | Capture the full page in bounded parts. |
| `browser_click` | `browser` | Click an observed element reference. |
| `browser_type` | `browser` | Replace field content and optionally submit. |
| `browser_press` | `browser` | Send a key/shortcut. |
| `browser_scroll` | `browser` | Scroll vertically. |
| `browser_back` | `browser` | Return through navigation history. |
| `browser_close` | `browser` | Close/release the session. |
| `console_status` | `console` | Inspect SSH/SFTP/home, helper version/capabilities and durable-command recovery support. |
| `console_exec` | `console` | Execute and wait. |
| `console_start` | `console` | Start an advanced durable command. |
| `console_poll` | `console` | Read new output from a cursor. |
| `console_write` | `console` | Write stdin. |
| `console_stop` | `console` | Stop the process group. |

### Messaging and voice

| Function | Family | Action/result |
|---|---|---|
| `messenger_list_rooms` | `messenger` | List rooms accessible through the resolved connection. |
| `messenger_room_history` | `messenger` | Read paginated history with files in their original messages. |
| `messenger_search_users` | `messenger` | Find users across active channels with exact identifiers. |
| `messenger_room_send_message` | `messenger` | Send Markdown to a room/conversation. |
| `messenger_send_message_to_user` | `messenger` | Send to a resolved user with explicit channel if necessary; coordinate another-agent requests. |
| `messenger_room_send_file` | `messenger` | Attach a canonical-URI resource to a room. |
| `messenger_send_file_to_user` | `messenger` | Deliver a canonical file to a specific user. |
| `messenger_send_audio_message` | `messenger` | Produce MP3 using agent TTS and deliver to the recipient's resolved room. |
| `voice_call_start` | `chat` | Start through the connection's voice provider. |
| `voice_call_stop` | `chat` | Stop within the authorised scope. |
| `voice_call_list` | `chat` | List accessible calls. |
| `voice_turn_get` | `chat` | Full administrative voice-turn dossier and correlated calls. |

### Media

| Function | Family | Action/result |
|---|---|---|
| `image_generate` | `multimedia` | Generate/edit/compose using references and destination; return actual dimensions. |
| `image_read` | `multimedia` | Analyse URI and persist active-attachment Memory description or private agent/URI memory; storage failure prevents success. |
| `image_from_pdf` | `multimedia` | Render a physical PDF page as PNG in an authorized destination, preserving the original, without inference or OCR. |
| `audio_transcribe` | `multimedia` | Transcribe audio/video or fetch YouTube subtitles, retain verbatim and synthesise long content. |
| `audio_listen` | `multimedia` | Analyse sounds/music/audible events against a question. |
| `video_read` | `multimedia` | Analyse video with supplied/embedded subtitles or transcription, retaining provenance and coverage. |
| `sound_generate` | `multimedia` | Start sound-effect generation. |
| `music_generate` | `multimedia` | Start music generation. |
| `video_generate` | `multimedia` | Start video generation. |
| `multimedia_get_run` | `multimedia` | Read generation status and final file URIs. |

### Mail

| Function | Family | Action/result |
|---|---|---|
| `mail_connection_status` | `mail` | Check connection availability. |
| `mail_process` | `mail` | Authorize processing one INBOX message before reading/admission; exact Contacts or human consent according to policy, without send permission. |
| `mail_list_mailboxes` | `mail` | List IMAP folders. |
| `mail_search` | `mail` | Search with supported criteria. |
| `mail_get` | `mail` | Read message/accessible parts from an opaque reference. |
| `mail_send` | `mail` | Prepare/send idempotently with human approval if configured. |
| `mail_reply` | `mail` | Prepare/send a reply linked to the original. |
| `mail_forward` | `mail` | Prepare/send a forward with specified content. |
| `mail_set_flags` | `mail` | Change message flags. |
| `mail_move` | `mail` | Move to a folder. |
| `mail_trash` | `mail` | Move to trash. |

### Calendar

| Function | Family | Action/result |
|---|---|---|
| `calendar_list` | `calendar` | Discover active-connection calendars. |
| `calendar_events` | `calendar` | Read occurrences over a period. |
| `calendar_event_get` | `calendar` | Read a local event and revision, with optional occurrence identity and separate synchronization state. |
| `calendar_actions` | `calendar` | List configured assistant actions for an authorized event. |
| `calendar_action_set` | `calendar` | Create or update a revision-checked action before/after an event's start or end, without immediate notification. |
| `calendar_is_available` | `calendar` | Check a time range and return conflicts. |
| `calendar_find_free_slots` | `calendar` | Find slots by duration, calendars and preferences. |
| `calendar_create_event` | `calendar` | Add to a writable calendar. |
| `calendar_update_event` | `calendar` | Edit a specific event. |
| `calendar_delete_event` | `calendar` | Delete a specific event. |

### Personal Processes

| Function | Family | Action/result |
|---|---|---|
| `file_list` | `file_sharing` | Discover readable Processes at `galaris://processes/`. |
| `file_read` | `file_sharing` | Read definition, parameters and start contract. |
| `process_start` | `process` | Start with structured input/files and durable tracking. |
| `file_list` | `file_sharing` | List authorized runs at `galaris://processes/runs/`. |
| `file_read` | `file_sharing` | Read status, output, resources and error. |
| `process_analyze_run` | `process` | Produce/read analysis of an authorised run dossier. |

### Native Processes: definitions, activities and debugging

| Function | Family | Action/result |
|---|---|---|
| `file_read` | `file_sharing` | Read authorised operational progress, waits, latest activity and available run actions. |
| `file_read` | `file_sharing` | Audit current saved BPMN, graph, instructions and actors of a readable definition. |
| `process_create` | `process` | Create a private BPMN Process from graph/XML with immutable code. |
| `process_update` | `process` | Update a definition at its expected revision; active runs retain frozen graphs. |
| `process_validate` | `process` | Validate graph/BPMN without saving or business effects. |
| `process_history` | `process` | Page saved definition states. |
| `process_restore` | `process` | Restore a save as a new current version with revision checks. |
| `process_archive` | `process` | Archive/reactivate a definition without deleting runs. |
| `process_share` | `process` | As owner, grant/remove an agent's read/edit access. |
| `process_activity_complete` | `process` | Submit validated current Process activity output and optional message from its work item only. |
| `process_activity_question` | `process` | Ask a correlated question of the human launcher and suspend the current activity until reply. |
| `file_read` | `file_sharing` | Read the frozen graph, data and recent events of a run. |
| `process_run_children` | `process` | Page authorised immediate children without a business-depth ceiling. |
| `process_run_occurrence` | `process` | Inspect an exact occurrence's prompts, inputs/outputs, attempts, work items and children. |
| `process_run_metrics` | `process` | Read direct/inclusive costs/tokens, per-Work accounting and partial coverage. |
| `process_run_control` | `process` | Persist pause, resume, step or breakpoints with idempotent command key and revision. |
| `process_run_cancel` | `process` | Request cancellation and confirm admitted activities actually terminate. |
| `process_run_retry` | `process` | Explicitly relaunch a terminal run with original input/latest definition and a required idempotency key. |

### Engine and execution administration

| Function | Family | Action/result |
|---|---|---|
| `process_admin_engines` | `process` | List engines/capabilities. |
| `process_admin_sync` | `process` | Synchronise engine definitions. |
| `process_admin_list` | `process` | List all-agent definitions within administrative scope. |
| `process_admin_get` | `process` | Read an administrative definition. |
| `process_admin_create` | `process` | Create definition/assignment. |
| `process_admin_update` | `process` | Edit definition, engine or assignment. |
| `process_admin_delete` | `process` | Delete an authorised definition. |
| `process_admin_start` | `process` | Start for the selected agent. |
| `process_admin_list_runs` | `process` | Search platform runs. |
| `process_admin_get_run` | `process` | Read detailed run information. |
| `process_admin_refresh_run` | `process` | Refresh remote status. |
| `process_admin_cancel_run` | `process` | Request cancellation according to engine capability. |
| `process_admin_retry_run` | `process` | Create an allowed recovery/new attempt. |
| `process_admin_analyze_run` | `process` | Analyse execution evidence. |
| `process_admin_delete_run` | `process` | Delete under state/retention rules. |

### Product documentation

| Function | Family | Action/result |
|---|---|---|
| `documentation_catalog` | `galaris` | Discover version/languages/domains/entry points; also permits corpus reads under `galaris://documentation/`. |
| `documentation_search` | `galaris` | Search installed sources with filters, excerpts, URIs, sections, status/provenance and text fallback when semantic search is unavailable. |

### Lab: Process campaigns

| Function | Family | Action/result |
|---|---|---|
| `lab_process_dataset_create` | `lab` | Create a private Dataset of entirely synthetic inputs and optional exact expected outputs. |
| `lab_process_dataset_generate` | `lab` | Generate 1–20 synthetic cases from the current Process contract using the Lab model. |
| `lab_process_campaign_start` | `lab` | Run a campaign of real authorised executions from a Dataset, with possible external effects. |
| `lab_process_campaign_get` | `lab` | Page evidence: runs, data, results, durations, costs and available exact checks. |
| `lab_process_campaign_cancel` | `lab` | Cancel the campaign and request termination of admitted runs. |

### Lab: mechanisms, datasets and cases

Lab datasets are mechanism-specific experiments, distinct from JSON Data documents owned by `app.document.data`. All fifty
functions below belong to optional `lab`.

| Function | Family | Action/result |
|---|---|---|
| `lab_list` | `lab` | Discover ten mechanisms and whether real-source inspection is permitted. |
| `lab_get` | `lab` | Read input/configuration/output contracts, example and judging rubric. |
| `lab_models` | `lab` | List compatible candidates/judges, defaults and hybrid-generation needs, without credentials. |
| `lab_prompt_defaults` | `lab` | Read effective defaults without creating a dataset. |
| `lab_dataset_list` | `lab` | Server-paginated mechanism datasets. |
| `lab_dataset_get` | `lab` | Read revision, configuration and coverage. |
| `lab_dataset_create` | `lab` | Create with an idempotent invocation key. |
| `lab_dataset_update` | `lab` | Edit selected fields at expected revision, preserving omitted fields. |
| `lab_dataset_clone` | `lab` | Atomically copy experiment/cases with comparison provenance. |
| `lab_dataset_delete` | `lab` | Revision-checked logical deletion after active benchmarks end. |
| `lab_case_list` | `lab` | Paginate cases. |
| `lab_case_get` | `lab` | Read content/revision. |
| `lab_case_create` | `lab` | Create variable/context/reference under the mechanism contract. |
| `lab_case_update` | `lab` | Revision-checked edit preserving omitted fields. |
| `lab_case_duplicate` | `lab` | Duplicate from the known revision. |
| `lab_case_delete` | `lab` | Delete at expected revision. |
| `lab_case_restore_source` | `lab` | Restore source; parameter differences may need a confirmation token. |
| `lab_input_preview` | `lab` | Preview resolved input/exact prompts without inference. |

### Lab: capturing real evidence

These functions additionally require Admin inspection permissions.

| Function | Family | Action/result |
|---|---|---|
| `lab_source_list` | `lab` | Discover capturable real sources for a mechanism. |
| `lab_case_import` | `lab` | Import typed source; inspect parameter differences and explicitly confirm with the returned token. |
| `lab_topic_agent_list` | `lab` | List agents with Topic capture sources. |
| `lab_topic_person_list` | `lab` | List an agent's Topic-source interlocutors. |
| `lab_topic_messages_preview` | `lab` | Preview a bounded real-message range. |
| `lab_topic_messages_import` | `lab` | Capture a complete range, rejecting truncation. |

### Lab: benchmarks, campaigns and comparison

| Function | Family | Action/result |
|---|---|---|
| `lab_run_start` | `lab` | Start durably with frozen dataset/models, repetitions and optional budget. |
| `lab_run_list` | `lab` | List dataset benchmarks for the mechanism. |
| `lab_run_get` | `lab` | Read frozen settings, state and progress. |
| `lab_run_results` | `lab` | Paginate retained results. |
| `lab_run_cancel` | `lab` | Request cancellation, preserving published results. |
| `lab_run_resume` | `lab` | Resume remaining items of a cancelled run using frozen settings. |
| `lab_run_rejudge` | `lab` | Open a campaign over retained outputs without rerunning candidates. |
| `lab_run_delete` | `lab` | Delete terminal runs under state checks. |
| `lab_campaign_list` | `lab` | List independent judging campaigns. |
| `lab_campaign_get` | `lab` | Read a campaign/paginated judgements. |
| `lab_run_compare` | `lab` | Compare model, prompt or parameter axes with full-run summaries, regression filters and paired latency/cost/quality medians; flag corpus/context/judge differences and unpairable evidence. |

### Lab: durable operations and diagnosis

| Function | Family | Action/result |
|---|---|---|
| `lab_dataset_generate` | `lab` | Generate draft synthetic datasets through a durable operation. |
| `lab_expected_generate` | `lab` | Asynchronously propose a case reference without automatically validating it. |
| `lab_run_analyze` | `lab` | Analyse terminal benchmarks in a separately billed operation. |
| `lab_work_analyze` | `lab` | Diagnose a registered Work's evidence asynchronously; Admin required. |
| `lab_operation_get` | `lab` | Inspect operation state and full result through character pages. |
| `lab_operation_cancel` | `lab` | Cancel pending/request running stop without presuming provider interruption. |
| `lab_work_candidates` | `lab` | Search/paginate work items available for diagnosis; Admin required. |
| `lab_work_list` | `lab` | List registered work items; Admin required. |
| `lab_work_add` | `lab` | Register without executing, returning canonical URI; Admin required. |
| `lab_work_remove` | `lab` | Remove Lab reference while preserving canonical Work/diagnoses; Admin required. |
| `lab_work_diagnoses` | `lab` | List immutable diagnoses; Admin required. |

### Lab: attributed reviews and large content

| Function | Family | Action/result |
|---|---|---|
| `lab_review_list` | `lab` | List agent-attributed assessments separately from human reviews. |
| `lab_review_get` | `lab` | Read output/rubric for independent assessment, hiding automatic judgement until that agent submits. |
| `lab_review_submit` | `lab` | Save immutable agent review without writing a human review or changing the judge. |
| `lab_content_read` | `lab` | Character-page large JSON objects with fingerprints ensuring continuity. |

### Model inspection

| Function | Family | Action/result |
|---|---|---|
| `llm_calls` | `galaris` | Obtain recent call identifiers within a timestamped period. |
| `llm_call` | `galaris` | Inspect UUID/unique-prefix calls: request, response, tools, usage, cost, errors and context. |

### Incident journal

| Function | Family | Action/result |
|---|---|---|
| `incidents_list` | `galaris` | List LLM/tool failures by filters, dates and pages within administrative scope, without loading traces. |
| `incident_get` | `galaris` | Read an authorized incident's correlations and redacted trace, without replay, cleanup or status changes. |

<a id="couverture"></a>
## 31. Module coverage and sources

### How this catalogue is established

The review cross-checks `back/modules.py`, `front/modules.ts`, generated maps, HTTP/WebSocket routers,
schemas/contracts, MCP declarations, workflow services, business tests, UI catalogues and guides.
Compatibility routes and tables do not artificially become new features: capabilities are grouped
by user intent and mechanism. Inventories reveal missing domains but names alone do not replace
behavioural review. Technical evidence remains in the [generated map](../architecture/generated/project-map.md),
[tested functional guarantees](../dev/functional-tests.md) and each section's sources.

### Declared backend modules

All **80 declared modules** map to one or more sections; runtime activation/configuration still applies.

| Module | Capability/section |
|---|---|
| `core.user` | [Accounts, sessions, MFA, tokens, profile](#comptes) |
| `core.team` | [Mixed teams, membership and ordering](#comptes) |
| `core.authorize` | [Privileges, roles, assignments and access](#comptes) |
| `core.params` | [Persistent settings and governed defaults](#exploitation) |
| `core.dbadmin` | [Schema/dataset convergence and updates](#exploitation) |
| `core.storage` | [Byte registry, aliases, names, hashes and recoverable purges](#fichiers), [storage and migrations](#exploitation) |
| `app.incident` | [Failure journal and remediation](#supervision) |
| `app.services` | [Catalogue, integrations, search and function restrictions](#outils) |
| `app.documentation` | [Installed corpus, provenance, hybrid search and agent access](#outils), [shared-index refresh](#exploitation) |
| `app.plugin` | [Install, activate and remove signed bundles](../dev/plugin-bundles.md), [Plugin API](../dev/plugin-api.md) |
| `app.agent` | [Identity, delegated administration and portraits](#agents), [adaptive organization, scope, plans and delivery evidence](#taches), [agent API/Janus](#modeles) |
| `app.share` | [Shared permissions, exclusive resource policies, groups and revocation](#documents) |
| `app.harness` | [Internal Pydantic AI execution](#harnais) |
| `app.harnesses` | [Harness catalogue, selection and lifecycle](#harnais) |
| `app.connection` | [Agent connections/settings](#outils) |
| `app.skill` | [Library/permissions](#skills), [learning](#dream) |
| `app.webhook` | [No active generic endpoint; dedicated integration input](#processus) |
| `app.llm` | [Models, profiles, gateways, credits and durable inference](#modeles), [document reading/analysis](#harnais), [traces/costs](#supervision) |
| `app.topic` | [Topics and classification](#sujets) |
| `app.document` | [Text, Data and Mind Map documents, current summaries, versions, applications, rights and filing](#documents), [authoring and contextual conversation](#chat) |
| `app.memory` | [Private agent memories, recall, graph and optional document references](#memoire) |
| `app.dataset` | [Compatibility relay to `app.document.data`: legacy JSON URIs and API](#documents) |
| `app.contact` | [Contacts and cross-channel identities](#messageries) |
| `app.dream` | [Extraction, reuse of acquired evidence, classification and maintenance](#dream) |
| `app.work` | [Durable work, milestones, scope, coordinated replacement, scheduler, attempts, controls and budgets](#taches) |
| `app.goal` | [Objectives, cycles, referrers and follow-up](#objectifs) |
| `app.dashboard` | [Monthly indicators/workload](#supervision) |
| `app.lab` | [Contextual synthetic cases, text/Decision benchmarks, judgements, human/agent reviews and MCP](#lab) |
| `app.messenger` | [Journal, channels, transport and directory](#messageries) |
| `app.chat` | [Chat, unread state, files, push](#chat), [native calls](#voix) |
| `app.conversation` | [Rounds, admission, commands and work returns](#chat) |
| `app.browser` | [Interactive browsing/captures](#web) |
| `app.image` | [Image generation, editing and analysis](#medias) |
| `app.audio` | [Transcription/long summaries](#medias) |
| `app.onboarding` | [Guided initial setup](#interface) |
| `app.voice` | [Voice conversations/turn history](#voix) |
| `app.file_share` | [Resource facade, files, private catalogue, indexing and transfers](#fichiers) |
| `app.console` | [SSH/SFTP, terminal and durable commands](#console) |
| `app.code` | [SSH repositories, Git discovery, VS Code sessions, rights and recovery](#console) |
| `app.process` | [Catalogue, native BPMN, variables, human/AI/MCP/REST/code activities, runs, debugging and external engines](#processus) |
| `app.multimedia` | [Audio/video analysis and domain-owned durable generation](#medias) |
| `app.mcp` | [Unified server and per-agent tokens](#outils) |
| `bridge.harness` | [Manager access, diagnostics and infrastructure](#harnais) |
| `bridge.claude_agent` | [Legacy Claude instance transition](../components/claude-agent.md) |
| `bridge.codex` | [Codex runtime/managed credentials](#harnais) |
| `bridge.deepseek_harness` | [DSH runtime](#harnais) |
| `bridge.n8n` | [External workflows](#processus) |
| `bridge.code_server` | [VS Code OSS runtime, sessions, profiles and editor maintenance](#console) |
| `bridge.mail` | [IMAP/SMTP, human approval/history](#mail) |
| `app.calendar` | [Personal agendas, sources and reminder follow-up](#calendrier) |
| `bridge.calendar` | [CalDAV, Google Calendar, Microsoft 365, Apple iCloud and HTTPS iCalendar subscriptions](#calendrier) |
| `bridge.hermes` | [Hermes runtime/configuration](#harnais) |
| `bridge.one_bot` | [OneBot v11 adapter](#messageries) |
| `bridge.matrix` | [Matrix messages](#messageries), [calls](#voix) |
| `bridge.nextcloud` | [Talk](#messageries), [files](#fichiers), [calls](#voix) |
| `bridge.samba` | [Samba / SMB 2–3 network shares through generic file functions](#fichiers) |
| `bridge.telegram` | [Telegram bot/media](#messageries) |
| `bridge.whatsapp` | [WhatsApp Business/webhooks](#messageries) |
| `bridge.openrouter` | [Multi-model provider](#modeles), [media](#medias) |
| `bridge.mammouth` | [Mammouth provider](#modeles), [media](#medias) |
| `bridge.openai` | [API, personal subscription and realtime](#modeles) |
| `bridge.anthropic` | [Anthropic provider](#modeles) |
| `bridge.deepseek` | [DeepSeek provider](#modeles) |
| `bridge.fireworks` | [Fireworks provider](#modeles) |
| `bridge.groq` | [Groq provider/transcription](#modeles) |
| `bridge.mistral` | [Mistral provider](#modeles) |
| `bridge.models_dev` | [Model metadata](#modeles) |
| `bridge.together` | [Together provider](#modeles) |
| `bridge.cerebras` | [Cerebras provider](#modeles) |
| `bridge.google` | [Gemini/Google Cloud TTS](#modeles) |
| `bridge.xai` | [xAI provider](#modeles) |
| `bridge.nvidia` | [NVIDIA provider](#modeles) |
| `bridge.huggingface` | [Hugging Face provider](#modeles) |
| `bridge.cohere` | [Cohere provider](#modeles) |
| `bridge.perplexity` | [Perplexity provider](#modeles) |
| `bridge.elevenlabs` | [Voice](#voix), [transcription/music/sound](#medias) |
| `bridge.sunoapi` | [Music/sound through SunoAPI.org](#medias) |
| `bridge.byteplus` | [BytePlus LAS video](#medias) |
| `bridge.azure_speech` | [Azure speech synthesis](#modeles) |
| `bridge.ollama` | [Local models/management](#modeles) |

### Declared frontend modules

All **41 frontend modules** are covered. Bridges usually contribute forms/guides to shared screens,
rather than independent applications.

| Module | Screens/contribution |
|---|---|
| `core/user` | Login, registration, users, tokens, account preferences and help acknowledgements |
| `core/team` | Teams/membership |
| `core/authorize` | Roles, privileges, assignments and profile |
| `core/params` | Categorised preferences, harnesses and file indexing |
| `app/index` | Home, welcome, dashboard, composite Agents/Services/Activity pages, About, credits, licence and unknown-page handling |
| `app/agent` | Profiles, avatars, teams, forms of address and configuration |
| `app/harnesses` | Catalogue, details, Compose and manager diagnostics |
| `app/services` | Catalogue, editing, import/export, parameters/functions |
| `app/browser` | Session/action/read/capture preferences |
| `app/connection` | Connection setup and Mails |
| `app/skill` | Library, categories, permissions, files and learned procedures |
| `app/llm` | Providers, resources/filters, subscription quotas, text/Decision profiles, external-client configuration, preferences and calls |
| `app/work` | Activity, work items, details, trees, commands and budgets |
| `app/conversation` | Round history, shared execution details and delivery resolution |
| `app/share` | Common sharing and owner/recipient selectors |
| `app/file_share` | Agent file explorer, URIs, previews, downloads, renaming, deletion and indexing |
| `app/dataset` | JSON components and legacy links redirected to the common Documents library |
| `app/chat` | Chat/rooms, message editor, previews, adaptive document workspace, linked work items/documents/Processes |
| `app/voice` | Call history/voice-turn detail |
| `app/dream` | Tracking, history and immediate Memory-node actions; indexing administered in Preferences → Files |
| `app/topic` | Topic list/detail/reorganisation |
| `app/goal` | Objectives, tree, cycles, referrers, schedules and follow-up |
| `app/document` | Library and editors for Text, Data and Mind Map, current summaries, authoring with conversation, apps, rights, personal folders, thumbnails and sharing |
| `app/plugin` | Plugin administration, bundle import, activation and removal |
| `app/memory` | Private memories, list/search, temporal simulation, graph with folded branches, files, locations and contacts |
| `app/lab` | Work diagnosis, contextual synthetic datasets, mechanism evaluation, consistency and attributed reviews |
| `app/incident` | Incidents, families and review |
| `app/process` | Definitions, execution, diagnostics/administration |
| `app/console` | Terminal/executor management |
| `bridge/nextcloud` | Nextcloud/Talk setup/guide |
| `bridge/matrix` | Matrix setup/guide |
| `bridge/telegram` | Telegram setup/guide |
| `bridge/whatsapp` | WhatsApp setup/guide |
| `bridge/one_bot` | OneBot setup/guide |
| `bridge/n8n` | n8n setup/guide |
| `app/calendar` | Personal agendas and connected calendars |
| `bridge/claude_agent` | Harness catalogue/configuration |
| `bridge/codex` | Harness catalogue/configuration |
| `bridge/deepseek_harness` | Harness catalogue/configuration |
| `bridge/hermes` | Hermes configuration, files/integration |
| `bridge/ollama` | Ollama setup/resource management |

### Shared surfaces and support components

Not all shared functions are activatable modules:

- `front/core/util`: rich/mobile editing, interactive HTML preservation, static print/PDF capture,
  links, files and viewers including Markdown, code and 3D.
- `front/core/api.ts`, navigation, theme, i18n and WebSocket: session, transports and shared shell.
- `front/app/onboarding`: initialisation blocks used by Home.
- `back/core/preview`: previews, thumbnails, PDF and converter extension points.
- `back/core/runtime.py`, API, database, observability and util: supervision, health, storage and shared
  security/resource contracts.
- `bridge.youtube`: Audio subtitle support without a separately activated module.
- `browser-executor`, `ssh-executor`, SearXNG and TURN: browser/console/search/voice infrastructure.
- `bridge/harness_manager`: harness-instance manager service, separate from the API bridge.
- `desktop/`: Electron client, HTTPS server selection, isolated sessions, tabs, spellchecking,
  Windows/Linux packages and client updates.
- Makefile build, test, backup and qualification tooling.

### Maintaining completeness

For every functional addition/removal, update the relevant business section, access conditions,
MCP entries and module mapping in **both languages**. Check declarations, routes, components and
workflow tests. Regenerate maps when code surfaces change and verify links/status consistency.
Change the review date after a new scope review, not merely a typographical correction. Keep this
standalone inventory complete for product-site preparation; concise guides must not replace it.
