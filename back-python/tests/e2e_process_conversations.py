"""Synthetic model answers; the real Chat, controller, tools and Process engine run normally."""

import json
import re

from pydantic_ai.messages import ModelResponse, TextPart, ToolCallPart, ToolReturnPart
from pydantic_ai.models.function import DeltaToolCall

from app.harness.tool_results import decode_tool_result
from tests.e2e_conversation_control import ControlledModel

agents = set()


async def build_model(_llm, **_kwargs):
    def answer(messages, info):
        prompt = str(info.instructions) + str(messages)
        for part in messages[-1].parts:
            if not isinstance(part, ToolReturnPart):
                continue
            if part.tool_name == "process_respond":
                receipt = decode_tool_result(part.content)
                assert isinstance(receipt, dict) and receipt.get("completed") is True, receipt
                return ModelResponse(parts=[TextPart("Votre réponse a été enregistrée dans le processus.")])
            if part.tool_name == "process_pending":
                receipt = decode_tool_result(part.content)
                assert isinstance(receipt, dict) and isinstance(receipt.get("items"), list), receipt
                [activity] = receipt["items"]
                declarations = {item["name"] for item in activity["outputs"] or []}
                if "report" in declarations:
                    files = re.findall(r"chat://[^/\s]+/[0-9a-f-]{36}", prompt)
                    assert files, "The real controller must preserve the file-only message URI"
                    output = {"report": files[-1]}
                elif "accepted" in declarations:
                    output = {"accepted": False}
                else:
                    output = {"text": "Approved synthetic note"}
                return ModelResponse(parts=[ToolCallPart("process_respond",
                    {"reference": activity["reference"], "output": output})])
        if re.search(r"reference=#[A-F0-9]+ kind=process_human_activity", prompt):
            return ModelResponse(parts=[ToolCallPart("process_pending", {})])
        return ModelResponse(parts=[TextPart("Aucune demande de processus en attente.")])
    async def stream(messages, info):
        result = answer(messages, info)
        for part in result.parts:
            if isinstance(part, TextPart):
                yield part.content
            elif isinstance(part, ToolCallPart):
                yield {0: DeltaToolCall(name=part.tool_name, json_args=json.dumps(part.args),
                    tool_call_id=part.tool_call_id)}
    return ControlledModel(function=answer, stream_function=stream)
