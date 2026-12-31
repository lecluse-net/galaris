<p align="right"><a href="../../fr/dev/desktop.md">Français</a> · <strong>English</strong></p>

# Electron desktop client

The independent `desktop/` package reuses the server interface and bundles the
Vue/Quasar server selector, local MCP settings, tab bar, and Electron runtime.
The Linux package also includes the Wayland helper. Remote views stay isolated from local operations.
See decision [0292](../../../_bmad-output/decisions/0292-desktop-client.md) and the
[user journey](../user/desktop.md).

## Build and verify

```bash
make build-desktop    # prepare the local Linux executable during development
make start-desktop    # launch the last local build without compiling or installing a .deb
bash bin/desktop.sh install     # create/update package-lock.json in Docker
bash bin/desktop.sh build    # strict types and launcher/main/preload builds
make tests-desktop    # build, unit rules, Electron journeys under Xvfb
bash bin/desktop.sh package  # x64 AppImage and .deb in desktop/release/
bash bin/desktop.sh package-deb  # local x64 package in artifacts/desktop/deb/
bash bin/desktop.sh package-windows # unsigned x64 Windows installer, Docker/Wine
```

These commands do not use the application stack or its secrets. Dependencies are retained
in a Docker volume identified by the lock. Synthetic diagnostics and screenshots live
under `artifacts/desktop/`. Tests disable the Chromium sandbox only inside their isolated
container; the shipped client retains `sandbox: true`.

Close Desktop before running `make start-desktop`. Electron reuses the Galaris
profile, including the VNC relay credentials, and focuses any running instance.
On Ubuntu with AppArmor, local launches may require `userns` permission for the
absolute path to `artifacts/desktop/local/linux-unpacked/galaris-desktop`.

To test the Debian package on Ubuntu with AppArmor, close Galaris and install the
`.deb` just built by `package-deb`. This replaces the installed client even if
the version number is unchanged. Open Galaris from the applications menu or run
`galaris-desktop --ozone-platform=wayland` in your Wayland session. The package's
AppArmor profile applies to `/opt/Galaris/galaris-desktop`. Launching from
`linux-unpacked/` can fail before the application loads.

The launcher reuses native Quasar components from the graphic reference and the shared
Solaire palette. It follows the system theme and selects en/fr/zh catalogs from the system
language. The remote interface retains its own language and user preferences.
Its HTML title follows `PageHeader` through Quasar Meta, falling back to authorized,
translated navigation labels and the most specific parent route for nested pages.
Electron follows title changes for each tab, including
background tabs.

`server.json` contains only the server origin in the Electron user directory. The atomic
write of this tiny file does not yield to concurrent cancellation. Cookies, caches and
web storage live in a separate persistent partition for each origin. HTTP is accepted
only in development for loopback addresses. A failed connection preserves the last saved
server and keeps the launcher usable.

The local `galaris-desktop:` protocol serves only bundled assets. The preload exposes bounded
launcher and tab operations; each invocation verifies the window, main frame and exact URL,
with separate authorization for the two interfaces. Remote tabs are `WebContentsView`
instances without a preload; only the local tab bar has one. Each view retains its state
while another is selected, sharing a server partition. Same-origin new windows become tabs;
blob/data previews remain isolated windows. An explicit tab close dismisses the view
directly, including the last tab. Closing the window, switching servers and installing
an update still respect `beforeunload`. A veto retains the affected view. When quitting,
the first veto opens a native confirmation on the main
window. **Cancel** keeps the tabs that are still open. **Quit without saving** closes them all
and exits the process. No tab list is persisted.
The session enables the `fr` and `en-US` Hunspell dictionaries on Windows/Linux; words are
processed locally. Electron downloads dictionaries from its default CDN. The context menu
offers suggestions, dictionary additions and editing actions. Previews have no preload.
The local tab bar is a native view above the remote views. Inside the Galaris shell
(`.page-container`), an isolated adapter reserves its height in the content and observes
the sidebar inset, theme, page surface, and visible dialogs or fullscreen previews. It reports
only these presentation values
through bounded console messages from the selected origin's main frame, without exposing
a remote API. The main process clamps the inset and recalculates views when switching
tabs, zooming or resizing. While the active tab has an open modal or fullscreen preview,
Electron hides the bar and gives the view the entire content area. The bar returns when
the last modal or preview closes. The sidebar retains its full height. Below 1024 CSS pixels,
or without this shell (external sign-in, older interface), the bar spans the window above
the remote view. The adapter and its observers disappear with the document; this layout
does not require a server rebuild.
Rich-text editors retain their custom menu; Shift+right-click allows the native menu
without changing the selection. Internal links opened in tabs are isolated from their
opener, matching existing `noopener` consumers.
Permissions reject third-party
frames and origins and request native consent for supported capabilities. Local program
schemes are never passed to `shell.openExternal`. Invalid certificates remain rejected.

## MCP relay

The main process discovers well-known user configurations and files selected through
the native file picker. It stores the fingerprint of each shared configuration for
the selected Galaris server. The local renderer receives MCP summaries and status. Commands, arguments,
local URLs, and variables stay in the main process. Stdio instances start on demand
for each MCP session.

Sharing creates an HTTP Service using the web session's `SERVICE_EDIT` privilege.
The session is used for explicit registration. The desktop then uses a credential
scoped to that relay. The server keeps a separate secret in the protected Service
configuration. Desktop credentials use the system key store when available. On Linux
without a usable key store, settings use a user-owned file with mode `0600`.

The desktop retrieves jobs and returns replies by HTTPS POST to the existing Galaris
origin using the Chromium network stack. The backend calls the hosted MCP endpoint
on its existing internal HTTP listener with a separate credential. Connection and
function permissions follow the normal MCP path. In-flight requests are encrypted, expire, are
claimed once, and are removed after delivery or expiration. HTML views use the same
relay as tools. The main process rejects resource reads with a `file:` URI.
Unsolicited notifications, sampling, and elicitation stay local.

## One-shot capture in Chat

The main process associates an ephemeral key with the desktop tab that sends a
Chat message. It establishes presence over the existing HTTPS origin and adds
the key to the outgoing message request. The backend binds presence to an
account and an active web session family. The turn catalog hides
`chat_screenshot` when a turn merges messages from different origins. The tool
checks the live session and conversation access before and during the request.

Outside VNC sharing, only the local consent window can obtain Electron display capture permission,
after a selection and user gesture. It extracts one bounded JPEG and immediately
stops the track. The preview stays local until confirmation. The temporary
encrypted reply in PostgreSQL is removed after consumption or expiry. After
validating the current turn, the Chat Service saves the image in the server's
managed file storage. The tool returns the canonical `file://<uuid>` URI, file
name, and MIME type. The agent can attach the file using this URI. Closing the
tab, disconnecting, and expiry invalidate pending requests.

## Screenshots during VNC sharing

The Desktop main process opens one outbound WebSocket at `/ws/desktop-vnc`
on the Galaris host and port. The first message authenticates the account and
device. Tokens stay out of the URL. Registration, consent, MCP calls, commands,
JPEGs and automatic Chat captures use this channel. The proxy must forward HTTP
upgrades under `/ws/`. Installed clients use WSS. Plain WS is limited to loopback
development. This requires no inbound port, network VNC server or RFB tunnel.

The native menu contains the sharing switch, status and errors. An isolated local
`WebContentsView` with no preload stays detached from all windows and keeps one
video track without audio, selected through the PipeWire portal on Wayland.
Each authorized request uses the live track. Server checks and Chat storage
still apply. The WebSocket relay also exposes `vnc_open`, `vnc_status`,
`vnc_screenshot` and `vnc_close` through the agent MCP endpoint.
It returns a bounded JPEG image block excluded from the persisted receipt.
Closing an agent session releases its reservation. Only the device can start sharing.

`vnc_open` and `vnc_status` advertise observation mode with `view_only`.
For each capture, Desktop waits up to 400 ms for the video to present a frame.
On a static desktop, the available JPEG remains readable with `refreshed=false`.
Only `refreshed=true` confirms a frame was presented during the request. Its
contents may be unchanged. The `frame` counter numbers captures. The owner
can repeat the last session close without affecting a new session.

Coordinates start at the top left of the JPEG (`width`, `height`).
`source_width` and `source_height` describe the video track before downscaling.
When those dimensions change, `geometry_generation` increases even if the JPEG
size stays the same. Desktop discards a capture if the source resizes during encoding.
The server checks the session, decoded JPEG dimensions and 375,000-byte limit.
Older clients may omit both source dimensions. The portal uses coordinates local
to the stream. This sharing mode exposes neither global desktop coordinates nor input control.

## Wayland control prototype

Manual control launches `galaris-wayland` in a separate process. Linux packages
include its source and license in `resources/wayland-source`. It links the system
LibVNCServer, LibVNCClient, GLib, GdkPixbuf and PipeWire libraries. On Debian,
check for `libvncserver1`, `libvncclient1`, `libpipewire-0.3-0` and an
`xdg-desktop-portal` backend supporting RemoteDesktop and ScreenCast. The helper
requires one monitor, its logical size and both input devices. It rejects partial
grants. The stream must provide CPU-readable four-byte RGB or BGR pixels.
A format change ends sharing. See [decision 0345](../../../_bmad-output/decisions/0345-desktop-wayland-control.md).

The menu at the right edge of the Desktop tab bar manages the grant.
Desktop identifies the private chat from its DOM attributes. The server
binds a fresh screen session to the tab, direct room, agent owner and `vnc` relay.
Desktop consent supplies the tools to private Chat without creating a persistent
agent connection. Service restrictions and any existing account policy apply.
Only the grant digest is stored in `control_binding`.
The server rechecks permissions every five seconds on the WebSocket. A denial
or a broken connection stops sharing. Desktop never reconnects automatically
or replays an input command.

The native `vnc-agent` checkbox authorizes agent initiation only in the current
private chat. It establishes the same relay with no open portal. In this mode
`vnc_open` starts the helper and `vnc_close` releases it while the local grant
remains available. Revocation cancels an outstanding picker and the relay.

A new message from that tab enables the internal Rig worker to offer the authorized
tools to a vision model. When `vnc_open` is available, each model call receives
the `galaris-vnc` skill in its system prompt. It explains how to observe the screen,
act, verify the result and report a rejected call. Tools requiring approval stay excluded.
A screenshot feeds the next multimodal call. The journal keeps metadata without
the JPEG. External MCP calls are limited to the separate observation mode.

With `view_only=false`, authorized agents can call `vnc_type`, `vnc_press` and `vnc_mouse`.
Each action requires the latest screenshot to have `refreshed=true` and consumes
its `frame` number when transmission starts. Mouse actions also require a matching
`geometry_generation`. The driver receives RFB key and pointer events. When the
owner closes the session or the local user revokes access, Desktop interrupts
the sequence and attempts to release held keys and buttons before closing the
driver. A transmission error ends sharing and prevents automatic retries.
After five seconds Desktop interrupts an ongoing action and attempts to
release held inputs. Some characters may already have reached the application.

On a test Wayland desktop, check denial in the portal, then grant control.
In private Chat, ask the agent to open a session, locate an editor in the JPEG
and click it. Capture again before typing `Bonjour, été !`, then read the next
image. Test fractional scaling and revocation during typing. Separately verify
that the multimodal model request includes the JPEG. These live checks are pending.

## Distribution and updates

`electron-builder` produces Windows NSIS, Linux AppImage and Debian packages.
The client finds the highest newer stable `desktop-X.Y.Z` tag in the public
`lecluse-net/galaris` releases. It ignores server tags, drafts and prereleases, and
hands the selected release's own `latest.yml` or `latest-linux.yml` feed to
`electron-updater`. The selected server URL cannot change the feed. Windows and AppImage
download automatically and offer an explicit restart. Closing alone installs nothing.
Debian packages require a manual upgrade. User sessions survive updates.

Update and startup failures are retained locally in `desktop-update.log`, next to
`server.json`, with stage, version, cause, error code, exit status when supplied and stack.
Two bounded files are retained; credentials and sensitive URL parameters are removed
before writing. Diagnostic storage failures are reported in the launcher without hiding
the original failure. The client adds no external telemetry.

The `Desktop client` workflow tests and builds previews on native Linux and Windows
runners. `Publish release` continues to publish server source from `X.Y.Z` tags, using
the server changelog. It does not build Desktop installers.

To prepare a Desktop release, run `bash bin/desktop.sh prepare-release patch` once
for a fix (0.4.0 → 0.4.1) or `bash bin/desktop.sh prepare-release minor` once
for a feature (0.4.0 → 0.5.0). The command increments the Desktop version in both
manifests without creating a commit or tag. Linux and Windows builds reuse this
version independently of the server. Check that it exceeds the latest published
Desktop version. On the final committed source, run
`make release-check RELEASE_REF=<commit>` before creating or pushing the matching
`desktop-X.Y.Z` tag. The tag starts the guarded `Publish desktop` workflow. You can
also dispatch it for an existing tag. The workflow qualifies the exact commit again,
builds Windows NSIS, AppImage and Debian x64 from those sources, and attaches the three
installers, the NSIS blockmap and both update manifests to one draft. It verifies the
complete upload before publishing and never marks it as the repository's latest release.
Official downloads are attached to the matching `desktop-X.Y.Z` release on
[GitHub Releases](https://github.com/lecluse-net/galaris/releases).

If an upload fails after the draft is created, it remains private. Check with
`gh release view desktop-X.Y.Z --json isDraft`. Only if it is still a draft, discard
it with `gh release delete desktop-X.Y.Z` without `--cleanup-tag`, then rerun the
workflow for the unchanged tag. Do not edit or delete a published release. No
electron-builder build publishes directly. Functional tests stay in `Desktop client`,
separate from both publication workflows.

For signed Windows releases, configure the GitHub secrets `DESKTOP_WINDOWS_CERTIFICATE`
(base64 PFX or an electron-builder-supported URL) and
`DESKTOP_WINDOWS_CERTIFICATE_PASSWORD`. Publication requires signing and fails when it is
missing; preview builds may remain unsigned. Keep the certificate and publisher identity
consistent for updates. Never put certificates or GitHub tokens in the repository or
distributed assets.

Before shipping, check on real Windows and Linux systems: installation, relaunch,
connection, microphone/camera, calls, downloads, notifications and upgrading from one
published version to the next while preserving the session. Synthetic update tests cover
concurrent checks, failure/retry, progress and chosen restart. The real engine downloads
a synthetic file, rejects a corrupted digest and succeeds on retry; these do not prove signed
installation on a real workstation or physical devices.
