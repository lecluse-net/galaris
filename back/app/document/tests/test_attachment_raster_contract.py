"""Replay a synthetic raster corpus through the original attachment HTTP form."""

import base64
import json
import os
from dataclasses import dataclass
from io import BytesIO
from pathlib import Path

import pytest
from PIL import Image


@dataclass(frozen=True)
class RasterCase:
    name: str
    mime: str
    body: bytes
    # Each successful declaration is normalized by the original form path.
    accepted_mime: str | None
    error: str | None = None


def _encoded(image: Image.Image, format_name: str, **options) -> bytes:
    with BytesIO() as output:
        image.save(output, format_name, **options)
        return output.getvalue()


def raster_cases() -> list[RasterCase]:
    alpha = Image.new("RGBA", (11, 8), (20, 70, 180, 95))
    opaque = Image.new("RGB", (11, 8), (180, 80, 20))
    other = Image.new("RGBA", (11, 8), (20, 180, 70, 170))
    exif = Image.Exif()
    exif[274] = 6  # Orientation does not need to be applied during admission.
    png = _encoded(alpha, "PNG")
    jpeg = _encoded(opaque, "JPEG", exif=exif, progressive=True)
    gif = _encoded(opaque, "GIF")
    descriptor = 13 + (3 << ((gif[10] & 7) + 1) if gif[10] & 0x80 else 0)
    assert gif[descriptor] == 0x2C
    wide_frame = gif[:descriptor + 1] + (15_990).to_bytes(2, "little") + gif[descriptor + 3:]
    crc_offset = png.index(b"IDAT") + 4
    bad_png_checksum = png[:crc_offset] + bytes([png[crc_offset] ^ 1]) + png[crc_offset + 1:]
    unsupported = "Unsupported image format or dimensions."
    return [
        RasterCase("alpha.png", "image/png", png, "image/png"),
        RasterCase("media-parameter.png", "image/png; x-fixture=synthetic", png, "image/png"),
        RasterCase("apng.png", "image/png", _encoded(alpha, "PNG", save_all=True, append_images=[other]), "image/png"),
        RasterCase("orientation.jpg", "image/jpeg", jpeg, "image/jpeg"),
        RasterCase("cmyk.jpg", "image/jpeg", _encoded(opaque.convert("CMYK"), "JPEG"), "image/jpeg"),
        RasterCase("jpeg-header-admission.jpg", "image/jpeg", jpeg[:-2], "image/jpeg"),
        RasterCase("animated.gif", "image/gif", _encoded(alpha, "GIF", save_all=True, append_images=[other]), "image/gif"),
        RasterCase("first-frame-extent.gif", "image/gif", wide_frame, None, unsupported),
        RasterCase("lossy.webp", "image/webp", _encoded(opaque, "WEBP"), "image/webp"),
        RasterCase("alpha.webp", "image/webp", _encoded(alpha, "WEBP", lossless=True), "image/webp"),
        RasterCase("animated.webp", "image/webp",
                   _encoded(alpha, "WEBP", save_all=True, append_images=[other], duration=100), "image/webp"),
        RasterCase("multipage.tiff", "image/tiff",
                   _encoded(opaque, "TIFF", save_all=True, append_images=[other], compression="tiff_lzw", tiffinfo=exif),
                   "image/tiff"),
        RasterCase("bilevel-tiff.tiff", "image/tiff",
                   _encoded(opaque.convert("1"), "TIFF", compression="group4"), "image/tiff"),
        RasterCase("palette.tiff", "image/tiff",
                   _encoded(opaque.convert("P"), "TIFF"), "image/tiff"),
        RasterCase("big-tiff.tiff", "image/tiff", _encoded(opaque, "TIFF", big_tiff=True), "image/tiff"),
        RasterCase("side-limit.png", "image/png", _encoded(Image.new("1", (16_000, 1)), "PNG"), "image/png"),
        RasterCase("pixel-limit.png", "image/png", _encoded(Image.new("1", (10_000, 4_000)), "PNG"), "image/png"),
        RasterCase("over-side.png", "image/png", _encoded(Image.new("1", (16_001, 1)), "PNG"), None, unsupported),
        RasterCase("over-pixels.png", "image/png", _encoded(Image.new("1", (10_000, 4_001)), "PNG"), None, unsupported),
        RasterCase("wrong-mime.png", "image/jpeg", png, None, "Image MIME does not match decoded content."),
        RasterCase("unsupported.bmp", "image/bmp", _encoded(opaque, "BMP"), None, unsupported),
        RasterCase("not-an-image.jpg", "image/jpeg", b"synthetic raster rejection", None, "Invalid raster attachment."),
        RasterCase("short-header.jpg", "image/jpeg", jpeg[:16], None, "Invalid raster attachment."),
        # An incomplete or bad CRC is rejected. Pillow can surface these as a
        # SyntaxError, which the legacy router renders as a generic 500.
        RasterCase("short-end.png", "image/png", png[:-14], None),
        RasterCase("invalid-checksum.png", "image/png", bad_png_checksum, None),
    ]


@pytest.mark.asyncio
async def test_original_attachment_http_raster_admission(client):
    credentials = {
        "email": "fixture-raster-attachment@example.com",
        "password": "Synthetic-raster-attachment-password-21",
    }
    assert (await client.post("/api/auth/register", json=credentials)).status_code == 201
    login = await client.post("/api/auth/login-json", json=credentials)
    assert login.status_code == 200, login.text
    headers = {
        "Authorization": "Bearer " + login.json()["access_token"],
        "X-Editorial-Profile-Version": "1",
    }
    choices = (await client.get("/api/agents/selection", headers=headers)).json()
    agent_id = choices[0]["id"]
    created = await client.post("/api/documents", headers=headers, json={
        "title": "Synthetic raster attachment corpus",
        "owner_kind": "agent", "owner_id": agent_id, "actor_agent_id": agent_id,
    })
    assert created.status_code == 201, created.text
    path = f"/api/documents/{created.json()['id']}/attachments"
    accepted_ids = set()
    observations = []
    for case in raster_cases():
        response = await client.post(
            path, params={"actor_agent_id": agent_id}, headers=headers,
            files={"file": (case.name, case.body, case.mime)},
        )
        observed = {
            "name": case.name, "declared": case.mime, "bytes_b64": base64.b64encode(case.body).decode("ascii"),
            "status": response.status_code,
        }
        if case.accepted_mime is None:
            assert response.status_code in {422, 500}, (case.name, response.status_code, response.text)
            if case.error is not None:
                assert response.status_code == 422 and response.json()["detail"] == case.error, (case.name, response.text)
            observed["error"] = case.error
        else:
            assert response.status_code == 201, (case.name, response.text)
            uploaded = response.json()
            accepted_ids.add(uploaded["id"])
            assert (uploaded["name"], uploaded["media_type"], uploaded["size_bytes"]) == (
                case.name, case.accepted_mime, len(case.body),
            )
            original = await client.get(f"{path}/{uploaded['id']}", params={"agent_id": agent_id}, headers=headers)
            assert original.status_code == 200 and original.content == case.body
            assert original.headers["content-type"] == case.accepted_mime
            assert original.headers["content-disposition"].startswith("inline;")
            assert original.headers["x-content-type-options"] == "nosniff"
            observed["media_type"] = uploaded["media_type"]
        observations.append(observed)

    listed = await client.get(path, params={"agent_id": agent_id}, headers=headers)
    assert listed.status_code == 200, listed.text
    assert {row["id"] for row in listed.json()} == accepted_ids
    if output := os.environ.get("GALARIS_RASTER_HTTP_CORPUS"):
        Path(output).write_text(json.dumps(observations, indent=2) + "\n", encoding="utf-8")
