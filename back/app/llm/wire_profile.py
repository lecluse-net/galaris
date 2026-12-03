"""Capabilities understood by the native OpenAI-compatible wire renderers."""

from typing import Literal

from pydantic import BaseModel, ConfigDict


class WireModelProfile(BaseModel):
    model_config = ConfigDict(frozen=True, extra="forbid")

    system_role: str = "system"
    thinking_tags: tuple[str, str] = ("<think>", "</think>")
    supports_reasoning: bool = False
    reasoning_default: bool = False
    reasoning_can_be_disabled: bool = False
    supports_reasoning_context: bool = False
    supports_reasoning_mode: bool = False
    supports_encrypted_reasoning: bool = False
    supports_forced_tool_choice: bool = True
    supports_strict_tool_definition: bool = True
    unsupported_parameters: tuple[str, ...] = ()
    chat_thinking_mode: str = "auto"
    chat_thinking_field: str = ""
    chat_thinking_requires_field: bool = False


class ChatLoopProfile(BaseModel):
    """The frozen Chat wire projection used for one provider lane in a native loop."""

    model_config = ConfigDict(frozen=True, extra="forbid")

    system_role: Literal["system", "developer", "user"]
    thinking_tags: tuple[str, str]
    reasoning_mode: Literal["auto", "tags", "reasoning", "reasoning_content", "omit"]
    requires_reasoning_field: bool = False
