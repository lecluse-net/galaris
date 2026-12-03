"""Compatibility decoder for images compiled before the native wire codec."""

from collections.abc import Awaitable, Callable
from typing import Any, Literal

import httpx2
from openai import AsyncOpenAI
from pydantic_ai.exceptions import ModelHTTPError
from pydantic_ai.messages import ModelMessagesTypeAdapter
from pydantic_ai.models import ModelRequestParameters
from pydantic_ai.models.openai import OpenAIChatModel, OpenAIResponsesModel
from pydantic_ai.providers.openai import OpenAIProvider

from app.agent.contracts import AIResult
from .call_capture import TextCallCapture
from .inference_journal import persist_events
from .provider_errors import ProviderHTTPError
from .text_inference import RecordedTextModel, message_for_part


async def decode_protocol(
    transport: httpx2.AsyncBaseTransport, protocol: Literal["chat", "responses"],
    *, model_name: str, stream: bool, capture: TextCallCapture, result: AIResult,
    publish: Callable[[dict[str, Any]], Awaitable[None]],
) -> object:
    client = httpx2.AsyncClient(transport=transport)
    try:
        async with AsyncOpenAI(api_key="internal", base_url="http://inference.invalid",
                              http_client=client, max_retries=0) as sdk:
            provider = OpenAIProvider(openai_client=sdk)
            model = (OpenAIChatModel(model_name, provider=provider) if protocol == "chat"
                     else OpenAIResponsesModel(model_name, provider=provider))
            if stream:
                native = await RecordedTextModel(model, capture).request([], None, ModelRequestParameters())
            else:
                native = await model.request([], None, ModelRequestParameters())
                assert capture.call_id is not None
                for index, part in enumerate(native.parts):
                    message = message_for_part(capture.call_id, index, part)
                    if message is not None:
                        result.add_message(message)
                        events = await persist_events(capture.call_id, [{
                            "kind": "message", "message": message.model_dump(mode="json"),
                        }])
                        await publish(events[0])
            return ModelMessagesTypeAdapter.dump_python([native], mode="json")
    except ModelHTTPError as exc:
        raise ProviderHTTPError(exc.status_code, exc.model_name, exc.body) from exc
