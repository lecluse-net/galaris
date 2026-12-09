"""English catalog for work scheduling and administration."""

default: dict[str, object] = {
    "work_collab": {
        "request_label": "Request to ${peer}",
        "late_complement": (
            "📩 Follow-up — **${peer}** eventually replied after the deadline:\n\n${answer}"
        ),
        "late_complement_with_question": (
            "📩 Follow-up — **${peer}** eventually replied after the deadline to “${question}”:\n\n${answer}"
        ),
        "peer_failed": "The peer could not process the request because their work failed.",
        "empty_response": "(empty response)",
        "no_response": "no response",
        "peer": "the peer",
        "timeout": "No response from ${peer} before the deadline.",
        "resume_prompt": (
            "Results from delegated or requested work follow. Some may be empty, failed, or "
            "late; only report issues that matter to the requester. Synthesize these results "
            "and answer the requester now. Do not repeat or delegate requests that have already "
            "been resolved:"
        ),
    },
    "work_mcp": {
        "self_delegation": (
            "Self-delegation rejected: you are already the target agent. Perform the objective "
            "in the current work item instead of calling work_run on yourself."
        ),
        "agent_not_found": "Delegation target Agent ${agent_id} does not exist.",
        "document_access_required": "Agent ${agent_id} lacks ${access} access to ${uri}. No work was created. Ask its owner or an authorized sharing manager to grant access with document_share, then retry.",
        "already_terminal": "The work item is already terminal.",
        "work_not_found": "Work not found: ${work_id}",
        "selector_required": "work_get requires work_id or uuid",
        "invalid_uuid": "Invalid Work URI or UUID: ${work_id}",
        "ambiguous_uuid_prefix": "Ambiguous UUID prefix: ${work_id}",
        "root_only": "This command requires a root or peer-delegated work item, not a plan leaf.",
        "self_stop": "Self-stop rejected: the target is the current work item.",
        "stopped_by": "Work permanently stopped by ${stopper}.",
        "stopped_by_with_reason": "Work permanently stopped by ${stopper}. Reason: ${reason}",
        "stopped_count": "Work permanently stopped (${count} work(s) marked ERROR).",
        "paused_delegation": (
            "Your work item is paused. You cannot create a child work item until it is resumed."
        ),
        "round_limit": (
            "The delegation-cycle limit has been reached. Conclude with the results already "
            "available instead of creating more child work items."
        ),
    },
    "work_scheduler": {
        "budget_exhausted": "Admission deferred: ${reason}. The work item will resume when capacity is available; existing results are preserved.",
        "budget_user_capacity": "owner concurrent work limit reached",
        "budget_time": "elapsed time limit reached",
        "budget_tokens": "token capacity exhausted, including active reservations",
        "budget_cost": "cost capacity exhausted, including active reservations",
        "budget_cycle": "cyclic causal lineage requires review",
        "action_failed": "The action returned a failed result.",
        "interactive_slot_reserved": "Interactive slot reserved; action was not started.",
        "interrupted_after_children": "Execution stopped after creating child work items.",
        "failed_after_attempts": "Failed after ${count} attempt(s): ${error}",
        "orphan_recovered": "Automatically recovered an orphaned EXEC work.",
        "orphan_unsafe": (
            "The orphaned EXEC work was not replayed because an earlier attempt used tools."
        ),
    },
    "work_api": {
        "errors": {
            "not_found": "Work not found",
            "call_recovery_unavailable": "There is no active internal model run to interrupt on this work item.",
            "call_recovery_stale": "The run or recovery request has changed. Refresh its activity before retrying.",
            "cannot_restart": "The work item cannot be started again from status ${status}.",
            "paused": "The work item is paused. Use resume before starting it again.",
            "revision_conflict": "Expected revision ${expected}; current revision is ${current}.",
            "modified_concurrently": "Work ${work_id} was modified by another transaction.",
            "immutable_fields": "Fields cannot be changed after the work item starts: ${fields}",
            "action_running": "An action is currently running on this work item.",
            "active_delete": "Work ${work_id} is active. Cancel it before deleting it.",
            "cancelled_by_user": "Work cancelled by a user.",
            "force_terminated_by_user": "Work force-terminated by a user.",
            "retained": "Work ${work_id} is still required by an active operation and cannot be deleted.",
        },
    },
}
