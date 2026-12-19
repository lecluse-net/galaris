<p align="right"><a href="../../fr/dev/testing-reliability.md">Français</a> · <strong>English</strong></p>

# Chat and agent execution reliability

The automatic `Quality` workflow runs the quick checks. To exercise browser journeys in CI, dispatch the workflow with `full` enabled. Locally, `make tests-e2e` runs those journeys and `make quality` runs the complete quality suite.

## Isolated browser stack

With `RELEASE_DIR` pointing to a standalone Rust bundle, `make tests-e2e`
runs Chromium, Firefox and WebKit against the exact two images in the bundle.
The journey recovers a pending Chat approval after reload, creates a task,
checks Work delivery over Socket.IO and verifies persisted data and files.
Only the model provider is simulated.

Without `RELEASE_DIR`, the same suite builds local images. Each browser gets its own internal network, PostgreSQL, volumes and synthetic data. SQL creates the test account before server startup. Playwright also checks localization, the proxy, HTML sanitization and conversation continuity across a PWA update. Scenarios that depended on injected test routes are outside this qualification. See [decision 0343](../../../_bmad-output/decisions/0343-retire-python-server.md).

## Backend concurrency and contracts

Each backend test invocation owns a distinct Compose project. Integration tests use disposable PostgreSQL, separate connections and real commits to exercise locks and concurrent writes. Coverage includes concurrent round/Work claims, expired leases with
and without effects, and an abrupt worker process exit after committing a claim.
An old owner cannot build, complete or fail a round reclaimed by another worker.
Process tests also reject payload changes from late callbacks or snapshots,
including duplicate terminal statuses. Slow publication must let generation
continue and converge through a cumulative snapshot without queuing fragments.

The common conformance kit runs against Internal, Hermes and OpenAI Messages
adapters with scripted I/O. Adding a driver requires a new conformance case.
Frontend tests exhaust every contiguous partition of a short Unicode response,
including duplicate delivery, and verify reset followed by stale redelivery.

## Protecting against an observed regression

1. Capture the trigger, durable state and event sequence using entirely synthetic data;
   do not copy and anonymize production data for repository fixtures.
2. Verify the test fails before fixing the runtime.
3. Test the affected contract and add a browser journey for visible failures.
4. Synchronize with events/barriers, not arbitrary delays.
5. Check durable effects and reload behavior, not just event emission.

Extend this suite with crashes around delivery commits, ambiguous external
effects, plans and child work items, long sessions, and separately budgeted real-model
evaluations. Controller-port tests alone do not prove these properties.
