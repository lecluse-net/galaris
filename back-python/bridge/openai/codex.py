"""ChatGPT/Codex bridge services exposed through app.llm contracts."""

from __future__ import annotations

from dataclasses import replace
from typing import Any

from app.llm.capabilities import AICapability
from app.llm.handlers import LLMModelInfo
from app.llm.provider_facade import (
    ChatStreamAdapter,
    ManagedRuntimeCredential,
    PreparedChatRequest,
    ProviderConnection,
    ProviderQuota,
    ResponsesOperation,
    model_catalog_metadata,
)

from . import codex_oauth
from .codex_quota import get_quota
from .codex_models import base_model_name, apply_model_variant
from .codex_responses import (
    CodexSSEAdapter,
    chat_completions_to_responses,
    normalize_responses_input,
    responses_to_chat_completion,
)


class CodexBridge:
    stream_only = True

    async def get_quota(self, connection: ProviderConnection) -> ProviderQuota:
        if connection.id is None:
            raise ValueError("A saved provider connection is required.")
        return await get_quota(connection.id)

    async def list_resources(
        self,
        connection: ProviderConnection,
        capability: AICapability,
    ) -> list[LLMModelInfo]:
        if capability != "chat" or connection.id is None:
            return []
        provider = await codex_oauth.get_provider(connection.id)
        if provider is None:
            return []
        models = await codex_oauth.list_models(provider)
        catalog = model_catalog_metadata()
        if catalog is None:
            return models
        # Enrich using real IDs so the variants retain the same capabilities and
        # context metadata. Keep each variant's identity and display name intact.
        enriched = await catalog.enrich_models(connection, [
            replace(model, id=base_model_name(model.id)) for model in models
        ])
        return [replace(model, id=original.id) for original, model in zip(models, enriched, strict=True)]

    async def get_model_metadata(
        self, connection: ProviderConnection, model_name: str,
    ) -> LLMModelInfo | None:
        catalog = model_catalog_metadata()
        if catalog is None:
            return None
        base = base_model_name(model_name)
        metadata = await catalog.get_model_metadata(connection, base)
        if metadata is None or base == model_name:
            return metadata
        return replace(metadata, id=model_name, name=f"{metadata.name or base} Fast")

    async def start_device_login(self, provider_id: int, *, on_behalf_of: int | None = None) -> dict[str, Any]:
        if on_behalf_of is None:
            return await codex_oauth.start_device_login(provider_id)
        return await codex_oauth.start_device_login(provider_id, on_behalf_of=on_behalf_of)

    async def poll_device_login(
        self,
        provider_id: int,
        *,
        device_auth_id: str,
        user_code: str,
        on_behalf_of: int | None = None,
    ) -> dict[str, Any]:
        return await codex_oauth.poll_device_login(
            provider_id,
            device_auth_id=device_auth_id,
            user_code=user_code,
            on_behalf_of=on_behalf_of,
        )

    async def disconnect(self, provider_id: int) -> None:
        await codex_oauth.disconnect(provider_id)

    async def get_runtime_credential(
        self,
        provider_id: int,
    ) -> ManagedRuntimeCredential:
        """Return fresh external-auth material without sharing the refresh token."""

        access_token = await codex_oauth.get_access_token(provider_id)
        account_id = codex_oauth.account_id(access_token)
        if account_id is None:
            raise RuntimeError("The connected ChatGPT account has no Codex account identifier.")
        return ManagedRuntimeCredential(
            auth_mode="chatgpt",
            secret=access_token,
            account_id=account_id,
            plan_type=codex_oauth.plan_type(access_token),
        )

    async def prepare_request(
        self,
        provider_id: int,
        connection: ProviderConnection,
        body: dict[str, Any],
        *,
        force_refresh: bool = False,
        force_stream: bool = False,
    ) -> PreparedChatRequest:
        token = await codex_oauth.get_access_token(
            provider_id,
            force_refresh=force_refresh,
        )
        forwarded = chat_completions_to_responses(apply_model_variant(body))
        if force_stream:
            forwarded["stream"] = True
        return PreparedChatRequest(
            endpoint=f"{connection.base_url.rstrip('/')}/responses",
            headers=codex_oauth.codex_request_headers(token),
            body=forwarded,
        )

    async def prepare_responses_request(
        self,
        provider_id: int,
        connection: ProviderConnection,
        body: dict[str, Any],
        *,
        operation: ResponsesOperation = "create",
        force_refresh: bool = False,
    ) -> PreparedChatRequest:
        """Prepare a native Responses request for the ChatGPT subscription endpoint."""

        token = await codex_oauth.get_access_token(
            provider_id,
            force_refresh=force_refresh,
        )
        suffix = "/responses/compact" if operation == "compact" else "/responses"
        forwarded = apply_model_variant(body, compact=operation == "compact")
        if operation == "create":
            if "input" in forwarded:
                forwarded["input"] = normalize_responses_input(forwarded["input"])
            # Codex requires SSE even when the internal caller wants a final JSON result.
            forwarded["stream"] = True
            # Match the Chat adapter: Codex rejects output caps and sampling settings,
            # including the default temperature supplied by structured callers (Goals).
            for parameter in ("max_output_tokens", "temperature", "top_p"):
                forwarded.pop(parameter, None)
        return PreparedChatRequest(
            endpoint=f"{connection.base_url.rstrip('/')}{suffix}",
            headers=codex_oauth.codex_request_headers(token),
            body=forwarded,
        )

    def normalize_response(
        self,
        payload: dict[str, Any],
        *,
        model: str,
    ) -> dict[str, Any]:
        return responses_to_chat_completion(payload, model=model)

    def create_stream_adapter(self, model: str) -> ChatStreamAdapter | None:
        return CodexSSEAdapter(model)
