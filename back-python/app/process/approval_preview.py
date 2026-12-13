"""Project a proposed process for review without saving it or running a step."""

import json
from collections.abc import Callable
from typing import cast

from pydantic import JsonValue

from .bpmn import Workflow, compile_bpmn, validate_graph

_MAX_SOURCE_SIZE = 250_000
_MAX_ELEMENTS = 300


def project_creation_diagram(
    arguments: dict[str, object], redact_label: Callable[[str], str],
) -> dict[str, JsonValue] | None:
    source, xml, reference = (arguments.get(key) for key in ("graph", "xml", "process_ref"))
    try:
        if isinstance(source, dict) and xml is None and reference is None:
            if len(json.dumps(source)) > _MAX_SOURCE_SIZE:
                return None
            graph = validate_graph(Workflow.model_validate(source))
        elif isinstance(xml, str) and source is None and (reference is None or isinstance(reference, str)):
            if len(xml) > _MAX_SOURCE_SIZE:
                return None
            graph = compile_bpmn(xml, process_ref=reference)
        else:
            return None
        remaining = _MAX_ELEMENTS

        def diagram(workflow: Workflow) -> dict[str, JsonValue]:
            nonlocal remaining
            remaining -= len(workflow.nodes) + len(workflow.flows)
            if remaining < 0:
                raise ValueError("Process preview exceeds its element budget")
            nodes: list[JsonValue] = []
            flows: list[JsonValue] = []
            flow_ids = {flow.id for flow in workflow.flows}
            for node in workflow.nodes:
                layout_config: dict[str, JsonValue] = {}
                if isinstance(cases := node.config.get("case_when"), list):
                    branches: list[JsonValue] = [
                        key for key in cast(list[object], cases) if isinstance(key, str) and key in flow_ids
                    ]
                    layout_config["case_when"] = branches[:len(flow_ids)]
                if node.kind == "if" and node.config.get("mode"):
                    layout_config["mode"] = True  # Preserve true/false captions without the decision rule.
                view: dict[str, JsonValue] = {
                    "id": node.id, "kind": node.kind, "title": redact_label(node.title)[:255], "config": layout_config,
                    "x": node.x if abs(node.x) <= 25_000 else 0,
                    "y": node.y if abs(node.y) <= 25_000 else 0,
                    "body": diagram(node.body) if node.body is not None else None,
                }
                for key in ("diagram_width", "default_flow", "start_event", "end_event", "event_subprocess",
                            "is_for_compensation", "start_interrupting", "cancel_activity", "parallel_multiple",
                            "instantiate", "parallel_event_gateway"):
                    value = getattr(node, key)
                    if value is not None:
                        view[key] = value
                for key in ("exclusive_gateway", "inclusive_gateway", "complex_gateway"):
                    if (gateway := getattr(node, key)) is not None:
                        view[key] = gateway.model_dump(mode="json", include={"marker_visible", "default_flow"}, exclude_none=True)
                nodes.append(view)
            for flow in workflow.flows:
                route: dict[str, JsonValue] = {"id": flow.id, "source": flow.source, "target": flow.target,
                    # Preserve a conditional path without showing its executable expression.
                    "condition": flow.condition if flow.condition in {None, "true", "false"} else "…",
                    "compensation_association": flow.compensation_association}
                if flow.foreach_branch is not None:
                    route["foreach_branch"] = flow.foreach_branch
                if flow.loop_return is not None:
                    route["loop_return"] = flow.loop_return.model_dump(mode="json")
                if flow.waypoints is not None and all(abs(point.x) <= 25_000 and abs(point.y) <= 25_000 for point in flow.waypoints):
                    route["waypoints"] = [point.model_dump(mode="json") for point in flow.waypoints]
                flows.append(route)
            return {"schema_version": workflow.schema_version, "token_semantics": workflow.token_semantics,
                    "nodes": nodes, "flows": flows}

        return diagram(graph)
    except (ValueError, RecursionError):
        return None
