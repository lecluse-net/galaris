# Galaris installation and operations

Requirements: Linux, Docker with Compose, Git, GNU Make, OpenSSL, `flock` (`util-linux`) and `ss` (`iproute2`).
Rust, Node.js and PostgreSQL run in Docker. Run all commands from the `galaris` directory.

## INSTALL

```bash
git clone https://github.com/lecluse-net/galaris.git galaris
cd galaris
make install
```

> **Optional configuration — before starting:** edit `.env` and `compose.override.yaml`
> now if you need to customize the public URL, ports, database or other settings.
> Otherwise, keep the defaults: embedded PostgreSQL 19 and port **8484**.

Make includes `compose.ssh.yaml` by default. If you only use external SSH servers,
set `SSH_EXECUTOR_ENABLED=false` in `.env` before the first `make update`.
On an existing site, run `make stop`, change the setting, then run `make update`.
Set it to `true` or remove the line to re-enable the local executor.
Existing local accounts and data are retained. Local connections remain unavailable
while the executor is off. Configure external hosts in **Connections**.

**Upgrading an existing installation?** Read [Migration checks](#migration-checks)
before running `make start`, `make restart` or `make update`.

```bash
make update
```

The Rust server in `back/` runs as the Compose service `back`.
It handles all API traffic, WebSocket connections and background
jobs. Use a new Compose project, empty storage and an empty database for
a fresh installation. Rust DbAdmin prepares storage, initializes PostgreSQL
and checks internal secrets before startup.

1. Open <http://localhost:8484> (or your configured address).
2. Click **Log in** and create the first administrator account.
3. On **Welcome to Galaris**, set the default language if prompted. Open
   **Configure an LLM** and select **OpenRouter** in the **Providers** tab.
4. Enter your OpenRouter key in **Token / API key** and save. Leave the optional
   management key blank. Use **Test connection** to check the key.
5. Return to Welcome and select **Setup complete — open home**.
6. Open **Chat**, select **Galaris** and send a message.

**The agent, models and default profile are preconfigured.** Only your OpenRouter token
is needed after account creation.

## UPDATE

On an installed source stack, `make update` builds and deploys the current checkout.

```bash
make update
```

If your current updater requires `compose.rust-only.yaml`, use Git to fetch and
select the new revision in the same directory, then run `make update`. The old
`VERSION` selector rejects revisions that have removed this file.

Subsequent updates can select a branch or tag directly.

```bash
make update VERSIONS
make update VERSION=<reference>
```

Git selects the requested tag or branch without comparing versions or checking for
specific files in that revision. The selected revision then runs its own update.
`APP_ENV` selects application behavior and Compose configuration. After configuration changes, run `make update`.
Outside development, `make update RELEASE_DIR=<directory>` deploys a qualified
bundle without rebuilding. The installed image can differ from the starting image
used in the bundle's migration test. Use this command separately from `VERSION`. The release
runs the Rust server’s integrated Console editor update command. Follow the [image qualification workflow](docs/en/dev/reliability-operations.md).

### Online application updates

Run `make update` without a mode parameter. New installations include the gateway
from the first `make update`. Keep `artifacts/online/` with the installation.
Allow capacity for two Rust instances and their PostgreSQL pools during updates.
The gateway keeps the published port in both environments. Compose starts the new API
and frontend alongside the existing containers. Once both respond, the gateway sends
new requests to them. Development uses Vite for hot reload.

On a running site the updater checks compatibility and refuses any change that
would require stopping traffic. Older sites without a gateway need one planned
interruption. Back up the database, files and keys, run `make stop`, then run
`make update`. Follow the same sequence for incompatible migrations. Keep the usual `RELEASE_DIR` argument for qualified images.
See the [operator guide](docs/en/admin/installation.md) for recovery.

### Updating a stopped installation

Before upgrading an older installation, take a verified backup and save the matching file
store and encryption keys. On a stopped site the updater runs the candidate Rust
DbAdmin and checks readiness through the frontend. If convergence fails, the application
stays stopped. On an existing source installation, retry with `make update` from
the same checkout. Both `make start` and `make restart` refuse to start while a
migration is pending. Keep the pending marker in place and review the redacted journal
in `artifacts/updates/` if the problem persists. To go back,
restore the pre-upgrade backup and matching files before starting the previous version.
Never connect an older release to the migrated database. For a source
installation still named `rust-backend`, run `make stop` with the previous
Compose files before switching revisions. Rename the service in local overrides
to `back`, then run `make update` from the new sources. Keep the stopped container
until the updater verifies its storage identity and completes DbAdmin. If this
step fails, retry `make update` with the same sources.
The historical Service transfers now run in the existing `public` schema. The full
DbAdmin update still uses a temporary comparison schema and can require an archive schema.
See the [database administration guide](docs/en/dev/dbadmin.md) for details.

## Migration checks

### Python 0.3.1 or Python main to Rust

Source installations from `0.3.1` and the Python `main` revision `9d41762d`
can move directly to the new sources during a planned outage.

1. Finish active work. Verify a consistent backup of PostgreSQL, the full data
   volume, any separate file store and the original keys. Retain the old images
   and configuration for rollback.
2. Preserve the checkout directory, Compose project, `APP_ENV`, database settings,
   encryption key and mounts. Leave the `backend` volume override in place.
3. Run `make update VERSION=<reference>` or select the sources with Git and run
   `make update`. If Python services are active, the new updater asks before
   stopping them. Declining or leaving the answer empty keeps the new sources
   and skips shutdown and migration. Resume with `make update` when ready.
   Keep the stopped containers until migration completes.
4. If convergence fails, review `artifacts/updates/` and retry `make update`
   from the same sources. Keep the stopped containers and pending marker.
   For rollback, restore the original database and files together before
   starting Python.

A live Python site, missing storage or an ambiguous installation blocks
migration. Other historical layouts still require a compatible intermediate
release. Avoid starting new work until you have checked the migrated site.

Check login, a Chat reply after reloading the page and the outcome of a representative
job before resuming normal activity. Some older workflows still need qualification.
Only the Rust API is available. If a job remains pending, check its history before
submitting another request.

If setup fails, inspect the redacted journal in `artifacts/updates/` before
recovery. Never remove the DbAdmin fence to bypass a failed initialization.

## BACKUP AND RESTORE

Keep the installed `back` image and the container sharing the `/data` root
(`ssh-executor` by default, `ide` when local SSH is disabled).
Backup and restore use the installed Rust binary and its PostgreSQL
clients (`pg_dump`, `pg_restore`, `psql`) in a temporary container.

For a release, retain the complete `RELEASE_DIR` at its original path and the
qualified images. Deployment, backup and restore run `galaris-backend release promote`
offline in the Rust image to check the evidence and effective Compose configuration.
Only native version 3 evidence is accepted.

```bash
make save
make save FILE=/safe/location/galaris.tar.gz
make restore /safe/location/galaris.tar.gz
```

By default the archive includes a full PostgreSQL dump, configuration, recovery keys and `/data` except
`/data/files`. Save briefly stops application writers and resumes previously running services.
Restore asks for confirmation before downtime (pass `REPLACE=1` for unattended operation).
It loads data into a fresh copy of the target schema or uses the archived schema if there
are no application tables. Compatibility is determined by the staged import across versions.
Restore validates the archive, saves the current state, stages a new database and replaces
database/data while leaving `/data/files` untouched. Services remain stopped after restoration.
Manage `/data/files` separately with rsync and use the matching snapshot before restarting.
Use `make save KEEP_STOPPED=1` to keep application writers stopped until that rsync finishes,
then resume with `make start`.
For a single archive including the shared root's `/data/files`, use `make save INCLUDE_FILES=1`.
Restore it with `make restore FILE=<archive> INCLUDE_FILES=1`. This replaces the file store
and includes it in the recovery archive. Separate file mounts still require rsync.

If `artifacts/restore-state/pending` exists after an interrupted restore, keep the
application stopped, PostgreSQL available and the original archive in place. Repeat
the same restore command to recover. It keeps a committed replacement or restores the
previous state and requests a new import. Never remove the journal to bypass recovery.
Archives contain secrets and must remain private. See the [backup contract](docs/en/admin/installation.md#backup-and-restore).

## UNINSTALL

Remove Galaris containers and networks, choosing which additional resources to delete:

```bash
make uninstall
```

To accept all cleanup options automatically:

```bash
make uninstall FORCE
```

**FORCE permanently deletes Compose-managed volumes and their data**, local Compose images
and orphan containers. Configuration files, host-mounted directories and external databases
or volumes are preserved.

Embedded PostgreSQL 19 uses `postgres_data` mounted at `/var/lib/postgresql`.
For a standard embedded 17 or 18 installation, take a verified backup and allow space
for a second cluster on the same volume. Run `make stop` followed by `make update`.
The updater uses `pg_upgrade --copy` offline, keeps the original files and starts
PostgreSQL 19 before DbAdmin synchronization. An online update refuses this change.
After upgrading from 17, the old data directory contains the active `19/docker`
directory. Never delete the old directory or run a recursive cleanup on it.
If interrupted, keep the installation stopped and retry `make update`. Never remove
the volume to clear a migration error. External PostgreSQL 17, 18 and 19 with pgvector
are managed by the operator and never upgraded by Galaris.

## OPERATIONS

After installation, `make start` and `make restart` reuse the installed containers
and assume the database is ready. They never run DbAdmin.

```bash
make stop
make start
```

Run `make help` for the application commands. Use `make health` to check the API,
database and workers through the running frontend or gateway. A failed or degraded
probe returns a nonzero exit code. Follow logs with `make log` or filter them with
`make log SERVICE=back`. Development and test commands are listed by `make help-dev`.

See the [detailed installation guide](docs/en/admin/installation.md) for advanced configuration.
