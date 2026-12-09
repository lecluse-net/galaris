"""A populated column/contract rename preserves content, history, policy and runs."""

import json

import pytest

from app.process.document_format_migration import rename_bpmn, rename_graph


def old_workflow():
    variables = [{"name": "report", "type": "Document", "nullable": True, "document_type": "data"},
        {"name": "payload", "type": "object", "nullable": True,
         "default": {"type": "object", "value": {"document_type": "user-owned"}}}]
    graph = {"schema_version": "galaris.bpmn/v2", "variables": variables, "nodes": []}
    settings = json.dumps({key: value for key, value in graph.items() if key != "nodes"})
    xml = ('<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL" '
        'xmlns:g="https://galaris.ai/bpmn/v1"><!-- preserve layout and comments -->'
        '<bpmn:process id="synthetic"><bpmn:extensionElements><g:workflow label="x > y"><![CDATA['
        + settings + ']]></g:workflow></bpmn:extensionElements></bpmn:process></bpmn:definitions>')
    return graph, xml


def test_only_format_constraints_change_in_bpmn_and_frozen_graphs():
    graph, xml = old_workflow()
    migrated = rename_graph(graph)
    assert migrated["variables"][0]["document_format"] == "data"
    assert "document_type" not in migrated["variables"][0]
    assert migrated["variables"][1] == graph["variables"][1]
    result = rename_bpmn(xml)
    assert result.startswith(xml.split('<![CDATA[')[0])
    assert result.endswith(xml.split(']]>')[1])
    assert '"document_format": "data"' in result
    assert '"document_type": "user-owned"' in result
    assert rename_bpmn(result) == result and rename_graph(migrated) == migrated
    broken = {"variables": [{"document_type": "text", "document_format": "data"}]}
    with pytest.raises(ValueError, match="Conflicting"):
        rename_graph(broken)
    assert broken["variables"][0]["document_type"] == "text"
