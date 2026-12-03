from datetime import datetime, timedelta, timezone
from xml.etree import ElementTree as ET

import pytest

from app.process import bpmn_convergence, native_engine, process_service, registry
from app.process.bpmn import BPMN, DC, DI, Flow, compile_bpmn, to_bpmn
from app.process.bpmn_document import edit_document_graph
from app.process.bpmn_imports import snapshot_sources
from app.process.engine import ProcessEngineError
from app.process.native_definitions import DefinitionConflictError, create, read, update, validate_bpmn_document, validate_revision
from app.process.native_runs import inspect_run

from .test_native_bpmn import finish_run, native as native
from .test_wait_events import armed, launch


LINK_PATH = """
  <startEvent id="enter"/>
  <intermediateThrowEvent id="milestone" name="Reviewed"/>
  <intermediateThrowEvent id="outgoing" name="Handoff">
    <linkEventDefinition name="handoff" id="outgoing_definition">
      <target>local:incoming_definition</target>
    </linkEventDefinition>
  </intermediateThrowEvent>
  <intermediateCatchEvent id="incoming" name="Handoff">
    <eventDefinitionRef>local:incoming_definition</eventDefinitionRef>
  </intermediateCatchEvent>
  <endEvent id="leave"/>
  <sequenceFlow id="review" sourceRef="enter" targetRef="milestone"/>
  <sequenceFlow id="send" sourceRef="milestone" targetRef="outgoing"/>
  <sequenceFlow id="resume" sourceRef="incoming" targetRef="leave"/>
"""

SHARED_LINK = """
  <linkEventDefinition name="handoff" id="incoming_definition">
    <source>local:outgoing_definition</source>
  </linkEventDefinition>
"""

NOTICE = '<signal id="Notice"/>'
NOTICE_DEFINITION = '<signalEventDefinition id="AuditNotice" signalRef="local:Notice"/>'


def with_link_notice(path: str) -> str:
    return path.replace('</linkEventDefinition>\n  </intermediateThrowEvent>',
        f'</linkEventDefinition>{NOTICE_DEFINITION}\n  </intermediateThrowEvent>', 1)


def process_xml(elements: str, definitions: str = "") -> str:
    return f'''<definitions xmlns="{BPMN}" xmlns:local="urn:synthetic:links" targetNamespace="urn:synthetic:links">
      {definitions}<process id="test_links" isExecutable="true">{elements}</process>
    </definitions>'''


@pytest.mark.parametrize("multiple", [False, True], ids=["link", "link-and-signal"])
def test_none_and_link_events_keep_their_definitions_on_export_and_structural_edit(multiple):
    xml = process_xml(with_link_notice(LINK_PATH), SHARED_LINK + NOTICE) if multiple else process_xml(LINK_PATH, SHARED_LINK)
    graph = compile_bpmn(xml)
    assert [node.kind for node in graph.nodes] == ["start", "event_none", "multiple_throw" if multiple else "link_throw", "link_catch", "end"]
    assert graph.link_targets() == {"outgoing": "incoming"}
    exported = to_bpmn(graph)
    root = ET.fromstring(exported)
    assert len(root.findall(f".//{{{BPMN}}}sequenceFlow")) == 3
    milestone = root.find(f".//{{{BPMN}}}intermediateThrowEvent[@id='milestone']")
    assert milestone is not None and not any(child.tag.endswith("EventDefinition") for child in milestone)
    for node in ("milestone", "outgoing", "incoming"):
        bounds = root.find(f".//{{{DI}}}BPMNShape[@bpmnElement='{node}']/{{{DC}}}Bounds")
        assert bounds is not None and bounds.get("width") == bounds.get("height")
    assert compile_bpmn(exported).model_dump() == graph.model_dump()

    graph.flows.remove(graph.flows[-1])
    graph.flows.append(Flow(id="finish", source="incoming", target="leave"))
    edited = edit_document_graph(xml, graph, "test_links")
    assert compile_bpmn(edited).model_dump() == graph.model_dump()
    assert ET.fromstring(edited).find(f"{{{BPMN}}}linkEventDefinition[@id='incoming_definition']") is not None


@pytest.mark.parametrize(("old", "new", "error"), [
    ("local:incoming_definition</target>", "local:outgoing_definition</target>", "matching events"),
    ('name="handoff" id="outgoing_definition"', 'name="unmatched" id="outgoing_definition"', "same process scope"),
    ('sourceRef="incoming" targetRef="leave"', 'sourceRef="outgoing" targetRef="leave"', "throwing Link"),
    ('targetRef="outgoing"', 'targetRef="incoming"', "throwing Link"),
    ('intermediateThrowEvent id="milestone"', 'intermediateCatchEvent id="milestone"', "requires an event definition"),
])
def test_invalid_link_event_wiring_is_rejected(old, new, error):
    with pytest.raises(ValueError, match=error):
        compile_bpmn(process_xml(LINK_PATH.replace(old, new), SHARED_LINK))


@pytest.mark.parametrize(("old", "new", "error"), [
    ("local:incoming_definition</target>", "local:outgoing_definition</target>", "matching Link"),
    ('name="handoff" id="outgoing_definition"', 'name="other" id="outgoing_definition"', "same process scope"),
    ('sourceRef="incoming" targetRef="leave"', 'sourceRef="outgoing" targetRef="leave"', "throwing Link"),
    ('<sequenceFlow id="send" sourceRef="milestone" targetRef="outgoing"/>', "", "throwing Link"),
    ('<sequenceFlow id="send" sourceRef="milestone" targetRef="outgoing"/>',
        '<sequenceFlow id="send" sourceRef="milestone" targetRef="outgoing"/>'
        '<sequenceFlow id="extra" sourceRef="milestone" targetRef="incoming"/>', "catching Link"),
    ('<sequenceFlow id="resume" sourceRef="incoming" targetRef="leave"/>', "", "catching Link"),
    ('<endEvent id="leave"/>', '<endEvent id="leave"><linkEventDefinition name="handoff"/></endEvent>', "intermediate"),
    ('<endEvent id="leave"/>', '<endEvent id="leave"/>'
        '<intermediateCatchEvent id="extra"><linkEventDefinition name="handoff"/></intermediateCatchEvent>'
        '<sequenceFlow id="resume_extra" sourceRef="extra" targetRef="leave"/>', "unique catching event"),
    ('name="handoff" id="outgoing_definition"', 'name="" id="outgoing_definition"', "requires a name"),
])
def test_model_import_checks_link_events_without_compiling_the_process(old, new, error):
    xml = process_xml(LINK_PATH.replace(old, new).replace("<startEvent", "<manualTask", 1), SHARED_LINK)
    with pytest.raises(ValueError, match=error):
        validate_bpmn_document(xml)


def test_link_groups_can_be_repeated_at_different_process_levels_but_cannot_cross_them():
    nested = LINK_PATH.replace("id=\"", "id=\"nested_").replace('Ref="', 'Ref="nested_').replace(
        "local:incoming_definition", "local:nested_incoming_definition")
    declaration = SHARED_LINK.replace('id="incoming_definition"', 'id="nested_incoming_definition"').replace(
        "local:outgoing_definition", "local:nested_outgoing_definition")
    xml = process_xml(LINK_PATH + f'<subProcess id="Nested">{nested}</subProcess>', SHARED_LINK + declaration)
    assert validate_bpmn_document(xml) == xml
    invalid = xml.replace("local:nested_incoming_definition</target>", "local:incoming_definition</target>")
    with pytest.raises(ValueError, match=r"nested_outgoing.*matching Link.*same process scope"):
        validate_bpmn_document(invalid)


def imported_link_model():
    shared = SHARED_LINK.replace("<source>local:outgoing_definition</source>", "")
    library = f'<definitions xmlns="{BPMN}" targetNamespace="urn:synthetic:library">{shared}</definitions>'
    declaration = f'<import importType="{BPMN}" namespace="urn:synthetic:library" location="library.bpmn"/>'
    xml = process_xml(LINK_PATH.replace("local:incoming_definition", "library:incoming_definition"), declaration).replace(
        'targetNamespace="urn:synthetic:links"', 'targetNamespace="urn:synthetic:links" xmlns:library="urn:synthetic:library"')
    return xml, {"library.bpmn": library}


@pytest.mark.asyncio
async def test_model_revalidates_imported_link_definitions_before_replacing_a_revision(db, native):
    owner, _ = native
    xml, imports = imported_link_model()
    record = await create(actor_agent_id=owner.id, title="Synthetic Link model", xml=xml, imports=imports)
    invalid_library = imports["library.bpmn"].replace('name="handoff"', 'name="unmatched"')
    with pytest.raises(ValueError, match="same process scope"):
        await update(record.code, owner.id, expected_revision=1, xml=xml, imports={"library.bpmn": invalid_library})
    restored = await read(record.code, owner.id, include_imports=True)
    assert (restored["revision"], restored["xml"], restored["imports"]) == (1, xml, imports)


@pytest.mark.asyncio
@pytest.mark.parametrize("multiple", [False, True], ids=["link", "link-and-signal"])
async def test_qualified_links_keep_their_identity_through_edit_and_execution(db, native, multiple):
    owner, reader = native
    xml, imports = imported_link_model()
    if multiple:
        xml = with_link_notice(xml).replace('<process id="test_links"', NOTICE + '<process id="test_links"')
    xml = xml.replace("library:incoming_definition", "library:outgoing_definition")
    # The library declares the reverse association to the inline definition
    # in the main file. Its own definition uses the same local identifier.
    imports["library.bpmn"] = imports["library.bpmn"].replace(
        'targetNamespace="urn:synthetic:library">',
        f'xmlns:main="urn:synthetic:links" targetNamespace="urn:synthetic:library">'
        f'<import importType="{BPMN}" namespace="urn:synthetic:links" location="model.bpmn"/>',
    ).replace('id="incoming_definition">', 'id="outgoing_definition"><source>main:outgoing_definition</source>')
    arguments = {"imports": imports, "location": "model.bpmn"}
    record = await create(actor_agent_id=owner.id, title="Synthetic qualified Links", xml=xml, **arguments)
    opened = await read(record.code, owner.id, include_imports=True)
    graph = compile_bpmn(opened["xml"], sources=snapshot_sources(opened))
    assert graph.link_targets() == {"outgoing": "incoming"}
    graph.flows[-1] = Flow(id="finish", source="incoming", target="leave")
    graph.node("outgoing").title = "Dispatch after review"
    draft = {"expected_revision": 1, "graph": graph, "xml": None, "process_ref": None,
        "imports": None, "location": None}
    with pytest.raises(PermissionError):
        await validate_revision(record.code, reader.id, **draft)
    checked_xml, checked_graph = await validate_revision(record.code, owner.id, **(draft | {"graph": None, "xml": xml}))
    assert checked_xml == xml
    assert checked_graph.link_targets() == {"outgoing": "incoming"}
    prepared, prepared_graph = await validate_revision(record.code, owner.id, **draft)
    assert prepared_graph is not None and prepared_graph.link_targets() == {"outgoing": "incoming"}
    assert (await read(record.code, owner.id))["xml"] == xml
    updated = await update(record.code, owner.id, expected_revision=1, graph=graph)
    with pytest.raises(DefinitionConflictError):
        await validate_revision(record.code, owner.id, **draft)

    stored = await read(record.code, owner.id, include_imports=True)
    root = ET.fromstring(stored["xml"])
    assert (stored["revision"], stored["xml"], stored["imports"]) == (2, prepared, imports)
    assert root.find(f".//{{{BPMN}}}sequenceFlow[@id='finish']") is not None
    assert root.findtext(f".//{{{BPMN}}}eventDefinitionRef") == "library:outgoing_definition"
    assert root.findtext(f".//{{{BPMN}}}linkEventDefinition/{{{BPMN}}}target") == "library:outgoing_definition"
    assert updated["graph"] == graph.model_dump(mode="json")

    disconnected = graph.model_copy(deep=True)
    disconnected.nodes = [node for node in disconnected.nodes if node.id not in {"incoming", "outgoing"}]
    disconnected.flows = [graph.flows[0], Flow(id="finish", source="milestone", target="leave")]
    with pytest.raises(ValueError, match=r"Invalid imported BPMN source.*main:outgoing_definition"):
        await update(record.code, owner.id, expected_revision=2, graph=disconnected)

    launch = await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    result = await finish_run(db, launch.run_id)
    assert result.status == "success", result.error_message
    run = await inspect_run(launch.run_id, owner.id)
    assert [node["node_key"] for node in run["nodes"]] == ["enter", "milestone", "outgoing", "incoming", "leave"]


def test_edit_rejects_removal_of_a_link_definition_referenced_by_the_document():
    xml = process_xml(LINK_PATH, SHARED_LINK)
    graph = compile_bpmn(xml)
    graph.nodes = [graph.node("enter"), graph.node("leave")]
    graph.flows = [Flow(id="direct", source="enter", target="leave")]
    with pytest.raises(ValueError, match="outgoing_definition is still referenced"):
        edit_document_graph(xml, graph, "test_links")


def test_renaming_inlined_link_events_preserves_definition_documentation_and_references():
    xml = process_xml(LINK_PATH.replace('<eventDefinitionRef>local:incoming_definition</eventDefinitionRef>', SHARED_LINK)
        .replace('<target>local:incoming_definition</target>', '''<documentation>Resume processing.</documentation>
          <target>local:incoming_definition</target>'''))
    graph = compile_bpmn(xml)
    for node in graph.nodes:
        if node.link_event is not None:
            node.link_event = node.link_event.model_copy(update={"name": "new destination"})
    edited = edit_document_graph(xml, graph, "test_links")
    assert compile_bpmn(edited).model_dump() == graph.model_dump()
    definition = ET.fromstring(edited).find(f".//{{{BPMN}}}linkEventDefinition[@id='outgoing_definition']")
    assert definition is not None
    assert definition.findtext(f"{{{BPMN}}}documentation") == "Resume processing."
    assert definition.findtext(f"{{{BPMN}}}target") == "local:incoming_definition"


@pytest.mark.asyncio
async def test_links_inside_an_embedded_process_route_to_one_catch_per_token(db, native):
    owner, _ = native
    body = LINK_PATH.replace('<startEvent id="enter"/>', '<subProcess id="enter"/>').replace('<endEvent id="leave"/>',
        '<subProcess id="leave"/>') + '''
      <intermediateThrowEvent id="alternate"><linkEventDefinition name="handoff"/></intermediateThrowEvent>
      <sequenceFlow id="second_path" sourceRef="enter" targetRef="alternate"/>
    '''
    outer = f'''<startEvent id="start"/><subProcess id="body">{body}</subProcess><endEvent id="end"/>
      <sequenceFlow id="start_body" sourceRef="start" targetRef="body"/>
      <sequenceFlow id="finish_body" sourceRef="body" targetRef="end"/>'''
    run_id = await launch(owner, compile_bpmn(process_xml(outer, SHARED_LINK)))
    result = await finish_run(db, run_id)
    assert result.status == "success", result.error_message
    run = await inspect_run(run_id, owner.id)
    keys = [node["node_key"] for node in run["nodes"]]
    assert sorted(keys) == sorted(["start", "body", "enter", "milestone", "outgoing", "alternate",
        "incoming", "incoming", "leave", "leave", "end"])


@pytest.mark.asyncio
@pytest.mark.parametrize("gateway", ["inclusive", "parallel"])
async def test_join_waits_for_the_path_that_reaches_it_through_a_link(db, native, monkeypatch, gateway):
    owner, _ = native
    owner_id = owner.id
    at = datetime(2026, 1, 1, tzinfo=timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: at)
    body = LINK_PATH.replace('<endEvent id="leave"/>', f'''
        <parallelGateway id="split"/><{gateway}Gateway id="join"/><endEvent id="leave"/>
        <intermediateCatchEvent id="timer"><timerEventDefinition><timeDuration>PT5S</timeDuration></timerEventDefinition></intermediateCatchEvent>
        <sequenceFlow id="branch" sourceRef="enter" targetRef="split"/>
        <sequenceFlow id="fast" sourceRef="split" targetRef="join"/>
        <sequenceFlow id="slow" sourceRef="split" targetRef="timer"/>
        <sequenceFlow id="finish" sourceRef="join" targetRef="leave"/>
    ''').replace('sourceRef="enter" targetRef="milestone"', 'sourceRef="timer" targetRef="milestone"'
    ).replace('sourceRef="incoming" targetRef="leave"', 'sourceRef="incoming" targetRef="join"')
    run_id = await launch(owner, compile_bpmn(process_xml(body, SHARED_LINK)))
    await armed(db, run_id, "timer")
    await armed(db, run_id, "join")
    waiting = await inspect_run(run_id, owner_id)
    assert waiting["node_statuses"].get("leave") is None
    [original] = [node for node in waiting["nodes"] if node["node_key"] == "join"]
    assert original["status"] == "waiting"

    with monkeypatch.context() as unavailable:
        unavailable.setattr(bpmn_convergence, "runtime_binary", lambda _feature: None)
        with pytest.raises(ProcessEngineError, match="native BPMN convergence") as failure:
            await process_service.refresh_run(run_id)
        assert failure.value.retryable
    after_failure = await inspect_run(run_id, owner_id)
    assert after_failure["status"] not in process_service.TERMINAL_STATUSES
    assert after_failure["nodes"] == waiting["nodes"]

    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    at += timedelta(seconds=6)
    result = await finish_run(db, run_id)
    assert result.status == "success", result.error_message
    run = await inspect_run(run_id, owner_id)
    assert run["node_statuses"]["incoming"] == "success"
    arrivals = [node for node in run["nodes"] if node["node_key"] == "join"]
    assert len(arrivals) == 2 and all(node["status"] == "success" for node in arrivals)
    assert original["id"] in {node["id"] for node in arrivals}
    assert [node["node_key"] for node in run["nodes"]].count("leave") == 1
    await process_service.refresh_run(run_id)
    assert (await inspect_run(run_id, owner_id))["nodes"] == run["nodes"]
