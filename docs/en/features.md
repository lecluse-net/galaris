<p align="right"><a href="../fr/features.md">Français</a> · <strong>English</strong></p>

# Discover what you can do with Galaris

Galaris brings an AI agent team and a shared workspace together. This tour explains uses and how
they combine, from everyday conversation to collaborative work lasting several weeks. Procedures
belong in the guides; the exhaustive inventory, also used to prepare the product website, remains
in the separate [functional catalogue](reference/functional-catalogue.md).

## Start with a conversation, expand when needed

After installation and entering an OpenRouter token, the Galaris agent and its models are already
configured. Start chatting, then progressively add agents, tools and integrations through the
graphical interface. Asking a first question requires no team design or workflow construction.

The application works on desktop and mobile, with English, French and Simplified Chinese interfaces, light/dark themes
and PWA installation. Navigation, search, notifications and monitoring keep routine work accessible.
The [Windows and Linux client](user/desktop.md) opens the same server in a dedicated window,
with tabs and French/English spellchecking. It keeps its own session; Windows and AppImage
offer client updates independently from server updates.

For installation/update commands, follow the [installation guide](admin/installation.md).

## Talk to an agent that can keep working

After setup, Welcome offers a guided first mission: edit an example, start the request and
find its document. Progress distinguishes Work completion from an available deliverable;
the user still reviews its content.

A conversation can remain a simple exchange or initiate research, analysis or production. Attach
files, dictate, send voice notes and find the resulting documents, work items and Processes. Long work
can continue while the conversation resumes.

Two complementary loops support this: the conversational loop maintains the exchange and context;
the work loop assigns work items to execution harnesses. An existing business treatment can also run
through a Process engine such as n8n.

Text is not the only channel: compatible resources enable live voice calls. Configured Matrix,
Nextcloud Talk, Telegram, WhatsApp and OneBot integrations also connect external channels. Files,
history and voice capabilities vary by channel.

## Build a team with real delegation

Every agent has a durable identity, mission, personality, skills and tools. Specialists can join
teams of humans and agents, with access suited to their roles.
Optional **Agent** and **Services** also delegate configuration: Agent respects
the human manager's rights; Services manages the global catalogue through granted functions.
Secrets stay server-side and humans assign administrative delegations.

While preparing a study, an agent can ask a colleague for research or review. That contribution
becomes identifiable work: responsibilities, expected outcomes, dependencies, unanswered questions
and results are visible. A long mission can keep milestones within one work item; a plan coordinates
results that can be verified and resumed independently. Ambiguous scope can require clarification
before execution.

Shared documents support this collaboration. Agents need not pass successive summaries of a
supposed deliverable that nobody can actually retrieve.

## Write with agents and reuse the knowledge

Reports, notes, analyses and drafts live in a shared document library. A human can open a document
beside chat, correct it and ask the agent to enrich the same content. Saves and versions make
contributions traceable, allow comparison and restore earlier content. Concurrent edits produce
explicit conflicts; this is not real-time keystroke merging.

Rich text includes tables, callouts, images, attachments and resource links. Dictation, speech
playback, print, PDF and HTML archives make work useful beyond chat. Each reader chooses personal
folders and icons without imposing that organisation on others.

Documents also form a **knowledge base**: authorised searches can retrieve their content, references
and attachments. Sharing with a human, agent or team makes joint work accessible without copying it
everywhere.

An agent can query a Service, display the rows in Chat and let you insert the filtered table into a document. To present the results, insert a bar, line or pie chart. You can edit its values later in the document or in a mind map node. [Editable tables and charts](user/documents.md)

## Organise a project with a mind map

A **mind map** is a document in **Knowledge → Documents**, with its own sharing rights and
revision history. Nodes can contain rich text, notes, images and checkboxes. Compatible resources
can appear as links, cards or embedded content, depending on their type.

Select multiple branches to drag them to a new location or edit them together. Drop documents or
files onto a node, or paste a list to create one child per line. Maps also support find and replace,
fullscreen, themes and a custom background colour. Import or export the outline in FreeMind/Freeplane,
OPML, recent XMind or Galaris format. Export the whole diagram as a PNG or print it.

An agent can choose to create a mind map when the result is best organised as a hierarchy. Document
service tools also let it read and edit branches according to its access rights and required
approvals. Internal Chat can tell the agent which map is open. To target a node, give its title
or path in the map. [Use mind maps](user/documents.md)

## Turn a document into a usable tool

The Documents library can also open its own conversation with an agent, preserving selection,
saving before sending and remembering the last chosen thread. The panel starts closed when
the document opens; the user chooses when to resume the conversation.

A document can contain a form, calculator, chart or small application. The agent writes the page;
the human retains editable explanations and uses forms directly. The document editor
offers no Source view. A method and the calculator
that applies it can occupy the same documentary space.

**Data** documents (`data://`, also called Datasets) store JSON under **Knowledge → Documents**,
alongside **Text** documents. Each document retains its own rights and history.
Several pages can share reference data, collect responses
or inspect common results—for example, an input page and a monitoring page used by one team.

Page rights, data rights and personal consent for the application are separate. Exports retain a
static view of the displayed result for sharing or archiving a state of the work.

## Recover context over time

Files observed through Services can enter a private catalogue with locations and thumbnails.
Dream identifies identical copies per agent, prepares previews and traverses compatible providers,
including Samba / SMB, under indexing settings. The 3D graph folds large branches and preserves
framing during exploration.
Explicit detail actions can regenerate descriptions/thumbnails or synchronise relationships.

Memory helps agents find facts, decisions and knowledge useful to the current request. Search
combines words, meaning and resource relationships while respecting rights and validity. Contacts
associate exchanges with people; Topics gather activity spread across conversations, work items and
documents.

Dream uses available time to classify and consolidate knowledge. It can reuse transcripts and
analyses already acquired in a conversation, extract durable information
from completed work, identify duplicates/conflicts and, when enabled, describe attachments lacking
text. Each agent also has a self-learning Goal. At the chosen cadence, it reviews its work items, compares outcomes and can update its personal skills. [Inspect learning evidence](user/skills.md)

Users can inspect, correct, review history, explore the graph and explicitly forget memory.
Standalone memories remain private to their agent; documents own sharing rights and their current
summary, independently of Memory.

## Entrust an objective that lasts

A work item targets a result; a Goal organises successive work cycles around a continuing objective.
Assign recurring research or monitoring, define working windows, designate a human referrer and
inspect successive results. Follow-up and produced documents remain linked to the objective.

With a Decision model, Galaris examines each outcome to continue or stop, without generating
reviews or rewriting tracking. Without that model, or after it fails, work continues on its
schedule without automatic completion. The agent can ask its referrer
for a missing decision. Humans can pause, resume, finish or request an immediate cycle. Calendar
events and alarms can also trigger work items or Processes.

[Agenda](user/calendar.md) brings together each agent's personal agenda, CalDAV, Google,
Microsoft or iCloud calendars, and Goals and Memory layers. Events are read locally while
synchronization runs in the background. An event launches a work item at its start by default;
saved agenda settings can disable launches. Dated memories remain informational and open
their complete details without scheduling work items.

## Give agents practical means to act

The [Service catalogue](user/services.md) provides templates to configure and copy locally.
A Service combines protocols; its connections hold each agent's credentials. YAML exports
include the definition and icon without connection secrets. Refreshing the catalogue does
not replace configured Services.

[Personal skills](user/skills.md) add private packages per agent, with editing, activation and
ownership transfer. Generic methods remain assignable across agents. Native Process AI
conditions can either delegate work to an agent or request a boolean decision directly from
an explicitly selected model, without tools or an auxiliary Work.

Services cover web search, interactive browsing, files and, for equipped agents, a Linux console.
Agents can consult sources, manipulate resources, work on a repository, start a long command and
check results in a browser. URIs identify the same files across tools.

Skills provide reusable methods; connected MCP servers extend capabilities. Conversely, Galaris
can expose an agent's authorised tools to external MCP clients. n8n Processes provide reusable
business workflows tracked from submission to outcome.

[Internal BPMN Processes](user/internal-processes.md) also coordinate agents, humans,
tools and REST calls using typed variables, branches, loops and subprocesses. Human
exchanges use messaging, and monitoring shows the run graph, data, files and waits.
Authorized users can create internal processes from the catalogue. Runs retain their own
state in Process.

The [file browser](user/files.md) explores each agent's accessible locations. For Git,
the [conversational code editor](user/code-editor.md) lets humans and agents work on the
same checkout under explicit permissions.

Files also lets users read IMAP folders and messages without marking them as read, open
repositories in the code editor and inspect or edit an agent's private Contacts. The address
book accepts emails, phone numbers and postal addresses; Contact cards in documents retain
each reader's access checks. Document import copies HTML, Markdown, text and JSON files,
as well as existing documents, into the common library. PDFs, Office files and other convertible
formats become editable text with illustrations and the attached original; results depend on
source and conversion quality. See [supported imports](user/documents.md).

Email adds message search/reading, attachment processing and reply preparation. Where configured,
sending waits for a human to approve the exact content. Calendars add availability checks, free-slot
search and event management.

Mail approval is available in the reviewer's private chat and in the mail journal. Permanent
consent for a Service function can avoid later prompts on that connection; resource rights and
versions remain checked.

Incoming mail initially records headers only: unknown senders need consent before body
reading and Work admission, according to `mail_process` policy. Recognized Contacts belong
to that agent; processing consent does not authorize sending.

To connect a REST API, save its address and settings in a Service. The agent calls it by code using its authorized account. From the Service record you can also have a generic skill prepared with examples specific to that API. [Connect and use a Service](user/services.md)

The Windows/Linux client can share an MCP server installed on your computer. During a text conversation, you can also choose a window, preview a screenshot and send it to the agent. [Use tools on your computer](user/desktop.md)

## Work with multimedia

Office documents and spreadsheets can display a first-page thumbnail while retaining the original
download. Large sources can be analysed in resumable batches with explicit progress and coverage;
an interrupted billable batch is not automatically replayed. Coverage does not certify interpretation.

A meeting recording can become verbatim text and synthesis, then minutes revised with the agent.
YouTube videos with public subtitles can feed the same work. Viewers cover PDF, images, audio,
video, Markdown, code and several 3D formats without forcing an external download for each inspection.

With compatible models, agents can analyse images, sound and video, create/edit illustrations and
start music, sound-effect or video generation. Long productions have durable Multimedia tracking and their
files remain linked to the originating work. Each provider retains its own capabilities and limits.

## Choose models and harnesses for the work

Profiles group conversational, execution and specialised resources, allowing several providers or
local models to coexist. Select the harness in the Agent record. The Rust server uses Rig and Claude Agent. The Python reference uses Pydantic AI and Claude Agent. Hermes, Codex and DeepSeek Harness have dedicated runtimes. In Chat, `@deep` opens a session with the agent’s assigned harness. [Use Claude Agent](components/claude-agent.md)

Bounded choices—routing a work item, selecting a Topic or recognising already-covered knowledge—can use
a **Decision model**, such as JEV through OpenRouter. Drafting remains with a text model. Traces and
evaluation preserve this distinction without assuming specialised models are always better or cheaper.

Compatible development clients can also use profiles through stable identifiers, with calls tracked
inside Galaris.

## Understand outcomes and measure improvements

Activity views expose work items, steps, delegation, model/tool calls, waits, results and errors. They
support intervention in active work and recovery of history after reconnecting. Costs and usage
remain qualified by the information actually supplied; incidents have durable diagnostic dossiers.

The Lab turns observed difficulties into evaluation cases or prepares synthetic cases for review.
Compare models, prompts or settings, repeat trials, separate candidates from judges and confront
results with human review. Authorised agents can run campaigns and submit their own assessments,
separate from other evaluations.

This supports changes based on inspectable evidence. The Lab does not automatically change
production settings, and a benchmark does not prove every possible use.

## Keep control of your installation

Self-hosting brings accounts, roles, teams, connections and resource sharing under common
administration. work items/Processes retain state, and recovery uses available evidence to avoid blindly
repeating external effects. Unknown outcomes can require a human decision.

Effective capabilities depend on configured permissions, connections and models. A local model does
not automatically make other services local. The interface provides usage settings and activity
monitoring; backups, updates and operating checks belong to the administrator.

To onboard a colleague, send an invitation from their account record and add them to a team. Their home page shows which agents they can contact. The team lead can review members’ inference limits and grant temporary credit for the relevant period. [Teams](user/teams.md) · [Usage and credits](user/usage.md#review-credit)

To extend the shared catalogue, an administrator can verify and activate a signed plugin. People with the appropriate permissions can then configure their own copy of a published Service preset. [Install and manage plugins](dev/plugin-bundles.md)

## Start using it

[Functional privileges](admin/privileges.md) separate reading, control and configuration:
delegate Contacts, Files, Permissions, models, history or a Preferences section without
opening all administration. Resource permissions remain applicable.

- [User guide](user/README.md): carry out actions in the interface.
- [Administrator guide](admin/README.md): connect services and operate the installation.
- [Developer guide](dev/README.md): understand contracts and extend the platform.
