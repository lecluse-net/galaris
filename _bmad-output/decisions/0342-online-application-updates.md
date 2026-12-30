# 0342 — Online application updates

Use the same update command in every environment. Install the gateway on
first startup. Determine whether the application is running from Docker.
Refuse ambiguous inventory and incompatible live changes. Never fall back
to stopping an active installation. Run convergence only when the operator
has already stopped the application.

Source installations from Python 0.3.1 and the last Python main revision
(9d41762d) enter the same offline path after an explicit stop. Verify the
stopped source containers, original mounts, owner, database and encrypted
signing identity before migration. Keep the previous server stopped until
native convergence succeeds, credentials pass validation and its stopped
Rust replacement exists. Bind interruption recovery to the previous container
under the DbAdmin fence. Refuse ambiguous layouts and live Python transitions.
Exercise both historical sources through `make tests-upgrade` independently
of immutable Rust release qualification.

Keep a stable nginx process on the frontend's published ports. In development
keep the existing Vite server on these ports and route its API requests through
nginx. Start a temporary second Rust instance and, outside development, a
second frontend. Pin the
proxy to the exact container name, validate its configuration, reload gracefully
and confirm both the generation and application readiness. Keep the two most
recent static asset trees. Existing browser sessions may reconnect. A browser
with an active Chat call, draft or multipart upload defers automatic reload.

The host maintenance lock serializes deployment and backup. A read-only selector
mounted into Rust allows one instance to start background workers. The other
accepts HTTP while waiting. After confirming the selected route through ingress,
terminate only retired nginx workers so persistent clients cannot delay the switch.
This can interrupt transfers on the old route.

Correction (2026-12-30): updates take priority over running jobs and calls.
Once the new route answers, stop the former owner immediately with SIGKILL.
Never wait for jobs, calls or HTTP connections to finish. Confirm the stop
before releasing the successor. Retain the handover phase on disk so a retry
can finish it, including a pending `drain` phase from an older controller.
Never replay a client write at the gateway.

The successor resumes interrupted inference from durable state. Fence the old
attempt, account for abandoned calls and queue a new attempt atomically under
the same inference identity. Preserve pauses, cancellations, deadlines and
source authorization. Tool effects must follow their source checkpoints and
receipts. Never resubmit a prompt over an unconfirmed external effect.

The candidate checks the live PostgreSQL catalogue against its database model
in a read-only transaction. Source changes and differences between image files
do not establish database incompatibility. Never require a source fingerprint
or an allowlist of builds. Schema changes and edge replacement require explicit offline
convergence. Operators must retain the rollout directory and route all clients
through the published port. This arrangement leaves the host, database and
edge as single points of failure.

Qualify changes with `make tests-update-online` and the existing update tests.
A successful HTTP probe measures availability at the sampling interval only.
Verify business effects separately with synthetic active work and recipients.
