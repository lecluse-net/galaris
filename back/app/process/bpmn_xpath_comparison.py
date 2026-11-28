"""XPath 1.0 equality and inequality for BPMN expressions."""

from copy import copy
from decimal import Decimal
from typing import Any, cast

from elementpath import XPath1Parser, XPathContext, XPathToken


class BpmnXPathParser(XPath1Parser):
    pass


for _comparison in ("=", "!="):
    _precedence = BpmnXPathParser.symbol_table[_comparison].lbp
    BpmnXPathParser.unregister(_comparison)
    BpmnXPathParser.infix(_comparison, bp=_precedence)


@BpmnXPathParser.method("=")
@BpmnXPathParser.method("!=")
def evaluate__equality(token: XPathToken, context: XPathContext | None = None) -> bool:
    # XPath 1.0 compares node sets with a number using each node's numeric
    # value. ElementPath's XPath 1.0 fallback compares the atomized values directly.
    left = token[0].evaluate(copy(context))
    right = token[1].evaluate(copy(context))

    def compare(a: object, b: object) -> bool:
        return a == b if token.symbol == "=" else a != b

    if isinstance(left, bool) or isinstance(right, bool):
        return compare(token.boolean_value(left), token.boolean_value(right))
    a = cast(list[Any], left) if isinstance(left, list) else [left]
    b = cast(list[Any], right) if isinstance(right, list) else [right]
    if isinstance(left, (int, float, Decimal)) or isinstance(right, (int, float, Decimal)):
        return any(compare(token.number_value(x), token.number_value(y)) for x in a for y in b)
    return any(compare(token.string_value(x), token.string_value(y)) for x in a for y in b)
