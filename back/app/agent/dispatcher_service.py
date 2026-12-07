"""Persist and apply dispatcher routing decisions.

The dispatcher chooses EXEC or PLAN. It does not own work hierarchy or
execution; those concerns remain behind the work item port and agent workflow.

Usage:
    >>> from app.agent import dispatcher_service
    >>> await dispatcher_service.run(work)
"""

from core.i18n import current_language, t

from .contracts import AgentWork, DispatchResult, ExecutionResult, HarnessFailure, WorkPhase, WorkTransition
from .dispatcher import get_dispatcher
from .work_port import work_port


async def _store_language(work: AgentWork, dispatch_result: DispatchResult) -> None:
    data = dict(work.data) if isinstance(work.data, dict) else {}
    language = await current_language(data.get("language") or dispatch_result.decision.language)
    dispatch_result.decision.language = language
    data["language"] = language
    work.data = data


async def run(
    work: AgentWork, use_default_params: bool = False, use_memory: bool = True
) -> DispatchResult:

    dispatcher = get_dispatcher()
    dispatch_result = await dispatcher.run(
        work, use_default_params=use_default_params, use_memory=use_memory
    )
    work.effort = dispatch_result.decision.effort
    # The route is authoritative after context and driver policy have constrained it.

    # Persist decision trace, cost, and any failure.
    await _update_work_after_dispatch(work, dispatch_result)
    if work.agent_id is not None:
        from .contact_discovery import route_contact_discovery
        from .dispatcher import Dispatcher

        await route_contact_discovery(agent_id=work.agent_id, source_kind="work", source_ref=str(work.id),
            current_text=Dispatcher.contact_source_text(work), messages=work.messages or [],
            coordinates=dispatch_result.contact_infos)

    # A failed dispatch is already terminal.
    if not dispatch_result.success:
        return dispatch_result

    data = dict(work.data or {})
    data["organization"] = dispatch_result.decision.organization
    work.data = data
    if dispatch_result.decision.organization == "clarify":
        from . import planner_service
        data["organization_clarification"] = True
        work.data = data
        questions = dispatch_result.decision.clarification_questions or [
            t("planner.organization_question", str(data.get("language") or "en"))
        ]
        if await planner_service.request_organization_clarification(work, questions):
            return dispatch_result
        await fail_organization_clarification(work)
        dispatch_result.success = False
        return dispatch_result

    if dispatch_result.decision.route == "PLAN":
        # The scheduler resumes PLAN through planner_service.advance.
        await _update_work_status(work, WorkPhase.PLAN)
        return dispatch_result

    # The runner orchestrates background or streaming execution after DISPATCH.
    await _update_work_status(work, WorkPhase.DISPATCH)

    return dispatch_result


async def fail_organization_clarification(work: AgentWork) -> None:
    """Unanswered organization questions never authorize execution."""
    message = t("planner.organization_unanswered", str((work.data or {}).get("language") or "en"))
    work_port.transition(work, WorkTransition.FAIL)
    work_port.clear_pauses(work)
    work.feedback = message
    work.set_execution_result(ExecutionResult(
        prompt=work.objective or "", result=message, success=False,
        failure=HarnessFailure(code="runtime", message=message, retry="never", effects="none"),
        metadata={"failure_code": "ORGANIZATION_CLARIFICATION_REQUIRED"},
    ))
    await work_port.save(work)

async def _update_work_status(work: AgentWork, status: WorkPhase) -> None:
    """Update work workflow status."""
    if status == WorkPhase.PLAN:
        work_port.transition(work, WorkTransition.ROUTE_TO_PLAN)
    else:
        from .workflow import route_to_driver_pipeline

        route_to_driver_pipeline(work)
    await work_port.save(work)


async def _update_work_after_dispatch(
    work: AgentWork,
    dispatch_result: DispatchResult,
) -> None:
    """Persist the dispatch trace and cumulative cost without hierarchy placement."""
    # Resolve the user language before serializing the complete dispatch result.
    await _store_language(work, dispatch_result)
    work.set_dispatch_result(dispatch_result)
    work.effort = dispatch_result.decision.effort

    # Update cumulative cost.
    work.cost += dispatch_result.cost

    # Mark failure when necessary.
    if not dispatch_result.success:
        work_port.transition(work, WorkTransition.FAIL)
        work_port.clear_pauses(work)

    # Saving also emits the websocket event.
    await work_port.save(work)
