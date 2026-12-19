<p align="right"><a href="../../fr/admin/service-administration.md">Français</a> · <strong>English</strong></p>

# Delegate Service administration

The `galaris` code and **Galaris** label are reserved exclusively for the Galaris system Service.
No other Service code or label may contain this name, regardless of case.
**Galaris** provides product documentation and scoped execution diagnostics. **Chat** provides the
internal channel, pending choices, repository presentation, voice calls and turn inspection. In
**Connections**, edit an agent’s Chat connection to change **Internal channel**. Use
**Preferences → Messaging** to control its availability across the instance. The Chat connection
in the permissions dashboard controls automatic answers on compatible bridges.

A **Service** represents a service, for example **Ionos**. Its **protocols** are grouped
by purpose: MCP, API, file sharing, messaging, Listener, Mail and Calendar.
Each group uses a single protocol on that Service: HTTP or SSE for MCP,
REST for API, AFFiNE/Nextcloud/Samba for file sharing, IMAP & SMTP for Mail, CalDAV for
Calendar. The catalogue shows each group as a heading followed by its protocols.
Mail and CalDAV are optional provider protocols. The **Agenda** system service is available
to every agent by default without an external account; its functions use ordinary permissions.
The agenda holds appointments and reminders, while Goals retain their own scheduled cycles.
In **Permissions → Agenda**, `services.management_scope` delegates management of events and
reminders for the agent, their teams, or all agents. The default scope is personal.

In **Permissions → Contact**, a global manager with permission to edit connections can set
`services.management_scope` for an agent. `personal` covers the agent's address book,
`team` adds the address books of agents sharing an active team, and `all` covers every
address book. Resetting restores personal scope. The caller's Contact connection controls
permission to call `contact_list`, `contact_get`, `contact_create`, and `contact_update`.
An address created for another agent enters the address book used by that agent's inbound
Mail policy.

In **Permissions → Documents** and **Permissions → Work**, each connection has its own
setting and defaults to personal scope. Documents tools check native document ownership
and the resource's read or write permissions. A delegated agent with write access can
manage sharing for an agent-owned document within its scope.
For **Work**, the management scope `services.management_scope` defaults to **Personal** and does
not grant access to teammates' work. An agent can still track, amend and stop the specific work
it requested, subject to that item's state, without seeing the recipient's other work.

The target of a new `work_run` is governed by **Work delegation** (`services.work_delegation_scope`),
which is set separately on the requesting agent's connection. **Team** is the default.
**This agent only** prevents peer delegation and **All eligible agents** includes agents outside
its teams. This choice does not widen management or replace function or resource permissions.

In **Services & connections → Services**, open **Conversation tools** on the Service
card. This setting applies to all agents and requires the Service editing privilege.
Each agent sees the eligible tools exposed by its active connection and allowed by
its permissions. New tools start disabled. The Service card groups remote MCP tools by
name, using the Service's shared settings and the active connections you have permission
to inspect. **Refresh** runs discovery again. If the list is incomplete, check more
connections when offered or enter the exact name of a missing tool. A server that requires
account credentials needs at least one accessible connection that can list tools. For a
`stdio` server, enter the exact tool name. The card saves the Service's allowlist in the
database and reads remote MCP catalogs on demand.
For built-in Services, the card lists every declared tool, even without a connection.
The read-only **Allowed** column shows which tools
[Galaris allows in conversation](../../../_bmad-output/decisions/0308-conversation-tool-allowlists.md).

For an Ionos mailbox, create a custom Service named **Ionos**, click **+**, then choose
**IMAP & SMTP** under **Mail** in the menu. Enter IMAP/SMTP hosts, ports, security and other
settings in the IMAP section followed by SMTP. Map account fields to standard connection
parameters, created only through **New parameter…** or the usual editor. One `login` holding
an email address and one `password` can serve several fields and protocols; SMTP may also
reference different parameters. Save the Service, then create an **Ionos** connection for each
agent with these values. The allowed-folders parameter displays a tree with multiple selection
after saving and authenticating the connection. Forced values and overrides follow ordinary connection rules. Enable **Calendar** on the
same Service when needed: its **CalDAV** tab provides source kind, time zone, working hours and slot step fields.
Map the CalDAV URL to a standard password parameter (it may contain a private token),
and optional HTTP credentials to `login` and `password`, which may also serve Mail.
Enter values in the agent’s ordinary connection parameters; no additional source form is needed.
CalDAV provides discovery and bidirectional synchronization of iCalendar events. Source kind
`ical` selects a read-only subscription. Reads and mutations are local; a `pending` write awaits
remote confirmation. Conflicts and failures remain inspectable without automatic overwrites.
Browsing files through a custom Mail Service retains the generic Files privileges as well as
the Mail domain checks. Existing `mail://` URIs retain their Mail checks.

During upgrades, DbAdmin converts the former built-in `mail` and `calendar` Services into
custom Services carrying the matching protocol. Their codes and identities, connections,
activation states, encrypted parameters, permissions and history are preserved. Rename
their labels to identify the provider when appropriate. Fresh installations create neither
former Service; subsequent synchronizations do not recreate them or restore a protocol disabled
after migration.
The old `mail` code retains `mail://` URIs and cannot host file sharing or another messaging
transport: create a named provider Service for those combinations.

In **Services → Connections**, **Test** checks the connection’s saved settings without changing
activation or permissions. Save changes before testing them. Results distinguish success,
failure and incomplete verification for each protocol: MCP discovers functions, Mail checks
IMAP and SMTP, the console checks SSH, messaging checks its provider and calendars discover
their remote source. Messaging protocol checks require an active connection.
Compatible file providers check a bounded metadata listing. REST, listeners and transports
without a probe explicitly report that availability is unverified.
For an internal service, the test checks only whether its functions are available.
The connection editor’s **Permissions** tab appears for connections exposing functions and
reuses the Permissions page’s table for that connection alone, including inactive ones.
Decisions save immediately with the same privileges and global inheritance. The catalogue
loads when the tab opens; its refresh button reloads it.
**Global (all)** and **Local (this connection)** set the Service’s global policy or a local
override. Global changes require managing all agents; they return the current connection
to inheritance while preserving other connections’ overrides.

The **Services** Service (`service`) starts active in `usage` mode for every agent and exposes
`services_list` in work items. Catalogue, parameter and connection administration require explicit
delegation. The local `services.management_scope` and per-function permissions bound that access.
The Galaris assistant proposed by installation receives global scope for Services at creation.
The **Agent** Service applies its own delegation.

<a id="built-in-service-scopes"></a>
## Built-in Services and scopes

In connection permissions, inspect the scope displayed above the functions. Its source shows whether the value comes from the software default, the global Service policy or the connection. The scope stays visible when you filter functions. It explains, for example, why an allowed function can still be limited to team resources.

System connections are created or reactivated for every agent. Functions retain their own
**Active**, **Blocked** and **On request** modes. The scopes below govern delegated agent access.
Human interface privileges and resource ACLs apply separately.

| Service (code) | Initial connection | Default local scope | Functions or role |
| --- | --- | --- | --- |
| Galaris (`galaris`) | System | See Services for inspections | Documentation, LLM calls and incidents |
| Chat (`chat`) | System | `team` for inter-agent communication; see Services for inspections | Internal channel, choices, repository presentation, voice calls and turn inspection |
| Documents (`document`) | System | `personal` | Sharing, revisions, presentation, analysis and mind maps |
| Memory (`memory`) | System | Agent's private memory | Remembering, upcoming items, summarizing and forgetting |
| File sharing (`file_sharing`) | System | Source resource permissions | `file_*` functions and canonical URIs |
| Agenda (`calendar`) | System | `personal` | Calendars, events, availability and actions |
| Contact (`contact`) | System | `personal` | Address book search and management |
| work items (`work`) | System | `personal` | Delegation, tracking and `work_*` commands |
| Agent (`agent`) | Active | `usage` | Directory, teams and agent administration |
| Services (`service`) | Active | `usage` | Inventory, Service administration and scope for execution inspections |
| Goals (`goal`), Processes (`process`), Skills (`skills`) | Active | `personal` | Commands for their respective domains |
| Browser (`browser`), Multimedia (`multimedia`) | Active | Function permissions | Web search and browsing, image/audio/video tools |
| Lab (`lab`) | Inactive | Real sources require `all` on Services | Experiments, diagnostics and Process campaigns |
| Topics (`topic`) | Configured on demand | Function permissions | Topic organization |
| SSH console (`console`) | Provisioned for the internal harness | SSH account on the connection | Execution and `console://` storage |

Mail, CalDAV and external messaging use provider connections. Their protocols and functions
operate independently of the Agenda system Service and the internal Chat channel.
The [code-derived project map](../architecture/generated/project-map.md) lists exact function names and Service codes.

## Enable and restrict delegation

An administrative connection's `services.management_scope` offers `usage` (no administration),
`personal` (the agent's resources), `team` (the union of its active teams) and `all` (global).
Scope is local, without a global value or inheritance. Agent offers only `usage`, `team`
and `all`, intersects delegation with its human manager's rights/scope and forbids modifying
the caller. Services requires `all` for shared definitions, parameters and permissions;
`personal` and `team` delegate connections and inspections for the covered agents.
Goals follows the responsible agent and Processes its domain rules. work items applies its own scope.
[Skills](../user/skills.md) retain their distinction between usage and administration.

The MCP registry assigns each native tool to its Service. A permission stored on an
unrelated connection cannot change the tool's availability. A tool that administers a
resource usually uses its own Service's scope. Chat and Galaris inspections use the
shared Services scope and keep their original function grants. Lab requires global
scope for real sources. Protocol tools use the source connection, with the built-in
Calendar connection providing delegation for other agents' calendars. Peer communication
uses the messaging connection's policy.

Only a human web session with `CONNECTION_EDIT` and global agent management may save this
delegation. Each call rereads connection, scope and teams. A connection without a local
override uses its Service's default. Saving connection and scope is atomic.
[Human privileges](privileges.md), function grants
and resource ACLs remain separate.

Under **Services**, **Custom services** opens by default, before **Galaris built-in services**.
These subtabs separate services you add from those provided by the platform. Creating or importing a service automatically
shows the saved service’s subtab. Under **Connections** and **Authorizations**, the **Filter by
service** selector shows **Custom** before **Galaris**. The **Service** field in the connection
form and the connection picker under **Authorizations** use the same order. List badges identify
each origin. Optional integrated Services stay in the Galaris group when disableable, while
their definitions remain protected. A dedicated bridge does not create a standard Service:
Services using Nextcloud, AFFiNE or a messaging bridge remain custom. n8n is no longer created
automatically; an existing entry remains custom, with its process references and history.

The Service list shows only capabilities as transparent badges with matching colored text and outlines,
without their protocols. Tabs distinguish custom Services from Galaris Services, without an extra
origin badge.
In the **New service** form, a full **Add protocol** button appears while there are no tabs.
After the first selection, it becomes a **+** button next to the tabs. Clicking it opens a
dropdown menu with protocols listed under their groups. Choosing a protocol adds and activates its
tab. Other protocols in that group become unavailable. Remove its tab to choose another
protocol in the same group. **Create** stays disabled without a protocol.
Standard labels are translated; custom extensions retain their literal strings.
There is no free-form protocol entry: future plugins will populate the same catalogue.
The migration derives selections from existing configurations without changing access settings.
Protocol fields come from the catalogue and use shared input controls. Failed saves retain
the draft; an empty password preserves the existing secret, and the clear action removes it explicitly.

### Delete a custom service

Under **Services → Custom services**, click the service’s **Delete** action. The confirmation calculates
and displays related data to remove: agent connections, shared and local parameters, permissions,
approval requests, OAuth accounts and any other dependent data, including messaging and processes.
**Cancel**, the close button and the backdrop dismiss the impact without deleting anything.
An unavailable impact must be reloaded before confirmation becomes available.

Confirmed deletion is permanent and transactional. If the affected scope has changed since the
impact was opened, the server rejects that confirmation; the interface refreshes the impact and
requires another confirmation. work items, goals and other independent resources linked by optional
references are retained without those references. Other services’ data is retained. This operation
does not delete external service data or cancel actions already started there.

Protected built-in definitions remain non-deletable. Services MCP keeps its dependency-free
deletion rule; the cascade described here requires human confirmation through the interface and
the Service editing privilege.

In **Configure → Services & connections → Connections** (`/services?tab=connections`), enable
the agent's Services connection. In **Authorizations**, limit functions to the intended work.

Reads and mutations check the active connection and exact function permission on every call.
The software protects integrated definitions and system connection activation. Authorized humans
can configure function permissions, declared scopes and the internal Chat channel.
Only humans can delegate Services, Agent, Processes, Lab, Goals, Skills and Console capabilities.
A sequence of agent commands cannot grant
administrative capabilities to its caller.

<a id="mcp-oauth"></a>
## Connect an MCP server with OAuth

In the **HTTP** or **SSE** MCP Service, select **OAuth 2.0** as the authentication type.
Under **Connections**, open the agent’s active connection and click **Connect account**.
Sign in with the provider and approve access. Galaris stores the token on that connection.
The usual flow requires no Client ID, scope or secret.
If a connection already exists for that agent and service, the button reuses its saved
parameters and activates it if needed, even when it is absent from the displayed list.

On update, a Service with an existing MCP authorization switches to **OAuth 2.0** and
keeps its existing authorizations. Other connections to that Service must authorize
their own accounts. The authentication type remains editable on the Service.

Changing the method manually requires confirmation. It clears MCP OAuth authorizations on
the Service’s connections and removes credentials the Service no longer uses. Referenced
parameters and Calendar authorizations are kept.

Galaris discovers the provider’s capabilities and stops as soon as setup succeeds:

1. It uses a direct return to Galaris with an existing client, public Client ID Metadata
   Documents (CIMD), or Dynamic Client Registration (DCR), according to availability.
   Access through `http://localhost:<port>` or `http://127.0.0.1:<port>` returns directly
   to that address without a script, even when `APP_HOST` contains a domain name. The browser
   must run on the computer making Galaris available on that port.
2. If preparation of that flow is refused, it tries device authorization when advertised
   by the provider. Open the proposed page and confirm the displayed code; no installation
   is required. Galaris respects polling intervals and slowdown responses, then shows the
   connected account.
3. The local relay below is offered only as a last resort when the direct callback is
   refused and no flow without a relay can be prepared.

Dynamic registration starts with a public client, then tries advertised Basic or POST
client authentication if the provider requires a generated secret. Requested grants and scopes
follow provider metadata. A provider omitting its PKCE methods is tried with S256; Galaris
never removes PKCE to obtain authorization.

When no automatic registration is available, the connection asks for a pre-registered
OAuth application’s credentials and displays the required callback URL. An optional secret
is encrypted with the grant and is not returned to the browser. Network errors, unavailable
responses, consent denial, or an expired code do not automatically switch methods.
Other connections remain unchanged.

On failure, the connection keeps the error visible and includes the service’s HTTP status
and OAuth error code when available. **Retry** repeats the failed action. Raw provider
responses and tokens are never displayed.

When flows without a relay are unavailable, Galaris tries a local callback registered
under its own name. If accepted, the connection offers
a **connection relay** download. On the browser’s computer, run `python3 galaris-connect.py`
from the download folder (Python 3 required, no dependencies to install). The relay listens
only on `127.0.0.1:3334`, opens the provider, then returns the browser to Galaris. It closes
after the callback or ten minutes; if the port is busy, close the other relay and restart.
If the browser does not open, use the authorization link shown in Galaris after starting the relay.

The relay receives only the temporary PKCE-protected code: no token or Galaris session
is sent to it. The new tab finds the request using a local state/connection association
that expires after ten minutes. The API still verifies permissions and the initiating user.
Galaris can stay private: the browser must reach its `APP_HOST` address, through a VPN if
needed, and the server must reach the provider.

If the service also rejects the local callback, it returns `invalid_redirect_uri`.
The message includes the exact URL, built from `APP_HOST` followed by
`/connection/oauth-callback` for the web flow, or the local address attempted as a fallback.
Check HTTPS, the domain name, and the provider’s redirect
rules. An address declared only in a hosts file or internal DNS can work in the browser
while being rejected by the remote service. This code alone does not establish an allowlist
requirement: confirm the reason with the provider before requesting an additional allowed URL.
Retrying without changing the address or the service’s rules does not resolve this refusal.

Authorization belongs to that agent connection. Tokens and registered client secrets are
encrypted and never appear in API parameter responses or YAML exports. Tokens refresh
automatically when the provider issues a refresh token. Expiry without renewal or revocation
requires authorization again. **Disconnect account** removes local tokens and pending requests;
to revoke the provider's consent too, use its own authorized-applications screen.

A callback expires after ten minutes and can be used only once. After denial or failure,
start again from the connection. Changing the agent or MCP URL invalidates
the previous grant. Galaris function permissions still apply. These methods require MCP OAuth
metadata; the authorization-code flow uses PKCE S256. They do not apply to stdio or REST APIs.
HTTPS is required except on localhost. A private server can use OAuth endpoints on its own origin;
other discovered origins must be public.

<a id="rest-api"></a>

## Enable a REST API

In **Services → New service**, or when editing a configurable Service, choose **Add protocol → REST**.
One Service can provide both MCP and REST. The **REST** tab configures the base URL,
authentication (none, Bearer, header, Basic or query parameter), timeout and maximum response
size. No operation catalogue or OpenAPI document is required.

An HTTP(S) address entered directly in the **REST** tab is shared by all connections to
the Service. Some presets, including GitLab, reference `${connection:url}` as their base.
Set the `url` parameter to the instance’s full API root in that case.
REST starts with **No authentication**. If the API requires credentials
or additional headers, select existing connection parameters or choose **New parameter…**.
For Basic authentication, select a username parameter and a secret password parameter.

Enter credential and header values in **Parameters** or **Connections → Edit**. Existing inheritance,
overrides, imposed values, encryption and masking apply. Definitions and YAML exports
contain only parameter names for these values. Disabled connections and connections belonging to another
agent cannot be used.

Use `service_code` to select the Service in saved instructions and MCP Process activities.
Replace old numeric selectors before running the activity again. Account administration
commands also take the managed `agent_id` and, for multiple mailboxes on one Service, `account_email`.

The protocol provides the `rest_request` MCP tool. In **Authorizations**, select the
Service and set the tool to **Enabled**, **Disabled** or **Ask** (the default). To use it
directly in conversations, also enable it in the Service's conversation tools. The remote
API enforces the account's permissions on each endpoint. The agent finds its connection in
the tool description or in `services_list` during a work item, then supplies its `service_code` with the request. If several mailboxes share the Service, it also supplies `account_email`.
It receives the HTTP
status, headers and JSON or text body, including HTTP error responses. Redirects are
returned to the agent. A write may have taken effect after a transport error, and Galaris
does not retry it automatically.

<a id="rest-request"></a>

### `rest_request` reference

The call takes `service_code`, `request` and, to select among multiple mailboxes on the same Service, `account_email`. For example, given a ticket API with a configured base URL:

```json
{
  "service_code": "support",
  "request": {
    "method": "POST",
    "path": "tickets",
    "params": {"notify": true},
    "headers": {"Accept": "application/json"},
    "json_body": {"title": "Printer offline"}
  }
}
```

| `request` field | Format and behavior |
|---|---|
| `method`, `path` | Uppercase GET (default), HEAD, POST, PUT, PATCH, DELETE or OPTIONS. The path is relative to the Service base URL. An empty path calls the base itself. Put the query in `params` and omit the fragment. |
| `params` | Object with string, number, boolean or string-list values. `{"label":["a","b"]}` produces `label=a&label=b`. If the API expects brackets, use the literal key `label[]`. |
| `headers` | Object of strings with single-line ASCII values. Configured connection headers and authentication take precedence. The transport reserves `Host`, `Content-Length`, `Transfer-Encoding` and `Connection`. |
| `json_body` | Any JSON value. Omit the field for a call with no body. Sending `"json_body": null` writes the four bytes of `null`. The default type is `application/json`. |
| `text_body` | UTF-8 text. Set the media type required by the API in `headers`, for example `{"Content-Type":"application/xml"}`. |
| `file_uri` | Sends the bytes of a readable resource as the HTTP body. Its default media type comes from the file and falls back to `application/octet-stream`. |
| `form`, `files` | `form` alone sends `application/x-www-form-urlencoded` fields. Each value is a string or a list of strings to repeat the field. Adding files selects `multipart/form-data`. Each part takes `field` and `uri`, with optional `filename` and `content_type`. Multiple parts can use the same `field`. Let Galaris generate the multipart header and boundary. |

Choose one body mode per call. Query parameters and headers work with every mode. File data is limited to 16 files and 32 MiB combined per call. In **Ask** mode, changing a file’s contents requires fresh consent.

**Response.** Read `status_code`, `headers` and `body`. A provider’s `403` or `429` is an HTTP result with details the agent can inspect. A transport failure is a tool error. An empty body produces `""`. The tool decodes the response as JSON when possible and otherwise as text. It cannot return a downloaded PDF or image byte for byte. The Service sets the HTTP timeout (60 s by default, range 1–300 s) and decoded response size limit (2 MiB by default, range 1 byte–16 MiB).

**Translating an Axios example.** The Service owns the `baseURL`. Put the relative part of `url` in `request.path`, keep `params` and `headers`, and select the body field matching the format of `data`. On the response, `response.status` maps to `status_code` and `response.data` to `body`. Status and redirect handling resemble Axios on Node with `validateStatus: () => true` and `maxRedirects: 0`. [Axios request configuration](https://axios-http.com/docs/req_config) · [Axios response schema](https://axios-http.com/docs/res_schema)

## Test and create with a secret

### Prepare file indexing

The standard **File indexing** parameter (`services.fileindexing`) offers **Disabled**,
**Only files already known**, and **Discover & index all available content** when the provider
supports it. The latter discovers content accessible through the connection; the known-files
mode does not traverse the provider.
Under **Services → Global parameters**, set the value inherited by the Service's connections;
under **Connections**, retain inheritance or override the value for an agent.
An imposed global value prevents local overrides, as with other parameters. **Only files already
known** is the default for compatible providers. Console also exposes this parameter for its
embedded target. Existing preferences
are carried over during synchronization and preserved through upgrades. Each agent's source
permissions remain enforced, and the integrated definition remains protected.

Console and AFFiNE currently support only files already known; Nextcloud also offers
discovery and indexing of all available content. In **Known files only** mode, Mail indexes
authorized `INBOX` messages and their attachments as they are read. It does not crawl mailbox history. Messenger attachments,
including those belonging to mixed Services, enter the catalogue on receipt or history import.
Listings create an entry for the requested directory and each returned file
or directory; searches create entries for their results. These observations are journaled
with canonical URIs, then immediately projected into private `file`/`directory`
Memory entries, searchable by name, URI and metadata without waiting for Dream. Disabling
or reconfiguring a connection removes its old entries from search; access to the source
file is also checked. Dream performs automatic traversal while idle: one work item lists
one direct directory page (at most 500 entries), then subdirectories wait for later turns.
The **File indexing and enrichment** mechanism shows pending work, processed directories
and retries; discovery makes no LLM calls.
In **Preferences > Dream**, **File rescanning** renews each eligible scheme every Monday
at midnight by default, in the application time zone. The other choices are every day at
midnight and disabled. A missed schedule catches up at the next available turn; an active
traversal or one already started for that schedule is not duplicated.
Known URIs are checked periodically without
traversing the provider. Only complete listings and proven deletions retire catalogue
entries; an unavailable source remains distinct from a deleted source.

Open an entry in **Memory**, edit its title or content, then save.
Manually edited fields are preserved during subsequent file observations.
Editing updates the Memory entry; the catalogue continues to update source references
and the file bytes remain with their provider.

Dream computes **SHA-256 over the complete file bytes**, without an LLM and independently
of the 32 MiB analysis limit. Identical files owned by the same agent then share one Memory
entry, one summary and multiple URIs, including across storage and messaging providers.
Other agents retain their own entry. Personal notes, titles, sources and relationships
survive grouping. A changed copy moves to another entry; a missing copy retires only its location.

In a Memory entry or the graph's file inspector, **File locations** shows available URIs
and thumbnails. Clicking a card opens its preview with fullscreen and original-download
actions. Images, PDF, text, HTML, audio, video and 3D models use the existing viewers;
Office files and spreadsheets can display a first-printed-page thumbnail, with original download
and no full-screen viewer. Other formats without a viewer remain downloadable.
Each access rechecks the connection and source resource; no file bytes are added to Memory.
Previews are bounded to 512 MiB, and converter-specific limits still apply.

In **Preferences → Files** (`/params/files`), select the agent. Enter an eligible root, such as
`nextcloud://`, and choose **Index now**. The table shows encountered entries, complete
directories and errors; active runs can be cancelled. Partial coverage indicates a volume,
depth or pagination limit. Terminal diagnostics are retained for 30 days. Observation
failures are repaired with backoff without replaying external effects; **Retry repairs**
explicitly restarts terminal failures. Existing Dream
media options enable versioned enrichment while preserving personally curated content.
Dream then analyzes supported files to enrich their descriptions; directories remain
catalogue entries without automatic summaries.

Dream also prepares thumbnails of identified files and document attachments, without
AI calls and independently of media-analysis options. Supported images, videos, PDF,
Office, HTML, text and self-contained 3D models retain a lossless WebP within 320 × 320 pixels,
preserving proportions and transparency in durable sharded storage.
Opening and reopening a graph resource reads that WebP; a changed version receives a
new derivative. The cache never bypasses permissions or a disabled connection.

### Create the Service

1. Inspect `service_list` and read any existing definition with `service_get` to avoid duplicates.
2. A human opens **Services → New Service**, enters its code and label, declares a `token` parameter
   of type `password`, and configures HTTP or SSE MCP with Bearer authentication and `auth.param=token`.
3. Under **Test connection**, enter the temporary secret, select the recipient agent and choose
   **Prepare candidate for this agent**. Send only the resulting reference. It expires after
   15 minutes or a backend restart, is bound to the agent and prepared definition, and is held
   encrypted in bounded process memory.
4. The agent calls `service_mcp_test(candidate_reference=...)`. This negotiates MCP and
   discovers functions without saving or calling business functions. An empty catalogue can
   be successful. Results include the timestamp, duration, stages, failure category and truncation.
5. After success, `service_create(candidate_reference=...)` explicitly adopts the definition
   and credentials server-side. A successful test never implies persistence.
6. Use `service_connection_create` to create an initially inactive connection. Configure
   parameters and permissions, test with `service_connection_test`, activate with
   `service_connection_update`, then inspect effective functions.

An agent can create a credential-free definition directly with `definition`. New secrets use
a human reference; secret literals are refused in agent commands. Responses expose presence,
origin and forced state, never credentials. Closing the test clears temporary inputs and the
displayed reference. Connection diagnostics resolve values like the runtime and can test an
inactive connection without enabling it. Remote descriptions and schemas are untrusted data.

Direct diagnostics allow public destinations. A human-configured Service or human-prepared candidate
explicitly authorizes its private destination. Metadata services, multicast, unspecified and
prohibited link-local addresses remain blocked. The transport uses the validated DNS address,
preserves Host and the TLS name, requests uncompressed responses and refuses compressed
responses to enforce its byte budget. Redirects and cross-origin SSE endpoints are refused.
Changing the destination requires a separately prepared definition; credentials from an old
destination are not transferred automatically. Services does not configure or execute stdio;
existing definitions remain recognizable in redacted reads.
Their settings, permissions and connections are read-only, with parameter values redacted.
Services refresh skips all stdio sources connected to the selected agents and reports
partial discovery without pruning their existing index.

## Parameters, permissions and commands

In a custom Service form, each driver parameter list ends with **New parameter…**.
This action adds a parameter to the right-hand panel with a unique name and the appropriate
type, then assigns it to the current field. The parameter and its assignment are saved with
the Service; closing without saving discards these additions.

Deleting a parameter used by an active configuration or holding a global value requires
confirmation and lists the affected configurations. **Cancel**, closing and clicking the
backdrop preserve the parameter and its assignments. After confirming, reassign affected
fields before saving the Service.

The `connection_schema.params` definition accepts an optional `label` for each parameter.
Forms display it alongside the technical code and description. For `string` and `integer`
parameters, `options` defines fixed choices; each entry has a `value` (the stored string) and
an optional `label` (the displayed text). For example:

```yaml
connection_schema:
  params:
    region:
      type: string
      label: Service region
      default: eu
      options:
        - value: eu
          label: Europe
        - value: us
          label: North America
```

Choice values must be non-empty, unique and compatible with the parameter type. A non-empty
default must be one of the choices. Without `options`, the usual control remains available.
Connections, global parameters and MCP tests display these choices; local and global writes
reject values outside the list. YAML import/export preserves this metadata.

For built-in Services, the backend supplies a translation key in `label`, for example
`services.connectionParamLabels.default_output`. The frontend translates parameter and choice
labels into French, English and Chinese. Custom Service labels are displayed as entered,
without translation.

Local values override global values unless a global value is `forced`. Without either value,
the declared default applies. Omission preserves a value; `clear=true` explicitly clears it.
A secret can be preserved, removed, or replaced through a `secret_reference` bound to the same
code and endpoint. A mask never replaces a secret. Entire batches validate before writing
and persist in one transaction.

With Service viewing or editing rights, customizable connection fields show the Service value by
default with an **Inherited from service** badge. Edit the field directly to set a local value.
**Use global value** restores inheritance when you save. Enforced values appear in the Service’s
global settings. Secrets stay masked and transport configuration stays private. A failed catalogue
refresh preserves the connection list and diagnostic.

Functions resolve **connection override → global state → software default**. Modes are
**Enabled**, **Disabled**, and **Ask**; **Inherit** (`default`) removes an override.
In the **Authorizations** matrix, **Global (all)** and **This connection** offer Enabled, Disabled and Ask.
Only the applicable rule is selected: an agent override leaves global buttons unselected
but clickable. Selecting a global mode saves that rule and atomically clears the selected
connection's override; other connections retain their exceptions. With no saved global rule,
the software default is displayed when inherited. `default` remains the API inheritance
value; the UI returns to inheritance by selecting a global rule.
Successive local choices are saved in order; a failure is reported and triggers a rule reload.
Saving policies does not wait for remote MCP discovery.
Each native function declares its software default. `chat_round_get`, `voice_turn_get`,
`chat_screenshot`, `browser_open`, and `browser_navigate` default to **Ask**. Approval for
`chat_screenshot` in this mode still applies when VNC sharing removes the local prompt.
Stopping a work item (`work_cancel`, formerly `work_stop`) defaults to **Enabled**.
`work_run` defaults to **Enabled** for connections that inherit the software default. One setting
covers Chat submission and delegation. Explicit function policies and the Work scope still apply.
A `work_run` request pending or approved before the default changed cannot resume under its former approval.
`work_resume` covers both releasing a user pause and retrying settled failures or eligible blocked work.
On upgrade, DbAdmin retains the more restrictive permission for merged tools, transfers
tracking settings to `work_update`, and invalidates pending approvals for retired names.
Third-party MCP capabilities default to **Enabled**.
A global denial can therefore be overridden by an explicit local enable;
`service_function_set` reports such overrides. `effective` describes resolved permission;
`available` also includes activation, runtime and conversation context. Discovery under one
connection does not establish another agent's access.

## Choose Browser access to public sites

Under **Services & connections → Services**, open the Browser's **Parameters**.
**Public site access** (`public_access_mode`) offers **Public sites allowed** (`allow`, initial choice for new installations) to avoid
per-site requests, or **Per-site approval** (`ask`).
Existing instances keep their choices; if this parameter was absent, the upgrade adds `ask`
to preserve their behaviour. Clearing the global value also restores the `ask` fallback.
Agents can override the choice on their connection unless the global setting is forced.
Destination filters and remembered denials per method still take precedence.
Localhost, loopback and private networks remain blocked by default; **Local network access**
only enables separate approval requests for them. Returning to per-site mode keeps no implicit
approval from public mode. Browser function policies remain separately configurable under
**Authorizations**.

## Answer an action request

In **Permissions** (`/permissions`), select the agent to view every dashboard section without tabs.
Search covers requests, connected Services’ functions and prompts, their scopes, known Harness action
types and contact/network decisions. Skills and resource access remain on their dedicated pages.
The Service list is on the left; the selected Service's functions and permissions appear on the right,
with scope and activation controls at the top.
The `services.management_scope` selector uses the Service’s choices and effective local value;
editing requires a human session, global management and connection editing privileges.
Open **Review request** to inspect arguments, agent and approver. A new action authorization request stays open until resolved.
**Allow this action** covers one operation; **Deny this action** prevents its continuation.
Where offered, **Always allow this function** explicitly changes this connection's function
mode to Enabled, including future arguments. **Always deny** remembers a refusal with the same scope.
For supported Harnesses, permanent choices apply to that agent’s action type and remain bound
to its manager and current configuration.

Only the authorized approver can answer; viewing or management privileges cannot answer on
their behalf. If no private channel is available, the request stays accessible here and
delivery failure is shown. Requests expire within 24 hours, also bounded by their context
lifetime. Work releases its worker while waiting and retains the call for resumption.
Duplicate, expired or stale-configuration answers cannot dispatch a second operation.
**Unknown outcome** requires reconciliation, never automatic redispatch. Cancelling a request
does not undo an effect already sent.

Expiry releases the work's authorization wait, including when a late answer detects it.
A decision received before a voice turn enters its waiting state remains queued until
the turn suspends. Interruption after dispatch leaves the action's outcome unknown;
it does not permit automatic redispatch.
If an external harness run that may have produced effects disappears, it ends in error with its
history preserved, without remaining in an authorization wait or restarting automatically.

Humans can configure mandatory service functions; their connections and definitions stay
protected. MCP resource and prompt policies are distinct from same-named tools. Update old
binary clients: Ask does not mean Enabled.

## Explicit permissions

Ask actions require a human decision or a matching remembered permission per function or
runtime action type. There is no global automatic approval mode. Reassigning the manager
invalidates remembered runtime permissions. Blocks, domain rights and context restrictions
remain enforced after any agreement.

Normal DbAdmin synchronization removes `agents.yolo` and `agent_authorization_changes`.
Unconsumed legacy automatic approvals are invalidated before execution; completed action
history is retained.

| Need | Functions |
|---|---|
| Catalogue and definitions | `service_list`, `service_get`, `service_create`, `service_update` |
| Dependencies and deletion | `service_impact`, `service_delete` |
| Shared settings | `service_global_params_set` |
| Diagnostics and functions | `service_mcp_test`, `service_function_list`, `service_function_get`, `service_function_set` |
| Connections | `service_connection_list`, `service_connection_get`, `service_connection_create`, `service_connection_update`, `service_connection_delete` |
| Local parameters and tests | `service_connection_params_set`, `service_connection_param_delete`, `service_connection_test` |
| Permissions and indexing | `service_connection_function_list`, `service_connection_function_set`, `service_catalog_refresh` |

Impact includes connections and direct Service references, including workflows and messaging
identities. These dependencies block deletion and contribute to its version; removing a
Service never implicitly removes their business data.

Lists use `offset` and `limit`: 50 by default, at most 500. Diagnostics also bound remote
pages, duration, concurrency, bytes and schemas. `service_function_get` returns function details.

## Conflicts, propagation and recovery

Mutations of existing objects provide `expected_version` from their latest read. This fingerprint
covers definition, parameters, permissions and dependencies. On `conflict`, read and reconcile
rather than blindly retrying. Reconcile a lost response by Service code or agent/Service pair.
Connection identity is immutable in the agent command. Deleting a linked Service refuses cascades:
remove its connections explicitly, inspect technical references, read again, then delete using
the current fingerprint.

After a mutation, `persisted=true` confirms storage even when refresh is partial. Affected
catalogues reconcile without pruning after incomplete discovery. Refresh calls the Python functions
in `app.services` directly, with a 20-second budget and permission checks before and after each agent.
Each agent's results are committed separately. Partial results identify `failed_agent_ids` and
`remaining_agent_ids`. Pass those agents to `service_catalog_refresh(agent_ids=[...])` to resume the refresh.
DbAdmin convergence removes obsolete technical `catalog_refresh` definitions and their runs,
after resolving any waiting work items.

Old native and external sessions recheck permissions. Following external calls use rotated
credentials. Revocation does not cancel a remote effect already sent. The search index never
grants permission.

The structural contract is recorded in [decision 0150](../../../_bmad-output/decisions/0150-tool-administration.md).
