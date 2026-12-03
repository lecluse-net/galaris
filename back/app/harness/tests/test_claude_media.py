"""Verify the Claude attachment projection using the shared resource preparation."""

import builtins
import subprocess
import sys
from base64 import b64decode
from contextlib import asynccontextmanager
from pathlib import Path
from textwrap import dedent

import pytest

from app import file_share
from app.agent.contracts import TaskMessage
from app.file_share import MaterializedResource, ResourceContext, ResourceDescriptor
from app.harness.claude_media import claude_media_blocks
from app.llm import LLM
from core.document import DocumentPage, PreparedDocument


def test_claude_media_imports_without_pydantic_ai():
    result = subprocess.run(
        [sys.executable, "-c", dedent("""
            import sys
            from importlib.abc import MetaPathFinder

            class WithoutPydanticAI(MetaPathFinder):
                def find_spec(self, fullname, path=None, target=None):
                    if fullname == "pydantic_ai" or fullname.startswith("pydantic_ai."):
                        raise ImportError("Unexpected SDK dependency: " + fullname)

            sys.meta_path.insert(0, WithoutPydanticAI())
            from app.harness.claude_media import claude_media_blocks
        """)],
        capture_output=True, text=True, timeout=30, check=False,
    )
    assert result.returncode == 0, result.stderr


@pytest.mark.asyncio
async def test_claude_media_preserves_message_order_and_rechecks_attachment_access(tmp_path, monkeypatch):
    # The test suite can already have loaded the SDK. Detect import attempts
    # as well as cold imports, including during real resource preparation.
    original_import = builtins.__import__
    sdk_imports: list[str] = []

    def without_sdk(name, *args, **kwargs):
        if name == "pydantic_ai" or name.startswith("pydantic_ai."):
            sdk_imports.append(name)
            raise ImportError("Unexpected SDK dependency: " + name)
        return original_import(name, *args, **kwargs)

    monkeypatch.setattr(builtins, "__import__", without_sdk)
    photo_uri = "console://synthetic.png"
    pdf_uri = "console://synthetic.pdf"
    text_uri = "console://synthetic.txt"
    media = {
        photo_uri: ("synthetic.png", "image/png", b"synthetic photo"),
        pdf_uri: ("synthetic.pdf", "application/pdf", b"synthetic pdf"),
        text_uri: ("synthetic.txt", "text/plain", b"synthetic report text"),
    }
    page_data = b"synthetic prepared page image"
    (tmp_path / "page.png").write_bytes(page_data)
    materialized: list[tuple[str, Path]] = []
    deny_photo = False

    async def resource_info(ctx, uri):
        assert ctx.agent_id == 7
        if deny_photo and uri == photo_uri:
            raise PermissionError("restricted provider details")
        name, mime, data = media[uri]
        return ResourceDescriptor(uri=uri, name=name, media_type=mime, size=len(data))

    async def materialize(ctx, uri, path, *, max_bytes):
        assert ctx.agent_id == 7
        name, mime, data = media[uri]
        assert len(data) <= max_bytes
        materialized.append((uri, path))
        path.write_bytes(data)
        return MaterializedResource(uri, name, mime, len(data))

    @asynccontextmanager
    async def prepared(ctx, uri):
        assert ctx.agent_id == 7 and uri in {pdf_uri, text_uri}
        name, mime, _ = media[uri]
        page = DocumentPage(number=1, text="Synthetic report text",
                            image="page.png" if uri == text_uri else None)
        yield PreparedDocument(name=name, media_type=mime, sha256="synthetic", pages=[page]), tmp_path

    monkeypatch.setattr(file_share, "resource_info", resource_info)
    monkeypatch.setattr(file_share, "materialize_resource", materialize)
    monkeypatch.setattr(file_share, "prepared_resource", prepared)

    current = TaskMessage(resource_uris=[photo_uri])
    history = TaskMessage(resource_uris=[photo_uri, pdf_uri, text_uri])
    model = LLM(input_image=True, input_file=True, context_length=32_000)
    context = ResourceContext(7, "internal")

    blocks = await claude_media_blocks(model, context, [current], [history],
                                      prompt="Review these documents.", system_prompt="", tools=[])
    text_parts = [block["text"] for block in blocks if block["type"] == "text"]
    assert "Historical message attachments" in text_parts[0]
    assert any("Prepared text" in text and text_uri in text for text in text_parts)
    assert any("Synthetic report text" in text for text in text_parts)
    assert "Current message attachments" in text_parts[-2] and photo_uri in text_parts[-1]
    assert [(block["type"], block["source"]["media_type"], b64decode(block["source"]["data"]))
            for block in blocks if block["type"] != "text"] == [
        ("document", "application/pdf", media[pdf_uri][2]),
        ("image", "image/png", page_data),
        ("image", "image/png", media[photo_uri][2]),
    ]
    assert [uri for uri, _ in materialized] == [photo_uri, pdf_uri]
    assert all(not path.exists() for _, path in materialized)

    deny_photo = True
    reopened = await claude_media_blocks(model, context, [current], [],
                                        prompt="Review this image again.", system_prompt="", tools=[])
    assert all(block["type"] == "text" for block in reopened)
    assert photo_uri in reopened[-1]["text"] and "access denied" in reopened[-1]["text"]
    assert "restricted provider details" not in reopened[-1]["text"]
    assert [uri for uri, _ in materialized] == [photo_uri, pdf_uri]
    assert not sdk_imports
