from types import SimpleNamespace
from unittest.mock import AsyncMock, MagicMock

import pytest

from app.llm import transcription_service
from app.llm.facade import ProviderConnection


@pytest.mark.asyncio
@pytest.mark.parametrize(("catalog_code", "api_key", "available"), [
    (None, None, True),
    ("groq", "synthetic-key", True),
    ("groq", None, False),
    ("mammouth", "synthetic-key", False),
])
async def test_transcription_availability_checks_provider_configuration(
    monkeypatch: pytest.MonkeyPatch, catalog_code: str | None, api_key: str | None, available: bool,
) -> None:
    connection = ProviderConnection(id=None, name="Synthetic", catalog_code=catalog_code,
                                    provider_type="openai_compatible", base_url="https://speech.test/v1", api_key=api_key)
    monkeypatch.setattr(
        transcription_service,
        "_selected_resource",
        AsyncMock(return_value=(SimpleNamespace(), connection)),
    )
    monkeypatch.setattr(
        transcription_service,
        "transcription_provider_for",
        MagicMock(return_value=None),
    )

    assert await transcription_service.transcription_available_for_agent(9) is available


@pytest.mark.asyncio
async def test_transcription_availability_rejects_a_missing_profile(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr(
        transcription_service,
        "_selected_resource",
        AsyncMock(
            side_effect=transcription_service.TranscriptionNotConfigured(
                "not configured"
            )
        ),
    )

    assert await transcription_service.transcription_available_for_agent(9) is False
