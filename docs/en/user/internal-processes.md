<p align="right"><a href="../../fr/user/internal-processes.md">Français</a> · <strong>English</strong></p>

# Internal business processes

A Galaris process describes who takes part, which inputs are needed and what
happens next. The editor saves the diagram. Each launch has its own data,
history and attachments.

## Prepare a request in Chat

For example, ask your agent to review an expense. Include the amount and date.
If the expense policy is already in your documents, explain how to find it.
Attach the invoice if you have it.

1. The agent finds the process and checks the inputs selected on **Start**.
   A launch request reserves a waiting run. No business activity has started.
2. The agent looks for missing files in accessible sources. If two files match,
   clarify which one to use, for example “the March invoice”. The agent can
   only retrieve a private file when its permissions allow access.
3. Supply the missing fields. A negative answer or a zero amount is a value.
   Correct an invalid date. When a field allows an absent value, say so
   explicitly, for example “no comment”.
4. Launch requires valid inputs and a clear request for one execution. The
   agent keeps earlier answers. You may withdraw consent, resume later or
   cancel preparation.

If you have the required rights, open the waiting run to correct a value or
upload a file. **Save input** keeps it waiting. **Start this process** releases
that same run. If someone edited it concurrently, reopen the input to review
the latest value before correcting it.

## Understand a step

Existing FOR and WHILE steps have bodies you can reopen and edit. The
palette offers FOREACH for processing a list.

| Need | Step | Behavior |
| --- | --- | --- |
| Take one of two branches | **Decision** (IF) | A true or false result selects the next step. In human mode, the person selects a button. |
| Apply the first matching rule | **Choose a case** (CASE) | Put conditions in priority order and configure a default exit. When two conditions match, the first wins. |
| Collect an answer or file | **Human task** | The recipient replies in Chat. The decision model checks whether the answer is sufficient. “I'll do it tomorrow” keeps the task open. An explicit refusal can be a complete answer. |
| Assign work to an agent | **Task** | The agent receives the selected inputs and submits the requested outputs. The next step waits for validated results. |
| Repeat a sequence for every row | **Loop over a list** (FOR) | Check the array expression, such as `input.lines`. An empty array goes straight to the next step. |
| Show the item path on the diagram | **For each item** (FOREACH) | Connect the item branch and the list completion exit. Each row gets a pass, including zero values. |
| Repeat while a condition holds | **Repeat while true** (WHILE) | Test before each pass. Select the inputs used by the condition, such as `input.remaining > 0`, and make sure a step updates the value. |

The current item is local to the pass. Use a separate variable to accumulate
a total. For example, two rows of 2 and 3 increase an initial total of 0 to 5.
A subsequent loop adding 1 while the total is below 7 runs twice.

## Find a process

Diagrams and their thumbnails share the same styling in light and dark themes. A color
dot identifies the responsible actor in the diagram. The **Yes** and **No** labels appear
beside their connections. A **Decision** displays its custom title when provided.

In run details, files offer **Rename** when you have Process control rights. This changes
their display and download name without changing their content, URI, variables or run state.

Processes are managed exclusively in **Processes**. They own their process definitions and
history and never appear in the **Documents** library, which contains HTML. Their JSON
run variables and attachment links belong directly to Process.

The **Processes** page shows internal business processes. Click a row or its edit
icon to open the editor. The arrow at the left expands its runs. In the editor,
**Back to list** is below the title. Search filters the processes and **Archive**
opens archived definitions. The server paginates
the list, with 50 processes per page by default. Each row also shows its description,
latest run, active run count and runs awaiting a human reply. These summaries follow
the reader's permissions and update without opening runs. A search with no matches
offers **Clear filters**.
Returning from the editor preserves search, sorting, pagination and
expanded processes during the current session. Sublists also retain their page when
collapsed and reopened. Signing out, switching users or fully reloading the application
resets these preferences. Open sublists update on run events, reconnection and returning
to the browser tab without changing their page. If deletion removes the final page,
the last available page is loaded. Collapsed lists load only catalogue summaries, without
run lists or detailed views.
Runs show their start date and time, duration, identifier, status,
then the result before the actions. **Refresh** at the top of the page also reloads open
sublists. Duration excludes time spent waiting to start,
updates during execution and stops at completion. A missing start time leaves duration
unavailable.
Each internal process has a human or agent owner and read or write access granted to users, agents and groups;
it can also be shared publicly. Users also see managed agents' processes.
Definitions without an active owner are restricted to human PROCESS_ADMIN administrators.

**Create an internal process** appears in the catalogue toolbar in every environment for
users with the `PROCESS_EDIT` or `PROCESS_ADMIN` privilege.

## Build and save

Available settings depend on the selected node and definition. Some options below apply to older imported diagrams. Validation checks structure. Launch also checks executable activities, permissions and available services.

When a process XML file contains several processes, the import API accepts the XML
identifier of the process to open in `process_ref`. The other processes,
participants and message flows remain in the saved file when you edit the
selected process.

Open **Create an internal process** to start with a Start and an End Event.
Add activities along the connections, then use **Validate** and **Save**.
Validation identifies structural errors in the diagram and the elements to fix.
**Download process XML** exports the complete file for the last saved revision.
Historical files that cannot be displayed in the editor remain downloadable.
[Import a process XML file through the API](../dev/native-processes.md#bpmn-model-projection)

If the model imports other XML files, submit them with the main file
through the API. The revision saves and restores the referenced files together.
**Validate** uses these files for the open revision. The engine reads the
process’s messages, signals, and event definitions, including Link, from
these files. A Call Activity can also reference a process in them with
`calledElement`. Its data associations can supply inputs and retrieve outputs
under different names in the calling process. In process XML, an XPath
transformation can combine several values before sending or retrieving them.
If the XML defines several input sets, the call uses the first one whose
required values are available.
A multi-instance call can send one item per run and collect the results
in the order of the original collection.
A Call Activity can also reuse a Global Script Task defined in the XML
or in an imported file. Execution continues in the same process.
A Global User Task appears in the assigned person's work list. The reply
uses the work's port names, and the associations pass the result back
to the calling process.
A Global Business Rule Task can delegate its calculation to a Service
operation. The call uses that Service's permissions.
[Validate a multi-file model](../dev/native-processes.md#bpmn-model-projection)

A Message Flow connects two participants in a Collaboration. The process XML file
retains its Collaborations and Message Flows.
If the processes are in different XML files, attach the collaboration’s
source files to each revision. At runtime, a Message Flow can resume the
recipient process or start it through a Message Start Event.
If two pools use the same process, a flow attached to the recipient
pool can distinguish the participants. When launching manually through
the API, select the participant so the waiting run can receive messages
addressed to its pool.
If a Conversation connects several Message Start Events, its flows can
attach to the pool boundary or the Start Events. Messages with the same
correlation key that address the same pool join one active run.

[Collaboration API](../dev/native-processes.md#bpmn-model-projection)


The diagram handle menu groups actions under **Work**, **Choices**, **Start and end**,
**Waits**, **Loops**, and **Calls**. It shows the groups available at the insertion point. A new
diagram already contains its **Start** node. Insert a **Work** and choose its mode
under **Processing**. For an **MCP call**, enter the operation and its arguments.
For an **API call**, enter the Service code and the REST request. For a **Python**
work, give it a title, select its input and output variables, and enter the program
in the code editor. Use **Processing** in the dialog header to change modes.
[See the Python reference](../dev/native-processes.md#python-capabilities)

In a new process, every link that reaches a work item directly starts it. To set how
many branches must arrive before the work item starts, choose **Choices → Synchronization**
on its input handle. Connect the preceding nodes to the synchronization node and its output
to the work item. Each predecessor counts once even if two of its outputs reach the node.
Use **Wait for** to choose the rule.

- **First arrival** starts the next step as soon as any incoming branch reaches the node.
- **At least…** continues as soon as the required number of distinct inputs
  arrives. With a threshold of **2 out of 3**, the second distinct input starts
  the work item. The third arrival in the same pass does not start it again.
- **All predecessors** waits for an arrival from every preceding node.

Nodes already saved with **Active branches** retain that rule when reopened.

Under **Choices → Choose a case**, add a node with one input on the left, one
output per case on the right, and **Otherwise** at the bottom. Connect the
outputs, then open the node to enter an XPath condition for each connected
case. **Add a case** creates an output, and the arrows change the evaluation
order. The process follows the first case whose condition is true.
If none match, it follows **Otherwise**.

In a diagram that already contains an **Exclusive gateway**, the gateway chooses one outgoing
path for each arrival. Enter an XPath condition for each path, then use the arrow
buttons to set the evaluation order. The gateway follows the first path whose
condition is true. You can select a **Default flow** for cases where no
condition matches. When a gateway merges branches into a single outgoing
flow, it forwards each arrival independently.

Existing gateways keep their settings in the editor. The
[Galaris execution profile](../dev/native-processes.md) describes their rules.

An activity with multiple outputs can carry XPath conditions directly.
Select the activity or one of its links to edit them. At completion, the
process follows outgoing flows with a true condition and unconditional
flows. Select a **Default flow** for cases where no other flow applies.
A small diamond marks a conditional flow, and a slash marks the default.

In a new definition or an imported process, connect an output to an upstream
activity to repeat the work. With an **Exclusive gateway**, put the repetition
condition on a flow and select the exit as the **Default flow**. To pause before
the next iteration, insert an intermediate **Timer** on the returning path.

In a historical Galaris definition, connect **Yes** from a **Decision** to the first activity and
**No** to the next part of the process. Connect the last activity's output to the same
decision's input. If that activity already led directly to the **No** destination, the return
replaces that connection. Any branches opened by the activities must rejoin before the return.

Select **Return to test** on the diagram to set the pause. Enter a whole number of seconds,
minutes, hours, days, weeks, or months. `0` tests again immediately. The pause starts when the
last activity finishes and keeps the same deadline after a restart. Months follow the UTC
calendar and use the final day of the destination month if the starting day is unavailable.

To reuse a sequence of steps, add **Call process**. Select the **Input variables** to
send and the **Output variables** to retrieve, then choose the **Called process** by
title. The list filters on outputs. Compatible inputs transfer by name, extra inputs
are ignored, and defaults fill omitted inputs. If information is still missing, the
agent asks the authenticated requester and resumes the call after a valid reply.
**Validate** checks the outputs against the called process’s latest revision and
identifies the affected node. It also identifies End Events that may omit a required
output. The engine repeats the check when the call starts. Before saving a change
that affects an existing call or archiving a called process, the editor shows the
affected calls you can read and asks for confirmation.
If the list changes before you confirm, the editor shows the updated list for review.
**Validate** also identifies circular calls, such as `A → B → A`. The engine caps a call
chain at 32 nested executions.
Use the agent’s calendar to schedule a follow-up.

Process diagrams can run without **Start** and **End** events. Remove both to start
all activities without an incoming flow together and complete the run when
its last path finishes. To restore an explicit start, use
the first activity's input port, then add at least one **End**. You can add
another **Start** at the input port of a branch without an incoming flow.
An API launch selects the run's start and follows the paths from that event.

For an activity that already defines a conditional loop, edit the
**XPath condition**, such as `$remaining > 0`, in its settings.
**Test before the first iteration** skips the body when the condition is false.
Otherwise, the first iteration runs before the test. **Maximum iterations**
is optional.

For a multi-instance work, choose the **Instance source** in its settings.

With **Integer variable**, select the variable that holds the instance count,
such as `instance_count`. The engine reads it when the activity starts. A value
of `0` takes the outgoing flow immediately.
With **XPath expression**, enter a calculation such as `$instance_count + 1`
that returns a non-negative integer. The XML stores it in `loopCardinality`.
The engine uses the initial result throughout the loop.

**Finish after this many instances** advances the flow at the threshold. In
parallel mode, the outgoing flow waits until the remaining instances have
stopped. In process XML, an XPath `completionCondition` can also use the counters
and results collected so far to decide when to continue. With no completion
condition, the loop waits for every instance.
In sequential mode, `numberOfInstances` counts the instances already created.
For a loop over an array, `count($loopDataInput)` gives the number of items
captured at entry.

Under **Completion signals**, choose **On the first completion** (`One`) or
**On every completion** (`None`). Keep the default signal or choose a named
signal under **Emitted Signal**. From the activity's output, choose **Add a
Signal boundary** and connect its output to the handler. The boundary picks
up the activity's signal. Turn on **Interrupt the attached activity** to stop
the remaining instances when the boundary receives the signal. The signal
can carry activity counters such as the number of completed instances.
Choose **XPath rules (Complex)** to associate an XPath condition with each
signal. In **Edit completion rules**, you can add multiple rules and reuse
the same signal. After each completion, every rule whose condition is true
emits its signal. With zero rules, the activity completes without emitting a
signal.

If the imported process contains a completion rule that emits a message,
**Edit completion rules** displays its **Emitted Message** and allows you to
change its XPath condition. The Message Flow can start the receiving
participant's process.

For an imported rule that throws an error, the same dialog displays **Emitted
Error** and allows editing its XPath condition. A matching error boundary
interrupts the remaining instances and opens its handler path.

To throw an Escalation, add a completion rule and select **Escalation** under
**Emitted event type**. Set the **Escalation code** and XPath condition. A
matching boundary on the multi-instance activity opens its handler path. Turn
on **Interrupt the attached activity** to stop the remaining instances before
handling the Escalation.

For an existing multi-instance work that uses an array, select the current item
variable as a work item input. The variable is read-only during the instance.

To collect one result per instance, select a scalar among the work's **Output
variables**. Choose a **Result array** and assign that **Output per instance**.
The next step receives the array of completed instances in the order in which
they were started.

For a subprocess, choose its **Result array** and **Output per instance**.
Inside the subprocess, select that variable as an output on a work item that sets it.
Steps in the same instance can then read and update it. The array receives its
value when the instance finishes.

To process items one by one, click a connection handle and choose **Loops → For each item**.
Connect **Process item** to the work for each item and **List complete** to the next
part of the process.

Select the **List to process** and **Current item variable** from the process variables.
The node sets the current item on each pass, in list order. It waits for every step
of the branch to finish before assigning the next item. An empty list takes
**List complete** immediately. The current item variable is read-only in the item branch.

If the REST configuration or request is rejected before sending, the **API call** work ends
with an error.

A **Python** work item runs inside a dedicated CPython sandbox. Select integer,
Boolean or text inputs and outputs. To compute `total` from two integers, enter
`return {"total": amount + delta}`. A Python **Decision** uses Monty, a restricted
interpreter, and expects a Boolean, for example `return amount > 0`.

These scripts cannot attach files or call a Service directly. If the isolated
runner is unavailable, contact your administrator. Cancellation waits for
confirmation that the sandbox was removed. If the stop remains unconfirmed,
check the execution status before retrying.

When you ask the agent to launch a process, it first gathers all inputs selected by Start.
It reuses known information, searches accessible documents and asks for missing details or
files. You can answer across several messages and attach files later: the dossier retains
previous answers. Corrections retain the other answers; the agent asks only for missing
or invalid information. You can withdraw launch consent while keeping the dossier waiting.
The run appears as **Waiting**, identifies its missing inputs and retains
the same identity when execution starts after inputs are complete and valid. Its modal shows
variables as cards with names, types and values. Click file/document previews to open them;
separate attachment sections and raw input/output JSON blocks are no longer displayed. Nullable does
not mean "skip the question"; explicitly say when a document or detail is unavailable.
You can cancel preparation. A request such as "relaunch it" uses the preceding actual
execution when that context identifies the process unambiguously.

With launch/control rights and management of the launching agent, selected input cards offer
**Complete**: enter a value or upload a file directly. **Save input** keeps the run waiting,
without an AI call. Once every input is valid, **Start this process** explicitly launches
the same run. Concurrent changes reject the save; close and reopen the field to retrieve
current data. Variable labels and business descriptions identify the requested person or
document; the technical name remains visible.

New inputs retain a separate origin record: a declared default, human entry, agent proposal
or conversation context. This record is consulted on demand, including the page of a
converted PDF. It does not clutter the agent's ordinary context. Corrections retain their
history, and a reference grants no additional source access; revoked or unavailable sources
remain hidden.

Create a process and enter its title in the compact toolbar. The **Description** field
accepts optional plain text, which can be edited and saved with **Save**.
The description remains visible with read-only access. **Owner** stays visible during
creation and after reopening. It lists **Me**, then other eligible users, then managed agents.
Search covers each list; above 50 results of one type, that type has its own pagination,
defaulting to 50 results. The owner or a Process administrator can transfer ownership;
the former owner keeps write access, while the diagram and editing drafts remain available.
A version conflict refuses the transfer and requires reloading. **Sharing** is available from creation
to grant **Read** or **Write** access to users, agents and groups, or choose public access.
Saving applies these choices to the new process; sharing changes to an existing process
are saved directly. If sharing fails after creation, retry preserves the process and
selected permissions without creating a duplicate. The first lane's agent
selector defaults to **Agent launching the process**, without imposing a specific agent.
Choosing an execution agent there assigns work items without a specific actor assignment to
that agent; selecting **Agent launching the process** restores the default. Its code
is unique and immutable. The diagram begins with a connected **Start** and **End**.
Click an input or output
handle to continue, insert an activity into a flow, add a branch or connect an existing
activity. Edit a flow's source, destination and condition from its handle menu or label.
Add another **End** to close a branch. To connect existing activities, drag an output
handle to the other activity's input handle: a line follows the gesture and is created
on release. Dragging in the opposite direction also works. Escape cancels the connection.
You can connect any visible output to any visible input in the draft. **Validate**
reports the settings still required for execution. The last End and the Start cannot be removed.
Arrow keys move the selected activity. In edit mode, select an activity or link
in the diagram and press **Delete** to remove it. **Arrange** aligns the graph. Use zoom and
scrolling to explore larger diagrams.
The navigation capsule's **Full screen** button expands the diagram and preserves its
editing menus. The exit button or Escape returns to the page.

Blocks snap to an invisible 10-pixel grid. Select a work item and drag the handle in its
lower-right corner to resize its width in 10-pixel steps. The left and right arrow keys
also resize the work item when that handle has focus. Drag a line segment to adjust its route in 5-pixel steps.
Use **Restore automatic routing** in the flow settings to clear a manual route.
Save the diagram to keep the layout when you reopen it.

The **Process actors** section below the diagram also applies to embedded subprocesses.
**Agent launching the process** and **Launching agent’s manager** are resolved at launch.
Select **Add an actor** to create an agent or human role. Choose its name, color and a
specific person or agent, or select **Assign at launch**. Unassigned roles default to the
launching agent or the identified human participant according to the role type.
New human activities select **Human in conversation with the agent**. The role uses the
identified participant in the launching conversation. In a Goal, it uses the Goal’s
human supervisor. For a stand-alone Work, it uses the identified requester of the
original Work. The run keeps that assignment throughout. Choose another role in
**Responsible actor** to change the assignment.

Select **Responsible actor** in the node settings. An agentic work requires an agent role
and a human work requires a human role. The node displays the role’s color and shows the
name on hover. API calls, MCP calls, code activities and code decisions run automatically
and require no actor selection.

Click an activity or a flow label to open its settings over the diagram, including in full
screen. Move the window by dragging its title bar. With the keyboard, focus the title bar
and use the arrow keys. Dismiss the settings with **Close window**, Escape, the title bar’s close icon, or a click outside.
The activity or flow stays selected. Changes and JSON drafts, including invalid drafts, remain
available when you reopen the settings until you save or reload. After closing, you can use
the selected node’s resize handle.
In flow settings, press Delete while the title bar has focus to remove the link.
The **Save** button is in the diagram toolbar, next to **Validate**, and remains
available in full screen.
**Retry** runs the failed validation or save again using the current draft.
**Open the node** leads directly to the settings for a diagnostic tied to a node.
On sequential and decision paths, **Validate** can show the path through which an
activity receives an unset variable. A subprocess can still collect missing inputs
during execution.

**Simulate** opens a form with the draft’s declared inputs. Run the case, then enter
synthetic responses as activities request them. If a saved version exists, the same
case shows the paths and outputs of both versions. The first difference identifies the
activity and shows evaluated conditions and their values when available. Simulation
preserves the draft without starting work items, calling Services or sending messages.

After an initial run, **Simulate an unexpected event** offers events on the steps reached.
Choose a refusal before dispatch, an HTTP 403 response, a missing human reply before an
interrupting timer, or a missing child-process output. The simulation follows the modeled
handling as soon as the case is run.

**Keep as a test** stores the Start Event, inputs, synthetic responses, chosen events and
expected result in a Lab Dataset. A test is linked automatically when the process is already
saved. **Load a test** lets you find a linked test by name or enter an existing Dataset URI
and use **Link to this process**. After **Validate**, select **Run linked tests** to check
the draft. Expand a case to see the first difference and compare the results. When saving a
draft with test failures, you can confirm the save or return to the editor.

Open **Conversation** below the editor title and select a discussion or start one with
an agent. The panel opens on the right on desktop and in a dedicated window on mobile.
For a saved process, you can select agents who can read it. The panel restores your
last conversation for that process if it is still available.
Each message includes the process as displayed, including in-progress changes and
the selected node or flow. For example, select an activity and ask the agent to complete
its instructions. With permission to edit processes, you can ask the agent to validate
a draft, create a saved definition, or edit an existing process directly in the conversation.
The agent can also create and edit files. The Processes and File Sharing Services enforce
their permissions and approval settings. The agent can use the open draft to suggest changes
for you to make in the editor.

Directly below the diagram, **Process inputs and outputs** is a read-only summary. Inputs
come from **Start** and outputs from **End** nodes. Configure these bindings on the nodes or
from the variable list. There is no independent global selection or generic Process usage.
Launch and agents use only Start inputs; a run returns outputs from End nodes actually reached.

Open a step's settings to select its **Input variables** and **Output variables** where
permitted. **Start** and **Decision** only accept input variables;
**End** only accepts output variables; work items may have both. The registry's **Used by** column exposes the same links in reverse:
adding or removing an element under **Input of** or **Output of** immediately updates that
step. Nested loop steps are included. A variable may have both roles. Renaming or deleting
a variable updates these bindings; reordering preserves them. Empty selections transmit no variables.

**Process variables**, directly below the diagram, defines one shared list: name, type, nullable/notnull
and an optional default. All activities, including loops, use this registry. Names must be
unique and defaults are checked when saving. Types use localized labels: **Integer**, **Decimal number**,
**Text string**, **Boolean**, **List**, **Object**, and references to agents, users, teams,
documents, files, work items, goals, processes, contacts, skills, conversations, topics, code workspaces,
tools, connections and AI models. Containers may be nested; every type can be nullable.
**Date** suits a birth date: enter a JSON string such as `"2000-02-29"`, without a time or
time zone. **Date and time** uses a value such as `"2026-11-08T14:30:00+01:00"`:
seconds and a time zone (`Z` or an offset) are required. These types work as inputs,
outputs and human replies; invalid calendar dates are rejected.
**Document** offers an optional **Text** or **Data** subtype. **File** has a searchable dropdown
for expected formats such as PDF or Images; a custom MIME type can also be entered.
Leave the field empty to accept any format. Resource metadata and permissions are checked
before integrating a constrained value.
If you supply a PDF for a field requiring an image, an authorized Work can use
`image_from_pdf` on the **Multimedia** Service to render the relevant page as a PNG. The agent uses the
new image URI for launch or a human reply; the original PDF remains intact. Conversion needs
neither a generation model nor a console. The Service must be active and permitted in the current
context; an ambiguous page selection requires clarification.
Conversely, `file_to_pdf` lets a work item supply a PDF from an image, Word/Excel/PowerPoint or
OpenDocument file, RTF, HTML/SVG/Markdown or text content. **File sharing** provides this conversion
without an AI model or console. The original is retained and the PDF receives its own URI.
Conversion follows printable layout; HTML is static, without scripts or external resources.
Unsupported formats and corrupt files produce explicit errors.
Defaults apply at each run's launch. A variable without a value remains **Not set** until
its first write. Activities may update a subset; omitted variables retain their current
values. Explicit null requires nullable and never uses the default. False and zero remain values.
Contract errors identify the work item and variable. Saved **Loop over a list** and
**Repeat while true** activities open with breadcrumbs.
Old definitions retain their shared pool; **Configure process variables** starts
an explicit conversion to complete before saving. Existing runs retain their original profile.
After inserting a **Work**, choose its mode under **Processing**. **Agentic AI** creates a work item for an agent and **Human**
waits for the assignee's reply in messaging. **Python** runs a Python program. For **AI LLM call**,
choose a text tier, a primary profile and a fallback profile. The inherited options use the
current and default fallback profiles, as on an agent's settings. LLM outputs are checked
against the selected variables before integration.

Choose **Decision** in the handle menu, then select **Python**, **Decision AI** or **Human**
under **Processing**. **Python** returns a boolean. **Decision AI** uses the Decision column
of the primary and fallback profiles. **Human** sends the assignee a question with Yes and No options.
Enter a fixed question or choose a text input produced by an earlier step, such as a Python or LLM work. The diagram
outputs are **Yes** and **No**. The editor can convert saved direct-model activities
to profiles.
Code receives run data variables directly. Use `return variable_2 != "pas mon projet"` for
a decision, or `return {"variable_1": variable_1 + 1}` to update a declared work output. The editor
starts with a commented example; only valid outputs are integrated.
Connecting a work's output to several work items launches them in parallel. From its output handle,
**Add a branch** keeps the existing connection and adds another work item.
To connect two existing activities, drag the output handle of the first activity
to the input handle of the second.
To bring the branches together, connect them directly to the next work: it waits for the
activated branches to succeed and then starts once. An unselected decision branch does not block
this wait. No dedicated parallel block needs to be added. The harness determines how many
Work items can actually execute concurrently.

Under **Waits**, **Wait for a deadline** resumes the same run after a delay, at a fixed
date with a time zone, or at a date supplied by an input variable. **Wait for an event**
matches a name and a correlation value such as the order number. The integration that
observes delivery must send the signal to that run. The run panel shows the reason for
waiting. An active wait survives a restart.

An imported collaboration can connect an intermediate **Send a process
message** event to a Message wait with a Message Flow. Import the same document
and select each of the two processes in turn. When the sender reaches the event,
the receiver resumes if both definitions share an owner and both runs share a
launcher agent and requester. With typed variables, select the order number on
both events to distinguish concurrent orders. If the receiver starts later,
the message stays pending.
If the flow addresses a pool with several possible receivers for the same
message, delivery resumes the waiting receiver. The message stays pending
while zero or several receivers match.
If the message can start the process in several ways, flows into the receivers
can identify the senders. For example, a direct flow from the backup supplier
reserves a start for that supplier even if the primary supplier uses the same
Message.
In an imported model, operation references can also distinguish two
starts that use the same message and sender.
The same mechanism connects imported **Send work items** and **Receive work items**.
An event-based gateway can continue on receipt or on timeout, whichever comes first.
When an imported work declares a data association, its settings show the bound
variable. The Send Task reads its value and the Receive Task makes that value
available in its run data. Direct associations support strings, booleans,
integers, floating-point numbers, objects with a type declared by an imported
schema, and collections of those types.
An imported XPath transformation can build the message from multiple
properties or extract a field on receipt. For example, a receiving work can
write the order number into its variable.
Imported XPath assignments can also update specific fields within an object.
They run in the order given in the process XML.
An imported flow into an existing wait can also declare a correlation
key. Expressions in the receiver's subscription match values extracted from
the message against its current data. For example, the order number and region
can form a composite key even when they sit inside a nested object. The
message stays pending while multiple runs match.
The first message can set this key on both the sending and newly started
receiving runs. A reply carrying that key finds the original run when several
conversations are active at once.
A Message Flow targeting a **Message Start** or a **Receive Task** imported
with `instantiate="true"` creates a new receiver run. The
receiving definition must be imported and active. An ordinary Start Event on
the same definition still supports manual launches. When several Message Start
Events in the same definition belong to a Conversation, a shared key lets
later Messages open their branch in the active run. A **Message End** sends
its message when a token reaches the end. Imported Message events can use a
direct data association to pass the same types as Send and Receive work items.
An imported **Multiple End** can send several distinct messages for each
token that reaches it. Each message uses the data from its own input port.
The same end can also broadcast a signal with its own data.
It can also throw an escalation to a local handler or the calling process.
With messages or signals, it can also throw an error. The error handler or the
calling process receives the associated detail.
An end with messages or signals can also terminate its emitting scope. If the
scope is a subprocess, its parent can continue.
In a transaction with local compensation, a Multiple End can send messages
or signals and trigger cancellation. The Cancel branch opens after
compensation completes.
A Multiple End can also request compensation explicitly. When it waits for
the handler, its parent subprocess resumes afterward.
Two results can use the same message when distinct operations identify
their receivers.
An exclusive Event-Based Gateway imported with `instantiate="true"` can also
start a run. The received Message determines which branch of the gateway runs.
A parallel Event-Based Gateway starts on the first Message and waits for the
Messages on its other branches. Messages with matching keys reach the
same run. Flows can also use the same correlation value configured on their
senders.
Retrying reuses the Messages already received by the starting branches and
keeps waiting for any missing Messages.
A **Message event subprocess** opens within an active run. On its Start
Event, **Interrupt the containing scope** stops the activities in that scope
before the Message is handled. Turn the setting off to let those activities continue.
A **Message boundary** is attached to one activity. **Interrupt the attached
activity** stops it before opening the Message branch. In non-interrupting mode,
the activity can finish and continue along its normal path while the Message
branch continues.

In a diagram that already contains **First event wins**, the node can continue on delivery or send a reminder at
the deadline. Connect its output to the destination activity, then choose the
**Branch event** in the link settings. The diagram shows a direct arrow.
Only the branch whose event arrives first starts. From an
activity's output, **Add an error branch** handles a confirmed REST refusal or a failed
calculation. An optional error code narrows the match. Operations with an uncertain
outcome retain their reconciliation state.

Validate checks the executable profile. Save creates a saved process revision. Invalid JSON
drafts remain visible and prevent saving. The diagram opens directly, without tabs or
an XML editor. History lists dates of earlier states on the left. Clicking a date
opens its diagram on the right, or below the list on mobile. The current state
remains visible in the editor above. The **Return to this state** icon on each row
asks for confirmation before replacing the current process diagram and configuration.
The dialog explains that unsaved changes will be lost while history and existing runs
will be preserved. Launches never select an old version. If restoring the revision
changes compatibility with existing calls, the editor lists the affected calls for review.
The **Delete this saved state** trash icon asks for confirmation, then permanently deletes
the selected snapshot. The current state is excluded from this list and cannot be deleted.
Deleting a snapshot preserves the draft and existing runs. Cancelling a confirmation or
encountering an error preserves the draft.
The numeric selector in the list footer controls how many saved
revisions appear. The footer shows the displayed range, total and page navigation arrows.

## Launch and observe

In Chat, supply the missing answer or attachment to resume the same preparation.
Open the waiting run to see whether it needs initial inputs or a reply to an
activity. After launch, the run shows the steps taken and outstanding requests.

Calls forward their local inputs and integrate validated outputs. If an imported call
offers multiple starts, open the settings for the flow entering **Call process** and enter the
**Called Start Event ID**. Children own independent data.

Each run retains its admitted graph and stores business variables in its `data` field.
When a process launched from a conversation succeeds, its Chat reply keeps the summary and
names each output value. Output files and documents appear as attachments to that reply,
including resources nested in arrays or objects. Each resource is attached only once.
Access controls still apply; an unavailable attachment is reported without hiding the other results.
A run file table holds attachment links. No Dataset is created. Data and files inherit
the parent Process's read/edit rights, including immediate revocation for existing runs.
Tracking exposes **Process variables**, showing each variable's type and value for this run,
including variables that are not set, and **Attachments**, with downloads for managed files.
The engine integrates validated outputs and keeps technical receipts separate from variables.
Invalid output is never integrated. Disjoint changes
are preserved and conflicting variable updates are reported. File references travel without
automatic downloads or copies; operations on contents enforce resource access.
Run output contains initialized variables selected as process outputs. Sharing a Process also shares its runs. Different runs own independent data. Only historical profiles retain
direct shared-pool editing and copy initial files into their attachments.

Opening a run from Chat's **Processes** panel, a process's execution list or process tracking in work items shows
a dialog centred on the diagram saved at launch.
If you cancel a process while a Claude Agent activity is waiting for MCP approval, the approval
is revoked and tracking shows cancellation in progress until Claude confirms it has stopped.
In Chat, runs appear from oldest to newest at the bottom. Scrolling up loads older runs
while preserving the reading position. A new run scrolls the list to the bottom; a status
update preserves the position. Diagram code is prepared in the background when an internal
run is present, and other resource screens load only when opened.
Active activities are highlighted, including parallel branches. Clicking a node opens its read-only execution details:
status, dates, attempts, executed instructions, errors and available work or child-process
links. Values are shown in the process variable cards; the details no longer display the
old input, output or operation-result JSON blocks. Its execution selector reaches an activity's executions, with pagination
when needed. **History** on a variable card shows its value at launch and later recorded
writes, including previous and new values, the producing step, and the iteration. **Open the
step** opens the occurrence responsible for the change. History begins with writes recorded
since this feature was added. Activities that have not run show an explicit message. Closing the
dialog stops its refresh loop.
The diagram and open activity details follow run events in real time while preserving
the selection. Reconnecting catches up on missed changes; a check every two seconds
remains active while the run is in progress.
The graph and activity details remain usable while costs and statistics load and
refresh independently.
Chat, the catalogue, tracking in work items and run links open the same dialog.
Its title groups the status, the last
activity, then elapsed time and the total cost of the process and its child processes.
The clickable UUID with a transparent background sits to the left of the inspection hint
in the diagram toolbar. Clicking the UUID copies the internal
`galaris://processes/runs/<uuid>` reference. The diagram replaces occurrence counters and lists of
occurrences or child processes; the calling activity's details open its child process.
Agents can read the reference through `file_info` and `file_read` with read access to
the parent Process or dedicated Process administration access.

The observer shows the graph, occurrences, actual prompts, errors, run data, children
and available metrics. Loop bodies and children open on demand. Pause suspends new
admissions while observing accepted effects. Step admits one occurrence and lets its
composite descendants progress until completion. Pause and breakpoints survive restarts.
Cancellation remains pending until required stops have been confirmed.

**Run progress** shows completed, active, ready and failed occurrences, the last activity
and precise waits: a messaging reply, authorization, work or child process. **Resume**
continues the same run. **Stop run** asks for confirmation, closes human requests and
interrupts active work items and children. A stopped run cannot be resumed. An uncertain
operation requires reconciliation before resuming; elapsed time alone does not prove
that a run is blocked.

In a Claude Agent activity, an **On demand** MCP function waits for approval before
acting. The same activity continues after the decision.

Agents use `file_read` on the run URI for this view. They page through occurrences with
`selector="/nodes/<page>"` and events with `selector="/events/<cursor>"`. The Process's read policy authorizes its
runs, data and files; its edit policy authorizes controls. Existing dedicated
`process` access remains available. Sharing a Process also shares its existing runs.

A reply to an activity's question belongs to the existing run; it does not request a new
launch. The agent replies briefly by default; ask for any details you need.
In Chat, new launches are bounded to the received request: a technical retry reuses the same
run. A different workflow or changed parameters require a request that includes them.
If a launch was rejected before any run was created, you can ask the agent to retry with
the information and files already supplied. File formats and access rights are still checked.

All human interactions take place through messaging: internal Chat or an external messenger
channel. An AI activity may also ask a question while working: it waits for your reply in
the conversation, then resumes with the supplied information without creating an extra
Work just to wait. The recorded reply is retained when work resumes, even if the agent
rephrases the same request. An activity with no output
variables may simply produce a result message.

An activity assigned to a human uses a messaging channel
linked to the assignee's account. A human activity sends its instructions to the conversation
and waits durably for a reply without starting an AI work just to wait.
Execution tracking shows the recipient, delivery confirmation, and a conversation link
when you have access to it.
Reply naturally or attach the requested file, even without text. The agent retrieves pending
requests and their expected data, and asks for clarification when a reply is incomplete or
could match several activities. Unrelated messages leave the process waiting. Files keep
their reference in their original messenger.
Only the assignee can answer; outputs are validated before execution resumes. Identical
replies do not complete an activity twice, and replies after cancellation cannot restart it.
Assignment grants no access to other runs' data. Process tracking stays in Processes; the
“My human activities” inbox is replaced by these messaging exchanges.

Durations and costs are observation metrics without a blocking Process budget in v1.
Unavailable or partial costs are never displayed as zero. Inclusive totals add accessible
children and retain estimated-cost information. Recovery reattaches admitted work items/Runs;
Service effects without certain receipts are never blindly replayed.
Billed cost and inference value are separate, including subscription calls. The table
details these measurements for each occurrence, including loops and retries. Archiving
a definition preserves its diagram, history and run links.

**Restart from the beginning** opens a new run. Its confirmation explains that
completed activities can run again and repeat their effects. **Continue from the failed
step** is available for a linear path when the completed activities have confirmed
receipts and the failed activity is a calculation or a Service operation with a
confirmed pre-dispatch refusal. A remote HTTP error or uncertain outcome requires
separate handling. The new run reuses recorded results and checks that the preceding
path is identical in the current version. The original run stays in the history.

## Audit and test

Authorized agents inspect complete definitions, prompts, actors and history
through MCP, then propose or apply changes according to their rights. Service capabilities
never replace access to the corresponding Process and its data.

**Lab → Processes** prepares invented cases, optionally generated by the Lab model.
Each case uses the current process version when it starts. In a live run, each
registered subprocess uses its current version when called. The Lab shows the revision
used by each case. **Simulation** follows activities and decisions using the case’s
`responses` field, without creating work items, contacting participants or calling
Services. Supply results as a JSON object keyed by activity ID, using
`call/activity` within a subprocess. The simulation covers sequential paths and
decisions and reports unsupported structures. **Real runs** use authorized Services
and retains the actual runs and their measurements. Both modes accept exact output checks.
To qualify a campaign, enter the expected output for each case and use its Lab
identifier to produce the [qualification report](../dev/testing.md).

Secrets remain in Connections. Service nodes call declared MCP operations. REST activities use
their execution agent's connection and paths relative to the configured API; HTTP errors
stop the activity. Isolated calculations have time and memory limits.
Documentary programs require their separately qualified
executor; its absence is reported. See the [Galaris execution profile](../dev/native-processes.md).

Each Document, Dataset and process definition retains independent sharing. Changing access to one resource does not change access to another linked resource. Upgrades preserve existing permissions, including team access. See the [sharing mechanism](../dev/sharing.md).

## Cite a Process in a Document

In the Document toolbar, **Insert a link or file** then **Add an internal attachment**
opens the file_share resource picker. Its tree, compact files and search within the
current location support multiple selections, including internal definitions and runs.
Use the checkboxes or Shift to select multiple files; double-click to open a folder.
The toolbar's **Insert a link or file** command groups web links, internal resources
and uploads. Selected resources are cited in the text without becoming attachments.
Below the document, **Upload** adds files only; existing references are not listed there.
The picker thumbnail represents the Process; a play badge
distinguishes executions. Opening a definition displays its read-only modal, while
opening a run displays its tracking modal.

In the editor, the link appearance action switches between a title link and a diagram. Hover over the
diagram frame, or move keyboard focus into it, to show zoom and fullscreen controls
at the top right. These controls remain available on touch screens. A run diagram
uses the definition frozen at launch.

Citing a resource grants no Process access. Each reader needs access independently
of the Document. Removing its citation from the text leaves the Process and run intact.
