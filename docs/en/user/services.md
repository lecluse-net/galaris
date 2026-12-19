<p align="right"><a href="../../fr/user/services.md">Français</a> · <strong>English</strong></p>

# Add and share services

A **Service** represents a provider, such as Nextcloud or GitLab, or a built-in Galaris
facility. Its protocols provide files, messaging or API access. A **Connection** links
a user or an agent to that service with its settings and credentials. MCP tools remain individual
operations that an agent can call.

## Add or find a user account

In **Configure → Services & connections → Connections**, the **Owner** column
shows **Me**, a user’s name or an agent’s name. Select a user to list their
connections. Choosing an agent clears the user filter and vice versa.
You can still filter by service and status.

Select **New Connection**, then **User**. Choose yourself or someone whose
connections you can manage. If you filtered the list by user, that person is
already selected. Choose a Service configured for files, mail, calendars or
contacts and enter the settings. You can create several accounts for the same
Service. The owner cannot be changed after creation.

[Management privileges](../admin/privileges.md) let you configure another user’s
account without granting access to its contents. Only the owner can test a
personal account from this list.

Use **Test** to check saved settings. To edit an account, select the pencil.
Leave a saved password blank to keep it. Disable the connection to suspend
access. Revoke existing shares before switching to another remote account.
Deleting a connection removes its shares in Galaris. Linked resources can
prevent deletion.

The folder button opens the [account’s files](files.md) if your role allows it.

<a id="connect-service"></a>
## Connect an agent to a catalogue Service

1. In **Configure → Services & connections**, open **Services** and select **New service**. Find the provider and choose **Configure a copy**.
2. In the editor, check the name, the address for your installation and the protocols you need. Save the Service.
3. In **Connections**, create or open the connection between the intended agent and this Service. Enter the account settings. When testing, select this connection to check that agent’s credentials.
4. In **Authorizations**, check the function the agent needs. To call it directly from Chat with a custom Service, also enable it in **Conversation tools** on the Service card.

For example, a team can configure one GitLab Service for its instance. Each agent then uses its own connection. To check the result, ask the agent to list its projects and compare the response with the projects its account can access.

## Browse and refresh presets

Open **Services & connections → Services** to see cards with the icon, a description excerpt,
capabilities and the number of existing connections, including inactive connections.
Card actions provide export, parameters, editing and deletion according to your privileges.
Built-in services reuse the menu icons in blue wherever possible and cannot be exported.
Services without a custom icon use the Services menu icon by default.
Click the name or description to open the full description.

The same icon accompanies the service in connection lists, filters and selectors,
including when creating a connection or setting permissions.

The initial catalog includes Qonto, Nextcloud, GitLab, Matrix, n8n, Redmine and Telegram.
Each preset explains the capabilities it provides. REST access does not promise every
product feature; provider permissions and limitations still apply. For self-hosted APIs,
the standard `url` parameter holds the full API root. For Nextcloud and Matrix, complete
the protocol addresses before saving.

**Refresh from GitHub** retrieves available presets from `main` in the official repository.
The bundled catalog works offline. A failed refresh leaves the last usable catalog
available. Presets requiring a newer application or an unavailable protocol cannot be
used to create services.

Catalog refreshes never replace installed services. A different preset version is
indicated; **Configure a copy** lets you compare it under another name. Settings, secrets
and permissions on the first copy remain intact.

In the **New service** dialog, **Create a custom service** opens an empty configuration. Add an SVG, PNG or GIF icon
in its form; YAML export includes the image without a separate file or remote link.
Share that single YAML file and import it on another installation. Connection secrets
are not exported. Icons are limited to 128 KiB; PNG/GIF to 1024 pixels per side and 100
animation frames. Active SVG content and external resources are rejected.

To contribute a preset, read the [catalog contract](../dev/service-catalog.md).
To delegate configuration, read [service administration](../admin/service-administration.md).

## Choose functions and their scope

Every agent has **Contact** and **Work** connections. In **Authorizations**, select the Service
that owns the tool you want to configure. **Multimedia** includes audio, image and video tools.
**Browser** also includes `search_web`. Find team tools in **Agent**, `document_*` in
**Documents**, and `process_*` in **Processes**. **Chat** groups the internal
channel, calls and pending choices. In Chat, **Calendar** exposes `calendar_list` and
`calendar_events`. **Agent** exposes `agent_list`, `agent_get`, `team_list`, `team_members` and `agent_team_list`.
The **Chat** list excludes `chat_round_get` and `voice_turn_get`. **Documents** exposes
`document_show`, `document_sharing` and `document_share`. **Skills** exposes `skills_list` and
`skill_read`. **Multimedia** exposes `image_read`, `audio_listen` for sounds and music,
and `audio_transcribe` for spoken words. In conversation, each audio tool is shown only when
the agent's effective LLM profile has a usable model for that purpose.
**File Sharing** exposes `file_schemes`, `file_list`, `file_info`, `file_search`, `file_read` and
`dataset_query`. Each tool's permissions and execution context still apply. **Services**
exposes `services_list` and, with a management scope, `service_connection_list`. **Topics** exposes `topic_list`
and `topic_items_list` with an active Topics connection. Use the URIs returned by the
catalogs to read a Topic, Process definition or run with `file_read`. See the
[built-in Services guide](../admin/service-administration.md) for permissions and scopes.

Contact tools access the agent's own address book by default. A global manager can extend
the scope to agents in its teams or to all agents in **Permissions → Contact**. Each tool has
its own permission. Use Contact functions to read or edit a delegated address book.

The **Documents** and **Work** connections also have their own scopes. Documents tools
require the document's permissions as well as the connection scope.
In **Permissions → Work**, select **Team** to let the agent delegate work to teammates.
In **Authorizations**, `work_get` controls access to Work status and `work_cancel`
controls cancellation, both in conversation and during Work execution.
`work_run` covers submission in Chat and delegation to a colleague during execution.

## Authenticate an MCP connection

For an HTTP or SSE MCP Service, choose the authentication type in its Service settings.
Selecting **OAuth 2.0** adds **Connect account** to the agent’s connection.
If you later change methods, the confirmation explains which credentials will be cleared.
Follow the [OAuth authorization steps](../admin/service-administration.md#mcp-oauth).

## Use a REST API from an agent

When you add the REST protocol, the editor selects **No authentication**. If the API requires
credentials, link them to declared connection parameters.
See [Enable a REST API](../admin/service-administration.md#rest-api).

In a saved Service’s **REST** tab, **Generate a skill** assigns a work item to the Galaris agent.
It researches the provider’s public documentation, including OpenAPI or Swagger if available,
and creates a generic skill with examples for using the Service. **Track the work** opens its
progress and result. Find the generated skill in **Skills** and assign it to the relevant agents.
Generation uses the Galaris agent’s web research and skill creation permissions.

For example, to ask an agent to list GitLab projects, activate its GitLab Service
connection and set the token. The agent finds that connection with `services_list`,
then calls `rest_request` with the displayed `service_code` (for example `gitlab`) and the request
`{"method":"GET","path":"projects","params":{"membership":true}}` when the configured
base ends in `/api/v4`. Galaris adds the token and the agent can use the returned projects.

To upload a file, give the agent its Galaris resource URI. It can send the bytes as the
HTTP body with `request.file_uri` or attach several files in `request.files` alongside
`request.form` fields. For example, an API that expects a file in the `document` field
could receive this `rest_request` call.

```json
{
  "service_code": "archives",
  "request": {
    "method": "POST",
    "path": "imports",
    "form": {"category": "invoice"},
    "files": [{"field": "document", "uri": "file://<uuid>"}]
  }
}
```

Use the connected Service code and the exact URI returned by the file tool.
If the API expects the PDF itself as the body of a PUT, use
`{"method":"PUT","path":"imports/invoice.pdf","file_uri":"file://<uuid>"}`.
This tool returns JSON or text. For repeated fields, limits and Axios equivalents, see
the [`rest_request` reference](../admin/service-administration.md#rest-request).

<a id="service-access"></a>
## When an agent cannot use a tool

| Symptom | Where to check |
|---|---|
| The preset exists but the agent cannot find the Service | Under **Connections**, select the agent and check that its connection is active. |
| The tool works in a work item but is missing in Chat | Check **Conversation tools** on the Service card, then check the effective authorization on the connection. |
| The request reaches the API but access is denied | Verify the selected account and its access to the resource at the provider. |
| The agent is waiting for your approval | [Review the authorization request](work.md#action-approval) and check its target before answering. |
