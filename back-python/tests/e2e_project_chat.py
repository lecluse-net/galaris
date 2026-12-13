"""Use the real chat turn and MCP loop with a deterministic model."""
import json
import re

from pydantic_ai.messages import ModelResponse, TextPart, ToolCallPart, ToolReturnPart
from pydantic_ai.models.function import DeltaToolCall
from sqlalchemy import select

from app.connection import Connection, facade as connections
from app.services import ServiceModel, sync_integrated_service_connections
from core.database import get_db
from tests.e2e_conversation_control import ControlledModel
from tests.e2e_document_authorization import objects

agents = set()


async def seed(agent_id):
    await sync_integrated_service_connections(agent_id)
    db = get_db()
    connection = await db.scalar(select(Connection.id).join(ServiceModel).where(
        Connection.agent_id == agent_id, ServiceModel.code == "project",
    ))
    assert connection is not None
    await connections.set_connection_function_state(connection, "project_comment", "enabled")
    await db.commit()
    agents.add(agent_id)


def build_model():
    def answer(messages, info):
        ids = re.findall(r"galaris://project_task/(\d+)", str(info.instructions) + str(messages))
        assert ids, "Missing task context"
        returns = [part for message in messages for part in message.parts if isinstance(part, ToolReturnPart)]
        assert len(returns) < 10
        if any(part.tool_name == "project_comment" for part in returns):
            return ModelResponse(parts=[TextPart("Commentaire envoyé.")])
        read = next((part for part in returns if part.tool_name == "project_get"), None)
        name, args = "project_get", {"id": int(ids[-1])}
        if read:
            receipt = next(item for item in objects(read.content) if "lock_version" in item)
            name = "project_comment"
            args = {"id": receipt["id"], "expected_lock_version": receipt["lock_version"],
                    "content": "<p>Les propositions ont été examinées.</p>"}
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
