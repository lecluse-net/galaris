<p align="right"><a href="../../fr/admin/installation.md">Français</a> · <strong>English</strong></p>

# Install Galaris

**Clone the repository → `make install` → `make update` → enter your OpenRouter token
in Providers → chat with Galaris.**

On a fresh installation, the models and default profile are preconfigured, and the
**Galaris** agent is created with the first administrator account.

## Prerequisites

A Linux host with Docker running, the Docker Compose plugin, Git, GNU Make, OpenSSL
with `flock` (`util-linux`) for maintenance locks and `ss` (`iproute2`) to check ports.
Rust, Node.js and PostgreSQL are provided in containers.
If `jq` is absent on the host, Docker runs it in a temporary container. The first use requires access to ghcr.io unless the image is already cached.

Get the sources from the official repository:

```bash
git clone https://github.com/lecluse-net/galaris.git galaris
cd galaris
```

## 1. Prepare the installation

```bash
make install
```

On a fresh installation, the command asks:

1. Include PostgreSQL? **Yes by default** (`embedded`).
2. Which host port? **8484 by default**. If the TCP port is already used on the host
   or published by Docker, it explains the conflict and asks for another port.

It creates `.env` with `APP_HOST=http://localhost:<port>`, writes `<port>:8484` to
`compose.override.yaml`, prepares configuration and generates secrets. Accepting defaults
prepares a local installation with embedded PostgreSQL at <http://localhost:8484>,
provided that port is available.

Existing files are preserved on reinstallation. If an override exists without `.env`, its
ports are preserved and the script asks you to check that `APP_HOST` matches them.
Images will be built and services started in step 3.
For unattended installation: `make install POSTGRES_MODE=embedded INSTALL_PORT=8484`.
`POSTGRES_MODE=external` selects an external database. An explicit busy or invalid port,
or end of input without a usable port, fails before creating configuration.

## 2. Customize configuration if needed

The generated configuration is ready for a local installation; this step is optional.
Edit `.env` only if needed. Example local configuration:

```dotenv
APP_HOST=http://localhost:8484
APP_ENV=prod
TZ=Europe/Paris
```

- **`APP_HOST`**: the address used to open Galaris. On a server, enter your public URL,
  such as `https://galaris.example.org`, and configure your HTTPS proxy to forward to
  port 8484. This variable does not create a domain or certificate.
- **`TZ`**: your time zone.
- Keep other defaults, including `POSTGRES_MODE=embedded`, and the generated secrets.

The local SSH Console is enabled by default. If you only use external SSH servers,
add `SSH_EXECUTOR_ENABLED=false` to `.env` before the first `make update`.
On an existing installation, run `make stop`, edit `.env`, then run `make update`.
To re-enable the local Console, follow the same steps and remove the line or
set the value to `true`.

With the executor disabled, Galaris skips local account creation for new agents.
Enter your external SSH host directly in **Connections**. Existing local accounts
and files are preserved. Local connections remain unavailable until reactivation.

By default, `compose.postgres.yaml` provides PostgreSQL 19 with pgvector. The
`postgres_data` volume mounts at `/var/lib/postgresql`. For embedded PostgreSQL 17 or 18 on the standard
volume, an online update requests scheduled downtime. Verify your backup and allow space
for a second cluster, including indexes and temporary files. Run `make stop` followed by
`make update`.

Galaris runs `pg_upgrade --copy` offline with the installed and target binaries.
It retains the original files on the same volume and activates `19/docker` after copying.
DbAdmin then synchronizes the schema. The original files are not an independent backup.
After a PostgreSQL 17 upgrade, the active `19/docker` directory is inside the old
data directory. Deleting that old directory would also delete the active database.
After an interruption, keep the site offline and retry `make update`. The updater can
resume activation of a completed copy. Check `artifacts/updates/` for failures.
Do not delete the volume.

With `POSTGRES_MODE=external`,
this file is not loaded: configure `POSTGRES_HOST`, `POSTGRES_PORT`, `POSTGRES_DB`,
`POSTGRES_USER` and `POSTGRES_PASSWORD` for your PostgreSQL 17, 18 or 19 database with pgvector.
Galaris never upgrades the external database server.
If needed, customize Docker **ports, volumes and networks** in `compose.override.yaml`.
To change the exposed port later, edit this file before starting
(for example `8585:8484`) and set the corresponding address in `APP_HOST`.
AI providers and their keys are configured later in the interface.

## 3. Start Galaris

```bash
make update
```

The Compose service `back` handles the API, WebSocket
connections and background jobs. `make update` detects the local installation
and keeps the current Git revision.

- **New project**. The command initializes the installation from source. Use new
  volumes or empty data directories and an empty database. Rust DbAdmin prepares
  the volume, initializes PostgreSQL and checks internal secrets before startup.
- **Python source installation**. For `0.3.1` and Python `main` (`9d41762d`),
  schedule an outage. Finish running jobs and verify a coordinated backup of
  PostgreSQL, the data volume, any separate file disk and keys. Keep the
  original images and configuration. Run `make update VERSION=<reference>` in
  the same directory. The new updater asks before stopping active Python services.
  Declining leaves the new sources on disk and skips shutdown and migration.
  Resume with `make update`. Retain the stopped containers during migration.
  Keep the Compose project, `APP_ENV`, PostgreSQL
  settings, encryption key and `backend` mounts. If migration fails, inspect
  `artifacts/updates/` and retry `make update` with the same sources. To roll back
  to Python, restore the pre-upgrade database and files together. Other historical
  layouts require a compatible intermediate release.
- **Renaming a source installation’s service**. If the service is still named
  `rust-backend`, run `make stop` with the previous Compose files before switching
  revisions. Rename the service to `back` in local overrides, then run `make update`
  with the new sources. Keep the stopped container so the updater can verify
  data ownership. If DbAdmin fails, retry `make update` with the same sources.
- **Existing Rust installation**. After a stop, `make start` reuses installed containers
  and assumes the database is ready. It never runs DbAdmin.
  `make restart` stops services and follows the same rules as `make start`.

If containers are missing or inconsistent, `make start` stops. Check
`make status`, storage mounts and the journals in `artifacts/updates/`.
Never delete volumes or remove DbAdmin safeguards to force startup.

After switching, check login, a Chat reply after reloading the page and the outcome
of a representative job. Some older workflows still need qualification.
Only the Rust API is available. Check the history of pending jobs before
resubmitting a request.

For an image deployment, download the qualified GHCR bundle by its OCI digest,
then run `make update RELEASE_DIR=<directory>`. See the
[publishing and download workflow](../dev/reliability-operations.md).

## 4. Enter the OpenRouter token and start chatting

1. Open the address set in `APP_HOST` — <http://localhost:8484> with the values above.
2. Click **Log in** to create the first administrator account. While no user exists,
   this button opens registration; afterwards it opens the usual login form.
   The **Galaris** agent is created automatically for this first administrator.
3. On **Welcome to Galaris**, set the default language if prompted. Use **Configure an LLM**
   to open **Providers & models** (`/llm?tab=providers`).
4. In the **Providers** tab, select **OpenRouter**. Enter your OpenRouter key in
   **Token / API key** and save. Leave the optional management key blank.
   Use **Test connection** to check the key.
5. Return to Welcome (`/welcome`) and select **Setup complete — open home**.
6. Open **Chat** (`/chat`), choose **Galaris** and send your first message.

**Galaris is ready to chat: your OpenRouter token is the final setting needed.**
On a fresh database, the **OpenRouter** provider, eight models and the **Défaut** profile
are already configured; the Galaris agent uses that profile. You can customize this
configuration later. Use the token from your own OpenRouter account; Galaris ships
no OpenRouter key or account.

Only internal Chat is enabled on installation. To use Nextcloud Talk, Matrix, OneBot,
Telegram or WhatsApp, enable and configure the channel in **Preferences → Messaging**.
Updates preserve previously saved channel choices.

### Bundled configuration

All four text tiers use DeepSeek V4.1 Flash with reasoning efforts `none`, `low`,
`medium` and `high`. The profile also proposes GPT 5.4 Nano for documents, Nemotron 3
Nano Omni for audio and video analysis, Nano Banana Pro for images, Whisper for transcription,
Qwen3 Embedding 4B for embeddings, Jev 1.13 for decisions and Lyria 3 Clip Preview for music.
Sound generation remains unconfigured.
Pricing can be refreshed from the provider.

These defaults can be edited or deleted. Before deleting the profile, create another
one, which may be empty: Galaris always retains at least one profile. Updates do not
restore deleted items or overwrite your settings. Existing installations do not receive
this configuration retroactively.

## Afterwards

`make health` checks the API, PostgreSQL and background workers through the local
entry point. It returns a nonzero exit code when a check fails, including degraded operation.

`make stop` stops containers without removing them; `make start` starts them again.
`make build` builds images only, without changing containers.
`make uninstall` removes the project's containers and networks and offers three separate
confirmations, all **defaulting to no**:

- delete Compose-managed volumes: `yes` or `oui` permanently erases their data, including
  embedded PostgreSQL and stored files;
- delete local images generated by Compose for the project (`--rmi local`): these must
  be rebuilt on the next start;
- delete orphan containers belonging to the same project but absent from its current configuration.

Enter, refusal or no input preserves each optional resource. Images with explicit tags,
including PostgreSQL and search, and shared build cache are preserved. No global `prune`
is run. Configuration, host-mounted directories and external databases or volumes are
preserved. If you retain volumes, keep a verified backup too. After uninstalling,
`make update` refuses to initialize populated storage. Use `make stop` for a temporary shutdown.

`make uninstall FORCE` automatically answers **yes to all three confirmations**, without
reading user input. This permanently deletes volumes and their data, along with the
project's local Compose images and orphan containers.

To build and deploy the current checkout:

```bash
make update
```

If the old `make update VERSION=…` command requires `compose.rust-only.yaml`,
use Git to select the new revision in the same directory, then run `make update`.
The old selector rejects revisions that have removed this file.

For subsequent updates, choose a tag or branch directly, regardless of `APP_ENV`.

```bash
make update VERSION=<branch-or-tag>
```

To list available targets before choosing one:

```bash
make update VERSIONS
```

This queries the configured Git remote and lists all tags (highest versions first), then
all branches alphabetically. It does not modify local sources or start a deployment, and
works before `make install` or with local changes. A Git checkout and remote access are required.

### Online updates

On a new installation, `make update` sets up the nginx gateway on the published frontend ports targeting 8484.
The same gateway serves production and development. Both environments start the new
frontend and API before switching traffic. Only development uses Vite for hot reload.
A development proxy on an external network can reach the gateway under the original
frontend name without publishing a host port.
Keep `artifacts/online/` with the installation. Reserve enough memory and PostgreSQL
connections for two Rust instances during the switch.

On a running site `make update` checks the database in read-only mode and prepares the new
server while the old one serves traffic. New requests switch servers after verification.
Once the new route is verified, the gateway closes connections on the previous route
without waiting for clients to disconnect. Real-time sessions can reconnect. If a transfer
was interrupted, check its outcome before retrying. Queued tasks resume after the old
server finishes protected work. The previous version’s web assets remain available.

- For a legacy installation without a gateway or an incompatible change, the updater
  refuses the switch and leaves the site running. Schedule an interruption, back up
  the database, files and keys, then run `make stop` followed by `make update`.
  Retain `RELEASE_DIR=<directory>` for qualified images.
- After an interruption inspect the latest journal under `artifacts/updates/` and retry
  `make update` with the same sources or bundle, without switching revisions.
  Keep both containers and `artifacts/online/pending` until recovery completes.
- Verify Chat, incoming messages and a representative assignment. Check that
  `/api/health/ready` reports `status=ready` and `rollout=active` after the switch.

This procedure covers compatible application versions on one host. PostgreSQL,
gateway and host upgrades require separate maintenance.

### Updating an already stopped installation

For source deployments, `make update` builds
images, checks mounts and uses Rust DbAdmin to apply
the schema, migration actions, reference data and privileges. It checks
`back` readiness through the frontend, then refreshes the documentation index.

Take a verified pre-upgrade backup and keep its encryption keys and matching file store.
Failed convergence leaves application services stopped. On an existing source installation,
retry `make update` from the same checkout. While a migration is pending, `make start` and
`make restart` refuse to start. DbAdmin checks the actual database and applies outstanding
changes before services resume. Leave the pending marker in place. If convergence fails
again, check the journal for the underlying error. To return to an earlier release, first
restore the pre-upgrade database and files. Never start the older image on migrated data.

Each attempt writes a private `artifacts/updates/update-*.log` file and prints its path.
It retains stages, exit codes, the one-off migration output, image identities and backend logs since the
attempt began, without a tail limit. Fatal and nonfatal DbAdmin errors remain available
in that file even when the backend cannot start or the next attempt recreates its
container. Recognized secrets are redacted before writing; the latest 100 journals
are retained. Send this file when reporting a failure; no SQL query is needed to read
these errors. Incomplete collection is reported and fails an otherwise successful
update, while preserving any original failure.
Older journals containing only stage
metadata cannot reconstruct output they did not record.

Without `VERSION`, no Git fetching or selection takes place: existing sources are used,
including local changes, detached tags or branches without an upstream.
With `VERSION`, `.git` must exist in the installation (directory or worktree file).
An exact tag takes priority over a branch
with the same name; an unknown reference fails before any container changes.

Local source modifications block Git synchronization; ignored `.env` and override files
are preserved. Run `make update` to apply configuration changes.
Without `.git`, `make update` builds existing sources and rejects `VERSION`.
`APP_ENV` selects application behavior and image targets, never permitted branches.
`make update RELEASE_DIR=<directory>` deploys a qualified bundle outside `dev`, without `VERSION`.

If an update separating Memory from Documents stopped on a `memory_items.share_id` or
`share_kind` constraint while creating contacts, fetch the fix and run `make update` again.
DbAdmin automatically resumes the transfer and prepares the retained columns; existing
archives and permissions remain preserved.

## Backup and restore

```bash
make save
make save FILE=/backups/galaris.tar.gz
make restore /backups/galaris.tar.gz
# Equivalent, including paths with spaces:
make restore FILE=/backups/galaris.tar.gz
```

Without `FILE`, the archive is stored under `artifacts/backups/`. By default it includes a complete
PostgreSQL dump (all schemas, including migration archives), `/data` except **`/data/files`**,
configuration, recovery keys, a manifest and SHA-256 checksums. Symlinks are preserved without
following their targets. Sockets are transient and are not archived. Archives contain secrets,
use mode `0600`, are not encrypted and must remain in protected storage.

Keep the installed `back` image and the container sharing the `/data` root
(`ssh-executor` by default, `ide` when local SSH is disabled).
Backup and restore use the installed Rust binary and its
PostgreSQL clients (`pg_dump`, `pg_restore`, `psql`) in a temporary container.

For an image deployment, retain the complete `RELEASE_DIR` at its original
path and the qualified images. Deployment and maintenance scripts use
`galaris-instance release promote` in the Rust image to verify the evidence
and effective Compose configuration offline.

The `bin/backup.sh` script selects files. The `core.backup` module coordinates the archive and calls DbAdmin to dump PostgreSQL without synchronizing the schema.
`make save` pauses running application services to stop writes. PostgreSQL remains available. Save
resumes those services even if copying fails. A shared lock prevents concurrent backup,
restore and deployment commands.

To include `/data/files` in one archive, specify the same option on both commands.

```bash
make save INCLUDE_FILES=1 FILE=/backups/full.tar.gz
make restore INCLUDE_FILES=1 FILE=/backups/full.tar.gz
```

**Full restore replaces files**, including those added since the backup. The recovery archive
includes them. A scope mismatch fails before downtime. This option requires a compatible
image and a real `files` directory in the shared root. Use rsync for separate mounts.

Full archives (version 2) stream the data tar in ordered parts of up to 8 MiB
(`data.tar.000000000000`, etc.) into the same gzip file. Each save reads all data while
application services are stopped, without staging an uncompressed data tar on disk.
Verification and restore also stream the data tar. Allow space beside the archive
for database dumps, configuration and the recovery archive. The data volume must
hold both incoming and existing files. PostgreSQL must hold both databases during replacement.

Before downtime, Galaris checks database creation and ownership privileges, then compares
incoming file sizes with free space on the data volume. This minimum excludes filesystem
metadata, concurrent writes, database storage and archive space.

To copy `/data/files` separately at the same logical point, run `make save KEEP_STOPPED=1`.
Application services remain stopped after the archive; perform the separate rsync, then
run `make start`. PostgreSQL stays active. This option also retains the stopped state on
backup failure so recovery remains an explicit operator decision.

Before downtime, `make restore` verifies integrity, archive paths and the encryption key,
then prompts for replacement. Answer `y` to proceed. For unattended operation, pass
`REPLACE=1` on the command line. Without confirmation the services remain in their initial state.

Galaris and PostgreSQL versions are informational. A staged database tests compatibility.
For targets with application tables, restore recreates the target structure without rows,
imports archive data and sequences, then applies indexes and constraints. **Existing data is
replaced**, including rows in target-only tables, which remain empty. For a database without
application tables, restore uses the structure from the full dump. Required extensions must
be available on the target server. An incompatible import prevents replacement. Downgrades
can fail. Check application compatibility before restarting, especially on an initially empty target.

If the key differs, recover `ENCRYPTION_MASTER_KEY` from the archive's
`secrets.json` member and configure it in `.env` before retrying. A `before-restore-*.tar.gz`
archive retains the current state. The dump is restored into a temporary database before
database/data replacement. Handled failures attempt to restore the previous state and retain
diagnostics. The database role must be able to create and rename databases; PostgreSQL roles
referenced by dump ACLs must already exist. Privileges are never automatically elevated.

**Recovering an interrupted restore**. If `artifacts/restore-state/pending` exists,
retain that journal, the installed image, the original archive and all volumes in place.
Keep application services stopped and make sure PostgreSQL is reachable. Repeat the
same `make restore FILE=...` command. This invocation handles recovery only.
Galaris checks database and storage identities. If PostgreSQL committed the replacement,
Galaris keeps the restored data. Otherwise, it restores the previous state and reports
that the import is still outstanding. Repeat the command to import the archive.
If recovery fails, inspect `artifacts/updates/` and retain the journal, databases
and temporary directories.

Services remain stopped after restoration. By default `/data/files` is neither saved nor modified:
coordinate its **separate rsync** snapshot and select a compatible application binary before
starting. A recovery archive on the same disk does not protect against losing that disk;
keep an off-host copy. `make tests-backup` exercises the public commands on a fully synthetic
Docker installation.

If startup fails, check `make log SERVICE=back` or `make log`.

[Advanced configuration and operations](README.md) ·
[User guide](../user/README.md) · [All Make commands](../dev/make-commands.md)
