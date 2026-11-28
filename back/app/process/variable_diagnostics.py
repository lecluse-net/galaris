"""Find paths that reach a typed variable read without a declared source."""

from collections import defaultdict, deque
from typing import Any

from .bpmn import BOUNDARY_KINDS, Node, Workflow, subprocess_entries


def missing_variable_diagnostics(graph: Workflow) -> list[dict[str, Any]]:
    if not graph.typed:
        return []
    nodes = {node.id: node for node in graph.nodes}
    successors: dict[str, list[str]] = defaultdict(list[str])
    predecessors: dict[str, set[str]] = defaultdict(set[str])
    links = graph.link_targets()
    for flow in graph.flows:
        if (flow.compensation_association or nodes[flow.target].kind in BOUNDARY_KINDS
                or nodes[flow.target].event_subprocess or flow.source in links):
            continue
        successors[flow.source].append(flow.target)
        predecessors[flow.target].add(flow.source)
    for source, target in links.items():
        successors[source].append(target)
        predecessors[target].add(source)

    starts = [node for node in graph.nodes if node.kind == "start"]
    entries = [node for node in starts if node.start_event is None] if starts else [
        nodes[key] for key in subprocess_entries(graph) if not nodes[key].instantiate]
    defaults = {variable.name for variable in graph.variables if variable.default is not None}
    consumers: dict[str, set[str]] = defaultdict(set[str])
    for node in graph.nodes:
        names = node.outputs if node.kind == "end" else node.inputs if node.kind != "start" and not node.direct_call else []
        for name in names:
            if name not in defaults:
                consumers[name].add(node.id)

    result: list[dict[str, Any]] = []
    for name, readers in consumers.items():
        # One witness per reader and variable. Once initialized, the value remains available.
        previous: dict[str, str | None] = {entry.id: None for entry in entries
            if name not in (graph.inputs if graph.io_specification is not None else entry.inputs if entry.kind == "start" else [])}
        pending = deque(previous)
        while pending:
            key = pending.popleft()
            node = nodes[key]
            # Synchronizing or embedded scopes can acquire values outside a single token's path.
            if node.body is not None or (len(predecessors[key]) > 1 and node.kind in {"parallel", "inclusive", "complex"}):
                continue
            if key in readers:
                path = _describe_path(node, nodes, previous)
                title = node.title or key
                result.append({"code": "variable_missing_on_path", "severity": "warning", "node": key, "body_path": [],
                    "title": title, "variable": name, "path": path,
                    "message": f"{title}: {name} may be missing along {' → '.join(path)}."})
            if name in node.outputs and node.kind not in {"start", "end"}:
                continue
            for successor in successors[key]:
                if successor not in previous:
                    previous[successor] = key
                    pending.append(successor)
    return result


def _describe_path(node: Node, nodes: dict[str, Node], previous: dict[str, str | None]) -> list[str]:
    keys = [node.id]
    while (parent := previous[keys[-1]]) is not None:
        keys.append(parent)
    labels = [nodes[key].title or key for key in reversed(keys)]
    return labels if len(labels) <= 18 else [*labels[:4], "…", *labels[-13:]]
