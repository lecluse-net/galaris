<p align="right"><a href="../../fr/user/desktop.md">Français</a> · <strong>English</strong></p>

# Install Galaris on Windows or Linux

[Back to the user guide](README.md)

The desktop client opens your Galaris server in a dedicated window. A server and network
connection are still required; the installer does not install the server.
The PWA and browser access remain available.

## Install and connect

On [GitHub Releases](https://github.com/lecluse-net/galaris/releases), find the highest
stable `desktop-X.Y.Z` release and choose the file for your x64 system. The repository's
**Latest** release is for the server and does not provide Desktop installers.

- **Windows:** run `Galaris-<version>-x64.exe`, then open Galaris from the Start menu.
- **Ubuntu with AppArmor:** install `Galaris-<version>-amd64.deb` and start Galaris
  from the applications menu. The package supplies the profile for the Chromium sandbox.
  If a standalone copy reports “No usable sandbox” or “SUID sandbox helper”, use the
  installed package and keep the sandbox enabled.
- **Linux with AppImage:** place `Galaris-<version>-x86_64.AppImage` in a writable personal
  directory, enable execution in the file properties, and open it.
  Depending on your distribution, AppImage FUSE support may be needed.
- **Debian/Ubuntu:** `Galaris-<version>-amd64.deb` is an alternative integrated with the system.

On first launch, enter the **HTTPS** Galaris address supplied by your administrator,
such as `https://galaris.example.org`, then choose **Connect**. Use the base address,
without a path or query parameters. HTTPS certificates must be trusted by the system.
Then sign in through the usual Galaris interface.

The client restores the server on its next launch and retains its own session, separate from
your browser session. Galaris session expiration and revocation rules still apply.
Each server address has separate cookies and local data. To change servers or retry after
a network failure, use **Galaris → Change server…**. Closing this configuration window
returns to the existing Galaris window.

## Share a local MCP

Open **Galaris → Local MCP** from the desktop menu. **Discover** reads user
configurations for Claude Desktop, Codex, Visual Studio Code, and Cursor. For
another application or a project configuration, choose **Import configuration**
and select a JSON or TOML MCP file. Discovery only reads these configuration files.
Discovered servers stay private.

Turn on the switch for the MCP you want. The signed-in account needs permission to
edit Services. The selected server creates an **HTTP MCP Service** with the
discovered name. In **Services & connections**, create or select a Connection
for an agent, test discovery, and set function permissions. For use in Chat,
also enable the selected tools in **Conversation tools**.

The Service code uses the name shown in **Local MCP**. For example, `inventory` exposes
the `stock` function as `inventory_stock`. Spaces and unsupported characters are adapted
to the tool naming format. If another Service uses the code, choose another name in the
local configuration. For an older MCP Service with a `desk_…` code, turn sharing off and
back on to rename the Service in place with its connections and function permissions. New
calls use the new code.
If the name is reserved or already in use, the relay remains available under its old code.

MCP tools run with the local application's permissions. The relay rejects direct
reads of `file://` resources on the device.

Create the agent Connection without an account or password. If the MCP requires a
token, set its HTTP headers in the local MCP file or use an environment variable
available to the client. For example, `bearer_token_env_var` names the variable that
provides the token. The client presents those credentials to the MCP on the device.
If an HTTP or SSE MCP rejects access when you turn on sharing, the client shows the
error before registering the Service. Correct the configuration, choose **Discover**,
and try again. `stdio` commands use their configured environment.

The client supports `stdio` commands and Streamable HTTP or SSE endpoints on
loopback. The desktop contacts the Galaris HTTPS address to run the relay. No
additional inbound port is required. If the network filters HTTPS traffic,
it must allow requests from the desktop client to your instance.

Sharing applies to this device and the selected server. Closing the client or
putting the computer to sleep makes its MCPs unavailable. A configuration
change detected by **Discover** pauses sharing until you approve it again.
Turning off sharing keeps the Service and Connection settings. Deleting the
Service in Galaris revokes its relay on the server.

## Allow screenshots on demand

Desktop opens a secure WebSocket to your usual Galaris address. The computer
accepts no inbound connections. No VNC port or port forwarding is required.
If your network uses a filtering proxy, it must allow the WebSocket upgrade
on `/ws/desktop-vnc`. Start sharing again if the connection drops.

After connecting, check **Galaris → VNC · Allow screen captures without prompting**.
On Linux Wayland, select a screen or window in the system picker. Windows and Linux X11
share the primary display. Anything visible on the shared source can appear in screenshots,
including notifications.

Your account needs permission to edit Services to register the `vnc` relay.
Desktop registers the relay automatically. While sharing is active the server can request screenshots repeatedly,
including from Chat, without a new prompt on the device. Desktop sends one image per
request. This option does not enable keyboard or mouse control.

If you resize the shared window during a capture, the agent may need to request
another image. Sharing stays active on the same source.

The check mark in **☰ → Galaris** indicates that sharing is active. Uncheck the
option to stop sharing. If sharing fails, reopen the menu to see the error and retry.
Stopping the source in the operating system, switching servers or restarting Desktop
also ends sharing.

## Allow control on Wayland

On Linux Wayland, control is available only in a **private chat with the authorized
agent**. Enable sharing in Desktop alone. The agent in that chat receives the
permitted VNC tools for the duration of the share without a server-side connection
to configure. Use an internal agent with a model that supports images and tools.
Your account needs permission to register the relay in Services.

1. Stop any current share. Open a direct conversation with the agent in Desktop
   in standard mode.
2. Click the sharing icon at the top of the conversation, immediately to the
   left of the call button, or the indicator at the far right of the tabs.
   Desktop registers the relay and checks the agent's permissions before
   opening the system dialog. Allow one monitor, keyboard
   and mouse.
3. The light is gray when off, orange during setup and green when sharing.
   Send your instruction in that chat. Depending on its permissions, the agent
   can request screenshots as needed, move the mouse, click and take another
   screenshot to check the result.
4. Click either control again to stop sharing. Changing rooms or tabs, locking
   the desktop or suspending the system also stops control. Revoking required
   permissions stops sharing at the next permission check, even
   when the chat is idle.

Keyboard input goes to the focused application, even if it moves to another
monitor. Use a test desktop without sensitive data. If you started sharing
manually, it stays active after the agent closes its session.
Autonomous work, group chats, Deep mode and
external MCP clients cannot control the desktop.

### Let the agent start and stop sharing

In the private chat, open **☰ → Galaris** and check **VNC · Let this chat’s
agent start screen, keyboard and mouse sharing**. This option is off by default.
The blue light means the agent can request sharing. Desktop has not started
capturing the screen yet.

Send your instruction. When the agent calls `vnc_open`, Wayland asks you to
choose a monitor and allow control. The light turns green when sharing starts.
The agent can request images with `vnc_screenshot` and use the mouse with
`vnc_mouse`. Calling `vnc_close` releases the monitor and turns the light blue.
Each new start opens the system picker again.

Uncheck the option to revoke permission, even during setup. Manually stopping
an active share also revokes permission. It ends when you change chats or tabs,
close the client or go five minutes without sending a new message.

If setup fails, check that the RemoteDesktop portal and the
[helper libraries](../dev/desktop.md) are available. You can still select
capture-only sharing from the menu.

## Show an agent part of your screen

For a one-off screenshot, you don’t need to start sharing. In a conversation
started from Desktop, the agent calls the **Chat** Service’s `chat_screenshot`
MCP tool. The request opens on the device and in the session that sent the
message. The tool is available during text turns in internal Chat.

When VNC sharing is off, choose a screen or window, take a screenshot, and review the preview. The
**Send screenshot** button uploads the image to the Galaris server.
**Decline** or closing the window cancels the upload. Each request requires a new
decision. Galaris saves the image as a private managed file for the agent and returns
a `file://…` URI the agent can attach to its message.

## Tabs and spelling

To the left of the tabs, **Back** and **Forward** browse the active tab’s page history.
They are disabled when no page is available in that direction. The **Reload** button
or **Ctrl+R** reloads the active tab. The **☰** button opens
the application menus (server selection, updates, editing, tabs and view); the classic
menu bar is hidden. **Alt+Left** and **Alt+Right** remain available.
In a wide window, this compact bar sits to the right of the sidebar, above the page
title, and follows the sidebar when it collapses. Only the active tab joins the page;
other tabs remain separated from its edge. In a narrow window, or on an external page,
the bar spans the window above the content.
Modals and fullscreen previews cover the tab bar. It returns when the last modal or preview closes.

The **+** button after the last tab or **Ctrl+T** opens another Galaris page. **Ctrl+W** closes the current
tab; **Ctrl+Tab** and **Ctrl+Shift+Tab** switch tabs. Internal links opened with Ctrl+click,
the middle button or “Open link in new tab” stay in the window. Each page retains its
navigation and drafts when switching tabs. Tabs share the server session; restarting
reopens only its home page. Closing a tab is immediate, even with VS Code open.
Closing the last tab closes the window without confirmation.
Each tab shows the title of its current page and follows page and language
changes. This information comes from the Galaris server interface: the server must also
be updated to replace the previous uniform “Galaris” title.

French/English spellchecking is enabled in text fields that allow it. Right-click an
underlined word for suggestions and **Add to dictionary**. Rich-text fields outside
Documents retain their custom menu: use **Shift+right-click** for native suggestions.
Code editors may disable
spellchecking. The first dictionary download requires Internet access; typed text is
not sent to the dictionary download service.

## Updates

The interface and web features come from the server, like the PWA. A server update does not
require reinstalling the client. Reloading may be necessary.

The **Windows** client and **Linux AppImage** check official `desktop-X.Y.Z` releases for their own updates
at startup and every six hours. Downloads happen in the background. Once ready, choose
**Restart to update**, after saving your current work, or **Later**. Simply closing the
client does not trigger installation. **Galaris → Check for updates** allows manual checks
and retries. A failed download does not prevent using Galaris.
The AppImage must remain writable by its user.

If an editor reports unsaved changes, save them before switching servers or restarting to
install an update.

The **Debian** package does not replace itself automatically: download the new official
`.deb` and install it over the old version. Choose AppImage for integrated updates.
Development builds do not check for updates.
If you installed a preview built before the dedicated Desktop updater, replace it manually
once with an official installer. The old preview cannot discover these Desktop releases.

## Permissions and limitations

The client asks for permission before allowing the selected server to use the microphone,
camera, notifications, or clipboard reading. Operating system permissions still apply.
External links opened in a new window use your usual browser; resource previews stay
isolated inside the client. OAuth sign-in flows keep HTTPS navigation in the same window.

Close the main window or choose **Galaris → Quit** (**Ctrl+Q**) to exit the client. If a tab
reports unsaved changes, choose **Quit without saving** to exit and discard those changes, or
**Cancel** to return to the tab. This version does not run in the system tray and does not
guarantee notifications when closed. Calls and notifications require
qualification on your system; automated tests do not verify physical devices or Web Push
delivery.

Conversations, work items and Documents remain on the server. Uninstallation does not guarantee
logout: on a shared or transferred device, sign out in Galaris before uninstalling.
Changing servers retains the previous server's local session for a later return.

If connection fails, check the address, network and certificate validity. Do not disable
HTTPS protections. Never send passwords or cookies to support.
