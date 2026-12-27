<p align="right"><a href="../../fr/components/ssh-executor.md">Français</a> · <strong>English</strong></p>

# Embedded SSH Executor

This service provides a persistent Linux environment for Agents using the internal
harness or embedded Claude Agent. It
exposes no host port: the backend reaches it through the private Docker network for SSH/SFTP and
through a private Unix socket for the permitted management operations only.

The single `galaris_data` application volume is mounted at `/data` by the backend and this
executor. Embedded Console data is grouped without any additional mount:

- `/data/ssh-executor/home` retains Agent home directories and Git repositories;
- `/data/ssh-executor/state` retains the UID registry, host keys, and authorized public keys;
- `/data/ssh-executor/run` carries the private socket shared with the backend.

This service's `/data` mount is declared alongside the backend mount in `compose.override.yaml`.
The local Console is enabled by default. To use external SSH servers only, set
`SSH_EXECUTOR_ENABLED=false` in `.env` as described in the
[installation guide](../admin/installation.md). Local data is preserved.

When enabled, Galaris attempts to create a local account for each new compatible
Agent. You can also activate its local Console in **Connections**.
The login is exactly `Agent.code`. The system rejects incompatible codes without changing them.
SSH passwords are disabled, and root-controlled public keys remain outside the home directory. The
corresponding private key stays encrypted in Galaris.

Common commands:

```sh
bash bin/maintenance.sh status-executor
make log SERVICE=ssh-executor
docker compose exec ssh-executor bash
make restart-service SERVICE=ssh-executor
bash bin/maintenance.sh backup-executor
```

To use another machine, create or edit the Agent's `console` connection with its SSH and SFTP
parameters and pinned host key. No Driver component changes. Mode is detected automatically: a
target remains in standard mode until a working `galaris-exec --version` is found. After a
successful SSH test, the interface can install or update the versioned helper under
`~/.galaris/bin/galaris-exec` without root access, then verify the
`operation_recovery_available` capability. The button remains available for a v1 helper even
in enhanced mode. Detection prefers an available v2 helper over a v1 user installation.
The external target must provide `/bin/bash` and Python 3.11 or newer; the helper retains
this compatibility independently of the backend's Python version.

Use `console_exec` for short commands. Separate edits from long test suites or builds, launch
those with `console_start`, and follow them with `console_poll` using the same identifier.
During recovery, a `running` receipt acknowledges the launch of `console_start`, but does not
complete an interrupted `console_exec`. An unknown outcome remains blocked; upgrading the
helper cannot recreate missing receipts for older operations.

Rig Core and embedded Claude Agent can both receive the default Console. When the Console
reports a lost receipt, the attempt ends before another inference request. To resume the work item,
Galaris looks up the operation ID on the original SSH connection and
account. It checks the connection and permissions again after lookup. The confirmed receipt
appears in the work item details and reaches the model before its next request. Proposing the same
command in the same directory with a different tool or timeout does not run it again. A changed
connection, a disabled function, or an unavailable receipt blocks recovery.
