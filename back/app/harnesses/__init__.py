"""Configure and select externally operated OpenAI Messages endpoints."""

from .contracts import HarnessCapability, HarnessCredentials, HarnessTarget
from .facade import get_private_execution_credentials, resolve_agent_harness
from .openai_client import OpenAIHarnessClient
from . import agent_adapter as _agent_adapter  # noqa: F401 - registers the harness adapter # pyright: ignore[reportUnusedImport]

__all__ = [
    "HarnessCapability",
    "HarnessCredentials",
    "HarnessTarget",
    "OpenAIHarnessClient",
    "get_private_execution_credentials",
    "resolve_agent_harness",
]
