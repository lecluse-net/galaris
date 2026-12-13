"""Semantic checks for Sequence Flow connections and routing in BPMN models."""

from __future__ import annotations

from collections import Counter, defaultdict
from collections.abc import Callable, Iterator
from typing import TYPE_CHECKING, Literal
from xml.dom.minidom import Element, Text, parseString

from .bpmn import BPMN, DI
from .bpmn_document import child_elements, diagram_bounds, document_root, local_reference, qualified_reference
from .bpmn_imports import BpmnImports

if TYPE_CHECKING:
    from .models import BpmnSources


_SUBPROCESSES = {"subProcess", "transaction", "adHocSubProcess"}
_EVENTS = {"startEvent", "endEvent", "boundaryEvent", "intermediateCatchEvent", "intermediateThrowEvent", "implicitThrowEvent"}
_GATEWAYS = {"exclusiveGateway", "inclusiveGateway", "parallelGateway", "complexGateway", "eventBasedGateway"}
_ACTIVITIES = _SUBPROCESSES | {"task", "businessRuleTask", "manualTask", "receiveTask", "scriptTask",
    "sendTask", "serviceTask", "userTask", "callActivity"}
_PROCESS_NODES = _EVENTS | _GATEWAYS | _ACTIVITIES
_CONDITION_FORBIDDEN = {"startEvent": "a Start Event", "parallelGateway": "a Parallel Gateway", "eventBasedGateway": "an Event-Based Gateway"}
_TRUE = {"true", "1"}
_LINK_CATCH = "intermediateCatchEvent"
_LINK_THROW = "intermediateThrowEvent"

_Rectangle = tuple[float, float, float, float]
_Issue = tuple[str, int, str, str, str, str]
_Direction = Literal["source", "target"]


def _touches_border(event: _Rectangle, subprocess: _Rectangle) -> bool:
    left, top, right, bottom = subprocess
    x, y, x_end, y_end = event
    return ((x <= left <= x_end or x <= right <= x_end) and y <= bottom and y_end >= top
        or (y <= top <= y_end or y <= bottom <= y_end) and x <= right and x_end >= left)


def _depicted_ports(root: Element, nodes: dict[str, Element], namespace: str) -> dict[str, bool]:
    ports: dict[str, bool] = {}
    for plane in root.getElementsByTagNameNS(DI, "BPMNPlane"):
        shapes: dict[str, list[Element]] = defaultdict(list[Element])
        for shape in child_elements(plane, DI, "BPMNShape"):
            shapes[local_reference(shape, "bpmnElement", namespace)].append(shape)
        for identity, representations in shapes.items():
            node = nodes.get(identity)
            if node is None or node.localName not in {"startEvent", "endEvent"} or not isinstance(node.parentNode, Element):
                continue
            parent = node.parentNode
            if parent.localName not in _SUBPROCESSES:
                continue
            containers = shapes.get(parent.getAttribute("id").strip())
            if not containers or ports.get(identity):
                continue
            expanded = [bounds for shape in containers if shape.getAttribute("isExpanded").strip() in _TRUE
                and (bounds := diagram_bounds(shape)) is not None]
            ports[identity] = any(_touches_border(bounds, container)
                for shape in representations if (bounds := diagram_bounds(shape)) is not None for container in expanded)
    return ports


def _endpoint_issue(endpoint: Element | None, scope: Element, direction: _Direction, ports: dict[str, bool]) -> str | None:
    if endpoint is None:
        return f"the {direction} must reference a local Flow Node"
    kind = endpoint.localName
    if endpoint.getAttribute("triggeredByEvent").strip() in _TRUE:
        return "an Event Sub-Process cannot be connected by a Sequence Flow"
    if endpoint.getAttribute("isForCompensation").strip() in _TRUE:
        return "a Compensation Activity cannot be connected by a Sequence Flow"
    parent = endpoint.parentNode
    if parent is not scope:
        port_kind = "endEvent" if direction == "source" else "startEvent"
        if (kind == port_kind and isinstance(parent, Element) and parent.localName in _SUBPROCESSES
                and parent.parentNode is scope and parent.getAttribute("triggeredByEvent").strip() not in _TRUE
                and parent.getAttribute("isForCompensation").strip() not in _TRUE):
            return None if ports.get(endpoint.getAttribute("id").strip(), True) else (
                f"the {direction} Event must touch the boundary of its expanded Sub-Process")
        return f"the {direction} must belong to the same Process or Sub-Process as the flow"
    if direction == "source" and kind == "endEvent":
        return "an End Event cannot be the source"
    if direction == "target" and kind in {"startEvent", "boundaryEvent"}:
        return "a Start Event or Boundary Event cannot be the target"
    return None


def _condition_issue(flow: Element, source: Element, outgoing: int) -> str | None:
    if next(iter(child_elements(flow, BPMN, "conditionExpression")), None) is None:
        return None
    kind = source.localName
    if label := _CONDITION_FORBIDDEN.get(kind):
        return f"{label} cannot have a conditional outgoing Sequence Flow"
    if (kind in _ACTIVITIES and outgoing < 2
            and (not flow.hasAttribute("id") or source.getAttribute("default").strip() != flow.getAttribute("id").strip())):
        return "a conditional Activity output requires another outgoing Sequence Flow"
    return None


def _reference_text(element: Element) -> str:
    return "".join(part.data for part in element.childNodes if isinstance(part, Text)).strip()


def _link_resolver(root: Element, events: set[Element], bundle: BpmnImports | None) -> Callable[[Element], Element | None]:
    namespace = root.getAttribute("targetNamespace")
    declarations = {definition.getAttribute("id").strip(): definition
        for definition in root.getElementsByTagNameNS(BPMN, "linkEventDefinition")
        if definition.hasAttribute("id") and (definition.parentNode is root or definition.parentNode in events)}

    def resolve(reference: Element) -> Element | None:
        identity, declared_namespace = qualified_reference(reference, _reference_text(reference))
        if bundle is None:
            return declarations.get(identity) if declared_namespace in {None, namespace} else None
        target = bundle.resolve(reference, identity, declared_namespace)
        return target if target is not None and target.localName == "linkEventDefinition" else None

    return resolve


def _link_definitions(events: list[Element], resolve: Callable[[Element], Element | None]) -> dict[Element, list[Element]]:
    result: dict[Element, list[Element]] = {}
    for event in events:
        definitions = child_elements(event, BPMN, "linkEventDefinition")
        definitions.extend(definition for reference in child_elements(event, BPMN, "eventDefinitionRef")
            if (definition := resolve(reference)) is not None)
        if definitions:
            result[event] = definitions
    return result


def _link_issues(scope_index: int, scope: Element, links: dict[Element, list[Element]], resolve: Callable[[Element], Element | None],
                 incoming: set[Element], outgoing: set[Element]) -> Iterator[tuple[_Issue, str]]:
    groups: dict[str, list[tuple[Element, Element]]] = defaultdict(list[tuple[Element, Element]])
    scope_id = scope.getAttribute("id").strip()

    def report(event: Element, definition: Element, issue: str) -> tuple[_Issue, str]:
        identity = event.getAttribute("id").strip()
        name = definition.getAttribute("name")
        return (scope_id, 0 if scope_id else scope_index, identity, name, definition.getAttribute("id"), issue), (
            f"BPMN Link Event {identity or '(unnamed)'}: {issue}")

    for event, definitions in links.items():
        for definition in definitions:
            name = definition.getAttribute("name")
            if event.localName not in {_LINK_THROW, _LINK_CATCH}:
                yield report(event, definition, "a Link is only allowed on an intermediate catch or throw event in normal flow")
            elif not name.strip():
                yield report(event, definition, "a Link requires a name")
            else:
                groups[name].append((event, definition))

    for members in groups.values():
        catches = {event for event, _ in members if event.localName == _LINK_CATCH}
        catch_definitions = {definition for event, definition in members if event.localName == _LINK_CATCH}
        throw_definitions = {definition for event, definition in members if event.localName == _LINK_THROW}
        for event, definition in members:
            throwing = event.localName == _LINK_THROW
            if throwing and (event not in incoming or event in outgoing):
                yield report(event, definition, "a throwing Link requires incoming Sequence Flow only")
            elif not throwing and (event in incoming or event not in outgoing):
                yield report(event, definition, "a catching Link requires outgoing Sequence Flow only")
            if len(catches) > 1 and not throwing:
                yield report(event, definition, "a named Link must have a unique catching event in its process scope")
            if not catch_definitions or not throw_definitions:
                yield report(event, definition, "a named Link needs a matching throw and catch in the same process scope")
            allowed = catch_definitions if throwing else throw_definitions
            seen: set[Element] = set()
            for reference in child_elements(definition, BPMN):
                if reference.localName not in {"source", "target"}:
                    continue
                target = resolve(reference)
                if target is None or target not in allowed or target in seen:
                    yield report(event, definition, f"the {reference.localName} reference {_reference_text(reference)!r} "
                        "must identify a matching Link definition once in the same process scope")
                if target is not None:
                    seen.add(target)


def read_scope_links(scope: Element, incoming: set[Element], outgoing: set[Element], *,
                     bundle: BpmnImports | None = None) -> dict[Element, list[Element]]:
    """Resolve and validate Link definitions used by one flow scope."""
    events = [event for event in child_elements(scope, BPMN) if event.localName in _EVENTS]
    resolve = _link_resolver(document_root(scope), set(events), bundle)
    links = _link_definitions(events, resolve)
    problem = next(_link_issues(0, scope, links, resolve, incoming, outgoing), None)
    if problem is not None:
        raise ValueError(problem[1])
    return links


def _issues(root: Element, bundle: BpmnImports | None) -> Iterator[tuple[_Issue, str]]:
    namespace = root.getAttribute("targetNamespace")
    scopes = child_elements(root, BPMN, "process")
    nodes: dict[str, Element] = {}
    flows: list[tuple[int, Element, Element]] = []
    default_nodes: list[tuple[int, Element, Element]] = []
    events: dict[int, list[Element]] = defaultdict(list[Element])
    for index, scope in enumerate(scopes):
        for child in child_elements(scope, BPMN):
            if child.localName == "sequenceFlow":
                flows.append((index, scope, child))
            elif child.localName in _PROCESS_NODES:
                if child.localName in _SUBPROCESSES:
                    scopes.append(child)
                if identity := child.getAttribute("id"):
                    nodes[identity.strip()] = child
                if child.hasAttribute("default"):
                    default_nodes.append((index, scope, child))
                if child.localName in _EVENTS:
                    events[index].append(child)
    ports = _depicted_ports(root, nodes, namespace)
    connected: list[tuple[int, Element, Element, Element]] = []
    outgoing: dict[Element, list[Element]] = defaultdict(list[Element])
    incoming: set[Element] = set()
    directions: tuple[_Direction, ...] = ("source", "target")
    for scope_index, scope, flow in flows:
        identity = flow.getAttribute("id")
        scope_id = scope.getAttribute("id").strip()
        source = flow.getAttribute("sourceRef").strip()
        target = flow.getAttribute("targetRef").strip()
        source_node = nodes.get(local_reference(flow, "sourceRef", namespace))
        target_node = nodes.get(local_reference(flow, "targetRef", namespace))
        valid = True
        for direction, endpoint in zip(directions, (source_node, target_node), strict=True):
            if issue := _endpoint_issue(endpoint, scope, direction, ports):
                valid = False
                label = identity or f"{source} → {target}"
                key = (scope_id, 0 if scope_id else scope_index, identity, source, target, issue)
                yield key, f"BPMN Sequence Flow {label}: {issue}"
        if valid and source_node is not None and target_node is not None:
            outgoing[source_node].append(flow)
            incoming.add(target_node)
            connected.append((scope_index, scope, flow, source_node))

    for scope_index, scope, node in default_nodes:
        reference = node.getAttribute("default").strip()
        if reference and any(flow.getAttribute("id").strip() == reference for flow in outgoing.get(node, ())):
            continue
        scope_id = scope.getAttribute("id").strip()
        identity = node.getAttribute("id").strip()
        issue = "the default must identify an outgoing Sequence Flow of this node"
        kind = "Activity" if node.localName in _ACTIVITIES else "Gateway"
        yield (scope_id, 0 if scope_id else scope_index, identity, reference, "", issue), (
            f"BPMN {kind} {identity or '(unnamed)'}: {issue} ({reference})")

    for scope_index, scope, flow, source_node in connected:
        issue = _condition_issue(flow, source_node, len(outgoing[source_node]))
        if issue is not None:
            identity = flow.getAttribute("id").strip()
            scope_id = scope.getAttribute("id").strip()
            source = flow.getAttribute("sourceRef").strip()
            target = flow.getAttribute("targetRef").strip()
            yield (scope_id, 0 if scope_id else scope_index, identity, source, target, issue), (
                f"BPMN Sequence Flow {identity or f'{source} → {target}'}: {issue}")

    resolve = _link_resolver(root, {event for members in events.values() for event in members}, bundle)
    with_outgoing = set(outgoing)
    for scope_index, members in events.items():
        yield from _link_issues(scope_index, scopes[scope_index], _link_definitions(members, resolve),
            resolve, incoming, with_outgoing)


def validate_sequence_flows(root: Element, previous_xml: str | None = None, *, bundle: BpmnImports | None = None,
                            previous_sources: BpmnSources | None = None) -> None:
    """Reject new violations while keeping historical diagrams repairable."""
    issues = list(_issues(root, bundle))
    if not issues:
        return
    previous: Counter[_Issue] = Counter()
    if previous_xml is not None:
        previous_root = document_root(parseString(previous_xml))
        previous_bundle = (BpmnImports(previous_root, previous_xml, previous_sources["imports"], previous_sources["location"])
            if previous_sources is not None else None)
        previous.update(key for key, _ in _issues(previous_root, previous_bundle))
    for key, message in issues:
        if previous[key] == 0:
            raise ValueError(message)
        previous[key] -= 1
