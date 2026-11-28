"""Deterministic BPMN scenarios with synthetic activity results and no effect dispatch."""

import ast
from typing import Any

from .bpmn import ACTIVITY_KINDS, BOUNDARY_KINDS, Node, Workflow, activity_variables, normalize_activity_result, selected_variables, subprocess_entries
from .bpmn_calls import CallOutputs, MAX_CALL_DEPTH
from .bpmn_xpath import compile_xpath
from .expressions import evaluate, parse_expression
from .native_engine import conditional_flows, error_boundary, input_workspace
from .native_access import ProcessActor
from .simulation_contracts import SimulationEvent
from .values import ValueContractError, Variable, external_patch, initialize_variables, normalize_patch, unwrap

MAX_SIMULATION_STEPS = 500
PASS_THROUGH = {"start", "event_none", "link_throw", "link_catch", "timer", "timer_boundary", "error_boundary"}
SIMULATED_ACTIVITIES = set(ACTIVITY_KINDS) | {"send_task", "receive_task", "message_throw", "signal_throw"}


async def current_call_graphs(code: str, actor: ProcessActor, roots: list[Workflow]) -> dict[str, Workflow]:
    """Resolve registered calls from the current definitions under the caller's permissions."""
    from .native_definitions import compile_saved, scoped_nodes

    dependencies: dict[str, Workflow] = {}
    seen = {code}
    pending = roots.copy()
    while pending:
        for _, node in scoped_nodes(pending.pop()):
            target = node.called_process_code
            if not node.direct_call or target is None or target in seen:
                continue
            if len(seen) >= MAX_SIMULATION_STEPS:
                raise ValueError("Too many Process dependencies to simulate")
            seen.add(target)
            try:
                record, graph, executable = await compile_saved(target, actor)
            except (LookupError, PermissionError, ValueError):
                continue
            if not record.archived and executable is not False:
                dependencies[target] = graph
                pending.append(graph)
    return dependencies


async def compare_draft(actor: ProcessActor, draft: Workflow, saved: Workflow | None, code: str,
                        inputs: dict[str, Any], responses: dict[str, dict[str, Any]],
                        start_event: str | None, *, expected: dict[str, Any] | None = None,
                        events: dict[str, SimulationEvent] | None = None, expected_error: str | None = None) -> dict[str, Any]:
    """Use the same qualified dependencies and case for both sides."""
    dependencies = await current_call_graphs(code, actor, [draft] if saved is None else [draft, saved])

    def result(graph: Workflow, entry: str | None) -> dict[str, Any]:
        return simulate(code, {**dependencies, code: graph}, inputs, responses,
            start_event=entry, ordinary_values=True, explain=True, events=events)

    saved_entry = start_event if saved is not None and any(node.id == start_event and node.kind == "start"
        and node.start_event is None for node in saved.nodes) else None
    draft_result = result(draft, start_event)
    saved_result = result(saved, saved_entry) if saved is not None else None
    difference = first_difference(saved_result, draft_result) if saved_result is not None else None
    for outcome in (draft_result, saved_result):
        if outcome is not None:
            outcome["steps"] = [{key: value for key, value in step.items() if key not in {"route", "values"}}
                for step in outcome["steps"]]
            if expected is not None or expected_error is not None:
                outcome["exact_check"] = matches_expectation(outcome, expected, expected_error)
    return {"draft": draft_result, "saved": saved_result, "difference": difference}


def matches_expectation(result: dict[str, Any], expected: dict[str, Any] | None, expected_error: str | None) -> bool:
    if expected_error is not None:
        return result["status"] == "error" and result.get("error_code") == expected_error
    return result["status"] == "success" and result["output"] == expected


def first_difference(saved: dict[str, Any], draft: dict[str, Any]) -> dict[str, Any] | None:
    for saved_step, draft_step in zip(saved["steps"], draft["steps"], strict=False):
        if (saved_step["node"], saved_step["kind"]) != (draft_step["node"], draft_step["kind"]):
            return {"kind": "path", "saved": saved_step, "draft": draft_step}
        saved_route, draft_route = saved_step.get("route"), draft_step.get("route")
        if saved_route is not None and draft_route is not None and saved_route["target"] != draft_route["target"]:
            return {"kind": "path", "saved": saved_step, "draft": draft_step}
        if saved_step.get("values") != draft_step.get("values"):
            return {"kind": "values", "saved": saved_step, "draft": draft_step}
    first_extra = min(len(saved["steps"]), len(draft["steps"]))
    saved_step = next(iter(saved["steps"][first_extra:first_extra + 1]), None)
    draft_step = next(iter(draft["steps"][first_extra:first_extra + 1]), None)
    if saved_step or draft_step:
        return {"kind": "path", "saved": saved_step, "draft": draft_step}
    if (saved["status"], saved["error"], saved.get("request")) != (draft["status"], draft["error"], draft.get("request")):
        return {"kind": "result", "saved": saved["steps"][-1] if saved["steps"] else None,
            "draft": draft["steps"][-1] if draft["steps"] else None}
    return None


class MissingSimulationResponse(ValueError):
    def __init__(self, location: str, title: str, variables: list[Variable]) -> None:
        self.request = {"node": location, "title": title, "variables": [variable.model_dump(mode="json") for variable in variables]}
        super().__init__(f"{location}: supply a synthetic response for this activity")


class SimulatedFailure(ValueError):
    def __init__(self, location: str, code: str, message: str) -> None:
        self.code = code
        super().__init__(f"{location}: {message}")


def event_options(graph: Workflow, node: Node) -> list[dict[str, str]]:
    options: list[dict[str, str]] = []
    if node.tool_activity or node.kind == "rest":
        options.append({"kind": "service_refused"})
    if node.kind == "rest":
        options.append({"kind": "rest_denied"})
    if node.direct_call and node.outputs:
        options.append({"kind": "missing_output"})
    if node.human_activity:
        for flow in graph.outgoing(node.id):
            timer = graph.node(flow.target)
            if timer.kind == "timer_boundary" and timer.cancel_activity:
                options.append({"kind": "human_timeout", "boundary_id": timer.id, "title": timer.title or timer.id})
    return options


def event_target(graph: Workflow, node: Node, location: str, event: SimulationEvent) -> str:
    if event.kind == "rest_denied":
        if flow := error_boundary(graph, node.id, "rest_http_error"):
            return flow.target
        raise SimulatedFailure(location, "rest_http_error", "REST API returned HTTP 403")
    if event.kind == "service_refused":
        raise SimulatedFailure(location, "node_failed", "Service refused this activity before dispatch")
    if event.kind == "missing_output":
        raise SimulatedFailure(location, "missing_called_output", f"Called Process did not produce: {', '.join(node.outputs)}")
    assert event.boundary_id is not None
    return event.boundary_id


def simulate(code: str, definitions: dict[str, Workflow], inputs: dict[str, Any],
             responses: dict[str, dict[str, Any]], *, start_event: str | None = None,
             ordinary_values: bool = False, explain: bool = False,
             events: dict[str, SimulationEvent] | None = None) -> dict[str, Any]:
    trace: list[dict[str, Any]] = []
    pending = dict(events or {})

    def convert(declarations: list[Variable], values: dict[str, Any], path: str) -> dict[str, Any]:
        if ordinary_values:
            # An editor case can supply fields that were added or removed in either version.
            return external_patch(declarations, {field.name: values[field.name]
                for field in declarations if field.name in values}, path=path)
        return normalize_patch(declarations, values, path=path)

    def run(current: str, supplied: dict[str, Any], chain: tuple[str, ...], prefix: str = "") -> dict[str, Any]:
        if current in chain or len(chain) >= MAX_CALL_DEPTH:
            raise ValueError("Invalid simulation call chain: " + " → ".join((*chain, current)))
        graph = definitions[current]
        if not graph.typed or graph.io_specification is not None:
            raise ValueError(f"{current}: simulation requires the native typed variable profile")
        entry = graph.select_start_event(start_event if not chain else None)
        entries = [entry.id] if entry is not None else subprocess_entries(graph)
        if len(entries) != 1:
            raise ValueError(f"{current}: simulation requires a single entry")
        input_names = graph.inputs_for_start(entry.id if entry is not None else None)
        if ordinary_values and not chain:
            supplied = convert(selected_variables(graph, input_names), supplied, "process.input")
        initial = initialize_variables(graph.variables, supplied, inputs=input_names)
        data = initial.copy()
        key: str | None = entries[0]
        results: dict[str, Any] = {}
        while key is not None:
            node = graph.node(key)
            location = prefix + node.id
            if len(trace) >= MAX_SIMULATION_STEPS:
                raise ValueError(f"{location}: simulation exceeds {MAX_SIMULATION_STEPS} steps")
            if node.body is not None or node.global_task is not None or node.multi_instance is not None or node.standard_loop is not None:
                raise ValueError(f"{location}: this composite activity is unavailable in simulation")
            step: dict[str, Any] = {"node": location, "title": node.title or node.id, "kind": node.kind,
                "simulated": node.kind not in {"start", "end", "event_none", "link_throw", "link_catch"}}
            trace.append(step)
            if explain or location in pending:
                options = event_options(graph, node)
                if explain and options:
                    step["events"] = options
                if event := pending.pop(location, None):
                    if not any(event.kind == option["kind"] and event.boundary_id == option.get("boundary_id") for option in options):
                        raise ValueError(f"{location}: the simulated event is unavailable at this activity")
                    key = event_target(graph, node, location, event)
                    if explain:
                        step["route"] = {"target": key, "title": graph.node(key).title or key, "tests": []}
                    continue
            if node.kind == "end":
                if node.end_event is not None:
                    raise ValueError(f"{location}: this End Event is unavailable in simulation")
                output = normalize_patch(selected_variables(graph, node.outputs),
                    {name: data[name] for name in node.outputs if name in data}, path=f"{location}.output")
                if explain:
                    step["values"] = output
                return output
            decision: object = None
            if node.direct_call:
                child = node.called_process_code
                if child is None or child not in definitions:
                    raise ValueError(f"{location}: the called Process is unavailable for simulation")
                target = definitions[child]
                CallOutputs.from_node(graph, node).validate_against(target, True)
                declared = target.inputs_for_start()
                forwarded: dict[str, Any] = {}
                for variable in selected_variables(target, declared):
                    name = variable.name
                    if name in node.inputs and name in data:
                        try:
                            forwarded.update(normalize_patch([variable], {name: data[name]}, path=f"{location}.input"))
                        except ValueContractError:
                            continue
                declarations = selected_variables(target, declared)
                supplied_inputs = {**forwarded, **convert(declarations, responses.get(location, {}), f"{location}.response")}
                if missing := [item for item in declarations if item.name not in supplied_inputs and item.default is None]:
                    raise MissingSimulationResponse(location, node.title or node.id, missing)
                output = run(child, supplied_inputs, (*chain, current), location + "/")
                if missing := set(node.outputs) - output.keys():
                    raise SimulatedFailure(location, "missing_called_output", f"Called Process did not produce: {', '.join(sorted(missing))}")
                result = {name: output[name] for name in node.outputs}
            elif node.kind in SIMULATED_ACTIVITIES or node.kind == "if" and node.config.get("mode"):
                response = responses.get(location)
                declarations = activity_variables(graph, node)
                if response is None and (node.outputs or node.human_activity or node.kind == "if"):
                    raise MissingSimulationResponse(location, node.title or node.id, declarations)
                if ordinary_values:
                    response = convert(declarations, response or {}, f"{location}.response")
                result = normalize_activity_result(graph, node, response or {})
                if node.kind == "if":
                    decision = unwrap(result["decision"])
                    result = {}
            elif node.kind in PASS_THROUGH or node.kind == "if":
                result = {}
            else:
                raise ValueError(f"{location}: {node.kind} is unavailable in simulation")
            data.update(result)
            results[node.id] = result
            if explain and result:
                step["values"] = result
            key = next_step(graph, node, data, initial, results, decision, evidence=step if explain else None)
        return {}

    try:
        output = run(code, inputs, ())
        if pending:
            raise ValueError("The simulation did not reach the event at " + ", ".join(sorted(pending)))
    except MissingSimulationResponse as request:
        return {"status": "error", "output": None, "error": str(request), "steps": trace, "request": request.request}
    except SimulatedFailure as error:
        return {"status": "error", "output": None, "error": str(error), "error_code": error.code, "steps": trace}
    except ValueError as error:
        return {"status": "error", "output": None, "error": str(error), "steps": trace}
    return {"status": "success", "output": output, "error": None, "steps": trace}


def next_step(graph: Workflow, node: Node, data: dict[str, Any], inputs: dict[str, Any],
              results: dict[str, Any], decision: object, *, evidence: dict[str, Any] | None = None) -> str | None:
    if node.throws_link:
        return graph.link_targets()[node.id]
    flows = [flow for flow in graph.outgoing(node.id) if graph.node(flow.target).kind not in BOUNDARY_KINDS]
    tests: list[dict[str, Any]] = []
    route: dict[str, Any] = {"target": None, "title": None, "tests": tests}
    if evidence is not None:
        evidence["route"] = route
    if node.conditional_gateway is not None or node.is_activity and (
            node.default_flow is not None or any(flow.condition is not None for flow in flows)):
        plain = {name: unwrap(value) for name, value in data.items()}

        def observed(condition: str, matched: bool) -> None:
            names = {token.value for token in compile_xpath(condition).root_token.iter()
                if token.symbol == "$" and isinstance(token.value, str)}
            tests.append({"condition": condition, "matched": matched,
                "values": {name: plain[name] for name in sorted(names) if name in plain}})

        flows = conditional_flows(flows, node, plain, observed=observed if evidence is not None else None)
    elif node.kind == "if":
        workspace: dict[str, Any] = {"data": data, "input": inputs, "results": results, "decision": decision}
        if not node.config.get("mode"):
            workspace = input_workspace(node, workspace)
        chosen = None
        for flow in flows:
            if flow.condition is None:
                continue
            matched = bool(evaluate(flow.condition, workspace))
            if evidence is not None:
                tests.append({"condition": flow.condition, "matched": matched,
                    "values": expression_values(flow.condition, workspace)})
            if matched:
                chosen = flow
                break
        if chosen is None:
            chosen = next((flow for flow in flows if flow.condition is None), None)
        flows = [chosen] if chosen is not None else []
    if len(flows) > 1:
        raise ValueError(f"{node.id}: concurrent paths are unavailable in simulation")
    target = flows[0].target if flows else None
    if evidence is not None and target is not None:
        route.update(target=target, title=graph.node(target).title or target)
    return target


def expression_values(condition: str, workspace: dict[str, Any]) -> dict[str, Any]:
    values: dict[str, Any] = {}
    for item in ast.walk(parse_expression(condition)):
        if isinstance(item, ast.Name) and item.id == "decision":
            values[item.id] = workspace[item.id]
        if isinstance(item, (ast.Attribute, ast.Subscript)) and isinstance(item.value, ast.Name):
            root = item.value.id
            if root not in {"data", "input", "results"}:
                continue
            if isinstance(item, ast.Attribute):
                name = item.attr
            elif isinstance(item.slice, ast.Constant) and isinstance(item.slice.value, str):
                name = item.slice.value
            else:
                continue
            if name in workspace[root]:
                values[ast.unparse(item)] = workspace[root][name]
    return values
