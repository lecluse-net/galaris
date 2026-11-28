"""BPMN Message and Signal associations with process Properties."""

from collections.abc import Callable
import re
from typing import Annotated, Any, Literal
from xml.etree import ElementTree as ET

from pydantic import BaseModel, ConfigDict, Field, StringConstraints, model_validator

from .bpmn_xpath import AssociationContext, AssociationExpression, BPMN_XPATH_NAMESPACE, compile_association_xpath
from .values import TypedValue, ValueType, unwrap, wrap_external

XSD = "http://www.w3.org/2001/XMLSchema"
XPATH = "http://www.w3.org/1999/XPath"
_XSI_TYPE = "{http://www.w3.org/2001/XMLSchema-instance}type"
_Identity = Annotated[str, Field(pattern=r"^[A-Za-z_][A-Za-z0-9_.-]*$", max_length=255)]
_XPath = Annotated[str, StringConstraints(strip_whitespace=True, min_length=1, max_length=4096)]
EventStructure = Literal["string", "boolean", "integer", "double"]
EVENT_TYPES: dict[str, ValueType] = {"string": "string", "boolean": "bool", "integer": "int", "double": "float"}
_XML_BOOLEAN = {"true": True, "1": True, "false": False, "0": False}


class EventSchemaType(BaseModel):
    model_config = ConfigDict(extra="forbid")
    name: str = Field(pattern=r"^[A-Za-z_][A-Za-z0-9_.-]*$", max_length=255)
    namespace: str = Field(min_length=1, max_length=2048)
    locations: list[Annotated[str, Field(min_length=1, max_length=2048)]] = Field(min_length=1)


def read_schema_imports(root: ET.Element, bpmn: str) -> dict[str, list[str]]:
    imports: dict[str, list[str]] = {}
    for element in root.findall(bpmn + "import"):
        namespace, location = element.get("namespace"), element.get("location")
        if element.get("importType") == XSD and namespace and location:
            locations = imports.setdefault(namespace, [])
            if location not in locations:
                locations.append(location)
    return {namespace: sorted(locations) for namespace, locations in imports.items()}


class EventItem(BaseModel):
    model_config = ConfigDict(extra="forbid")
    item_ref: str = Field(pattern=r"^[A-Za-z_][A-Za-z0-9_.-]*$", max_length=255)
    structure: EventStructure | Literal["object"]
    schema_type: EventSchemaType | None = Field(default=None, exclude_if=lambda value: value is None)
    collection: bool = Field(default=False, exclude_if=lambda value: not value)

    @model_validator(mode="after")
    def require_structure(self) -> "EventItem":
        if (self.structure == "object") != (self.schema_type is not None):
            raise ValueError("A BPMN object requires its qualified schema type")
        if self.schema_type is not None and self.schema_type.namespace == XSD:
            raise ValueError("A BPMN object requires an imported application schema type")
        return self

    @property
    def element_type(self) -> ValueType:
        return "object" if self.structure == "object" else EVENT_TYPES[self.structure]

    @property
    def variable_type(self) -> ValueType:
        return "array" if self.collection else self.element_type

    @property
    def contract(self) -> tuple[str, str, bool]:
        if self.schema_type is not None:
            return self.schema_type.name, self.schema_type.namespace, self.collection
        return self.structure, XSD, self.collection


class EventProperty(BaseModel):
    model_config = ConfigDict(extra="forbid")
    ref: _Identity
    name: str = Field(min_length=1, max_length=200)
    variable: str = Field(min_length=1, max_length=200)
    item: EventItem


class EventExpression(BaseModel):
    model_config = ConfigDict(extra="forbid")
    expression: _XPath
    expression_ref: _Identity | None = Field(default=None, exclude_if=lambda value: value is None)
    namespaces: dict[str, str] = Field(default_factory=lambda: dict[str, str](), exclude_if=lambda value: not value)

    @property
    def xpath(self) -> AssociationExpression:
        return self.expression, tuple(sorted(self.namespaces.items()))

    @model_validator(mode="after")
    def validate_expression(self) -> "EventExpression":
        compile_association_xpath(*self.xpath)
        return self


class EventAssignment(BaseModel):
    model_config = ConfigDict(extra="forbid")
    source: EventExpression
    target: EventExpression
    assignment_ref: _Identity | None = Field(default=None, exclude_if=lambda value: value is None)


class AssociationMapping(BaseModel):
    model_config = ConfigDict(extra="forbid")
    transform: EventExpression | None = None
    assignments: list[EventAssignment] = Field(default_factory=lambda: list[EventAssignment]())

    @model_validator(mode="after")
    def has_operation(self) -> "AssociationMapping":
        if self.transform is None and not self.assignments:
            raise ValueError("A BPMN data mapping requires a transformation or assignment")
        return self

    @property
    def xml_ids(self) -> list[str]:
        ids = [self.transform.expression_ref] if self.transform is not None else []
        for assignment in self.assignments:
            ids.extend((assignment.assignment_ref, assignment.source.expression_ref, assignment.target.expression_ref))
        return [identity for identity in ids if identity is not None]


class EventTransformation(BaseModel):
    model_config = ConfigDict(extra="forbid")
    expression: _XPath | None = Field(default=None, exclude_if=lambda value: value is None)
    properties: list[EventProperty]
    port_name: str | None = Field(default=None, exclude_if=lambda value: value is None)
    association_ref: _Identity | None = Field(default=None, exclude_if=lambda value: value is None)
    expression_ref: _Identity | None = Field(default=None, exclude_if=lambda value: value is None)
    namespaces: dict[str, str] = Field(default_factory=lambda: dict[str, str](), exclude_if=lambda value: not value)
    assignments: list[EventAssignment] = Field(default_factory=lambda: list[EventAssignment](), exclude_if=lambda value: not value)
    implicit_output: bool = Field(default=False, exclude_if=lambda value: not value)

    @model_validator(mode="after")
    def validate_expression(self) -> "EventTransformation":
        if self.expression is not None:
            compile_association_xpath(self.expression, tuple(sorted(self.namespaces.items())))
        elif not self.assignments or self.expression_ref is not None or self.namespaces:
            raise ValueError("A BPMN event mapping requires a transformation or assignment")
        return self


class EventDataBinding(EventItem):
    variable: str | None = Field(default=None, min_length=1, max_length=200, exclude_if=lambda value: value is None)
    property_ref: _Identity | None = Field(default=None, exclude_if=lambda value: value is None)
    property_name: str | None = Field(default=None, min_length=1, max_length=200, exclude_if=lambda value: value is None)
    property_item: EventItem | None = Field(default=None, exclude_if=lambda value: value is None)
    port_ref: _Identity
    port_name: str | None = Field(default=None, min_length=1, max_length=200, exclude_if=lambda value: value is None)
    association_ref: _Identity | None = Field(default=None, exclude_if=lambda value: value is None)
    transformation: EventTransformation | None = Field(default=None, exclude_if=lambda value: value is None)

    @model_validator(mode="after")
    def validate_properties(self) -> "EventDataBinding":
        if self.transformation is None:
            if self.variable is None or self.property_ref is None:
                raise ValueError("A direct event association requires a Property")
            if self.property_item is not None and self.property_item.contract != self.contract:
                raise ValueError("A direct event association requires an equivalent ItemDefinition")
        else:
            first = next(iter(self.transformation.properties), None)
            if ((self.variable, self.property_ref) != ((first.variable, first.ref) if first else (None, None))
                    or any(value is not None for value in (self.property_item, self.port_name, self.association_ref))):
                raise ValueError("Invalid Properties on a BPMN event transformation")
        if len(set(self.xml_ids)) != len(self.xml_ids):
            raise ValueError("BPMN event association identifiers must be distinct")
        return self

    def declaration(self) -> EventItem:
        return EventItem(item_ref=self.item_ref, structure=self.structure, schema_type=self.schema_type, collection=self.collection)

    @property
    def properties(self) -> list[EventProperty]:
        if self.transformation is not None:
            return self.transformation.properties
        assert self.variable is not None and self.property_ref is not None
        return [EventProperty(ref=self.property_ref, name=self.property_name or self.variable,
            variable=self.variable, item=self.property_item or self.declaration())]

    @property
    def xml_ids(self) -> list[str]:
        ids = [self.port_ref, *(prop.ref for prop in self.properties)]
        if self.association_ref is not None:
            ids.append(self.association_ref)
        if self.transformation is not None:
            ids.extend(value for value in (self.transformation.association_ref, self.transformation.expression_ref) if value)
            for assignment in self.transformation.assignments:
                ids.extend(value for value in (assignment.assignment_ref, assignment.source.expression_ref,
                    assignment.target.expression_ref) if value)
        return ids


def read_event_item(item: ET.Element | None, *, family: str, identity: str,
                    expanded_ref: Callable[[str, ET.Element], tuple[str, str | None]],
                    schema_imports: dict[str, list[str]]) -> EventItem:
    if item is None or item.get("itemKind", "Information") != "Information":
        raise ValueError(f"{identity}: unsupported BPMN {family} ItemDefinition")
    item_ref = item.get("id", "")
    collection = _XML_BOOLEAN.get(item.get("isCollection", "false").strip())
    if collection is None:
        raise ValueError(f"{identity}: invalid BPMN {family} ItemDefinition collection")
    structure, namespace = expanded_ref(item.get("structureRef", ""), item)
    if namespace == XSD and structure in EVENT_TYPES:
        return EventItem.model_validate({"item_ref": item_ref, "structure": structure, "collection": collection})
    if namespace is not None and namespace != XSD and structure and (locations := schema_imports.get(namespace)):
        return EventItem(item_ref=item_ref, structure="object", collection=collection,
            schema_type=EventSchemaType(name=structure, namespace=namespace, locations=locations))
    raise ValueError(f"{identity}: unsupported BPMN {family} ItemDefinition structure")


def read_formal_expression(element: ET.Element, *, label: str, default_language: str,
                     expanded_ref: Callable[[str, ET.Element], tuple[str, str | None]],
                     reference_namespaces: dict[ET.Element, dict[str, str]]) -> EventExpression:
    expression = (element.text or "").strip()
    actual_type = element.get(_XSI_TYPE)
    if (len(element) or not expression or element.get("language", default_language) != XPATH
            or set(element.attrib) - {"id", "language", _XSI_TYPE}
            or actual_type is not None and expanded_ref(actual_type, element) != ("tFormalExpression", BPMN_XPATH_NAMESPACE)):
        raise ValueError(f"{label} requires a formal XPath {element.tag.rsplit('}', 1)[-1]} expression")
    prefixes = set(re.findall(r"\b([A-Za-z_][\w.-]*):", expression))
    namespaces = {prefix: uri for prefix, uri in reference_namespaces.get(element, {}).items() if prefix in prefixes}
    return EventExpression(expression=expression, expression_ref=element.get("id"), namespaces=namespaces)


def read_association_mapping(transformation: ET.Element | None, assignments: list[ET.Element], *,
                             bpmn: str, label: str, expression_language: str,
                             expanded_ref: Callable[[str, ET.Element], tuple[str, str | None]],
                             reference_namespaces: dict[ET.Element, dict[str, str]]) -> AssociationMapping:
    def read_expression(value: ET.Element) -> EventExpression:
        return read_formal_expression(value, label=label, default_language=expression_language,
            expanded_ref=expanded_ref, reference_namespaces=reference_namespaces)

    ordered: list[EventAssignment] = []
    for assignment in assignments:
        if [child.tag for child in assignment] != [bpmn + "from", bpmn + "to"] or set(assignment.attrib) - {"id"}:
            raise ValueError(f"{label} requires from and to expressions on each assignment")
        ordered.append(EventAssignment(source=read_expression(assignment[0]), target=read_expression(assignment[1]),
            assignment_ref=assignment.get("id")))
    return AssociationMapping(transform=read_expression(transformation) if transformation is not None else None,
        assignments=ordered)


def read_event_data(element: ET.Element, declaration: ET.Element | None, properties: dict[str, ET.Element],
                      *, bpmn: str, sending: bool, event: bool = False, family: str,
                      resolve_item: Callable[[str, ET.Element], ET.Element | None],
                      read_item: Callable[[ET.Element | None, str, str], EventItem],
                      expanded_ref: Callable[[str, ET.Element], tuple[str, str | None]],
                      expression_language: str,
                      reference_namespaces: dict[ET.Element, dict[str, str]], variable_namespace: str) -> EventDataBinding | None:
    specifications = element.findall(bpmn + "ioSpecification")
    input_links = element.findall(bpmn + "dataInputAssociation")
    output_links = element.findall(bpmn + "dataOutputAssociation")
    event_ports = [child for child in element if child.tag in {bpmn + "dataInput", bpmn + "dataOutput"}]
    event_sets = [child for child in element if child.tag in {bpmn + "inputSet", bpmn + "outputSet"}]
    if not (specifications or input_links or output_links or event_ports or event_sets):
        return None
    identity = element.get("id", "")
    error = ValueError(f"{identity}: use one BPMN {family} data association to a process Property")
    links, other_links = (input_links, output_links) if sending else (output_links, input_links)
    if len(links) != 1 or other_links:
        raise error
    data_tag = bpmn + ("dataInput" if sending else "dataOutput")
    set_tag = bpmn + ("inputSet" if sending else "outputSet")
    if event:
        if specifications or len(event_ports) != 1 or len(event_sets) > 1:
            raise error
        port = event_ports[0]
        port_set = event_sets[0] if event_sets else None
    else:
        if event_ports or event_sets or len(specifications) != 1 or len(specifications[0]) != 3:
            raise error
        port, input_set, output_set = specifications[0]
        if input_set.tag != bpmn + "inputSet" or output_set.tag != bpmn + "outputSet":
            raise error
        port_set, empty_set = (input_set, output_set) if sending else (output_set, input_set)
        if len(empty_set):
            raise error
    if port.tag != data_tag or len(port):
        raise error
    port_ref = port.get("id", "")
    link = links[0]
    if port_set is not None and (port_set.tag != set_tag or len(port_set) != 1 or port_set[0].tag != data_tag + "Refs"
        or (port_set[0].text or "").strip() != port_ref or len(port_set[0]) or port_set[0].attrib):
        raise error
    sources = link.findall(bpmn + "sourceRef")
    destinations = link.findall(bpmn + "targetRef")
    transformations = link.findall(bpmn + "transformation")
    assignments = link.findall(bpmn + "assignment")
    mapped = bool(transformations or assignments)
    if (not port_ref or len(destinations) != 1 or len(transformations) > 1
            or list(link) != [*sources, *destinations, *transformations, *assignments]
            or any(len(child) or child.attrib for child in [*sources, *destinations])
            or not mapped and len(sources) != 1):
        raise error
    source_refs = [(source.text or "").strip() for source in sources]
    destination = (destinations[0].text or "").strip()
    if (sending and destination != port_ref) or (not sending and source_refs not in ([], [port_ref])):
        raise error
    property_refs = source_refs if sending else [destination]
    ref_attribute = "itemRef" if family == "Message" else "structureRef"
    port_item = resolve_item(port.get("itemSubjectRef", ""), port)
    item_element = resolve_item(declaration.get(ref_attribute, ""), declaration) if declaration is not None else port_item
    escalation = family == "Escalation"
    if escalation:
        if port_item is None or item_element is None or read_item(port_item, family, identity).contract != read_item(item_element, family, identity).contract:
            raise ValueError(f"{identity}: the {family} and port must reference an equivalent ItemDefinition")
    elif item_element is None or port_item is not item_element:
        raise ValueError(f"{identity}: the {family} and port must reference the same ItemDefinition")
    item = read_item(port_item, family, identity)
    if declaration is None and family == "Signal" and (item.structure != "object" or item.collection):
        raise ValueError(f"{identity}: a default multi-instance Signal carries an object of instance counters")
    if _XML_BOOLEAN.get(port.get("isCollection", "false").strip()) is not item.collection:
        raise ValueError(f"{identity}: the {family} data port and ItemDefinition must agree on isCollection")
    bindings: list[EventProperty] = []
    for reference in property_refs:
        prop = properties.get(reference)
        if prop is None:
            raise error
        subject = resolve_item(prop.get("itemSubjectRef", ""), prop)
        if not mapped and not escalation and subject is not item_element:
            raise ValueError(f"{identity}: the {family}, port and Property must reference the same ItemDefinition")
        datatype = item if subject is port_item else read_item(subject, family, identity)
        if not mapped and escalation and datatype.contract != item.contract:
            raise ValueError(f"{identity}: the {family} port and Property must reference an equivalent ItemDefinition")
        name = prop.get("name") or reference
        bindings.append(EventProperty(ref=reference, name=name, variable=prop.get(variable_namespace + "variable", name), item=datatype))
    transformation = None
    if mapped:
        mapping = read_association_mapping(transformations[0] if transformations else None, assignments,
            bpmn=bpmn, label=f"{identity}: a BPMN {family} data association", expression_language=expression_language,
            expanded_ref=expanded_ref, reference_namespaces=reference_namespaces)
        expression = mapping.transform
        transformation = EventTransformation(expression=expression.expression if expression else None,
            properties=bindings, port_name=port.get("name"), association_ref=link.get("id"),
            expression_ref=expression.expression_ref if expression else None, namespaces=expression.namespaces if expression else {},
            assignments=mapping.assignments, implicit_output=not sending and not source_refs)
    first = next(iter(bindings), None)
    direct = transformation is None
    return EventDataBinding.model_validate({**item.model_dump(), "variable": first.variable if first else None,
        "property_ref": first.ref if first else None, "port_ref": port_ref, "transformation": transformation,
        "property_name": first.name if direct and first and first.name != first.variable else None,
        "property_item": first.item if direct and first and first.item != item else None,
        "port_name": port.get("name") if direct and escalation else None,
        "association_ref": link.get("id") if direct and escalation else None})


def write_formal_expression(parent: ET.Element, tag: str, expression: str, expression_ref: str | None,
                      namespaces: dict[str, str], *, formal_type: bool = False) -> None:
    attributes = {"language": XPATH, **{f"xmlns:{prefix}": uri for prefix, uri in namespaces.items()}}
    if expression_ref is not None:
        attributes["id"] = expression_ref
    if formal_type:
        prefix = "bpmn"
        while namespaces.get(prefix, BPMN_XPATH_NAMESPACE) != BPMN_XPATH_NAMESPACE:
            prefix += "_"
        if prefix != "bpmn":
            attributes[f"xmlns:{prefix}"] = BPMN_XPATH_NAMESPACE
        attributes[_XSI_TYPE] = f"{prefix}:tFormalExpression"
    ET.SubElement(parent, tag, attributes).text = expression


def write_association_expressions(link: ET.Element, bpmn: str, expression: str | None, expression_ref: str | None,
                                  namespaces: dict[str, str], assignments: list[EventAssignment]) -> None:
    if expression is not None:
        write_formal_expression(link, bpmn + "transformation", expression, expression_ref, namespaces)
    for assignment in assignments:
        attributes = {"id": assignment.assignment_ref} if assignment.assignment_ref else {}
        mapping = ET.SubElement(link, bpmn + "assignment", attributes)
        for tag, entry in (("from", assignment.source), ("to", assignment.target)):
            write_formal_expression(mapping, bpmn + tag, entry.expression, entry.expression_ref, entry.namespaces, formal_type=True)


def write_event_data(element: ET.Element, binding: EventDataBinding, *, bpmn: str, namespace: str,
                       sending: bool, event: bool = False) -> None:
    io = element if event else ET.SubElement(element, bpmn + "ioSpecification")
    port_tag = bpmn + ("dataInput" if sending else "dataOutput")
    port = {"id": binding.port_ref, "itemSubjectRef": "item:" + binding.item_ref, "xmlns:item": namespace}
    if binding.collection:
        port["isCollection"] = "true"
    transformation = binding.transformation
    port_name = transformation.port_name if transformation is not None else binding.port_name
    if port_name is not None:
        port["name"] = port_name
    ET.SubElement(io, port_tag, port)
    if not event:
        input_set = ET.SubElement(io, bpmn + "inputSet")
        output_set = ET.SubElement(io, bpmn + "outputSet")
        ET.SubElement(input_set if sending else output_set, port_tag + "Refs").text = binding.port_ref
    association_ref = transformation.association_ref if transformation is not None else binding.association_ref
    attributes = {"id": association_ref} if association_ref is not None else {}
    link = ET.SubElement(element, port_tag + "Association", attributes)
    sources = [prop.ref for prop in binding.properties] if sending else (
        [] if transformation is not None and transformation.implicit_output else [binding.port_ref])
    for source in sources:
        ET.SubElement(link, bpmn + "sourceRef").text = source
    ET.SubElement(link, bpmn + "targetRef").text = binding.port_ref if sending else binding.property_ref
    if transformation is not None:
        write_association_expressions(link, bpmn, transformation.expression, transformation.expression_ref,
            transformation.namespaces, transformation.assignments)
    if event:
        port_set = ET.SubElement(element, bpmn + ("inputSet" if sending else "outputSet"))
        ET.SubElement(port_set, port_tag + "Refs").text = binding.port_ref


def matches_payload(payload: TypedValue | None, expected: ValueType | EventItem | None) -> bool:
    if expected is None:
        return True
    value_type = expected.variable_type if isinstance(expected, EventItem) else expected
    if payload is None or payload.value is None or payload.type != value_type:
        return False
    if isinstance(expected, EventItem) and expected.collection:
        return isinstance(payload.value, list) and all(isinstance(entry, dict)
            and entry.get("type") == expected.element_type and entry.get("value") is not None for entry in payload.value)
    return True


def missing_association_sources(binding: EventDataBinding, data: dict[str, Any]) -> bool:
    return any(prop.variable not in data or data[prop.variable].get("value") is None for prop in binding.properties)


def association_value(item: EventItem, result: Any) -> TypedValue:
    if item.variable_type == "int" and isinstance(result, float) and result.is_integer():
        result = int(result)
    converted = TypedValue.model_validate(wrap_external(item.variable_type, result))
    if not matches_payload(converted, item):
        raise ValueError("the result does not match the target ItemDefinition")
    return converted


def _mapped_payload(binding: EventDataBinding, data: dict[str, Any], payload: TypedValue | None,
                    *, node: str, family: str, context_scope: Callable[[AssociationContext], None] | None = None) -> TypedValue:
    transform = binding.transformation
    assert transform is not None
    destination = None
    if payload is not None:
        destination, = binding.properties
    expected = destination.item if destination is not None else binding
    port_name = transform.port_name or binding.port_ref
    output = (binding.port_ref, port_name, unwrap(payload.model_dump(mode="json"))) if payload is not None else None
    variables = {name: unwrap(value) for name, value in data.items() if value.get("value") is not None}
    names = {prop.variable: (prop.ref, prop.name) for prop in transform.properties}
    result = variables.get(destination.variable) if destination is not None else None

    def association_context() -> AssociationContext:
        context = AssociationContext(variables, names, output)
        if context_scope is not None:
            context_scope(context)
        return context

    try:
        if transform.expression is not None:
            context = association_context()
            result = context.value((transform.expression, tuple(sorted(transform.namespaces.items()))),
                collection=expected.collection)
        for assignment in transform.assignments:
            if destination is not None:
                variables[destination.variable] = result
            context = association_context()
            target = (context.properties[destination.variable] if destination is not None
                else context.add_input(binding.port_ref, port_name, result))
            source_value = context.value(assignment.source.xpath, required=True)
            result = context.assign(target, assignment.target.xpath, source_value)
        return association_value(expected, result)
    except ValueError as error:
        raise ValueError(f"{node}: incompatible {family} data association: {error}") from error


def outgoing_payload(binding: EventDataBinding | None, data: dict[str, Any], *, node: str, family: str,
                     context_scope: Callable[[AssociationContext], None] | None = None) -> TypedValue | None:
    if binding is None:
        return None
    if binding.transformation is not None:
        if missing_association_sources(binding, data):
            raise ValueError(f"{node}: unavailable {family} data association source")
        return _mapped_payload(binding, data, None, node=node, family=family, context_scope=context_scope)
    assert binding.variable is not None
    raw = data.get(binding.variable)
    if raw is None:
        raise ValueError(f"{node}: missing {family} data in {binding.variable}")
    payload = TypedValue.model_validate(raw)
    if not matches_payload(payload, binding):
        raise ValueError(f"{node}: incompatible {family} data in {binding.variable}")
    return payload


def received_payload(binding: EventDataBinding, payload: TypedValue, data: dict[str, Any], *, node: str, family: str) -> TypedValue:
    if binding.transformation is None:
        return payload
    return _mapped_payload(binding, data, payload, node=node, family=family)
