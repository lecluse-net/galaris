"""Qualify executable loop admission and the production Process upgrade action."""

from hashlib import sha256
import json
from unittest.mock import AsyncMock
from xml.etree import ElementTree as ET
from xml.sax.saxutils import escape

import pytest
from sqlalchemy import select, text

from app.process import definition_migration
from app.process.bpmn import BPMN, GALARIS, Flow, MultiInstanceCardinality, MultiInstanceVariableCardinality, Node, StandardLoop, Workflow, compile_bpmn, to_bpmn
from app.process.bpmn_xpath import evaluate_loop_condition
from app.process.dbadmin import register_dbadmin
from app.process.models import ProcessDefinitionRevision, ProcessNodeAttempt, ProcessNodeRun
from app.process.tests.test_bpmn_multi_instance import (
    collection_workflow, integer, subprocess_result_workflow, task_collection_workflow, task_result_workflow,
)
from app.process.tests.test_legacy_definition_storage_native import KEY, _compile, _sources, _versions
from app.process.values import Variable
from core.dbadmin import DbAdminActionStatus, DbAdminRegistry, DbAdminVerdict, orchestrator
from core.dbadmin.models import DbAdminActionRecord


def _nested(code, *, items="input.values"):
    decision = Workflow(nodes=[
        Node(id="body_entry", kind="start"), Node(id="check", kind="if"),
        Node(id="deliver", kind="task", title="Étape synthétique", x=-32.5, y=77.0, config={"prompt": "Synthetic item"}),
        Node(id="delivered", kind="end"), Node(id="skip", kind="end"),
    ], flows=[
        Flow(id="decide", source="body_entry", target="check"),
        Flow(id="send", source="check", target="deliver", condition="item['name'] not in ['é', 'test'] and not input.paused"),
        Flow(id="pass", source="check", target="skip"),
        Flow(id="delivered_flow", source="deliver", target="delivered"),
    ])
    inner = Workflow(nodes=[
        Node(id="each_entry", kind="start"), Node(id="repeat", kind="while", body=decision,
            config={"condition": "index == null or (index < 2 and not input.stop)"}),
        Node(id="each_exit", kind="end"),
    ], flows=[Flow(id="repeat_in", source="each_entry", target="repeat"), Flow(id="repeat_out", source="repeat", target="each_exit")])
    loop = Workflow(nodes=[
        Node(id="entries", kind="start"), Node(id="each", kind="for", body=inner, config={"items": items}),
        Node(id="entries_end", kind="end"),
    ], flows=[Flow(id="each_in", source="entries", target="each"), Flow(id="each_out", source="each", target="entries_end")])
    xml = to_bpmn(Workflow(nodes=[Node(id="start", kind="start"), Node(id="inline", kind="subprocess", body=loop),
        Node(id="end", kind="end")], flows=[Flow(id="enter", source="start", target="inline"),
        Flow(id="finish", source="inline", target="end")]), code)
    # A former editor wrote the now-ignored output contract into XML. The
    # current editor no longer emits it, so construct that historical input.
    old_end = ('<bpmn:endEvent id="each_exit" name=""><bpmn:extensionElements>'
        '<galaris:variables>{"inputs": [], "outputs": []}</galaris:variables><galaris:config>{}')
    assert old_end in xml
    return xml.replace(old_end, old_end[:-2] + '{"output": {"$expr": "results.repeat"}}', 1)


def _projection(graph):
    nodes = []
    for node in graph.nodes:
        item = {key: getattr(node, key) for key in ("id", "kind", "title", "config", "x", "y")}
        if node.body is not None:
            item["body"] = _projection(node.body)
        if node.standard_loop is not None:
            item["standard_loop"] = node.standard_loop.model_dump()
        if node.multi_instance is not None:
            item["multi_instance"] = node.multi_instance.model_dump()
        for port in ("inputs", "outputs"):
            if names := getattr(node, port):
                item[port] = names
        nodes.append(item)
    return {"schema_version": graph.schema_version, "token_semantics": graph.token_semantics,
        "execution_agent_id": graph.execution_agent_id, "nodes": nodes,
        **({"variables": [item.model_dump(mode="json") for item in graph.variables]} if graph.variables else {}),
        "flows": [{"id": link.id, "source": link.source, "target": link.target, "loop_return": False,
            **({"condition": link.condition} if link.condition is not None else {})} for link in graph.flows]}


def _declared_count(code, *, shape="subprocess", sequential=True):
    profile = {"schema_version": "galaris.bpmn/v2", "token_semantics": "bpmn"}
    count = MultiInstanceVariableCardinality(count_variable="instance_count", is_sequential=sequential, completion_after=2)
    task = Node(id="body_task", kind="task", title="Confirmer la valeur", inputs=["total", "batch"], outputs=["total"],
        config={"prompt": "Synthetic typed iteration"}, multi_instance=count if shape == "nested_task" else None)
    body = Workflow(**profile, nodes=[Node(id="body_start", kind="start"), task, Node(id="body_end", kind="end")],
        flows=[Flow(id="body_in", source="body_start", target="body_task"), Flow(id="body_out", source="body_task", target="body_end")])
    if shape == "task":
        repeated = Node(id="repeat", kind="task", inputs=["total", "batch"], outputs=["total"],
            config={"prompt": "Synthetic direct repetition"}, multi_instance=count)
    elif shape == "nested_task":
        repeated = Node(id="repeat", kind="subprocess", body=body)
    elif shape == "historical":
        repeated = Node(id="repeat", kind="for", body=body, inputs=["batch", "total"], outputs=["total"],
            config={"items": "input.batch.value"})
    else:
        repeated = Node(id="repeat", kind="for", body=body, multi_instance=count)
    variables = [
        Variable(name="instance_count", label="Nombre de passages", type="int", nullable=False,
            default={"type": "int", "value": 3}),
        Variable(name="total", description="Somme calculée", type="int", nullable=True,
            default={"type": "int", "value": None}),
        Variable(name="batch", type="array", nullable=False, default={"type": "array", "value": [
            {"type": "object", "value": {"priorité": {"type": "float", "value": 1.5}, "active": {"type": "bool", "value": True}}},
            {"type": "string", "value": "élément"},
        ]}),
        Variable(name="audit", type="string", nullable=True),
    ]
    return to_bpmn(Workflow(**profile, variables=variables, nodes=[Node(id="start", kind="start", inputs=["instance_count"]), repeated,
        Node(id="end", kind="end", outputs=["instance_count", "total"])], flows=[
            Flow(id="enter", source="start", target="repeat"), Flow(id="finish", source="repeat", target="end")]), code)


def _rewrite_registry(xml, edit, *, nested=False):
    root = ET.fromstring(xml)
    scope = root.find(f"{{{BPMN}}}process")
    if nested:
        scope = scope.find(f"{{{BPMN}}}subProcess")
    setting = scope.find(f"{{{BPMN}}}extensionElements/{{{GALARIS}}}workflow")
    props = json.loads(setting.text)
    edit(props["variables"])
    setting.text = json.dumps(props, ensure_ascii=False)
    return ET.tostring(root, encoding="unicode")


def _collection_xml(code, *, mode="body_output", items=(3, 2, 3), sequential=False):
    if mode == "body_output":
        graph = subprocess_result_workflow(items, sequential)
    elif mode == "body_input":
        graph = collection_workflow(items)
    elif mode == "task_input":
        graph = task_collection_workflow(items, sequential)
    else:
        source = "collection" if mode == "task_output" else "cardinality"
        graph = task_result_workflow(items, sequential, source)
    if mode == "declared_count":
        graph.variables.append(Variable(name="iteration_count", type="int", nullable=False, default=integer(len(items))))
        node = graph.node("repeat")
        node.multi_instance = MultiInstanceVariableCardinality(count_variable="iteration_count", is_sequential=sequential,
            output=node.multi_instance.output)
    return to_bpmn(graph, code)


@pytest.mark.parametrize("mode", ["body_input", "body_output", "task_input", "task_output", "literal_count", "declared_count"])
def test_native_collection_associations_match_the_actual_runtime_import(mode):
    xml = _collection_xml("qualify_collection_ports", mode=mode, items=() if mode == "task_input" else (3, 2, 3),
        sequential=mode in {"body_input", "task_output"})
    canonical = compile_bpmn(xml)
    assert _compile(xml) == _projection(canonical)
    binding = canonical.node("repeat").multi_instance
    if mode.endswith("output") or mode.endswith("count"):
        assert binding.output.model_dump() == {"array_variable": "batch_results", "item_variable": "item_result"}


def _edit_collection_xml(xml, edit):
    root = ET.fromstring(xml)
    edit(root, f"{{{BPMN}}}")
    return ET.tostring(root, encoding="unicode")


@pytest.mark.parametrize("violation", ["direct_wrong_direction", "direct_wrong_set", "direct_readonly_item", "body_hidden_collection",
    "body_array_published_inside", "body_same_item", "standalone_data", "wrong_item_shape"])
def test_collection_transfer_does_not_admit_malformed_or_unauthorized_bindings(violation):
    xml = _collection_xml("qualify_bad_collection", mode="task_output" if violation.startswith("direct") else "body_output")

    def edit(root, bpmn):
        process = root.find(bpmn + "process")
        if violation.startswith("direct"):
            task = process.find(bpmn + "task")
            if violation == "direct_wrong_direction":
                source, target = list(task.find(bpmn + "dataInputAssociation"))
                source.text, target.text = target.text, source.text
            elif violation == "direct_wrong_set":
                task.find(f"{bpmn}ioSpecification/{bpmn}inputSet/{bpmn}dataInputRefs").text = "wrong_activity_input"
            else:
                selection = task.find(f"{bpmn}extensionElements/{{{GALARIS}}}variables")
                values = json.loads(selection.text)
                values["outputs"].append("current")
                selection.text = json.dumps(values)
        else:
            body = process.find(bpmn + "subProcess")
            if violation == "body_hidden_collection":
                collection = next(element for element in process.findall(bpmn + "dataObject") if element.get("name") == "batches")
                process.remove(collection)
                body.append(collection)
            elif violation == "body_array_published_inside":
                selection = body.find(f"{bpmn}task/{bpmn}extensionElements/{{{GALARIS}}}variables")
                values = json.loads(selection.text)
                values["outputs"].append("batch_results")
                selection.text = json.dumps(values)
            elif violation == "body_same_item":
                body.find(f"{bpmn}multiInstanceLoopCharacteristics/{bpmn}outputDataItem").set("name", "current")
            elif violation == "standalone_data":
                ET.SubElement(process, bpmn + "dataObject", {"id": "UnusedSynthetic", "name": "batches", "isCollection": "true"})
            else:
                body.find(f"{bpmn}multiInstanceLoopCharacteristics/{bpmn}inputDataItem").set("isCollection", "true")

    invalid = _edit_collection_xml(xml, edit)
    with pytest.raises(ValueError):
        compile_bpmn(invalid)
    assert _compile(invalid) is None


async def _run_migrated_collection(db, live, tmp_path):
    from app.process import process_service, registry
    from app.process.native_engine import NativeProcessEngine
    from app.process.run_resources import read_run_data
    from app.process.tests.test_native_bpmn import finish_run, tick_run
    from core.storage import NativeFileStorage, register_storage, reset_storage_registry

    reset_storage_registry()
    register_storage(NativeFileStorage(tmp_path, max_bytes=2_000_000))
    try:
        registry.register(NativeProcessEngine())
        launched = await process_service.start_process(agent_id=live["agent"], workflow_id="synthetic_linear_live", input_data={})
        await process_service.process_start_jobs(engine_code="galaris")
        for _ in range(10):
            await process_service.refresh_run(launched.run_id)
            attempts = list(await db.scalars(select(ProcessNodeAttempt).join(ProcessNodeRun)
                .where(ProcessNodeRun.run_id == launched.run_id).order_by(ProcessNodeRun.admission_order)))
            if len(attempts) == 3 and all(attempt.task_id for attempt in attempts):
                break
        else:
            pytest.fail("The imported local port did not admit its three task instances")

        def result(attempt):
            return {"item_result": integer(attempt.input["current"]["value"] * 10)}

        last = attempts[-1].id
        await tick_run(db, launched.run_id, result=result, complete_attempt=lambda attempt: attempt.id == last)
        workspace = await read_run_data(launched.run_id, live["agent"])
        assert {"item_result", "batch_results"}.isdisjoint(workspace["data"])
        registry.register(NativeProcessEngine())
        db.expire_all()
        finished = await finish_run(db, launched.run_id, result=result)
        assert finished.status == "success", finished.error_message
        assert finished.output == {"batch_results": {"type": "array", "value": [integer(30), integer(20), integer(30)]}}
    finally:
        reset_storage_registry()


@pytest.mark.parametrize("shape", ["task", "subprocess", "nested_task", "historical"])
def test_native_declared_repeat_counts_and_selections_match_canonical_scope(shape):
    xml = _declared_count("qualify_typed_repeat", shape=shape, sequential=shape != "nested_task")
    if shape in {"task", "nested_task"}:
        modified = xml.replace("number($instance_count)", "$instance_count" if shape == "task" else "number ( $instance_count )")
        assert modified != xml
        xml = modified
    canonical = compile_bpmn(xml)
    assert _compile(xml) == _projection(canonical)
    assert canonical.node("start").inputs == ["instance_count"]
    assert canonical.node("end").outputs == ["instance_count", "total"]
    assert canonical.variables[1].default.model_dump() == {"type": "int", "value": None}
    assert canonical.variables[3].default is None


def test_native_declared_count_admits_the_existing_runtime_import_corpus():
    from app.process.tests.test_bpmn_multi_instance import variable_cardinality_xml

    for task in (True, False):
        xml = variable_cardinality_xml(task=task)
        assert _compile(xml) == _projection(compile_bpmn(xml))


@pytest.mark.parametrize("violation", ["missing_count", "noninteger_count", "untyped_default", "unsafe_default", "disallowed_null",
    "nested_redeclaration", "duplicate_ports", "unknown_port"])
def test_typed_repetition_refuses_invalid_declarations_and_ports(violation):
    source = _declared_count("qualify_invalid_typed")
    malformed = {
        "missing_count": lambda: source.replace("number($instance_count)", "number($missing)"),
        "noninteger_count": lambda: _rewrite_registry(source, lambda values: values[0].update(
            type="float", default={"type": "float", "value": 3.0})),
        "untyped_default": lambda: _rewrite_registry(source, lambda values: values[0].update(default=None)),
        "unsafe_default": lambda: _rewrite_registry(source, lambda values: values[0]["default"].update(value=1 << 53)),
        "disallowed_null": lambda: _rewrite_registry(source, lambda values: values[1].update(nullable=False)),
        "nested_redeclaration": lambda: _rewrite_registry(source, lambda values: values.append(
            {"name": "total", "type": "int", "nullable": False}), nested=True),
        "duplicate_ports": lambda: source.replace('"outputs": ["instance_count", "total"]',
            '"outputs": ["instance_count", "instance_count"]'),
        "unknown_port": lambda: source.replace('"inputs": ["total", "batch"]', '"inputs": ["total", "missing"]'),
    }[violation]()
    assert malformed != source
    with pytest.raises(ValueError):
        compile_bpmn(malformed)
    assert _compile(malformed) is None


def test_unported_cardinality_formula_does_not_get_simplified_to_a_declared_variable():
    xml = _declared_count("qualify_computed").replace("number($instance_count)", "$instance_count + 1")
    canonical = compile_bpmn(xml).node("repeat").multi_instance
    assert canonical.cardinality_expression.expression == "$instance_count + 1"
    assert _compile(xml) is None


def _bpmn_markers(code, *, inverse=False, condition="$loopCounter <= 2", before=True, maximum=3,
                  cardinality=3, sequential=False, completion_after=2):
    standard = StandardLoop(condition=condition, test_before=before, maximum=maximum)
    multi = MultiInstanceCardinality(cardinality=cardinality, is_sequential=sequential, completion_after=completion_after)
    profile = {"schema_version": "galaris.bpmn/v2", "token_semantics": "bpmn"}
    body = Workflow(**profile, nodes=[Node(id="body_start", kind="start"),
        Node(id="body_task", kind="task", title="Appliquer les valeurs", config={"prompt": "Synthetic iteration"}),
        Node(id="body_end", kind="end")], flows=[Flow(id="body_in", source="body_start", target="body_task"),
        Flow(id="body_out", source="body_task", target="body_end")])
    task = Node(id="count", kind="task", config={"prompt": "Count synthetic values"},
        standard_loop=standard if inverse else None, multi_instance=None if inverse else multi)
    wrapped = Node(id="wrapped", kind="for", body=body,
        standard_loop=None if inverse else standard, multi_instance=multi if inverse else None)
    return to_bpmn(Workflow(**profile, nodes=[Node(id="start", kind="start"), task, wrapped, Node(id="end", kind="end")],
        flows=[Flow(id="enter", source="start", target="count"), Flow(id="continue", source="count", target="wrapped"),
        Flow(id="finish", source="wrapped", target="end")]), code)


@pytest.mark.parametrize("inverse", [False, True])
def test_native_bpmn_marker_projection_matches_the_owner_on_tasks_and_embedded_scopes(inverse):
    xml = _bpmn_markers("qualify_repetition", inverse=inverse, condition="false ( )" if inverse else "$loopCounter <= 2",
        before=not inverse, maximum=0 if inverse else 3, cardinality=0 if inverse else 3,
        sequential=inverse, completion_after=None if inverse else 2)
    # The formal-expression QName prefix is not required to be named bpmn.
    xml = xml.replace("<bpmn:definitions ", f'<bpmn:definitions xmlns:model="{BPMN}" ', 1).replace(
        "bpmn:tFormalExpression", "model:tFormalExpression")
    assert _compile(xml) == _projection(compile_bpmn(xml))


def test_native_marker_count_limits_and_completion_threshold_follow_canonical_spelling():
    xml = _bpmn_markers("qualify_repetition", maximum=0, cardinality=(1 << 53) - 1)
    legacy = (xml.replace('loopMaximum="0"', 'loopMaximum="-000"')
        .replace(">9007199254740991</bpmn:loopCardinality>", ">+009007199254740991</bpmn:loopCardinality>")
        .replace("$numberOfCompletedInstances &gt;= 2", "true ( )"))
    assert legacy != xml and "+009007199254740991" in legacy and "true ( )" in legacy
    canonical = compile_bpmn(legacy)
    assert canonical.node("count").multi_instance.completion_after == 1
    assert canonical.node("wrapped").standard_loop.maximum == 0
    assert _compile(legacy) == _projection(canonical)


@pytest.mark.parametrize(("before", "after"), [
    ('loopMaximum="3"', 'loopMaximum="-1"'),
    ('testBefore="true"', 'testBefore="yes"'),
    ('isSequential="false"', 'isSequential="maybe"'),
    ('>3</bpmn:loopCardinality>', '>9007199254740992</bpmn:loopCardinality>'),
    ('>3</bpmn:loopCardinality>', '>-1</bpmn:loopCardinality>'),
    ('$loopCounter &lt;= 2', 'not('),
    ('</bpmn:standardLoopCharacteristics>', '</bpmn:standardLoopCharacteristics>'
        '<bpmn:multiInstanceLoopCharacteristics><bpmn:loopCardinality>1</bpmn:loopCardinality></bpmn:multiInstanceLoopCharacteristics>'),
])
def test_invalid_bpmn_markers_are_not_retired_by_the_native_admission(before, after):
    xml = _bpmn_markers("qualify_bad_repetition")
    malformed = xml.replace(before, after)
    assert malformed != xml
    with pytest.raises(ValueError):
        compile_bpmn(malformed)
    assert _compile(malformed) is None


@pytest.mark.parametrize(("expression", "before"), [
    ("$loopCounter + 1 <= 3", (True, True, True, False)),
    ("2 * ($loopCounter + 1) <= 6", (True, True, True, False)),
    ("$loopCounter - 1 != 2 - 1", (True, True, False, True)),
])
def test_native_loop_admission_retains_arithmetic_xpath_and_its_boolean_result(expression, before):
    xml = _bpmn_markers("qualify_owner_xpath", condition=expression)
    canonical = compile_bpmn(xml)
    condition = canonical.node("wrapped").standard_loop.condition
    assert tuple(evaluate_loop_condition(condition, {}, completed) for completed in range(4)) == before
    assert _compile(xml) == _projection(canonical)


@pytest.mark.parametrize("expression", ["$loopCounter-1 <= 3", "$loopCounter + 1", "$limit > $loopCounter",
    "$loopCounter <= 3 or true()", "$loopCounter div 0 <= 3", "$loopCounter + <= 3", "((1) <= 2",
    "(1 < 2) <= 3", "1 <= < 2", "$loopCounter + 9007199254740992 <= 3"])
def test_unproven_xpath_stays_outside_the_native_subset(expression):
    original = _bpmn_markers("qualify_owner_xpath")
    xml = original.replace("$loopCounter &lt;= 2", escape(expression))
    assert xml != original
    assert _compile(xml) is None


def test_untrusted_formal_type_stays_outside_the_native_subset():
    original = _bpmn_markers("qualify_formal_type")
    rebind = original.replace("<bpmn:definitions ", '<bpmn:definitions xmlns:foreign="urn:synthetic:other" ', 1).replace(
        "bpmn:tFormalExpression", "foreign:tFormalExpression", 1)
    assert rebind != original and _compile(rebind) is None


@pytest.mark.parametrize("items", ["input.values", "input.groups[0].values", "[input.value, -2, 1 + 9 % 3, ['é', None],]"])
def test_native_nested_loops_compile_to_the_canonical_projection(items):
    xml = _nested("qualify_loops", items=items)
    actual = compile_bpmn(xml)
    assert _compile(xml) == _projection(actual)
    assert actual.nodes[1].body.nodes[1].kind == "for"
    assert actual.nodes[1].body.nodes[1].body.nodes[1].kind == "while"


@pytest.mark.parametrize("invalid", ["input.values()", "input.__class__", "[input.first input.second]", "input.value +", "import", "01"])
def test_malformed_loop_expressions_are_never_admitted(invalid):
    xml = _nested("qualify_bad_expression")
    invalid_xml = xml.replace('"items": "input.values"', f'"items": "{invalid}"')
    assert xml != invalid_xml
    with pytest.raises(ValueError):
        compile_bpmn(invalid_xml)
    assert _compile(invalid_xml) is None


def test_nested_references_and_branch_defaults_are_verified_in_their_own_scope():
    xml = _nested("qualify_invalid_scope")
    for bad in (xml.replace('targetRef="check"', 'targetRef="each"'),
                xml.replace('id="deliver"', 'id="repeat"'),
                xml.replace("<bpmn:conditionExpression>", "<bpmn:documentation>").replace(
                    "</bpmn:conditionExpression>", "</bpmn:documentation>")):
        assert bad != xml
        with pytest.raises(ValueError):
            compile_bpmn(bad)
        assert _compile(bad) is None


@pytest.mark.asyncio
@pytest.mark.parametrize("cohort", ["historical", "marked", "declared", "collection"])
@pytest.mark.parametrize("failure", ["late_conflict", "invalid_loop"])
async def test_real_atlas_loop_upgrade_rolls_back_and_replays_without_reexpansion(dbadmin_db, failure, cohort, monkeypatch, tmp_path):
    db = dbadmin_db
    records = await _sources(db, mixed=False)
    earlier, later = records
    code = "synthetic_linear_archived"
    if cohort == "collection":
        xml = _collection_xml(code)
        invalid = xml.replace(">Collection_batch_results</bpmn:loopDataOutputRef>", ">Missing</bpmn:loopDataOutputRef>")
        historic = _collection_xml(code, mode="literal_count", items=(7,), sequential=True)
        invalid_diagnostic = "must reference a visible collection data object"
        live = _collection_xml("synthetic_linear_live", mode="task_output")
        await db.execute(text("UPDATE public.documents SET content=:xml, content_hash=:digest, size_bytes=:size WHERE id=:id"),
            {"xml": live, "digest": sha256(live.encode()).hexdigest(), "size": len(live.encode()), "id": earlier["source"]})
    elif cohort == "declared":
        xml = _declared_count(code)
        invalid = xml.replace("number($instance_count)", "number($missing)")
        historic = _declared_count(code, shape="nested_task", sequential=False)
        invalid_diagnostic = "requires a declared integer variable"
    elif cohort == "marked":
        xml = _bpmn_markers(code, condition="$loopCounter + 1 <= 3")
        invalid = xml.replace('loopMaximum="3"', 'loopMaximum="-1"')
        historic = _bpmn_markers(code, inverse=True, condition="($loopCounter + 2) * 2 > 4", cardinality=1)
        invalid_diagnostic = "invalid standard loop maximum"
    else:
        xml = _nested(code)
        invalid = xml.replace('"items": "input.values"', '"items": "input.values()"')
        historic = _nested(code, items="[input.previous, 1]")
        invalid_diagnostic = "expression"
    assert invalid != xml
    body = invalid if failure == "invalid_loop" else xml
    await db.execute(text("UPDATE public.documents SET content=:xml, content_hash=:digest, size_bytes=:size WHERE id=:id"),
        {"xml": body, "digest": sha256(body.encode()).hexdigest(), "size": len(body.encode()), "id": later["source"]})
    await db.execute(text("UPDATE public.document_revisions SET content=:xml, content_hash=:digest WHERE id=:id"),
        {"xml": historic, "digest": sha256(historic.encode()).hexdigest(), "id": later["revision"]})
    if failure == "late_conflict":
        db.add(ProcessDefinitionRevision(id=later["revision"], process_id=earlier["target"],
            revision=29, bpmn_xml="Synthetic conflicting body"))
        await db.flush()
    await db.execute(text("ALTER TABLE public.process_definitions DROP COLUMN bpmn_xml CASCADE"))
    await db.execute(text("DELETE FROM public.dbadmin_actions WHERE key=:key"), {"key": KEY})
    await db.commit()
    versions = await _versions(db, records)
    await db.commit()

    complete = DbAdminRegistry()
    register_dbadmin(complete)
    registry = DbAdminRegistry()
    registry.register_action(next(action for action in complete.actions if action.key == KEY))
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda _registry: None)
    compat = AsyncMock(wraps=definition_migration.transfer_definitions)
    monkeypatch.setattr(definition_migration, "transfer_definitions", compat)
    first = await orchestrator.synchronize_database(target_registry=registry)
    assert first.verdict is DbAdminVerdict.FATAL
    assert first.transitions.column_added("process_definitions", "bpmn_xml")
    assert compat.await_count == int(failure == "invalid_loop")
    diagnostic = "copy a legacy BPMN Process revision: SQLSTATE 23505" if failure == "late_conflict" else invalid_diagnostic
    assert any(issue.object_name == KEY and diagnostic.lower() in issue.message.lower() for issue in first.issues)
    assert await _versions(db, records) == versions
    remain = (await db.execute(text("""SELECT id, document_id, bpmn_xml FROM public.process_definitions
        WHERE id=ANY(:ids) ORDER BY id"""), {"ids": [item["target"] for item in records]})).all()
    assert remain == [(item["target"], item["source"], None) for item in records]
    receipt = await db.get(DbAdminActionRecord, KEY)
    assert receipt is not None and receipt.status == "failed" and receipt.checksum == "process-owned-bpmn-and-history-v1"

    if failure == "late_conflict":
        await db.execute(text("DELETE FROM public.process_definition_revisions WHERE id=:id"), {"id": later["revision"]})
    else:
        await db.execute(text("UPDATE public.documents SET content=:xml, content_hash=:digest, size_bytes=:size WHERE id=:id"),
            {"xml": xml, "digest": sha256(xml.encode()).hexdigest(), "size": len(xml.encode()), "id": later["source"]})
    await db.commit()
    monkeypatch.setattr(definition_migration, "transfer_definitions", AsyncMock(
        side_effect=AssertionError("The admitted loop cohort must not call the Python compiler")))
    resumed = await orchestrator.synchronize_database(target_registry=registry)
    assert resumed.verdict is DbAdminVerdict.CONVERGED and not resumed.transitions.column_added("process_definitions", "bpmn_xml")
    assert any(action.key == KEY and action.status is DbAdminActionStatus.APPLIED for action in resumed.action_results)
    row = (await db.execute(text("""
        SELECT d.document_id,d.bpmn_xml,d.label,d.agent_id,d.lock_version,d.archived,
               s.global_access,s.group_access,g.user_id,g.can_write,
               r.bpmn_xml AS historic,r.author_agent_id,r.created_at,o.content AS source,o.deleted_at,run.launch_snapshot
        FROM public.process_definitions d JOIN public.share_configs s ON s.id=d.share_id
        JOIN public.share_grants g ON g.share_id=s.id
        JOIN public.process_definition_revisions r ON r.process_id=d.id AND r.id=:revision
        JOIN public.documents o ON o.id=:source
        JOIN public.process_runs run ON run.id=:run AND run.process_id=d.id WHERE d.id=:target
    """), {column: later[column] for column in ("revision", "source", "run", "target")})).mappings().one()
    assert (row["document_id"], row["bpmn_xml"], row["label"], row["agent_id"], row["lock_version"], row["archived"]) == (
        None, xml, later["title"], later["agent"], 11, True)
    assert (row["global_access"], row["group_access"], row["user_id"], row["can_write"]) == (1, 2, later["recipient"], True)
    assert (row["historic"], row["author_agent_id"], row["created_at"]) == (historic, later["agent"], later["date"])
    assert row["source"] == xml and row["deleted_at"] is not None
    assert row["launch_snapshot"] == {"original": ["preserved"]}
    converged = await _versions(db, records)
    await db.commit()
    final = await orchestrator.synchronize_database(target_registry=registry)
    assert final.verdict is DbAdminVerdict.CONVERGED and not final.action_results
    assert await _versions(db, records) == converged
    if cohort == "collection" and failure == "late_conflict":
        await db.commit()
        assert await db.scalar(text("SELECT bpmn_xml FROM public.process_definitions WHERE id=:id"), {"id": earlier["target"]}) == live
        await _run_migrated_collection(db, earlier, tmp_path)
