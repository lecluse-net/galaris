"""Mammouth's OpenAI-compatible gateway and stateless Responses policy."""

from app.llm import ProviderConnection


class MammouthProtocol:
    def base_url(self, connection: ProviderConnection) -> str:
        base = connection.base_url.rstrip("/")
        return base if base.endswith("/v1") else f"{base}/v1"
