<p align="right"><a href="../../fr/dev/process-qualification.md">Français</a> · <strong>English</strong></p>

# Process testing protocol

Qualification covers process definitions, the engine, user entry points and integrations. Apply it to changes in the editor, variable contracts, actors, recovery, Services and subprocesses. [Execution profile](native-processes.md) · [Catalogue of existing test guarantees](functional-tests.md)

## Run qualification

Run `make tests-process-journeys ARGS='--project=chromium'` for current journeys.
Omit `ARGS` to cover all supported browsers. The `@process-journey` selection
covers Chat input collection, finding and sharing files, resuming after
corrections, decisions, human and agent tasks and loops. Model responses are
simulated. Check launch counts, final values and notifications.
The `native-processes.spec.mjs` file also includes historical import cases
outside this selection.

Use the filename and case ID from the report to isolate a failure with one of these commands.

```bash
make tests-rust ARGS=app::process::
make tests-rust ARGS=bridge::n8n::
make tests-process-python
make tests-front-components ARGS='native-processes.spec.mjs -g "draft simulation"'
make tests-processes-e2e ARGS='--project=chromium -g "FOREACH"'
```

## Review guarantees case by case

| Family | Cases to cover | Result to verify |
| --- | --- | --- |
| Definition and editing | Creation, import/export, reopening, invalid draft, concurrent revision, restoration and archiving. | Reload preserves data and links. History supports restoration. Each new launch resolves the current version. |
| Variables and files | Missing value, explicit `null`, default, false/zero/empty, invalid type and inaccessible file. | Compare expected values with their types. History preserves origin, integrated changes and iterations. Rejected writes stay absent. |
| Actors and admission | Chat, goal, work, launching agent, explicit actor, unavailable participant and revoked access. | The right person receives the request. The authorized agent executes the activity. Admission and reads recheck permissions. |
| Paths | Threshold boundaries, fallback path, convergence, empty and repeated loops, subprocesses and parallel branches. | The trace identifies steps reached and single admissions. Verify each End’s exact output. |
| Process calls | Sufficient, extra or missing inputs, changed or missing output, revision changed before the call. | The picker follows the current output contract. Extra inputs are ignored, missing information is requested and incompatibilities point to the call. Eligible children use the current revision. |
| Waiting and events | Human reply before and after expiry, uncorrelated or replayed message/signal, interrupting timer and stop while waiting. | One branch continues. Late replies preserve terminal states. |
| Effects and recovery | Pre-dispatch refusal, HTTP error, lost reply, crash after a write, replayed command and confirmed continuation. | Check effect counts, receipts, original state and the revision of the new run. Uncertain effects require reconciliation. |
| Simulation and Lab | Linked case, expected output and error, synthetic branch, first difference, failed test followed by saving or cancelling. | Simulation gives the expected result without starting a real run. Lab replays the current version and the editor checks the draft. |
| Permissions and UI | Owner, reader, user outside scope, unauthorized actions, mobile, keyboard, reconnect and late network reply. | The API enforces access and the UI preserves the current draft, run and selection. |

The [simulation tests](../../../back/app/process/simulation/tests.rs) compare the branches taken for an amount of 120 when the threshold changes from 100 to 150. They check that the simulator requests a missing decision. The [human task HTTP tests](../../../back/app/process/run_router/tests/control/human.rs) exercise waiting, answering and cancellation on disposable PostgreSQL.

The [n8n bridge tests](../../../back/bridge/n8n/tests.rs) use a local HTTP server. The [recovery tests](../../../back/app/process/external_refresh/tests.rs) check that a late refresh preserves the terminal result. The `make tests-process-python` command uses a TLS test server and disposable CPython and Monty images. These tests do not qualify a live n8n instance or a deployed remote runner.

To add a case, describe a business situation and name the inputs, actors, versions, expected path and output. Include a normal path, a boundary and a relevant refusal. Combine features when one changes another’s behavior, for example a revision change while a call is waiting. Observe outputs, persisted occurrences, effects and permissions. Replace external dependencies in deterministic suites and exercise real integrations in the dedicated stages.

For a particular business workflow, save and link synthetic examples in the Lab. Replay them against the draft from **Validate**. If a simulation cannot represent a behavior, add a corresponding isolated execution case for the branch and effects to observe.

## Record the outcome

For each stage, record the revision or checkout state, command, environment and link to the evidence. List passes, failures, skips and cases that did not run, with reasons. After a fix, replay the reproducer and the consumers of the changed contract. Use synthetic processes, accounts, secrets and files. The report distinguishes simulation, engine execution and real integrations. Qualification establishes the results of the cases exercised.
