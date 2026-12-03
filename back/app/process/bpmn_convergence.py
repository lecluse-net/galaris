"""Pass one Process-owned marking to the native BPMN convergence rule."""

from typing import Any, Literal

from pydantic import BaseModel, ConfigDict, NonNegativeInt

from core.native_runtime import RuntimeFeature, native_process, runtime_binary

from .bpmn import BOUNDARY_KINDS, Node, Workflow
from .engine import ProcessEngineError
from .models import ProcessNodeRun


type _Mode = Literal["parallel", "inclusive", "implicit", "complex_reset"]


class ConvergenceUnavailable(ProcessEngineError):
    """An infrastructure failure before any convergence result can be applied."""

    def __init__(self) -> None:
        super().__init__("engine_unreachable", "The native BPMN convergence rule is unavailable.", retryable=True)


class _JoinFrame(BaseModel):
    model_config = ConfigDict(extra="forbid", strict=True)

    kind: Literal["join"]
    arrivals: list[NonNegativeInt]
    canonical: NonNegativeInt


async def _decision(
    graph: Workflow, target: str, mode: _Mode, active: list[ProcessNodeRun], *,
    occupied_flows: set[str] | None = None, include_shared_paths: bool = False,
) -> dict[str, Any]:
    binary = runtime_binary(RuntimeFeature.PROCESS_CONVERGENCE)
    if binary is None:
        raise ConvergenceUnavailable()
    all_inputs = mode == "parallel"
    flows = graph.incoming(target) if all_inputs else graph.flows
    try:
        async with native_process(binary, "process-convergence") as process:
            await process.send({
                "mode": mode,
                "target": target,
                "flows": [{
                    "id": flow.id, "source": flow.source, "target": flow.target,
                    "loop_return": flow.loop_return is not None,
                } for flow in flows],
                "links": {} if all_inputs else graph.link_targets(),
                "boundaries": [] if all_inputs else [node.id for node in graph.nodes if node.kind in BOUNDARY_KINDS],
                # The caller supplies only the admitted scope, in admission order.
                # Return indices into this exact locked snapshot without exporting values.
                "tokens": [{
                    "node": item.node_key, "incoming_flow": item.context.get("incoming_flow"),
                    "converged": bool(item.context.get("converged")), "order": item.admission_order,
                } for item in active],
                "occupied_flows": sorted(occupied_flows or ()),
                "include_shared_paths": include_shared_paths,
            })
            reply = await process.receive("wait", "reset" if mode == "complex_reset" else "join", "invalid")
            if await process.wait():
                raise RuntimeError("The native BPMN convergence process did not complete.")
    except (OSError, RuntimeError, ValueError) as error:
        raise ConvergenceUnavailable() from error
    if reply.get("kind") == "invalid":
        raise ValueError("The process convergence marking has no valid admitted arrivals.")
    return reply


async def join_active_inputs(
    graph: Workflow, node: Node, active: list[ProcessNodeRun],
) -> tuple[list[ProcessNodeRun], ProcessNodeRun] | None:
    """Choose one oldest arrival per flow, or wait within the current scope."""
    mode: _Mode = ("parallel" if graph.synchronizes_all_inputs(node) else
                   "inclusive" if node.kind == "inclusive" else "implicit")
    reply = await _decision(graph, node.id, mode, active)
    if reply.get("kind") == "wait":
        return None
    try:
        joined = _JoinFrame.model_validate(reply)
    except ValueError as error:
        raise ConvergenceUnavailable() from error
    if (joined.canonical not in joined.arrivals or len(set(joined.arrivals)) != len(joined.arrivals)
            or any(index >= len(active) for index in joined.arrivals)):
        raise ConvergenceUnavailable()
    return [active[index] for index in joined.arrivals], active[joined.canonical]


async def can_reset_complex_gateway(
    graph: Workflow, node: Node, active: list[ProcessNodeRun], occupied_flows: set[str], *,
    include_shared_paths: bool,
) -> bool:
    """Allow a complex gateway's reset only after remaining branches leave its paths."""
    marking = [item for item in active if "complex_consumed" not in item.context]
    reply = await _decision(graph, node.id, "complex_reset", marking, occupied_flows=occupied_flows,
                            include_shared_paths=include_shared_paths)
    return reply.get("kind") == "reset"
