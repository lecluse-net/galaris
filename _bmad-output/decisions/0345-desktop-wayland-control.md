# 0345 — Local Wayland control in Galaris Desktop

Accepted for the Linux prototype on 2026-12-19. Extends [0323](0323-desktop-mcp-relay.md)
and [0324](0324-chat-desktop-screenshot.md).

Screen observation keeps the existing capture-only grant. Control requires
an explicit local action and a new RemoteDesktop session. The helper requests
one monitor through ScreenCast in that same session. The pointer uses the
monitor's logical coordinates, with no global offset. Keyboard focus remains
under compositor control. A changed stream format invalidates this mapping
and ends the grant. Desktop never persists a portal restore token.

The Linux package includes a separate GPL-2.0-or-later executable and its sources.
The executable uses the system LibVNCClient and LibVNCServer libraries over an
unnamed Unix socket pair. Only input events cross this pair. PipeWire feeds the
server framebuffer and the helper encodes a JPEG directly from that memory on
request. There is no network listener. The main process owns the command pipes
and opens a single outbound WebSocket on the existing Galaris origin at
`/ws/desktop-vnc`. The client needs no inbound rule, additional server port
or public RFB endpoint. The socket carries the account and device credentials
in the first message, followed by authorization, liveness checks, tool requests,
input acknowledgements and bounded JPEGs, including automatic Chat captures.
The ordinary Desktop MCP relay and manual Chat consent retain their own HTTP
contracts. A broken socket ends the grant without fallback or automatic retry.

Only a direct native text conversation with the authorized internal agent can
control the desktop. The private Chat button accepts trusted user clicks in
an isolated world. The tab strip owns the independent local indicator and stop
control. Neither control gives a remote renderer IPC or device credentials.
Changing rooms or tabs ends the grant. Work, Deep, group chat and public MCP
bearers cannot dispatch keyboard or mouse events.

The device authenticates its registered relay on initialization of a fresh
Chat screen session before starting the portal. The server binds the tab, owner, room, agent, account and
effective policy. It stores a digest in the nullable `control_binding` column.
An idle session renews only while this binding still matches. Ordinary and
pre-upgrade sessions have no grant. Desktop checks the private
principal even on the first open. Each action goes through the external MCP
dispatch ledger after fresh discovery and authorization. A bounded image
accompanies the next physical Rig call without entering checkpoints or
receipts. Tool responses still contain the frame metadata.

On 2026-12-28 Desktop added an opt-in for agent-initiated sharing. Only the
native menu can grant it for the current private chat. The authenticated socket
can now be available before a monitor is selected. In this mode `vnc_open`
starts a fresh portal session and `vnc_close` stops its helper. A local start
without this opt-in retains the original desktop-owned stream lifetime.

Closing an agent lease leaves the local grant available. Local revocation closes
the helper and the relay. The helper attempts to release held inputs before
closing the portal. A transport failure can leave an uncertain outcome and
must never trigger an input retry.

Protocol references include the [RemoteDesktop portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.RemoteDesktop.html),
[ScreenCast portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.ScreenCast.html)
and [LibVNC APIs](https://libvnc.github.io/doc/html/).
