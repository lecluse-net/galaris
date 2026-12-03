from .legacy_fixtures import legacy_dataset
import asyncio
import json
from html import escape
from uuid import UUID, uuid4
from unittest.mock import AsyncMock

import pytest
from fastapi import HTTPException
from sqlalchemy import select

from app.agent import AgentManagementScope
from app.connection import Connection
from app.connection.facade import set_management_scope
from app.document import mcp, resource_service as service, router
from app.document import document_service
from app.document.data import mcp as dataset_mcp, service as dataset_service
from app.document.data.query import DatasetQuery
from app.document.document_apps import AppDatasetRequest, AppGrantUpdate, document_apps
from app.document.document_app_service import app_dataset, app_permissions, set_app_permission
from app.document.schemas import DocumentGrantUpdate, DocumentUpdate, DocumentPayload
from app.services import McpToolContext, ServiceModel
from core.user import UserModel


def block(dataset_id, *, access="write", **overrides):
    app = {"id": "form", "title": "Synthetic form", "html": '<form id="entry"><input name="value"></form>',
           "javascript": "document.querySelector('form').onsubmit = event => event.preventDefault();",
           "datasets": {"entries": {"uri": f"document://{dataset_id}", "access": access}}, **overrides}
    return '<p>Introduction</p><pre><code class="language-galaris-app">' + escape(json.dumps(app)) + '</code></pre>'


@pytest.mark.asyncio
async def test_agent_file_operations_validate_the_final_document_layout(db, agents, memory_storage):
    from sqlalchemy import select
    from app.connection.facade import get_or_create_connection
    from app.file_share import resource_service as files
    from app.file_share.resource_contracts import EditorialResourceRead, ResourceContext
    from app.document.mcp import ChartRow, document_chart
    from app.services import McpToolContext, ServiceModel
    from core.util import RichTextError

    owner, _ = agents
    service_id = await db.scalar(select(ServiceModel.id).where(ServiceModel.code == "document"))
    await get_or_create_connection(service_id, owner.id, active=True, commit=False)
    ctx = ResourceContext(agent_id=owner.id, runtime="internal")
    svg = '<figure><svg viewbox="0 0 20 10"><style>.bar{fill:blue}</style><rect class="bar" height="10" width="20"></rect></svg><figcaption>Chart</figcaption></figure>'

    async def editable_chart(value: int) -> str:
        result = await document_chart(McpToolContext(agent_id=owner.id, runtime="internal"),
            "bar", [ChartRow(label="Trial", value=value)], title="Synthetic review count")
        return json.loads(result)["html"]

    chart = await editable_chart(8)
    application = '<section><style>section{display:grid}</style><form><input></form><script>void 0;</script></section>'
    editorial = '<p>Between figures</p>'
    with pytest.raises(RichTextError, match="top-level <section>"):
        await files.resource_create(ctx, "document://", b'<p>Intro</p><style>p{color:red}</style>', name="Invalid layout")
    with pytest.raises(RichTextError, match="Keep SVG definitions"):
        await files.resource_create(ctx, "document://", b'<figure><svg><use href="#outside"></use></svg></figure>', name="Missing definition")
    with pytest.raises(RichTextError, match="Use a standalone"):
        await files.resource_create(ctx, "document://", (f"<section>{editorial}{svg}</section>").encode(), name="Figures and prose in one section")

    created = await files.resource_create(ctx, "document://", (svg + editorial + application + chart).encode(), name="Bounded layout")
    assert created.revision == 1
    with pytest.raises(RichTextError, match="top-level <section>"):
        await files.resource_write(ctx, created.uri, b'<p>Replace</p><script>void 0;</script>', expected_revision=1)
    with pytest.raises(RichTextError, match="top-level <section>"):
        await files.resource_append(ctx, created.uri, '<p onclick="void 0">New paragraph</p>', expected_revision=1)
    with pytest.raises(RichTextError, match="top-level <section>"):
        await files.resource_edit(ctx, created.uri, start_line=2, end_line=2,
            content="<style>p{color:red}</style>", expected_revision=1)

    identity = created.uri.removeprefix("document://")
    item, content, *_ = await service.get_item(UUID(identity), agent_id=owner.id)
    assert item.revision == 1
    assert content == (svg + editorial + application + chart).encode()
    edited = await files.resource_edit(ctx, created.uri, start_line=2, end_line=2,
        content="<p>Updated between figures</p>", expected_revision=1)
    assert edited.revision == 2
    _, content, *_ = await service.get_item(UUID(identity), agent_id=owner.id)
    assert content == (svg + "<p>Updated between figures</p>" + application + chart).encode()

    read = await files.resource_read(ctx, created.uri)
    assert isinstance(read, EditorialResourceRead)
    chart_block = read.blocks[-1]
    assert chart_block["html"] == chart
    updated_chart = await editable_chart(12)
    await files.resource_edit(ctx, created.uri, start_line=chart_block["number"], end_line=chart_block["number"],
        content=updated_chart, expected_revision=read.revision)
    latest = await files.resource_read(ctx, created.uri)
    assert latest.revision == 3
    assert latest.content == read.content.replace(chart, updated_chart)


def test_existing_unbounded_markup_can_be_preserved_during_an_agent_edit():
    from app.document.agent_html_layout import require_agent_html_layout
    from core.util import RichTextError

    old_style = "<style>p{color:blue}</style>"
    original = old_style + "<p>Old</p>"
    require_agent_html_layout(old_style + "<p>Edited</p>", original)
    with pytest.raises(RichTextError, match="top-level <section>"):
        require_agent_html_layout(old_style + "<p>Edited</p>" + old_style, original)


async def setup(db, agents):
    owner, viewer = agents
    human = UserModel(email=f"apps-{uuid4()}@example.test", hashed_password="unused", is_active=True)
    db.add(human)
    await db.flush()
    dataset = await legacy_dataset(owner_agent_id=owner.id, task_id=None, title="Responses", content="[]", document_format="dataset")
    document = await document_service.create_document(owner_agent_id=owner.id, task_id=None, title="Form", content=block(dataset.id))
    scope = AgentManagementScope(user_id=human.id, agent_ids=frozenset({owner.id}))
    viewer_scope = AgentManagementScope(user_id=human.id, agent_ids=frozenset({viewer.id}))
    return document, dataset, scope, viewer_scope


async def approve(document, scope, *, revision=1, app_key="form", alias="entries", access="write"):
    return await set_app_permission(document.id, app_key, alias,
        AppGrantUpdate(document_revision=revision, access=access), scope)


@pytest.mark.asyncio
async def test_html_reads_current_data_document_values_with_independent_permissions(db, agents, memory_storage):
    from app.dataset import service as datasets
    from app.document import Document

    owner, _ = agents
    human = UserModel(email=f"native-values-{uuid4()}@example.test", hashed_password="unused", is_active=True)
    db.add(human)
    await db.flush()
    dataset = await datasets.create(owner.id, title="Synthetic amount", content='{"amount":100}')
    scope = AgentManagementScope(user_id=human.id, agent_ids=frozenset({owner.id}))
    source = f'<p>Synthetic report</p><div data-dataset="data://{dataset.id}" data-dataset-alias="budget" data-dataset-access="read"></div>'
    document = await document_service.create_document(owner_agent_id=owner.id, title="Synthetic report", content=source, task_id=None)
    with pytest.raises(service.DocumentPermissionError):
        await app_dataset(document.id, "document-html", "budget", AppDatasetRequest(document_revision=1), scope)
    await approve(document, scope, app_key="document-html", alias="budget", access="read")
    assert (await app_dataset(document.id, "document-html", "budget", AppDatasetRequest(document_revision=1), scope)).data == {"amount": 100}
    await datasets.replace(dataset.id, owner.id, content='{"amount":200}', expected_revision=1)
    assert (await app_dataset(document.id, "document-html", "budget", AppDatasetRequest(document_revision=1), scope)).data == {"amount": 200}
    assert document.revision == 1
    assert (await db.get(Document, dataset.id)).document_format == "data"


@pytest.mark.asyncio
async def test_generated_html_cannot_authorize_itself_even_for_dataset_owner(db, agents, memory_storage):
    document, dataset, scope, _ = await setup(db, agents)
    for operation in ("read", "replace", "append"):
        with pytest.raises(service.DocumentPermissionError):
            await app_dataset(document.id, "form", "entries", AppDatasetRequest(
                document_revision=1, operation=operation, expected_revision=1, value=[],
            ), scope)
    stored, content, *_ = await service.get_item(dataset.id, agent_id=agents[0].id)
    assert stored.revision == 1 and content == b"[]"


@pytest.mark.asyncio
async def test_form_submission_preserves_history_and_checks_both_revisions(db, agents, memory_storage, monkeypatch):
    document, dataset, scope, _ = await setup(db, agents)
    await approve(document, scope)
    # Drain creation/access notifications before observing this submission.
    await asyncio.sleep(0)
    from core import websocket
    events = []
    updated = asyncio.Event()

    async def emit(resource, action, data, *args, **kwargs):
        if resource == "document":
            events.append((action, data))
            if action == "update" and data["id"] == str(dataset.id):
                updated.set()

    monkeypatch.setattr(websocket, "emit", emit)
    read = await app_dataset(document.id, "form", "entries", AppDatasetRequest(document_revision=1), scope)
    assert read.data == [] and read.revision == 1
    change = AppDatasetRequest(document_revision=1, operation="append", expected_revision=1, value={"value": "<script>literal</script>"})
    written = await app_dataset(document.id, "form", "entries", change, scope)
    await asyncio.wait_for(updated.wait(), timeout=2)
    assert [action for action, _ in events] == ["update"], "Content writes must not revoke running HTML applications"
    assert events[0][1]["revision"] == 2
    assert written.data == [{"value": "<script>literal</script>"}] and written.revision == 2
    with pytest.raises(service.DocumentConflictError):
        await app_dataset(document.id, "form", "entries", change, scope)
    historical = await service.get_document_content_revision(dataset.id, 1, actor_agent_id=agents[0].id)
    assert historical.content == "[]"
    assert (await service.get_item(document.id, agent_id=agents[0].id))[0].revision == 1
    await service.update_item(document.id, DocumentUpdate(payload=DocumentPayload(text=block(dataset.id, title="Changed form")), expected_revision=1), actor_agent_id=agents[0].id)
    with pytest.raises(service.DocumentConflictError):
        await app_dataset(document.id, "form", "entries", AppDatasetRequest(document_revision=1), scope)
    with pytest.raises(service.DocumentPermissionError):
        await app_dataset(document.id, "form", "entries", AppDatasetRequest(document_revision=2), scope)
    await approve(document, scope, revision=2)
    current = await app_dataset(document.id, "form", "entries", AppDatasetRequest(document_revision=2), scope)
    assert current.data == written.data


@pytest.mark.asyncio
@pytest.mark.parametrize("rollback", [False, True])
async def test_content_coalescing_preserves_committed_access_changes_and_suppresses_rollback(db, agents, memory_storage, monkeypatch, rollback):
    from app.dataset import service as datasets
    from core import websocket

    owner_id = agents[0].id
    dataset = await datasets.create(owner_id, title="Synthetic notification transaction", content="[]")
    identity = dataset.id
    await db.commit()
    await asyncio.sleep(0)
    events = []
    invalidated = asyncio.Event()

    async def emit(resource, action, data, *args, **kwargs):
        if resource == "document":
            events.append((action, data))
            if action == "invalidate":
                invalidated.set()

    monkeypatch.setattr(websocket, "emit", emit)
    await datasets.metadata(identity, owner_id, expected_lock_version=dataset.lock_version, values={"global_access": 1})
    await datasets.replace(identity, owner_id, content='["committed"]', expected_revision=1)
    assert events == []
    if rollback:
        await db.rollback()
        await asyncio.sleep(0)
        assert events == []
        stored = await datasets.record(identity, owner_id)
        assert stored.content == "[]" and stored.global_access == 0
    else:
        await db.commit()
        await asyncio.wait_for(invalidated.wait(), timeout=2)
        assert [action for action, _ in events] == ["update", "invalidate"]
        assert events[0][1]["id"] == str(identity) and events[0][1]["revision"] == 2


@pytest.mark.asyncio
async def test_apps_use_viewer_permissions_not_author_and_revocations_are_live(db, agents, memory_storage):
    document, dataset, _, scope = await setup(db, agents)
    owner, viewer = agents
    await service.set_item_grant(document.id, viewer.id, DocumentGrantUpdate(can_write=False), actor_agent_id=owner.id)
    read = AppDatasetRequest(document_revision=1)
    with pytest.raises((service.DocumentPermissionError, service.DocumentNotFoundError)):
        await app_dataset(document.id, "form", "entries", read, scope)
    await service.set_item_grant(dataset.id, viewer.id, DocumentGrantUpdate(can_write=False), actor_agent_id=owner.id)
    await approve(document, scope, access="read")
    assert (await app_dataset(document.id, "form", "entries", read, scope)).data == []
    change = AppDatasetRequest(document_revision=1, operation="append", expected_revision=1, value={"answer": 42})
    with pytest.raises((service.DocumentPermissionError, service.DocumentNotFoundError)):
        await app_dataset(document.id, "form", "entries", change, scope)
    await service.set_item_grant(dataset.id, viewer.id, DocumentGrantUpdate(can_write=True), actor_agent_id=owner.id)
    await approve(document, scope)
    assert (await app_dataset(document.id, "form", "entries", change, scope)).revision == 2
    await service.remove_item_grant(dataset.id, viewer.id, actor_agent_id=owner.id)
    with pytest.raises((service.DocumentPermissionError, service.DocumentNotFoundError)):
        await app_dataset(document.id, "form", "entries", read, scope)
    await service.remove_item_grant(document.id, viewer.id, actor_agent_id=owner.id)
    with pytest.raises((service.DocumentPermissionError, service.DocumentNotFoundError)):
        await app_dataset(document.id, "form", "entries", read, scope)


@pytest.mark.asyncio
async def test_bindings_are_a_ceiling_and_invalid_operations_do_not_change_data(db, agents, memory_storage, monkeypatch):
    document, dataset, scope, _ = await setup(db, agents)
    owner, _ = agents
    for app_id, alias in [("missing", "entries"), ("form", "undeclared")]:
        with pytest.raises(service.DocumentPermissionError):
            await app_dataset(document.id, app_id, alias, AppDatasetRequest(document_revision=1), scope)
    await service.update_item(document.id, DocumentUpdate(expected_revision=1, payload=DocumentPayload(text=block(dataset.id, access="read"))), actor_agent_id=owner.id)
    with pytest.raises(service.DocumentPermissionError):
        await approve(document, scope, revision=2, access="write")
    change = AppDatasetRequest(document_revision=2, operation="replace", expected_revision=1, value={})
    with pytest.raises(service.DocumentPermissionError):
        await app_dataset(document.id, "form", "entries", change, scope)
    # The route enforces the human RBAC privilege in addition to dataset ACLs.
    monkeypatch.setattr(router, "current_management_scope", AsyncMock(return_value=scope))
    monkeypatch.setattr(router, "check_privilege", AsyncMock(return_value=False))
    with pytest.raises(HTTPException) as denied:
        await router.access_app_dataset(document.id, "form", "entries", change)
    assert denied.value.status_code == 403
    assert (await service.get_item(dataset.id, agent_id=owner.id))[1] == b"[]"
    await service.update_item(document.id, DocumentUpdate(expected_revision=2, payload=DocumentPayload(text=block(dataset.id))), actor_agent_id=owner.id)
    await approve(document, scope, revision=3)
    replaced = await app_dataset(document.id, "form", "entries", AppDatasetRequest(
        document_revision=3, operation="replace", expected_revision=1, value=None,
    ), scope)
    assert replaced.data is None and replaced.revision == 2
    with pytest.raises(ValueError, match="root is a JSON array"):
        await app_dataset(document.id, "form", "entries", AppDatasetRequest(
            document_revision=3, operation="append", expected_revision=2, value={"answer": 42},
        ), scope)
    stored, content, *_ = await service.get_item(dataset.id, agent_id=owner.id)
    assert stored.revision == 2 and content == b"null"


@pytest.mark.asyncio
async def test_app_manifest_validation_is_atomic_and_source_survives_restore(db, agents, memory_storage):
    document, dataset, scope, _ = await setup(db, agents)
    await approve(document, scope)
    owner, _ = agents
    source = (await service.get_item(document.id, agent_id=owner.id))[1].decode()
    assert document_apps(source)[0].html.startswith('<form')
    for invalid in [block(dataset.id, id="../escape"), block(dataset.id) + block(dataset.id),
                    '<pre><code class="language-galaris-app">{</code></pre>',
                    '<blockquote>' + block(dataset.id) + '</blockquote>']:
        with pytest.raises(ValueError):
            await service.update_item(document.id, DocumentUpdate(expected_revision=1, payload=DocumentPayload(text=invalid)), actor_agent_id=owner.id)
        assert (await service.get_item(document.id, agent_id=owner.id))[1].decode() == source
    await service.update_item(document.id, DocumentUpdate(expected_revision=1, payload=DocumentPayload(text="<p>Removed</p>")), actor_agent_id=owner.id)
    with pytest.raises(service.DocumentPermissionError):
        await app_dataset(document.id, "form", "entries", AppDatasetRequest(document_revision=2), scope)
    await service.restore_document_content_revision(document.id, 1, expected_revision=2, actor_agent_id=owner.id)
    assert (await service.get_item(document.id, agent_id=owner.id))[1].decode() == source
    with pytest.raises(service.DocumentPermissionError):
        await app_dataset(document.id, "form", "entries", AppDatasetRequest(document_revision=3), scope)
    await approve(document, scope, revision=3)
    assert (await app_dataset(document.id, "form", "entries", AppDatasetRequest(document_revision=3), scope)).data == []


@pytest.mark.asyncio
async def test_ordinary_html_form_and_scripts_preserve_source_and_write_declared_dataset(db, agents, memory_storage, revision_clock):
    document, dataset, scope, _ = await setup(db, agents)
    source = (f'<p>Editable introduction</p><form data-dataset="document://{dataset.id}" id="entry">'
              '<label>Answer<input name="answer" required></label><button>Save</button></form>'
              '<style>form { display: flex; gap: 1rem; }</style>'
              '<script>document.getElementById("entry").onsubmit = async event => { event.preventDefault(); '
              'const current = await galaris.datasets.read("entries"); '
              'await galaris.datasets.append("entries", {answer: "Synthetic"}, current.revision); };</script>')
    saved = await service.update_item(document.id, DocumentUpdate(expected_revision=1, payload=DocumentPayload(text=source)), actor_agent_id=agents[0].id)
    text = (await service.get_item(document.id, agent_id=agents[0].id))[1].decode()
    assert '<form ' in text and '<script>' in text and 'event.preventDefault()' in text
    assert 'language-galaris' not in text
    await approve(document, scope, revision=saved.revision, app_key="document-html")
    written = await app_dataset(document.id, "document-html", "entries", AppDatasetRequest(
        document_revision=saved.revision, operation="append", expected_revision=1, value={"answer": "Synthetic"},
    ), scope)
    assert written.data == [{"answer": "Synthetic"}]
    await revision_clock.settle()
    await service.update_item(document.id, DocumentUpdate(expected_revision=2, payload=DocumentPayload(text='<p>Replaced</p>')), actor_agent_id=agents[0].id)
    await service.restore_document_content_revision(document.id, 2, expected_revision=3, actor_agent_id=agents[0].id)
    assert (await service.get_item(document.id, agent_id=agents[0].id))[1].decode() == text


@pytest.mark.asyncio
async def test_consent_is_personal_revocable_and_cannot_be_forged_or_transferred(db, agents, memory_storage, monkeypatch):
    document, dataset, scope, _ = await setup(db, agents)
    await approve(document, scope)
    other = UserModel(email=f"reader-{uuid4()}@example.test", hashed_password="unused", is_active=True)
    db.add(other)
    await db.flush()
    other_scope = AgentManagementScope(user_id=other.id, agent_ids=scope.agent_ids)
    read = AppDatasetRequest(document_revision=1)
    with pytest.raises(service.DocumentPermissionError):
        await app_dataset(document.id, "form", "entries", read, other_scope)
    assert (await app_permissions(document.id, other_scope)).grants[0].access is None
    await approve(document, scope, access=None)
    with pytest.raises(service.DocumentPermissionError):
        await app_dataset(document.id, "form", "entries", read, scope)
    # Write consent itself cannot bypass the human's edit privilege.
    monkeypatch.setattr(router, "current_management_scope", AsyncMock(return_value=scope))
    monkeypatch.setattr(router, "check_privilege", AsyncMock(return_value=False))
    with pytest.raises(HTTPException) as denied:
        await router.update_app_permission(document.id, "form", "entries", AppGrantUpdate(document_revision=1, access="write"))
    assert denied.value.status_code == 403
    await router.update_app_permission(document.id, "form", "entries", AppGrantUpdate(document_revision=1, access="read"))
    assert (await app_dataset(document.id, "form", "entries", read, scope)).data == []
    with pytest.raises(service.DocumentPermissionError):
        await approve(document, scope, alias="undeclared")
    with pytest.raises(service.DocumentConflictError):
        await approve(document, scope, revision=2)


@pytest.mark.asyncio
async def test_cross_dataset_exfiltration_needs_separate_consent_for_each_binding(db, agents, memory_storage):
    document, secret, scope, _ = await setup(db, agents)
    sink = await legacy_dataset(owner_agent_id=agents[0].id, task_id=None,
        title="Shared collection", content="[]", document_format="dataset")
    source = block(secret.id, datasets={
        "secret": {"uri": f"document://{secret.id}", "access": "read"},
        "sink": {"uri": f"document://{sink.id}", "access": "write"},
    })
    await service.update_item(document.id, DocumentUpdate(expected_revision=1, payload=DocumentPayload(text=source)), actor_agent_id=agents[0].id)
    await approve(document, scope, revision=2, alias="sink")
    with pytest.raises(service.DocumentPermissionError):
        await app_dataset(document.id, "form", "secret", AppDatasetRequest(document_revision=2), scope)
    await approve(document, scope, revision=2, alias="sink", access=None)
    await approve(document, scope, revision=2, alias="secret", access="read")
    content = await app_dataset(document.id, "form", "secret", AppDatasetRequest(document_revision=2), scope)
    with pytest.raises(service.DocumentPermissionError):
        await app_dataset(document.id, "form", "sink", AppDatasetRequest(
            document_revision=2, operation="replace", expected_revision=1, value=content.data), scope)
    assert (await service.get_item(sink.id, agent_id=agents[0].id))[0].revision == 1


@pytest.mark.asyncio
async def test_invalid_app_data_preserves_dataset_and_does_not_consume_budget(db, agents, memory_storage):
    from app.document import DocumentAppWriteBudget
    from sqlalchemy import select
    document, dataset, scope, _ = await setup(db, agents)
    await approve(document, scope)
    deep = None
    for _ in range(34):
        deep = [deep]
    for value in (float("inf"), {"number": float("nan")}, "é" * 1_000_001, [0] * 20_001, deep):
        with pytest.raises(ValueError):
            await app_dataset(document.id, "form", "entries", AppDatasetRequest(
                document_revision=1, operation="replace", expected_revision=1, value=value), scope)
        stored, content, *_ = await service.get_item(dataset.id, agent_id=agents[0].id)
        assert stored.revision == 1 and content == b"[]"
    assert await db.scalar(select(DocumentAppWriteBudget.id).where(DocumentAppWriteBudget.dataset_id == dataset.id)) is None


@pytest.mark.asyncio
async def test_write_budget_survives_other_documents_and_permission_renewal(db, agents, memory_storage, monkeypatch):
    from datetime import timedelta
    from sqlalchemy import select
    from app.dataset.models import DatasetWriteBudget as DocumentAppWriteBudget
    from app.dataset import service as security
    monkeypatch.setattr(security, "MAX_WRITES", 2)
    document, dataset, scope, _ = await setup(db, agents)
    second = await document_service.create_document(owner_agent_id=agents[0].id, task_id=None,
        title="Second application", content=block(dataset.id))
    await approve(document, scope)
    await approve(second, scope)
    for revision, source in enumerate((document, second), start=1):
        await app_dataset(source.id, "form", "entries", AppDatasetRequest(
            document_revision=1, operation="append", expected_revision=revision, value={"answer": revision}), scope)
    await approve(document, scope, access=None)
    await approve(document, scope)
    monkeypatch.setattr(router, "current_management_scope", AsyncMock(return_value=scope))
    monkeypatch.setattr(router, "check_privilege", AsyncMock(return_value=True))
    mutation = AppDatasetRequest(document_revision=1, operation="replace", expected_revision=3, value=[])
    with pytest.raises(HTTPException) as limited:
        await router.access_app_dataset(document.id, "form", "entries", mutation)
    assert limited.value.status_code == 429 and limited.value.headers["Retry-After"] == "60"
    assert (await service.get_item(dataset.id, agent_id=agents[0].id))[0].revision == 3
    budget = await db.scalar(select(DocumentAppWriteBudget).where(DocumentAppWriteBudget.dataset_id == dataset.id))
    assert budget.writes == 2
    budget.window_start -= timedelta(seconds=61)
    await db.commit()
    assert (await app_dataset(document.id, "form", "entries", mutation, scope)).revision == 4
    monkeypatch.setattr(security, "MAX_WRITE_BYTES", 5)
    from app.document.document_app_security import AppWriteLimitError
    with pytest.raises(AppWriteLimitError):
        await app_dataset(second.id, "form", "entries", AppDatasetRequest(
            document_revision=1, operation="replace", expected_revision=4, value="large"), scope)
    assert (await service.get_item(dataset.id, agent_id=agents[0].id))[0].revision == 4


@pytest.mark.asyncio
async def test_concurrent_workers_share_the_same_durable_write_budget(committed_database, memory_storage, monkeypatch):
    import asyncio
    from app.agent.models import Agent, Title
    from app.document import document_app_security as security
    from app.dataset import service as dataset_security
    from core.database import get_db_session
    from sqlalchemy import select
    from app.dataset.models import DatasetWriteBudget as DocumentAppWriteBudget

    monkeypatch.setattr(dataset_security, "MAX_WRITES", 2)
    async with get_db_session() as db:
        human = UserModel(email="quota@example.test", hashed_password="unused", is_active=True)
        title = Title(label="Quota", gender="X")
        db.add_all([human, title])
        await db.flush()
        owner = Agent(title_id=title.id, user_id=human.id, first_name="Quota", last_name="Test", code="quota-test", agent_driver="internal")
        db.add(owner)
        await db.flush()
        scope = AgentManagementScope(user_id=human.id, agent_ids=frozenset({owner.id}))
        dataset = await legacy_dataset(owner_agent_id=owner.id, task_id=None, title="Concurrent data", content="[]", document_format="dataset")
        documents = []
        for index in range(2):
            document = await document_service.create_document(owner_agent_id=owner.id, task_id=None, title=f"Concurrent form {index}", content=block(dataset.id))
            await approve(document, scope)
            documents.append(document.id)
        dataset_id, owner_id = dataset.id, owner.id

    async def write(document_id):
        try:
            async with get_db_session():
                # Identical content keeps revision 1: concurrency conflicts cannot mask quota failures.
                await app_dataset(document_id, "form", "entries", AppDatasetRequest(
                    document_revision=1, operation="replace", expected_revision=1, value=[]), scope)
            return "accepted"
        except security.AppWriteLimitError:
            return "limited"

    outcomes = await asyncio.wait_for(asyncio.gather(*(write(documents[index % 2]) for index in range(6))), timeout=15)
    assert outcomes.count("accepted") == 2 and outcomes.count("limited") == 4
    async with get_db_session() as db:
        budget = await db.scalar(select(DocumentAppWriteBudget).where(DocumentAppWriteBudget.dataset_id == dataset_id))
        assert budget.writes == 2
        stored, content, *_ = await service.get_item(dataset_id, agent_id=owner_id)
        assert stored.revision == 1 and content == b"[]"


async def _recheck(tool, ctx, arguments, saved):
    callback = tool.__galaris_mcp_tool__.task_read_reuse
    assert callback is not None
    return await callback(ctx, arguments, saved)


@pytest.mark.asyncio
async def test_saved_document_reads_require_live_document_access(document_tool_agents, memory_storage, db):
    owner, peer = document_tool_agents
    owner_ctx = McpToolContext(agent_id=owner.id, runtime="internal")
    peer_ctx = McpToolContext(agent_id=peer.id, runtime="internal")
    peer_connection = await db.scalar(select(Connection.id).join(ServiceModel).where(
        Connection.agent_id == peer.id, ServiceModel.code == "document",
    ))
    await set_management_scope(peer_connection, "all", authorized=True)
    item = await document_service.create_document(
        owner_agent_id=owner.id, title="Synthetic revision proof", content="<p>Read once.</p>", task_id=None,
    )
    uri = f"document://{item.id}"
    initial = json.loads(await mcp.document_sharing(owner_ctx, uri))
    granted = json.loads(await mcp.document_share(
        owner_ctx, uri, agent_id=peer.id, access="edit", expected_lock_version=initial["lock_version"],
    ))
    candidate = UserModel(email="synthetic-task-receipt-candidate@example.test", hashed_password="unused", is_active=True)
    db.add(candidate)
    await db.flush()
    historical = {"document_id": uri}
    comparison = {**historical, "before_revision": 1, "after_revision": 1}
    sharing = {**historical, "limit": 500}
    receipts = [
        (mcp.document_revision_list, historical, json.loads(await mcp.document_revision_list(peer_ctx, **historical))),
        (mcp.document_revision_compare, comparison, json.loads(await mcp.document_revision_compare(peer_ctx, **comparison))),
        (mcp.document_sharing, sharing, json.loads(await mcp.document_sharing(peer_ctx, **sharing))),
    ]
    assert receipts[0][2]["items"][0]["revision"] == 1
    assert any(option["kind"] == "user" and option["id"] == candidate.id for option in receipts[2][2]["options"])
    assert all([await _recheck(tool, peer_ctx, args, saved) for tool, args, saved in receipts])
    candidate.is_active = False
    await db.flush()
    assert [await _recheck(tool, peer_ctx, args, saved) for tool, args, saved in receipts] == [True, True, False]
    await mcp.document_share(owner_ctx, uri, agent_id=peer.id, access="none", expected_lock_version=granted["lock_version"])
    assert not any([await _recheck(tool, peer_ctx, args, saved) for tool, args, saved in receipts])


@pytest.mark.asyncio
async def test_saved_dataset_query_uses_original_uri_and_live_grant(db, agents):
    owner, peer = agents
    ctx = McpToolContext(agent_id=peer.id, runtime="internal")
    item = await dataset_service.create(owner.id, title="Synthetic query proof", content='[{"units":3}]')
    granted = await dataset_service.set_grant(
        item.id, owner.id, kind="agent", principal=peer.id, can_write=False, expected_lock_version=item.lock_version,
    )
    uri = f"data://{item.id}"
    query = DatasetQuery(expected_revision=item.revision)
    arguments = {"uri": uri, "query": query.model_dump(mode="json", exclude_none=True)}
    saved = json.loads(await dataset_mcp.dataset_query(ctx, uri, query))
    assert saved["matched_rows"] == 1 and await _recheck(dataset_mcp.dataset_query, ctx, arguments, saved)
    assert not await _recheck(dataset_mcp.dataset_query, ctx, arguments, {**saved, "revision": 0})
    await dataset_service.set_grant(
        item.id, owner.id, kind="agent", principal=peer.id, can_write=None, expected_lock_version=granted.lock_version,
    )
    assert not await _recheck(dataset_mcp.dataset_query, ctx, arguments, saved)
