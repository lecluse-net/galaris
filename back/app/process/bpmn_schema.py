"""Validate a BPMN document against the locally installed OMG schemas."""

from functools import cache
from threading import Lock

from lxml import etree


_SCHEMA_PATH = "/opt/galaris-bpmn/BPMN20.xsd"
_SCHEMA_LOCK = Lock()


def _parser() -> etree.XMLParser:
    return etree.XMLParser(encoding="UTF-8", no_network=True, load_dtd=False, resolve_entities=False)


@cache
def _schema() -> etree.XMLSchema:
    return etree.XMLSchema(etree.parse(_SCHEMA_PATH, _parser()))


def validate_bpmn_schema(xml: str, location: str) -> None:
    """Check structure without loading schema hints or editing the document."""
    schema = _schema()
    try:
        root = etree.fromstring(xml.encode("utf-8"), _parser())
        # A shared XMLSchema stores its diagnostic log on the validator.
        with _SCHEMA_LOCK:
            schema.assertValid(root)
    except (etree.XMLSyntaxError, etree.DocumentInvalid) as error:
        issue = error.error_log.last_error
        detail = f" at line {issue.line}. {issue.message[:500]}" if issue is not None else ""
        raise ValueError(f"BPMN 2.0.2 XML Schema rejected {location}{detail}") from error
