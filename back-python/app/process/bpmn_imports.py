"""Resolve BPMN imports from a set of XML documents supplied by the caller."""

from __future__ import annotations

from collections.abc import Iterator, Mapping
from typing import TYPE_CHECKING, cast
from urllib.parse import urljoin, urlsplit
from xml.dom.minidom import Element, Text, parseString
from xml.etree import ElementTree as ET

from .bpmn import BPMN, DI, GALARIS, XPATH, read_bpmn_xml
from .bpmn_event_data import read_schema_imports
from .bpmn_document import XML_NCNAME, child_elements, document_root, qualified_reference, select_model_document

if TYPE_CHECKING:
    from .models import BpmnSources


_BASE = "https://bpmn.invalid/"
_MAX_BUNDLE_BYTES = 18_000_000
_CONVERSATION_NODES = frozenset({"conversation", "subConversation", "callConversation"})

# References to WSDL and XSD use their own import types and symbol spaces.
_BPMN_ATTRIBUTE_TARGETS: dict[str, frozenset[str]] = {
    "processRef": frozenset({"process"}),
    "definitionalCollaborationRef": frozenset({"collaboration", "globalConversation"}),
    "messageRef": frozenset({"message"}),
    "itemRef": frozenset({"itemDefinition"}),
    "itemSubjectRef": frozenset({"itemDefinition"}),
    "signalRef": frozenset({"signal"}),
    "errorRef": frozenset({"error"}),
    "escalationRef": frozenset({"escalation"}),
    "calledElement": frozenset({"process", "globalTask", "globalUserTask", "globalManualTask",
        "globalScriptTask", "globalBusinessRuleTask"}),
    "calledCollaborationRef": frozenset({"collaboration", "globalConversation"}),
    "innerConversationNodeRef": _CONVERSATION_NODES,
    "outerConversationNodeRef": _CONVERSATION_NODES,
}
_BPMN_TEXT_TARGETS: dict[str, frozenset[str]] = {
    "participantRef": frozenset({"participant"}),
    "innerParticipantRef": frozenset({"participant"}),
    "outerParticipantRef": frozenset({"participant"}),
    "messageFlowRef": frozenset({"messageFlow"}),
    "correlationPropertyRef": frozenset({"correlationProperty"}),
    "resourceRef": frozenset({"resource"}),
}


def _location(base: str, value: str) -> str:
    if urlsplit(value).fragment:
        raise ValueError(f"BPMN import locations identify documents and cannot contain a fragment: {value}")
    return urljoin(base, value)


def _text(element: Element) -> str:
    return "".join(child.data for child in element.childNodes if isinstance(child, Text)).strip()


class BpmnImports:
    """Index reachable documents without loading a URI from the network or the filesystem."""

    def __init__(self, root: Element, primary_xml: str, sources: Mapping[str, str], location: str) -> None:
        total = len(primary_xml.encode("utf-8")) + sum(len(content.encode("utf-8")) for content in sources.values())
        if len(sources) > 32 or total > _MAX_BUNDLE_BYTES:
            raise ValueError("BPMN import sources exceed the document count or byte limit")
        main = _location(_BASE, location)
        paths = {main: location}
        files: dict[str, str] = {}
        for uri, content in sources.items():
            absolute = _location(_BASE, uri)
            if absolute == main or absolute in files:
                raise ValueError(f"Duplicate BPMN source location: {uri}")
            files[absolute] = content
            paths[absolute] = uri

        self.roots: dict[str, Element] = {}
        self._symbols: dict[Element, dict[str, Element]] = {}
        self._imports: dict[Element, dict[str, list[Element]]] = {}
        dependencies: dict[str, list[tuple[str, str]]] = {}
        locations = files.keys() | {main}
        pending = [main]
        while pending:
            uri = pending.pop()
            if uri in self.roots:
                continue
            current = root if uri == main else self._read(files[uri])
            self.roots[uri] = current
            self._symbols[current] = {
                element.getAttribute("id").strip(): element
                for element in current.getElementsByTagNameNS(BPMN, "*") if element.hasAttribute("id")
            }
            dependencies[uri] = self._dependencies(current, uri, locations)
            pending.extend(target for _, target in dependencies[uri])

        self.sources = {uri: content for uri, content in sources.items() if _location(_BASE, uri) in self.roots}
        self.imported_xml = {node: files[uri] for uri, node in self.roots.items() if uri != main}
        self._source_paths = {node: paths[uri] for uri, node in self.roots.items()}
        self._primary = root
        self._primary_xml = primary_xml
        for imports in dependencies.values():
            for namespace, imported_uri in imports:
                if namespace != self.roots[imported_uri].getAttribute("targetNamespace"):
                    raise ValueError(f"BPMN import {imported_uri} does not declare targetNamespace {namespace}")
        for uri, current in self.roots.items():
            grouped: dict[str, list[Element]] = {}
            visited = {uri}
            pending = [target for _, target in dependencies[uri]]
            while pending:
                imported_uri = pending.pop()
                if imported_uri in visited:
                    continue
                visited.add(imported_uri)
                imported = self.roots[imported_uri]
                grouped.setdefault(imported.getAttribute("targetNamespace"), []).append(imported)
                pending.extend(target for _, target in dependencies[imported_uri])
            self._imports[current] = grouped

    @staticmethod
    def _read(xml: str) -> Element:
        select_model_document(xml, validate=True)
        return document_root(parseString(xml))

    @staticmethod
    def _dependencies(root: Element, uri: str, files: set[str]) -> list[tuple[str, str]]:
        imports: list[tuple[str, str]] = []
        for element in child_elements(root, BPMN, "import"):
            if element.getAttribute("importType").strip() != BPMN:
                continue
            namespace = element.getAttribute("namespace").strip()
            location = element.getAttribute("location").strip()
            if not namespace:
                raise ValueError("A BPMN import requires a namespace")
            if location:
                target = _location(uri, location)
            else:
                # Namespace-only imports can be addressed using their namespace as the source key.
                target = _location(_BASE, namespace)
            if target not in files:
                raise ValueError(f"Missing BPMN import source: {location or namespace} (in {uri})")
            imports.append((namespace, target))
        return imports

    def resolve(self, owner: Element, identity: str, namespace: str | None) -> Element | None:
        if not XML_NCNAME.fullmatch(identity):
            return None
        document = document_root(owner)
        local = document.getAttribute("targetNamespace")
        visible: set[Element] = set(self._imports[document].get(namespace, ())) if namespace is not None else set()
        if namespace in {None, local}:
            visible.add(document)
        matches = [element for root in visible if (element := self._symbols[root].get(identity)) is not None]
        if len(matches) > 1:
            raise ValueError(f"Ambiguous BPMN reference: {{{namespace}}}{identity}")
        return next(iter(matches), None)

    def location_of(self, root: Element) -> str:
        return self._source_paths[root]

    def select_document(self, root: Element) -> tuple[str, BpmnSources]:
        """Preserve relative locations when execution switches to an imported document."""
        def content(element: Element) -> str:
            return self._primary_xml if element is self._primary else self.imported_xml[element]

        return content(root), {
            "location": self.location_of(root),
            "imports": {self._source_paths[dependency]: content(dependency)
                for group in self._imports[root].values() for dependency in group},
        }

    def validate_references(self) -> None:
        """Check the supported cross-file references in their declaring document."""
        for root in self.roots.values():
            for element in root.getElementsByTagName("*"):
                if element.namespaceURI == BPMN:
                    for attribute in element.attributes.values():
                        if attribute.namespaceURI is None and (types := _BPMN_ATTRIBUTE_TARGETS.get(attribute.localName)):
                            self._check(element, attribute.localName, attribute.value, types)
                    if element.localName in _BPMN_TEXT_TARGETS or element.localName == "eventDefinitionRef":
                        self._check(element, element.localName, _text(element), _BPMN_TEXT_TARGETS.get(element.localName))
                    if (element.localName in {"source", "target"} and isinstance(owner := element.parentNode, Element)
                            and owner.namespaceURI == BPMN and owner.localName == "linkEventDefinition"):
                        self._check(element, element.localName, _text(element), frozenset({"linkEventDefinition"}))
                elif element.namespaceURI == DI and element.hasAttribute("bpmnElement"):
                    self._check(element, "bpmnElement", element.getAttribute("bpmnElement"), None)

    def _check(self, element: Element, role: str, value: str, types: frozenset[str] | None) -> None:
        identity, namespace = qualified_reference(element, value)
        root = document_root(element)
        local = root.getAttribute("targetNamespace")
        if namespace in {None, local} and identity and namespace not in self._imports[root]:
            return
        if namespace == GALARIS and role == "calledElement":
            return
        target = self.resolve(element, identity, namespace)
        if (target is None or types is not None and target.localName not in types
                or role == "eventDefinitionRef" and not target.localName.endswith("EventDefinition")):
            identity = element.getAttribute("id") or element.localName
            raise ValueError(f"Invalid imported BPMN {role} on {identity}: {value}")


def snapshot_sources(definition: Mapping[str, object]) -> BpmnSources | None:
    imports, location = definition.get("imports"), definition.get("location")
    if not isinstance(imports, dict) or not isinstance(location, str):
        return None
    return {"imports": cast(dict[str, str], imports), "location": location}


class BpmnDeclarations:
    """Resolve root declarations using each QName's namespace scope and declaring file."""

    def __init__(self, xml: str, root: ET.Element, references: dict[ET.Element, dict[str, str]],
                 sources: BpmnSources | None) -> None:
        self._root = root
        self.references = references
        self._owners: dict[ET.Element, ET.Element] = {}
        self._decls = {root: self._declaration_index(root)}
        self._schema_imports = {root: read_schema_imports(root, f"{{{BPMN}}}")}
        self._bundle: BpmnImports | None = None
        self._dom_roots: dict[ET.Element, Element] = {}
        self._et_roots: dict[Element, ET.Element] = {}
        if sources is None or not sources["imports"]:
            return
        primary = document_root(parseString(xml))
        self._bundle = BpmnImports(primary, xml, sources["imports"], sources["location"])
        self._dom_roots[root] = primary
        self._et_roots[primary] = root
        for dom_root, imported in self._bundle.imported_xml.items():
            imported_root, scopes = read_bpmn_xml(imported)
            self.references.update(scopes)
            self._owners.update((element, imported_root) for element in imported_root.iter())
            self._decls[imported_root] = self._declaration_index(imported_root)
            self._schema_imports[imported_root] = read_schema_imports(imported_root, f"{{{BPMN}}}")
            self._dom_roots[imported_root] = dom_root
            self._et_roots[dom_root] = imported_root

    @staticmethod
    def _declaration_index(root: ET.Element) -> dict[str, ET.Element]:
        declarations = {element.attrib["id"]: element for element in root
            if element.tag.startswith(f"{{{BPMN}}}") and "id" in element.attrib}
        declarations.update((operation.attrib["id"], operation)
            for interface in root.findall(f"{{{BPMN}}}interface")
            for operation in interface.findall(f"{{{BPMN}}}operation") if "id" in operation.attrib)
        return declarations

    def namespace_of(self, element: ET.Element) -> str | None:
        return self._owners.get(element, self._root).get("targetNamespace")

    def language_of(self, element: ET.Element) -> str:
        return self._owners.get(element, self._root).get("expressionLanguage", XPATH)

    def schema_imports_for(self, element: ET.Element) -> dict[str, list[str]]:
        return self._schema_imports[self._owners.get(element, self._root)]

    def message_flows_for(self, element: ET.Element, endpoint: str, *, collaboration: ET.Element | None = None
                          ) -> Iterator[ET.Element]:
        owner = self._owners.get(element, self._root)
        identity = element.get("id")
        if not identity:
            return
        namespace = owner.get("targetNamespace")
        bundle = self._bundle
        target = bundle.resolve(self._dom_roots[owner], identity, None) if bundle is not None else None
        scopes = self._decls if collaboration is None else (collaboration,)
        for scope in scopes:
            root = self._owners.get(scope, self._root)
            for flow in scope.iter(f"{{{BPMN}}}messageFlow"):
                prefix, separator, reference = flow.get(endpoint, "").strip().rpartition(":")
                if reference != identity:
                    continue
                declared = self.references.get(flow, {}).get(prefix) if separator else None
                if not separator:
                    if root is owner:
                        yield flow
                elif declared is not None and declared == namespace:
                    if bundle is None or target is not None and bundle.resolve(self._dom_roots[root], identity, declared) is target:
                        yield flow

    def resolve(self, value: str, owner: ET.Element, tag: str | None = None) -> ET.Element | None:
        prefix, separator, identity = value.strip().rpartition(":")
        namespace = self.references.get(owner, {}).get(prefix) if separator else None
        if separator and namespace is None:
            return None
        root = self._owners.get(owner, self._root)
        target = None
        if self._bundle is not None:
            declared = self._bundle.resolve(self._dom_roots[root], identity, namespace)
            if declared is not None and (declared.parentNode is document_root(declared)
                    or tag == "operation" and declared.localName == "operation" and isinstance(declared.parentNode, Element)
                    and declared.parentNode.localName == "interface" and declared.parentNode.parentNode is document_root(declared)):
                target = self._decls[self._et_roots[document_root(declared)]].get(identity)
        elif namespace in {None, root.get("targetNamespace")}:
            target = self._decls[root].get(identity)
        return target if target is not None and (tag is None or target.tag == f"{{{BPMN}}}{tag}") else None
