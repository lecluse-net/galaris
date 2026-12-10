"""Provider for an operator-configured OpenAI Messages compatible Harness."""

from __future__ import annotations

from .agent_driver import OPENAI_MESSAGES_DRIVER

from .contracts import (
    HarnessCapability,
    HarnessProbeConfiguration,
)


async def validate_configuration(
    *,
    base_url: str | None,
    token: str | None,
    model: str | None,
) -> HarnessProbeConfiguration:
    """Validate one shared OpenAI Messages catalogue entry."""

    normalized_url, models = await probe_configuration(
        base_url=base_url,
        token=token,
    )
    selected_model = model
    if selected_model is None:
        if len(models) != 1:
            raise ValueError(
                "The Harness exposes multiple models; select one explicitly."
                if models
                else "The Harness did not expose any model."
            )
        selected_model = models[0]
    elif selected_model not in models:
        raise ValueError(f"The Harness does not expose model {selected_model!r}.")
    return HarnessProbeConfiguration(
        base_url=normalized_url,
        model=selected_model,
    )


async def probe_configuration(
    *,
    base_url: str | None,
    token: str | None,
) -> tuple[str, list[str]]:
    """Test the endpoint and return its normalized URL and advertised models."""

    if not base_url:
        raise ValueError("An OpenAI Messages Harness requires a base URL.")
    from .openai_client import OpenAIHarnessClient, normalize_base_url

    normalized_url = normalize_base_url(base_url)
    client = OpenAIHarnessClient(base_url=normalized_url, token=token)
    models = await client.list_models()
    if not models:
        raise ValueError("The Harness did not expose any model.")
    return normalized_url, models


class OpenAIMessagesProvider:
    pipeline_policy = OPENAI_MESSAGES_DRIVER.pipeline_policy
    code = "openai_messages"
    driver_code = "openai_messages"
    label = "OpenAI Messages"
    containerized = False
    max_parallel_work_items = 1

    def capabilities(self) -> frozenset[HarnessCapability]:
        return frozenset({"execute", "streaming"})

provider = OpenAIMessagesProvider()

__all__ = [
    "OpenAIMessagesProvider",
    "probe_configuration",
    "provider",
    "validate_configuration",
]
