"""Call Activities admit the selected Process from a fixed BPMN model."""

from copy import deepcopy

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN
from app.process.models import ProcessNodeAttempt, ProcessNodeRun, ProcessRun
from app.process.native_definitions import archive, create, update

from .test_native_bpmn import finish_run, native as native, tick_run
from .test_wait_events import armed


PACKAGE = "urn:synthetic:bpmn:callable-package"
LIBRARY = "urn:synthetic:bpmn:callable-library"
SUPPORT = "urn:synthetic:bpmn:callable-support"
MAIN_PATH = "model/main.bpmn"
CHILD_PATH = "library/entry.bpmn"
SUPPORT_PATH = "library/nested/final.bpmn"


def definition(namespace, elements, *, prefixes=""):
    return f'<definitions xmlns="{BPMN}" targetNamespace="{namespace}" {prefixes}>{elements}</definitions>'


def importing(namespace, location):
    return f'<import namespace="{namespace}" location="{location}" importType="{BPMN}"/>'


def process(identity, activity="", *, executable=True, final="done", name=None, error_handler=""):
    name = name or identity
    first = f"{identity}_start"
    last = f"{identity}_{final}"
    link = (f'<sequenceFlow id="{identity}_first" sourceRef="{first}" targetRef="{identity}_call"/>'
        f'<sequenceFlow id="{identity}_next" sourceRef="{identity}_call" targetRef="{last}"/>' if activity else
        f'<sequenceFlow id="{identity}_next" sourceRef="{first}" targetRef="{last}"/>')
    return f'''<process id="{identity}" name="{name}" isExecutable="{str(executable).lower()}">
      <startEvent id="{first}"/>{activity}<endEvent id="{last}"/>{error_handler}{link}
    </process>'''


def invokes(owner, reference):
    return f'<callActivity id="{owner}_call" calledElement="{reference}"/>'


async def launched(owner, code, key):
    result = await process_service.start_process(agent_id=owner.id, workflow_id=code, input_data={}, idempotency_key=key)
    return result.run_id


async def complete_tree(db, root):
    descendants = select(ProcessRun.id).where(ProcessRun.root_run_id == root).order_by(ProcessRun.created_at)
    for _ in range(30):
        await process_service.process_start_jobs(engine_code="galaris")
        run = await tick_run(db, root)
        if run.status in process_service.TERMINAL_STATUSES:
            return run
        for child in await db.scalars(descendants):
            await tick_run(db, child)
    pytest.fail("The synthetic BPMN call tree has not reached a terminal state")


@pytest.mark.asyncio
@pytest.mark.parametrize("reference", ["Child", "local:Child"])
async def test_call_resolves_a_sibling_from_the_saved_document(db, native, reference):
    owner, _ = native
    await create(actor_agent_id=owner.id, title="Synthetic registered code collision", code="Child",
        xml=definition(PACKAGE, process("Different")))
    xml = definition(PACKAGE, process("Main", invokes("Main", reference)) + process("Child", name="Selected sibling"),
        prefixes=f'xmlns:local="{PACKAGE}"')
    record = await create(actor_agent_id=owner.id, title="Synthetic sibling call", xml=xml, process_ref="Main")
    root = await launched(owner, record.code, "start-sibling")
    if reference == "Child":
        pending = await db.get(ProcessRun, root)
        frozen = deepcopy(pending.launch_snapshot)
        call = next(node for node in frozen["definition"]["graph"]["nodes"] if node["id"] == "Main_call")
        assert call["called_element"]["namespace"] is None
        call["called_element"]["namespace"] = BPMN
        pending.launch_snapshot = frozen
        await db.commit()
    await process_service.process_start_jobs(engine_code="galaris")
    for _ in range(8):
        await tick_run(db, root)
        admitted = await db.scalar(select(ProcessRun).where(ProcessRun.parent_run_id == root))
        if admitted is not None:
            break
    else:
        pytest.fail("The Call Activity did not admit its sibling process")
    original_child = admitted.id
    receipt = await db.get(ProcessNodeAttempt, admitted.caller_node_attempt_id)
    receipt.child_run_id = None
    receipt.status = "intent"
    await db.commit()
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    result = await complete_tree(db, root)
    assert result.status == "success", result.error_message
    child = (await db.scalars(select(ProcessRun).where(ProcessRun.parent_run_id == root))).one()
    assert child.id == original_child
    assert child.process_id == record.id
    assert child.caller_node_attempt_id is not None
    assert child.launch_snapshot["process_label"] == "Selected sibling"
    assert child.launch_snapshot["definition"]["revision"] == 1
    assert set(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == child.id))) == {"Child_start", "Child_done"}


@pytest.mark.asyncio
async def test_nested_imported_calls_use_the_parent_revision_after_edit_archive_and_restart(db, native):
    owner, _ = native
    xml = definition(PACKAGE, importing(LIBRARY, "../library/entry.bpmn")
        + process("Main", invokes("Main", "lib:First")) + process("Audit"),
        prefixes=f'xmlns:lib="{LIBRARY}"')
    library = definition(LIBRARY, importing(SUPPORT, "nested/final.bpmn") + process("First", invokes("First", "lib:Last")),
        prefixes=f'xmlns:lib="{SUPPORT}"')
    final = definition(SUPPORT, importing(PACKAGE, "../../model/main.bpmn")
        + process("Last", invokes("Last", "root:Audit"), final="original"), prefixes=f'xmlns:root="{PACKAGE}"')
    sources = {CHILD_PATH: library, SUPPORT_PATH: final}
    record = await create(actor_agent_id=owner.id, title="Synthetic transitive call chain", xml=xml,
        process_ref="Main", location=MAIN_PATH, imports=sources)
    code, identity, owner_id = record.code, record.id, owner.id
    first = await launched(owner, code, "before-import-edit")
    revised = await update(code, owner_id, expected_revision=1, xml=xml, process_ref="Main",
        imports={**sources, SUPPORT_PATH: final.replace("Last_original", "Last_updated")})
    assert revised["revision"] == 2
    second = await launched(owner, code, "after-import-edit")
    await archive(code, owner_id, True)
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()

    for root, revision, marker in ((first, 1, "Last_original"), (second, 2, "Last_updated")):
        result = await complete_tree(db, root)
        assert result.status == "success", result.error_message
        child = (await db.scalars(select(ProcessRun).where(ProcessRun.parent_run_id == root))).one()
        grandchild = (await db.scalars(select(ProcessRun).where(ProcessRun.parent_run_id == child.id))).one()
        audit = (await db.scalars(select(ProcessRun).where(ProcessRun.parent_run_id == grandchild.id))).one()
        assert audit.root_run_id == grandchild.root_run_id == child.root_run_id == root
        assert audit.process_id == child.process_id == grandchild.process_id == identity
        assert child.launch_snapshot["definition"]["location"] == CHILD_PATH
        assert grandchild.launch_snapshot["definition"]["location"] == SUPPORT_PATH
        assert grandchild.launch_snapshot["definition"]["revision"] == child.launch_snapshot["definition"]["revision"] == revision
        assert audit.launch_snapshot["definition"]["location"] == MAIN_PATH
        assert set(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == grandchild.id))) == {
            "Last_start", "Last_call", marker,
        }
        assert set(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == audit.id))) == {
            "Audit_start", "Audit_done",
        }


@pytest.mark.asyncio
async def test_imported_process_error_reaches_the_boundary_and_new_retry_uses_the_current_package(db, native):
    owner, _ = native
    handler = '''<boundaryEvent id="fallback" attachedToRef="Main_call">
      <errorEventDefinition errorRef="Rejected"/></boundaryEvent>
      <endEvent id="recorded"/><sequenceFlow id="recover" sourceRef="fallback" targetRef="recorded"/>'''
    xml = definition(PACKAGE, importing(LIBRARY, "../library/entry.bpmn")
        + '<error id="Rejected" errorCode="ORDER_REJECTED"/>'
        + process("Main", invokes("Main", "lib:Child"), error_handler=handler), prefixes=f'xmlns:lib="{LIBRARY}"')
    failing = process("Child").replace('<endEvent id="Child_done"/>',
        '<endEvent id="Child_done"><errorEventDefinition errorRef="Rejected"/></endEvent>')
    child_xml = definition(LIBRARY, '<error id="Rejected" errorCode="ORDER_REJECTED"/>' + failing)
    record = await create(actor_agent_id=owner.id, title="Synthetic call with modeled error", xml=xml, imports={CHILD_PATH: child_xml}, location=MAIN_PATH)
    root = await launched(owner, record.code, "fail-child")
    result = await complete_tree(db, root)
    assert result.status == "success", result.error_message
    visited = set(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == root)))
    assert {"fallback", "recorded"} <= visited and "Main_done" not in visited
    child = (await db.scalars(select(ProcessRun).where(ProcessRun.parent_run_id == root))).one()
    assert child.error_code == "ORDER_REJECTED"
    current_child = definition(LIBRARY, process("Child"))
    await update(record.code, owner.id, expected_revision=1, xml=xml, imports={CHILD_PATH: current_child}, location=MAIN_PATH)
    retry = await process_service.launch_retry(child, agent_id=owner.id, workflow_id=record.code,
        idempotency_key="synthetic-current-child-retry")
    assert retry.run_id != child.id
    await update(record.code, owner.id, expected_revision=2, xml=xml,
        imports={CHILD_PATH: current_child.replace("Child_done", "Child_updated")}, location=MAIN_PATH)
    duplicate = await process_service.launch_retry(child, agent_id=owner.id, workflow_id=record.code,
        idempotency_key="synthetic-current-child-retry")
    assert duplicate.run_id == retry.run_id
    await process_service.process_start_jobs(engine_code="galaris")
    succeeded = await finish_run(db, retry.run_id)
    assert succeeded.status == "success" and succeeded.launch_snapshot["definition"]["revision"] == 2
    assert child.status == "error" and child.launch_snapshot["definition"]["revision"] == 1


@pytest.mark.asyncio
@pytest.mark.parametrize("target", ['<globalBusinessRuleTask id="Child"/>', process("Child", executable=False)])
async def test_unexecutable_callable_is_rejected_without_creating_a_child(db, native, target):
    owner, _ = native
    xml = definition(PACKAGE, importing(LIBRARY, "../library/entry.bpmn") + process("Main", invokes("Main", "lib:Child")),
        prefixes=f'xmlns:lib="{LIBRARY}"')
    record = await create(actor_agent_id=owner.id, title="Synthetic call to unavailable BPMN",
        xml=xml, imports={CHILD_PATH: definition(LIBRARY, target)}, location=MAIN_PATH)
    root = await launched(owner, record.code, "unavailable-target")
    result = await complete_tree(db, root)
    assert result.status == "error"
    assert await db.scalar(select(ProcessRun.id).where(ProcessRun.parent_run_id == root)) is None


@pytest.mark.asyncio
async def test_cancelling_parent_cancels_its_imported_process(db, native):
    owner, _ = native
    xml = definition(PACKAGE, importing(LIBRARY, "../library/entry.bpmn") + process("Main", invokes("Main", "lib:Child")),
        prefixes=f'xmlns:lib="{LIBRARY}"')
    wait = '''<process id="Child" isExecutable="true">
      <startEvent id="opened"/><intermediateCatchEvent id="wait">
        <timerEventDefinition><timeDuration>PT1H</timeDuration></timerEventDefinition>
      </intermediateCatchEvent><endEvent id="done"/>
      <sequenceFlow id="arm" sourceRef="opened" targetRef="wait"/>
      <sequenceFlow id="finish" sourceRef="wait" targetRef="done"/>
    </process>'''
    record = await create(actor_agent_id=owner.id, title="Synthetic long child", xml=xml, imports={CHILD_PATH: definition(LIBRARY, wait)}, location=MAIN_PATH)
    root = await launched(owner, record.code, "cancel-call-tree")
    await process_service.process_start_jobs(engine_code="galaris")
    for _ in range(8):
        await tick_run(db, root)
        child = await db.scalar(select(ProcessRun.id).where(ProcessRun.parent_run_id == root))
        if child is not None:
            break
    else:
        pytest.fail("The Call Activity did not admit the imported process")
    await process_service.process_start_jobs(engine_code="galaris")
    await armed(db, child, "wait")
    await process_service.cancel_run(root)
    assert (await complete_tree(db, root)).status == "cancelled"
    assert (await db.get(ProcessRun, child, populate_existing=True)).status == "cancelled"
