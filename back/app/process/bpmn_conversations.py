"""BPMN ConversationNodes, ConversationLinks and their associations."""

from __future__ import annotations

from collections.abc import Callable, Iterator
from typing import Annotated, Literal, cast
from xml.dom.minidom import Element, Text

from pydantic import BaseModel, ConfigDict, Field

from .bpmn import BPMN
from .bpmn_document import XML_NCNAME, child_elements, qualified_reference
from .bpmn_imports import BpmnImports


ConversationKind = Literal["conversation", "subConversation", "callConversation"]
CONVERSATION_KINDS = frozenset({"conversation", "subConversation", "callConversation"})
COLLABORATION_KINDS = frozenset({"collaboration", "globalConversation"})
_Ref = Annotated[str, Field(min_length=1, max_length=2048)]
_Label = Annotated[str, Field(max_length=1000)]


class ParticipantAssociation(BaseModel):
    id: str | None
    inner_participant_ref: str
    outer_participant_ref: str


class ConversationNode(BaseModel):
    id: str | None
    kind: ConversationKind
    name: str | None
    participant_refs: list[str]
    message_flow_refs: list[str]
    correlation_key_ids: list[str | None]
    called_collaboration_ref: str | None
    participant_associations: list[ParticipantAssociation]
    children: list[ConversationNode]


class ConversationLink(BaseModel):
    id: str | None
    name: str | None
    source_ref: str
    target_ref: str


class ConversationAssociation(BaseModel):
    id: str | None
    inner_conversation_node_ref: str
    outer_conversation_node_ref: str


class ConversationNodeEdit(BaseModel):
    model_config = ConfigDict(extra="forbid")
    id: _Ref
    kind: ConversationKind | None = None
    parent_ref: _Ref | None = None
    name: _Label | None = None
    participant_refs: list[_Ref] | None = Field(default=None, max_length=1000)
    message_flow_refs: list[_Ref] | None = Field(default=None, max_length=1000)
    called_collaboration_ref: _Ref | None = None


class ConversationLinkEdit(BaseModel):
    model_config = ConfigDict(extra="forbid")
    id: _Ref
    name: _Label | None = None
    source_ref: _Ref
    target_ref: _Ref


def _optional(element: Element, name: str) -> str | None:
    return element.getAttribute(name) if element.hasAttribute(name) else None


def _text(element: Element) -> str:
    return "".join(child.data for child in element.childNodes if isinstance(child, Text)).strip()


def _child_value(element: Element, tag: str) -> str:
    child = next(iter(child_elements(element, BPMN, tag)), None)
    return _text(child) if child is not None else ""


def conversation_children(parent: Element) -> list[Element]:
    return [element for element in child_elements(parent, BPMN) if element.localName in CONVERSATION_KINDS]


def conversation_descendants(parent: Element) -> Iterator[Element]:
    stack = list(reversed(conversation_children(parent)))
    while stack:
        element = stack.pop()
        yield element
        stack.extend(reversed(conversation_children(element)))


def read_conversation_node(element: Element) -> ConversationNode:
    return ConversationNode(id=_optional(element, "id"), kind=cast(ConversationKind, element.localName), name=_optional(element, "name"),
        participant_refs=[_text(ref) for ref in child_elements(element, BPMN, "participantRef")],
        message_flow_refs=[_text(ref) for ref in child_elements(element, BPMN, "messageFlowRef")],
        correlation_key_ids=[_optional(key, "id") for key in child_elements(element, BPMN, "correlationKey")],
        called_collaboration_ref=_optional(element, "calledCollaborationRef"),
        participant_associations=[ParticipantAssociation(id=_optional(mapping, "id"),
            inner_participant_ref=_child_value(mapping, "innerParticipantRef"),
            outer_participant_ref=_child_value(mapping, "outerParticipantRef"))
            for mapping in child_elements(element, BPMN, "participantAssociation")],
        children=[read_conversation_node(child) for child in conversation_children(element)])


def read_conversation_links(collaboration: Element) -> list[ConversationLink]:
    return [ConversationLink(id=_optional(link, "id"), name=_optional(link, "name"),
        source_ref=link.getAttribute("sourceRef"), target_ref=link.getAttribute("targetRef"))
        for link in child_elements(collaboration, BPMN, "conversationLink")]


def read_conversation_associations(collaboration: Element) -> list[ConversationAssociation]:
    return [ConversationAssociation(id=_optional(association, "id"),
        inner_conversation_node_ref=association.getAttribute("innerConversationNodeRef"),
        outer_conversation_node_ref=association.getAttribute("outerConversationNodeRef"))
        for association in child_elements(collaboration, BPMN, "conversationAssociation")]


def replace_conversation_refs(node: Element, tag: Literal["participantRef", "messageFlowRef"], values: list[str]) -> bool:
    existing = child_elements(node, BPMN, tag)
    if [_text(element) for element in existing] == values:
        return False
    document = node.ownerDocument
    assert document is not None
    retained = {_text(element): element for element in existing}
    for element in existing:
        node.removeChild(element)
    preceding = {"documentation", "extensionElements", "participantRef"}
    if tag == "messageFlowRef":
        preceding.add("messageFlowRef")
    before = next((child for child in child_elements(node, BPMN) if child.localName not in preceding), None)
    for value in values:
        reference = retained.pop(value, None)
        if reference is None:
            name = f"{node.prefix}:{tag}" if node.prefix else tag
            reference = document.createElementNS(BPMN, name)
            reference.appendChild(document.createTextNode(value))
        node.insertBefore(reference, before)
    return True


def conversation_errors(collaboration: Element, elements: dict[str, Element], namespace: str, imports: set[str],
                        is_interaction: Callable[[Element], bool], bundle: BpmnImports | None) -> dict[tuple[str, ...], str]:
    cid = collaboration.getAttribute("id")
    nodes = list(conversation_descendants(collaboration))
    node_scope = set(nodes)
    participants = {participant.getAttribute("id") for participant in child_elements(collaboration, BPMN, "participant")}
    flows = {flow.getAttribute("id") for flow in child_elements(collaboration, BPMN, "messageFlow")}
    links = child_elements(collaboration, BPMN, "conversationLink")
    errors: dict[tuple[str, ...], str] = {}
    if collaboration.localName == "globalConversation" and (nodes or links):
        errors[(cid, "globalConversation", *(element.getAttribute("id") for element in [*nodes, *links]))] = (
            f"BPMN Global Conversation {cid} cannot contain ConversationNodes or links")

    def resolve(owner: Element, value: str) -> tuple[str, bool, bool]:
        identity, declared = qualified_reference(owner, value)
        if not XML_NCNAME.fullmatch(identity):
            return identity, False, False
        return identity, declared in {None, namespace}, declared in imports

    def participant_key(ref: Element) -> tuple[str, str]:
        name, declared = qualified_reference(ref, _text(ref))
        return name, declared if declared is not None else namespace

    def lookup(owner: Element, value: str) -> Element | None:
        if bundle is not None:
            return bundle.resolve(owner, *qualified_reference(owner, value))
        name, local, _ = resolve(owner, value)
        return elements.get(name) if local else None

    for position, node in enumerate(nodes, 1):
        identity = node.getAttribute("id") or f"#{position}"
        for tag, choices in (("participantRef", participants), ("messageFlowRef", flows)):
            seen: set[tuple[str, str | None]] = set()
            for ref in child_elements(node, BPMN, tag):
                value = _text(ref)
                name, local, imported = resolve(ref, value)
                key = (cid, "conversation", identity, tag, value)
                qualified = (name, None) if local else qualified_reference(ref, value)
                if not (imported or local and name in choices):
                    errors[key] = f"BPMN conversation {identity} has an unknown {tag}: {value}"
                elif qualified in seen:
                    errors[key] = f"BPMN conversation {identity} repeats {tag}: {value}"
                seen.add(qualified)
        called = _optional(node, "calledCollaborationRef")
        target = lookup(node, called) if called is not None else None
        if called is not None:
            _, _, imported = resolve(node, called)
            if node.localName != "callConversation" or not (bundle is None and imported or target is not None
                and target.localName in COLLABORATION_KINDS and isinstance(target.parentNode, Element)
                and target.parentNode.localName == "definitions"):
                errors[(cid, "conversation", identity, "calledCollaborationRef", called)] = (
                    f"BPMN conversation {identity} has an invalid calledCollaborationRef: {called}")
        if node.localName != "callConversation":
            continue
        if refs := child_elements(node, BPMN, "messageFlowRef"):
            values = tuple(_text(ref) for ref in refs)
            errors[(cid, "conversation", identity, "call-message-flows", *values)] = (
                f"BPMN Call Conversation {identity} cannot declare messageFlowRef")
        associations = child_elements(node, BPMN, "participantAssociation")
        if not associations:
            continue
        if called is None:
            errors[(cid, "conversation", identity, "calledCollaborationRef")] = (
                f"BPMN Call Conversation {identity} requires calledCollaborationRef when it maps Participants")
            continue
        participant_refs = {participant_key(ref) for ref in child_elements(node, BPMN, "participantRef")}
        for mapping in associations:
            inner = next(iter(child_elements(mapping, BPMN, "innerParticipantRef")), None)
            outer = next(iter(child_elements(mapping, BPMN, "outerParticipantRef")), None)
            if target is not None and inner is not None:
                value = _text(inner)
                participant = lookup(inner, value)
                if participant is None or participant.localName != "participant" or participant.parentNode is not target:
                    errors[(cid, "conversation", identity, "innerParticipantRef", called, value)] = (
                        f"BPMN Call Conversation {identity} innerParticipantRef {value!r} must identify a Participant of the called Collaboration")
            if outer is not None and participant_key(outer) not in participant_refs:
                value = _text(outer)
                errors[(cid, "conversation", identity, "outerParticipantRef", value)] = (
                    f"BPMN Call Conversation {identity} outerParticipantRef {value!r} must identify a Participant referenced by the call")

    for position, link in enumerate(links, 1):
        identity = link.getAttribute("id") or f"#{position}"
        refs = [link.getAttribute(tag) for tag in ("sourceRef", "targetRef")]
        if bundle is None:
            source, target = (resolve(link, value) for value in refs)
            endpoints = [(elements.get(name) if local else None, imported) for name, local, imported in (source, target)]
        else:
            endpoints = [(bundle.resolve(link, *qualified_reference(link, value)), False) for value in refs]
        if sum(node in node_scope for node, _ in endpoints) != 1 or not all(
            (node in node_scope or is_interaction(node)) if node is not None else imported for node, imported in endpoints
        ):
            errors[(cid, "conversationLink", identity, *refs)] = (
                f"BPMN conversation link {identity} must connect one ConversationNode to a participant, activity or event")
    return errors
