<p align="right"><a href="../../fr/bridges/telegram-whatsapp.md">Français</a> · <strong>English</strong></p>

# Telegram, WhatsApp Cloud, Matrix, and OneBot

Galaris can run all configured bridges of an agent simultaneously. The technical values remain
`nextcloud_talk`, `matrix`, `one_bot`, `telegram`, and `whatsapp`; the order displayed in
**Preferences → Messaging** is used only to break ties between endpoints with no prior exchange.

Messaging is enabled on a Service chosen by the administrator. Agent-specific secrets are stored in
the agent’s connection to that Service and encrypted as `password` parameters. Invariant server
values are stored in the Service’s Messenger tab. The Service code is unrestricted and does not determine
the bridge.

**Test reception** checks only active connections for the displayed messaging provider.
Agents without a connection to that provider are not tested, even if they have a connection
to another bridge. With no matching connection, the screen reports **No test run**.

## Testing from a local instance

A local Galaris instance or one on a private network is sufficient for several bridges. Whether
a public URL is needed depends on the direction of the connection, not on the messenger being external.

| Bridge | Public Galaris URL required? | Required access |
|---|---|---|
| Telegram | No | Galaris calls Telegram through long polling; outbound Internet access and a BotFather token. |
| Matrix | No for messages | Galaris calls the homeserver through `/sync`; a reachable homeserver and an unencrypted room. |
| Nextcloud Talk | No for messages | Galaris connects to Nextcloud through polling or to the HPB through an outbound WebSocket. |
| WhatsApp Business Cloud | Yes for reception | Meta must reach the Galaris webhook over HTTPS with a valid certificate. |
| OneBot 11 | Depends on the adapter location | The adapter must reach the Galaris WebSocket; a local network or VPN is sufficient if it allows that connection. |

For WhatsApp, Galaris can stay on the development machine: a public HTTPS tunnel to
`/api/whatsapp/webhook/<service_id>` is sufficient, without exposing the entire interface.
Configure this public URL and its verify token in Meta. This bridge exclusively uses the
official WhatsApp Business Cloud API; it does not connect a personal WhatsApp account.

In **Preferences → Messaging** and a Service’s **Messaging** tab, a notice explains the bridge’s
network requirement. WhatsApp warns when the browser address is local, private or lacks HTTPS;
OneBot warns for a local or private address without requiring public exposure. Detection recognizes
`localhost`, short hostnames, common local suffixes, and private, loopback and link-local IPv4/IPv6
addresses. It does not resolve DNS or test certificates or reachability from the provider.
An ordinary domain that resolves to a private IP may therefore go undetected. If Galaris is opened
through a private address but already has a separate public endpoint or tunnel, use that endpoint
in Meta. The warning does not block configuration or saving.

These notices apply to messages and attachments. Matrix and Nextcloud Talk real-time calls
also need suitable WebRTC connectivity, potentially through TURN.

## Telegram Bot API

### 1. Create and configure the bot

1. Create the bot with [BotFather](https://t.me/BotFather) and retain its token.
2. In **Configuration → Messaging → Telegram**, read the **Setup guide**, open by default for every messaging provider, and click
   **Create Telegram Service** (Service editing rights required). This button is offered only
   if no Service already uses messaging through the `telegram` bridge, regardless of its code.
   It prepares a Service with code `telegram`, label `Telegram`, Messaging enabled with the `telegram` bridge,
   and an empty, required secret connection parameter `token` mapped to the bridge token.
   If a Service already uses this bridge, create connections on that Service. If only the code
   `telegram` is occupied by another Service, review its settings in **Services** before continuing.
3. The same configuration can be entered manually in **Services**.
4. In **Services → Connections**, create a connection to this Service for each agent and
   paste the token supplied by BotFather. Use a separate bot for each agent.
   The guide’s **Configure agent accounts** button opens this tab directly.
5. Send a message to the bot from Telegram. Without an existing contact authorization, the
   message appears in **Monitor → Activity → Text conversations**, in a paused round.
   The manager receives a request to reply to this contact, also available in
   **Monitor → Permissions** (`/permissions`).
6. The manager allows or denies: consent resumes the round; denial closes it without a reply.
   Its detail shows the identifier, name and profile information provided by Telegram.

The person does not need a Galaris account. Their remote user identifier remains visible
in message details even after authorization. If the contact is also a Galaris user, they
can enter their numeric Telegram user identifier in **My profile**: this optional mapping
identifies both accounts as the same person. Enter the person’s identifier, not the bot’s.
Dialogue rights remain separate. Contact consent grants no access to the interface or
documents. Use a separate bot per active instance: two listeners using the same bot conflict.

The old access policy fields (`allowed_user_ids`, `allowed_chat_ids`,
`require_group_mention`) are still read on migrated connections, but are not part of the bridge’s
new matching contract.

With no configured allowlist, the bridge receives human messages and can reply without additional
identifier settings. Canonical Galaris permissions still apply before admission and sending.
A nonempty legacy allowlist retains its restrictions; groups still require a bot mention or
a reply to the bot by default. The connection test validates the token and bot identity;
it does not prove that a message has been received or authorized.

### 2. Operation

The bridge calls `getMe` when validating the connection, removes any existing webhook without
purging messages, then uses `getUpdates` with long polling. The offset is stored in the database
per connection and advanced only after deterministic processing of the update. Updates that are too
old are ignored according to `MESSENGER_TELEGRAM_UPDATE_MAX_AGE_SECONDS`.

Telegram does not provide bots with arbitrary history. `messenger_room_history` therefore reads the
Galaris log in paginated batches; the returned cursor allows continuing toward older messages.
Photos, documents, audio files, and voice notes remain remotely referenced and are downloaded only
by the attachment pipeline. Albums are grouped across multiple adjacent polling responses within a
short bounded window.

Text responses exceeding 4,096 characters are sent in order as multiple messages. Network errors
and `retry_after` are retried at most three times. A TTS response is converted to OGG/Opus and then
sent with `sendVoice`.

Reference: [Official Telegram Bot API](https://core.telegram.org/bots/api).

## WhatsApp Business Cloud

This bridge targets the official Meta API exclusively. It does not connect a personal WhatsApp
account and uses neither WhatsApp Web nor Baileys.

### 1. Prepare Meta

1. Create a Meta application with the WhatsApp product and associate a WhatsApp Business Account.
2. Create a system user and a permanent token with the required WhatsApp permissions.
3. Record the `phone_number_id`.
4. Choose a random verify token and record the exact Meta application secret.
5. Expose the following public URL over HTTPS:

   ```text
   https://galaris.example/api/whatsapp/webhook/<service_id>
   ```

6. Configure this URL and the verify token in Meta, then subscribe the WABA to the `messages` field.

In the Service’s Messenger tab, select `whatsapp`, then enter `app_secret` and
`verify_token`. In the connection schema, map `access_token` and
`phone_number_id`; each agent connection provides its own values.

The global technical parameters remain:

```text
MESSENGER_WHATSAPP_GRAPH_URL=https://graph.facebook.com
MESSENGER_WHATSAPP_GRAPH_VERSION=v23.0
MESSENGER_WHATSAPP_WEBHOOK_MAX_BYTES=1048576
MESSENGER_WHATSAPP_HTTP_TIMEOUT_S=30
```

The Graph version is intentionally pinned and must be explicitly upgraded after reviewing Meta’s
migration notes.

### 2. Connect an agent

Enter the following on its WhatsApp connection:

- `access_token`: permanent Meta token;
- `phone_number_id`: number identifier, unique among active connections.

The old policy and template fields are still read on migrated connections, without being part of
the new identity mapping. Numbers are normalized to digits. Logs display only an HMAC fingerprint
of the sender, calculated using the application secret.

A connection with only `access_token` and `phone_number_id` receives messages without an
additional phone allowlist. The manager must authorize dialogue in **Supervise → Permissions**
before the agent can reply to an unknown contact; receipt remains visible in pending
conversations. A non-empty legacy `allowed_phone_numbers` list retains its inbound and outbound
restrictions.
The agent’s remote account is linked to its Galaris identity; dialogue checks do not treat it
as an additional human contact.

### 3. Webhook security and lifecycle

The subscription `GET` compares the verify token in constant time. Each `POST`:

1. applies the size limit before and after reading;
2. calculates the HMAC SHA-256 over the raw bytes;
3. compares `X-Hub-Signature-256` in constant time;
4. validates the schema and routes using `metadata.phone_number_id`;
5. persists the `wamid` before acknowledgment;
6. ignores already logged duplicates without error;
7. updates the `sent`, `delivered`, `read`, and `failed` statuses.

The secret, signature, token, audio content, and complete phone numbers are never written to normal
logs.

### 4. 24-hour window and media

A free-form response or media can be sent only within 24 hours of the user’s last message. Outside
the window:

- text uses `template_name` if configured; this template must be approved and accept a text
  parameter in its body;
- without a template, the bridge returns an explicit error;
- proactive media requires an approved media template, which is not automated by this bridge.

Local images, documents, videos, and audio are uploaded to `/{phone_number_id}/media`, then
referenced by their ID in `/{phone_number_id}/messages`. Temporary incoming URLs are resolved and
downloaded with the token in a bounded stream before being cached. TTS voice notes are converted to
OGG/Opus and sent with `audio.voice=true`.

### 5. Verify without exposing the server

Local tests use an ephemeral database, synthetic signed webhooks and a simulated Meta transport:

```bash
make tests-python ARGS='bridge/whatsapp/tests app/conversation/tests/test_contact_authorization.py'
```

They cover reception, duplicates, manager approval or denial, replies and transport errors.
They do not qualify Meta account configuration, actual delivery or Graph version compatibility
with the live service. Without a public HTTPS webhook reachable by Meta, live reception remains
impossible; this bridge has no polling mode. It can remain disabled in **Preferences → Messaging**.

Reference: [Official Meta WhatsApp Business Platform collection](https://www.postman.com/meta/whatsapp-business-platform/overview).

## Matrix

### 1. Configure the homeserver and the agent account

In **Preferences → Messaging → Matrix**, enter the homeserver. When no Service already
uses the `matrix` bridge, the guide offers **Create Matrix Service** to users with Service editing
privileges. This button creates the `matrix` Service, copies the entered homeserver and sets up
the connection parameters below with empty credentials. An existing Matrix Service hides creation
regardless of its code; if another Service already uses the `matrix` code, the guide asks you to
review its configuration. Then open **Services → Connections** to configure agent accounts.

The Service selects `matrix` and carries the `homeserver` setting. The sync timeout remains a global
technical parameter. Each agent uses its own connection to the Service:

- `user_id`: full bot identifier, for example `@agent:example.org`;
- `token`: optional long-lived token;
- `password`: optional fallback when the token is not provided.

With a password, Galaris reuses one device named **Galaris**, stable for each installation
and Matrix account. Active clients for that account share the resulting token across connections:
testing reception or sending a reply creates no additional device and does not revoke
the listener token. Login failures expose the provider reason without credentials;
a startup failure marks reception unavailable without clearing its cursor.
If the server reports an existing device limit, sign out unused older sessions from
the Matrix account page, then retry the reception check.

The old Matrix policy fields are still read on migrated connections, but are not part of the new
matching contract.

Empty allowlists do not remove access to rooms in which the bot is already a member. However,
`auto_join_invites` remains inoperative until at least one explicit allowlist is populated. When
both lists exist, the room and the sender must be authorized. An invitation announcing room
encryption is always refused.

### 2. Messages, responses, and resumption

In **Preferences → Messaging → Matrix → Test reception**, validation uses `whoami`, followed
by a `/sync` snapshot filtered to the encryption state of joined rooms, without downloading
messages or advancing the listener cursor. If an allowed room is encrypted, the check displays
an explicit error: Galaris cannot decrypt its messages and creates no conversation round for
that room. This diagnostic does not interrupt reception in unencrypted rooms. Retrying the
check evaluates the current room state again.

Continuous reception relies on a single `/sync` per connection, shared
with call events. Its `next_batch` is stored in the Galaris log and advances only after the batch
has been fully admitted. A connection created before this guarantee establishes a single baseline
during the upgrade; a new connection processes its first batch immediately. A replayed batch is
deduplicated by event ID.

The bridge supports:

- text, emotes, `m.in_reply_to` responses, history, and user directory;
- images, documents, audio, and video referenced by `mxc://` URIs;
- bounded streaming upload and authenticated download, with fallback for older homeservers;
- OGG/Opus voice notes sent as `m.audio`, with the voice marker understood by Element clients.

Attachments retain the Matrix Service URI and are downloaded only on demand into a server temporary
file that is cleaned up after the call. Names, advertised sizes, and actually transferred bytes are
bounded. `m.notice` messages never create a work item, to prevent loops between bots. An `m.replace`
edit is not interpreted as a new message.

The bridge does not possess Megolm keys and therefore does not claim E2EE support. Encrypted events
and files are ignored on input; any sending to an encrypted room is refused before upload or
emission to prevent a plaintext leak. DMs created by Galaris use a private, unencrypted room and
are recorded in `m.direct`.

Reference: [Matrix Client-Server specification](https://spec.matrix.org/latest/client-server-api/).

## OneBot 11

### 1. Configure the account and adapter

1. In **Services**, enable Messaging, select `one_bot` and enter the Service’s `platform` setting,
   for example `qq`.
2. Map `user_id` and `token` to the connection schema. In **Services → Connections**, each agent
   provides its bot identifier and Bearer secret.
3. Configure the adapter for **Universal reverse WebSocket**, with **segment array** messages.
   The endpoint is `wss://your-galaris/ws/onebot/<platform>/<user_id>`; `ws://` is suitable on a
   trusted local network without TLS. A local network or VPN reachable by the adapter is
   sufficient, without a public URL.
4. Send `Authorization: Bearer <token>`, `X-Self-ID: <user_id>` and `X-Client-Role: Universal`.
   Separate `API` and `Event` connections are refused.

The former global settings remain a compatibility mechanism; new configurations use the Service
and its agents’ connections. **Test reception** calls `get_login_info` and verifies the bot’s
identity; this check does not prove that a human message has arrived.

### 2. Reception, permissions and reconnection

Numeric identifiers are normalized to strings in Galaris, which also preserves other adapters’
alphanumeric identifiers. The bot account is linked to its agent. Each event is checked against
the active connection and its current configuration. Dialogue with an unknown contact waits
for manager approval in **Supervise → Permissions**; denial produces no reply. The canonical
journal deduplicates messages and provides paginated history without requiring NapCat or
Lagrange history extensions.

Calls and responses are isolated by connection, secret and socket. Reconnection replaces the
old socket without allowing it to resolve the new socket’s requests. A send whose response is
lost becomes uncertain and is not retried automatically. Outbound `text` segments preserve
strings resembling CQ codes as literal text.

The reader remains available during admission, with a queue of 64 events and frames of at
most 1 MiB. Queue saturation closes the socket with code `1013`. On disconnect, processing has
five seconds to drain the queue; exceeding that deadline is logged. OneBot has no durable
event acknowledgement: messages still absent from the journal at an interruption, or sent
while disconnected, are not guaranteed recoverable. Files and voice notes are not among
this bridge’s declared capabilities.

### 3. Verify locally

```bash
make tests-python ARGS='bridge/one_bot/tests app/conversation/tests/test_contact_authorization.py'
```

The shared journey uses a synthetic adapter over a real local WebSocket to the assembled API:
authentication, numeric reception, duplicates, permissions, history and replies. Tests also
cover socket isolation, invalid frames, timeouts and reconnection. Testing against the actual
NapCat or Lagrange version remains necessary to qualify remote account access and adapter
extensions.

Reference: [official OneBot 11 specification](https://github.com/botuniverse/onebot-11).

## Common voice notes

PyAV is a direct dependency. Conversion does not call any host `ffmpeg` binary. Shared limits are
located in the advanced area of **Preferences → Messaging**:

```text
MESSENGER_CONTENT_MAX_MB=1000
MESSENGER_VOICE_MAX_DURATION_MINUTES=15
```

The existing incoming pipeline downloads the audio attachment and then uses the configured
transcription model. The `messenger_send_audio_message` tool generates the agent’s TTS and calls
the native `VOICE_NOTES` capability of Telegram, WhatsApp, or Matrix; the other bridges retain the
file fallback.

## Matrix voice calls

With an active Matrix connection and `VOICE_ENABLED=true`, Matrix is also registered as a
`CallProvider`, alongside the other configured voice providers. The bridge implements the v1 VoIP
events `m.call.invite`, `answer`,
`candidates`, `select_answer`, `negotiate`, `reject`, and `hangup`, then exchanges WebRTC audio in
mono 48 kHz PCM with `app.voice`.

Prerequisites:

- the bot account is a member of the room;
- the room contains exactly the bot and one interlocutor;
- signaling events are not encrypted;
- the homeserver ideally exposes `/_matrix/client/v3/voip/turnServer` with TURN credentials;
- the agent has automatic answers enabled on its Chat connection and uses a voice-compatible driver.

Auto-answering respects `VOICE_AUTO_ANSWER_ENABLED` and the invitation duration. The `/sync` flow
remains unique: an internal bus broadcasts call events to the transport to avoid two concurrent
consumers of the same cursor.

This mode covers classic 1:1 Matrix VoIP calls. Encrypted rooms, Element Call/MatrixRTC, and group
calls are not supported.

Reference: [Matrix Client-Server specification — Voice over IP](https://spec.matrix.org/latest/client-server-api/#voice-over-ip).

## Upgrade and validation

After changing the configuration or performing the initial installation:

```text
make upgrade-deps-back
make sync-db
make typecheck
make tests
```

Minimal manual scenario for each bridge: round-trip text, image, document, incoming voice note with
transcription, native voice response, restart without replay, rejected sender, and remote error
without a secret in the logs. For Matrix, then place a call from a v1 VoIP-compatible client and
verify auto-answering, bidirectional audio, interruption, and hang-up.
