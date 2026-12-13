"""Only the model is scripted: Chat, MCP, approvals, WorkItems and Documents stay real."""

import json

from fastapi import APIRouter
from pydantic_ai.messages import ModelResponse, TextPart, ToolCallPart, ToolReturnPart
from pydantic_ai.models.function import DeltaToolCall
from sqlalchemy import select

from core.database import get_db, get_db_session
from tests.e2e_conversation_control import ControlledModel

router = APIRouter(prefix="/api/__test/document-authorization")
states = {}
INITIAL = "<h1>Synthetic authorization report</h1><p>Initial content preserved.</p>"
UPDATED = INITIAL + "<p>Background work contribution.</p>"


async def seed(agent_id):
    from app.connection import Connection, facade as connections
    from app.services import ServiceModel, sync_integrated_service_connections

    await sync_integrated_service_connections(agent_id)
    db = get_db()
    rows = (await db.execute(select(Connection, ServiceModel.code).join(ServiceModel).where(
        Connection.agent_id == agent_id, ServiceModel.code.in_(("file_sharing", "chat")),
    ))).all()
    assert len(rows) == 2
    for connection, code in rows:
        for name, mode in ({"file_create": "ask", "file_write": "ask", "file_read": "enabled"}
                           if code == "file_sharing" else {"work_run": "enabled"}).items():
            await connections.set_connection_function_state(connection.id, name, mode)
    states[agent_id] = {"calls": [], "uri": None}


def objects(value):
    """MCP results can contain JSON inside text content blocks."""
    if isinstance(value, str):
        try:
            yield from objects(json.loads(value))
        except (ValueError, TypeError):
            return
    elif isinstance(value, dict):
        yield value
        for nested in value.values():
            yield from objects(nested)
    elif isinstance(value, list):
        for nested in value:
            yield from objects(nested)


async def build_model(_llm, *, agent_id, purpose=None, **_kwargs):
    state = states[agent_id]
    work = str(purpose) == "agent.exec"

    def answer(messages, info):
        state["calls"].append(str(purpose))
        assert len(state["calls"]) < 40, "Unexpected model/tool loop"
        if str(purpose) == "agent.dispatch":
            return ModelResponse(parts=[TextPart('{"route":"EXEC","effort":"standard","language":"fr"}')])
        if str(purpose) == "conversation.work_objective":
            fields = {"label": "Synthetic document continuation",
                      "objective": f"<p>Compléter le document {state['uri']} en conservant son contenu initial.</p>",
                      "write_targets": [{"target": state["uri"],
                                         "request_quote": "lance un travail de fond pour le compléter",
                                         "context_quote": state["uri"]}]}
            return ModelResponse(parts=[ToolCallPart(info.output_tools[0].name, fields)])
        returns = [part for message in messages for part in message.parts if isinstance(part, ToolReturnPart)]
        relevant = [part for part in returns if part.tool_name in {
            "file_create", "file_read", "file_write", "work_run"}]
        latest = relevant[-1] if relevant else None
        if latest is not None and latest.outcome != "success":
            return ModelResponse(parts=[TextPart("Action interdite : aucun changement effectué après le refus.")])
        if latest is None:
            name, args = ("file_read", {"uri": state["uri"]}) if work else (
                "file_create", {"path": "document://", "name": "Synthetic authorization report", "content": INITIAL})
        elif latest.tool_name == "file_create":
            state["uri"] = next(item["uri"] for item in objects(latest.content) if "uri" in item)
            name, args = "work_run", {
                "label": "Synthetic document continuation",
                "objective": f"<p>Compléter le document {state['uri']} en conservant son contenu initial.</p>",
                "mode": "exec",
            }
        elif latest.tool_name == "work_run":
            receipt = list(objects(latest.content))
            assert any(item.get("created") for item in receipt), receipt
            return ModelResponse(parts=[TextPart("Document créé ; modification confiée à un travail de fond.")])
        elif latest.tool_name == "file_read":
            receipt = next(item for item in objects(latest.content) if "revision" in item)
            name, args = "file_write", {"uri": state["uri"], "content": UPDATED,
                                       "expected_revision": receipt["revision"]}
        else:
            return ModelResponse(parts=[TextPart("Document complété par le travail de fond.")])
        if name not in {tool.name for tool in info.function_tools}:
            return ModelResponse(parts=[ToolCallPart("search_tools", {"queries": [name]})])
        return ModelResponse(parts=[ToolCallPart(name, args)])

    async def stream(messages, info):
        for part in answer(messages, info).parts:
            if isinstance(part, TextPart):
                yield part.content
            elif isinstance(part, ToolCallPart):
                yield {0: DeltaToolCall(name=part.tool_name, json_args=json.dumps(part.args),
                                       tool_call_id=part.tool_call_id)}

    return ControlledModel(function=answer, stream_function=stream)


@router.get("/{agent_id}")
async def snapshot(agent_id: int):
    from app.document.models import Document, DocumentRevision
    from app.work.models import Work, WorkAttempt
    from app.services.authorization_models import ActionAuthorization

    async with get_db_session() as db:
        documents = list(await db.scalars(select(Document).where(Document.owner_agent_id == agent_id)))
        work_items = list(await db.scalars(select(Work).where(Work.agent_id == agent_id).order_by(Work.created_at)))
        approvals = list(await db.scalars(select(ActionAuthorization).where(
            ActionAuthorization.agent_id == agent_id).order_by(ActionAuthorization.created_at)))
        revisions = list(await db.scalars(select(DocumentRevision).where(
            DocumentRevision.document_id.in_([document.id for document in documents]))))
        attempts = list(await db.scalars(select(WorkAttempt).where(WorkAttempt.work_id.in_([work.id for work in work_items]))))
        return {"calls": states[agent_id]["calls"], "documents": [
            {"uri": f"document://{document.id}", "content": document.content, "revision": document.revision}
            for document in documents], "revisions": [revision.revision for revision in revisions],
            "work_items": [{"uri": f"galaris://work/{work.id}", "status": work.status.value, "paused": work.paused,
                       "lease": str(work.lease_token) if work.lease_token else None, "data": work.data,
                       "result": work.execution_result} for work in work_items],
            "attempts": [{"status": attempt.status, "finished": attempt.finished_at is not None} for attempt in attempts],
            "approvals": [{"id": str(row.id), "function": row.capability_name, "status": row.status,
                           "context": row.context_key, "interaction_id": str(row.interaction_id) if row.interaction_id else None}
                          for row in approvals]}
