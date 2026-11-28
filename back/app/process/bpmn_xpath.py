"""XPath 1.0 formal expressions over the process's local data."""

from decimal import Decimal
from functools import lru_cache
from math import isfinite
from typing import Any, Literal, cast
from xml.etree import ElementTree as ET

from elementpath import ElementNode, Selector, XPathContext, XPathFunction
from elementpath.exceptions import ElementPathError

from .bpmn_xpath_comparison import BpmnXPathParser



@lru_cache(maxsize=128)
def compile_xpath(expression: str) -> Selector:
    try:
        return Selector(expression, parser=BpmnXPathParser)
    except (ElementPathError, RecursionError) as error:
        raise ValueError(f"Invalid BPMN XPath expression: {error}") from error


BPMN_XPATH_NAMESPACE = "http://www.omg.org/spec/BPMN/20100524/MODEL"


def _write_value(node: ET.Element, value: Any, indexed: dict[ET.Element, Any] | None = None
                 ) -> str | int | float | bool | list[ET.Element]:
    if indexed is not None:
        indexed[node] = value
    if isinstance(value, dict):
        for name, entry in cast(dict[str, Any], value).items():
            _write_value(ET.SubElement(node, "field", {"name": name}), entry, indexed)
        return [node]
    if isinstance(value, list):
        for entry in cast(list[Any], value):
            _write_value(ET.SubElement(node, "item"), entry, indexed)
        return list(node)
    if value is None:
        return []
    if isinstance(value, bool):
        node.text = "true" if value else "false"
        return value
    if isinstance(value, (str, int, float)):
        node.text = str(value)
        return value
    raise ValueError("Unsupported value for a BPMN XPath expression")


def _select(expression: str, root: ET.Element, variables: dict[str, Any], label: str, *,
            selector: Selector | None = None, scalar: bool = False) -> object:
    selector = selector or compile_xpath(expression)
    try:
        if scalar:
            return selector.root_token.evaluate(XPathContext(root, variables=variables))
        return selector.select(root, variables=variables)
    except (ElementPathError, RecursionError, TypeError, ValueError) as error:
        raise ValueError(f"BPMN XPath {label} failed: {error}") from error


def _evaluate(expression: str, data: dict[str, Any], label: str, loop_counter: int | None = None) -> object:
    root = ET.Element("data")
    variables = {name: _write_value(ET.SubElement(root, "variable", {"name": name}), value)
        for name, value in data.items()}
    if loop_counter is not None:
        variables["loopCounter"] = loop_counter
    return _select(expression, root, variables, label, scalar=True)


def evaluate_condition(expression: str, data: dict[str, Any], *, loop_counter: int | None = None) -> bool:
    label = "gateway condition" if loop_counter is None else "loop condition"
    result = _evaluate(expression, data, label, loop_counter)
    if not isinstance(result, bool):
        raise ValueError(f"The BPMN XPath {label} must return a Boolean")
    return result


def evaluate_timer_expression(expression: str, data: dict[str, Any]) -> str:
    result = _evaluate(expression, data, "timer expression")
    if not isinstance(result, str) or not result.strip():
        raise ValueError("The BPMN XPath timer expression must return an ISO 8601 string")
    return result.strip()


def evaluate_loop_condition(expression: str, data: dict[str, Any], completed: int) -> bool:
    return evaluate_condition(expression, data, loop_counter=completed)


CorrelationScalar = tuple[Literal["string", "boolean", "number"], str | bool | int | float]


def _correlation_scalar(result: object, structure: str | None) -> CorrelationScalar:
    if isinstance(result, str) and structure in {None, "string"}:
        return ("string", result)
    if isinstance(result, bool) and structure in {None, "boolean"}:
        return ("boolean", result)
    if type(result) is int and structure in {None, "integer", "double"}:
        return ("number", result)
    if isinstance(result, float) and isfinite(result) and (structure in {None, "double"}
            or structure == "integer" and result.is_integer()):
        return ("number", result)
    raise ValueError("A BPMN correlation expression must return a scalar of the declared type")


def correlate_message(expression: str, payload: Any, structure: str | None) -> CorrelationScalar:
    message = ET.Element("message")
    value = _write_value(message, payload)
    return _correlation_scalar(_select(expression, message, {"payload": value}, "messagePath", scalar=True), structure)


def correlate_context(expression: str, data: dict[str, Any], structure: str | None) -> CorrelationScalar:
    return _correlation_scalar(_evaluate(expression, data, "dataPath"), structure)


class AssociationXPathParser(BpmnXPathParser):
    DEFAULT_NAMESPACES = {**BpmnXPathParser.DEFAULT_NAMESPACES, "bpmn": BPMN_XPATH_NAMESPACE}
    PATH_STEP_SYMBOLS = BpmnXPathParser.PATH_STEP_SYMBOLS | {
        "getProcessProperty", "getDataInput", "getDataOutput", "getActivityInstanceAttribute",
    }


def _association_nodes(token: XPathFunction, context: XPathContext | None, tag: str) -> list[ElementNode]:
    if context is None:
        raise token.missing_context()
    name = token.get_argument(context, cls=str)
    root = context.root
    if root is None:
        return []
    for node in reversed(list(root)):
        if isinstance(node, ElementNode) and node.name == tag:
            element = cast(ET.Element, node.value)
            if element.get("name") == name or element.get("ref") == name:
                return [node]
    return []


def _process_property(token: XPathFunction, context: XPathContext | None = None) -> list[ElementNode]:
    return _association_nodes(token, context, "property")


def _data_output(token: XPathFunction, context: XPathContext | None = None) -> list[ElementNode]:
    return _association_nodes(token, context, "dataOutput")


def _data_input(token: XPathFunction, context: XPathContext | None = None) -> list[ElementNode]:
    return _association_nodes(token, context, "dataInput")


def _activity_instance_attribute(token: XPathFunction, context: XPathContext | None = None) -> int | list[ElementNode]:
    activity = token.get_argument(context, cls=str)
    name = token.get_argument(context, index=1, cls=str)
    if context is not None and context.root is not None and isinstance(name, str):
        for node in context.root:
            if isinstance(node, ElementNode) and node.name == "activity":
                element = cast(ET.Element, node.value)
                if activity in (element.get("name"), element.get("ref")) and name not in {"name", "ref"}:
                    if (value := element.get(name)) is not None:
                        return int(value)
    return []


for _symbol, _parameters, _evaluate_function in (
    ("getProcessProperty", 1, _process_property), ("getDataInput", 1, _data_input), ("getDataOutput", 1, _data_output),
    ("getActivityInstanceAttribute", 2, _activity_instance_attribute),
):
    for _prefix in (None, "bpmn"):
        # The XPath 1.0 parser registers extension functions on the parser class.
        _token = AssociationXPathParser.function(_symbol, prefix=_prefix, nargs=_parameters)
        setattr(_token, "evaluate", _evaluate_function)


@lru_cache(maxsize=128)
def compile_association_xpath(expression: str, namespaces: tuple[tuple[str, str], ...]) -> Selector:
    try:
        return Selector(expression, namespaces=dict(namespaces), parser=AssociationXPathParser)
    except (ElementPathError, RecursionError) as error:
        raise ValueError(f"Invalid BPMN XPath association expression: {error}") from error


AssociationExpression = tuple[str, tuple[tuple[str, str], ...]]


def association_variables(expression: AssociationExpression) -> set[str]:
    selector = compile_association_xpath(*expression)
    return {token.value for token in selector.root_token.iter() if token.symbol == "$" and isinstance(token.value, str)}


class AssociationContext:
    def __init__(self, data: dict[str, Any], properties: dict[str, tuple[str, str]],
                 output: tuple[str, str, Any] | None) -> None:
        self.root = ET.Element("data")
        self.indexed: dict[ET.Element, Any] = {}
        self.variables: dict[str, Any] = {}
        self.properties: dict[str, ET.Element] = {}
        for variable, value in data.items():
            identity, name = properties.get(variable, (variable, variable))
            node = ET.SubElement(self.root, "property", {"ref": identity, "name": name})
            self.properties[variable] = node
            self.variables[variable] = _write_value(node, value, self.indexed)
            self.variables[name] = self.variables[variable]
        if output is not None:
            identity, name, value = output
            self.add_output(identity, name, value, variable="payload")

    def add_output(self, identity: str, name: str, value: Any, *, variable: str) -> None:
        node = ET.SubElement(self.root, "dataOutput", {"ref": identity, "name": name})
        self.variables[variable] = _write_value(node, value, self.indexed)

    def add_input(self, identity: str, name: str, value: Any) -> ET.Element:
        node = ET.SubElement(self.root, "dataInput", {"ref": identity, "name": name})
        self.variables[name] = _write_value(node, value, self.indexed)
        return node

    def set_activity_attributes(self, identity: str, name: str, attributes: dict[str, int]) -> None:
        ET.SubElement(self.root, "activity", {"ref": identity, "name": name,
            **{key: str(value) for key, value in attributes.items()}})
        self.variables.update(attributes)

    def _select(self, expression: AssociationExpression, label: str) -> object:
        text, namespaces = expression
        return _select(text, self.root, self.variables, label, selector=compile_association_xpath(text, namespaces))

    def value(self, expression: AssociationExpression, *, collection: bool = False, required: bool = False) -> Any:
        result = self._select(expression, "association source")
        if not isinstance(result, list):
            return result
        if not result and required:
            raise ValueError("A BPMN assignment source must select a value")
        selected: list[Any] = []
        for node in cast(list[Any], result):
            if isinstance(node, ET.Element):
                element = cast(ET.Element, node)
                if element not in self.indexed:
                    raise ValueError("A BPMN association source must select a data value")
                selected.append(self.indexed[element])
            else:
                selected.append(node)
        if len(selected) == 1:
            value: Any = selected[0]
            if not collection:
                return value
            if isinstance(value, list):
                return cast(list[Any], value)
        return selected

    def boolean(self, expression: AssociationExpression, label: str) -> bool:
        result = self._select(expression, label)
        if not isinstance(result, bool):
            raise ValueError(f"The BPMN XPath {label} must return a Boolean")
        return result

    def non_negative_integer(self, expression: AssociationExpression, label: str, maximum: int) -> int:
        value = self._select(expression, label)
        if isinstance(value, (int, float, Decimal)) and not isinstance(value, bool):
            try:
                integer = int(value)
            except (ValueError, OverflowError):
                pass
            else:
                if integer == value and 0 <= integer <= maximum:
                    return integer
        raise ValueError(f"The BPMN XPath {label} must return a non-negative integer up to {maximum}")

    def assign(self, target: ET.Element, destination: AssociationExpression, value: Any) -> Any:
        result = self._select(destination, "assignment target")
        nodes = cast(list[object], result) if isinstance(result, list) else []
        if len(nodes) != 1:
            raise ValueError("A BPMN assignment must select one writable target element")
        selected = nodes[0]
        if not isinstance(selected, ET.Element) or selected not in target.iter():
            raise ValueError("A BPMN assignment must select an element of the association target")
        return self._replace_value(target, cast(ET.Element, selected), value)

    def _replace_value(self, parent: ET.Element, target: ET.Element, value: Any) -> Any:
        if parent is target:
            return value
        for position, child in enumerate(parent):
            if target in child.iter():
                replacement = self._replace_value(child, target, value)
                current = self.indexed[parent]
                if child.tag == "field":
                    return {**cast(dict[str, Any], current), child.attrib["name"]: replacement}
                updated = cast(list[Any], current).copy()
                updated[position] = replacement
                return updated
        raise ValueError("A BPMN assignment target has no writable value")
