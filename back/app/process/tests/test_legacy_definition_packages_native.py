"""Transfer an actual sibling BPMN package without changing Process resolution."""

from unittest.mock import AsyncMock

import pytest
from sqlalchemy import select, text

from app.process import definition_migration, process_service, registry
from app.process.bpmn import GALARIS, Flow, Node, Workflow, compile_bpmn, to_bpmn
from app.process.bpmn_document import select_model_document
from app.process.dbadmin import register_dbadmin
from app.process.models import ProcessDefinitionRevision, ProcessNodeAttempt, ProcessNodeRun, ProcessRun
from app.process.native_definitions import archive, update
from app.process.native_engine import NativeProcessEngine
from app.process.tests.test_bpmn_callable_imports import PACKAGE, complete_tree, definition, importing, invokes, process
from app.process.tests.test_legacy_definition_calls_native import _call_projection, _store_xml
from app.process.tests.test_legacy_definition_storage_native import KEY, _compile, _sources, _versions
from app.process.tests.test_native_bpmn import tick_run
from core.dbadmin import DbAdminActionStatus, DbAdminRegistry, DbAdminVerdict, orchestrator
from core.dbadmin.models import DbAdminActionRecord
from core.storage import NativeFileStorage, register_storage, reset_storage_registry


CALLER = "synthetic_linear_live"


def _package(reference="Child", *, final="original", children=None, namespace=PACKAGE):
    main = process("Main", invokes("Main", reference))
    sibling = process("Child", final=final, name="Synthetic local sibling") if children is None else children
    raw = definition(namespace, main + sibling, prefixes=f'xmlns:local="{namespace}"')
    return select_model_document(raw, "Main", validate=True)


@pytest.mark.parametrize("reference", ["Child", "local:Child"])
def test_sibling_package_preserves_the_owner_selector_and_reference(reference):
    xml = _package(reference)
    main = compile_bpmn(xml)
    assert _compile(xml) == _call_projection(main)
    assert main.node("Main_call").called_element.model_dump() == {
        "name": "Child", "namespace": PACKAGE if ":" in reference else None,
    }
    child_xml = select_model_document(xml, "Child", validate=True)
    selected_child = compile_bpmn(child_xml)
    assert _compile(child_xml) == _call_projection(selected_child)
    assert {node.id for node in selected_child.nodes} == {"Child_start", "Child_original"}


def test_registered_qname_keeps_precedence_even_with_literal_same_package_id():
    xml = _package("local:Process_Child", namespace=GALARIS,
        children=process("Child", invokes("Child", "Main")) + process("Process_Child", invokes("Process_Child", "Main")))
    owner = compile_bpmn(xml)
    assert owner.node("Main_call").called_process_code == "Child"
    assert _compile(xml) == _call_projection(owner)


@pytest.mark.parametrize("deferred", ["missing_target", "foreign_namespace", "cycle", "nonexecutable_child", "global_script"])
def test_valid_main_does_not_authorize_an_unproven_package(deferred):
    xml = {
        "missing_target": lambda: _package("Unresolved"),
        "foreign_namespace": lambda: _package("local:Child").replace(f'xmlns:local="{PACKAGE}"', 'xmlns:local="urn:synthetic:foreign"'),
        "cycle": lambda: _package(children=process("Child", invokes("Child", "Main"))),
        "nonexecutable_child": lambda: _package(children=process("Child", executable=False)),
        "global_script": lambda: _package(children='<globalScriptTask id="Child" scriptLanguage="text/x-python">'
            '<script>output = {}</script></globalScriptTask>'),
    }[deferred]()
    assert compile_bpmn(xml).node("Main_call").kind == "call"
    assert _compile(xml) is None


def test_call_package_does_not_accept_unknown_selection_or_bridge_imports():
    xml = _package()
    missing = xml.replace('processRef="Main"', 'processRef="Missing"')
    assert missing != xml
    with pytest.raises(ValueError, match="Unknown BPMN process"):
        compile_bpmn(missing)
    assert _compile(missing) is None

    namespace = "urn:synthetic:separate-model"
    imported = select_model_document(definition(PACKAGE,
        importing(namespace, "child.bpmn") + process("Main", invokes("Main", "lib:Child")) + process("Audit"),
        prefixes=f'xmlns:lib="{namespace}"'), "Main", validate=True)
    sources = {"location": "model/main.bpmn", "imports": {"model/child.bpmn": definition(namespace, process("Child"))}}
    assert compile_bpmn(imported, sources=sources).node("Main_call").called_element.namespace == namespace
    assert _compile(imported) is None


@pytest.mark.asyncio
async def test_real_atlas_sibling_package_replays_and_keeps_same_document_revision_through_worker_restart(dbadmin_db, monkeypatch, tmp_path):
    db = dbadmin_db
    records = await _sources(db, mixed=False)
    caller, rival = records
    xml = _package("Child")
    historic = _package("local:Child", final="historical")
    other = to_bpmn(Workflow(nodes=[Node(id="opening", kind="start"), Node(id="other", kind="end")],
        flows=[Flow(id="unrelated_flow", source="opening", target="other")]), "Child")
    await _store_xml(db, caller, xml, historic)
    await _store_xml(db, rival, other, other)
    await db.execute(text("UPDATE public.process_definitions SET code='Child',engine_process_id='Child' WHERE id=:id"), {"id": rival["target"]})
    db.add(ProcessDefinitionRevision(id=rival["revision"], process_id=caller["target"],
        revision=29, bpmn_xml="Synthetic historical collision"))
    await db.flush()
    await db.execute(text("ALTER TABLE public.process_definitions DROP COLUMN bpmn_xml CASCADE"))
    await db.execute(text("DELETE FROM public.dbadmin_actions WHERE key=:key"), {"key": KEY})
    await db.commit()
    original = await _versions(db, records)
    await db.commit()

    contributions = DbAdminRegistry()
    register_dbadmin(contributions)
    actions = DbAdminRegistry()
    actions.register_action(next(action for action in contributions.actions if action.key == KEY))
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda _registry: None)
    monkeypatch.setattr(definition_migration, "transfer_definitions", AsyncMock(
        side_effect=AssertionError("The admitted same-document package must not use the Python migration")))
    failed = await orchestrator.synchronize_database(target_registry=actions)
    assert failed.verdict is DbAdminVerdict.FATAL and failed.transitions.column_added("process_definitions", "bpmn_xml")
    assert any(issue.object_name == KEY and "copy a legacy BPMN Process revision: SQLSTATE 23505" in issue.message for issue in failed.issues)
    assert await _versions(db, records) == original
    receipt = await db.get(DbAdminActionRecord, KEY)
    assert receipt is not None and receipt.status == "failed" and receipt.checksum == "process-owned-bpmn-and-history-v1"
    await db.execute(text("DELETE FROM public.process_definition_revisions WHERE id=:id"), {"id": rival["revision"]})
    await db.commit()

    resumed = await orchestrator.synchronize_database(target_registry=actions)
    assert resumed.verdict is DbAdminVerdict.CONVERGED and not resumed.transitions.column_added("process_definitions", "bpmn_xml")
    assert any(action.key == KEY and action.status is DbAdminActionStatus.APPLIED for action in resumed.action_results)
    row = (await db.execute(text("""SELECT d.document_id,d.bpmn_xml,d.agent_id,d.lock_version,p.global_access,p.group_access,
            g.user_id,g.can_write,history.bpmn_xml,history.author_agent_id,history.created_at,source.content,source.deleted_at,run.launch_snapshot
        FROM public.process_definitions d JOIN public.share_configs p ON p.id=d.share_id
        JOIN public.share_grants g ON g.share_id=p.id AND g.user_id=:recipient
        JOIN public.process_definition_revisions history ON history.id=:revision AND history.process_id=d.id
        JOIN public.documents source ON source.id=:document JOIN public.process_runs run ON run.id=:run AND run.process_id=d.id
        WHERE d.id=:identity"""), {"recipient": caller["recipient"], "revision": caller["revision"], "document": caller["source"],
            "run": caller["run"], "identity": caller["target"]})).one()
    assert row[:12] == (None, xml, caller["agent"], 11, 1, 2, caller["recipient"], False, historic, caller["agent"], caller["date"], xml)
    assert row[12] is not None and row[13] == {"original": ["preserved"]}
    migrated = await _versions(db, records)
    await db.commit()
    unchanged = await orchestrator.synchronize_database(target_registry=actions)
    assert unchanged.verdict is DbAdminVerdict.CONVERGED and not unchanged.action_results
    assert await _versions(db, records) == migrated
    await db.commit()

    reset_storage_registry()
    register_storage(NativeFileStorage(tmp_path, max_bytes=2_000_000))
    try:
        registry.register(NativeProcessEngine())
        owner = caller["agent"]
        first = await process_service.start_process(agent_id=owner, workflow_id=CALLER, input_data={})
        await process_service.process_start_jobs(engine_code="galaris")
        for _ in range(10):
            await tick_run(db, first.run_id)
            child = await db.scalar(select(ProcessRun).where(ProcessRun.parent_run_id == first.run_id))
            if child is not None:
                break
        else:
            pytest.fail("The migrated caller did not admit its same-document child")
        child_id = child.id
        attempt = await db.get(ProcessNodeAttempt, child.caller_node_attempt_id)
        assert attempt is not None and attempt.child_run_id == child_id
        # Lose the caller-side receipt after the child's durable admission.
        attempt.child_run_id = None
        attempt.status = "intent"
        await db.commit()
        change = await update(CALLER, owner, expected_revision=2, xml=_package("Child", final="updated"), process_ref="Main")
        assert change["revision"] == 3
        second = await process_service.start_process(agent_id=owner, workflow_id=CALLER, input_data={})
        await archive(CALLER, owner, True)
        registry.register(NativeProcessEngine())
        db.expire_all()

        for run, revision, marker in ((first, 2, "Child_original"), (second, 3, "Child_updated")):
            completed = await complete_tree(db, run.run_id)
            assert completed.status == "success", completed.error_message
            child = (await db.scalars(select(ProcessRun).where(ProcessRun.parent_run_id == run.run_id))).one()
            if revision == 2:
                assert child.id == child_id
            assert child.process_id == caller["target"] and child.process_id != rival["target"]
            assert child.launch_snapshot["definition"]["revision"] == revision
            assert set(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == child.id))) == {"Child_start", marker}
    finally:
        reset_storage_registry()
