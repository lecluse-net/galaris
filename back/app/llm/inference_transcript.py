"""Serialized inference messages, without a dependency on their original SDK."""

from typing import cast

from pydantic import JsonValue

type InferenceTranscript = list[dict[str, JsonValue]]


def decode_transcript(value: object) -> InferenceTranscript:
    """Keep JSON message objects verbatim, including unknown provider-specific parts."""
    if not isinstance(value, list) or not all(isinstance(item, dict) for item in cast(list[object], value)):
        raise ValueError("An inference transcript must be a JSON array of message objects.")
    # The archive and the reader protocol already enforce JSON as the storage
    # format. Inspecting known part kinds here would discard opaque history.
    return cast(InferenceTranscript, value)
