"""Protocol fixtures shared by provider-boundary tests."""

from copy import deepcopy
import json

import pytest


@pytest.fixture
def chat_completions_sse():
    def encode(model, *, text="", tool=None, tools=(), terminal=True, reasoning=""):
        events = []
        calls = (tool,) if tool is not None else tools
        if calls:
            reasoning = reasoning or "Check the synthetic evidence."
            events.extend([
                {"role": "assistant", "reasoning_content": reasoning, "tool_calls": [
                    {"index": index, "id": identity, "type": "function",
                     "function": {"name": name, "arguments": arguments[:4]}}
                    for index, (name, identity, arguments) in enumerate(calls)
                ]},
                {"tool_calls": [{"index": index, "function": {"arguments": arguments[4:]}}
                                for index, (_, _, arguments) in reversed(list(enumerate(calls)))]},
            ])
        else:
            if reasoning:
                events.append({"role": "assistant", "reasoning_content": reasoning})
            events.append({"role": "assistant", "content": text})
        reason = "tool_calls" if calls else "stop"
        chunks = [
            {"choices": [{"index": 0, "delta": delta, "finish_reason": None}]}
            for delta in events
        ]
        if terminal:
            chunks.append({"choices": [{"index": 0, "delta": {}, "finish_reason": reason}],
                           "usage": {"prompt_tokens": 12, "completion_tokens": 3, "total_tokens": 15}})
        return "".join("data: " + json.dumps({
            "id": "synthetic-chat", "object": "chat.completion.chunk", "created": 1,
            "model": model, **chunk,
        }, ensure_ascii=False) + "\n\n" for chunk in chunks) + ("data: [DONE]\n\n" if terminal else "")

    return encode


@pytest.fixture
def responses_sse():
    """Emit a Responses stream with item deltas, including empty terminal output."""
    def encode(terminal, *, empty_terminal=False):
        events = [{"type": "response.created", "response": {
            **terminal, "status": "in_progress", "output": [], "usage": None,
        }}]
        for index, item in enumerate(terminal["output"]):
            initial = deepcopy(item)
            initial["status"] = "in_progress"
            if item["type"] == "function_call":
                initial["arguments"] = ""
            elif item["type"] == "message":
                initial["content"] = []
            elif item["type"] == "reasoning":
                initial["summary"] = []
                initial["content"] = []
                initial.pop("encrypted_content", None)
            events.append({"type": "response.output_item.added", "output_index": index, "item": initial})
            address = {"item_id": item["id"], "output_index": index}
            if item["type"] == "function_call":
                events.append({"type": "response.function_call_arguments.delta", **address, "delta": item["arguments"]})
                events.append({"type": "response.function_call_arguments.done", **address, "arguments": item["arguments"]})
            elif item["type"] == "message":
                for content_index, part in enumerate(item["content"]):
                    content_address = {**address, "content_index": content_index}
                    events.append({"type": "response.content_part.added", **content_address,
                        "part": {**part, "text": ""}})
                    events.append({"type": "response.output_text.delta", **content_address, "delta": part["text"]})
                    events.append({"type": "response.output_text.done", **content_address, "text": part["text"]})
                    events.append({"type": "response.content_part.done", **content_address, "part": part})
            elif item["type"] == "reasoning":
                for content_index, part in enumerate(item.get("content", [])):
                    content_address = {**address, "content_index": content_index}
                    events.append({"type": "response.reasoning_text.delta", **content_address,
                        "delta": part["text"]})
                    events.append({"type": "response.reasoning_text.done", **content_address,
                        "text": part["text"]})
                for summary_index, part in enumerate(item["summary"]):
                    summary_address = {**address, "summary_index": summary_index}
                    events.append({"type": "response.reasoning_summary_part.added", **summary_address,
                        "part": {**part, "text": ""}})
                    events.append({"type": "response.reasoning_summary_text.delta", **summary_address, "delta": part["text"]})
                    events.append({"type": "response.reasoning_summary_text.done", **summary_address, "text": part["text"]})
                    events.append({"type": "response.reasoning_summary_part.done", **summary_address, "part": part})
            events.append({"type": "response.output_item.done", "output_index": index, "item": item})
        terminal_type = "response.incomplete" if terminal["status"] == "incomplete" else "response.completed"
        events.append({"type": terminal_type, "response": {
            **terminal, "output": [] if empty_terminal else terminal["output"],
        }})
        return "".join(f"data: {json.dumps({**event, 'sequence_number': index})}\n\n"
            for index, event in enumerate(events))

    return encode
