<p align="right"><a href="../../fr/dev/process-qualification.md">Français</a> · <strong>English</strong></p>

# Process testing protocol

Qualification covers BPMN definitions, the engine, user entry points and integrations. Apply it to changes in the editor, variable contracts, actors, recovery, Services and subprocesses. [Executable BPMN profile](native-processes.md) · [Catalogue of existing test guarantees](functional-tests.md)

## Run qualification

| Stage | Command | Expected evidence |
| --- | --- | --- |
| Engine, permissions, Lab, Chat, work items, goals and editor | `make tests-processes` | Pytest and Playwright results, including the n8n bridge and Process references in documents. Processes are created in ephemeral PostgreSQL. Components use Chromium with controlled HTTP responses. |
| Types, frontend logic and translations | `make typecheck` on the development stack | Pyright, TypeScript and frontend unit tests, including graph editing, variable bindings, concurrency and run actions. |
| Assembled application | `make tests-processes-e2e` | One isolated stack per browser with the API, PostgreSQL and the production frontend. Logs and reports identify each journey’s result in Chromium, Firefox and WebKit. |
| Real REST API and reconciliation | `make qualify-process-n8n` | A disposable n8n instance verifies recovery using a confirmed remote write. |
| **BPMN → n8n → BPMN** call | `test_n8n_qualification_maps_a_result_between_two_native_runs` on a disposable n8n instance with the `qualification-cycle.json` workflow imported and published | The workflow transforms the value, the next Process receives it and an unauthorized agent is denied. The [functional catalogue](functional-tests.md) describes `QUALIFY_N8N_URL` and `QUALIFY_N8N_TOKEN_FILE`. |
| Real harness | `make qualify-process-harness` | A Process uses the pinned Claude SDK with a local deterministic model. |
| Python and physical termination | `make qualify-process-python` | A TLS runner **dedicated to testing** verifies isolation, MCP/REST calls, termination and endurance. The qualification environment supplies its URL and tokens. |

Use the filename and case ID from the report to isolate a failure with one of these commands.

```bash
make tests TEST_ARGS_BACK= ARGS='app/process/tests/test_process_qualification.py -k expense_deadline'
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

`test_process_qualification.py` creates expense workflows. It crosses amounts below, at and above the threshold with the human decision, a `null` or omitted comment, and whether the IF node selects the amount. It also covers deadlines, stopping and subprocess contract changes with or without extra input. Each combination has a named pytest case. Specialized suites cover BPMN events, imports, revisions, effects and recovery that extend beyond this matrix.

To add a case, describe a business situation and name the inputs, actors, versions, expected path and output. Include a normal path, a boundary and a relevant refusal. Combine features when one changes another’s behavior, for example a revision change while a call is waiting. Observe outputs, persisted occurrences, effects and permissions. Replace external dependencies in deterministic suites and exercise real integrations in the dedicated stages.

For a particular business workflow, save and link synthetic examples in the Lab. Replay them against the draft from **Validate**. If a simulation cannot represent a behavior, add a corresponding isolated execution case for the branch and effects to observe.

## Record the outcome

For each stage, record the revision or checkout state, command, environment and link to the evidence. List passes, failures, skips and cases that did not run, with reasons. After a fix, replay the reproducer and the consumers of the changed contract. Use synthetic processes, accounts, secrets and files. The report distinguishes simulation, engine execution and real integrations. Qualification establishes the results of the cases exercised.
