"""Read v2 Document-era data declarations without rewriting the Process XML."""

import json
from typing import Any, cast
from xml.etree import ElementTree as ET

from .values import Variable, validate_declarations


_ACTIVITIES = frozenset({"task", "userTask", "serviceTask", "scriptTask", "callActivity"})


def _object(element: ET.Element) -> dict[str, Any]:
    value: object = json.loads(element.text or "{}")
    if not isinstance(value, dict):
        raise ValueError("Historic BPMN port settings require a JSON object")
    return cast(dict[str, Any], value)


def restore_document_ports(process: ET.Element, *, bpmn: str, galaris: str) -> None:
    """Restore the declarations of standalone graphs written before the registry."""
    settings = process.find(bpmn + "extensionElements/" + galaris + "workflow")
    if settings is None:
        return
    properties = _object(settings)
    if not {"inputs", "outputs"} & properties.keys():
        return
    if (properties.get("schema_version") != "galaris.bpmn/v2"
            or not {"inputs", "outputs"} <= properties.keys()
            or "variables" in properties or process.find(bpmn + "subProcess") is not None):
        raise ValueError("Unsupported historic BPMN port layout")
    registry: dict[str, Variable] = {}

    def select(raw: object) -> list[str]:
        if not isinstance(raw, list):
            raise ValueError("Historic BPMN ports must be variable lists")
        declarations = [Variable.model_validate(row) for row in cast(list[object], raw)]
        validate_declarations(declarations, path="process.historic_ports")
        for variable in declarations:
            previous = registry.setdefault(variable.name, variable)
            if previous != variable:
                raise ValueError("Conflicting historic BPMN declarations for one variable")
        return [variable.name for variable in declarations]

    inputs = select(properties.pop("inputs"))
    outputs = select(properties.pop("outputs"))
    for node in process:
        if not node.tag.startswith(bpmn):
            continue
        kind = node.tag.removeprefix(bpmn)
        if kind not in _ACTIVITIES and kind not in {"startEvent", "endEvent"}:
            continue
        extension = node.find(bpmn + "extensionElements")
        if extension is None or len(extension) != 1 or extension[0].tag != galaris + "config":
            raise ValueError("Historic BPMN ports require the original activity configuration")
        config = extension[0]
        payload = _object(config)
        if kind in _ACTIVITIES:
            if not {"inputs", "outputs"} <= payload.keys():
                raise ValueError("A historic BPMN activity requires both port declarations")
            selection = {"inputs": select(payload.pop("inputs")), "outputs": select(payload.pop("outputs"))}
        elif {"inputs", "outputs"} & payload.keys():
            raise ValueError("Historic BPMN process ports belong to the workflow declaration")
        else:
            selection = {"inputs": inputs} if kind == "startEvent" else {"outputs": outputs}
        config.text = json.dumps(payload)
        ports = ET.Element(galaris + "variables")
        ports.text = json.dumps(selection)
        extension.insert(0, ports)
    properties["variables"] = [declaration.model_dump(mode="json") for declaration in registry.values()]
    settings.text = json.dumps(properties)
