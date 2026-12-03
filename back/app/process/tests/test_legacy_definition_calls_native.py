"""Registered Call Activities migrated from live historical Process sources."""

from hashlib import sha256
from unittest.mock import AsyncMock

import pytest
from sqlalchemy import select, text

from app.agent import Agent, Title
from app.process import definition_migration, process_service, registry
from app.process.bpmn import GALARIS, Flow, Node, Workflow, compile_bpmn, to_bpmn
from app.process.dbadmin import register_dbadmin
from app.process.models import ProcessDefinitionRevision, ProcessRun
from app.process.native_definitions import read, update
from app.process.native_engine import NativeProcessEngine
from app.process.native_sharing import grant_agent
from app.process.tests.test_bpmn_call_starts import call_xml
from app.process.tests.test_legacy_definition_loops_native import _projection
from app.process.tests.test_legacy_definition_storage_native import KEY, _compile, _sources, _versions
from app.process.tests.test_native_bpmn import finish_run, tick_run
from app.process.values import Variable
from core.dbadmin import DbAdminActionStatus, DbAdminRegistry, DbAdminVerdict, orchestrator
from core.dbadmin.models import DbAdminActionRecord
from core.storage import NativeFileStorage, register_storage, reset_storage_registry
from core.user import UserModel


CALLER = "synthetic_linear_live"
TARGET = "synthetic_linear_archived"


def _call_graph(target=TARGET, *, direct=True):
    return Workflow(schema_version="galaris.bpmn/v2", variables=[
        Variable(name="request", type="string", nullable=False),
        Variable(name="unused", type="string", nullable=False),
        Variable(name="answer", type="int", nullable=False),
    ], nodes=[
        Node(id="begin", kind="start", inputs=["request", "unused"]),
        Node(id="call", kind="call", title="Synthetic registered call", inputs=["request", "unused"], outputs=["answer"],
            config={"process_code": target, **({"direct_call": True} if direct else {})}),
        Node(id="done", kind="end", outputs=["answer"]),
    ], flows=[Flow(id="enter", source="begin", target="call"), Flow(id="returned", source="call", target="done")])


def _target_graph(answer):
    return Workflow(schema_version="galaris.bpmn/v2", variables=[
        Variable(name="request", type="string", nullable=False),
        Variable(name="answer", type="int", nullable=False, default={"type": "int", "value": answer}),
        Variable(name="private_extra", type="bool", nullable=False, default={"type": "bool", "value": True}),
    ], nodes=[Node(id="begin", kind="start", inputs=["request"]), Node(id="done", kind="end", outputs=["private_extra", "answer"])],
        flows=[Flow(id="done_flow", source="begin", target="done")])


def _call_projection(graph):
    projection = _projection(graph)
    for node, entry in zip(graph.nodes, projection["nodes"], strict=True):
        if node.called_element is not None:
            entry["called_element"] = node.called_element.model_dump()
    for flow, entry in zip(graph.flows, projection["flows"], strict=True):
        if flow.called_start_event_id is not None:
            entry["called_start_event_id"] = flow.called_start_event_id
    return projection


@pytest.mark.parametrize("form", ["configured", "direct", "qname", "qname_repeat", "qname_long"])
def test_native_registered_calls_have_the_same_target_entry_and_ports_as_the_owner(form):
    if form.startswith("qname"):
        code = "synthetic_" + ("x" * 245 if form == "qname_long" else "target")
        graph = compile_bpmn(call_xml(f"target:Process_{code}", {"enter": "new_request"}, multi_instance=form == "qname_repeat"))
    else:
        graph = _call_graph(direct=form == "direct")
    xml = to_bpmn(graph, CALLER)
    owner = compile_bpmn(xml)
    assert _compile(xml) == _call_projection(owner)
    assert owner.node("call").called_process_code == (code if form.startswith("qname") else TARGET)


@pytest.mark.parametrize("violation", ["unbound_qname", "empty_target", "entry_on_end", "entry_into_direct_call", "v1_direct_call"])
def test_native_call_admission_never_retires_an_invalid_reference(violation):
    graph = compile_bpmn(call_xml("target:Process_synthetic_target", {"enter": "new_request"}))
    qname = to_bpmn(graph, CALLER)
    direct = to_bpmn(_call_graph(), CALLER)
    entry = "<bpmn:extensionElements><galaris:calledStartEvent>new_request</galaris:calledStartEvent></bpmn:extensionElements>"
    assert entry in qname
    malformed = {
        "unbound_qname": qname.replace('calledElement="called:Process_synthetic_target"', 'calledElement="unbound:Process_synthetic_target"'),
        "empty_target": qname.replace('calledElement="called:Process_synthetic_target"', ''),
        "entry_on_end": qname.replace('targetRef="call"', 'targetRef="done"'),
        "entry_into_direct_call": direct.replace('"schema_version": "galaris.bpmn/v2"',
            '"schema_version": "galaris.bpmn/v2", "token_semantics": "bpmn"', 1).replace(
            'id="enter" sourceRef="begin" targetRef="call" />', f'id="enter" sourceRef="begin" targetRef="call">{entry}</bpmn:sequenceFlow>'),
        "v1_direct_call": direct.replace('"schema_version": "galaris.bpmn/v2"', '"schema_version": "galaris.bpmn/v1"'),
    }[violation]
    assert malformed not in {qname, direct}
    with pytest.raises(ValueError):
        compile_bpmn(malformed)
    assert _compile(malformed) is None


def test_valid_unqualified_and_foreign_call_references_remain_with_the_owner_resolver():
    call = call_xml("target:TicketIntake", {"enter": "new_request"})
    sources = (call.replace(f'xmlns:target="{GALARIS}"', 'xmlns:target="urn:synthetic:ticket"'),
        call.replace('calledElement="target:TicketIntake"', 'calledElement="TicketIntake"'))
    for source in sources:
        owner = compile_bpmn(source)
        xml = to_bpmn(owner, CALLER)
        assert compile_bpmn(xml).node("call").called_element == owner.node("call").called_element
        assert _compile(xml) is None


async def _store_xml(db, record, xml, historic):
    await db.execute(text("""UPDATE public.documents SET content=:xml,content_hash=:digest,size_bytes=:size,deleted_at=NULL
        WHERE id=:id"""), {"id": record["source"], "xml": xml, "digest": sha256(xml.encode()).hexdigest(), "size": len(xml.encode())})
    await db.execute(text("UPDATE public.document_revisions SET content=:xml,content_hash=:digest WHERE id=:id"),
        {"id": record["revision"], "xml": historic, "digest": sha256(historic.encode()).hexdigest()})


async def _call_children(db, run_id):
    return list(await db.scalars(select(ProcessRun).where(ProcessRun.parent_run_id == run_id)))


async def _admitted_child(db, run_id):
    await process_service.process_start_jobs(engine_code="galaris")
    for _ in range(10):
        await tick_run(db, run_id)
        children = await _call_children(db, run_id)
        if children:
            assert len(children) == 1
            return children[0]
    pytest.fail("The imported registered caller did not admit its child")


@pytest.mark.asyncio
async def test_real_atlas_call_transfer_replays_and_runtime_preserves_acl_interfaces_and_frozen_child(dbadmin_db, monkeypatch, tmp_path):
    db = dbadmin_db
    records = await _sources(db, mixed=False)
    caller, target = records
    caller_xml = to_bpmn(_call_graph(), CALLER)
    target_xml = to_bpmn(_target_graph(7), TARGET)
    caller_historic = to_bpmn(_call_graph(direct=False), CALLER)
    target_historic = to_bpmn(_target_graph(3), TARGET)
    await _store_xml(db, caller, caller_xml, caller_historic)
    await _store_xml(db, target, target_xml, target_historic)
    await db.execute(text("""UPDATE public.share_configs s SET global_access=0,group_access=0
        FROM public.documents d WHERE d.id=:source AND s.id=d.share_id"""), {"source": target["source"]})
    title = Title(label="Synthetic unrelated call agent", gender="X")
    unrelated = UserModel(email="synthetic-call-outsider@example.test", hashed_password="unused")
    outsider = Agent(user=unrelated, title=title, code="synthetic-call-outsider", first_name="Synthetic", last_name="Outsider")
    db.add(outsider)
    db.add(ProcessDefinitionRevision(id=target["revision"], process_id=caller["target"],
        revision=29, bpmn_xml="Synthetic historical collision"))
    await db.flush()
    outsider_id = outsider.id
    await db.execute(text("ALTER TABLE public.process_definitions DROP COLUMN bpmn_xml CASCADE"))
    await db.execute(text("DELETE FROM public.dbadmin_actions WHERE key=:key"), {"key": KEY})
    await db.commit()
    original = await _versions(db, records)
    await db.commit()

    contributions = DbAdminRegistry()
    register_dbadmin(contributions)
    action_registry = DbAdminRegistry()
    action_registry.register_action(next(action for action in contributions.actions if action.key == KEY))
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda _registry: None)
    monkeypatch.setattr(definition_migration, "transfer_definitions", AsyncMock(
        side_effect=AssertionError("The admitted registered caller must not call the Python migration")))
    first = await orchestrator.synchronize_database(target_registry=action_registry)
    assert first.verdict is DbAdminVerdict.FATAL and first.transitions.column_added("process_definitions", "bpmn_xml")
    assert any(issue.object_name == KEY and "copy a legacy BPMN Process revision: SQLSTATE 23505" in issue.message for issue in first.issues)
    assert await _versions(db, records) == original
    failed = await db.get(DbAdminActionRecord, KEY)
    assert failed is not None and failed.status == "failed" and failed.checksum == "process-owned-bpmn-and-history-v1"
    await db.execute(text("DELETE FROM public.process_definition_revisions WHERE id=:id"), {"id": target["revision"]})
    await db.commit()

    resumed = await orchestrator.synchronize_database(target_registry=action_registry)
    assert resumed.verdict is DbAdminVerdict.CONVERGED and not resumed.transitions.column_added("process_definitions", "bpmn_xml")
    assert any(item.key == KEY and item.status is DbAdminActionStatus.APPLIED for item in resumed.action_results)
    for record, xml, historic in ((caller, caller_xml, caller_historic), (target, target_xml, target_historic)):
        actual = (await db.execute(text("""SELECT d.document_id,d.bpmn_xml,d.agent_id,d.lock_version,d.archived,
                o.deleted_at,o.content,r.bpmn_xml,r.author_agent_id,r.created_at,run.launch_snapshot,
                s.global_access,s.group_access,g.can_write
            FROM public.process_definitions d JOIN public.documents o ON o.id=:source
            JOIN public.process_definition_revisions r ON r.process_id=d.id AND r.id=:revision
            JOIN public.share_configs s ON s.id=d.share_id
            JOIN public.share_grants g ON g.share_id=s.id AND g.user_id=:recipient
            JOIN public.process_runs run ON run.id=:run AND run.process_id=d.id WHERE d.id=:definition"""),
            {"source": record["source"], "revision": record["revision"], "run": record["run"], "definition": record["target"],
             "recipient": record["recipient"]})).one()
        assert actual[:5] == (None, xml, record["agent"], 11, False)
        assert actual[5] is not None and actual[6:11] == (xml, historic, record["agent"], record["date"], {"original": ["preserved"]})
        assert actual[11:] == ((0, 0, True) if record is target else (1, 2, False))
    migrated = await _versions(db, records)
    await db.commit()
    unchanged = await orchestrator.synchronize_database(target_registry=action_registry)
    assert unchanged.verdict is DbAdminVerdict.CONVERGED and not unchanged.action_results
    assert await _versions(db, records) == migrated
    owner = caller["agent"]
    with pytest.raises(PermissionError):
        await read(TARGET, outsider_id)
    await grant_agent(CALLER, owner, outsider_id)
    assert not (await read(CALLER, outsider_id))["can_write"]
    await db.commit()

    reset_storage_registry()
    register_storage(NativeFileStorage(tmp_path, max_bytes=2_000_000))
    try:
        registry.register(NativeProcessEngine())
        inputs = {"request": {"type": "string", "value": "synthetic"}, "unused": {"type": "string", "value": "not forwarded"}}
        rejected = await process_service.start_process(agent_id=outsider_id, workflow_id=CALLER, input_data=inputs, typed_input=True)
        await process_service.process_start_jobs(engine_code="galaris")
        denied = await finish_run(db, rejected.run_id)
        assert denied.status == "error" and not await _call_children(db, rejected.run_id)
        admitted = await process_service.start_process(agent_id=owner, workflow_id=CALLER, input_data=inputs, typed_input=True)
        child = await _admitted_child(db, admitted.run_id)
        child_id = child.id
        assert child.launch_snapshot["definition"]["revision"] == 2 and child.launch_snapshot["definition"]["xml"] == target_xml
        # Forward only the child's declared request. Its own defaults are
        # then admitted by the child and persisted alongside that request.
        assert child.input == {"request": inputs["request"], "answer": {"type": "int", "value": 7},
            "private_extra": {"type": "bool", "value": True}}
        change = await update(TARGET, owner, expected_revision=2, graph=_target_graph(13))
        assert change["revision"] == 3
        registry.register(NativeProcessEngine())
        db.expire_all()
        await process_service.process_start_jobs(engine_code="galaris")
        assert (await finish_run(db, child_id)).output["private_extra"] == {"type": "bool", "value": True}
        finished = await finish_run(db, admitted.run_id)
        assert finished.status == "success" and finished.output == {"answer": {"type": "int", "value": 7}}
        assert [row.id for row in await _call_children(db, admitted.run_id)] == [child_id]

        renewed = await process_service.start_process(agent_id=owner, workflow_id=CALLER, input_data=inputs, typed_input=True)
        newer = await _admitted_child(db, renewed.run_id)
        assert newer.launch_snapshot["definition"]["revision"] == 3
        await process_service.process_start_jobs(engine_code="galaris")
        await finish_run(db, newer.id)
        current = await finish_run(db, renewed.run_id)
        assert current.status == "success" and current.output == {"answer": {"type": "int", "value": 13}}
    finally:
        reset_storage_registry()
