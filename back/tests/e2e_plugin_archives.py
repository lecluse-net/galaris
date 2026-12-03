"""Frozen synthetic plugin versions for the isolated full-stack browser suite."""

from base64 import b64decode
from hashlib import sha256
from io import BytesIO
import json
import re
from typing import Literal
from zipfile import ZipFile, ZipInfo

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from fastapi import APIRouter, Response

from core import settings

router = APIRouter(prefix="/api/__test/plugin-archives")
_KEY = Ed25519PrivateKey.from_private_bytes(sha256(b"public synthetic plugin e2e fixture signing key").digest())
_CODE = "fixture.revision-editor"
_LABEL = {"fr": "Éditeur de qualification", "en": "Qualification editor"}
# Frozen output of app/plugin/tests/fixtures/revision_editor.rs for release qualification.
# The production image can serve this fixture without a compiler or build assets.
_BACKEND = b64decode(
    "AGFzbQEAAAABEwNgAX8Bf2ADf39/AX9gAn9/AX8DBAMAAQIFAwEAEQYJAX8BQYCAwAALB0IEBm1l"
    "bW9yeQIAEGdhbGFyaXNfYWxsb2NhdGUAAA9nYWxhcmlzX2V4dHJhY3QAARBnYWxhcmlzX3ZhbGlk"
    "YXRlAAIKVAMRAEF/QYCAwIAAIABBgCBLGwsqACABQX8gAkGBIEkbQX8gASACTRtBfyABQYEgSRtB"
    "fyAAQYCAwIAARhsLFQBBACAAQYCAwIAARyABQYAgS3JrCw=="
)
_INITIAL = b"Original qualification content"
_FRONTEND_V1 = '''export function createFormat({ vue }) {
  return {
    editor: vue.defineComponent({ props: ['source'], setup(props) {
      const text = vue.ref('')
      vue.watch(() => props.source, async (source, previous, cleanup) => {
        const controller = new AbortController()
        cleanup(() => controller.abort())
        if (source) {
          const blob = await source.load(controller.signal)
          if (!controller.signal.aborted) text.value = await blob.text()
        }
      }, { immediate: true })
      return () => vue.h('p', text.value)
    }}),
    snapshot: async () => '<p>Qualification snapshot</p>',
  }
}
'''


def configure() -> None:
    settings.PLUGIN_TRUSTED_PUBLISHERS = {**settings.PLUGIN_TRUSTED_PUBLISHERS,
        "fixture": _KEY.public_key().public_bytes_raw().hex()}
    settings.PLUGIN_EXECUTABLE_PUBLISHERS = [*settings.PLUGIN_EXECUTABLE_PUBLISHERS, "fixture"]
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", settings.APP_VERSION):
        type(settings).APP_VERSION = "0.3.2"


def _fixture(version: Literal["1.0.0", "2.0.0", "3.0.0"]) -> bytes:
    backend = b"\x00asm\x01\x00\x00\x00" if version == "2.0.0" else _BACKEND
    frontend = ("throw new Error('Synthetic browser entry failure');\n" + _FRONTEND_V1
                if version == "3.0.0" else _FRONTEND_V1).encode()
    manifest = json.dumps({"format_version": 3, "code": _CODE, "version": version, "label": _LABEL,
        "description": _LABEL, "minimum_galaris_version": "0.1.0", "maximum_galaris_version_exclusive": "999.0.0",
        "contributions": [{"family": "document_format", "code": _CODE, "label": _LABEL, "version": 1,
            "contract_version": 2, "sha256": sha256(backend).hexdigest(), "frontend_sha256": sha256(frontend).hexdigest(),
            "initial_sha256": sha256(_INITIAL).hexdigest(),
            "wasm": {"media_type": "application/x-revision-editor", "source_extension": ".revision-editor",
                     "max_input_bytes": 4096, "max_text_bytes": 4096}}]},
        sort_keys=True, ensure_ascii=True, separators=(",", ":")).encode()
    target = BytesIO()
    with ZipFile(target, "w") as archive:
        for name, content in (("manifest.json", manifest), ("manifest.sig", _KEY.sign(manifest)),
            (f"backend/{_CODE}.wasm", backend), (f"backend/{_CODE}.bin", _INITIAL), (f"frontend/{_CODE}.mjs", frontend)):
            archive.writestr(ZipInfo(name), content)
    return target.getvalue()


@router.get("/{version}")
async def fixture(version: Literal["1.0.0", "2.0.0", "3.0.0"]) -> Response:
    return Response(_fixture(version), media_type="application/zip")
