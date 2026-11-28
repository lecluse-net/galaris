"""BPMN callable interfaces and data associations."""

from collections.abc import Callable, Mapping
from typing import Any, Literal
from xml.etree import ElementTree as ET

from pydantic import BaseModel, ConfigDict, Field, model_validator

from .bpmn_event_data import AssociationMapping, EventItem, EventProperty, association_value, write_association_expressions
from .bpmn_xpath import AssociationContext
from .values import unwrap


class IOPort(BaseModel):
    model_config = ConfigDict(extra="forbid")
    id: str = Field(min_length=1)
    name: str = Field(min_length=1)
    item: EventItem
    item_namespace: str | None = None


class IOSet(BaseModel):
    model_config = ConfigDict(extra="forbid")
    id: str | None = None
    name: str | None = None
    refs: list[str]
    optional: list[str] = Field(default_factory=lambda: list[str](), exclude_if=lambda value: not value)
    opposite_refs: list[str] = Field(default_factory=lambda: list[str](), exclude_if=lambda value: not value)

    @property
    def required(self) -> set[str]:
        return set(self.refs).difference(self.optional)


class IOSpecification(BaseModel):
    model_config = ConfigDict(extra="forbid")
    id: str | None = None
    inputs: list[IOPort]
    outputs: list[IOPort]
    input_set: IOSet
    output_set: IOSet
    alternate_input_sets: list[IOSet] = Field(default_factory=lambda: list[IOSet](), exclude_if=lambda value: not value)
    alternate_output_sets: list[IOSet] = Field(default_factory=lambda: list[IOSet](), exclude_if=lambda value: not value)

    @model_validator(mode="after")
    def check_sets(self) -> "IOSpecification":
        for ports, groups, opposite in ((self.inputs, self.input_sets, self.output_sets),
                                        (self.outputs, self.output_sets, self.input_sets)):
            if (len({port.name for port in ports}) != len(ports)
                    or {ref for group in groups for ref in group.refs} != {port.id for port in ports}):
                raise ValueError("BPMN interface sets must cover all declared ports with unique names")
            opposite_ids = {group.id for group in opposite if group.id is not None}
            for group in groups:
                if (any(len(refs) != len(set(refs)) for refs in (group.refs, group.optional, group.opposite_refs))
                        or set(group.optional).difference(group.refs) or set(group.opposite_refs) - opposite_ids):
                    raise ValueError("Invalid BPMN interface set references")
        if len(set(self.xml_ids)) != len(self.xml_ids):
            raise ValueError("BPMN interface identifiers must be distinct")
        return self

    @property
    def xml_ids(self) -> list[str]:
        return [identity for identity in (self.id, *(port.id for port in [*self.inputs, *self.outputs]),
            *(group.id for group in [*self.input_sets, *self.output_sets])) if identity]

    @property
    def input_sets(self) -> list[IOSet]:
        return [self.input_set, *self.alternate_input_sets]

    @property
    def output_sets(self) -> list[IOSet]:
        return [self.output_set, *self.alternate_output_sets]

    @property
    def has_variants(self) -> bool:
        return bool(self.alternate_input_sets or self.alternate_output_sets
            or self.input_set.optional or self.output_set.optional or self.input_set.opposite_refs or self.output_set.opposite_refs)

    def _relations(self) -> set[tuple[int, int]]:
        return {(i, j) for i, entry in enumerate(self.input_sets) for j, exit_group in enumerate(self.output_sets)
            if exit_group.id in entry.opposite_refs or entry.id in exit_group.opposite_refs}

    @staticmethod
    def _set_contracts(ports: list[IOPort], groups: list[IOSet]) -> list[tuple[str | None, set[str], set[str]]]:
        names = {port.id: port.name for port in ports}
        return [(group.name, {names[ref] for ref in group.refs}, {names[ref] for ref in group.optional}) for group in groups]

    def matches(self, other: "IOSpecification") -> bool:
        return self._relations() == other._relations() and all(
            {port.name: port.item.contract for port in left} == {port.name: port.item.contract for port in right}
            and self._set_contracts(left, left_groups) == self._set_contracts(right, right_groups)
            for left, left_groups, right, right_groups in (
                (self.inputs, self.input_sets, other.inputs, other.input_sets),
                (self.outputs, self.output_sets, other.outputs, other.output_sets)))

    def select_start_set(self, supplied: set[str], available: set[str], selected: int | None = None) -> int:
        names = {port.id: port.name for port in self.inputs}
        for index, group in enumerate(self.input_sets):
            if ((selected is None or selected == index) and supplied <= {names[ref] for ref in group.refs}
                    and {names[ref] for ref in group.required} <= available):
                return index
        raise ValueError("process.input: supplied data does not match a BPMN input set")

    def available_outputs(self, values: Mapping[str, Any], selected_input: int | None,
                          identity: str) -> dict[str, Any]:
        names = {port.id: port.name for port in self.outputs}
        if not self.has_variants:
            missing = next((name for name in names.values() if name not in values), None)
            if missing is not None:
                raise ValueError(f"{identity}: callable Process did not produce BPMN output {missing}")
            return {name: values[name] for name in names.values()}
        present = {name: values[name] for name in names.values() if _available(values, name)}
        refs = {ref for ref, name in names.items() if name in present}
        relations = self._relations()
        linked_outputs = {output for entry, output in relations if entry == selected_input}
        constrained = {output for _, output in relations} if selected_input is not None else set[int]()
        for index, group in enumerate(self.output_sets):
            if (not linked_outputs or index in linked_outputs) and (index not in constrained or index in linked_outputs):
                if group.required <= refs <= set(group.refs):
                    return present
        raise ValueError(f"{identity}: produced data does not match a BPMN output set for the selected input set")


def _available(values: Mapping[str, Any], name: str) -> bool:
    return name in values and values[name].get("value") is not None


class CallAssociation(BaseModel):
    model_config = ConfigDict(extra="forbid")
    id: str | None = None
    port_ref: str
    target: EventProperty
    item_namespace: str | None = None


class CallVariable(BaseModel):
    model_config = ConfigDict(extra="forbid")
    binding: EventProperty
    item_namespace: str | None = None


class CallCollection(BaseModel):
    model_config = ConfigDict(extra="forbid")
    association_id: str | None = None
    port_ref: str
    item: IOPort
    collection: CallVariable
    # An empty owner identifies a Data Object declared in the root Process.
    data_object_owner: str | None = None


class CallInputMapping(BaseModel):
    model_config = ConfigDict(extra="forbid")
    id: str | None = None
    port_ref: str
    sources: list[CallVariable]
    mapping: AssociationMapping


class CallOutputMapping(BaseModel):
    model_config = ConfigDict(extra="forbid")
    id: str | None = None
    source_refs: list[str]
    destination: CallVariable
    mapping: AssociationMapping


def _mapping_value(mapping: AssociationMapping, item: EventItem, initial: object,
                   context_for: Callable[[object], tuple[AssociationContext, ET.Element]]) -> object:
    result = initial
    if mapping.transform is not None:
        context, _ = context_for(result)
        result = context.value(mapping.transform.xpath, collection=item.collection, required=not item.collection)
    for assignment in mapping.assignments:
        context, target = context_for(result)
        value = context.value(assignment.source.xpath, required=True)
        result = context.assign(target, assignment.target.xpath, value)
    return association_value(item, result).model_dump(mode="json")


class CallData(BaseModel):
    model_config = ConfigDict(extra="forbid")
    specification: IOSpecification
    inputs: list[CallAssociation | CallInputMapping]
    outputs: list[CallAssociation | CallOutputMapping]
    collection_input: CallCollection | None = Field(default=None, exclude_if=lambda value: value is None)
    collection_output: CallCollection | None = Field(default=None, exclude_if=lambda value: value is None)

    @model_validator(mode="after")
    def check_references(self) -> "CallData":
        for ports, loop in ((self.specification.inputs, self.collection_input), (self.specification.outputs, self.collection_output)):
            if loop is None:
                continue
            port = next((port for port in ports if port.id == loop.port_ref), None)
            if (port is None or not port.item.collection or port.item.contract != loop.collection.binding.item.contract
                    or loop.item.item.contract != (*port.item.contract[:2], False)):
                raise ValueError("BPMN call loop ports require matching collection and scalar ItemDefinitions")
        spec = self.called_specification
        for ports, links in ((spec.inputs, self.inputs), (spec.outputs, self.outputs)):
            types = {port.id: port.item.contract for port in ports}
            if any(types.get(link.port_ref) != link.target.item.contract for link in links if isinstance(link, CallAssociation)):
                raise ValueError("BPMN call association ItemDefinitions must match their ports")
        destinations = [link.port_ref for link in self.inputs]
        if (set(destinations) - {port.id for port in spec.inputs}
                or len(set(destinations)) != len(destinations)):
            raise ValueError("BPMN call input associations must target distinct activity inputs")
        output_refs = {port.id for port in spec.outputs}
        if any(set(link.source_refs) - output_refs for link in self.outputs if isinstance(link, CallOutputMapping)):
            raise ValueError("BPMN call output association sources must be activity outputs")
        if len(set(self.xml_ids)) != len(self.xml_ids):
            raise ValueError("BPMN call association identifiers must be distinct")
        return self

    @property
    def xml_ids(self) -> list[str]:
        ids = self.specification.xml_ids
        for collection in self.collections:
            ids.append(collection.item.id)
            if collection.association_id is not None:
                ids.append(collection.association_id)
        for link in [*self.inputs, *self.outputs]:
            if link.id is not None:
                ids.append(link.id)
            if not isinstance(link, CallAssociation):
                ids.extend(link.mapping.xml_ids)
        return ids

    @property
    def collections(self) -> list[CallCollection]:
        return [binding for binding in (self.collection_input, self.collection_output) if binding is not None]

    @property
    def called_specification(self) -> IOSpecification:
        if not self.collections:
            return self.specification
        spec = self.specification

        def without_loop_port(ports: list[IOPort], groups: list[IOSet], loop: CallCollection | None
                              ) -> tuple[list[IOPort], list[IOSet]]:
            if loop is None:
                return ports, groups
            ref = loop.port_ref
            return [port for port in ports if port.id != ref], [group.model_copy(update={
                "refs": [member for member in group.refs if member != ref],
                "optional": [member for member in group.optional if member != ref],
            }) for group in groups]

        inputs, (input_set, *other_inputs) = without_loop_port(spec.inputs, spec.input_sets, self.collection_input)
        outputs, (output_set, *other_outputs) = without_loop_port(spec.outputs, spec.output_sets, self.collection_output)
        return spec.model_copy(update={"inputs": inputs, "outputs": outputs, "input_set": input_set, "output_set": output_set,
            "alternate_input_sets": other_inputs, "alternate_output_sets": other_outputs})

    @property
    def scope_variables(self) -> list[CallVariable]:
        sources = [source for link in self.inputs for source in self._input_sources(link)]
        return [*sources, *(self._output_target(link) for link in self.outputs), *(loop.collection for loop in self.collections)]

    @staticmethod
    def _input_sources(link: CallAssociation | CallInputMapping) -> list[CallVariable]:
        return [CallVariable(binding=link.target, item_namespace=link.item_namespace)] if isinstance(link, CallAssociation) else link.sources

    @staticmethod
    def _output_target(link: CallAssociation | CallOutputMapping) -> CallVariable:
        return CallVariable(binding=link.target, item_namespace=link.item_namespace) if isinstance(link, CallAssociation) else link.destination

    @property
    def input_variables(self) -> list[str]:
        return list(dict.fromkeys(source.binding.variable for link in self.inputs for source in self._input_sources(link)))

    @property
    def output_variables(self) -> list[str]:
        return list(dict.fromkeys(self._output_target(link).binding.variable for link in self.outputs))

    def _available_input_refs(self, values: Mapping[str, Any]) -> set[str]:
        return {link.port_ref for link in self.inputs
            if all(_available(values, source.binding.variable) for source in self._input_sources(link))}

    def select_input_set(self, values: Mapping[str, Any]) -> int | None:
        available = self._available_input_refs(values)
        return next((index for index, group in enumerate(self.called_specification.input_sets) if group.required <= available), None)

    def collection_is_ready(self, values: Mapping[str, Any]) -> bool:
        return self.collection_input is None or _available(values, self.collection_input.collection.binding.variable)

    def _context(self, values: Mapping[str, Any], process_io: IOSpecification | None,
                 *, staged: tuple[str, object] | None = None) -> AssociationContext:
        names = {entry.binding.variable: (entry.binding.ref, entry.binding.name) for entry in self.scope_variables}
        if process_io is not None:
            for port in [*process_io.inputs, *process_io.outputs]:
                names[port.name] = port.id, port.name
        data = {name: unwrap(value) for name, value in values.items()}
        if staged is not None:
            data[staged[0]] = staged[1]
        context = AssociationContext(data, names, None)
        if process_io is not None:
            for tag, ports in (("dataInput", process_io.inputs), ("dataOutput", process_io.outputs)):
                for port in ports:
                    if (element := context.properties.get(port.name)) is not None:
                        element.tag = tag
        for tag, loop in (("dataInput", self.collection_input), ("dataOutput", self.collection_output)):
            if loop is not None and (element := context.properties.get(loop.item.name)) is not None:
                element.tag = tag
        return context

    def _mapped_input(self, link: CallInputMapping, port: IOPort, values: Mapping[str, Any],
                      prepared: Mapping[str, Any], process_io: IOSpecification | None) -> object:
        def context_for(value: object) -> tuple[AssociationContext, ET.Element]:
            context = self._context(values, process_io)
            for earlier in self.called_specification.inputs:
                if earlier.name in prepared:
                    context.add_input(earlier.id, earlier.name, unwrap(prepared[earlier.name]))
            return context, context.add_input(port.id, port.name, value)

        return _mapping_value(link.mapping, port.item, None, context_for)

    def input_values(self, values: Mapping[str, Any], identity: str, selected: int,
                     process_io: IOSpecification | None) -> dict[str, object]:
        spec = self.called_specification
        allowed = self._available_input_refs(values).intersection(spec.input_sets[selected].refs)
        ports = {port.id: port for port in spec.inputs}
        result: dict[str, object] = {}
        for link in self.inputs:
            if link.port_ref not in allowed:
                continue
            port = ports[link.port_ref]
            try:
                result[port.name] = (values[link.target.variable] if isinstance(link, CallAssociation)
                    else self._mapped_input(link, port, values, result, process_io))
            except ValueError as error:
                raise ValueError(f"{identity}: incompatible BPMN call input {port.name}: {error}") from error
        return result

    def _mapped_output(self, link: CallOutputMapping, outputs: Mapping[str, Any], baseline: Mapping[str, Any],
                       prepared: Mapping[str, Any], process_io: IOSpecification | None) -> object:
        target = link.destination.binding

        def context_for(value: object) -> tuple[AssociationContext, ET.Element]:
            context = self._context(baseline, process_io, staged=(target.variable, value))
            for port in self.called_specification.inputs:
                if port.name in prepared:
                    context.add_input(port.id, port.name, unwrap(prepared[port.name]))
            for port in self.called_specification.outputs:
                if port.name in outputs:
                    context.add_output(port.id, port.name, unwrap(outputs[port.name]), variable=port.name)
            return context, context.properties[target.variable]

        initial = unwrap(baseline[target.variable]) if target.variable in baseline else None
        return _mapping_value(link.mapping, target.item, initial, context_for)

    def output_values(self, values: Mapping[str, Any], identity: str, baseline: Mapping[str, Any],
                      prepared: Mapping[str, Any], process_io: IOSpecification | None, selected_input: int) -> dict[str, object]:
        spec = self.called_specification
        names = {port.id: port.name for port in spec.outputs}
        produced = spec.available_outputs(values, selected_input, identity)
        result: dict[str, object] = {}
        for link in self.outputs:
            sources = [link.port_ref] if isinstance(link, CallAssociation) else link.source_refs
            if any(names[source] not in produced for source in sources):
                continue
            target = self._output_target(link).binding.variable
            try:
                result[target] = (produced[names[link.port_ref]] if isinstance(link, CallAssociation)
                    else self._mapped_output(link, produced, {**baseline, **result}, prepared, process_io))
            except ValueError as error:
                raise ValueError(f"{identity}: incompatible BPMN call output {target}: {error}") from error
        return result


def _set_tags(bpmn: str, direction: Literal["input", "output"]) -> tuple[str, str, str]:
    side = direction.title()
    opposite = "output" if direction == "input" else "input"
    return (bpmn + f"data{side}Refs", bpmn + f"optional{side}Refs", bpmn + opposite + "SetRefs")


def _sets(spec: ET.Element, bpmn: str, direction: Literal["input", "output"], identity: str) -> list[IOSet]:
    groups = spec.findall(bpmn + direction + "Set")
    tags = _set_tags(bpmn, direction)
    if not groups:
        raise ValueError(f"{identity}: missing BPMN {direction} set")
    result: list[IOSet] = []
    for group in groups:
        if group.find(bpmn + f"whileExecuting{direction.title()}Refs") is not None:
            raise ValueError(f"{identity}: BPMN ports evaluated while executing are not supported")
        if any(ref.tag not in tags or len(ref) or ref.attrib or not (ref.text or "").strip() for ref in group):
            raise ValueError(f"{identity}: invalid BPMN {direction} set")
        refs, optional, opposite = ([(ref.text or "").strip() for ref in group.findall(tag)] for tag in tags)
        result.append(IOSet(id=group.get("id"), name=group.get("name"), refs=refs, optional=optional, opposite_refs=opposite))
    return result


def read_io_specification(element: ET.Element, bpmn: str,
                          read_item: Callable[[ET.Element], tuple[EventItem, str | None]]) -> IOSpecification | None:
    specifications = element.findall(bpmn + "ioSpecification")
    if not specifications:
        return None
    identity = element.get("id", "")
    allowed = {bpmn + name for name in ("documentation", "extensionElements", "dataInput", "dataOutput", "inputSet", "outputSet")}
    if len(specifications) != 1 or any(child.tag not in allowed for child in specifications[0]):
        raise ValueError(f"{identity}: unsupported BPMN I/O specification")
    spec = specifications[0]

    def read_ports(tag: str) -> list[IOPort]:
        ports: list[IOPort] = []
        for port in spec.findall(bpmn + tag):
            item, namespace = read_item(port)
            collection = port.get("isCollection", "false").strip()
            if collection not in {"true", "false", "1", "0"} or (collection in {"true", "1"}) != item.collection:
                raise ValueError(f"{identity}: BPMN port and ItemDefinition must agree on isCollection")
            ports.append(IOPort(id=port.get("id", ""), name=port.get("name", ""), item=item, item_namespace=namespace))
        return ports

    input_set, *alternate_inputs = _sets(spec, bpmn, "input", identity)
    output_set, *alternate_outputs = _sets(spec, bpmn, "output", identity)
    return IOSpecification(id=spec.get("id"), inputs=read_ports("dataInput"), outputs=read_ports("dataOutput"),
        input_set=input_set, output_set=output_set, alternate_input_sets=alternate_inputs, alternate_output_sets=alternate_outputs)


def read_call_data(element: ET.Element, bpmn: str,
                   read_item: Callable[[ET.Element], tuple[EventItem, str | None]],
                   read_variable: Callable[[str], tuple[EventProperty, str | None]],
                   read_mapping: Callable[[ET.Element | None, list[ET.Element]], AssociationMapping], *,
                   loop_marker: ET.Element | None = None,
                   read_collection: Callable[[str], tuple[CallVariable, str | None]] | None = None) -> CallData | None:
    input_links = element.findall(bpmn + "dataInputAssociation")
    output_links = element.findall(bpmn + "dataOutputAssociation")
    spec = read_io_specification(element, bpmn, read_item)
    if spec is None:
        if input_links or output_links:
            raise ValueError(f"{element.get('id', '')}: BPMN Call Activity associations require an I/O specification")
        return None

    loop_items: dict[bool, tuple[str, IOPort]] = {}
    if loop_marker is not None:
        for sending, direction in ((True, "Input"), (False, "Output")):
            reference = loop_marker.find(bpmn + "loopData" + direction + "Ref")
            if reference is None:
                continue
            item = loop_marker.find(bpmn + direction.lower() + "DataItem")
            if item is None:
                raise ValueError(f"{element.get('id', '')}: a BPMN call collection requires a scalar {direction.lower()} item")
            datatype, namespace = read_item(item)
            identity = item.get("id", "")
            loop_items[sending] = ((reference.text or "").strip(),
                IOPort(id=identity, name=item.get("name") or identity, item=datatype, item_namespace=namespace))

    def scope_variable(ref: str, sending: bool) -> CallVariable:
        loop = loop_items.get(sending)
        if loop is not None and ref == loop[1].id:
            item = loop[1]
            return CallVariable(binding=EventProperty(ref=item.id, name=item.name, variable=item.name, item=item.item),
                item_namespace=item.item_namespace)
        binding, namespace = read_variable(ref)
        return CallVariable(binding=binding, item_namespace=namespace)

    inputs: list[CallAssociation | CallInputMapping] = []
    outputs: list[CallAssociation | CallOutputMapping] = []
    collections: dict[bool, CallCollection] = {}
    for sending, links in ((True, input_links), (False, output_links)):
        loop = loop_items.get(sending)
        for link in links:
            sources = link.findall(bpmn + "sourceRef")
            targets = link.findall(bpmn + "targetRef")
            transforms = link.findall(bpmn + "transformation")
            assignments = link.findall(bpmn + "assignment")
            mapped = bool(transforms or assignments)
            if (len(targets) != 1 or len(transforms) > 1 or not mapped and len(sources) != 1
                    or list(link) != [*sources, *targets, *transforms, *assignments]
                    or any(len(ref) or ref.attrib or not (ref.text or "").strip() for ref in [*sources, *targets])):
                raise ValueError(f"{element.get('id', '')}: invalid BPMN Call Activity data association")
            source_refs = [(source.text or "").strip() for source in sources]
            target = (targets[0].text or "").strip()
            identity = link.get("id")
            if loop is not None and (loop[0] == target if sending else loop[0] in source_refs):
                if mapped or sending in collections or read_collection is None:
                    raise ValueError(f"{element.get('id', '')}: use one direct association for each BPMN call collection")
                collection, owner = read_collection(source_refs[0] if sending else target)
                collections[sending] = CallCollection(association_id=identity, port_ref=loop[0], item=loop[1],
                    collection=collection, data_object_owner=owner)
                continue
            if not mapped:
                source, = source_refs
                external, port_ref = (source, target) if sending else (target, source)
                variable = scope_variable(external, sending)
                direct = CallAssociation(id=identity, port_ref=port_ref, target=variable.binding,
                    item_namespace=variable.item_namespace)
                (inputs if sending else outputs).append(direct)
            else:
                mapping = read_mapping(transforms[0] if transforms else None, assignments)
                if sending:
                    inputs.append(CallInputMapping(id=identity, port_ref=target,
                        sources=[scope_variable(ref, sending) for ref in source_refs], mapping=mapping))
                else:
                    outputs.append(CallOutputMapping(id=identity, source_refs=source_refs,
                        destination=scope_variable(target, sending), mapping=mapping))
    if collections.keys() != loop_items.keys():
        raise ValueError(f"{element.get('id', '')}: missing BPMN call collection association")
    return CallData(specification=spec, inputs=inputs, outputs=outputs,
        collection_input=collections.get(True), collection_output=collections.get(False))


def write_io_specification(owner: ET.Element, spec: IOSpecification, bpmn: str, namespace: str) -> None:
    element = ET.SubElement(owner, bpmn + "ioSpecification", {"id": spec.id} if spec.id is not None else {})
    for tag, ports in (("dataInput", spec.inputs), ("dataOutput", spec.outputs)):
        for port in ports:
            attributes = {"id": port.id, "name": port.name, "itemSubjectRef": "item:" + port.item.item_ref,
                "xmlns:item": port.item_namespace or namespace}
            if port.item.collection:
                attributes["isCollection"] = "true"
            ET.SubElement(element, bpmn + tag, attributes)
    directions: tuple[tuple[Literal["input", "output"], list[IOSet]], ...] = (
        ("input", spec.input_sets), ("output", spec.output_sets))
    for direction, groups in directions:
        for group in groups:
            attributes = {key: value for key, value in (("id", group.id), ("name", group.name)) if value is not None}
            node = ET.SubElement(element, bpmn + direction + "Set", attributes)
            for tag, refs in zip(_set_tags(bpmn, direction), (group.refs, group.optional, group.opposite_refs), strict=True):
                for reference in refs:
                    ET.SubElement(node, tag).text = reference


def write_call_data(owner: ET.Element, binding: CallData, bpmn: str, namespace: str) -> None:
    write_io_specification(owner, binding.specification, bpmn, namespace)
    for sending, links in ((True, binding.inputs), (False, binding.outputs)):
        name = "dataInputAssociation" if sending else "dataOutputAssociation"
        loop = binding.collection_input if sending else binding.collection_output
        if loop is not None:
            association = ET.SubElement(owner, bpmn + name, {"id": loop.association_id} if loop.association_id is not None else {})
            external = loop.collection.binding.ref
            source, target = (external, loop.port_ref) if sending else (loop.port_ref, external)
            ET.SubElement(association, bpmn + "sourceRef").text = source
            ET.SubElement(association, bpmn + "targetRef").text = target
        for link in links:
            association = ET.SubElement(owner, bpmn + name, {"id": link.id} if link.id is not None else {})
            if isinstance(link, CallAssociation):
                external = link.target.ref
                sources, destination = ([external], link.port_ref) if sending else ([link.port_ref], external)
            elif isinstance(link, CallInputMapping):
                sources, destination = [source.binding.ref for source in link.sources], link.port_ref
            else:
                sources, destination = link.source_refs, link.destination.binding.ref
            for source in sources:
                ET.SubElement(association, bpmn + "sourceRef").text = source
            ET.SubElement(association, bpmn + "targetRef").text = destination
            if not isinstance(link, CallAssociation):
                expression = link.mapping.transform
                write_association_expressions(association, bpmn, expression.expression if expression else None,
                    expression.expression_ref if expression else None, expression.namespaces if expression else {},
                    link.mapping.assignments)
