"""One signed release publishes a safe WASM preview and its Data template together."""

import asyncio
from datetime import datetime, timezone
from hashlib import sha256
import json
from pathlib import Path
from uuid import uuid4

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
import pytest
from sqlalchemy import select

from app.document.models import Document, DocumentAttachment
from app.plugin.models import PluginEvent, PluginRelease
from core.settings import settings
from core.storage import StoredFile, file_key
from plugins.sample.package import build
from tests.native_storage import native_storage_mounts as native_storage_mounts

from .test_native_document_plugin import _NUMERIC_BUILD, _standalone
from .test_plugins import _change, _install, _login, _preview, _upload


PLUGIN = "native.archive-guidance"
CONVERTER = f"{PLUGIN}.preview"
TEMPLATE = f"{PLUGIN}.model"
DOWNLOAD = f"/api/plugins/{PLUGIN}/templates/{TEMPLATE}"
LABELS = {"en": "Synthetic archive guidance", "fr": "Aide aux archives synthétique"}
FIRST = b'{"generation":1}\n'
NEXT = b'{"generation":3}\n'
RAW = b"Synthetic archive note.\n"


def _signed(root, key, version, extension, module, template, *, extra_family=False):
    (root / "backend").mkdir(parents=True)
    (root / "data").mkdir()
    (root / f"backend/{CONVERTER}.wasm").write_bytes(module)
    (root / f"data/{TEMPLATE}.json").write_bytes(template)
    contributions = [
        {"family": "preview_converter", "code": CONVERTER, "label": LABELS, "contract_version": 2,
         "wasm": {"source_extension": extension, "max_input_bytes": 1024, "max_output_bytes": 1024}},
        {"family": "data_template", "code": TEMPLATE, "label": LABELS, "contract_version": 1},
    ]
    if extra_family:
        code = f"{PLUGIN}.provider"
        (root / f"backend/{code}.json").write_text(json.dumps({
            "protocol": "chat_completions", "auth_type": "optional_api_key", "base_url": "http://127.0.0.1:1",
        }))
        contributions.append({"family": "llm_provider", "code": code, "label": LABELS, "contract_version": 2})
    (root / "manifest.json").write_text(json.dumps({
        "format_version": 3, "code": PLUGIN, "version": version,
        "label": LABELS, "description": LABELS, "minimum_galaris_version": "0.0.0",
        "maximum_galaris_version_exclusive": "999.0.0", "contributions": contributions,
    }))
    return build(root, key)


@pytest.mark.skipif(_NUMERIC_BUILD is None, reason="signed WASM admission requires packaged host metadata")
@pytest.mark.asyncio
async def test_standalone_publishes_and_withdraws_wasm_preview_and_template_as_one_release(
    committed_database, native_storage_mounts, tmp_path,
):
    key = Ed25519PrivateKey.generate()
    publisher = key.public_key().public_bytes_raw().hex()
    module = Path("/opt/galaris/samples/preview-note.wasm").read_bytes()
    first_zip = _signed(tmp_path / "first", key, "1.0.0", ".archive-first", module, FIRST)
    # This is a valid local WASM module with no exports, intentionally not a converter.
    bad_zip = _signed(tmp_path / "invalid", key, "2.0.0", ".archive-next", b"\x00asm\x01\x00\x00\x00", b'{"invalid":true}')
    next_zip = _signed(tmp_path / "next", key, "3.0.0", ".archive-next", module, NEXT)
    unrelated_zip = _signed(tmp_path / "extra", key, "4.0.0", ".archive-next", module, NEXT, extra_family=True)
    isolated = {"PLUGIN_CATALOG_REMOTE_URL": "", "PLUGIN_CATALOG_REMOTE_PUBLIC_KEY": ""}

    async with _standalone(settings.POSTGRES_DB, publisher, approved=False, environment=isolated) as native:
        untrusted_editor = await _login(native, "PLUGIN_EDIT")
        receipt = await _preview(native, untrusted_editor, first_zip)
        assert receipt["compatibility"] == "native_publisher_required"
        denied = await _install(native, untrusted_editor, first_zip, receipt)
        assert denied.status_code == 409 and denied.json()["detail"] == "native_publisher_required"
        async with committed_database() as reader:
            assert await reader.scalar(select(PluginRelease.id).where(PluginRelease.code == PLUGIN)) is None

    async with _standalone(settings.POSTGRES_DB, publisher, environment=isolated) as native:
        editor = await _login(native, "PLUGIN_EDIT")
        actor = await _login(native, "DOCUMENT_ACCESS", "PLUGIN_ACCESS")
        outsider = await _login(native, "DOCUMENT_ACCESS")
        actor_id = (await native.get("/api/auth/me", headers=actor)).json()["id"]
        document, old_attachment, next_attachment = uuid4(), uuid4(), uuid4()
        created = datetime.now(timezone.utc).isoformat()
        files = [(old_attachment, "note.archive-first"), (next_attachment, "note.archive-next")]
        metadata = {"document_attachments": [
            {"id": str(identifier), "name": name, "media_type": "application/octet-stream",
             "size_bytes": len(RAW), "created_at": created} for identifier, name in files
        ]}
        async with committed_database.begin() as writer:
            body = "<p>Synthetic release guidance.</p>"
            writer.add(Document(id=document, owner_user_id=actor_id, title="Synthetic archive guidance",
                                provider_code="native", resource_id=str(document), content=body,
                                content_hash=sha256(body.encode()).hexdigest(), size_bytes=len(body), metadata_=metadata))
            await writer.flush()
            for identifier, name in files:
                storage_key = file_key(identifier)
                path = native_storage_mounts.managed / storage_key
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(RAW)
                writer.add(StoredFile(id=identifier, name=name, media_type="application/octet-stream", size_bytes=len(RAW),
                                      sha256=sha256(RAW).hexdigest(), backend="disk", storage_key=storage_key))
                writer.add(DocumentAttachment(id=identifier, document_id=document, active=True))
        attachments = [f"/api/documents/{document}/attachments/{identifier}" for identifier, _ in files]

        async def read_model():
            response = await native.get(DOWNLOAD, headers=actor)
            if response.status_code == 404:
                return None
            assert response.status_code == 200 and response.headers["content-type"] == "application/json", response.text
            return response.content

        async def read_preview(path):
            response = await native.get(path, headers=actor, params={"preview": True})
            if response.status_code == 404:
                # This individual read may cross withdrawal and fail revalidation.
                return None
            assert response.status_code == 200, response.text
            return response.content

        async def observe():
            before = await read_model()
            preview = await asyncio.gather(*(read_preview(path) for path in attachments))
            after = await read_model()
            return before, tuple(preview), after

        generations = {None: (RAW, RAW), FIRST: (RAW.upper(), RAW), NEXT: (RAW, RAW.upper())}

        async def change_while_reading(receipt, operation, expected):
            started, done = asyncio.Event(), asyncio.Event()
            results = []

            async def read_until_done():
                while not done.is_set():
                    started.set()
                    results.append(await observe())

            observer = asyncio.create_task(read_until_done())
            try:
                await asyncio.wait_for(started.wait(), 4)
                response = await _change(native, editor, receipt, operation)
                assert response.status_code == 200 and response.json()["active"] == (operation == "activate"), response.text
            finally:
                done.set()
                await observer
            assert await observe() == (expected, generations[expected], expected)
            assert results
            for before, previews, after in results:
                assert before in generations and after in generations
                assert all(content in (None, RAW, RAW.upper()) for content in previews)
                # Separate HTTP requests can straddle the switch. With the
                # same receipt on both sides, neither view can mix generations.
                if before == after:
                    assert previews == generations[before]

        assert (await native.get(DOWNLOAD, headers=outsider)).status_code == 403
        assert (await native.get(attachments[0], headers=outsider, params={"preview": True})).status_code == 403
        extra = await native.post("/api/plugins/preview", headers=editor, files=_upload(unrelated_zip))
        assert extra.status_code == 422 and extra.json()["detail"] == "invalid_bundle"

        first = await _preview(native, editor, first_zip)
        assert first["compatibility"] == "supported" and first["digest"] == sha256(first_zip).hexdigest()
        assert (await _install(native, editor, first_zip, first)).status_code == 200
        assert await observe() == (None, generations[None], None)
        assert (await _change(native, editor, first, "activate")).status_code == 200
        assert await observe() == (FIRST, generations[FIRST], FIRST)

        broken = await _preview(native, editor, bad_zip)
        assert (await _install(native, editor, bad_zip, broken)).status_code == 200
        refused = await _change(native, editor, broken, "activate")
        assert refused.status_code == 409 and refused.json()["detail"] == "activation_error"
        assert await observe() == (FIRST, generations[FIRST], FIRST)
        async with committed_database() as reader:
            event = await reader.scalar(select(PluginEvent.operation).join(PluginRelease).where(
                PluginRelease.code == PLUGIN, PluginRelease.version == "2.0.0",
            ).order_by(PluginEvent.id.desc()))
            assert event == "activation_error"

        replacement = await _preview(native, editor, next_zip)
        assert (await _install(native, editor, next_zip, replacement)).status_code == 200
        await change_while_reading(replacement, "activate", NEXT)
        detail = (await native.get(f"/api/plugins/{PLUGIN}", headers=actor)).json()
        assert [row["digest"] for row in detail["releases"] if row["active"]] == [replacement["digest"]]
        # A host without executable publisher trust cannot expose the model
        # independently from the WASM family, even for an already-selected digest.
        async with _standalone(settings.POSTGRES_DB, publisher, approved=False, environment=isolated) as restricted:
            assert (await restricted.get(DOWNLOAD, headers=actor)).status_code == 404
            preview = await restricted.get(attachments[1], headers=actor, params={"preview": True})
            assert preview.status_code == 200 and preview.content == RAW
            receipts = (await restricted.get(f"/api/plugins/{PLUGIN}", headers=actor)).json()["releases"]
            [selected] = [row for row in receipts if row["selected"]]
            assert selected["digest"] == replacement["digest"] and not selected["active"]
            assert selected["compatibility"] == "native_publisher_required"
        assert await observe() == (NEXT, generations[NEXT], NEXT)
        await change_while_reading(replacement, "deactivate", None)
        assert (await _change(native, editor, replacement, "remove")).status_code == 200
        assert await observe() == (None, generations[None], None)
        for path in attachments:
            original = await native.get(path, headers=actor)
            assert original.status_code == 200 and original.content == RAW
