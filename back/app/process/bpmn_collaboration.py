"""Model collaboration participants and message flows in the saved BPMN document."""

from __future__ import annotations

from collections.abc import Callable, Iterator
from functools import cache
from graphlib import CycleError, TopologicalSorter
from typing import Annotated, Literal
from xml.dom.minidom import Element, Text, parseString

from pydantic import AliasChoices, BaseModel, ConfigDict, Field, ValidationError

from .bpmn import BPMN, DC, DD, DI, GALARIS, XPATH, declared_process_execution, read_bpmn_xml, select_bpmn_process
from .bpmn_conversations import (COLLABORATION_KINDS, CONVERSATION_KINDS, ConversationAssociation, ConversationLink,
    ConversationLinkEdit, ConversationNode, ConversationNodeEdit, conversation_children, conversation_descendants,
    conversation_errors, read_conversation_associations, read_conversation_links, read_conversation_node, replace_conversation_refs)
from .bpmn_document import (XML_NCNAME, check_deleted_references, child_elements, diagram_bounds, document_root,
                            local_reference, operation_reference, qualified_reference, remove_with_ids)
from .bpmn_event_data import EVENT_TYPES, XSD, EventStructure
from .bpmn_imports import BpmnImports
from .bpmn_xpath import compile_xpath
from .models import BpmnSources
from .wait_events import BpmnEventReference, MessageReference


_ACTIVITIES = frozenset({"task", "businessRuleTask", "manualTask", "receiveTask", "scriptTask", "sendTask",
    "serviceTask", "userTask", "callActivity", "subProcess", "transaction", "adHocSubProcess"})
_SENDING_EVENTS = frozenset({"intermediateThrowEvent", "endEvent"})
_RECEIVING_EVENTS = frozenset({"startEvent", "intermediateCatchEvent", "boundaryEvent"})
_MESSAGE_RECEIVERS = _RECEIVING_EVENTS | {"receiveTask"}
_SINGLE_MESSAGE_FLOW_EVENTS = (_SENDING_EVENTS | _RECEIVING_EVENTS) - {"startEvent"}
_COLLABORATION_BASE = frozenset({"documentation", "extensionElements"})
_ARTIFACTS = frozenset({"association", "group", "textAnnotation"})
_Ref = Annotated[str, Field(min_length=1, max_length=2048)]
_Label = Annotated[str, Field(max_length=1000)]


class NamedElement(BaseModel):
    model_config = ConfigDict(extra="forbid")
    id: str
    name: str | None = None


class Participant(NamedElement):
    process_ref: str | None = None


class MessageFlow(NamedElement):
    source_ref: str
    target_ref: str
    message_ref: str | None = None


class Collaboration(NamedElement):
    kind: Literal["collaboration", "globalConversation"] = "collaboration"
    participants: list[Participant]
    message_flows: list[MessageFlow]
    conversation_nodes: list[ConversationNode]
    conversation_links: list[ConversationLink]
    conversation_associations: list[ConversationAssociation]


class CorrelationReference(BaseModel):
    id: str
    namespace: str | None


class CorrelationExpression(BaseModel):
    text: str
    language: str


class CorrelationRetrieval(BaseModel):
    message_ref: CorrelationReference
    message_path: CorrelationExpression | None


class CorrelationProperty(BaseModel):
    id: str | None
    name: str | None
    type_ref: CorrelationReference | None
    retrievals: list[CorrelationRetrieval]


class CorrelationKey(BaseModel):
    id: str | None
    name: str | None
    owner_ref: str | None
    property_refs: list[CorrelationReference]


class CorrelationBinding(BaseModel):
    property_ref: CorrelationReference
    data_path: CorrelationExpression | None


class CorrelationSubscription(BaseModel):
    id: str | None
    process_ref: str | None
    key_ref: CorrelationReference
    bindings: list[CorrelationBinding]


class CorrelationCatalogue(BaseModel):
    properties: list[CorrelationProperty]
    keys: list[CorrelationKey]
    subscriptions: list[CorrelationSubscription]


class CorrelationField(BaseModel):
    message_path: str
    data_path: str | None = None
    sender_data_path: str | None = Field(default=None, exclude=True)
    structure: EventStructure | None = None


class RouteCorrelationKey(BaseModel):
    id: str
    fields: list[CorrelationField]


class CollaborationDocument(BaseModel):
    revision: int
    processes: list[NamedElement]
    messages: list[NamedElement]
    collaborations: list[Collaboration]
    correlation: CorrelationCatalogue


class ParticipantEdit(Participant):
    id: _Ref
    name: _Label | None = None
    process_ref: _Ref | None = None


class MessageFlowEdit(MessageFlow):
    id: _Ref
    name: _Label | None = None
    source_ref: _Ref
    target_ref: _Ref
    message_ref: _Ref | None = None


class CollaborationEdit(BaseModel):
    model_config = ConfigDict(extra="forbid")
    expected_revision: int = Field(ge=1)
    kind: Literal["collaboration", "globalConversation"] | None = None
    name: _Label | None = None
    participants: list[ParticipantEdit] = Field(default_factory=list[ParticipantEdit], max_length=1000)
    message_flows: list[MessageFlowEdit] = Field(default_factory=list[MessageFlowEdit], max_length=1000)
    conversation_nodes: list[ConversationNodeEdit] = Field(default_factory=list[ConversationNodeEdit], max_length=1000)
    conversation_links: list[ConversationLinkEdit] = Field(default_factory=list[ConversationLinkEdit], max_length=1000)
    remove_participants: list[_Ref] = Field(default_factory=list[str], max_length=1000)
    remove_message_flows: list[_Ref] = Field(default_factory=list[str], max_length=1000)
    remove_conversation_nodes: list[_Ref] = Field(default_factory=list[str], max_length=1000)
    remove_conversation_links: list[_Ref] = Field(default_factory=list[str], max_length=1000)


class ParticipantReference(BaseModel):
    model_config = ConfigDict(extra="forbid")
    namespace: _Ref
    collaboration: _Ref
    id: _Ref


class MessageRoute(BaseModel):
    collaboration: str
    flow: str
    source_process: str
    source_node: str
    target_process: str
    target_node: str
    waiting_targets: tuple[str, ...] = Field(default=(), exclude_if=lambda value: not value)
    message_ref: MessageReference
    operation_ref: BpmnEventReference | None = Field(default=None, exclude_if=lambda value: value is None)
    source_operation_ref: BpmnEventReference | None = Field(default=None, exclude_if=lambda value: value is None)
    collaboration_namespace: str | None = Field(default=None, exclude_if=lambda value: value is None)
    source_namespace: str | None = Field(default=None, exclude_if=lambda value: value is None)
    target_namespace: str | None = Field(default=None, exclude_if=lambda value: value is None)
    source_pool: ParticipantReference | None = Field(default=None, exclude_if=lambda value: value is None)
    target_pool: ParticipantReference | None = Field(default=None, exclude_if=lambda value: value is None)
    target_requires_participant: bool = Field(default=False, exclude_if=lambda value: not value)
    instantiates: bool = Field(default=False, exclude_if=lambda value: not value)
    parallel_gateway: str | None = Field(default=None, exclude_if=lambda value: value is None)
    start_conversation: str | None = Field(default=None, exclude_if=lambda value: value is None)
    start_conversation_keys: list[str] = Field(default_factory=list[str], exclude_if=lambda value: not value)
    scope_message: bool = Field(default=False, exclude_if=lambda value: not value)
    correlation_keys: list[RouteCorrelationKey] = Field(default_factory=lambda: list[RouteCorrelationKey](),
        validation_alias=AliasChoices("correlation_keys", "context_keys"), exclude_if=lambda value: not value)
    payload_contract: tuple[str, str | None, bool] | None = Field(default=None, exclude_if=lambda value: value is None)

    @property
    def definition_namespace(self) -> str:
        return self.collaboration_namespace or self.message_ref.namespace


def _attribute(element: Element, attribute: str) -> str | None:
    return element.getAttribute(attribute) if element.hasAttribute(attribute) else None


def _text(element: Element) -> str:
    return "".join(child.data for child in element.childNodes if isinstance(child, Text))


def _correlation_reference(element: Element, value: str, namespace: str | None) -> CorrelationReference:
    identity, declared = qualified_reference(element, value)
    return CorrelationReference(id=identity, namespace=declared if ":" in value else namespace)


def _correlation_expression(element: Element, tag: str, default_language: str) -> CorrelationExpression | None:
    expression = next(iter(child_elements(element, BPMN, tag)), None)
    if expression is None:
        return None
    return CorrelationExpression(text=_text(expression), language=_attribute(expression, "language") or default_language)


def read_correlation(root: Element) -> CorrelationCatalogue:
    namespace = _attribute(root, "targetNamespace")
    language = _attribute(root, "expressionLanguage") or XPATH
    properties = [CorrelationProperty(id=_attribute(element, "id"), name=_attribute(element, "name"),
        type_ref=_correlation_reference(element, datatype, None) if (datatype := _attribute(element, "type")) else None,
        retrievals=[CorrelationRetrieval(
            message_ref=_correlation_reference(retrieval, retrieval.getAttribute("messageRef"), namespace),
            message_path=_correlation_expression(retrieval, "messagePath", language))
            for retrieval in child_elements(element, BPMN, "correlationPropertyRetrievalExpression")])
        for element in child_elements(root, BPMN, "correlationProperty")]
    keys = [CorrelationKey(id=_attribute(element, "id"), name=_attribute(element, "name"),
        owner_ref=_attribute(parent, "id") if isinstance(parent := element.parentNode, Element) else None,
        property_refs=[_correlation_reference(reference, _text(reference), namespace)
            for reference in child_elements(element, BPMN, "correlationPropertyRef")])
        for element in root.getElementsByTagNameNS(BPMN, "correlationKey")]
    subscriptions = [CorrelationSubscription(id=_attribute(element, "id"), process_ref=_attribute(process, "id"),
        key_ref=_correlation_reference(element, element.getAttribute("correlationKeyRef"), namespace),
        bindings=[CorrelationBinding(property_ref=_correlation_reference(binding, binding.getAttribute("correlationPropertyRef"), namespace),
            data_path=_correlation_expression(binding, "dataPath", language))
            for binding in child_elements(element, BPMN, "correlationPropertyBinding")])
        for process in child_elements(root, BPMN, "process") for element in child_elements(process, BPMN, "correlationSubscription")]
    return CorrelationCatalogue(properties=properties, keys=keys, subscriptions=subscriptions)


def _named(element: Element) -> NamedElement:
    return NamedElement(id=element.getAttribute("id"), name=_attribute(element, "name"))


def _collaboration(element: Element) -> Collaboration:
    return Collaboration(id=element.getAttribute("id"), name=_attribute(element, "name"),
        kind="globalConversation" if element.localName == "globalConversation" else "collaboration",
        participants=[Participant(id=participant.getAttribute("id"), name=_attribute(participant, "name"),
            process_ref=_attribute(participant, "processRef"))
            for participant in child_elements(element, BPMN, "participant")],
        message_flows=[MessageFlow(id=flow.getAttribute("id"), name=_attribute(flow, "name"),
            source_ref=flow.getAttribute("sourceRef"), target_ref=flow.getAttribute("targetRef"),
            message_ref=_attribute(flow, "messageRef")) for flow in child_elements(element, BPMN, "messageFlow")],
        conversation_nodes=[read_conversation_node(node) for node in conversation_children(element)],
        conversation_links=read_conversation_links(element), conversation_associations=read_conversation_associations(element))


def _collaborations(root: Element) -> list[Element]:
    return [element for element in child_elements(root, BPMN) if element.localName in COLLABORATION_KINDS]


def require_launch_participant(xml: str, selection: ParticipantReference, sources: BpmnSources | None) -> None:
    tree, _ = read_bpmn_xml(xml)
    selected_id = select_bpmn_process(tree).get("id")
    root = document_root(parseString(xml))
    namespace = root.getAttribute("targetNamespace")
    bundle = BpmnImports(root, xml, sources["imports"], sources["location"]) if sources is not None and sources["imports"] else None
    elements = {element.getAttribute("id"): element for element in root.getElementsByTagNameNS(BPMN, "*")
        if element.hasAttribute("id")}

    def resolve(owner: Element, identity: str, declared: str | None) -> Element | None:
        if bundle is not None:
            return bundle.resolve(owner, identity, declared)
        return elements.get(identity) if declared in {None, namespace} else None

    selected = elements.get(selected_id or "")
    participant = resolve(root, selection.id, selection.namespace)
    if (selected is None or participant is None or participant.localName != "participant"
        or not isinstance(owner := participant.parentNode, Element) or owner.localName not in COLLABORATION_KINDS
        or owner.getAttribute("id") != selection.collaboration
        or resolve(participant, *qualified_reference(participant, participant.getAttribute("processRef"))) is not selected):
        raise ValueError("The selected BPMN participant does not represent this process in the collaboration")
    if (reference := selected.getAttribute("definitionalCollaborationRef")) and resolve(
            selected, *qualified_reference(selected, reference)) is not owner:
        raise ValueError("The selected BPMN participant is outside the process's defining Collaboration")


def read_collaborations(xml: str, revision: int) -> CollaborationDocument:
    read_bpmn_xml(xml)
    root = document_root(parseString(xml))
    return CollaborationDocument(revision=revision,
        processes=[_named(element) for element in child_elements(root, BPMN, "process")],
        messages=[_named(element) for element in child_elements(root, BPMN, "message")],
        collaborations=[_collaboration(element) for element in _collaborations(root)],
        correlation=read_correlation(root))


def _element(parent: Element, elements: dict[str, Element], identity: str, kind: str) -> Element:
    existing = elements.get(identity)
    if existing is not None:
        if existing.parentNode is not parent or existing.namespaceURI != BPMN or existing.localName != kind:
            raise ValueError(f"BPMN identifier is already used: {identity}")
        return existing
    if not XML_NCNAME.fullmatch(identity):
        raise ValueError(f"Invalid BPMN identifier: {identity}")
    document = parent.ownerDocument
    assert document is not None
    tag = f"{parent.prefix}:{kind}" if parent.prefix else kind
    created = document.createElementNS(BPMN, tag)
    created.setAttribute("id", identity)
    if kind in COLLABORATION_KINDS:
        before = next((child for child in child_elements(parent) if child.namespaceURI == DI
            or child.namespaceURI == BPMN and child.localName == "relationship"), None)
    elif kind == "conversationLink" or parent.localName == "subConversation":
        before = None
    else:
        preceding = _COLLABORATION_BASE | {"participant"}
        if kind != "participant":
            preceding |= {"messageFlow"}
        if kind in CONVERSATION_KINDS:
            preceding |= _ARTIFACTS | CONVERSATION_KINDS
        before = next((child for child in child_elements(parent, BPMN) if child.localName not in preceding), None)
    parent.insertBefore(created, before)
    elements[identity] = created
    return created


def _write(element: Element, attribute: str, value: str | None) -> bool:
    if _attribute(element, attribute) == value:
        return False
    if value is None:
        element.removeAttribute(attribute)
    else:
        element.setAttribute(attribute, value)
    return True


def _check_reference(element: Element, attribute: str, choices: set[str], namespace: str,
                     imported_namespaces: set[str]) -> None:
    value = _attribute(element, attribute)
    if value is None:
        return
    parts = value.strip().split(":")
    if len(parts) <= 2 and all(XML_NCNAME.fullmatch(part) for part in parts):
        local, declared = qualified_reference(element, value)
        if declared in {None, namespace} and local in choices:
            return
        if declared in imported_namespaces:
            return
    raise ValueError(f"Unknown BPMN {attribute}: {value}")


def _edit_conversation_nodes(collaboration: Element, elements: dict[str, Element],
                             changes: list[ConversationNodeEdit]) -> bool:
    scope = set(conversation_descendants(collaboration))
    requests = {change.id: change for change in changes}
    dependencies: dict[str, set[str]] = {
        change.id: {parent} if (parent := change.parent_ref) is not None and parent in requests else set()
        for change in changes
    }
    try:
        order = list(TopologicalSorter(dependencies).static_order())
    except CycleError as error:
        raise ValueError("BPMN conversations cannot contain each other") from error
    changed = False
    for identity in order:
        change = requests[identity]
        existing = elements.get(identity)
        if existing is not None and existing not in scope:
            raise ValueError(f"BPMN identifier is already used: {identity}")
        parent = elements.get(change.parent_ref) if change.parent_ref is not None else collaboration
        if "parent_ref" not in change.model_fields_set and existing is not None:
            parent = existing.parentNode
        if not isinstance(parent, Element) or (
            parent is not collaboration and (parent not in scope or parent.localName != "subConversation")
        ):
            raise ValueError(f"Unknown BPMN parent Sub-Conversation: {change.parent_ref}")
        kind = change.kind or (existing.localName if existing is not None else "conversation")
        node = _element(parent, elements, identity, kind)
        scope.add(node)
        changed |= existing is None
        if "name" in change.model_fields_set:
            changed |= _write(node, "name", change.name)
        if "called_collaboration_ref" in change.model_fields_set:
            changed |= _write(node, "calledCollaborationRef", change.called_collaboration_ref)
        if change.participant_refs is not None:
            changed |= replace_conversation_refs(node, "participantRef", change.participant_refs)
        if change.message_flow_refs is not None:
            changed |= replace_conversation_refs(node, "messageFlowRef", change.message_flow_refs)
    return changed


def _pools(collaboration: Element, namespace: str) -> dict[str, str]:
    return {participant.getAttribute("id"): local_reference(participant, "processRef", namespace)
        for participant in child_elements(collaboration, BPMN, "participant")}


def _bpmn_import_namespaces(root: Element) -> set[str]:
    return {element.getAttribute("namespace").strip() for element in child_elements(root, BPMN, "import")
        if element.getAttribute("importType").strip() == BPMN}


def _containing_process_element(element: Element) -> Element | None:
    current = element.parentNode
    while isinstance(current, Element):
        if current.namespaceURI == BPMN and current.localName == "process":
            return current
        current = current.parentNode
    return None


def _containing_process(element: Element) -> str | None:
    process = _containing_process_element(element)
    return (process.getAttribute("id") or None) if process is not None else None


def _is_completion_throw(element: Element) -> bool:
    parent = element.parentNode
    return (element.namespaceURI == BPMN and element.localName == "event" and isinstance(parent, Element)
        and parent.namespaceURI == BPMN and parent.localName == "complexBehaviorDefinition")


def _endpoint_pools(endpoint: Element | None, pools: dict[str, str]) -> set[str]:
    if endpoint is None:
        return set()
    identity = endpoint.getAttribute("id")
    if identity in pools:
        return {identity}
    process = _containing_process(endpoint)
    return {participant for participant, reference in pools.items() if reference and reference == process}


def _boundaryless_process(planes: list[Element], elements: dict[str, Element], pools: dict[str, str],
                          namespace: str) -> str | None:
    # The main pool may be drawn without a boundary (BPMN 2.0.2 §9.3).
    # Some interchange files omit its Participant as well as its diagram shape.
    if not pools:
        return None
    represented = set(pools.values())
    candidates: set[str] = set()
    for plane in planes:
        shapes = [(local_reference(shape, "bpmnElement", namespace), bounds)
            for shape in child_elements(plane, DI, "BPMNShape") if (bounds := diagram_bounds(shape)) is not None]
        pool_shapes = {identity: bounds for identity, bounds in shapes if identity in pools}
        if pool_shapes.keys() != pools.keys():
            continue
        inside: set[str] = set()
        outside: set[str] = set()
        for identity, (left, top, right, bottom) in shapes:
            element = elements.get(identity)
            process = _containing_process(element) if element is not None else None
            if not process or process in represented:
                continue
            x, y = left / 2 + right / 2, top / 2 + bottom / 2
            if any(l <= x <= r and t <= y <= b for l, t, r, b in pool_shapes.values()):
                inside.add(process)
            else:
                outside.add(process)
        candidates.update(outside - inside)
    return next(iter(candidates)) if len(candidates) == 1 else None


def _payload_contract(elements: dict[str, Element], message: MessageReference, root: Element,
                      bundle: BpmnImports | None) -> tuple[str, str | None, bool] | None:
    declaration = bundle.resolve(root, message.id, message.namespace) if bundle is not None else elements.get(message.id)
    if declaration is None or declaration.localName != "message":
        return None
    item = (bundle.resolve(declaration, *qualified_reference(declaration, declaration.getAttribute("itemRef"))) if bundle is not None
        else elements.get(local_reference(declaration, "itemRef", message.namespace)))
    if item is None or item.localName != "itemDefinition":
        return None
    name, namespace = qualified_reference(item, item.getAttribute("structureRef"))
    collection = item.getAttribute("isCollection").strip() in {"true", "1"}
    return (name, namespace, collection) if collection or name and namespace != XSD else None


def correlation_keys_for_flow(collaboration: Element, flow: str, namespace: str) -> list[Element]:
    keys: list[Element] = []
    for key in collaboration.getElementsByTagNameNS(BPMN, "correlationKey"):
        owner = key.parentNode
        if owner is collaboration or isinstance(owner, Element) and any(
            qualified_reference(reference, _text(reference)) in {(flow, namespace), (flow, None)}
            for reference in owner.getElementsByTagNameNS(BPMN, "messageFlowRef")
        ):
            keys.append(key)
    return keys


def _message_start_conversations(collaboration: Element, namespace: str,
                                 recipient: Callable[[Element], tuple[Element, Element] | None]
                                 ) -> dict[tuple[Element, str], list[Element]]:
    conversations: dict[tuple[Element, str], list[Element]] = {}
    flows = {flow.getAttribute("id"): flow for flow in child_elements(collaboration, BPMN, "messageFlow")}
    for node in conversation_descendants(collaboration):
        if not node.getAttribute("id") or not child_elements(node, BPMN, "correlationKey"):
            continue
        by_pool: dict[Element, dict[str, str]] = {}
        for reference in child_elements(node, BPMN, "messageFlowRef"):
            identity, declared = qualified_reference(reference, _text(reference))
            if declared not in {None, namespace} or (flow := flows.get(identity)) is None:
                continue
            address = recipient(flow)
            if address is None:
                continue
            pool, target = address
            if (target.localName == "startEvent" and isinstance(parent := target.parentNode, Element)
                    and parent.namespaceURI == BPMN and parent.localName == "process"):
                by_pool.setdefault(pool, {})[identity] = target.getAttribute("id")
        for pool, starts in by_pool.items():
            if len(set(starts.values())) > 1:
                for identity in starts:
                    conversations.setdefault((pool, identity), []).append(node)
    return conversations


def _correlation_bindings(catalogue: CorrelationCatalogue, key: CorrelationKey, reference: CorrelationReference,
                          process: str, error: ValueError) -> dict[str, CorrelationExpression]:
    subscriptions = [item for item in catalogue.subscriptions if item.process_ref == process and item.key_ref == reference]
    if not subscriptions:
        return {}
    if len(subscriptions) != 1 or len(subscriptions[0].bindings) != len(key.property_refs):
        raise error
    paths: dict[str, CorrelationExpression] = {}
    for binding in subscriptions[0].bindings:
        if (binding.property_ref not in key.property_refs or binding.property_ref.id in paths
                or binding.data_path is None):
            raise error
        paths[binding.property_ref.id] = binding.data_path
    return paths


def _route_keys(catalogue: CorrelationCatalogue, keys: list[Element], route: MessageRoute, *,
                sender: CorrelationCatalogue | None, receiver: CorrelationCatalogue) -> list[RouteCorrelationKey]:
    message = CorrelationReference(id=route.message_ref.id, namespace=route.message_ref.namespace)
    contracts: list[RouteCorrelationKey] = []
    error = ValueError(f"{route.flow}: BPMN CorrelationKey delivery requires complete local XPath definitions")
    properties = {item.id: item for item in catalogue.properties}
    key_models = {item.id: item for item in catalogue.keys}
    for element in keys:
        identity = element.getAttribute("id")
        key = key_models.get(identity)
        if (key is None or not key.property_refs
                or len({prop.id for prop in key.property_refs}) != len(key.property_refs)):
            raise error
        reference = CorrelationReference(id=identity, namespace=route.definition_namespace)
        target = _correlation_bindings(receiver, key, reference, route.target_process, error)
        source = _correlation_bindings(sender, key, reference, route.source_process, error) if sender is not None else {}
        fields: list[CorrelationField] = []
        for reference in key.property_refs:
            prop = properties.get(reference.id)
            if prop is None or reference.namespace != route.definition_namespace:
                raise error
            if prop.type_ref is not None and (prop.type_ref.namespace != XSD or prop.type_ref.id not in EVENT_TYPES):
                raise error
            retrievals = [item.message_path for item in prop.retrievals if item.message_ref == message]
            if len(retrievals) > 1:
                raise error
            if not retrievals:
                continue  # This Message may identify the Conversation using a different complete key.
            retrieval, path, sender_path = retrievals[0], target.get(reference.id), source.get(reference.id)
            expressions = [item for item in (retrieval, path, sender_path) if item is not None]
            if retrieval is None or any(item.language != XPATH or not item.text.strip() for item in expressions):
                raise error
            try:
                for item in expressions:
                    compile_xpath(item.text.strip())
            except ValueError as syntax_error:
                raise ValueError(f"{route.flow}: {syntax_error}") from syntax_error
            fields.append(CorrelationField.model_validate({"message_path": retrieval.text.strip(),
                "data_path": path.text.strip() if path is not None else None,
                "sender_data_path": sender_path.text.strip() if sender_path is not None else None,
                "structure": prop.type_ref.id if prop.type_ref is not None else None}))
        contracts.append(RouteCorrelationKey(id=identity, fields=fields if len(fields) == len(key.property_refs) else []))
    if not any(key.fields for key in contracts):
        raise error
    return contracts


def _instantiating_gateway_targets(process: Element, namespace: str) -> dict[str, str | None]:
    gateways = {element.getAttribute("id"): element.getAttribute("eventGatewayType")
        for element in child_elements(process, BPMN, "eventBasedGateway")
        if element.getAttribute("instantiate").strip() in {"true", "1"}}
    if not gateways:
        return {}
    return {local_reference(flow, "targetRef", namespace): predecessor if gateways[predecessor] == "Parallel" else None
        for flow in child_elements(process, BPMN, "sequenceFlow")
        if (predecessor := local_reference(flow, "sourceRef", namespace)) in gateways}


def _message_scope_target(target: Element) -> bool:
    return target.localName == "boundaryEvent" or (
        target.localName == "startEvent" and isinstance(parent := target.parentNode, Element)
        and parent.namespaceURI == BPMN and parent.localName == "subProcess"
        and parent.getAttribute("triggeredByEvent") in {"true", "1"})


def _instantiates_by_message(target: Element, gateways: dict[str, str | None]) -> bool:
    return (target.localName == "startEvent" and not _message_scope_target(target)
        or target.localName == "receiveTask" and target.getAttribute("instantiate").strip() in {"true", "1"}
        or target.getAttribute("id") in gateways)


def message_routes(xml: str, source_node: str, message_ref: MessageReference, *, receiving: bool = False,
                   starting: bool = False, sources: BpmnSources | None = None, source_namespace: str | None = None,
                   source_pool: ParticipantReference | None = None, collaboration_scope: tuple[str, str] | None = None,
                   end_operation: BpmnEventReference | Literal["infer"] | None = "infer",
                   ) -> list[MessageRoute]:
    tree, _ = read_bpmn_xml(xml)
    process = select_bpmn_process(tree)
    if starting and declared_process_execution(process) is False:
        return []
    namespace = tree.get("targetNamespace")
    if not namespace or (namespace != message_ref.namespace and sources is None):
        return []
    root = document_root(parseString(xml))
    bundle = BpmnImports(root, xml, sources["imports"], sources["location"]) if sources is not None and sources["imports"] else None
    if namespace != message_ref.namespace:
        declaration = bundle.resolve(root, message_ref.id, message_ref.namespace) if bundle is not None else None
        if declaration is None or declaration.localName != "message":
            return []
    elements = {element.getAttribute("id"): element for element in root.getElementsByTagNameNS(BPMN, "*")
        if element.hasAttribute("id")}
    selected = elements.get(process.get("id", ""))
    if selected is None:
        return []
    payload_contract = _payload_contract(elements, message_ref, root, bundle)
    sender_namespace = source_namespace or namespace
    if receiving and bundle is not None:
        source = bundle.resolve(root, source_node, sender_namespace)
    else:
        source = elements.get(source_node) if sender_namespace == namespace else None
    if source is None or (source_process := _containing_process_element(source)) is None:
        return []
    if not receiving and source_process is not selected:
        return []
    multiple_throw = source.localName in _SENDING_EVENTS and sum(child.localName == "eventDefinitionRef"
        or child.localName.endswith("EventDefinition") for child in child_elements(source, BPMN)) > 1
    throw_label = "Multiple End Event" if source.localName == "endEvent" else "Intermediate Multiple Throw Event"
    definitions = tuple(_message_event_definitions(source, elements, bundle)) if multiple_throw else ()
    declared_messages = tuple(message for definition in definitions if (message := _declared_message(definition)) is not None)

    def declared_operations(reference: MessageReference) -> tuple[BpmnEventReference | None, ...]:
        return tuple(dict.fromkeys(operation_reference(definition) for definition in definitions
            if _same_message_reference(definition, reference)))

    operations = declared_operations(message_ref)
    if multiple_throw:
        if not operations or end_operation != "infer" and end_operation not in operations:
            return []
        if end_operation == "infer" and len(operations) > 1:
            raise ValueError(f"{source_node}: a {throw_label} requires the BPMN Operation for a repeated Message")
        source_operation = next(iter(operations), None) if end_operation == "infer" else end_operation
    else:
        source_operation = _message_operation(source, message_ref, elements, bundle)

    def resolve(owner: Element, attribute: str) -> Element | None:
        identity, declared = qualified_reference(owner, owner.getAttribute(attribute))
        if bundle is not None:
            return bundle.resolve(owner, identity, declared)
        return elements.get(identity) if declared in {None, namespace} else None

    required_collaborations: set[Element] = set()
    for participant in (source_process, selected) if receiving else (source_process,):
        if participant.hasAttribute("definitionalCollaborationRef"):
            collaboration = resolve(participant, "definitionalCollaborationRef")
            if collaboration is None or collaboration.localName not in COLLABORATION_KINDS:
                raise ValueError(f"{participant.getAttribute('id')}: unknown BPMN defining Collaboration")
            required_collaborations.add(collaboration)

    @cache
    def gateway_targets(target: Element) -> dict[str, str | None]:
        return _instantiating_gateway_targets(target, document_root(target).getAttribute("targetNamespace"))

    @cache
    def correlation(document: Element) -> CorrelationCatalogue:
        return read_correlation(document)

    routes: list[MessageRoute] = []
    for model in bundle.roots.values() if bundle is not None else (root,):
        collaboration_namespace = model.getAttribute("targetNamespace")
        for collaboration in _collaborations(model):
            collaboration_key = collaboration.getAttribute("id")
            scope = (collaboration_namespace, collaboration_key)
            if collaboration_scope is not None and scope != collaboration_scope:
                continue
            if source_pool is not None and scope != (source_pool.namespace, source_pool.collaboration):
                continue
            if required_collaborations and required_collaborations != {collaboration}:
                continue
            participants = child_elements(collaboration, BPMN, "participant")
            pools = {participant: represented for participant in participants
                if (represented := resolve(participant, "processRef")) is not None}
            sender_pools = [pool for pool, represented in pools.items() if represented is source_process]
            if source_pool is not None:
                sender_pools = [pool for pool in sender_pools if pool.getAttribute("id") == source_pool.id]
            incoming: dict[Element, list[tuple[Element, Element]]] = {}
            matching: list[Element] = []
            for flow in child_elements(collaboration, BPMN, "messageFlow"):
                endpoint = resolve(flow, "sourceRef")
                target = resolve(flow, "targetRef")
                if endpoint is not None and target is not None and target.localName in _MESSAGE_RECEIVERS:
                    incoming.setdefault(target, []).append((flow, endpoint))
                if endpoint is source or (endpoint in sender_pools
                        and (not flow.hasAttribute("messageRef") or _same_message_reference(flow, message_ref))):
                    if multiple_throw:
                        reference = _declared_message(flow) if flow.hasAttribute("messageRef") else (
                            _message_from_source(target, elements, bundle) if target is not None else None)
                        if reference is None and target is not None and target in pools:
                            references = [candidate for receiver in pools[target].getElementsByTagNameNS(BPMN, "*")
                                if receiver.localName in _MESSAGE_RECEIVERS
                                and (candidate := _message_from_source(receiver, elements, bundle)) is not None
                                and candidate in declared_messages]
                            if references and all(candidate == references[0] for candidate in references):
                                reference = references[0]
                        if reference is None or reference not in declared_messages:
                            raise ValueError(f"{flow.getAttribute('id')}: a {throw_label} flow requires one of its declared Messages")
                        if reference != message_ref:
                            continue
                    matching.append(flow)
            if not matching:
                continue
            if len(sender_pools) != 1:
                raise ValueError(f"{source_node}: BPMN Message Flow requires an unambiguous sending participant")
            sender_pool = sender_pools[0]
            if source.localName == "endEvent" and not multiple_throw and len(matching) > 1:
                raise ValueError(f"{source_node}: multiple outgoing BPMN Message Flows require a Multiple End Event")

            def originating_pools(origin: Element | None, recipient: Element) -> set[Element]:
                if origin is None:
                    return set()
                if origin in participants:
                    return {origin} if origin is not recipient else set()
                represented = _containing_process_element(origin)
                return {pool for pool, process in pools.items() if process is represented and pool is not recipient}

            def pool_targets(pool: Element, flow: Element, reference: MessageReference,
                             senders: set[Element], operation: BpmnEventReference | None, *,
                             require_operation: bool = False) -> tuple[Element, ...]:
                process = pools[pool]
                candidates = tuple(event for event in process.getElementsByTagNameNS(BPMN, "*")
                    if event.localName in _MESSAGE_RECEIVERS and (event.localName != "receiveTask" or event.hasAttribute("messageRef"))
                    and _matches_message_definition(event, flow, elements, reference, bundle))

                def accepts_sender(event: Element) -> bool:
                    allowed: set[Element] = set()
                    for link, origin in incoming.get(event, []):
                        declared = (_declared_message(link) if link.hasAttribute("messageRef")
                            else _message_from_source(origin, elements, bundle))
                        if declared is None or declared == reference:
                            allowed.update(originating_pools(origin, pool))
                    return not allowed or not allowed.isdisjoint(senders)

                if senders and (require_operation or operation is not None or len(candidates) > 1 and any(
                    _instantiates_by_message(candidate, gateway_targets(process)) for candidate in candidates)):
                    candidates = tuple(event for event in candidates if accepts_sender(event))
                if require_operation or operation is not None:
                    candidates = tuple(event for event in candidates if _message_operation(event, reference, elements, bundle) == operation)
                return candidates

            def repeated_message_receiver_operation(flow: Element, target: Element | None, reference: MessageReference,
                                                    choices: tuple[BpmnEventReference | None, ...]) -> BpmnEventReference | None:
                if target is not None and target in pools:
                    eligible = [operation for operation in choices
                        if pool_targets(target, flow, reference, {sender_pool}, operation, require_operation=True)]
                elif target is not None and (operation := _message_operation(target, reference, elements, bundle)) in choices:
                    eligible = [operation]
                else:
                    eligible = []
                if len(eligible) != 1:
                    raise ValueError(f"{flow.getAttribute('id')}: a repeated BPMN Message requires a unique destination Operation")
                return eligible[0]

            def conversation_recipient(flow: Element) -> tuple[Element, Element] | None:
                target = resolve(flow, "targetRef")
                if target is None:
                    return None
                origin = resolve(flow, "sourceRef")
                if target in pools:
                    if flow.hasAttribute("messageRef"):
                        reference = _declared_message(flow)
                    else:
                        reference = _message_from_source(origin, elements, bundle) if origin is not None else None
                    if reference is None:
                        return None
                    senders = {sender_pool} if origin is source else originating_pools(origin, target)
                    choices = declared_operations(reference) if origin is source else ()
                    if len(choices) > 1:
                        operation = repeated_message_receiver_operation(flow, target, reference, choices)
                    else:
                        operation = _message_operation(origin, reference, elements, bundle) if origin is not None else None
                    endpoints = pool_targets(target, flow, reference, senders, operation, require_operation=len(choices) > 1)
                    return (target, endpoints[0]) if len(endpoints) == 1 else None
                process = _containing_process_element(target)
                opposite = origin if origin in pools else None
                if opposite is None and origin is not None and _containing_process_element(origin) is source_process:
                    opposite = sender_pool
                possible = [pool for pool, represented in pools.items() if represented is process and pool is not opposite]
                return (possible[0], target) if len(possible) == 1 else None

            conversations = _message_start_conversations(collaboration, collaboration_namespace, conversation_recipient)
            for flow in matching:
                flow_key = flow.getAttribute("id")
                target = resolve(flow, "targetRef")
                if len(operations) > 1 and repeated_message_receiver_operation(flow, target, message_ref, operations) != source_operation:
                    continue
                target_pool = target if target in pools else None
                target_process = (pools[target_pool] if target_pool is not None
                    else _containing_process_element(target) if target is not None else None)
                if receiving and target_process is not selected:
                    continue
                receiver_pools = [pool for pool, represented in pools.items() if represented is target_process]
                waiting_targets: tuple[str, ...] = ()
                if target_pool is not None and target_process is not None:
                    candidates = pool_targets(target_pool, flow, message_ref, {sender_pool}, source_operation,
                        require_operation=len(operations) > 1)
                    if not candidates:
                        raise ValueError(f"{flow_key}: the receiving pool has no matching BPMN Message endpoint")
                    if len(candidates) == 1:
                        target = candidates[0]
                    else:
                        gateways = gateway_targets(target_process)
                        if any(_instantiates_by_message(candidate, gateways) for candidate in candidates):
                            raise ValueError(f"{flow_key}: a receiving pool with a process start requires one matching BPMN Message endpoint")
                        ordered = sorted(candidates, key=lambda candidate: candidate.getAttribute("id"))
                        waiting_targets = tuple(candidate.getAttribute("id") for candidate in ordered)
                        target = ordered[0]
                else:
                    other_pools = [pool for pool in receiver_pools if pool is not sender_pool]
                    if len(other_pools) == 1:
                        target_pool = other_pools[0]
                if (not collaboration_key or not flow_key or len(flow_key.encode()) > 255 or target is None
                    or target_process is None or target_pool is None or target_pool is sender_pool
                    or target.localName not in _MESSAGE_RECEIVERS
                    or _is_completion_throw(source) and not _matches_message_definition(source, flow, elements, message_ref, bundle)
                    or not _matches_message_definition(target, flow, elements, message_ref, bundle)
                    or flow.hasAttribute("messageRef") and not _same_message_reference(flow, message_ref)):
                    raise ValueError(f"{source_node}: unsupported BPMN Message Flow {flow_key}")
                target_name = target.getAttribute("id")
                operation = source_operation if waiting_targets else _message_operation(target, message_ref, elements, bundle)
                if source_operation is not None and operation != source_operation:
                    raise ValueError(f"{flow_key}: the receiving BPMN Message operation does not match the sender")
                gateways = gateway_targets(target_process)
                instantiates = _instantiates_by_message(target, gateways)
                if instantiates and target.parentNode is not target_process:
                    raise ValueError(f"{source_node}: unsupported BPMN Message Flow {flow_key}")
                target_root = document_root(target)
                target_namespace = target_root.getAttribute("targetNamespace")
                route = MessageRoute(collaboration=collaboration_key, flow=flow_key,
                    source_process=source_process.getAttribute("id"), source_node=source_node,
                    target_process=target_process.getAttribute("id"), target_node=target_name, message_ref=message_ref,
                    operation_ref=operation, source_operation_ref=source_operation if multiple_throw else None,
                    waiting_targets=waiting_targets, instantiates=instantiates, parallel_gateway=gateways.get(target_name),
                    scope_message=not waiting_targets and _message_scope_target(target),
                    payload_contract=payload_contract,
                    collaboration_namespace=collaboration_namespace if collaboration_namespace != message_ref.namespace else None,
                    source_namespace=sender_namespace if sender_namespace != collaboration_namespace else None,
                    target_namespace=target_namespace if target_namespace != collaboration_namespace else None,
                    source_pool=ParticipantReference(namespace=collaboration_namespace, collaboration=collaboration_key,
                        id=sender_pool.getAttribute("id")),
                    target_pool=ParticipantReference(namespace=collaboration_namespace, collaboration=collaboration_key,
                        id=target_pool.getAttribute("id")),
                    target_requires_participant=len(receiver_pools) > 1)
                if keys := correlation_keys_for_flow(collaboration, flow_key, collaboration_namespace):
                    route.correlation_keys = _route_keys(correlation(model), keys, route,
                        sender=None if receiving else correlation(document_root(source)), receiver=correlation(target_root))
                if groups := conversations.get((target_pool, flow_key)):
                    if len(groups) != 1:
                        raise ValueError(f"{flow_key}: the BPMN Message Start belongs to several correlated Conversations")
                    group = groups[0]
                    group_keys = {key.getAttribute("id") for key in child_elements(group, BPMN, "correlationKey")}
                    route.start_conversation = group.getAttribute("id")
                    route.start_conversation_keys = [key.id for key in route.correlation_keys if key.id in group_keys and key.fields]
                    if not route.start_conversation_keys:
                        raise ValueError(f"{flow_key}: the BPMN Message needs a complete key from its start Conversation")
                routes.append(route)
    return routes


def _same_message_reference(owner: Element, reference: MessageReference) -> bool:
    identity, namespace = qualified_reference(owner, owner.getAttribute("messageRef"))
    return identity == reference.id and (namespace or document_root(owner).getAttribute("targetNamespace")) == reference.namespace


def _declared_message(owner: Element) -> MessageReference | None:
    identity, declared = qualified_reference(owner, owner.getAttribute("messageRef"))
    namespace = declared or document_root(owner).getAttribute("targetNamespace")
    if not identity or not namespace:
        return None
    try:
        return MessageReference(id=identity, namespace=namespace)
    except ValidationError:
        return None


def _message_event_definitions(event: Element, elements: dict[str, Element], bundle: BpmnImports | None) -> Iterator[Element]:
    for definition in child_elements(event, BPMN):
        if definition.localName == "eventDefinitionRef":
            identity, namespace = qualified_reference(definition, _text(definition))
            resolved = (bundle.resolve(definition, identity, namespace) if bundle is not None
                else elements.get(identity) if namespace in {None, document_root(event).getAttribute("targetNamespace")} else None)
            if resolved is None:
                continue
            definition = resolved
        if definition.localName == "messageEventDefinition":
            yield definition


def _message_from_source(source: Element, elements: dict[str, Element], bundle: BpmnImports | None) -> MessageReference | None:
    if source.hasAttribute("messageRef"):
        return _declared_message(source)
    messages = [reference for definition in _message_event_definitions(source, elements, bundle)
        if (reference := _declared_message(definition)) is not None]
    return messages[0] if messages and all(reference == messages[0] for reference in messages) else None


def _message_operation(endpoint: Element, message: MessageReference, elements: dict[str, Element],
                       bundle: BpmnImports | None) -> BpmnEventReference | None:
    owner = endpoint
    if endpoint.localName not in {"sendTask", "receiveTask"}:
        definition = next((value for value in _message_event_definitions(endpoint, elements, bundle)
            if _same_message_reference(value, message)), None)
        if definition is None:
            return None
        owner = definition
    return operation_reference(owner)


def _matches_message_definition(target: Element, flow: Element, elements: dict[str, Element], reference: MessageReference,
                                bundle: BpmnImports | None) -> bool:
    if target.localName == "receiveTask":
        element = target if target.hasAttribute("messageRef") else flow
        return (target.getAttribute("instantiate").strip() in {"", "false", "0", "true", "1"}
            and _same_message_reference(element, reference))
    return any(_same_message_reference(definition, reference) for definition in _message_event_definitions(target, elements, bundle))


def _event_definition_kinds(event: Element, elements: dict[str, Element], namespace: str,
                            imports: set[str], bundle: BpmnImports | None) -> list[str]:
    kinds: list[str] = []
    for child in child_elements(event, BPMN):
        if child.localName.endswith("EventDefinition"):
            kinds.append(child.localName)
        elif child.localName == "eventDefinitionRef":
            identity, declared = qualified_reference(child, _text(child))
            if bundle is not None:
                resolved = bundle.resolve(child, identity, declared)
                if resolved is not None and resolved.localName.endswith("EventDefinition"):
                    kinds.append(resolved.localName)
            elif declared in {None, namespace}:
                resolved = elements.get(identity)
                if resolved is not None and resolved.localName.endswith("EventDefinition"):
                    kinds.append(resolved.localName)
            elif declared in imports and XML_NCNAME.fullmatch(identity):
                kinds.append("imported")
    return kinds


def _allows_endpoint(endpoint: Element, direction: Literal["source", "target"], is_participant: bool,
                     event_kinds: list[str]) -> bool:
    if endpoint.namespaceURI != BPMN:
        return False
    kind = endpoint.localName
    if is_participant or kind in _ACTIVITIES:
        return True
    event_types = _SENDING_EVENTS if direction == "source" else _RECEIVING_EVENTS
    return (kind in event_types or direction == "source" and _is_completion_throw(endpoint)) and (
        "messageEventDefinition" in event_kinds or "imported" in event_kinds)


def _flow_errors(root: Element, *, collaboration_id: str | None = None,
                 unique_pools: bool = False, bundle: BpmnImports | None = None) -> dict[tuple[str, ...], str]:
    namespace = root.getAttribute("targetNamespace")
    imports = _bpmn_import_namespaces(root)
    elements = {element.getAttribute("id"): element for element in root.getElementsByTagNameNS(BPMN, "*")
        if element.hasAttribute("id")}
    process_ids = {element.getAttribute("id") for element in child_elements(root, BPMN, "process")}
    message_ids = {element.getAttribute("id") for element in child_elements(root, BPMN, "message")}
    diagrams: dict[str, list[Element]] = {}
    for plane in root.getElementsByTagNameNS(DI, "BPMNPlane"):
        if owner := local_reference(plane, "bpmnElement", namespace):
            diagrams.setdefault(owner, []).append(plane)
    errors: dict[tuple[str, ...], str] = {}
    directions: tuple[Literal["source", "target"], ...] = ("source", "target")
    for collaboration in _collaborations(root):
        collaboration_key = collaboration.getAttribute("id")
        if collaboration_id is not None and collaboration_id != collaboration_key:
            continue
        pools = _pools(collaboration, namespace)
        inferred = _boundaryless_process(diagrams.get(collaboration_key, []), elements, pools, namespace)
        if inferred:
            pools[f":{inferred}"] = inferred
        participants = child_elements(collaboration, BPMN, "participant")
        participant_nodes = set(participants)
        by_process: dict[Element | None, set[str]] = {elements[inferred]: {f":{inferred}"}} if inferred else {}
        for participant in participants:
            if bundle is None:
                try:
                    _check_reference(participant, "processRef", process_ids, namespace, imports)
                except ValueError as error:
                    errors[(collaboration_key, "participant", participant.getAttribute("id"), str(error))] = str(error)
            elif reference := _attribute(participant, "processRef"):
                process = bundle.resolve(participant, *qualified_reference(participant, reference))
                if process is None or process.localName != "process" or process.parentNode is not document_root(process):
                    errors[(collaboration_key, "participant", participant.getAttribute("id"))] = (
                        f"Invalid BPMN processRef on participant {participant.getAttribute('id')}")
                else:
                    by_process.setdefault(process, set()).add(participant.getAttribute("id"))

        def pool_memberships(endpoint: Element) -> set[str]:
            if bundle is None:
                return _endpoint_pools(endpoint, pools)
            if endpoint in participant_nodes:
                return {endpoint.getAttribute("id")}
            return by_process.get(_containing_process_element(endpoint), set())

        event_uses: dict[tuple[str, str], list[str]] = {}
        for position, flow in enumerate(child_elements(collaboration, BPMN, "messageFlow"), 1):
            flow_id = flow.getAttribute("id") or f"#{position}"
            refs = [qualified_reference(flow, flow.getAttribute(f"{direction}Ref")) for direction in directions]
            key = (collaboration_key, "flow", flow_id, *(f"{{{declared or namespace}}}{identity}" for identity, declared in refs))
            if bundle is None:
                try:
                    _check_reference(flow, "messageRef", message_ids, namespace, imports)
                except ValueError as error:
                    errors[(*key, str(error))] = str(error)
            elif reference := _attribute(flow, "messageRef"):
                message = bundle.resolve(flow, *qualified_reference(flow, reference))
                if message is None or message.localName != "message" or message.parentNode is not document_root(message):
                    errors[(*key, "messageRef")] = f"Unknown BPMN messageRef: {reference}"
            memberships: list[set[str]] = []
            flow_events: list[tuple[str, str]] = []
            for direction, (identity, declared) in zip(directions, refs, strict=True):
                if bundle is not None:
                    endpoint = bundle.resolve(flow, identity, declared)
                else:
                    endpoint = elements.get(identity) if declared in {None, namespace} else None
                    if endpoint is None and declared in imports and XML_NCNAME.fullmatch(identity):
                        continue
                kinds = _event_definition_kinds(endpoint, elements, namespace, imports, bundle) if endpoint is not None else []
                is_participant = endpoint in participant_nodes
                if endpoint is None or not _allows_endpoint(endpoint, direction, is_participant, kinds):
                    errors[(*key, direction, endpoint.localName if endpoint is not None else "")] = (
                        f"Invalid BPMN message flow endpoint: {flow_id} ({direction}: {identity})")
                    break
                memberships.append(pool_memberships(endpoint))
                if endpoint.localName in _SINGLE_MESSAGE_FLOW_EVENTS and len(kinds) == 1:
                    event_namespace = document_root(endpoint).getAttribute("targetNamespace")
                    flow_events.append((identity if event_namespace == namespace else f"{{{event_namespace}}}{identity}", direction))
            else:
                if len(memberships) == 2:
                    source, target = memberships
                    # A Message Flow must cross pools, including when those pools
                    # reference the same Process definition.
                    if len(source) == 1:
                        memberships[1] = target - source
                    if len(target) == 1:
                        memberships[0] = source - target
                if any(not pool or (unique_pools and len(pool) != 1) for pool in memberships):
                    errors[(*key, "pools", *(" ".join(sorted(pool)) for pool in memberships))] = (
                        f"BPMN message flow {flow_id} requires two distinct, unambiguous pools" if unique_pools
                        else f"BPMN message flow {flow_id} requires two distinct pools")
                    continue
                for event in flow_events:
                    event_uses.setdefault(event, []).append(flow_id)
        for (identity, direction), flows in event_uses.items():
            if len(flows) > 1:
                role = "outgoing" if direction == "source" else "incoming"
                errors[(collaboration_key, "event", identity, direction, *sorted(flows))] = (
                    f"BPMN event {identity} allows at most one {role} Message Flow")
        errors.update(conversation_errors(collaboration, elements, namespace, imports,
            lambda node: bool(pool_memberships(node)) and (
                node.localName in _ACTIVITIES | _SENDING_EVENTS | _RECEIVING_EVENTS or node.localName == "participant"), bundle))
    return errors


def validate_collaboration_connections(root: Element, previous_xml: str | None = None, *,
                                       collaboration_id: str | None = None, unique_pools: bool = False,
                                       bundle: BpmnImports | None = None, previous_sources: BpmnSources | None = None) -> None:
    """Validate new connection violations while keeping stored legacy content editable."""
    errors = _flow_errors(root, collaboration_id=collaboration_id, unique_pools=unique_pools, bundle=bundle)
    if not errors:
        return
    previous: dict[tuple[str, ...], str] = {}
    if previous_xml is not None:
        previous_root = document_root(parseString(previous_xml))
        previous_bundle = (BpmnImports(previous_root, previous_xml, previous_sources["imports"], previous_sources["location"])
            if previous_sources is not None else None)
        previous = _flow_errors(previous_root, collaboration_id=collaboration_id, unique_pools=unique_pools, bundle=previous_bundle)
    if error := next((message for key, message in errors.items() if key not in previous), None):
        raise ValueError(error)


def _remove_collaboration_elements(root: Element, collaboration: Element, elements: dict[str, Element],
                                   edit: CollaborationEdit, namespace: str) -> None:
    deleted: set[str] = set()
    scope = set(conversation_descendants(collaboration))
    for kind, identities in (("participant", edit.remove_participants), ("messageFlow", edit.remove_message_flows),
                            ("conversationNode", edit.remove_conversation_nodes), ("conversationLink", edit.remove_conversation_links)):
        for identity in identities:
            element = elements.get(identity)
            if element is not None and kind == "conversationNode" and element in scope:
                remove_with_ids(element, deleted)
            elif (element is None or element.parentNode is not collaboration or element.namespaceURI != BPMN
                  or element.localName != kind):
                raise LookupError(f"BPMN {kind} not found in the collaboration: {identity}")
            else:
                remove_with_ids(element, deleted)

    semantic_ids = deleted.copy()
    for plane in root.getElementsByTagNameNS(DI, "BPMNPlane"):
        for diagram_element in child_elements(plane, DI):
            if (diagram_element.localName in {"BPMNShape", "BPMNEdge"}
                and local_reference(diagram_element, "bpmnElement", namespace) in semantic_ids):
                remove_with_ids(diagram_element, deleted)
    check_deleted_references(root, deleted, namespace)


def edit_collaboration(xml: str, identity: str, edit: CollaborationEdit, *, sources: BpmnSources | None = None) -> str:
    read_bpmn_xml(xml)
    document = parseString(xml)
    root = document_root(document)
    namespace = root.getAttribute("targetNamespace")
    imports = _bpmn_import_namespaces(root)
    namespaces = {BPMN, DI, DC, DD, GALARIS}
    elements = {element.getAttribute("id"): element for element in document.getElementsByTagName("*")
        if element.namespaceURI in namespaces and element.hasAttribute("id")}
    process_ids = {element.getAttribute("id") for element in child_elements(root, BPMN, "process")}
    message_ids = {element.getAttribute("id") for element in child_elements(root, BPMN, "message")}
    submitted = [model.id for model in [*edit.participants, *edit.message_flows, *edit.conversation_nodes, *edit.conversation_links]]
    submitted.extend([*edit.remove_participants, *edit.remove_message_flows, *edit.remove_conversation_nodes, *edit.remove_conversation_links])
    if len(submitted) != len(set(submitted)):
        raise ValueError("Each BPMN identifier may be edited only once per request")

    existing = elements.get(identity)
    changed = existing is None
    kind = edit.kind or ("globalConversation" if existing is not None and existing.localName == "globalConversation" else "collaboration")
    collaboration = _element(root, elements, identity, kind)
    if "name" in edit.model_fields_set:
        changed |= _write(collaboration, "name", edit.name)
    for participant in edit.participants:
        changed |= participant.id not in elements
        element = _element(collaboration, elements, participant.id, "participant")
        if "name" in participant.model_fields_set:
            changed |= _write(element, "name", participant.name)
        if "process_ref" in participant.model_fields_set and _write(element, "processRef", participant.process_ref):
            if sources is None:
                _check_reference(element, "processRef", process_ids, namespace, imports)
            changed = True

    changed |= _edit_conversation_nodes(collaboration, elements, edit.conversation_nodes)
    edited_endpoints: dict[str, set[str]] = {}
    endpoint_ids = set(elements)
    for flow in [*edit.message_flows, *edit.conversation_links]:
        message = isinstance(flow, MessageFlowEdit)
        element = _element(collaboration, elements, flow.id, "messageFlow" if message else "conversationLink")
        for attribute, value in (("sourceRef", flow.source_ref), ("targetRef", flow.target_ref)):
            previous, previous_namespace = qualified_reference(element, element.getAttribute(attribute))
            if _write(element, attribute, value):
                if sources is None:
                    _check_reference(element, attribute, endpoint_ids, namespace, set() if message else imports)
                new, new_namespace = qualified_reference(element, value)
                if (new, new_namespace or namespace) != (previous, previous_namespace or namespace):
                    edited_endpoints.setdefault(flow.id, set()).add(attribute)
                changed = True
        if "name" in flow.model_fields_set:
            changed |= _write(element, "name", flow.name)
        if isinstance(flow, MessageFlowEdit) and "message_ref" in flow.model_fields_set and _write(element, "messageRef", flow.message_ref):
            if sources is None:
                _check_reference(element, "messageRef", message_ids, namespace, imports)
            changed = True

    for edge in document.getElementsByTagNameNS(DI, "BPMNEdge"):
        changes = edited_endpoints.get(local_reference(edge, "bpmnElement", namespace))
        if changes:
            for attribute in changes:
                _write(edge, "sourceElement" if attribute == "sourceRef" else "targetElement", None)
    if edit.remove_participants or edit.remove_message_flows or edit.remove_conversation_nodes or edit.remove_conversation_links:
        _remove_collaboration_elements(root, collaboration, elements, edit, namespace)
        changed = True
    if not changed:
        return xml
    content = document.toxml()
    read_bpmn_xml(content)
    bundle = BpmnImports(root, content, sources["imports"], sources["location"]) if sources is not None else None
    validate_collaboration_connections(root, xml, collaboration_id=identity, unique_pools=True, bundle=bundle, previous_sources=sources)
    return content
