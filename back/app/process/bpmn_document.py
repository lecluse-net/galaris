"""Edit the selected process while retaining the surrounding BPMN document."""

from __future__ import annotations

import re
from collections.abc import Iterable, Iterator
from math import isfinite
from typing import TYPE_CHECKING
from xml.dom import XMLNS_NAMESPACE
from xml.dom.minidom import Document, Element, Text, parseString
from xml.etree import ElementTree as ET

from .bpmn import (BPMN, DC, DD, DI, GALARIS, XPATH, Flow, LinkDefinition, LinkReference, MultiInstanceComplexBehavior,
    MultiInstanceExpressionCardinality, MultipleEndCompensation, Node, Workflow, compile_bpmn, declared_process_execution, read_bpmn_xml,
    read_timer_config, select_bpmn_process, to_bpmn)
from .bpmn_event_data import read_schema_imports
from .bpmn_schema import validate_bpmn_schema
from .wait_events import BpmnEventReference, TimerSettings

if TYPE_CHECKING:
    from .models import BpmnSources


_NAME_START = (r"A-Z_a-z\u00C0-\u00D6\u00D8-\u00F6\u00F8-\u02FF\u0370-\u037D\u037F-\u1FFF"
    r"\u200C-\u200D\u2070-\u218F\u2C00-\u2FEF\u3001-\uD7FF\uF900-\uFDCF\uFDF0-\uFFFD\U00010000-\U000EFFFF")
XML_NCNAME = re.compile(rf"[{_NAME_START}][{_NAME_START}0-9.\-\u00B7\u0300-\u036F\u203F-\u2040]*")


def child_elements(parent: Element, namespace: str | None = None, name: str | None = None) -> list[Element]:
    return [child for child in parent.childNodes if isinstance(child, Element)
        and (namespace is None or child.namespaceURI == namespace) and (name is None or child.localName == name)]


def document_root(node: Document | Element) -> Element:
    document = node if isinstance(node, Document) else node.ownerDocument
    assert document is not None
    root = document.documentElement
    assert root is not None
    return root


def _select(root: Element, identity: str) -> Element:
    return next(process for process in child_elements(root, BPMN, "process") if process.getAttribute("id") == identity)


def _set_selection(root: Element, identity: str) -> None:
    prefix = "galaris"
    while root.getAttribute("xmlns:" + prefix) not in {"", GALARIS}:
        prefix += "_"
    root.setAttributeNS(XMLNS_NAMESPACE, "xmlns:" + prefix, GALARIS)
    root.setAttributeNS(GALARIS, prefix + ":processRef", identity)


def _selected_xml(xml: str, identity: str) -> str:
    document = parseString(xml)
    _set_selection(document_root(document), identity)
    return document.toxml()


def _validate_model_declarations(root: ET.Element) -> None:
    if "targetNamespace" not in root.attrib:
        raise ValueError("BPMN definitions require targetNamespace")
    identifiers: set[str] = set()
    namespaces = {BPMN, DI, DD, DC}
    for element in root.iter():
        identity = element.get("id")
        if identity is None or element.tag.partition("}")[0].removeprefix("{") not in namespaces:
            continue
        identity = identity.strip(" \t\r\n")
        if not XML_NCNAME.fullmatch(identity):
            raise ValueError(f"Invalid BPMN XML identifier: {identity!r}")
        if identity in identifiers:
            raise ValueError("BPMN XML identifiers must be globally unique")
        identifiers.add(identity)
    for process in root.findall(f"{{{BPMN}}}process"):
        raw_flag = process.get("isExecutable")
        if raw_flag is None:
            continue
        flag = raw_flag.strip(" \t\r\n")
        if flag not in {"false", "0", "true", "1"}:
            raise ValueError("BPMN isExecutable must be an XML boolean")
        if process.get("processType") == "Public" and flag in {"true", "1"}:
            raise ValueError("A public BPMN process cannot declare isExecutable=true")


def select_model_document(xml: str, requested: str | None = None, *, validate: bool = False) -> str:
    """Read a complete BPMN model, optionally selecting a process for later compilation."""
    root, _ = read_bpmn_xml(xml)
    if validate:
        _validate_model_declarations(root)
    marker = root.get(f"{{{GALARIS}}}processRef")
    if requested is None:
        if marker is not None:
            select_bpmn_process(root, marker)
        return xml
    select_bpmn_process(root, requested)
    return xml if marker == requested else _selected_xml(xml, requested)


def select_document_process(xml: str, requested: str | None = None, *, sources: BpmnSources | None = None) -> tuple[str, Workflow]:
    """Validate the submitted document and freeze the selected process identity."""
    root, _ = read_bpmn_xml(xml)
    selected = select_bpmn_process(root, requested)
    validate_bpmn_schema(xml, sources["location"] if sources is not None else "the document")
    if declared_process_execution(selected) is False:
        raise ValueError("A saved Process must be executable")
    identity = selected.get("id")
    graph = compile_bpmn(xml, process_ref=requested, sources=sources)
    marker = root.get(f"{{{GALARIS}}}processRef")
    if (marker is not None and marker == identity) or (requested is None and len(root.findall(f"{{{BPMN}}}process")) == 1):
        return xml, graph
    if not identity:
        raise ValueError("The selected BPMN process requires an identifier")
    return _selected_xml(xml, identity), graph


def local_reference(element: Element, attribute: str, target_namespace: str) -> str:
    value, namespace = qualified_reference(element, element.getAttribute(attribute))
    return value if namespace is None or namespace == target_namespace else ""


def qualified_reference(element: Element, reference: str) -> tuple[str, str | None]:
    prefix, separator, value = reference.strip().rpartition(":")
    if not separator:
        return value, None
    declaration = "xmlns:" + prefix
    current = element
    while True:
        if current.hasAttribute(declaration):
            return value, current.getAttribute(declaration)
        if not isinstance(current.parentNode, Element):
            return "", None
        current = current.parentNode


def namespace_qname(element: Element, identity: str, namespace: str, prefix: str) -> str:
    while qualified_reference(element, f"{prefix}:{identity}")[1] not in {None, namespace}:
        prefix += "_"
    if qualified_reference(element, f"{prefix}:{identity}")[1] is None:
        element.setAttributeNS(XMLNS_NAMESPACE, "xmlns:" + prefix, namespace)
    return f"{prefix}:{identity}"


def operation_reference(element: Element) -> BpmnEventReference | None:
    value = element.getAttribute("operationRef")
    if children := child_elements(element, BPMN, "operationRef"):
        element = children[0]
        value = "".join(child.data for child in element.childNodes if isinstance(child, Text)).strip()
    if not value:
        return None
    identity, namespace = qualified_reference(element, value)
    return BpmnEventReference(namespace=namespace or document_root(element).getAttribute("targetNamespace"), id=identity)


def diagram_bounds(shape: Element) -> tuple[float, float, float, float] | None:
    bounds = next(iter(child_elements(shape, DC, "Bounds")), None)
    if bounds is None:
        return None
    try:
        left, top, width, height = (float(bounds.getAttribute(name)) for name in ("x", "y", "width", "height"))
    except ValueError:
        return None
    right, bottom = left + width, top + height
    if right > left and bottom > top and all(map(isfinite, (left, top, right, bottom))):
        return left, top, right, bottom
    return None


def remove_with_ids(element: Element, deleted: set[str]) -> None:
    deleted.update(child.getAttribute("id") for child in (element, *element.getElementsByTagName("*"))
        if child.hasAttribute("id"))
    parent = element.parentNode
    assert isinstance(parent, Element)
    parent.removeChild(element)


def document_references(root: Element, identities: set[str], namespace: str, *, diagrams: bool = True) -> Iterator[tuple[str, Element]]:
    if not identities:
        return
    for element in root.getElementsByTagName("*"):
        if not diagrams and element.namespaceURI == DI:
            continue
        values = [attribute.value for attribute in element.attributes.values()
            if attribute.namespaceURI != XMLNS_NAMESPACE and (attribute.localName.endswith("Ref")
                or element.namespaceURI == BPMN and attribute.localName == "default"
                or element.namespaceURI == DI and attribute.localName in {"bpmnElement", "sourceElement", "targetElement"})]
        if element.localName.endswith("Ref") or (element.namespaceURI == BPMN and element.localName in {"source", "target", "incoming", "outgoing"}):
            values.append("".join(child.data for child in element.childNodes if isinstance(child, Text)))
        for value in values:
            identity, declared = qualified_reference(element, value)
            if identity in identities and declared in {None, namespace}:
                yield identity, element


def check_deleted_references(root: Element, deleted: set[str], namespace: str) -> None:
    for identity, element in document_references(root, deleted, namespace):
        owner = element
        while not owner.hasAttribute("id") and isinstance(owner.parentNode, Element):
            owner = owner.parentNode
        raise ValueError(f"BPMN element {identity} is still referenced by {owner.getAttribute('id') or element.localName}")


def _clone(document: Document, generated: Element, source: Element) -> Element:
    copy = document.importNode(source, deep=True)
    assert isinstance(copy, Element)
    for attribute in generated.attributes.values():
        if attribute.namespaceURI == XMLNS_NAMESPACE and not copy.hasAttribute(attribute.name):
            copy.setAttributeNS(XMLNS_NAMESPACE, attribute.name, attribute.value)
    return copy


def _contents(graph: Workflow) -> tuple[dict[str, Node], dict[str, Flow]]:
    nodes = {node.id: node for node in graph.nodes}
    flows = {flow.id: flow for flow in graph.flows}
    for node in graph.nodes:
        if node.body is not None:
            nested_nodes, nested_flows = _contents(node.body)
            nodes.update(nested_nodes)
            flows.update(nested_flows)
    return nodes, flows


def _projection(data: Workflow) -> object:
    return {
        "settings": data.model_dump(exclude={"nodes", "flows"}),
        "flows": [flow.model_dump(exclude={"waypoints"}) for flow in data.flows],
        "nodes": [(node.model_dump(exclude={"title", "x", "y", "diagram_width", "body"}), _projection(node.body) if node.body is not None else None)
            for node in data.nodes],
    }


def _completion_event_ids(nodes: Iterable[Node]) -> set[str]:
    return {rule.event_id for node in nodes if node.multi_instance is not None
        and isinstance(notification := node.multi_instance.notification, MultiInstanceComplexBehavior)
        for rule in notification.rules if rule.event_id is not None}


def _protect_references(root: Element, process: Element, deleted: set[str], namespace: str) -> None:
    if not deleted:
        return
    for definition in child_elements(root, BPMN):
        if definition is process:
            continue
        for element in [definition, *definition.getElementsByTagNameNS(BPMN, "*")]:
            for name in ("sourceRef", "targetRef", "attachedToRef", "processRef", "activityRef"):
                if (reference := local_reference(element, name, namespace)) in deleted:
                    raise ValueError(f"BPMN element {reference} is still referenced by {element.getAttribute('id') or element.localName}")
            owner = element.parentNode
            if element.localName == "eventDefinitionRef" or (
                    element.localName in {"source", "target"} and isinstance(owner, Element)
                    and owner.namespaceURI == BPMN and owner.localName == "linkEventDefinition"):
                value = "".join(node.data for node in element.childNodes if node.nodeType == node.TEXT_NODE)
                reference, ref_namespace = qualified_reference(element, value)
                if reference in deleted and ref_namespace in {None, namespace}:
                    raise ValueError(f"BPMN event definition {reference} is still referenced in the document")


def _replace_projection(document: Document, process: Element, generated: Element, replacement: Element, deleted: set[str],
                        *, retain_lanes: bool, retain_event_definitions: dict[str, str],
                        retain_task_operations: set[str]) -> None:
    previous_elements = {element.getAttribute("id"): element for element in process.getElementsByTagNameNS(BPMN, "*")
        if element.hasAttribute("id")}
    operations = {key: qualified_reference(old, old.getAttribute("operationRef"))
        for key in retain_task_operations if (old := previous_elements.get(key)) is not None and old.hasAttribute("operationRef")}
    extensions = child_elements(process, BPMN, "extensionElements")
    extension = extensions[0] if extensions else document.createElementNS(BPMN, "bpmn:extensionElements")
    previous_workflow = child_elements(extension, GALARIS, "workflow")
    for workflow in previous_workflow:
        extension.removeChild(workflow)
    subscriptions = child_elements(process, BPMN, "correlationSubscription")
    retained = set(subscriptions)
    if retain_lanes:
        retained.update(child_elements(process, BPMN, "laneSet"))
    for child in child_elements(process):
        if child.localName not in {"documentation", "extensionElements"} and child not in retained:
            process.removeChild(child)
    if not extensions:
        extension.setAttributeNS(XMLNS_NAMESPACE, "xmlns:bpmn", BPMN)
        first = next((child for child in child_elements(process) if child.localName != "documentation"), None)
        process.insertBefore(extension, first) if first is not None else process.appendChild(extension)
    for child in child_elements(replacement):
        if child.localName == "extensionElements":
            for setting in child_elements(child):
                extension.appendChild(_clone(document, generated, setting))
        elif not (retain_lanes and child.localName == "laneSet"):
            copy = _clone(document, generated, child)
            for element in [copy, *copy.getElementsByTagNameNS(BPMN, "*")]:
                old = previous_elements.get(element.getAttribute("id"))
                if old is None or old.localName != element.localName:
                    continue
                first = element.firstChild
                for note in child_elements(old, BPMN, "documentation"):
                    note_copy = note.cloneNode(deep=True)
                    assert isinstance(note_copy, Element)
                    element.insertBefore(note_copy, first)
                new_extensions = child_elements(element, BPMN, "extensionElements")
                old_extensions = child_elements(old, BPMN, "extensionElements")
                if new_extensions and old_extensions:
                    for annotation in child_elements(old_extensions[0]):
                        if annotation.namespaceURI != GALARIS:
                            annotation_copy = annotation.cloneNode(deep=True)
                            assert isinstance(annotation_copy, Element)
                            new_extensions[0].appendChild(annotation_copy)
                for declaration in old.attributes.values():
                    if declaration.namespaceURI == XMLNS_NAMESPACE and not element.hasAttribute(declaration.name):
                        element.setAttributeNS(XMLNS_NAMESPACE, declaration.name, declaration.value)
                if binding := operations.get(element.getAttribute("id")):
                    operation, namespace = binding
                    if namespace is not None:
                        operation = namespace_qname(element, operation, namespace, "operation")
                    element.setAttribute("operationRef", operation)
                if definition_tag := retain_event_definitions.get(element.getAttribute("id")):
                    current_definition = next(child for child in child_elements(element, BPMN)
                        if child.localName in {definition_tag, "eventDefinitionRef"})
                    original_definition = next(child for child in child_elements(old, BPMN)
                        if child.localName in {definition_tag, "eventDefinitionRef"})
                    definition_copy = original_definition.cloneNode(deep=True)
                    assert isinstance(definition_copy, Element)
                    if definition_tag == "linkEventDefinition" and definition_copy.localName == definition_tag:
                        definition_copy.setAttribute("name", current_definition.getAttribute("name"))
                    element.replaceChild(definition_copy, current_definition)
            before = (next(iter(child_elements(process, BPMN, "laneSet")), None)
                if child.localName in {"ioSpecification", "property"} else None)
            if before is None and subscriptions:
                before = subscriptions[0]
            process.insertBefore(copy, before)
    if retain_lanes:
        for lane_set in child_elements(process, BPMN, "laneSet"):
            for reference in lane_set.getElementsByTagNameNS(BPMN, "flowNodeRef"):
                text = "".join(node.data for node in reference.childNodes if node.nodeType == node.TEXT_NODE).strip()
                if text.rsplit(":", 1)[-1] in deleted and reference.parentNode is not None:
                    reference.parentNode.removeChild(reference)


def _update_diagrams(document: Document, root: Element, generated: Element, identity: str,
                     previous: Workflow, graph: Workflow, deleted: set[str]) -> None:
    old_nodes, old_flows = _contents(previous)
    nodes, flows = _contents(graph)
    namespace = root.getAttribute("targetNamespace")
    planes = list(root.getElementsByTagNameNS(DI, "BPMNPlane"))
    planes.sort(key=lambda plane: local_reference(plane, "bpmnElement", namespace) != identity)
    diagram = child_elements(generated, DI, "BPMNDiagram")[0]
    generated_plane = child_elements(diagram, DI, "BPMNPlane")[0]
    generated_shapes = {element.getAttribute("bpmnElement"): element for element in child_elements(generated_plane, DI, "BPMNShape")}
    generated_edges = {element.getAttribute("bpmnElement"): element for element in child_elements(generated_plane, DI, "BPMNEdge")}
    represented: set[str] = set()
    routed: set[str] = set()

    def mark_layout(element: Element, custom: bool) -> None:
        if custom:
            element.setAttributeNS(GALARIS, namespace_qname(element, "editorLayout", GALARIS, "galaris"), "true")
        elif element.hasAttributeNS(GALARIS, "editorLayout"):
            element.removeAttributeNS(GALARIS, "editorLayout")

    for plane in planes:
        moved: dict[str, tuple[float, float]] = {}
        for element in child_elements(plane, DI):
            reference = local_reference(element, "bpmnElement", namespace)
            if reference in deleted:
                plane.removeChild(element)
            elif reference in nodes and reference not in represented and element.localName == "BPMNShape":
                represented.add(reference)
                if (bounds := child_elements(element, DC, "Bounds")) and reference in old_nodes:
                    node, old = nodes[reference], old_nodes[reference]
                    if (node.x, node.y) != (old.x, old.y):
                        moved[reference] = (node.x - old.x, node.y - old.y)
                        bounds[0].setAttribute("x", str(node.x))
                        bounds[0].setAttribute("y", str(node.y))
                    if node.diagram_width != old.diagram_width and (shape := generated_shapes.get(reference)) is not None:
                        replacement = child_elements(shape, DC, "Bounds")[0]
                        bounds[0].setAttribute("width", replacement.getAttribute("width"))
                        mark_layout(element, node.diagram_width is not None)
        for element in child_elements(plane, DI, "BPMNEdge"):
            reference = local_reference(element, "bpmnElement", namespace)
            points = child_elements(element, DD, "waypoint")
            if reference in old_flows and reference in flows and len(points) >= 2:
                flow, old = flows[reference], old_flows[reference]
                if (flow.source, flow.target) != (old.source, old.target):
                    plane.removeChild(element)
                elif reference not in routed and flow.waypoints != old.waypoints and (edge := generated_edges.get(reference)) is not None:
                    label = next(iter(child_elements(element, DI, "BPMNLabel")), None)
                    for point in points:
                        element.removeChild(point)
                    waypoint_name = namespace_qname(element, "waypoint", DD, "di")
                    for point in child_elements(edge, DD, "waypoint"):
                        replacement = document.createElementNS(DD, waypoint_name)
                        replacement.setAttribute("x", point.getAttribute("x"))
                        replacement.setAttribute("y", point.getAttribute("y"))
                        element.insertBefore(replacement, label)
                    mark_layout(element, flow.waypoints is not None)
                else:
                    for point, endpoint in ((points[0], flow.source), (points[-1], flow.target)):
                        if endpoint in moved:
                            dx, dy = moved[endpoint]
                            point.setAttribute("x", str(float(point.getAttribute("x")) + dx))
                            point.setAttribute("y", str(float(point.getAttribute("y")) + dy))
                routed.add(reference)
    existing = {(local_reference(element, "bpmnElement", namespace), element.localName)
        for plane in planes for element in child_elements(plane, DI)}
    additions = [element for element in child_elements(generated_plane, DI)
        if (element.getAttribute("bpmnElement"), element.localName) not in existing]
    if not additions:
        return
    primary = next((plane for plane in planes if local_reference(plane, "bpmnElement", namespace) == identity), None)
    if primary is None:
        created = _clone(document, generated, diagram)
        primary = child_elements(created, DI, "BPMNPlane")[0]
        primary.setAttribute("bpmnElement", identity)
        for element in child_elements(primary, DI):
            primary.removeChild(element)
        relationship = next(iter(child_elements(root, BPMN, "relationship")), None)
        root.insertBefore(created, relationship) if relationship is not None else root.appendChild(created)
    for element in additions:
        primary.appendChild(_clone(document, generated, element))


def edit_document_graph(xml: str, graph: Workflow, code: str, *, sources: BpmnSources | None = None) -> str:
    root, references = read_bpmn_xml(xml)
    task_tags = {f"{{{BPMN}}}{name}" for name in ("globalTask", "globalManualTask", "globalUserTask",
        "globalScriptTask", "globalBusinessRuleTask")}
    global_tasks = {element.attrib["id"] for element in root if element.tag in task_tags and "id" in element.attrib}
    replaceable_roots = {f"{{{BPMN}}}{name}" for name in ("process", "itemDefinition", "message")} | {f"{{{DI}}}BPMNDiagram"}
    messages = {element.attrib["id"]: element.get("name") for element in root.findall(f"{{{BPMN}}}message")
        if "id" in element.attrib}
    signals = {element.attrib["id"]: element.get("name") for element in root.findall(f"{{{BPMN}}}signal")
        if "id" in element.attrib}
    has_link_definitions = next(root.iter(f"{{{BPMN}}}linkEventDefinition"), None) is not None
    retained_timer_events: dict[str, TimerSettings] = {}
    for element in root.findall(f"{{{BPMN}}}timerEventDefinition"):
        if (identity := element.get("id")) is not None:
            try:
                retained_timer_events[identity] = TimerSettings.model_validate(read_timer_config(element, references,
                    root.get("expressionLanguage", XPATH), preserve_duration=True))
            except ValueError:
                continue  # Unused definitions can contain modeling-only expressions.
    has_subscriptions = next(root.iter(f"{{{BPMN}}}correlationSubscription"), None) is not None
    previous = compile_bpmn(xml, sources=sources) if messages else None
    has_message_references = previous is not None and any(node.message is not None for node in _contents(previous)[0].values())
    if root.get(f"{{{GALARIS}}}processRef") is None and len(root.findall(f"{{{BPMN}}}process")) == 1 and not any(
            child.tag not in replaceable_roots for child in root
        ) and not (has_message_references or has_link_definitions or has_subscriptions or graph.io_specification
                or any(node.call_data is not None for node in _contents(graph)[0].values())):
        return to_bpmn(graph, code, target_namespace=root.get("targetNamespace"))
    identity = select_bpmn_process(root).get("id")
    if not identity:
        raise ValueError("The selected BPMN process requires an identifier")
    previous = previous or compile_bpmn(xml, sources=sources)
    if previous.model_dump() == graph.model_dump():
        return xml
    old_nodes, old_flows = _contents(previous)
    nodes, flows = _contents(graph)
    deleted = (old_nodes.keys() | old_flows.keys()) - (nodes.keys() | flows.keys())
    reserved = {element.attrib["id"] for element in root.iter() if "id" in element.attrib}
    if spec := previous.io_specification:
        reserved.difference_update(spec.xml_ids)
    retained_links: dict[LinkReference, LinkDefinition] = {}
    previous_inline_links: set[str] = set()
    for node in old_nodes.values():
        if node.body is not None:
            reserved.difference_update(prop.binding.ref for prop in node.body.local_properties)
        if call := node.call_data:
            reserved.difference_update(call.xml_ids)
            reserved.difference_update(entry.binding.ref for entry in call.scope_variables)
        if node.human_performer is not None:
            reserved.difference_update(node.human_performer.xml_ids)
        if node.complex_gateway is not None and (activation := node.complex_gateway.activation) is not None and activation.expression_ref is not None:
            reserved.discard(activation.expression_ref)
        if node.completion_signal is not None and node.completion_signal.id is not None:
            reserved.discard(node.completion_signal.id)
        if node.escalation_event is not None and node.escalation_event.id is not None:
            reserved.discard(node.escalation_event.id)
        if node.compensation_event is not None and node.compensation_event.id is not None:
            reserved.discard(node.compensation_event.id)
        if node.cancel_event is not None and node.cancel_event.id is not None:
            reserved.discard(node.cancel_event.id)
        if node.multi_instance is not None:
            reserved.difference_update(node.multi_instance.xml_ids)
            if isinstance(node.multi_instance, MultiInstanceExpressionCardinality):
                reserved.difference_update(prop.binding.ref for prop in node.multi_instance.properties)
            if isinstance(node.multi_instance.notification, MultiInstanceComplexBehavior):
                reserved.difference_update(prop.binding.ref for prop in node.multi_instance.notification.properties)
        if binding := node.event_data:
            reserved.difference_update(binding.xml_ids)
        for result in [*node.multiple_results, *node.multiple_triggers]:
            if result.definition_id is not None:
                reserved.discard(result.definition_id)
            if result.data is not None:
                reserved.difference_update(result.data.xml_ids)
        if (link := node.link_definition) is not None and (reference := link.reference) is not None:
            if link.shared:
                retained_links[reference] = link
            else:
                assert isinstance(reference, str)
                reserved.discard(reference)
                previous_inline_links.add(reference)
    inline_links = {link.id for node in nodes.values() if (link := node.link_definition) is not None
        and link.id is not None and not link.shared}
    removed_links = previous_inline_links - inline_links
    document = parseString(xml)
    source_root = document_root(document)
    process = _select(source_root, identity)
    removed_events = _completion_event_ids(old_nodes.values()) - _completion_event_ids(nodes.values())
    _protect_references(source_root, process, deleted | removed_links | removed_events, source_root.getAttribute("targetNamespace"))
    namespace = source_root.getAttribute("targetNamespace")
    escalation_events: dict[str, BpmnEventReference | None] = {}
    compensation_events = {event.reference.id: event for node in old_nodes.values()
        for event in (node.compensation_event, *(result.compensation for result in node.multiple_results
            if isinstance(result, MultipleEndCompensation)))
        if event is not None and event.reference is not None and event.reference.namespace == namespace}
    for element in child_elements(source_root, BPMN, "escalationEventDefinition"):
        if key := element.getAttribute("id"):
            ref, declared_namespace = qualified_reference(element, element.getAttribute("escalationRef"))
            escalation_events[key] = BpmnEventReference(namespace=declared_namespace or namespace, id=ref) if ref else None
    generated = document_root(parseString(to_bpmn(graph, code, reserved_ids=reserved, target_namespace=namespace,
        retained_messages=messages, retained_links=retained_links, retained_global_tasks=global_tasks,
        retained_compensation_events=compensation_events, retained_timer_events=retained_timer_events,
        retained_cancel_events={element.getAttribute("id") for element in child_elements(source_root, BPMN, "cancelEventDefinition")},
        retained_terminate_events={element.getAttribute("id") for element in child_elements(source_root, BPMN, "terminateEventDefinition")},
        retained_signal_events={key: (namespace, signal) if (signal := local_reference(element, "signalRef", namespace)) else None
            for element in child_elements(source_root, BPMN, "signalEventDefinition")
            if (key := element.getAttribute("id")) and (not element.hasAttribute("signalRef")
                or local_reference(element, "signalRef", namespace))},
        retained_message_events={key: (parts[1] or namespace, parts[0], operation_reference(element))
            for element in child_elements(source_root, BPMN, "messageEventDefinition")
            if (key := element.getAttribute("id")) and (parts := qualified_reference(element, element.getAttribute("messageRef")))[0]},
        retained_errors={key: (element.getAttribute("errorCode"), element.getAttribute("name") if element.hasAttribute("name") else None,
                local_reference(element, "structureRef", namespace) or None)
            for element in child_elements(source_root, BPMN, "error")
            if (key := element.getAttribute("id")) and element.hasAttribute("errorCode")},
        retained_error_events={key: (namespace, error)
            for element in child_elements(source_root, BPMN, "errorEventDefinition")
            if (key := element.getAttribute("id")) and (error := local_reference(element, "errorRef", namespace))},
        retained_escalations={key: (element.getAttribute("escalationCode") if element.hasAttribute("escalationCode") else None,
                element.getAttribute("name") if element.hasAttribute("name") else None, local_reference(element, "structureRef", namespace) or None)
            for element in child_elements(source_root, BPMN, "escalation") if (key := element.getAttribute("id"))},
        retained_escalation_events=escalation_events,
        retained_signals={key: (signals[key], local_reference(element, "structureRef", namespace) or None)
            for element in child_elements(source_root, BPMN, "signal") if (key := element.getAttribute("id")) in signals},
        retained_schema_imports=read_schema_imports(root, f"{{{BPMN}}}"),
        retained_items={item.getAttribute("id"): (*qualified_reference(item, item.getAttribute("structureRef")),
                item.getAttribute("isCollection").strip() in {"true", "1"})
            for item in child_elements(source_root, BPMN, "itemDefinition")},
        retained_message_items={message.getAttribute("id"): local_reference(message, "itemRef", namespace)
            for message in child_elements(source_root, BPMN, "message")})))
    if _projection(previous) == _projection(graph):
        for element in process.getElementsByTagNameNS(BPMN, "*"):
            key = element.getAttribute("id")
            if key in nodes and nodes[key].title != old_nodes[key].title:
                element.setAttribute("name", nodes[key].title)
    else:
        retain_event_definitions = {key: "messageEventDefinition" for key, node in nodes.items() if node.message_event
            and node.message is not None and key in old_nodes
            and old_nodes[key].message_event and (old_message := old_nodes[key].message) is not None
            and old_message.reference == node.message.reference}
        retain_task_operations = {key for key, node in nodes.items()
            if node.kind in {"send_task", "receive_task"} and node.message is not None and key in old_nodes
            and old_nodes[key].kind == node.kind and (old_message := old_nodes[key].message) is not None
            and old_message.reference == node.message.reference}
        for key, node in nodes.items():
            old_node = old_nodes.get(key)
            if node.signal is not None and old_node is not None and old_node.signal == node.signal:
                retain_event_definitions[key] = "signalEventDefinition"
            if ((link := node.link_definition) is not None and (node.link_event is not None or not link.shared)
                    and old_node is not None and (old_link := old_node.link_definition) is not None
                    and (old_node.link_event is not None or not old_link.shared)
                    and old_link.model_copy(update={"name": link.name}) == link):
                retain_event_definitions[key] = "linkEventDefinition"
        _replace_projection(document, process, generated, child_elements(generated, BPMN, "process")[0], deleted,
            retain_lanes=not previous.actors, retain_event_definitions=retain_event_definitions,
            retain_task_operations=retain_task_operations)
        before = next((child for child in child_elements(source_root)
            if child.namespaceURI == DI or child.localName == "relationship"), None)
        after_imports = next((child for child in child_elements(source_root)
            if child.namespaceURI != BPMN or child.localName != "import"), None)
        for element in child_elements(generated, BPMN):
            if element.localName != "process":
                copy = _clone(document, generated, element)
                source_root.insertBefore(copy, after_imports if element.localName == "import" else before)
    _update_diagrams(document, source_root, generated, identity, previous, graph, deleted)
    return document.toxml()
