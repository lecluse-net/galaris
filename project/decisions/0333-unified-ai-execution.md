# 0333 — One application boundary for AI execution

Status: Accepted

The Rust backend exposes one application-facing AI execution façade in `app.agent`.
Callers supply the same request envelope and choose one of three modes:

| Mode | Execution owner |
|---|---|
| Simple inference | One logical model operation, without dispatching tools. |
| Agentic | Galaris owns the model/tool loop, limits and effect replay. |
| Harness | The configured harness owns its loop. Galaris adapts its events and result without running a second loop. |

The request carries the execution identity, caller and model selection context,
inputs and limits, with typed options for the selected mode. A caller does not
select a transport or change drivers mid-run. Provider and harness capabilities
are checked at admission. Resuming uses the original binding and checkpoint;
current authorization can prevent an operation but cannot broaden that binding.

Streaming and waiting for completion consume the same execution. The public
stream contains zero or more `AIMessage` events, then exactly one normalized
`AIResult` in its existing versioned terminal envelope. Transport events,
provider payloads and private runtime checkpoints are not a second application
contract. The façade does not claim that every external tool effect is knowable.
An ambiguous effect is reconciled or reported, not submitted a second time.

Task and Conversation retain their existing leases, durable transitions and
delivery rules. Tool domains retain authorization and execution of their
effects. The model journal retains physical submission and usage accounting.
The façade composes these owners through their ports rather than introducing a
parallel queue, tool ledger or result store. API and bridge adapters translate
their external protocols instead of exposing this internal contract directly.

Qualify new execution behavior through this boundary on isolated PostgreSQL.
Exercise success, tool calls, restart before and after the durable receipt,
ambiguous submissions, authorization changes and accounting. Keep provider
wire tests for translation and add consumer tests for distinct domain guarantees
such as delivery and lease ownership. Neither replaces the shared execution tests.
