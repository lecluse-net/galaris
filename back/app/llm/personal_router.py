"""Authenticated self-service preferences and bounded document audio operations."""

import httpx
from fastapi import APIRouter, Depends, File, Form, HTTPException, Response, UploadFile
from pydantic import BaseModel, Field

from core.authorize import Privileges, authorize
from core.i18n import tr
from core.user import get_current_user_id, get_user_record, register_admin_user_settings, require_web_session

from . import llm_provider_service, personal_service, transcription_service
from .budget import BudgetUnavailable, check_inference_budget
from .personal_service import NativeVoiceOptions, PersonalOptions, PersonalPreferences, PersonalSpeechError
from .provider_schemas import LLMProviderResponse, ProviderCatalogConfigure
from .subscription_policy import CHATGPT_CATALOG_CODE

router = APIRouter(prefix="/llm/me", tags=["personal-llm"])
user_router = APIRouter(prefix="/llm/users", tags=["user-llm"])
MAX_AUDIO_BYTES = 20 * 1024 * 1024


class SpeechRequest(BaseModel):
    html: str = Field(max_length=2_000_000)
    offset: int = Field(default=0, ge=0)


class TranscriptionResponse(BaseModel):
    text: str


class ChatGPTConnectionConsent(BaseModel):
    subscription_acknowledged: bool


def _user_id() -> int:
    user_id = get_current_user_id()
    if user_id is None:
        raise HTTPException(status_code=401)
    return user_id


async def _error(code: str, status_code: int = 400) -> HTTPException:
    return HTTPException(status_code=status_code, detail=await tr(f"personal_speech.{code}"))


@router.get("/preferences", dependencies=[Depends(require_web_session)])
@authorize()
async def get_preferences() -> PersonalPreferences:
    return await personal_service.preferences(_user_id())


@router.get("/chatgpt", dependencies=[Depends(require_web_session)])
@authorize()
async def get_chatgpt_connection() -> LLMProviderResponse | None:
    provider = await llm_provider_service.get_provider_by_catalog_code(
        CHATGPT_CATALOG_CODE, user_id=_user_id(),
    )
    return LLMProviderResponse.model_validate(provider) if provider is not None and provider.chatgpt_connection_present else None


@router.put("/chatgpt", dependencies=[Depends(require_web_session)])
@authorize()
async def configure_chatgpt_connection(data: ChatGPTConnectionConsent) -> LLMProviderResponse:
    try:
        provider = await llm_provider_service.configure_catalog_provider(
            CHATGPT_CATALOG_CODE, ProviderCatalogConfigure(
                user_id=_user_id(), is_active=data.subscription_acknowledged,
                subscription_acknowledged=data.subscription_acknowledged,
            ),
        )
    except ValueError as exc:
        raise HTTPException(status_code=422, detail=str(exc)) from exc
    return LLMProviderResponse.model_validate(provider)


@router.put("/preferences", dependencies=[Depends(require_web_session)])
@authorize()
async def put_preferences(values: PersonalPreferences) -> PersonalPreferences:
    try:
        return await personal_service.save_preferences(_user_id(), values)
    except PersonalSpeechError as exc:
        raise await _error(str(exc)) from exc


@router.get("/options", dependencies=[Depends(require_web_session)])
@authorize()
async def get_options(include_native_voices: bool = True) -> PersonalOptions:
    _user_id()
    return await personal_service.selection_options(include_native_voices=include_native_voices)


async def _write_admin_preferences(user_id: int, payload: dict[str, object]) -> None:
    try:
        await personal_service.write_preferences(user_id, PersonalPreferences.model_validate(payload))
    except PersonalSpeechError as exc:
        raise ValueError(await tr(f"personal_speech.{exc}")) from exc


register_admin_user_settings("models", _write_admin_preferences)


async def _require_user(user_id: int) -> None:
    if await get_user_record(user_id) is None:
        raise await _error("user_unavailable", 404)


@user_router.get("/{user_id}/preferences", dependencies=[Depends(require_web_session)])
@authorize(privileges=[Privileges.READ_USER, Privileges.UPDATE_USER])
async def get_user_preferences(user_id: int) -> PersonalPreferences:
    await _require_user(user_id)
    return await personal_service.preferences(user_id)


@user_router.put("/{user_id}/preferences", dependencies=[Depends(require_web_session)])
@authorize(privileges=Privileges.UPDATE_USER)
async def put_user_preferences(user_id: int, values: PersonalPreferences) -> PersonalPreferences:
    await _require_user(user_id)
    try:
        return await personal_service.save_preferences(user_id, values)
    except PersonalSpeechError as exc:
        raise await _error(str(exc)) from exc


@router.post("/transcription")
@authorize()
async def transcribe(
    file: UploadFile = File(...), language: str = Form(default="", max_length=20)
) -> TranscriptionResponse:
    user_id = _user_id()
    try:
        content = await file.read(MAX_AUDIO_BYTES + 1)
        if len(content) > MAX_AUDIO_BYTES:
            raise await _error("audio_too_large", 413)
        mime = (file.content_type or "").split(";", 1)[0].strip().lower()
        if not content or mime not in {
            "audio/webm",
            "audio/mp4",
            "audio/mpeg",
            "audio/ogg",
            "audio/wav",
            "audio/x-wav",
            "audio/flac",
        }:
            raise await _error("invalid_audio")
        text = await transcription_service.transcribe_audio(
            content,
            filename="dictation." + transcription_service.audio_format(mime),
            mime_type=mime,
            language=language,
            user_id=user_id,
        )
        return TranscriptionResponse(text=text)
    except PersonalSpeechError as exc:
        raise await _error(str(exc)) from exc
    except BudgetUnavailable as exc:
        raise HTTPException(429, detail=exc.detail()) from exc
    except (ValueError, RuntimeError, httpx.HTTPError) as exc:
        raise await _error("provider_failed", 502) from exc
    finally:
        await file.close()


@router.post("/speech")
@authorize()
async def speech(payload: SpeechRequest) -> Response:
    try:
        await check_inference_budget(_user_id())
        audio, offset, done = await personal_service.read_document(
            _user_id(), payload.html, payload.offset
        )
    except PersonalSpeechError as exc:
        raise await _error(str(exc)) from exc
    except BudgetUnavailable as exc:
        raise HTTPException(429, detail=exc.detail()) from exc
    except (ValueError, RuntimeError, httpx.HTTPError) as exc:
        raise await _error("provider_failed", 502) from exc
    return Response(
        content=audio,
        media_type="audio/mpeg",
        headers={
            "Cache-Control": "no-store",
            "X-Next-Offset": str(offset),
            "X-Speech-Done": str(done).lower(),
        },
    )


@router.get("/native-voices", dependencies=[Depends(require_web_session)])
@authorize()
async def get_native_voices() -> NativeVoiceOptions:
    _user_id()
    return await personal_service.native_voice_options()
