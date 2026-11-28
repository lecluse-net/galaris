# 0321 — Return-to-test connections in native Processes

Status: accepted.

The typed process editor models repetition with an IF and a return-to-test connection
from the end of its True branch. The same IF input receives the initial flow and each
return. The condition is tested anew on each occurrence. False leaves the loop.
Repetition drawn as sequence flow uses this connection. Saved WHILE subprocesses keep
their execution semantics.

The graph marks the return with a `loop_return` setting, exported as a `galaris:loopReturn`
sequence flow extension. The forward graph remains acyclic. Each return closes a
single-entry, converging body and is the last step’s sole outgoing flow. Forward
convergence ignores returns. Completing an iteration admits the next IF occurrence
under the run lock and persists its optional deadline in the same transaction.

A standard BPMN loop on a task, call activity or embedded subprocess is stored as
`standardLoopCharacteristics`. Its formal XPath 1.0 condition, timing and optional
cap are frozen with the process definition. The activity marker shows the
BPMN loop glyph. The scheduler commits the completed iteration count before it
admits the next iteration.

A plain embedded BPMN subprocess uses the same durable scope for a single
execution of its body. Every implicitly started path is admitted in the same
transaction as the subprocess enters waiting. The outer activity resumes after
its last active descendant completes. The graph and XML preserve the presence
or absence of modeled start and end events.

A Terminate End Event persists a stop request on the event occurrence and fences
active occurrences in its current BPMN scope. The scheduler resumes effect
shutdown after interruption. At an embedded level it delivers completion to the
enclosing activity only after shutdown is confirmed. A terminated multi-instance
scope is counted separately from completed instances and publishes no item.

An Error End Event reuses durable scope interruption. It records a compatible
boundary on the closest enclosing activity and routes there after shutdown.
An exact code precedes the unqualified handler within a scope. A called process
persists its uncaught modeled error for the caller to propagate.

An interrupting Error event subprocess catches an error inside its own
scope before it reaches the owning activity's boundary. Scope interruption
records the selected handler. After effect shutdown, the handler start is
admitted in the same transaction as the interrupted descendants are closed.
The handler completes the scope within the same run.

An event subprocess Timer Start registers a deadline with the scope
admission. Timer subscriptions remain separate from the activity frontier.
The scheduler consumes a due subscription and admits its handler atomically.
An interrupting timer reuses durable scope interruption before its body
starts. Closing the scope drops its pending subscriptions.

A recurring timer persists the calendar anchor and the index of its next
occurrence. The scheduler advances that cursor in the handler's admission
transaction. Once the scope's main flow completes, existing handlers
finish and remaining subscriptions cannot initiate new handlers.

A timer boundary binds its subscription to the attached activity
occurrence. Interruption stops the activity itself and all descendants
before the boundary continues. Normal completion disarms the timer and
persists the continuation while non-interrupting branches are still active.

An explicit BPMN parallel gateway consumes the oldest token on every modeled
input per scope occurrence and keeps surplus tokens for later firings. The
same gateway may synchronize and split. New gateways and BPMN imports without
Galaris extensions use this behavior. Saved Galaris gateways without an
explicit converging direction retain their existing execution semantics.
Implicit convergence in the typed profile consumes activated inputs and
retains the activity dependencies carried by every joined boundary branch.

A BPMN exclusive gateway passes each incoming token through independently,
including in the typed profile. Its ordered XPath conditions and optional
default are represented by BPMN outgoing references, formal expressions and
the gateway's default attribute. The same executable node kind continues to
read historical IF definitions with their existing expression and convergence
rules. BPMN Diagram Interchange carries the optional X marker.

An inclusive BPMN gateway evaluates every outgoing condition. An inclusive
merge reuses the durable input queue and checks the paths from each active
token to the incoming flows in its scope occurrence. It waits when a token
can reach an empty input and cannot reach an occupied input without passing
the gateway. This permits a merge to proceed with a subset of inputs and to
re-evaluate its readiness when upstream tokens change paths.

New editor definitions and ordinary BPMN imports use BPMN token semantics.
An activity admits an occurrence for each incoming token, and a return to
an upstream node remains an ordinary sequence flow. A Timer event on the
path implements the delay. The workflow snapshot records these semantics
per scope. Historical Galaris definitions retain implicit convergence and
their existing IF return settings.

Activities evaluate XPath conditions on outgoing flows after their outputs
are integrated and completion dependencies are resolved. All eligible paths
are admitted together. A default flow receives the token only when no other
path matches. Multi-instance activities route from the enclosing activity once.
