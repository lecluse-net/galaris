"""Differential compiler admission and atomic native Process source transfer."""

from datetime import datetime, timezone
from hashlib import sha256
import json
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest
from sqlalchemy import select, text

from app.agent import Agent, Title
from app.document import Document, DocumentRevision
from app.process import definition_migration
from app.process.bpmn import Flow, Node, Workflow, compile_bpmn, process_is_executable, to_bpmn
from app.process.dbadmin import register_dbadmin
from app.process.models import ProcessDefinition, ProcessDefinitionRevision, ProcessRun
from app.process.tests.test_native_bpmn import graph
from app.services import ServiceModel
from app.share import ShareGrant
from core.dbadmin import DbAdminActionStatus, DbAdminPhase, DbAdminRegistry, DbAdminVerdict, SchemaTransitionSet, orchestrator
from core.dbadmin.actions import run_actions, stage_actions
from core.dbadmin.models import DbAdminActionRecord
from core.native_runtime import RuntimeFeature, run_core_rule
from core.user import UserModel


KEY = "app.process.native_definition_storage"


def _compile(xml):
    raw = run_core_rule("process-legacy-definition-storage", {"operation": "compile", "xml": xml},
                       feature=RuntimeFeature.PROCESS_LEGACY_DEFINITION_STORAGE)
    return json.loads(raw)["workflow"]


def _loop(*, escaped=False):
    expression = r"{'synthetic': input.values}['synthe\x74ic']" if escaped else "{'synthetic': input.values}['synthetic']"
    return Workflow(nodes=[Node(id="begin", kind="start"),
        Node(id="loop", kind="for", body=graph(), config={"items": expression}),
        Node(id="finish", kind="end")],
        flows=[Flow(id="a", source="begin", target="loop"), Flow(id="b", source="loop", target="finish")])


def _parallel(tokens, *, legacy_join=False):
    return Workflow(schema_version="galaris.bpmn/v2" if tokens == "bpmn" else "galaris.bpmn/v1", token_semantics=tokens,
        nodes=[Node(id="begin", kind="start"), Node(id="fork", kind="parallel"),
               Node(id="left", kind="task", title="Branche gauche", config={"prompt": "Synthetic left"}),
               Node(id="right", kind="task", title="Branche droite", config={"prompt": "Synthetic right"}),
               Node(id="join", kind="parallel", config={"join_mode": "all"} if legacy_join else {}),
               Node(id="finish", kind="end")],
        flows=[Flow(id=f"edge_{i}", source=source, target=target) for i, (source, target) in enumerate([
            ("begin", "fork"), ("fork", "left"), ("fork", "right"), ("left", "join"), ("right", "join"), ("join", "finish"),
        ])])


def _assert_projection(xml):
    historical = compile_bpmn(xml)
    native = _compile(xml)
    assert native is not None
    assert (native["schema_version"], native["token_semantics"], native["execution_agent_id"]) == (
        historical.schema_version, historical.token_semantics, historical.execution_agent_id)
    assert native["nodes"] == [{name: getattr(node, name) for name in ("id", "kind", "title", "config", "x", "y")}
                               for node in historical.nodes]
    assert native["flows"] == [{"id": link.id, "source": link.source, "target": link.target, "loop_return": False}
                               for link in historical.flows]


def _document_ports_xml(code="legacy_document", *, conflict=False, previous=False):
    # Shape produced by the pre-Process Document writer. Unlike the new
    # writer, the declarations belong to both the process and each activity.
    ticket = {"name": "ticket", "type": "string", "nullable": False}
    review = {"name": "review", "type": "bool", "nullable": False}
    settings = json.dumps({"schema_version": "galaris.bpmn/v2", "actors": [], "execution_agent_id": None,
                           "inputs": [ticket], "outputs": [review]})
    activity = json.dumps({"inputs": [{**ticket, "type": "int"} if conflict else ticket], "outputs": [review],
                           "prompt": "Synthetic previous review" if previous else "Synthetic review"})
    return f"""<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
      xmlns:g="https://galaris.ai/bpmn/v1" targetNamespace="https://galaris.ai/bpmn/v1">
      <process id="{code}" isExecutable="true">
        <extensionElements><g:workflow>{settings}</g:workflow></extensionElements>
        <startEvent id="begin"><extensionElements><g:config>{{}}</g:config></extensionElements></startEvent>
        <task id="review_task"><extensionElements><g:config>{activity}</g:config></extensionElements></task>
        <endEvent id="finish"><extensionElements><g:config>{{}}</g:config></extensionElements></endEvent>
        <sequenceFlow id="first" sourceRef="begin" targetRef="review_task"/>
        <sequenceFlow id="last" sourceRef="review_task" targetRef="finish"/>
      </process></definitions>"""


def test_document_ports_restore_process_and_activity_selections_without_guessing_conflicting_types():
    xml = _document_ports_xml()
    historical = compile_bpmn(xml)
    assert historical.inputs == ["ticket"] and historical.outputs == ["review"]
    assert [(variable.name, variable.type) for variable in historical.variables] == [("ticket", "string"), ("review", "bool")]
    native = _compile(xml)
    assert native is not None
    assert native["variables"] == [variable.model_dump(mode="json") for variable in historical.variables]
    nodes = {node["id"]: node for node in native["nodes"]}
    for node in historical.nodes:
        assert nodes[node.id].get("inputs", []) == node.inputs
        assert nodes[node.id].get("outputs", []) == node.outputs
        assert nodes[node.id]["config"] == node.config
    conflicting = _document_ports_xml(conflict=True)
    with pytest.raises(ValueError, match="Conflicting historic BPMN declarations"):
        compile_bpmn(conflicting)
    assert _compile(conflicting) is None


@pytest.mark.parametrize("token_semantics", ["galaris", "bpmn"])
def test_native_transfer_keeps_unconditional_branching_without_explicit_gateways(token_semantics):
    model = Workflow(
        schema_version="galaris.bpmn/v2" if token_semantics == "bpmn" else "galaris.bpmn/v1",
        token_semantics=token_semantics,
        nodes=[Node(id="open", kind="start"),
               *(Node(id=name, kind="task", config={"prompt": "Synthetic instruction"})
                 for name in ("left", "right", "forward", "notify", "keep")),
               Node(id="close", kind="end")],
        flows=[Flow(id=f"step_{index}", source=source, target=target)
               for index, (source, target) in enumerate([
                   ("open", "left"), ("open", "right"), ("left", "forward"), ("right", "forward"),
                   ("forward", "notify"), ("forward", "keep"), ("notify", "close"), ("keep", "close"),
               ])],
    )
    _assert_projection(to_bpmn(model))


def test_native_profile_compiles_the_linear_corpus_and_defers_shapes_it_cannot_compile():
    definition = graph("Préparer le résultat & \"garder\" le texte")
    typed = definition.model_copy(deep=True)
    typed.schema_version, typed.token_semantics, typed.execution_agent_id = "galaris.bpmn/v2", "bpmn", 17
    typed.nodes[1].x, typed.nodes[1].y, typed.nodes[1].title = -33.5, 144.0, "Activité synthétique"
    no_task = Workflow(nodes=[Node(id="open", kind="start"), Node(id="close", kind="end")],
                       flows=[Flow(id="edge", source="open", target="close")])
    for model in (definition, typed, no_task):
        _assert_projection(to_bpmn(model, "synthetic_corpus"))

    loop = to_bpmn(_loop(), "synthetic_structured")
    projection = _compile(loop)
    historical_loop = compile_bpmn(loop).node("loop")
    assert historical_loop.body is not None and projection is not None
    node = next(node for node in projection["nodes"] if node["id"] == "loop")
    assert node["kind"] == historical_loop.kind and node["config"] == historical_loop.config
    assert [part["id"] for part in node["body"]["nodes"]] == [part.id for part in historical_loop.body.nodes]
    escaped = to_bpmn(_loop(escaped=True), "synthetic_escapes")
    expected = compile_bpmn(escaped).node("loop")
    native = next(node for node in _compile(escaped)["nodes"] if node["id"] == "loop")
    assert expected.body is not None and native["config"] == expected.config
    bad = to_bpmn(definition).replace('targetRef="end"', 'targetRef="unknown"')
    with pytest.raises(ValueError):
        compile_bpmn(bad)
    assert _compile(bad) is None


def test_native_parallel_profile_preserves_legacy_and_bpmn_token_semantics():
    explicit = to_bpmn(_parallel("galaris", legacy_join=True), "synthetic_explicit_join")
    # Older editors could declare the converging direction without setting
    # the Galaris extension. The canonical importer derives join_mode=all.
    bare_direction = explicit.replace('{"join_mode": "all"}', "{}")
    assert bare_direction != explicit and compile_bpmn(bare_direction).node("join").config == {"join_mode": "all"}
    standard = to_bpmn(_parallel("bpmn"), "synthetic_standard_tokens")
    implicit = to_bpmn(_parallel("galaris"), "synthetic_implicit_join")
    for xml in (explicit, bare_direction, standard, implicit):
        _assert_projection(xml)

    assert compile_bpmn(standard).node("join").config == {}
    assert compile_bpmn(implicit).node("join").config == {}
    for unsupported in (
        standard.replace('sourceRef="fork" targetRef="left"', 'sourceRef="fork" targetRef="unknown"'),
        standard.replace('sourceRef="join" targetRef="finish"', 'sourceRef="join" targetRef="fork"'),
        standard.replace('gatewayDirection="Converging"', 'gatewayDirection="Diverging"'),
        standard.replace('targetRef="left" />', 'targetRef="left"><bpmn:conditionExpression>true</bpmn:conditionExpression></bpmn:sequenceFlow>'),
    ):
        assert unsupported != standard
        assert _compile(unsupported) is None


def test_native_profile_reads_the_original_document_backed_configuration():
    xml = """<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
      xmlns:g="https://galaris.ai/bpmn/v1" targetNamespace="https://galaris.ai/bpmn/v1">
      <process id="fixture" isExecutable="true">
        <extensionElements><g:workflow>{"schema_version":"galaris.bpmn/v1","execution_agent_id":null,
          "actors":[{"id":"reviewer","name":"Synthetic reviewer","kind":"human","agent_id":null,"user_id":12}]
        }</g:workflow></extensionElements>
        <laneSet id="Lanes"><lane id="Lane_reviewer" name="Synthetic reviewer">
          <flowNodeRef>work</flowNodeRef>
        </lane></laneSet>
        <startEvent id="begin"><extensionElements><g:config>{}</g:config></extensionElements></startEvent>
        <userTask id="work"><extensionElements>
          <g:config>{"prompt":"Préparer la fixture synthétique","actor":"reviewer"}</g:config>
        </extensionElements></userTask>
        <endEvent id="finish"><extensionElements><g:config>{}</g:config></extensionElements></endEvent>
        <sequenceFlow id="first" sourceRef="begin" targetRef="work"/>
        <sequenceFlow id="last" sourceRef="work" targetRef="finish"/>
      </process></definitions>"""
    _assert_projection(xml)
    historical = compile_bpmn(xml)
    assert _compile(xml)["actors"] == [actor.model_dump(mode="json") for actor in historical.actors]
    missing = xml.replace('"actor":"reviewer"', '"actor":"unassigned"')
    with pytest.raises(ValueError, match="unknown actor"):
        compile_bpmn(missing)
    assert _compile(missing) is None

    swapped = xml.replace('"kind":"human","agent_id":null,"user_id":12', '"kind":"agent","agent_id":12,"user_id":null')
    with pytest.raises(ValueError, match="cannot exchange actor types"):
        compile_bpmn(swapped)
    assert _compile(swapped) is None


@pytest.mark.parametrize("execution", [None, "false", "true"])
def test_native_profile_reads_a_standard_single_process_without_enabling_a_draft(execution):
    declaration = f' isExecutable="{execution}"' if execution is not None else ""
    xml = f"""<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
      id="portable" exporter="Synthetic editor" exporterVersion="1"
      targetNamespace="https://example.test/workflows">
      <documentation>Imported fixture.</documentation>
      <process id="fixture"{declaration}>
        <documentation textFormat="text/plain">No proprietary extensions.</documentation>
        <startEvent id="begin"><outgoing>first</outgoing></startEvent>
        <parallelGateway id="fork" gatewayDirection="Diverging">
          <incoming>first</incoming><outgoing>to_a</outgoing><outgoing>to_b</outgoing>
        </parallelGateway>
        <intermediateThrowEvent id="a"><incoming>to_a</incoming><outgoing>from_a</outgoing></intermediateThrowEvent>
        <intermediateThrowEvent id="b"><incoming>to_b</incoming><outgoing>from_b</outgoing></intermediateThrowEvent>
        <parallelGateway id="join" gatewayDirection="Converging">
          <incoming>from_a</incoming><incoming>from_b</incoming><outgoing>last</outgoing>
        </parallelGateway>
        <endEvent id="finish"><incoming>last</incoming></endEvent>
        <sequenceFlow id="first" sourceRef="begin" targetRef="fork"/>
        <sequenceFlow id="to_a" sourceRef="fork" targetRef="a"/>
        <sequenceFlow id="to_b" sourceRef="fork" targetRef="b"/>
        <sequenceFlow id="from_a" sourceRef="a" targetRef="join"/>
        <sequenceFlow id="from_b" sourceRef="b" targetRef="join"/>
        <sequenceFlow id="last" sourceRef="join" targetRef="finish"/>
      </process></definitions>"""
    _assert_projection(xml)
    assert process_is_executable(xml) is (execution == "true")
    assert not _compile(xml.replace('targetRef="join"', 'targetRef="missing"'))


def _document_activity(tag, config, *, typed=False):
    profile = "galaris.bpmn/v2" if typed else "galaris.bpmn/v1"
    return f"""<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
      xmlns:g="https://galaris.ai/bpmn/v1" targetNamespace="https://galaris.ai/bpmn/v1">
      <process id="fixture" isExecutable="true">
        <extensionElements><g:workflow>{{"schema_version":"{profile}"}}</g:workflow></extensionElements>
        <startEvent id="begin"/><{tag} id="work"><extensionElements>
          <g:config>{json.dumps(config)}</g:config>
        </extensionElements></{tag}><endEvent id="finish"/>
        <sequenceFlow id="first" sourceRef="begin" targetRef="work"/>
        <sequenceFlow id="last" sourceRef="work" targetRef="finish"/>
      </process></definitions>"""


@pytest.mark.parametrize(("tag", "config", "typed"), [
    ("serviceTask", {"tool": "tool_admin_get", "tool_arguments": {"tool_id": 13}}, False),
    ("serviceTask", {"tool": "tool_admin_get", "tool_arguments": {"tool_id": 13, "service_id": 13.0}}, False),
    ("serviceTask", {"tool": "tool_admin_get", "tool_arguments": {"$expr": "input", "tool_id": 13}}, True),
    ("serviceTask", {"tool": "external_lookup", "tool_arguments": {"tool_id": "provider-defined"}}, False),
    ("serviceTask", {"tool": "conversation_task_retry", "input": {"$expr": "results.partial"}}, False),
    ("serviceTask", {"tool": "task_stop"}, False),
    ("serviceTask", {"tool": "process_admin_sync", "tool_arguments": {"tool_code": "existing-provider"}}, False),
    ("serviceTask", {"activity_kind": "rest", "tool_code": "fixture-api",
                     "request": {"method": "GET", "path": {"$expr": "input.path"}},
                     "external_output": {"$expr": "result.body"}}, True),
    ("scriptTask", {"program_uri": "data://fixture", "input": {"$expr": "data"}}, False),
    ("scriptTask", {"activity_kind": "code", "code": "result = {'data': 1}",
                    "actor": "_conversation_participant", "dataset_code": True}, True),
])
def test_native_document_activities_preserve_the_normalized_historical_contract(tag, config, typed):
    _assert_projection(_document_activity(tag, config, typed=typed))


@pytest.mark.parametrize(("tag", "config", "typed"), [
    ("serviceTask", {"tool": "tool_admin_get", "tool_arguments": {"tool_id": 13, "service_id": 14}}, False),
    ("serviceTask", {"tool": "service_get", "tool_arguments": {"tool_id": 9007199254740993, "service_id": 9007199254740992.0}}, False),
    ("serviceTask", {"activity_kind": "rest", "tool_code": "old-api", "service_code": "different-api"}, True),
    ("serviceTask", {"activity_kind": "rest", "tool_code": "old-api"}, False),
    ("scriptTask", {"activity_kind": "code", "code": "result = 1"}, False),
    ("scriptTask", {"activity_kind": "code", "code": "  "}, True),
    ("scriptTask", {"program_uri": "data://fixture", "actor": "_conversation_participant"}, True),
])
def test_native_document_activities_refuse_conflicting_or_unqualified_contracts(tag, config, typed):
    xml = _document_activity(tag, config, typed=typed)
    with pytest.raises(ValueError):
        compile_bpmn(xml)
    assert _compile(xml) is None


@pytest.mark.parametrize("timer", [
    {"delay_seconds": 18}, {"time_duration": "PT18S"}, {"time_duration": "P1Y6M2DT18,5S"},
    {"time_duration": "P1.5W"}, {"time_duration": "PT0S"}, {"time_cycle": "R6/P2DT18S"}, {"time_cycle": "R/PT5M"},
    {"at": "2028-02-29T13:02:54.001002+05:45"},
    {"time_cycle": "R5/2028-02-29T12:15:00Z/P1M"},
    {"time_cycle": "R/PT3H/2028-05-04T22:15:00+05:45"},
    {"time_cycle": "R6/2028-05-04T13:00:00+02:00/2028-05-04T11:01:00Z"},
    {"time_cycle": "R/2028-W18-4T120000+0200/20280504T101000Z"},
    {"time_cycle": "R/2028-05-04T24Z/2028-05-05T00:00:00.000001Z"},
])
def test_native_timer_profile_matches_historical_iso_timers(timer):
    model = Workflow(schema_version="galaris.bpmn/v2", token_semantics="bpmn",
        nodes=[Node(id="open", kind="start"), Node(id="waiting", kind="timer", config=timer),
               Node(id="marker", kind="event_none"), Node(id="close", kind="end")],
        flows=[Flow(id=f"step_{index}", source=source, target=target)
               for index, (source, target) in enumerate(zip(
                   ["open", "waiting", "marker"], ["waiting", "marker", "close"], strict=True))])
    _assert_projection(to_bpmn(model))


def _timer_xml(expression, *, workflow="{}", ports=""):
    return f"""<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
      xmlns:b="http://www.omg.org/spec/BPMN/20100524/MODEL"
      xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
      xmlns:g="https://galaris.ai/bpmn/v1" targetNamespace="https://galaris.ai/bpmn/v1">
      <process id="fixture" isExecutable="true">
        <extensionElements><g:workflow>{workflow}</g:workflow></extensionElements>
        <startEvent id="begin"/><intermediateCatchEvent id="timer">{ports}<timerEventDefinition>
          {expression}
        </timerEventDefinition></intermediateCatchEvent><endEvent id="finish"/>
        <sequenceFlow id="first" sourceRef="begin" targetRef="timer"/>
        <sequenceFlow id="last" sourceRef="timer" targetRef="finish"/>
      </process></definitions>"""


@pytest.mark.parametrize("expression", [
    '<timeDate>2028-05-04t12:00:00,1234567z</timeDate>',
    '<timeDate>1710000000</timeDate>',
    '<timeDate xsi:type="b:tFormalExpression">2028-05-04_12:00:00+0200</timeDate>',
    '<timeDate xsi:type="b:tExpression" id="expression">2028-05-04T12:00Z</timeDate>',
    '<timeDuration xsi:type="tFormalExpression">PT1,5S</timeDuration>',
    '<timeCycle xsi:type="b:tFormalExpression">R2/P1D/2028-05-04T12:00:00Z</timeCycle>',
])
def test_native_timer_literals_use_the_historical_import_contract(expression):
    _assert_projection(_timer_xml(expression))


@pytest.mark.parametrize(("tag", "value"), [
    ("timeDuration", "P1.2DT3H"), ("timeDuration", "P1WT2S"), ("timeDuration", "P999999999DT24H"),
    ("timeDuration", "P9999Y1M"), ("timeDuration", "PT"), ("timeCycle", "R/PT0S"),
    ("timeDate", "2027-02-29T12:00:00Z"), ("timeDate", "2028-05-04T12:00:00"),
    ("timeDate", "2028-05-04T12:00:00+01:60"), ("timeDate", "2028-05-04T12:00:60Z"),
    ("timeCycle", "R/2028-05-04T12:00:00+01:00/2028-05-04T11:00:00Z"),
    ("timeCycle", "R/2028-05-04T12:01:00+01:00/2028-05-04T11:00:00Z"),
    ("timeCycle", "R/P1M/2028-05-04T12:00:00"),
])
def test_native_timer_profile_refuses_invalid_intervals(tag, value):
    xml = _timer_xml(f"<{tag}>{value}</{tag}>")
    with pytest.raises(ValueError):
        compile_bpmn(xml)
    assert _compile(xml) is None


@pytest.mark.parametrize(("variable_type", "select_input"), [("datetime", True), ("datetime", False), ("string", True)])
def test_native_deadline_variable_requires_a_selected_datetime(variable_type, select_input):
    variable = {"name": "deadline", "type": variable_type, "nullable": False,
                "default": {"type": variable_type, "value": "2028-02-29T16:30:25.123456+05:45"}}
    workflow = json.dumps({"schema_version": "galaris.bpmn/v2", "token_semantics": "bpmn",
                           "variables": [variable]})
    ports = ('<extensionElements><g:variables>{"inputs":["deadline"]}</g:variables>'
             '<g:config>{}</g:config></extensionElements>'
             if select_input else "")
    xml = _timer_xml('<timeDate>${deadline}</timeDate>', workflow=workflow, ports=ports)
    if variable_type != "datetime" or not select_input:
        with pytest.raises(ValueError):
            compile_bpmn(xml)
        assert _compile(xml) is None
        return
    expected = compile_bpmn(xml).node("timer")
    projection = _compile(xml)
    assert projection is not None
    timer = next(node for node in projection["nodes"] if node["id"] == "timer")
    assert timer["config"] == expected.config == {"date_variable": "deadline"}
    assert timer["inputs"] == expected.inputs == ["deadline"]


async def _sources(db, mixed, *, parallel=False, document_ports=False):
    title = Title(label="Synthetic Process Migration", gender="X")
    owner = UserModel(email="synthetic-process-cohort-owner@example.test", hashed_password="unused")
    recipient = UserModel(email="synthetic-process-cohort-recipient@example.test", hashed_password="unused")
    agent = Agent(user=owner, title=title, code="synthetic-process-cohort", first_name="Synthetic", last_name="Owner")
    db.add_all([agent, recipient])
    await db.flush()
    service = await db.scalar(select(ServiceModel.id).where(ServiceModel.code == "galaris"))
    records = []
    for archived in [False, True]:
        code = "synthetic_linear_archived" if archived else "synthetic_linear_live"
        if archived and mixed:
            definition = Workflow(nodes=[Node(id="open", kind="start"),
                Node(id="waiting", kind="timer", config={"timer_expression": {
                    "mode": "timeDuration", "expression": "concat('PT', '7', 'S')"}}),
                Node(id="close", kind="end")],
                flows=[Flow(id="first", source="open", target="waiting"),
                       Flow(id="last", source="waiting", target="close")])
        elif archived and parallel:
            definition = _parallel("bpmn")
        else:
            definition = _loop(escaped=True) if archived else graph(code)
        body = to_bpmn(definition, code)
        historic = to_bpmn(graph("Synthetic historical instructions"), code)
        if archived and document_ports:
            body = _document_ports_xml(code)
            historic = _document_ports_xml(code, previous=True)
        doc_id, revision_id = uuid4(), uuid4()
        factor = {"provider_code": "native", "content_type": "text", "media_type": "application/bpmn+xml"}
        source = Document(id=doc_id, owner_agent_id=agent.id, title="Définition synthétique " + code,
            document_format="process", resource_id=str(uuid4()), content=body, revision=2, lock_version=11,
            size_bytes=len(body.encode()), content_hash=sha256(body.encode()).hexdigest(), **factor,
            deleted_at=datetime(2024, 4, 1, tzinfo=timezone.utc) if archived else None)
        db.add(source)
        await db.flush()
        source.global_access, source.group_access = 1, 2
        revision_date = datetime(2024, 3, 10, 4, 23, 12, 405, tzinfo=timezone.utc)
        db.add_all([DocumentRevision(id=revision_id, document_id=doc_id, revision=1,
            resource_id=str(uuid4()), content=historic, author_agent_id=agent.id, created_at=revision_date,
            content_hash=sha256(historic.encode()).hexdigest(), title=source.title, **factor),
            ShareGrant(share_id=source.share_id, user_id=recipient.id, can_write=archived)])
        target = ProcessDefinition(service_id=service, code=code, engine_process_id=code, label="Old label", document_id=doc_id)
        db.add(target)
        await db.flush()
        run = ProcessRun(process_id=target.id, launcher_agent_id=agent.id, engine_code="galaris", status="success",
            correlation_id=uuid4().hex, callback_token="synthetic-token", launch_snapshot={"original": ["preserved"]})
        db.add(run)
        await db.flush()
        records.append(dict(target=target.id, share=target.share_id, source=doc_id, revision=revision_id, run=run.id,
            archived=archived, agent=agent.id, recipient=recipient.id, title=source.title, body=body,
            historic=historic, date=revision_date, deleted_at=source.deleted_at))
    # The current mapper initializes optimistic versions to one on INSERT.
    # Populate genuine historical versions in the physical pre-upgrade rows.
    await db.execute(text("UPDATE public.documents SET lock_version=11 WHERE id=ANY(:ids)"),
                     {"ids": [row["source"] for row in records]})
    await db.commit()
    return records


async def _versions(db, records):
    return (await db.execute(text("""
        SELECT 'source', id::text, xmin::text FROM public.documents WHERE id=ANY(:sources)
        UNION ALL SELECT 'target', id::text,xmin::text FROM public.process_definitions WHERE id=ANY(:targets)
        UNION ALL SELECT 'revision', id::text,xmin::text FROM public.process_definition_revisions WHERE process_id=ANY(:targets)
        UNION ALL SELECT 'policy', id::text,xmin::text FROM public.share_configs WHERE id=ANY(:shares)
        UNION ALL SELECT 'grant', id::text,xmin::text FROM public.share_grants WHERE share_id=ANY(:shares)
        UNION ALL SELECT 'run', id::text,xmin::text FROM public.process_runs WHERE process_id=ANY(:targets)
        ORDER BY 1,2
    """), {"sources": [row["source"] for row in records], "targets": [row["target"] for row in records],
             "shares": [row["share"] for row in records]})).all()


@pytest.mark.asyncio
@pytest.mark.parametrize("mode", ["native", "legacy", "mixed", "late_failure", "native_document_ports"])
async def test_real_definition_action_preserves_identity_history_and_policy_and_replays(dbadmin_db, mode, monkeypatch):
    db = dbadmin_db
    records = await _sources(db, mixed=mode == "mixed", document_ports=mode == "native_document_ports")
    before = await _versions(db, records)
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    delta = SchemaTransitionSet(added_columns=frozenset({"process_definitions.bpmn_xml"}))
    phase = DbAdminPhase.AFTER_EXPAND
    await stage_actions(registry, delta)

    if mode in {"native", "late_failure", "native_document_ports"}:
        monkeypatch.setattr(definition_migration, "transfer_definitions", AsyncMock(
            side_effect=AssertionError("This native cohort must never enter compatibility")))
    elif mode == "legacy":
        monkeypatch.setattr(definition_migration, "transfer_native_definitions", AsyncMock(return_value=False))
    else:
        native = definition_migration.transfer_native_definitions

        async def decline_whole_cohort():
            assert not await native()
            assert await _versions(db, records) == before
            return False

        monkeypatch.setattr(definition_migration, "transfer_native_definitions", decline_whole_cohort)

    if mode == "late_failure":
        await db.execute(text("""
            CREATE FUNCTION public.reject_synthetic_definition_copy() RETURNS trigger LANGUAGE plpgsql
            AS $$ BEGIN RAISE EXCEPTION 'Synthetic late Process migration failure'; END; $$
        """))
        await db.execute(text("""
            CREATE TRIGGER reject_synthetic_definition_copy BEFORE UPDATE ON public.process_definitions FOR EACH ROW
            WHEN (OLD.code = 'synthetic_linear_archived') EXECUTE FUNCTION public.reject_synthetic_definition_copy()
        """))
        await db.commit()
        results, issues = await run_actions(registry, phase, delta)
        assert len(results) == len(issues) == 1 and results[0].status is DbAdminActionStatus.FAILED
        assert "install a compiled BPMN Process definition: SQLSTATE P0001" in issues[0].message
        assert await _versions(db, records) == before
        await db.execute(text("DROP TRIGGER reject_synthetic_definition_copy ON public.process_definitions"))
        await db.execute(text("DROP FUNCTION public.reject_synthetic_definition_copy()"))
        await db.commit()

    results, issues = await run_actions(registry, phase, SchemaTransitionSet())
    assert not issues and len(results) == 1 and results[0].status is DbAdminActionStatus.APPLIED
    for record in records:
        migrated = (await db.execute(text("""
            SELECT d.id,d.document_id,d.bpmn_xml,d.label,d.revision,d.lock_version,d.agent_id,d.archived,
                s.global_access,s.group_access,g.user_id,g.can_write,r.id AS historical_id,r.bpmn_xml AS historic,
                r.author_agent_id,r.created_at, old.content,old.deleted_at,
                old.lock_version AS source_lock_version, run.launch_snapshot
            FROM public.process_definitions d JOIN public.share_configs s ON s.id=d.share_id
            JOIN public.share_grants g ON g.share_id=s.id
            JOIN public.process_definition_revisions r ON r.process_id=d.id
            JOIN public.documents old ON old.id=:source
            JOIN public.process_runs run ON run.id=:run AND run.process_id=d.id WHERE d.id=:target
        """), {key: record[key] for key in ("source", "run", "target")})).mappings().one()
        assert (migrated["id"], migrated["document_id"], migrated["label"], migrated["bpmn_xml"]) == (
            record["target"], None, record["title"], record["body"])
        assert (migrated["revision"], migrated["lock_version"], migrated["agent_id"], migrated["archived"]) == (
            2, 11, record["agent"], record["archived"])
        assert (migrated["global_access"], migrated["group_access"], migrated["user_id"], migrated["can_write"]) == (
            1, 2, record["recipient"], record["archived"])
        assert (migrated["historical_id"], migrated["historic"], migrated["author_agent_id"], migrated["created_at"]) == (
            record["revision"], record["historic"], record["agent"], record["date"])
        assert migrated["content"] == record["body"] and migrated["deleted_at"] is not None
        assert migrated["source_lock_version"] == (11 if record["archived"] else 12)
        if record["archived"]:
            assert migrated["deleted_at"] == record["deleted_at"]
        assert migrated["launch_snapshot"] == {"original": ["preserved"]}
        if mode == "native_document_ports" and record["archived"]:
            assert compile_bpmn(migrated["bpmn_xml"]).inputs == ["ticket"]
            assert compile_bpmn(migrated["historic"]).node("review_task").config["prompt"] == "Synthetic previous review"
    after = await _versions(db, records)
    assert await run_actions(registry, phase, SchemaTransitionSet()) == ((), ())
    assert await _versions(db, records) == after


@pytest.mark.asyncio
async def test_real_atlas_expansion_rolls_back_parallel_definition_cohort_and_replays(dbadmin_db, monkeypatch):
    db = dbadmin_db
    records = await _sources(db, mixed=False, parallel=True)
    live, parallel = records
    # Use a real uniqueness failure on the second member's historical copy.
    # The first member's transfer, source retirement and ACL writes must all
    # be rolled back, while Atlas' additive column and the receipt survive.
    db.add(ProcessDefinitionRevision(id=parallel["revision"], process_id=live["target"],
        revision=29, bpmn_xml="Synthetic earlier conflicting history"))
    await db.flush()
    await db.execute(text("ALTER TABLE public.process_definitions DROP COLUMN bpmn_xml CASCADE"))
    await db.execute(text("DELETE FROM public.dbadmin_actions WHERE key=:key"), {"key": KEY})
    await db.commit()
    original = await _versions(db, records)
    await db.commit()

    complete_registry = DbAdminRegistry()
    register_dbadmin(complete_registry)
    registry = DbAdminRegistry()
    registry.register_action(next(action for action in complete_registry.actions if action.key == KEY))
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda _registry: None)
    monkeypatch.setattr(definition_migration, "transfer_definitions", AsyncMock(
        side_effect=AssertionError("The admitted parallel workflow must not use the Python compiler")))

    first = await orchestrator.synchronize_database(target_registry=registry)
    assert first.verdict is DbAdminVerdict.FATAL
    assert first.transitions.column_added("process_definitions", "bpmn_xml")
    assert any(issue.object_name == KEY and "copy a legacy BPMN Process revision: SQLSTATE 23505" in issue.message
               for issue in first.issues)
    assert await _versions(db, records) == original
    receipt = await db.get(DbAdminActionRecord, KEY)
    assert receipt is not None and receipt.status == "failed" and receipt.checksum == "process-owned-bpmn-and-history-v1"
    await db.execute(text("DELETE FROM public.process_definition_revisions WHERE id=:id"), {"id": parallel["revision"]})
    await db.commit()

    resumed = await orchestrator.synchronize_database(target_registry=registry)
    assert resumed.verdict is DbAdminVerdict.CONVERGED and not resumed.transitions.column_added("process_definitions", "bpmn_xml")
    assert any(action.key == KEY and action.status is DbAdminActionStatus.APPLIED for action in resumed.action_results)
    for record in records:
        row = (await db.execute(text("""
            SELECT d.id,d.document_id,d.bpmn_xml,d.agent_id,d.lock_version,d.archived,
                   s.global_access,s.group_access,g.user_id,g.can_write,
                   r.bpmn_xml AS historic,o.content AS source,o.deleted_at,run.launch_snapshot
            FROM public.process_definitions d JOIN public.share_configs s ON s.id=d.share_id
            JOIN public.share_grants g ON g.share_id=s.id
            JOIN public.process_definition_revisions r ON r.process_id=d.id AND r.id=:revision
            JOIN public.documents o ON o.id=:source
            JOIN public.process_runs run ON run.id=:run AND run.process_id=d.id WHERE d.id=:target
        """), {column: record[column] for column in ("revision", "source", "run", "target")})).mappings().one()
        assert (row["id"], row["document_id"], row["bpmn_xml"], row["agent_id"], row["lock_version"], row["archived"]) == (
            record["target"], None, record["body"], record["agent"], 11, record["archived"])
        assert (row["global_access"], row["group_access"], row["user_id"], row["can_write"]) == (
            1, 2, record["recipient"], record["archived"])
        assert row["historic"] == record["historic"] and row["source"] == record["body"] and row["deleted_at"] is not None
        assert row["launch_snapshot"] == {"original": ["preserved"]}
    assert compile_bpmn(parallel["body"]).node("join").kind == "parallel"
    converged = await _versions(db, records)
    await db.commit()
    final = await orchestrator.synchronize_database(target_registry=registry)
    assert final.verdict is DbAdminVerdict.CONVERGED and not final.action_results
    assert await _versions(db, records) == converged
