# 0322 — FOREACH gateway in native Processes

Status: accepted.

Typed definitions can model FOREACH as a gateway with two outgoing flows, one
for the iteration branch and one for completion. The iteration branch is visible
alongside the rest of the workflow. Its leaves finish the pass. The continuation
is admitted once the saved array snapshot is exhausted. Legacy FOR subprocesses
retain their representation and behavior.

The editor offers FOREACH in the Loops group of the connection menu. Its looping
symbol has one entry, a top output for each item, and a straight exit for completion.
Definitions store this behavior as a gateway with Galaris extensions in BPMN XML.

An embedded subprocess can use standard BPMN
`multiInstanceLoopCharacteristics`. The executable profile supports a literal
cardinality or a local collection with an item binding in sequential or parallel
mode. The graphical editor uses the corresponding horizontal or vertical
multi-instance marker. The scheduler records parallel admissions in batches
and isolates branch convergence by instance.

Task and call activity instances keep the modeled activity identifier and
have individual occurrence identifiers. The parent occurrence controls
continuation and diagram status. The BPMN collection input is linked through
the activity data input association.

An XPath reference to an integer process variable can provide the instance count.
The scheduler snapshots the resolved value at entry and retains it across
sequential iterations, parallel batches, and engine restarts.

Multi-instance activities can finish after a threshold of fully completed
instances. The sequential iteration index records completed instances. In
parallel mode, the scheduler records the incomplete scopes and fences them
against further work. The outgoing flow is activated after the stop of their
running effects is confirmed.

Tasks and call activities can bind a scalar output to a BPMN collection output.
The engine stores the scalar on the completed occurrence and publishes the
array with the outgoing flow in one transaction. It orders results by instance
admission. When the activity finishes early, the array contains the results of
the completed instances. A conflicting shared data write fails the activity
under the normal workflow integration rules.

An embedded subprocess can also bind a scalar output to a visible collection
data object. The instance start occurrence owns the scalar while its body
executes. Shared and instance-local writes use the same transaction and activity
receipt. The scheduler records an item only when all the branches in its
instance finish. Each nested instance can bind its own scalar under the same name.

Both bindings reference the ordinary process variable registry. The array is
validated before dispatch. Each item is bound in the execution context of its
iteration. This scope is persisted with the child occurrences. The binding is
read-only and the shared process variable registry retains the value it had before
the iteration. Results explicitly written to other variables use the ordinary
process integration rules.
