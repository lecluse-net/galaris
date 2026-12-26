# 0352 — Best effort inference

2026-12-26. Automated assessments may only produce warnings.

## Decision

Keep usable results. A successful step reporting a difficulty cannot fail
the parent, initiate another planner decision or trigger a repeat of the
operation. Continue the published plan and include the warning in the summary
and its metadata, including when synthesis falls back to the step reports.
Retain compatibility with already submitted recovery attempts and their receipts.

Use the sealed result of a successful tool call. Recheck access to the
observed resources without rerunning the tool to judge the result. A normal
change in data does not invalidate an earlier observation. Preserve ownership,
authorization, approvals, cancellation, execution errors and duplicate effect
protection. A missing input required to execute an action is still missing.
