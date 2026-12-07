<p align="right"><a href="../../fr/dev/native-processes.md">Français</a> · <strong>English</strong></p>

# Native BPMN profiles and data contracts

Lab campaigns store synthetic inputs in `app.dataset` through its public facade:
`dataset_id`, revision and a `data://` URI. They create no Document. Admission
checks permissions and freezes the cases. The native
`lab_process_campaigns.dataset_id` FK is additive; the nullable legacy
`dataset_document_id` FK preserves existing campaigns. A constraint requires
exactly one source. See decision
[0225](../../../project/decisions/0225-process-lab-native-datasets.md).

## Resource ownership

Current BPMN is stored directly in `process_definitions.bpmn_xml`. Process owns its
revisions (`process_definition_revisions`) and authorizes resources before delegating permissions
to `app.share`. `process_definition_grants` remains a historical migration source without business writes.
Creating, editing, sharing or restoring a definition never creates or modifies a Document.
Documents contain HTML and Datasets contain JSON. Launches freeze BPMN, graph and revision
without a Document reference.

<a id="bpmn-model-projection"></a>

### BPMN XML import and preservation

The process editor displays the selected process diagram. **Download BPMN**
exports the complete saved file, including historical files the editor cannot
display.

Under `/api/processes/internal`, submit a graph or the `xml` field to
`POST /validate`, `POST /definitions`, and `PUT /definitions/{code}`. The
selected process must be executable. The saved document retains sibling
processes, collaborations, diagrams, and extensions. Use `process_ref` to
select a process in a file containing several. Historical revisions remain
downloadable, and restoration requires an executable process.

The backend validates BPMN documents against the official BPMN 2.0.2 and BPMN DI
schemas. Errors identify the file and line. The backend image includes five
schema files with hashes checked at build time.
[Official OMG schemas](https://www.omg.org/spec/BPMN/2.0.2)

Collaboration edits also validate the full document
before creating a revision. If a historical document triggers a schema
diagnostic, download the file, repair the XML, and submit it through the API.

Sequence Flows connect nodes in the same process or subprocess.
Messages and Event Sub-Processes are among the elements
that cannot serve as endpoints. A parent-level flow can reach a Start Event
or leave an End Event of an ordinary Sub-Process. When the shapes appear on
the same BPMN DI plane, the Sub-Process must be expanded and the Event bounds
must touch its boundary. Documents without those shapes are checked
structurally. An edit to the main document can preserve a historical
violation of these rules as long as it introduces none. Supplied BPMN
imports are also checked when validating a new model.

A default flow must be an outgoing flow of the node that declares it. An
activity with a conditional output needs at least one other outgoing flow.
An expression on the default flow is preserved in the imported XML and
ignored during routing. Outgoing flows from Start Events, Parallel
Gateways, and Event-Based Gateways cannot carry a condition.
[BPMN 2.0.2, § 8.4.13, § 10.5.2, and § 10.6.6](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=125)

### Execution projection

The application validates XML generated from an executable graph. When the
editor replaces the graph in an existing document, it also checks the complete
result before saving. Direct XML imports in this projection go through
the BPMN 2.0.2 and BPMN DI schemas before compilation. Validation covers the
whole document, including processes alongside the selected one. Historical
revisions can still be restored and executed if they compile.

A document can contain several processes and their collaborations. During import,
`process_ref` identifies the XML process to edit and execute. When exactly one
of several processes has `isExecutable="true"`, it is selected by default.
The API requires an explicit selection for ambiguous documents. The selected
identifier is stored as `galaris:processRef` at the root of the saved version.

The execution projection also returns `declared_executable` for the selected
process. The value `false` covers a process declared non-executable and a
public process. The editor opens the BPMN model. The engine excludes these
processes from new launches, including Message admission. Existing runs
continue using their snapshots. An undeclared private process returns `null`
and retains legacy manual launching. Signal Starts require an
executable declaration. [BPMN 2.0.2, Table 10.1](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=175)

Saving the graph preserves the other processes and their shared definitions.
The selected process uses its own diagram positions first. Its annotations
and collaboration diagrams remain in the XML. Deleting an element still
referenced by a collaboration is rejected. The engine executes the selected
process.

`GET /api/processes/internal/definitions/{code}/collaborations` lists the revision,
local processes and messages, collaborations, participants, and message flows.
`PATCH …/collaborations/{id}` creates or edits a collaboration using
`expected_revision`, `participants`, and `message_flows`. Omitted elements are
preserved. A participant may use `process_ref` to reference a process or represent
an external participant with no visible process. The `source_ref` and `target_ref`
of a message flow identify different participants or eligible elements within
their pools. Edits resolve imported activities and events from the revision’s
files. Two participants can reference the same process. When a flow points to
an activity in that shared process, its endpoints must identify a single pair
of distinct pools. Model XML validation and saving apply these rules to collaborations.
An Intermediate Event with one Message definition allows one flow in its declared
direction. A Multiple Throw Event can send along several Message Flows.
Validation checks the whole new document. Saving a revision preserves invalid
legacy connections that have not changed. Qualified references declared by BPMN
imports remain in the document.
When a tool omits the main Participant from the XML, validation accepts one
process drawn outside the explicit pools in the collaboration diagram.
[BPMN 2.0.2, § 7.6.2, § 9.3, and § 10.5](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=71)

To attach BPMN files, supply `imports` when validating, creating,
or updating a process through the API. The keys
are file locations and the values contain the XML. `location` identifies
the main file and defaults to `process.bpmn`. Relative paths are resolved
from the file that declares the import. The schema requires a `location`
attribute. A namespace URI can serve as the location when the same URI is a
key in `imports`. Resolution follows direct and indirect imports.
It checks target types and collaboration connections, including the participants
of imported events and activities. A revision retains the main file’s location
and the contents of the files reached through its imports. Updates that omit
`imports` reuse the files from the current revision. Updates that omit
`location` reuse its location. Changing an imported file alone creates a
revision. Process reads and revision details expose the saved
sources. The revision detail also lists files added, removed, or changed since
that revision. Restores and launch snapshots use the sources of the selected
revision. The engine resolves event definitions, messages, signals, errors,
and `ItemDefinition` elements from these sources. A collaboration can connect
processes from different files. Both revisions must be able to resolve the
collaboration through their imports. The engine resumes or starts the
recipient identified by the qualified reference. Send and Receive work items can
infer a Message from an imported flow when its declaration is unique.
When a process declares `definitionalCollaborationRef`, the engine uses
that collaboration's flows.
Correlation distinguishes equally named keys from imported collaborations.
Signals use their declaration’s namespace, and referenced
timer expressions use the language of their declaring file. Multi-file editing
and WSDL and XSD imports remain to be qualified.
[BPMN 2.0.2, § 8.2.2 and § 15.3](https://www.omg.org/spec/BPMN/2.0.2/PDF/)

A flow can attach to a pool boundary. For an existing run, the engine
looks for active waits for the flow's Message, including boundary events
and event subprocesses. It delivers the message when exactly one wait
matches its type and correlation. If zero or several waits match, the
engine keeps the message for a later attempt. If several receivers share the
same Message and at least one can start the process, the engine uses flows
that connect directly to those receivers to exclude ones that expect the
Message from other participants. An automatic start requires a single
instantiating receiver after this check. The flow can address the recipient pool
when two pools reference the same process. An automatic start then
records the participant. A waiting run must have selected that
participant to receive the message.
[BPMN 2.0.2, § 10.5.2](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=269)

When the sender has an `operationRef`, the engine compares its qualified
reference with the possible receivers. Two operations can share a Message
and a sending participant. The operation must declare the Message in its
local or imported BPMN interface. Delivery freezes the reference and checks
it against the receiving model. Graph edits preserve the reference and its
declaration in the XML document. Delivery uses the internal collaboration flow.
[BPMN 2.0.2, Message Event definition](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=300)

`POST /api/processes/internal/definitions/{code}/runs` accepts
`bpmn_participant` with `namespace`, `collaboration`, and `id` to select the
participant at launch. The participant must reference the revision's
process and belong to its defining collaboration if one is declared.
Retrying retains the participant. An idempotency key cannot select two
different participants.

The `remove_participants` and `remove_message_flows` lists remove
the named elements and their BPMN DI objects. A single request can remove
elements that reference each other. A retained reference prevents the save.
Edits follow the definition’s access and revision history. A flow drawn in the
editor is saved with its BPMN DI path. Visual placement of elements created
solely through the API remains to be qualified.

The projection exposes Conversations, Sub-Conversations, and Call Conversations
in `conversation_nodes`, along with `conversation_links` and
`conversation_associations`. A Call Conversation includes `called_collaboration_ref`
and its participant associations. Each association maps a participant of the
called Collaboration or Global Conversation to a participant referenced by
the call. Validation resolves the namespaces and also applies to imported models.
Node correlation keys remain in the XML and
appear as `correlation_key_ids`. A Global Conversation appears in the
collaboration list with `kind: "globalConversation"`.
[BPMN 2.0.2, §§ 9.3.1 and 9.5.4](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=147)

The same `PATCH` creates or edits nodes in `conversation_nodes` and links in
`conversation_links`. When creating a child, set `parent_ref` to the local ID of
a Sub-Conversation. Use `participant_refs` and `message_flow_refs` to group
exchanges. An empty list clears the corresponding references. An omitted field
keeps its existing content. A link connects exactly one ConversationNode to a
participant, activity, or event in the collaboration. `remove_conversation_nodes`
and `remove_conversation_links` remove these elements and their BPMN DI
objects after checking retained references. Multi-file validation checks the
targets of calls, links and participant associations in the XML. Graphical creation
of conversation shapes and structured association edits remain to be qualified.
[BPMN 2.0.2, § 9.5](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=153)

The response's `correlation` field exposes correlation properties and
their `messagePath` expressions, keys and their containers, and process
subscriptions with their `dataPath` expressions. References include the
identifier and namespace. An expression inherits the document language if
it omits its own. Graph edits retain these declarations in the XML and keep
subscriptions after the process flow elements. The engine resolves the local
keys of the collaboration and conversations covering the flow. The payload
is available to the XPath 1.0 `messagePath` under a `message` root and as
`$payload`. Objects use `field` elements identified by a `name` attribute,
and arrays use `item` elements. An expression can read a nested field, for
example `string($payload/field[@name="order"]/field[@name="number"])`.
A message must populate every field of at least one key.
The sender and receiver store values during the first exchange. A subsequent
message can add another key to the conversation. A participant's subscription
ties its values to current process data through XPath 1.0 `dataPath` expressions.
The engine prefers waits with an initialized matching key and rechecks the
match under the run lock. Delivery stays pending if the receiver is missing
or ambiguous. A Message Start, instantiating Receive Task, or Event-Based
Gateway can record the key at admission. A retry restores the accepted
messages' keys if their flows and declarations match the current revision.
Projecting XML data using the imported schema and called collaborations remain open.
See [BPMN 2.0.2, § 8.4.2](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=101).

The `app.process.native_definition_storage` DbAdmin action transfers former definitions,
revisions and grants in transactional batches. It detaches the former Document FK and
archives sources only after copying. Failure preserves the batch's sources; retries
never duplicate history or grants. The nullable legacy `document_id` field remains
reserved for migration recovery.

## Typed v2 profile

New definitions in the editor use `galaris.bpmn/v2`. Snapshots freeze their profile;
saving or converting a definition never changes an admitted run. Converting a v1
definition is explicit and initializes declaration lists for configuration.

The root graph declares one `variables` registry. Activities and inline FOR/WHILE bodies
share that registry and declare no local variables. Each variable has `name`,
`type`, `nullable` and an optional typed `default`. Duplicate names, invalid default types
and null defaults for notnull variables fail at save time. Values use the envelope
`{"type":"int","value":7}`. The shared codec supports scalars, `array`, `object` and business
references. `Agent`, `User`, `Team`, `Service`, `Connection`, `Model` and `Skill` carry positive
integer identities; `Topic`, `Conversation` and `VoiceSession` use UUIDs.
`Work`, `Goal`, `GoalCycle`, `Contact`, `ConversationRound`, `VoiceConversation` and `CodeWorkspace`
use their existing `galaris://` URIs (`work`, `goal`, `goal_cycle`, `contact`, `text`, `voice`, `code`).
`Process` uses `galaris://process/<code>`, `ProcessRun` uses `galaris://processes/runs/<uuid>`
and `Memory` uses `memory://<uuid>`. Containers recursively retain each element's type.
The human selector hides the requested technical types without changing reference transport.

`date` contains a valid calendar date as a `YYYY-MM-DD` string, without a time or time zone
(for example `{"type":"date","value":"2000-02-29"}` for a birth date). `datetime` contains
a `YYYY-MM-DDTHH:mm:ss` string with a mandatory `Z` suffix or `±HH:mm` offset;
fractional seconds are optional (1 to 6 digits). Values retain their time zone and representation
without implicit conversion. Invalid dates and times without a time zone are rejected at
the same boundaries as other typed values, including human replies.

Declarations may add plain-text `label` (200 characters) and `description` (4,000 characters).
These metadata explain business meaning to the controller and appear on run cards;
`name` remains the stable technical key. They do not change the value codec.

Permitted node `inputs` and `outputs` lists contain registry names, never declarations.
Start and IF nodes have no output variables; End nodes have no input variables. Process
inputs are exactly the root Start node's `inputs`, with no independent list on the graph.
Process outputs derive from root End nodes without an independent list. A run returns only
outputs selected by End nodes actually reached. Empty lists transmit no variables. Unknown or duplicate references fail
at save time, including in inline loop bodies. Launch accepts only selected process inputs;
the final result exposes only initialized selected process outputs. Other values remain
visible in run data. Each activity receives its selected inputs and can update only its
selected outputs, including after postprocessing. Mappings adapt external parameters without
creating local variables. An IF's `decision` result is exclusively technical and never
updates a business variable, including a registry variable with that name.
Process and step selections are frozen in the launch snapshot.

A `Document` declaration accepts `document://<uuid>` or `data://<uuid>` and may specify
its code in `document_format` (`text`, `data` or another installed format). A `File` declaration may specify an exact `mime_type`
or a family (`image/*`). Constraints apply only to their corresponding types.
Syntax and defaults are validated when saving. At launch and before updates, Process checks
metadata through File Sharing with the executing identity, without downloading content.
Ordinary references never grant additional permissions.
Defaults apply once at launch. Every input selected by the root Start must be supplied or
have a declared default, including nullable inputs. The server rejects incomplete launches
before creating a run. Other variables without values remain absent until an activity
supplies them. Explicit null requires `nullable` and never uses a
default. Omitted updates preserve the current value. False, zero and empty values
are preserved; integers stay in the exact ±(2^53−1) range. The codec bounds size/depth,
rejects duplicate JSON keys and performs no implicit conversions.

In conversation, `process_prepare` persists a dossier per workflow and participant,
with a `waiting` run once launch is requested, without activities or a start job. The contract
is frozen on this run; complete, authorized collection starts the same identity. Operational
inspection and agent active work expose its missing inputs. A structured inference extracts replies and attachments, reuses
known values and suggests searches followed by questions for missing inputs. The controller
searches authorized Memory/files and converts formats when needed. Null cannot replace unknown
information: except for declared defaults, absence requires the participant's actual words.
Cancellation and unrelated messages launch nothing. A complete dossier goes through the existing
launch permission. Relaunches use actual history and count occurrences within the current message.
Complete/defaulted inputs can go straight to the launcher. For a ready dossier, omitting
`input` reuses persisted typed values, including nested nulls. Type checking and reads of
the same admitted message require no additional inference; intent and parameter scope are
reassessed when necessary. Process derives missing inputs itself and prevents collection
from initializing variables not selected by Start.

In a waiting run, a user with launch permission, Process control and management of its
launching agent may complete selected inputs directly.
`PATCH /api/processes/internal/runs/{id}/inputs` receives `values`, `expected_revision` and
`start` (false by default). File uploads use
`POST /api/processes/internal/runs/{id}/inputs/{name}/file` with `upload` and a revision query.
Types, MIME and resource access are checked without AI; uploaded files belong to the run.
Saving executes nothing. An explicit Start action releases this same complete run;
identical retries create no second job. A stale revision returns 409 without overwriting
the draft. The agent rereads contributions from the run; an old AI permission never covers
new values. These initial inputs differ from executing human activities, whose replies
remain exclusively in Messenger.

During collection, `file_search` may replay an identical search for 30 seconds within the
same canonical human message. Result access and versions are rechecked; `refresh=true`
forces a new search after a known source change. A new message invalidates this context.
PDF/image conversions reuse results only for identical source bytes, name, format, page
and destination, with live source/result access checks. File Sharing keeps at most 200
receipts per agent; conversion reuse expires after 30 days.

Input provenance is kept separately in `ProcessRun.input_provenance` and its journal.
The column is deferred at the ORM boundary; ordinary run views/events, conversation dossiers
and prompts do not carry this audit. It contains references/versions and digests, without
copying values or documents or adding a model call. Existing validated file metadata and
conversion receipts are reused. Scalar proposals retain their agent/conversation origin;
no precise Memory source is invented when that lineage was not established.

`GET /api/processes/internal/runs/{id}/inputs/provenance?name=...` reads one variable.
`history=true` adds a history page (`page_size=50`, maximum 500; `before` cursor).
Agents may also use `file_read` with
`galaris://processes/runs/<uuid>/input-provenance/<encoded-name>`, without another MCP tool.
Readers need parent access and the launching agent's own management scope. Unavailable or
revoked sources are hidden; history checks at most 16 distinct references per response,
with a two-second deadline per check. Historical runs receive no invented retrospective origin.

MCP launches through `process_start` and `process_start_conversation` accept ordinary JSON
inputs, for example `input={"age": 27, "scan": "file://<uuid>"}`. Process converts them
against the variables selected by Start, before applying defaults and checking files.
Historical scalar envelopes remain accepted; `typed_values: true` explicitly selects typed
transport, including objects. Without this flag, an object containing `type` and `value`
remains business JSON. Conversation admission freezes this flag as well. A rejection before
run creation may be followed by an explicit retry request; resuming an existing run does
not authorize a new launch.

The engine freezes local inputs, validates output before integration, and commits a
functional delta in `process_runs.data`, file links in `process_run_files` and its receipt
in `process_runs.execution_state` atomically. AI work items submit ordinary JSON values with
`process_activity_complete(output={...}, message="...")`. The engine converts and validates
them against the process variable registry, independently of the driver's final prose. An
empty object makes no changes; historical typed JSON responses remain accepted.
Humans reply through messaging. Direct typed run data writes are rejected. Integration receipts support recovery without
reexecution, preserve disjoint updates and report conflicting writes to a variable.

AI prompts include a frozen JSON contract with names, types, constraints and typed values
for selected inputs only, explicitly identifying uninitialized values. Files and documents
retain canonical URIs, including nested references; prepared parameters are included separately
when mappings transform them. Expected outputs specify exact names, types, nullability and
optional document/MIME constraints, without presenting defaults as results to generate. The
contract is persisted in the attempt prompt and agentic Work objective. Simple LLM IFs reuse
that prepared prompt with only a Boolean control result and no business outputs. Without
tools, a URI remains a reference and does not provide its contents.

`process_activity_question(variables=["age"])` selects names from the process registry without
creating declarations, then asks the authenticated human launcher in the originating
conversation. The activity owns the wait; no auxiliary Work is created. The existing AI
Work is suspended for reason `input`, then resumes with the answer.
Resume context explicitly associates the question with its typed answer. Rephrasing a
question for the same variables returns the received answer without opening another wait;
a new stable `question_key` deliberately requests a new answer and stays identical on retries.
Different variables allow additional
information to be collected within the same activity.
Earlier answers remain activity receipts: retrying an old key or repeating an identical
reply never changes the next question. Local history is bounded to 2 MB and is not forwarded
to successor activities. Discovery, delivery and withdrawal check the question identity
as well as the attempt identity. The process launcher owns human exchanges in its originating
conversation even when another agent executes the activity; the reply wakes that executor's Work.
`process_respond` accepts ordinary JSON values such as `{"age": 27}`;
Conversation validates and converts them to typed values before checking file access.
`typed_values: true` accepts historical envelopes, including objects; an ordinary JSON object
containing `type` and `value` otherwise remains a business object.
The answer and Messenger receipt commit atomically, including duplicates and answers arriving
before the AI turn finishes. User holds remain effective. Questions are
correlated and idempotent; the activity completes after resumption and result submission.
Read-only context includes run data. Unused roles do not block admission.
Historical inert wait work items are retired when observing the run or recording a reply;
the question and its reference are preserved without a new execution.

After a successful turn, finalization preserves the identity and checkpoint cleanup performed
by the Agent facade. Refreshing concurrent replies applies local changes to fresh data instead
of restoring the old checkpoint. The human answer starts a new Harness turn on the same Work;
interrupted or authorization-waiting checkpoints retain their recovery policy and receipts.
After transport loss, observing the old turn's result does not mean that turn read a reply
received meanwhile. The input marker retains the identity of the turn that asked the question;
reconciling it leaves a fresh turn ready to use the reply. An explicitly submitted result
after consuming the answer may complete within the same turn. Asynchronously withdrawing an
old request cannot close the next one, including after transport failure and rollback.
At turn admission, the work item reads current data and revision under its lease before applying
local changes. A reply arriving during context preparation therefore does not cause a version
conflict; a concurrent human hold prevents the turn from starting.

`config.input_mapping` prepares local names with `{"$expr":"data.source"}` leaves.
MCP and REST explicitly adapt values to external contracts. `external_output` maps the
raw response (`result`) to declared names. `external_output_typed: true` explicitly
selects already typed envelopes; ordinary business objects containing `type` and `value`
keys otherwise remain objects. REST uses `service_code` and `request` through
the existing Services facade under the execution agent; HTTP errors are preserved.
Typed child calls receive local inputs; other profiles receive ordinary JSON.
Activated predecessors converge without a mandatory gateway, including nested splits;
an unselected IF branch does not block convergence. File references keep their
source URI without automatic transfers between activities. A link grants no resource access.

An explicit parallel gateway (`parallelGateway`) consumes the oldest token on
each incoming flow, then produces one token on each outgoing flow. The engine
retains excess arrivals for later firings. A gateway can synchronize and split
in a single firing. BPMN imported without Galaris extensions follows this rule.
Historical Galaris gateways without an explicit converging direction retain
their original semantics. [BPMN 2.0.2, §13.4.1](https://www.omg.org/spec/BPMN/2.0.2/PDF/)

A BPMN exclusive gateway processes each arrival independently. It evaluates
XPath 1.0 formal expressions in the order of the `outgoing` references, or in
`sequenceFlow` document order when the references are absent. It follows the
first flow whose condition evaluates to true. The `default` flow provides a
fallback and any condition it carries is ignored. The run reports an error
if no condition matches and no fallback is defined. Expressions read the
current process variables. The gateway must have multiple inputs or multiple
outputs, and an explicit direction must match those flows. Historical IF
nodes retain their expressions and execution behavior.
[BPMN 2.0.2, §13.4.2](https://www.omg.org/spec/BPMN/2.0.2/PDF/)

A BPMN inclusive gateway evaluates every XPath condition and opens each
outgoing flow whose condition is true. The default flow handles cases where
none match. At a merge, it waits if an active token can reach an empty
input and cannot reach an occupied input within the same scope occurrence
without crossing the gateway. When enabled, it consumes the oldest token
on each occupied input. One gateway can merge and then split.
[BPMN 2.0.2, §13.4.3](https://www.omg.org/spec/BPMN/2.0.2/PDF/)

Activities with multiple outputs can carry XPath conditions on their
`sequenceFlow` elements and declare a fallback using the BPMN `default`
attribute. The engine evaluates conditions after integrating outputs,
including after the multi-instance activity finishes. Unconditional flows
and flows whose condition is true each receive a token. The default applies
only when no other output matches. Any condition on it is ignored. An
evaluation error or the absence of an eligible path fails routing before
any successor is admitted.
[BPMN 2.0.2, §8.4.13 and §13.3.1](https://www.omg.org/spec/BPMN/2.0.2/PDF/)

New editor definitions and ordinary BPMN imports use BPMN token semantics.
Each arrival at an activity activates it. Upstream connections remain
ordinary `sequenceFlow` elements and may form a cycle within their scope.
Use an intermediate Timer event to wait before the next iteration.
Historical definitions retain implicit convergence and the IF return delay
setting. Run snapshots retain the token semantics of each scope.
[BPMN 2.0.2, table 7.2 and §13.3.1](https://www.omg.org/spec/BPMN/2.0.2/PDF/)

Timer and Message `intermediateCatchEvent` elements can be imported from BPMN
XML without Galaris extensions. The engine supports exclusive event-based
gateways awaiting two or more events in this XML. The v2 profile also supports
historical named signals and Error boundary events.

A None Intermediate Event completes as soon as a token arrives and follows
its outgoing sequence flows. A throwing Link transfers its token to the unique
catching Link with the same name in its scope. Multiple throwing Links can
target that catch. The engine preserves the token’s data and scope and follows
the Link when evaluating an inclusive join. The XML preserves local and shared
Link definition references. The jump is implicit in the diagram and in exported BPMN.
[BPMN 2.0.2, §10.5.4](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=296)

BPMN validation checks sequence flow direction at both Link Events,
their shared name, and the uniqueness of the catch in its scope. The model
and the engine resolve an imported BPMN definition in its declaring document.
The execution projection distinguishes definitions that share an identifier
and have different namespaces. The editor preserves references and imported
files when saving. **Validate** uses the dependencies of the open revision
without saving the draft. Explicit
references must match definitions used by the opposite event role at the same
process scope. The check follows these roles and the XML
schema. An OMG issue tracks the wording of the `sources` and `target` fields
in Table 10.98.
[BPMN 2.0.2, §10.5.4, §10.5.5, and §11.6.2](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=288)
[OMG issue BPMN21-232](https://issues.omg.org/issues/BPMN21-232)

A timer accepts an ISO 8601 duration, date, or cycle. The v2 profile can use
a `datetime` input as the deadline.
A `tFormalExpression` in XPath 1.0 can also compute any of these three results.
It returns an ISO 8601 string. XPath variables receive the scope's values at
activation. The engine freezes the deadline or cycle cursor with the wait
or scope subscription, and resumes from that persisted result. The editor
stores the expression in the corresponding BPMN `timeDate`, `timeDuration`,
or `timeCycle`. [BPMN 2.0.2, Table 10.101](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=303)

A Message event references its BPMN declaration by namespace and XML ID, including
when it uses a shared event definition. `POST /api/processes/internal/runs/{id}/events`
accepts an `event_id` and a `message_ref` containing `namespace` and `id`.
Historical signals use `name` and `correlation`. A wait can set its correlation
from a `string` input specified in `correlation_variable`. The deadline and values
are frozen at admission. The event-based gateway arms its waits together and
admits only the winner. An elapsed deadline takes precedence over a later signal.

Intermediate Signal Events and Signal End Events use the QName of their
`<signal>` declaration. The emitting occurrence’s completion transaction
records one delivery for each occurrence already waiting for that QName.
Occurrences in the same run and in other runs are eligible within the definition
owner, launcher agent, and requester boundary. Delivery and its receipt settle
under the receiving run lock. A Signal recorded before a competing Timer’s
deadline can win an Event-Based Gateway race even if consumed after that deadline.
Waits armed after emission do not receive the broadcast. A boundary Signal
subscribes while the activity is active, and an event subprocess Signal Start
subscribes while its containing scope is active. An already recorded Signal
holds the scope open until delivery settles. Interrupting mode stops the activity
or scope. Non-interrupting mode starts an independent branch. A top-level
Signal Start creates a run for each matching entry in each active definition
declared executable. The engine records destinations on emission and rechecks the
owner, permissions, and current revision’s trigger on admission. Run creation,
the delivery receipt, and queued startup share the admission transaction. A
manual Start may coexist with these triggers. A retry retains the original
Signal if the entry still accepts it. A Signal with a `structureRef` pointing to
an `itemDefinition` can carry data through a direct association between
the event port and a process `property`. The delivery stores the value. An incompatible type
leaves the bound wait armed and prevents admission of a bound Start. The editor
creates these events with a new or existing declaration without data. Signal
data associations are configured through XML import. They share the typed
Message contract and its XPath transformation and assignment semantics.
[BPMN 2.0.2, Signal Event Definition](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=301)

A top-level Multiple Start Event accepts Messages and Signals. Each eligible delivery starts a run and writes its payload to the property associated with the matching output.

With `parallelMultiple="true"`, the engine waits for every trigger of the
same Start Event before creating a run. It persists each receipt. An arrival
joins the oldest compatible group for the same revision, Start Event, and
launch identity, including the participant when the flow determines it.
Each group accepts one receipt per trigger. Shared Message correlation values
must agree. Revising or archiving the definition clears incomplete groups.
A terminal run can replay its saved set of triggers on its original
revision while that revision remains current. Combining this start with a
Conversation start group remains open.
[BPMN 2.0.2, § 10.5.2](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=270)

A Message `intermediateThrowEvent` or `sendWork` can automatically resume an
`intermediateCatchEvent` or `receiveWork` connected by a `messageFlow`. A work item may
specify a `messageRef` or infer a single Message from its flows. Each participant runs
the selected process from its copy of the shared BPMN collaboration. Both runs
freeze the model references. Delivery requires the same definition owner,
launcher agent, and requesting user. If both events use `correlation_variable`,
their values must match. A missing or ambiguous wait keeps the message pending.
Delivery is recorded in the same transaction as wake-up. An exclusive
event-based gateway can race a Receive Task against a timer. A multi-instance
work sends or waits once per instance. A top-level Receive Task with
`instantiate="true"` and no incoming Sequence Flow creates its process run
when a Message arrives. It consumes that Message on entry and publishes the
bound value before following the Sequence Flow. External operations remain
future work.
[BPMN 2.0.2, § 10.3.3](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=187)

A top-level exclusive Event-Based Gateway with `instantiate="true"` and no
incoming Sequence Flow can start a process on a Message or Signal.
It has at least two branches, each beginning with a Receive Task, Message
catch event, or Signal catch event. One branch runs and its data is available before that
branch continues. If several branches accept the same Signal, the first in
outgoing Sequence Flow order with compatible data starts.
With `eventGatewayType="Parallel"`, the first Message creates the
run and the other branches keep waiting. BPMN allows only Message receipts
from the same Conversation on these branches. Flows can declare BPMN keys or use
the correlation value configured on their senders. With BPMN keys, admission
and branch resumption share a lock for the gateway. One initialized key must
match, and every other shared value must agree. Messages can add keys to the
run. A retry replays accepted messages with their correlation rules if the
latest version can accept them.
[BPMN 2.0.2, § 13.4.4](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=467)

When multiple Message Start Events in the same process participate in a
Conversation declared with its `messageFlowRef` entries and keys, the first
Message creates a run. Later Messages open their flows in that same run while it
is active and their Conversation key matches. Flows can point to a Start Event
or to the recipient pool boundary.
For a pool boundary, the engine uses the Message declared on the flow or
the sender to find one receiving endpoint. Starts are grouped by recipient
pool. Two pools sharing a process create distinct runs even when the
Conversation key is the same. The engine records Messages that
arrive before run initialization and opens their flows after the first Start.
Routing also checks the other
initialized keys and the frozen BPMN model. Retries replay accepted start
Messages if the current revision supports them. Groups of instantiating gateways
in one Conversation remain future work.
[BPMN 2.0.2, § 13.2](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=456)

A `messageFlow` targeting a top-level Message `startEvent` uses the same admission flow.
The destination must be an active definition in the same collaboration with
the same owner. The sending agent and requester must be allowed to launch it.
Missing or ambiguous destinations leave the message pending. The new run,
start request, and delivery receipt are saved together. A process can combine
Message-triggered entries with manual Start Events. A process with only
Message-triggered entries waits for delivery before starting.
[BPMN 2.0.2, § 10.5.2](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=268)

A Message Start in an event subprocess subscribes while its containing scope
is active. Delivery and admission of the event subprocess share a transaction.
In interrupting mode, the engine stops activities in that scope before
handling the Message. In non-interrupting mode, each matching Message can open
an instance while the scope stays active. A direct association can bind the
scalar payload to a BPMN Property.
[BPMN 2.0.2, Event Sub-Processes](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=204)

A Multiple Start in an event subprocess arms Messages, Signals, and Timers in each containing scope. Multiple mode accepts any one trigger.
In Parallel Multiple mode, the engine persists receipts in the run and waits
for one receipt from each trigger. The final receipt admits one subprocess
occurrence. An interrupting start begins stopping the scope at admission.
For a non-interrupting start, surplus receipts can form another set while
the scope stays active. Scope exit clears incomplete sets. A Message accepted
before activation returns `pending_scope_start: true` and the occurrence ID of
the subscription anchor. The Start records the triggers that activated it
and applies their payloads. Structured trigger editing, combinations with
Error, Escalation, or Compensation remain open.
[BPMN 2.0.2, § 10.5.2, Table 10.86](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=274)

In normal flow, a Multiple Intermediate Catch Event accepts a Message,
Signal, or Timer and releases its token on the first eligible
trigger. With `parallelMultiple="true"`, the token retains its receipts
until all triggers have occurred. The engine applies the
received data and resumes the flow once. A non-instantiating exclusive
Event-Based Gateway keeps its other branches open while a parallel catch
is incomplete. If another branch wins, the partial receipts are discarded.
Instantiating gateways and structured editing remain open
for these catches.
[BPMN 2.0.2, § 10.5.4 and § 10.6.6](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=279)

A Multiple Intermediate Throw Event can combine Message, Signal, Escalation,
and Compensation results. Each token publishes the results for its occurrence.
Deliveries, compensation requests, and escalation receipts persist with the
occurrence state. An invalid Message Flow prevents emissions for that occurrence.
The token continues after synchronous compensation and any required Escalation
acknowledgments. An interrupting Escalation handler stops the scope and closes
the normal path. A Link result can resume the token at its same-name Link
catch in the current scope. The throw event has only incoming Sequence Flows.
The catch can rename its local Link group. Import and export preserve the results, associations, and
definition references. The diagram shows the filled pentagon inside the double
ring. Catch combinations with Link, partial associations, and structured result
editing remain open.
[BPMN 2.0.2, Table 10.89](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=282)

A Message `boundaryEvent` receives a Message while the activity identified
by `attachedToRef` is active. With `cancelActivity="true"`, the engine stops
that activity and its descendants before opening the boundary path. With
`cancelActivity="false"`, the boundary and normal paths can advance
independently under BPMN token semantics. The wait ends with the activity.
A direct association can write the received scalar value to a process Property.
[BPMN 2.0.2, boundary events](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=283)

A Multiple boundary event can combine Message, Signal, and Timer triggers. Multiple mode accepts any one trigger. Parallel
Multiple mode retains receipts on each activity occurrence until all its
triggers arrive. With `cancelActivity="true"`, the last receipt starts
stopping that occurrence and its descendants. In non-interrupting mode,
normal flow continues and the boundary can fire again while the activity
stays active. Activity completion disarms the boundary and clears incomplete
sets. The diagram distinguishes both markers and the inspector can change
the interruption mode. Combinations with Error, Escalation, Cancel, and
Compensation and structured trigger editing remain open.
[BPMN 2.0.2, Table 10.90](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=286)

A Message End Event sends its message for each arriving token. The process
continues while other tokens remain active. A single Message End Event supports
one outgoing Message Flow per collaboration. A Multiple End Event can emit
several Messages for an arriving token. Each input port corresponds to
the result in the same XML position. Associations still identify ports by ID.
A flow without `messageRef` can infer the Message from a unique receiver
declaration. Several results can share a Message and a flow. Each result
has its own delivery and keeps its payload. If results use different
Operations or mix a declared Operation with an absent one, each flow must
identify one of those cases at the receiving endpoint. Delivery verifies the
selection in the receiving model.
The engine validates every flow before recording any emission. A Multiple End
Event can also emit Signals and Escalations, each with its own data. The engine
records these results in the same transaction. A Signal for an event subprocess
in the current scope delays closure until delivery. An Escalation can trigger an
interrupting or non-interrupting local handler, or propagate to the caller. In
the latter case the token waits for acknowledgment. A Multiple End Event can
combine one Error with Messages or Signals. It records the emissions and
typed Error detail together, then interrupts the scope under the usual Error
rules. The handler or caller receives the detail in its error receipt.
A Terminate result can accompany Messages or Signals and has no data port.
The engine records the emissions, interrupts the current scope, and waits for
confirmation that its activities have stopped. A terminated subprocess returns
control to its parent. A Cancel result can accompany Messages or Signals at
the end of a transaction with local compensation. Emissions are recorded
before interruption. The Cancel boundary takes over after activities confirm
their stop and compensations complete. Resumption preserves emitted results.
A Multiple End Event can also combine Messages or Signals with a targeted
Compensation or a broadcast to completed activities in scope. Emissions and
handler admission are recorded together. The end waits for handlers requested
with `waitForCompletion` and can consume its token while asynchronous
compensation runs. A non-interrupting local Escalation can be handled during
compensation. When an Escalation can interrupt the scope or propagates to a
caller, the engine saves it and waits for the requested compensations before
dispatching it. An end combining Compensation with Error, Cancel, or
Terminate stops active work first. The engine schedules explicit and
interruption-driven compensations together, deduplicates them, and waits
for the handlers before proceeding. Terminate runs only the explicit
requests. When Terminate accompanies Cancel in a transaction, the engine
confirms the stop once, runs the compensation required by Cancel, and takes
the cancellation boundary. When Terminate accompanies an Error, the
interruption also stops the Terminate scope and the Error propagates with its
payload. Multiple Errors, Cancel with Error, and Escalation combined with
another interrupting result remain open.
[BPMN 2.0.2, § 10.5.3](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=275)

A Send Task or a Message throw event can read a process Property using
`dataInputAssociation`. A Receive Task, intermediate Message catch, or Message
Start can write a Property using `dataOutputAssociation`. The Property, port,
and Message declaration reference the same `itemDefinition`. The
engine derives the variable from that Property and supports `xs:string`,
`xs:boolean`, `xs:integer`, `xs:double`, and objects whose qualified
`structureRef` names a namespace from an XSD import. An item and port with
`isCollection="true"` use an array variable. Each element is checked against
the declared type. The BPMN retains the import and qualified type reference.
The engine validates typed values and checks the declared type between participants. The sending
variable must have a value before sending. The engine stores the value with the
message and writes the receiving variable before following the sequence flow. The
signal API also accepts a typed `payload` on a Message addressed to a specific run.
An XPath 1.0 `transformation` can connect different item definitions.
An input association accepts zero or more source properties. A Send Task
waits for any missing declared sources. A throw event processes its
association when it fires. An output association can read the received
payload and accessible process properties. `getProcessProperty('name')`
reads a local property, `getDataInput('name')` accesses the sending port,
and `getDataOutput('name')` reads the receiving port.
XPath 1.0 `assignment` elements run in order after any transformation.
Each `to` expression selects the association target or a single existing
field or item within it. An assignment can initialize the entire target
so later assignments can update its fields. Nested values use the `field`
and `item` representation described for correlation. The result must match
the declared type. The XML retains expressions, namespace prefixes, and
identifiers after graph edits. Other in-scope XPath targets, field validation
against the external XSD, and other context accessors remain open.
[BPMN 2.0.2, § 10.4.2 and § 10.4.3](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=250)
When every active occurrence is waiting for an event, the scheduler defers the next
check until the earliest deadline or until a signal is accepted.

A v2 `sequenceFlow` can declare `galaris:loopReturn` in `extensionElements`.
Its JSON counterpart is `loop_return: {amount, unit}`. It is the only output of the
last activity in the loop body and targets an IF with two branches. The True branch
is the only entry to the body, and its branches converge before the return. Ordinary
convergence and automatic layout ignore the return connection.

`amount` is a non-negative integer. `unit` accepts `seconds`, `minutes`, `hours`,
`days`, `weeks`, and `months`. Months use the UTC calendar and clamp to the final
day of the destination month. The engine saves the deadline on the next IF occurrence
in the transaction that finishes the loop body. The scheduler uses persisted waits,
and the next IF test reads the latest process variables.
See [decision 0321](../../../project/decisions/0321-process-if-loop-returns.md).

### Terminate End Event

An `endEvent` with a `terminateEventDefinition` acts on the first token it receives.
Import accepts a local definition or a reference to a global definition in
the same document. Export writes a local definition. The engine records the
occurrences to stop and fences their admissions and late results before waiting
for active effects to stop. That wait resumes after an engine restart.

At the root, the event terminates the run. Within a subprocess, it stops the
current body and returns control to its parent. A parallel instance of a
multi-instance activity has its own scope. An instance stopped by Terminate
contributes to neither the completed-instance threshold nor the output array.
Other scopes continue. The event triggers no compensation and selects no data
outputs.

### Implicit starts and ends

With BPMN token semantics, a scope without a Start Event issues one token for
each flow element without an incoming Sequence Flow. If the scope contains no
End Event, elements with no outgoing flow consume their token on completion.
The scope completes once all active paths and handlers are finished. A scope
with an explicit Start or End Event requires at least one event of each type.

A top-level process can declare several None Start Events. Direct launch then
requires `start_event_id`. The API validates only the inputs of the selected
event. The run stores the ID with its definition revision and reuses it on
retry. Each run emits tokens only from its selected event. In Chat, the
selected event is part of the persisted input preparation, launch authorization,
and run. Two starts of the same process can have separate preparations in the
same exchange.

A Call Activity can select a start on each incoming flow. The engine uses the
flow that delivered the token and freezes the selection in the child run.
Export keeps the BPMN `targetRef` pointing at the Call Activity and records the
selection as the `galaris:calledStartEvent` extension on the flow. Export
preserves the name and namespace of a `calledElement` reference. The engine
resolves a Process in the caller’s document or through its direct and indirect
imports. The child run inherits the caller’s revision and retains the selected
Process XML. Each imported file resolves its own dependencies from its
location. Nested calls follow these rules after edits or an engine restart.
Errors and cancellations follow the link between the activity and its child
run. Historical explicit codes and references of the form `galaris:Process_<code>`
identify accessible registered definitions.

In the editor, a direct call selects a typed native definition by title. The picker,
caller validation, and child admission check the name, type, nullability, and resource
constraints of the selected outputs. At admission, only inputs whose names and values
are accepted by the called process are passed. Its defaults supplement the supplied
values. If required inputs are still missing, the activity waits for the authenticated
requester over the usual Process question channel. A valid reply resumes the same
attempt, and the engine rechecks the current revision before admission. Without an
authenticated requester, a missing required input fails the activity. Extra outputs
stay in the child run. Calls with several manual starts or alternate I/O sets use explicit BPMN
settings. Direct calls transfer only the selected variables.
Validation reports expected outputs that reachable End Events can omit. Guaranteed
parallel branches can provide outputs together. The editor API asks for confirmation
before saving an incompatible revision or archiving a called definition. The 409 detail
lists affected direct calls in readable active definitions. Saves still require the expected revision.

A Call Activity’s `ioSpecification` declares named ports. The engine checks
the names, types, and sets before starting the called process. A direct
`dataInputAssociation` copies a value from a caller process port or
`Property` to a call input port. A `dataOutputAssociation` copies a returned
value to its destination port or property. That data can have a different
name from the call port. The call waits for its sources, and a missing
required output fails the activity before any results are applied. The editor
preserves the associations in XML and uses the Process inputs for launch.

A BPMN input or output association can compute its target with an XPath 1.0
`transformation`. It can declare multiple sources, including ports whose types
differ from the target type. The engine applies `assignment` elements in XML
order, after the transformation when present. Each assignment can write the
target or one of its existing elements. An error prevents the call outputs
from being applied. The engine retains the caller values used to prepare the
call so it can evaluate output associations after recovery.

The engine checks `InputSet` elements in XML order. A call uses the first set
whose required inputs are available. If none is ready, the activity waits.
An optional port is passed when its value is available. Before launch, the
engine verifies the sets, types, and links against the callable Process and
saves the selection with the run. The `OutputSet` elements and their links
to input sets determine which results the Process can return. An output
association runs when its source ports produced values.

Ports evaluated during execution and input set selection for event-triggered
or conversational starts remain to be qualified. Assignments outside the
declared target and outer collection association transformations also remain open.
[BPMN 2.0.2, § 10.3.6 and § 10.4](https://www.omg.org/spec/BPMN/2.0.2/PDF/)

### BPMN global work items

A Call Activity can reference a `globalScriptWork`, `globalUserWork`,
`globalBusinessRuleWork`, `globalManualWork`, or `globalWork` in the current
file or its imports. The engine checks the ports and sets of the referenced
definition. The Global Work runs in the Call
Activity occurrence within the current run. The engine passes through manual
and abstract work items as non-operational elements.

For scripts declared with `scriptLanguage="text/x-python"` or
`application/x-python-code`, the engine uses its isolated Python executor.
The script reads typed values by port name in `input` and writes typed
results in `output`. The admitted revision retains the referenced definition
and its ports after edits or restart. The engine applies results after
validating the outputs.

A Global User Task waits for the assigned person’s reply. A `humanPerformer`
can use an XPath 1.0 assignment to select a human actor declared in the
calling process. The expression can read the inputs prepared for the work item.
A role on the Call Activity takes precedence over the work item’s default role.
The engine also accepts the actor configured on the call. The work request
shows the work item’s BPMN ports, and the engine applies output associations after
validating the assigned person’s reply. The same reply can be replayed after
recovery.

A Global Business Rule Task can use a declared Service operation through
`implementation="urn:galaris:workflow-tool:<operation>"`. Input port names
become the operation's JSON arguments. Result keys must match the output ports.
The engine enforces connection permissions and Service approval requests.
It stores the received result before applying it and retains it after restart.
An unsupported implementation stops the call before an operation is admitted.

BPMN Web Service bindings for rules, other user-work assignment and rendering
forms, and other script languages remain to be qualified.
[BPMN 2.0.2, § 10.3.7 and § 13.1](https://www.omg.org/spec/BPMN/2.0.2/PDF/)

### Embedded subprocesses

A plain `subProcess` is an activity of its parent process. On entry, the engine
creates occurrences for its body within the same run and the activity waits.
A body can have a none start event and multiple none end events. A body without
these events starts every path that has no incoming flow. Nodes without outgoing
flow end their paths. The engine continues after all paths finish, including
paths in nested subprocesses. An empty body completes immediately.

Import and export preserve implicit starts and ends. The editor displays the
collapsed activity and can open its body. Activities in the body use the process
variable registry. Subprocess data associations and other types of boundary
and end events remain future BPMN profile work.

### Error End Event

An **Error End** throws the code declared on a BPMN `error` through an
`errorEventDefinition`. An Error boundary on an embedded subprocess or call
activity can catch it. The engine searches outward from the innermost scope.
Within a scope with a compatible boundary, the exact code takes precedence
over the catch-all. When the boundary catches the error, the engine stops
the activity's descendants before activating it. The normal flow closes. An uncaught
BPMN error also propagates through a call activity. At the root it ends the run
in error with its code.

The profile carries the error code. Structured error data remains future work.

### Error event subprocess

A `subProcess triggeredByEvent="true"` can contain one Error Start with
`isInterrupting="true"`. Its wrapper has no sequence flows. It waits for
an error in its scope and catches it before the boundary of the activity
that owns the scope. An exact code takes precedence over a catch-all. Once
the scope's activities have stopped, the engine starts the handler body.
This body completes the scope in the same run and can publish its outputs,
including at the root. An error thrown in the handler can propagate outward.

### Timer event subprocess

An event subprocess Timer Start accepts a `timeDuration`, an ISO 8601
date with a time zone, a date variable from the typed profile, or a
`timeCycle`. A duration can combine calendar units and fixed units.
Whole years and months preserve the anchor day where the calendar allows.

With `isInterrupting="true"`, the handler waits for the scope's activities
to stop before starting its body. With `isInterrupting="false"`, the body
runs alongside the current flow and participates in scope completion.
Its Timer Start has a dashed outline.

A relative cycle such as `R3/PT10S` starts up to three handlers ten seconds
apart. A cycle can also combine a start date and a duration, a duration and
an end date, or two dates. Dates include a time zone. The scope skips
deadlines before its activation. After recovery, armed deadlines keep
their scheduled times. Each trigger records the next deadline in the same
transaction that admits its handler. Interrupting mode consumes at most
one occurrence. Once the main flow finishes, the scope waits for active
handlers and stops starting new ones.

An intermediate Timer with a cycle consumes the first available occurrence
for its token. Literal timers also work in XML without Galaris extensions.
Use the agent’s calendar to schedule a process launch.

### BPMN timer boundary

A Timer `boundaryEvent` attaches to an activity through `attachedToRef`.
The diagram displays a double circle on the boundary and the XML retains
`cancelActivity`. An ISO 8601 duration, date, or cycle is armed when the
activity starts. In v2 a date variable can provide the deadline.

An interrupting timer opens its outgoing path after the activity and all
its instances have stopped. A non-interrupting timer opens a separate
branch for each admitted deadline and the activity continues its work.
When that work ends, the timer is disarmed. The normal outgoing path waits
until admitted branches finish or reach a shared part of the flow.

### BPMN standard loops

`standardLoopCharacteristics` applies to supported work items, call activities and
embedded subprocesses. `testBefore="true"` evaluates `loopCondition` before
the first iteration. By default, the activity runs once before testing the
condition. `loopMaximum` caps the number of iterations, and `0` takes the
outgoing flow immediately. The engine persists the counter between iterations
and waits for all branches of an iteration before checking the condition again.

The executable profile requires a formal XPath 1.0 condition that returns a
Boolean. The context variables are available by name, as in `$remaining > 0`.
`$loopCounter` reports the number of completed iterations. Arrays are exposed
as XPath node sets and objects as nodes containing their fields, for example
`count($items[field[@name='status']='ready']) > 0`. The context document also
exposes this data under `/data/variable[@name='items']`. The executable profile
is limited to loops with a supported formal condition and activities without
boundary events.

### Multi-instance activities

Import and export use `multiInstanceLoopCharacteristics` on supported work items,
call activities and embedded subprocesses. In XML, `isSequential="true"` selects sequential mode and the
default is parallel mode. The executable
profile accepts an integer literal, a typed integer process variable, an
XPath 1.0 expression that computes the number of instances, or a local
collection data object. For a subprocess, `loopDataInputRef` points directly to the visible
collection. For a work item or call activity, it points to the activity’s collection
`dataInput`, linked to the data object by a `dataInputAssociation`. In the typed profile, the
collection and `inputDataItem` names reference two distinct process variables.
The engine snapshots the array at entry and exposes a read-only current item
inside the body. A zero cardinality or empty array takes the continuation
immediately.

A typed multi-instance Call Activity uses separate ports for its collections
and for each invocation. A direct association supplies `loopDataInputRef`
from a collection in the caller, and each `inputDataItem` can be mapped to
an input of the called process. The inner ports and sets must match the called
process. A returned scalar can be mapped to `outputDataItem`. The engine
collects those values in instance order and publishes the result through
`loopDataOutputRef` only after the activity completes. Direct collection
associations can use typed Process ports, Properties, or visible collection
Data Objects.

`loopCardinality` accepts an XPath reference to an integer variable, such as
`$instance_count` or `number($instance_count)`, and calculations such as
`$instance_count + 1`. The expression can read declared process properties
and BPMN input ports. For example, `count(bpmn:getDataInput('BatchPort')/item)`
counts the entries in a collection port. BPMN export retains the formal
expression, its ID, and its namespaces. The engine fixes the count at activity
entry and retains it after a restart, including between parallel batches.
A missing value or a result outside the integer range from 0 to
9,007,199,254,740,991 fails the activity before any instance starts.

`completionCondition` accepts an XPath 1.0 expression that returns a
Boolean. The engine evaluates it after each instance finishes. It can read
process data, the instance counter, and the numbers of planned, active,
completed, and terminated instances. It can also read the current input item
and, when an output collection is defined, the results collected so far in
admission order. `getActivityInstanceAttribute` reads the counters by
activity name or ID.

When the condition becomes true, the engine stops the remaining instances and
waits for their effects to stop before taking the outgoing flow. Intermediate
collection results stay local to the loop. The editor still supports an
integer threshold on `$numberOfCompletedInstances`.

In XML, `behavior="One"` with `oneBehaviorEventRef` emits a Signal when
the first instance completes. `behavior="None"` with
`noneBehaviorEventRef` emits it for every completed instance. The reference
points to a root `signalEventDefinition`. The Signal carries the instance
counter and the planned, active, completed, and terminated instance counts.
The engine persists the emission and completion together. A non-interrupting
Signal boundary starts its handler while the loop continues. An interrupting
boundary stops the remaining instances and takes the boundary path.

With `behavior="Complex"`, each `complexBehaviorDefinition` can associate
an XPath condition with an implicit throw that emits a declared Signal.
The condition can read multi-instance counters and data. An input association
can calculate the Signal payload in the same context. Every matching rule
emits in XML order, even when rules send the same Signal. The engine
persists the distinct emissions with the completion. The loop can stop
through its `completionCondition` or an interrupting boundary.

The engine persists progress and resumes without readmitting an existing
instance. Parallel instances converge within their own scope and can finish in
any order. Explicit business data writes use the ordinary process integration
and conflict rules.
A multi-instance work retains its input and output selections. Each instance has
its own activity receipt. Inspection shows the overall activity state and its
individual occurrences. For work items and call activities, the typed profile also
supports `loopDataOutputRef` and `outputDataItem`. The first points to a
collection-valued `dataOutput` linked to the result array by a
`dataOutputAssociation`. The second names a selected scalar activity output.
The scalar is persisted with its occurrence. The result array is published in
the same transaction as the outgoing flow. It contains the values of completed
instances in admission order, and is empty for zero instances. A missing
instance output or conflicting concurrent write fails the activity.

On an embedded subprocess, `loopDataOutputRef` directly references a visible
collection-valued data object. `outputDataItem` names a scalar variable that
activities inside the body read and write within each instance. The variable
starts without a value. Branches within an instance can read committed writes,
and incompatible concurrent writes fail the activity. In a nested subprocess,
the same name can refer to a separate local scalar output. The engine collects
the value once all branches of that instance finish and publishes completed
results in admission order.

Mode `One` emits a signal on the first completion and mode `None` on every
completion. When the activity omits the explicit event reference, its default
signal goes to the boundary Signal without a `signalRef` on that activity
occurrence. The boundary can copy counters into a BPMN Property or read them
in an XPath transformation. Graph edits preserve the imported definition,
whether embedded in the boundary or referenced. Delivery resumes after
restart. An interrupting boundary stops the remaining instances of the
activity. [BPMN 2.0.2, § 10.3.8](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=222)

The editor supports choosing `All`, `One`, `None`, or `Complex`. For `One` and `None`,
it offers the default signal and compatible named signals. A new Signal
boundary picks up the selected signal. When a default boundary loses its
emitter, the editor reports the error and preserves its connections.
In `Complex` mode, the editor supports XPath conditions and named signals.
Editing a condition preserves its namespaces and reuses imported data
associations. An empty rule list is valid and emits no signals.
[BPMN 2.0.2, Table 10.29](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=222)

A `Complex` rule can also emit a Message. Its implicit event is the source
of a Message Flow to another participant in the collaboration. An XPath
input association can build the payload from activity counters and data.
The engine persists each delivery with the completion that produced it.
It uses the existing Message delivery process and the collaboration's
correlation keys. The editor supports changing the condition of an imported
Message rule and preserves its event and data associations.

A `Complex` rule can throw a declared BPMN Error by code. A matching boundary
on the multi-instance activity takes precedence. Otherwise, the engine
propagates the Error to the enclosing handler. It persists the Error in the
transaction that fences the remaining instances and waits for them to stop before
admitting the handler path. The editor preserves the declaration and supports
editing the imported condition. Error payloads and arbitration between multiple
Errors from the same completion remain open.
[BPMN 2.0.2, § 13.3.7](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=463)

Signals and completion expressions use the same `numberOfInstances` value.
It counts the instances already created in the multi-instance scope, whether
active, completed, or terminated. In sequential mode, the count increases as
each instance is created. The engine tracks the cardinality evaluated at entry
separately. [BPMN 2.0.2, Table 10.30](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=223)

Languages other than XPath, other `Complex` event families and other
multi-instance boundary cases remain open. The `forEach` mapping in § 14.2.2
covers behavior `All`. [BPMN 2.0.2, § 14.2.2](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=485)

### BPMN Escalation Events

An End or Intermediate Event throws an Escalation by its BPMN code. The
engine looks for a matching event subprocess in the current scope, then for
a matching boundary on the enclosing activity. It repeats this search up
the embedded subprocess hierarchy. Within a scope, an exact code takes
precedence over a catch-all handler. An unhandled Escalation allows the
process to continue.

Handler admission and the throw are recorded together. An interrupting
boundary or Start Event waits for other work in the scope to stop before
running its handler. A non-interrupting handler opens a parallel branch.
The editor creates the four event forms and preserves inline and referenced
XML declarations.

An Escalation can declare an `ItemDefinition` through `structureRef`. A
BPMN port and data association to a process property define the data to
send or receive. The declaration identifiers can differ when their types
are equivalent. An association copies the value or applies an XPath
transformation. Handler admission persists the emitted value, and the
handler can transform it again. When the throw provides no payload,
the handler's property keeps its current value. The editor preserves
imported associations and displays their variables.

An Escalation with no local handler propagates through BPMN Call Activities.
Each caller checks its boundary first, then its enclosing scopes. The
throw waits until the caller's decision is recorded. A non-interrupting
handler or the absence of a handler lets the called execution continue.
An interrupting handler waits for cancellation confirmation. On the
boundary of a multi-instance Call Activity, interruption stops all its
instances. The throw identity and each call's handling survive a restart.
[BPMN 2.0.2, § 10.3.6](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=214)

Multi-instance `Complex` completion rules can throw an Escalation. An XPath
condition is evaluated at each completion. A data association can build the
payload using the instance's variables and counters. The engine records each
emission and checks the multi-instance activity's boundary first. When several
true rules trigger an interruption at the same completion, Galaris selects the
first one in document order. An Escalation propagated through a Call Activity
waits for the caller's decision before the loop continues. The editor creates
these rules and preserves imported data associations.
[BPMN 2.0.2, § 13.3.7](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=463)

Graphical data association authoring remains open.

### BPMN Compensation

An Intermediate or End Compensation Event can request compensation for an
activity named by `activityRef`, or for completed activities in its scope.
A boundary catches that request after the attached activity completes. The
BPMN Association connects the boundary to the work item or Sub-Process marked
`isForCompensation`. The associated activity sits outside the Sequence Flow.
Import and export preserve inline definitions, shared references from the
document, and both ends of the Association.

The engine persists one admission per completed activity occurrence and
resumes after restart. With `waitForCompletion`, the token stays at the
throwing event until the handlers finish. In asynchronous mode, the normal
flow can continue during compensation. The process waits for all its tokens
before finishing. For an Association on a multi-instance activity, the handler
receives one request for the completed activity. The engine records each
token's predecessors. In the typed profile it also records which occurrence
wrote the value of a process variable or local property. Reading a declared
input links its producer to the consumer, including across Sub-Processes.
A broadcast compensates in the reverse order of the paths taken and the
recorded dependencies. Independent handlers can run concurrently. When a
non-interrupting boundary opened a path, the handler for that path finishes
before the handler for the activity that hosts the boundary, even if the host
completed later. A broadcast accounts for handlers started by a targeted
request. Historic runs without this information and untyped scopes that use
data follow reverse completion order.

An embedded Sub-Process can declare a Compensation Event Sub-Process. The
engine saves a snapshot of its local `Property` values and iteration data on
each completion. Each handler restores its own snapshot into a separate scope
and keeps local writes there. Enclosing Process properties retain their current
values. Sequential instances are compensated in reverse completion order.
Parallel instances of the same Sub-Process can compensate in parallel. A handler
can request compensation for completed activities in its original instance.

A called Process can also declare a root Compensation Event Sub-Process.
When the caller compensates a Call Activity without a boundary handler,
Galaris creates a compensation execution linked to the caller, with the
called Process revision and data frozen at completion. The handler can
compensate completed steps of that original run. Each instance of a repeated
call keeps its own data and follows the sequential or parallel order.
The request honors `waitForCompletion`. A repeated request reuses the
recorded admission.

Import preserves typed local `Property` declarations and their identifiers.
Variable aliases must be distinct within the document. The editor offers
activities the variables that are visible in their scope.

When a BPMN Error propagates, the engine stops active activities and waits
for confirmation that they stopped. It then compensates completed activities
in the aborted scopes. The Error boundary or terminal failure follows those
compensations. The engine persists handler admissions with the waiting Error
so it can resume without starting a handler twice.

An Error Event Sub-Process that catches the code is responsible for
compensation in its own scope. Aborted inner scopes are compensated before
it starts. A Compensation Event in that handler can target a completed
activity in the enclosing scope.

Implicit reads in expressions and dependencies through external data remain open.
[BPMN 2.0.2, § 13.5.5](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=471)

### BPMN Transactions

A Transaction Sub-Process uses the default compensation method. Normal
completion takes its normal outgoing flow. A Cancel End Event belongs directly
to the transaction. It interrupts remaining activities and waits for both
their stop and compensation of completed activities, then activates the single
interrupting Cancel boundary attached to the transaction. An Error that leaves
the transaction is a hazard. It takes the applicable Error boundary after the
activities stop. The engine skips compensation inside the failed transaction.

The XML retains inline or referenced Cancel definitions and the transaction
method. The engine rejects an external method before execution. External
coordinators and their cancellation messages remain open.
[BPMN 2.0.2, § 10.2.5](https://www.omg.org/spec/BPMN/2.0.2/PDF/#page=208)

### Synchronization in the editor

A new **Synchronization** node has at least one predecessor and one unconditional output.
The `predecessors` mode uses a complex gateway. Its activation condition groups incoming
links by source node. **First arrival** sets the threshold to one. **At least…** sets it
to the chosen number. An omitted threshold means all distinct predecessors. Existing
`all`, `active` and `minimum` modes retain their per-link counting and BPMN representation.
The BPMN export includes the equivalent activation condition and
reserves the output for activation. In Galaris, reset absorbs arrivals in the
same scope while an active path can still reach a remaining input. Reset does
not emit the outgoing link again. Subsequent passes start a new wait.

### BPMN Complex Gateway

The editor and XML preserve `complexGateway`, its XPath 1.0 `activationCondition`,
and its default flow. The engine evaluates the condition once an incoming flow
has a token. An XPath variable `$flow_id` gives the number of waiting tokens on
that flow. An omitted condition allows activation on the first arrival.

On activation, the gateway consumes the oldest token from each occupied input
and persists the reset phase in the transaction that creates the outgoing tokens.
It checks remaining reachable paths in the same scope, then consumes one token
from each remaining occupied input. Surplus tokens remain for the next activation.
Outgoing conditions see `$waitingForStart` as true on activation and false on
reset. The default flow applies in both phases. When no outgoing flow matches
and there is no default, activation fails and reset can finish without producing
a token.
[BPMN 2.0.2, sections 10.6.5 and 13.4.5](https://www.omg.org/spec/BPMN/2.0.2/PDF/)

### FOREACH gateway

The v2 profile offers **FOREACH** under **Loops** in the connection handle menu.
Its configuration names
`array_variable` (type `array`) and `item_variable` in the process registry.
Its two unconditional links carry `foreach_branch: each` or `foreach_branch: done`.
BPMN export represents the gateway with the Galaris extensions
`activity_kind: foreach` and `galaris:foreachBranch`.
The `each` branch has a single entry, finishes at its leaves, and stays separate from
`done`. An End event in this branch finishes a pass without declaring process outputs.

The engine validates each item against its declared variable type before processing
and snapshots the array. The read-only `item_variable` value belongs to the iteration
occurrence and is available in `data` through the usual input selections. The `done`
link runs after the final item or immediately for an empty array. Saved FOR definitions
continue to use their subprocess. See [decision 0322](../../../project/decisions/0322-process-foreach.md).

Use `POST /api/processes/internal/runs/{run_id}/events` or `process_run_signal` with
`event_id` (source UUID), `name` and `correlation`. The caller needs control of
the specified run and the signal must match exactly one armed wait. Signals received
before a wait is armed are not buffered. Acceptance and deduplication are stored
together under the run lock. During pause, armed waits may resolve and successor
admission is held. Cancelling the run retires the waits. Event producers can use
this contract once configured.

An activity can have an error boundary alongside its normal continuation. It
catches errors qualified by the native engine, currently HTTP `4xx` except
`408`, `425` and `429`, and confirmed Monty computation failures. The optional
`error_code` filters the match. The failed occurrence keeps the error and the
journal records `node.error.caught`. See [0307](../../../project/decisions/0307-native-process-events.md).

Configured IFs have exactly two outputs: `decision` for True and an unconditional False output.
The menu offers Python IF (`config.mode: code`), Decision LLM IF (`mode: ai`, `ai_mode: llm`)
and Human IF (`mode: human` with a human actor). Durable attempts require a boolean `decision`
without integrating it into run variables. A Human IF uses a fixed `prompt` or a selected
`string` input named in `human_prompt_variable`. An earlier activity can produce the text.
The question is frozen before the Yes/No buttons are sent in Messenger. Historical agentic and
expression IFs retain their execution behavior.

For an IF with `mode: ai`, `config.ai_mode` is `work` (the historical default) or `llm`.
The `llm` submode uses `config.llm_profile` with `model_field: decision_llm_id`.
Omitted or null `profile_id` and `fallback_profile_id` inherit the current and default fallback
profiles. The fallback uses its own Decision column after a recoverable failure. Saved `llm_id`
values retain their direct selection. The inference identity stays linked to the occurrence,
recovery reuses acquired answers and cancellation waits for inference to stop. Calls retain
run and attempt correlation for accounting. See [0231](../../../project/decisions/0231-native-if-ai-execution-modes.md).

Typed work items offer four processing types: agentic `work` (default), `work` with `ai_mode: llm`
`code`, and `human_work`. LLM work items select one text tier in `llm_profile` shared by both
profiles. Each profile supplies the model and reasoning effort for that tier. Durable inference
permits the profile fallback on eligible provider failures with one logical request and no
output retry. Their structured contract is `{"output": {...}}` using
ordinary JSON values; Process converts only selected outputs and applies its existing atomic
integration. They require a text model and create no Work. Code, LLM work items and LLM/code IFs
may reference any actor or none. Agentic and human work items retain their actor restrictions;
moving a node never changes its type.
See [0272](../../../project/decisions/0272-explicit-process-activity-types.md).

`preprocess`, `code` and `postprocess` use `IsolatedCodeRunner`. The Monty adapter starts a fresh
worker per invocation: a Python subset without mounts, networking, external functions or host
objects. Limits are 32 MB per VM, one second of execution, three seconds per request and two
concurrent workers. The worker closes before its result becomes usable. Intent and receipts
are durable; only pure computation may repeat after a lost result. Process integration remains
idempotent. Absent scripts retain default behavior; explicitly empty scripts prepare or
integrate empty values.

With `dataset_code: true`, a code work receives a detached JSON snapshot of its run data.
Keys valid as Python identifiers become local parameters; every key remains accessible via
`dataset["name"]`. An IF may use `return variable_2 != "pas mon projet"`; a work item returns an ordinary
output dictionary, converted and validated before integration. Data never interpolates into source.
Monty calculations use their local inputs.

<a id="python-capabilities"></a>

### Isolated Python and Service capabilities

The `python` type uses CPython through a dedicated-host supervisor.
It uses the same return and variable conventions as `code`. The editor's default mode
also supplies `input_files`, the attachment-reference list. The program can assign
or append objects such as `{"uri": "..."}` to `output_files` and continue to provide its
variables with `return`. Process checks new URIs against the executing agent's access
before adding them to the manifest. Business variables with a reserved name
(`input_files`, `output_files`, or `call_service`) remain available through `dataset["name"]`.
File bytes travel through declared capabilities such as `file_read` and `file_create`.

The editor flags missing
or invalid runner configuration. Execution fails if the original runner is unavailable beyond its
reconciliation window. Input preparation and output integration use Monty.

The node can declare up to sixteen capabilities under `config.capabilities`.

```json
{
  "lookup": {"kind": "mcp", "operation": "file_read"},
  "items": {"kind": "rest", "operation": "synthetic_inventory"}
}
```

`call_service("lookup", {"uri": "galaris://processes/synthetic"})` returns the MCP output.
`call_service("items", {"method": "GET", "path": "items"})` returns the HTTP status,
filtered headers and the REST body. Galaris checks the executing agent's access and
current MCP authorizations. Each call has an intent and a receipt tied to the execution.
The broker rejects new admissions after fifteen minutes. It resends the current receipt
unchanged when the same call is redelivered and rejects reuse of a superseded call ID or
one with changed arguments. When an external effect has been admitted and its receipt
is missing, runner shutdown preserves `effect_outcome_unknown` and blocks resumption
until reconciliation.
For an approved local `file://` creation, Services can confirm creation in its journal.
The engine uses that evidence for the original call to finish stopping and close the
context Work without creating the file again. A call without evidence remains pending.
The MCP reply is persisted before closing its context Work. After an interruption at
that boundary, the worker finishes closing the work item using the receipt.

#### Reconcile an n8n row insertion

For a Python REST capability, set `rest_config.effect_receipt` to `n8n_data_table_insert`
on the Service, use a base URL ending in `/api/v1`, and select `X-N8N-API-KEY` header
authentication. The key stays in the executing agent's active Connection and grants row
insertion and read access. Create a text column named `operation_reference` in the Data
Table. The script calls `POST data-tables/<id>/rows` with one scalar-valued row in
`json_body.data` and omits the reference column, headers, and query parameters. The broker
adds a server-generated reference and stores it with a fingerprint of the request and
effective connection before sending.

While the run is stopping, the worker looks up the reference by `GET` with the original
connection. Exactly one row matching the reference and the request's values confirms the
insertion. A missing or contradictory response, a changed key, or a changed destination
leaves the blocker active. The confirmed receipt resolves the uncertainty after the sandbox
stops. Other REST operations keep their generic behavior. `make qualify-process-n8n`
exercises this path with a disposable [n8n Data Tables API](https://github.com/n8n-io/n8n-docs/blob/main/docs/build/work-with-data/data-tables.md) instance.

#### Deploy the supervisor

Use a dedicated Linux VM with Docker and the `runsc` runtime. Allow inbound TCP 8443
from the backend only. Keep the VM off the API and PostgreSQL networks. The supervisor
uses its local Docker socket to create and remove sandboxes. Each sandbox starts
with a read-only root filesystem, bounded temporary storage and a loopback-only network.
[gVisor configuration for Docker](https://gvisor.dev/docs/user_guide/quick_start/docker/) ·
[Docker none network](https://docs.docker.com/engine/network/drivers/none/)

Build the `sandbox` and `supervisor` targets, then publish and provision the images
on the VM by digest.

```bash
docker build --target sandbox -t "$SANDBOX_TAG" process-runner
docker build --target supervisor -t "$SUPERVISOR_TAG" process-runner
```

Prepare a private directory containing `tls.crt`, `tls.key` and `token`. The backend
must trust the certificate for the runner's DNS name. Use a dedicated random token
of at least 32 ASCII characters. Run one supervisor per Docker daemon and retain
the named volume so receipts survive restarts.

```bash
docker run --name process-python-runner --restart unless-stopped \
  --publish "$RUNNER_BIND_IP:8443:8443" \
  --mount type=bind,src=/var/run/docker.sock,dst=/var/run/docker.sock \
  --mount "type=bind,src=$RUNNER_TLS_DIRECTORY,dst=/run/runner,readonly" \
  --mount type=volume,src=process-python-state,dst=/var/lib/process-runner \
  --env "PROCESS_PYTHON_IMAGE=$SANDBOX_IMAGE" "$SUPERVISOR_IMAGE"
```

Set `PROCESS_PYTHON_RUNNER_URL=https://<runner>:8443` and
`PROCESS_PYTHON_RUNNER_TOKEN` in the backend. Initial limits are four simultaneous
sandboxes, 128 MiB of memory, half a CPU, 8 MiB of temporary storage, fifteen minutes
and sixteen capability calls per execution. Linux limits the Docker cgroup to 128
Work items, including gVisor and OCI hook threads. Inside the sandbox, Python and its
descendants share a hard limit of sixteen processes and threads. When the Docker
daemon is unavailable, the supervisor keeps the sandbox slot occupied and retries
cleanup with backoff capped at 30 seconds. It records the stop receipt after Docker
confirms that the container was removed or is absent. Restoring access to Docker lets
the same supervisor finish cleanup. Qualify the deployment on the VM using synthetic
workflows before enabling it for users.

Export the two test runner parameters in the qualification environment and run
`make qualify-process-python`. It uses an ephemeral PostgreSQL database and exercises
the real TLS transport, a file round trip through the broker, lost acknowledgement
at two boundaries, stopping one execution independently of the others, and rejection
of a seventeenth process or thread inside the sandbox. Broker scenarios cover the
assigned agent's REST connection, REST and MCP revocation, a lost REST response after
the external effect, and rejection of expired or replayed calls. The expiry test moves
the broker's clock to the fifteen-minute threshold.
The endurance test submits 112 small synthetic calculations, four at a time. Each job
checks its result and waits for its stop receipt. The campaign has ten minutes to run,
with a further sixty seconds to confirm cleanup of outstanding invocations on failure.
It records throughput, median and p95 latency from submission to the stop receipt in
`artifacts/process-python-qualification/endurance-*.json`.

#### Process worker

The API supervises a separate worker process from the backend image. The worker owns
periodic progress, admission, service effects and reconciliation. Long calls use
independent slots. The API applies recipient authorization to events received over
a private Unix connection. HTTP and MCP reads use persisted state. Explicit control
commands retain their existing authorization.

## Historical v1 profile

`app.process.bpmn` compiles BPMN MODEL XML, Galaris extensions and BPMN DI placement
into `galaris.bpmn/v1`. This is an explicit executable subset of BPMN; other elements
are rejected. Graphs contain `nodes`, `flows` and actors. Identifiers are unique across
nested bodies. Graphs have one start, at least
one end, no unreachable nodes and no raw cycles. Business loops use structured FOR/WHILE.

| Node | Configuration |
|---|---|
| `work` / `human_work` | `prompt`, optional agent actor; automatic access to the run's shared pool. |
| `if` | Flow conditions and exactly one unconditional default. |
| `parallel` | BPMN parallel gateway. It waits for one token from each incoming flow and produces one token on each outgoing flow. |
| `for` | Array expression `items`, sequential `body`. |
| `while` | `condition` checked before every `body` iteration. |
| `call` | `process_code`; current data and files copied into the child run, latest save at child admission. |
| `tool_call` | Declared MCP operation `tool`, arguments `input`, common governance. |
| `program` | `program_uri` and a qualified executor registered by its owning module. |
| `end` | Completes the flow; output is the current run JSON. |

Service arguments may use `{"$expr": "data.amount"}`. Context contains `input`, `data`,
`results`, `files`, and activity-specific `output`, `error`, `item`, `index`.
Simple arithmetic, boolean operators, comparisons and JSON access are allowed;
calls, private attributes, comprehensions and exponentiation are rejected. Missing
fields are null; even short-circuited branches are validated. `data` is reread from the
run before every activity and condition. Legacy schemas, data mappings and result
formats are discarded when reading a definition and have no hidden effect.

Each run owns business JSON in `process_runs.data` and file links in `process_run_files`.
No Dataset or Document is created. Data and attachments inherit the parent Process's
existing read/edit policy. Historical v1 work items can edit `galaris://processes/runs/<uuid>/data`
with `expected_revision` and use `galaris://processes/runs/<uuid>/attachments/` for files.
Within a work item, `file_create` on this collection accepts the exact run's sourced grant
without requiring the user to name its subcollection URI in advance. Process permissions
remain checked and terminal runs cannot receive files. For typed v2 runs, activities return
their `output_files` to the engine instead of publishing directly.
The engine preserves v1 work edits. Scheduler state and receipts remain separate from
business variables. Prompts contain canonical URIs without transport tokens or URLs.
The first uncaught execution failure prevents new
admissions and requests cancellation of active work items and child runs. After confirmed
stops, the run becomes `error`. Inspection returns `error_code`, also shown in the UI.
A child's error code is preserved; an ordinary activity failure uses `node_failed`.
Legacy `catch`, `retry` and `error_handler` settings are ignored; their exclusive recovery
paths are removed when reading old definitions. Ambiguous Service effects are not replayed.
A write against a stale revision fails; the work item rereads and reapplies its
change while preserving other work items' data.
An ambiguous effect also stops admissions and requests cancellation, returning
`effect_outcome_unknown`. The debugger refuses resume/step until reconciliation; requested
cancellation remains uncertain until external termination is confirmed.
Service activities own a non-agent context Work under a lease and the Harness capacity
limit. An authorization request suspends that work item; its decision continues the same
attempt, while a known rejection closes both the work item and its attempt.

Routes under `/api/processes/internal` expose definitions, validation, history,
restore, sharing, launch, runs, occurrences, children, metrics and debugger.
PROCESS_READ/EDIT/LAUNCH/ADMIN combine with ACLs. Personal `galaris` MCP tools expose
these commands and specialized tools. `file_read` provides the saved BPMN and its graph.
The inspection's `operational` projection is shared with `file_read` on the run URI: phases,
occurrence counts, documented waits, last activity and available actions. Reading it
does not advance the engine or infer a blockage from elapsed time.
The Process's existing read/edit policy applies to its runs, data and attachments.
Sharing and revocation apply immediately to existing runs, without new privileges or run
grants. Dedicated `process` access remains available. Filters precede counts,
pagination, child reads and inclusive metrics. Participant snapshots describe assignments
without granting an independent ACL. See [decision 0198](../../../project/decisions/0198-process-run-data-and-files.md).

Debugger commands accept `command_key` (UUID) and `expected_revision`. Their receipt
is saved with the state change; resending the same command after a lost reply returns
that receipt without a second step. The UI retains the key while the reply is uncertain
and detects concurrent debugger changes.

Metrics distinguish billed cost from inference value, including subscription calls.
They expose direct/inclusive totals, individual work items and exact activity occurrences
(including loops and retries), USD currency and the calculation timestamp. Unauthorized
descendants are excluded and the visible total is marked partial. Run elapsed time
starts at admission; cumulative LLM call durations remain a separate measurement,
without claiming to measure uncorrelated remote work.

Run data initialization is idempotent. For v1, File Sharing materializes incoming files;
the engine publishes managed bytes to `core.storage` and links them through
`process_run_files.file_id`. File links and copy receipts commit atomically; recovery
reuses receipts. Exposed URIs are `galaris://processes/runs/<uuid>/attachments/<file-uuid>`.
References retain origin URI, MIME type and SHA-256. Typed v2 external references keep
their original provider without a copy. Revocation or cancellation during preparation
admits no work.
Engine metadata is server-owned. Leases and short scheduling passes are not business
budgets; Process has no cost, token, duration, iteration or depth ceiling. Documentary
programs remain conditional on their executor. Native/linked runs are excluded from
automatic external retention purges.

Integration and file preparation receipts belong to the run: no execution state is
mixed into business variables. Internal processes have never been deployed:
no receipt migration or transitional table is retained.
See [decision 0196](../../../project/decisions/0196-process-run-execution-state.md).

See [decision 0197 on BPMN storage](../../../project/decisions/0197-process-owned-bpmn-storage.md)
and [decision 0174 on execution foundations](../../../project/decisions/0174-native-document-backed-business-processes.md)
and the [user workflow](../user/internal-processes.md).

## Actors and human activities

`execution_agent_id` is optional and defaults to null. work items use the launch agent unless
this field imposes one, or their actor has an explicit assignment, which takes precedence.
Loop bodies inherit this default; called processes apply their own definition.
XML and the run snapshot preserve this field. The agent launches the process from Chat;
Process pages do not provide manual launch controls.

`actors` declares shared roles for the process and its embedded bodies. Each role has
an `id`, `name`, agent or human `kind`, an optional Solaire color and an `agent_id` or
`user_id` when predefined. A node references the role through `config.actor`. The server
resolves the reserved references `_launching_agent` and `_agent_manager` for each run.
The reserved role `_conversation_participant` comes from the identified human sender
of the conversation turn that launches or prepares the process. In a Goal, it uses
the identified human supervisor, including when the agent launches the process during
a Goal cycle. This assignment grants no management rights over the agent.

Unassigned agent roles default to the launching agent. Unassigned human roles default
to the identified participant when available. Launch tools accept `actor_assignments`
for explicit overrides or to supply a human when the context has no participant. Reading
the definition exposes `roles_to_assign` and eligible human contacts. Admission checks
agent management scope and active users before freezing the assignments in the run.
API calls, MCP calls, code activities and code decisions run automatically. BPMN generated
by the editor stores actor metadata in Galaris extensions and omits actor lanes.

A human attempt persists `human_waiting`, instructions, inputs and its assignee before a
reply. The Process outbox calls a messaging port registered at bootstrap. Conversation uses
canonical Messenger interactions: the launching conversation when its author is the assignee,
otherwise a reachable contact, then private Chat as fallback. The assignee remains an active
Galaris user; an external identity must be linked to that account. The `/human-work` routes
and their form are removed.

A `process_human_activity` request requires interpretation: the deterministic matcher never
consumes an arbitrary next message. Conversation context exposes pending requests in the
exact agent/connection/Service/room/sender scope. `process_pending` provides full
contracts and pagination; `process_respond` accepts the selected reference and
typed outputs. File-only messages remain in history with their source URI; File Sharing checks
`File` values without downloading or persistently copying them. Incomplete or ambiguous replies
require clarification.

Recording locks the interaction, Run and attempt, rechecks outputs, active assignee and
cancellation, then commits the result and Messenger receipt together. Identical results are
idempotent; different results conflict. Delivery failures are retried without abandoning the
human wait. Obsolete requests are withdrawn.
