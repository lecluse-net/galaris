<p align="right"><a href="../../fr/admin/code-editor.md">Français</a> · <strong>English</strong></p>

# Configure the conversational code editor

`code-executor` supervises code-server 4.141.0, with its image and digest pinned in
`code-executor/Dockerfile`. The backend gateway serves `/api/code/gateway/` on the
same URL as Galaris and revalidates HTTP and WebSocket sessions. Do not publish the
broker on 8766 or the code-server Unix sockets.

## Origins and access

`APP_HOST` is the sole public origin, such as `https://galaris.example.net`.
No subdomain, public IDE port or `CODE_EDITOR_ORIGIN` setting is required.
In production, Nginx forwards `/api/code/gateway/` requests and WebSockets to the backend,
preserving the external Host and protocol. This route retains IDE headers without
inheriting the shell CSP or application static-file handling.
In development (exactly `APP_ENV=dev`), Vite provides the same routing;
`APP_HOST=http://localhost:8484` works. Other labels require HTTPS for the editor.

The IDE cookie is scoped to its session path and remains HttpOnly, `SameSite=Strict`
and Secure over HTTPS. The gateway filters application cookies and bearer credentials
before contacting code-server. The shell and IDE nevertheless share a browser origin:
code-server and its frontend extensions belong to the same trust boundary as the shell.
Repository and process isolation remains enforced by the broker and Linux namespaces.
Apply changes through the usual update procedure after preparing configuration and
documentation, on explicit request.

Assign `CODE_ACCESS` to the relevant human roles. The agent’s owner and the agent each
receive an explicit grant on a newly presented workspace. Existing grants remain distinct
from Chat and Agent permissions; the pane provides no sharing management. Launch tickets last 60 seconds,
are single-use and travel in URL fragments. IDE cookies are session-scoped, HttpOnly,
Secure over HTTPS and bound to the browser login family.

## Embedded Console

The broker accesses `ssh-executor` volumes over a private network, with an independent
credential initialized by `code-secrets`. Each IDE process receives only its approved
checkout, Git metadata and profile. Editable sessions receive read-only mounts of the
Unix account’s `.gitconfig`, `.config/git` and `.ssh`. Other repositories, Galaris secrets
and the Docker socket are not mounted in editors.

The launcher is trusted: Bubblewrap uses Linux namespaces, non-system identities and
no capabilities in editors. Compose’s seccomp, AppArmor and systempaths exceptions
apply to the broker. The Linux host must permit user namespaces. Unsupported hosts
report the IDE unavailable; a visual setting cannot substitute for read-only confinement.
Agent Console SSH forwarding remains prohibited.

The target must be a non-bare Git checkout inside the canonical home. The entire home
and escaping symlinks are rejected. Worktrees are supported when their common Git metadata
is within that home. Discovery and mount descriptors verify directory identities: changing
a connection or replacing a checkout cannot silently retarget an old workspace.

## External SSH Console

The external Console uses its configured SSH account on a Linux amd64 or arm64 host.
The kernel must allow the account to create user namespaces and isolated mounts.
Edit mode applies Landlock scoping for abstract sockets and signals where available. The Rust
executable bundles VS Code and reaches it over signed SSH channels to a private Unix
socket. The SSH target requires no Python, Bubblewrap, Docker, or systemd user service.

In **Connections**, open the agent's Console and select **Install or update galaris-exec**.
Galaris encrypts the private key for that installation in its database and places the
public key in the executable. Each signed request answers a challenge from the
executable and expires shortly afterward.
After verifying the new release, an update closes the connection's editor sessions
before switching, even when the previous editor no longer responds. Recovery profiles
remain available. Save open files before updating.

`make update` maintains managed installations on active connections. Galaris verifies
the archive and sandbox before selecting the new release and its key, then removes
obsolete releases. Automatic maintenance also closes the editor sessions. Running Console
operations are not interrupted and can delay activation.
Removing a legacy managed installation verifies that it belongs to the account and
identifies any remaining Docker resources. If components from that version are still
present, migration uses `/usr/bin/python3` to run the legacy uninstaller.

To remove an installation, close open editor sessions and select **Uninstall
galaris-exec** in the connection's SSH settings. Repositories, editor profiles,
and Console operation receipts are retained.

Editor processes continue to mount approved repositories, their Git metadata and the
selected Git and SSH configuration. Read-only sessions have read-only repository mounts
and run without network access. The SSH tunnel uses the Console transport key.
Git uses the account's forge keys. `chat_repository_show` requires an active Console
and can present an existing checkout without installing software.

## Operations, recovery and verification

If `make update` fails at the `editors` stage, inspect the private diagnostic path printed
under `/data/update-diagnostics/`. It records the stage, recognized causes and redacted
technical output. For `sessions_active`, close sessions on all connections that share
the same Unix account, including hidden editors. For systemd failures, inspect the user
service journal on the target. Correct the cause and rerun the update.

The backend reconciles sessions every ten seconds. Streams recheck grants and connection
configuration at the same interval. IDE profiles survive expiry and revocation for authorized
recovery; retaining a profile grants no access. The pane provides no session deletion
control; obsolete profiles require administrator maintenance after drafts are saved.
Quotas reject new instances rather than evicting potentially
dirty buffers. The broker accepts at most eight active IDEs and 64 retained profiles,
with at most eight active IDEs per Unix account; stopped profiles do not consume that
active quota. The synthetic fixture used about 510 MiB
with one IDE; these limits suit the default 8 GiB memory ceiling. Extensions and larger
repositories can increase consumption: monitor that ceiling.
Runtime diagnostic logs are bounded to 1 MiB per session. Profiles can
contain work data: size and monitor the `code_profiles` volume.

A profile belongs to a human session: repository (Console connection and checkout),
Galaris user, read/edit mode and browser login family. Reopening reuses the matching live
session or a stopped profile for the same user/repository/mode. Other live login families
remain independent. The internal path is `/var/lib/galaris-code/sessions/<uuid>/profile/`,
in the embedded Console's `code_profiles` volume or the external runtime's `profiles` volume.

After expiry, **Retry** rechecks grants, login family and repository identity, resumes
the same profile if necessary and renews the cookie without replacing the iframe.
If the IDE process stopped, the pane retains this window and opens a recovery window
on the same profile. The native client cannot restore its old IPC connections after
a complete server restart. Users can access and copy drafts from the previous window.
Another restart requires confirmation before replacing only the recovery window;
the original stays retained and there are at most two iframes per open repository.
Network failures preserve the buffer; revoked access stays denied.

### Archive and recover a profile

Run maintenance only during an authorized administrator intervention. Save files and close
the Galaris tabs using the editor before stopping its runtime. The tool refuses concurrent
maintenance while the broker runs, and refuses profiles still mounted by orphaned IDE
processes. It never modifies repositories.

For the embedded Console, create a private backup directory, then:

```bash
mkdir -p artifacts/ide-backups
chmod 700 artifacts/ide-backups
docker compose stop code-executor
docker compose run --rm --no-deps --entrypoint python3 \
  -v "$PWD/artifacts/ide-backups:/backup" code-executor \
  /opt/galaris-code/profiles.py list
```

The tool makes no network requests. Reuse the `run` command, replacing `list` with:

- `archive <uuid> --output /backup/<uuid>.tar.gz` to back up a profile without removing it.
- `retire <uuid> --output /backup/<uuid>.tar.gz` to create a complete private archive before
  removing the profile from the quota. Backup errors or an existing archive leave the
  profile intact. Drafts are never automatically discarded.
- `restore /backup/<uuid>.tar.gz` to restore the same UUID without overwriting an existing profile.

Keep private archives on backed-up storage. Then run `docker compose start code-executor`
and reopen the repository as the authorized user. Reopening rechecks the grants and checkout identity.

`make tests-code` checks mounts, consultation, worktrees and Git against a synthetic SSH
forge. Backend Code tests use `make tests` and ephemeral PostgreSQL. Pane tests use real
components with explicit fixtures; native scenarios in `compose.code-tests.yaml` use actual
code-server. They do not deploy or modify an existing installation.

The browser qualification exercises actual source saving through the gateway in Chromium,
Firefox and WebKit. Native Markdown webviews are qualified separately where working.
With this pinned upstream version, Firefox preview resource loads failed through its
virtual CDN; this limitation is accepted for the first stable delivery. Use Chromium
or WebKit for this preview; Firefox source editing remains supported. A separate
expected-failure scenario tracks the limitation without masking editing or recovery
regressions. A related upstream issue is
[code-server #7913](https://github.com/coder/code-server/issues/7913).
The image also lacks optional VSDA browser assets; native editing uses its fallback.

Galaris and its navigation extension retain CeCILL 2.1. Upstream code-server, VS Code OSS
MIT notices and third-party notices remain in the image; the extension includes the Galaris
license. No Microsoft Marketplace is added; code-server retains its upstream catalog.
Review licenses of any additional redistributed extensions.
