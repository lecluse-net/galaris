<p align="right"><a href="../../fr/user/lab-ai.md">Français</a> · <strong>English</strong></p>

# Using the AI Lab

To qualify conversation-to-Work behaviour, the v2 `latency-fr` and `latency-en` corpora each
include twelve fictional scenarios. Import a corpus, then compare prompts under
**Lab → Conversation → Benchmarks**: inspect actual admissions, respected prohibitions,
clarifications and direct answers. Tools are simulated; this qualification runs only when
you request it in the Lab and adds no extra checks to ordinary conversations.

To evaluate Planner granularity, the public `planner-boundaries` corpus provides 24 synthetic
cases: complete per-file treatment, ordered collections and recovery, complex coherent work items
that must stay whole, small mechanical batches and ambiguous requests.
After importing it with `scripts/import_lab_reference.py --corpus planner-boundaries --install`
inside the backend container, open **Lab → Planner**, select the dataset and run multiple
repetitions with the same candidate and judge. Inspect actual plans for empty results,
fragmented coherent work items and hidden loops inside a leaf, alongside scores. The Lab applies
its current server contract to both base prompts: an old prompt alone does not reproduce
an old runtime.
A plan without a brief or executable steps, or mixing a plan with clarification, is a
critical Lab failure even if the judge awards it a high score.
Planner rubric v4 distinguishes model choices from artifact and delivery policies added by
the server. Their presence in the evaluated plan is not a generation error;
`file_copy` notably implies the technical values `final` and `required`.
Campaigns retain the rubric frozen at creation; historical scores are not rewritten.

Every lab identifies its treatment, **one business variable**, and the result to
evaluate. Shared settings belong to the test dataset. Each item contains the tested value,
its context and expected output, with a name and optional provenance.

| Lab | Item variable | Evaluated result |
|---|---|---|
| Dispatcher | Request | Route, effort, action, language and rationale |
| Planner | Objective | Plan or clarification |
| Topic detection | Ordered exchange | Topic for each message |
| Memory extraction | Exchange or Work report | CREATE, LINK or IGNORE |
| Learning | Execution outcome | Supported lessons |
| Goal tracking | Cycle result | Native CONTINUE/STOP choice |
| Work executor | Request | Response and tool calls |
| Conversation executor | Current request | Response and actions |
| Voice executor | Transcribed request | Spoken response and actions |
| Work analysis | Execution dossier | Structured diagnosis |

A Topic sequence is one item. History and catalogs do not add tests. The voice lab
evaluates transcribed text, not speech recognition or audio synthesis.

## Assign the Labs to an agent

Enable the agent's **Lab** connection and assign the **Galaris Lab** system skill
(`galaris-lab`) in its skill authorizations. The **Galaris** agent created during installation
already has this skill enabled. Other agents inherit its disabled default; the Lab connection
still requires explicit activation in every case. Fifty tools
cover all ten labs: discover contracts, create and clone datasets, edit experimental
prompts, start, monitor, cancel, resume, rejudge and compare benchmarks, and submit
attributed agent assessments.

Capturing real work items, messages, conversations, voice turns or LLM calls also requires
the inspection functions on **Galaris** and **Chat**. Documentation-only access
does not grant this permission. Real Work diagnoses require the same additional access.

The agent operates the same datasets and results as the Workbench. Synthetic datasets
remain drafts to review. Long operations return durable references whose results can
be retrieved through `lab_operation_get` without repeating the operation. Agent assessments display their author
and campaign separately from human reviews and automatic judgments.

Provide an experimental question, a budget and a stopping condition. Changes affect
the experiments; they do not update production prompts or models. Revoking a connection
or function prevents new work, although an inference already sent may still be billed.

## Create the dataset

Select **New dataset**, edit shared parameters and instructions under **Dataset settings**,
then save. The algorithm contract describes fixed inference settings, output schema
and scoring rubric. Items and benchmarks use saved settings.

Parameters are grouped by topic. Search finds a parameter by its label; **Expand all** and
**Collapse all** control the sections. Lists and objects show a summary: open their row to
edit them. The **Save** bar stays accessible at the bottom of the form and indicates unsaved
changes.

Fields follow the treatment: Topic catalog and context window, memory corpus and ranking,
Planner limits, or executor context and simulated tool responses.

## Generate a synthetic dataset

Each of the ten labs offers **Generate a synthetic dataset**. Choose a new name, generator
model, language, 1–20 cases and coverage categories. Describe the domain, scenarios and
constraints; the dialog explains the lab's specific focus. Request at least one case per category.

The model proposes shared parameters, inputs, contexts and reference outputs using the lab's
contracts and rubric. With a dataset selected, **Use the context of dataset** is enabled by
default: the new dataset preserves its parameters, corpora, tools, algorithm configuration and
instructions, without copying its cases. Save edits first; stale revisions are rejected.
Disable this option to create a separate fictional environment. Provenance records the source
context and its revision.

Scenarios follow each lab's workload: natural topic continuity and returns, durable facts and
memory corpora, planning dependencies and deliverables, outcome evidence, cycles against one
goal, conversational history and delegation, or voice transcripts and interruptions. Reference
outputs must respect available tools and configured response fixtures.

Generation does not import real conversations or work items. Executor tool calls are
simulated. Contract and reference consistency checks precede atomic publication: a failure
creates no partial dataset, and existing datasets remain intact.

All cases start as **drafts**. Review shared settings, then open, correct and save each case to
make it usable. Generated references remain suggestions. Provenance records the generator,
instructions and cost. You can close and reopen the dialog while generation is pending;
switching labs never inserts its result into the new lab. If generation times out, request
fewer cases or select another model.

## Prepare items

Create an item or capture a real source. The editor separates the named variable,
item context, expected output and source provenance. Shared settings are edited in the dataset.
Complex values use JSON editors.

Previous history belongs to each item, including clarifications, earlier media and message
metadata when used by the treatment. Previous goal tracking also belongs to its item.
These values accompany the variable in previews, suggested references, execution and judgment.

**Preview inputs** displays resolved inputs and instructions. Complete required values
before saving. Draft items are excluded from benchmarks.

**Propose a reference for review** calls the Lab model. Review that output yourself:
the candidate never receives it, and the judge treats it as a non-normative example.
A different valid answer may receive a good score.

A capture retains the original evidence. If a text prompt cannot reliably be separated
into objective and context, it remains a draft to complete. Its entire text is not
relabeled as the tested variable. Voice captures without a transcript also remain drafts.

When source parameters differ from the selected dataset, a confirmation displays the
differences before adding an item. Cancelling adds nothing. Confirming uses the dataset
parameters and creates a draft for reference review. Source parameters remain provenance
only; they cannot override the dataset.
Source history is preserved in the item context. Different histories within a dataset do
not require confirmation.

## Execute and judge

Select the candidate and judge independently. Starting a benchmark freezes ready items
and their resolved settings.

1. The first pass executes all items and persists candidate outputs and objective checks.
2. The second pass judges those saved outputs against their inputs, constraints and rubric.

The detail shows two progress indicators, separate costs, inputs, references, outputs,
checks and verdicts. Markdown analysis summarizes persisted results without changing scores.

A technically **completed** benchmark may contain quality failures. Coverage shows how
many items actually received a judgment. Judge failures leave the score absent; structural
similarity never replaces it. A critical objective violation prevents a passing verdict.

Cancellation preserves published work. **Resume remaining items** continues a cancelled
benchmark with its frozen settings. **Rejudge saved outputs** creates an independent
campaign without calling the candidate. Previous campaigns remain available. Starting
again from the dataset creates a new execution.

## Compare before and after

Under **Benchmarks**, open **Before / after**, available in all ten labs with read access.
Choose a dataset and evaluation on each side, then the change being studied: model, prompt,
or parameters. Selectors offer the 500 most recent evaluations in each dataset. Click
**Compare**: identical inputs, references and repetitions are paired, even across datasets.

Answers appear side by side on desktop and stacked on mobile, with scores, verdicts, costs,
durations and critical failures. Expand checks and judgments to inspect the evidence. Zero
scores remain zero; missing judgments remain missing. Differences show **after minus before**,
without statistical guarantees or automatic promotion decisions. Changes to corpora, judges
or other incompatible settings are flagged and suppress the progress summary. Incomplete
evaluations carry a warning.
Comparability covers both complete evaluations: an ambiguous pairing is flagged on the
first page even when the affected case appears later. With unchanged results and judgments,
changing the page, page size or evaluation order does not change this blocker. Ambiguity
on either side prevents selecting an answer.

The global summary covers both complete evaluations: distinct cases, observations including
repetitions, paired results, missing before/after results, ambiguities, missing judgments and
errors. Increases, decreases and ties count only judged, scored pairs without errors; they
remain absent for incompatible configurations. Repetitions are not independent cases, and
these descriptive counts do not establish statistical improvement. Separate page counts use
50 cases by default and options of 10, 20, 50, 100 or 500. Ambiguous pairing never arbitrarily
selects an answer. The list starts from cases
executed before: use **Swap before and after**, then **Compare** to inspect cases present only
after. Compare again after new results or judgments; the view does not refresh automatically.
Reading starts no inference and changes neither evaluations nor production settings.

**Regressions to review** counts pairs with newly critical outcomes (judgment or objective
check) and pass-to-fail changes. It also shows decreases, increases and mean differences
for shared criteria. Buttons find affected cases across the entire run before pagination;
**All cases** clears the filter without changing global statistics. Newly critical means
no critical failure before and at least one after; free-form explanations are not failure
identifiers. Judgments without a comparable rubric version remain unknown even when scored.

**Latency, cost and quality** shows medians and paired counts. First output is the first
nonempty text or tool call observed by the Lab, excluding queue and judge time; it does not
confirm success. Missing measurements stay “—”. Cost is the recorded candidate cost.
The [FR/EN protocol](../dev/lab-reference-corpus.md) provides
four synthetic journeys to prepare a reproducible comparison.

**Cost accounting** shows recorded amounts across every observation, including failed
attempts and retries, with judge costs separate and rejudgments included. New evidence
distinguishes reported, estimated and unknown charges and survives detailed trace deletion.
Paid calls from workers that lost their lease are reconciled without counting published
calls twice. Candidate cost per success stays “—” for incomplete execution, verification
or costs, or with no verified success. Success follows the benchmark checks and judge;
it does not prove real business effects. Cost medians and deltas also exclude amounts
without usable provenance. Historical costs are not repriced using current tariffs;
Markdown analysis remains separate.

## Work items

Interactive Work analysis remains available: select a work item, optionally supply human
context, and request a diagnosis. It reads canonical evidence without replaying the work item.

**Test and judge diagnoses** on the same page opens dataset-based diagnosis evaluation.
The work item capture menu also offers diagnosis capture.

## Interpret results

Compare identical items, context and rubrics with adequate judgment coverage. Snapshots
retain separate corpus, context and model fingerprints. Calibrate the automatic judge
against reviewed examples. Simulated tool calls do not prove real production effects.

See the [architecture contract](../architecture/ai-lab-evaluation.md).

## Read, repeat and review

Item lists display text without HTML tags, including nested messages. Original inputs
remain unchanged in the editor and in benchmark execution.

Each result shows its coherence percentage without expanding its details. Average
benchmark coherence is the arithmetic mean of available scores across all repetitions,
with the number of scored evaluations out of the planned total. A score of 0% counts;
an unjudged result is excluded. Filtering does not change the mean. Criteria remain
specific to each lab.

Result details display readable output, criterion scores, assessments and objective
checks. Filter failures, critical failures or unjudged results. Inputs, references and
raw data remain expandable.

Choose 1–20 repetitions per item. Stability shows passes out of planned repetitions,
available judgments, mean, range and standard deviation of available scores. A missing
judgment is never scored zero. These statistics describe repeated items, not generalization.

An optional budget in dollars covers candidates and all judgment campaigns. No new evaluation
starts once recorded costs reach the budget. An ongoing evaluation may exceed it;
costs not reported by a provider cannot be measured. Saved results remain available.
Create a new benchmark to use another budget. Optional Markdown analysis is billed separately.

From the benchmark list, **Human review** hides model identities and automatic scores.
Score and explain each criterion, then **Save and reveal judgment** displays dimension
differences and verdict disagreements. Your independent assessment is immutable after
disclosure and does not alter the judge. Each user and judgment campaign has a separate
review. This mode cannot undo prior exposure to results viewed elsewhere.

The review also reports calibration against **your** assessments for the selected
judgment campaign: reviewed/eligible coverage, missing or invalid judgments, false passes,
false rejections, judge bias, absolute error and differences by criterion. No human review
means unknown calibration. Agent reviews are excluded. These measurements do not certify
the corpus or the judge; case selection and previous exposure can bias the reference.

Before/after comparisons report uncertainty of the quality difference across distinct
input/reference cases. Each case has equal weight and its repetitions stay together.
The 95% percentile bootstrap uses 2,000 deterministic resamples. Calibration uses the
same grouping; false-pass rates use a conservative Hoeffding bound, including when no
false pass was observed. No interval is reported with fewer than two distinct cases;
fewer than 20 cases is explicitly marked insufficient for a general conclusion.
Intervals remain conditional on this corpus and judge. They do not separate candidate
variation from judge variation.

To measure judge repeatability separately, retain multiple campaigns with **Rejudge**,
then open the benchmark result. The **Judge repeatability** panel beside campaign history
loads the report with read or edit privileges for that Lab. **Refresh report** reloads
measurements; errors offer **Retry**. Closing and reopening the result reloads the data.
`GET /api/evaluation/{mechanism}/runs/{run_id}/judge-repeatability` remains available.
The report reads
historical judgments of the same saved outputs without additional calls. Each identical
configuration group reports coverage, absolute score difference and verdict disagreement,
with uncertainty by case. Missing or invalid judgments do not count as agreement; metrics
remain unknown without an output judged at least twice. Changes to judge, rubric, weights,
threshold or effort create separate groups; incomplete historical configurations are
excluded and reported. Candidate repetitions of one case do not become independent cases.
The report measures observed judge variation without certifying correctness or providing
a full candidate/judge variance decomposition.
Expand **Configuration and source campaigns** to inspect settings, the fingerprint and
campaigns used. Campaigns excluded for incomplete configurations are reported separately.
Measurements update as the open benchmark publishes judgments; they remain partial while
the campaign is in progress.

## Evaluate a process with synthetic inputs

In the **Process Lab** (`/lab/processes`), enter the executing agent,
process code and a title. **Save synthetic cases** stores the JSON array in a
native Dataset; its `data://` URI appears in the input Dataset field. This creates
no Document in the library. Dataset permissions remain independent of process
permissions.

**Start real runs** freezes the authorized cases and executes the current process,
including its external effects. Inspect each case's measured evidence and keep
the campaign identifier to reopen it with **Inspect a campaign**.

## Organize coverage

Choose the dataset role: **Work** for tuning, **Validation** for release checks, or
**Holdout** for independent evaluation. Roles do not restrict access or editing.
Assign item categories: nominal, ambiguity, incomplete context, multilingual, robustness,
security, real incident or valid alternative. Counts include ready and enabled items;
category filtering also finds drafts. Categories are frozen in benchmark snapshots.
