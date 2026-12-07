"""Cached, bounded thumbnails for authorized documents and their attachments."""

from __future__ import annotations

import asyncio
from hashlib import sha256
from contextvars import Context
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Lock
from typing import Any, Protocol, cast
from uuid import UUID, uuid5

from loguru import logger
from PIL import Image, ImageDraw, ImageFont
from sqlalchemy import select, update

from core.database import get_db
from core.user import HumanActor
from core.document import OFFICE_EXTENSIONS, prepare_document

from core.preview import render_html_pdf, thumbnails
from core.preview import render_model_thumbnail, supports_model
from core.preview import render_svg_thumbnail
from core.preview import PreviewFile, prepare_preview
from core.params import runtime_settings
from core.util import source_code_media_type

from . import document_attachment_service, document_thumbnail_cache, resource_service as service
from .schemas import DocumentAttachmentPublic, DocumentThumbnailRender
from .models import Document


_work_items: dict[str, asyncio.Task[None]] = {}
class WebThumbnailCapture(Protocol):
    async def __call__(self, actor_agent_id: int | HumanActor, url: str, /, *, refresh: bool = False) -> tuple[bytes, str] | None: ...


class HtmlThumbnailCapture(Protocol):
    async def __call__(self, actor_agent_id: int | HumanActor, reference: str, content: bytes, /, *, refresh: bool = False) -> tuple[bytes, str] | None: ...


_web_thumbnail_capture: WebThumbnailCapture | None = None
_html_thumbnail_capture: HtmlThumbnailCapture | None = None
_document_capture_slots = asyncio.Semaphore(2)
# PDFium forbids simultaneous calls even for separate documents. Every native
# operation and close stays inside this process-wide critical section.
# https://pypdfium2.readthedocs.io/en/stable/python_api.html#incompatibility-with-threading
_pdfium_render_lock = Lock()


async def read_document_thumbnail(
    document_id: UUID, snapshot: DocumentThumbnailRender, *, actor_agent_id: int | HumanActor, force: bool = False,
) -> bytes | None:
    """Capture the saved HTML revision after checking the current reader's access."""
    item = await service.item_record(document_id, revisions=False, contents=False)
    if item is None:
        raise service.DocumentNotFoundError("Document not found.")
    await service.assert_item_access(item, actor_agent_id)
    if item.node_kind != "document":
        raise service.DocumentNotFoundError("Document not found.")
    if item.document_format == "dataset":
        return None
    if (snapshot.revision, snapshot.lock_version) != (item.revision, item.lock_version):
        raise service.DocumentConflictError("The document changed while preparing its thumbnail.")
    # Include the submitted snapshot so a reader cannot poison another reader's cache.
    digest = sha256(snapshot.html.encode("utf-8")).hexdigest()
    thumbnail_id = uuid5(document_id, f"first-page-webp/{item.content_hash}/{digest}")
    reference = f"document://{document_id}/thumbnail"
    cache_path = document_thumbnail_cache.cache_path(document_id, thumbnail_id)

    async def read_current(current: Document | None) -> bytes | None:
        if current is None or (current.revision, current.lock_version) != (snapshot.revision, snapshot.lock_version):
            return None
        if current.thumbnail_id != thumbnail_id:
            return None
        return await asyncio.to_thread(thumbnails.read, cache_path)

    cached = await read_current(item)
    if cached is not None and not force:
        return cached
    async with thumbnails.generation(reference), _document_capture_slots:
        cached = await read_current(await service.item_record(document_id, revisions=False, contents=False))
        if cached is not None and not force:
            return cached
        publishing = False
        try:
            pdf = await render_html_pdf(snapshot.html, first_page_only=True)
            result = await asyncio.to_thread(_printed_document_thumbnail, pdf)
            if result is not None:
                # Lock only at publication: editing remains possible during rendering.
                db = get_db()
                publishing = True
                await db.scalar(select(Document.id).where(Document.id == document_id).with_for_update())
                await db.scalar(select(Document.id).where(Document.id == document_id).with_for_update())
                current = await service.item_record(document_id, revisions=False, contents=False)
                if current is None or (current.revision, current.lock_version) != (snapshot.revision, snapshot.lock_version):
                    await db.commit()
                    return None
                await service.assert_item_access(current, actor_agent_id)
                await asyncio.to_thread(thumbnails.write, cache_path, result)
                # This derivative changes neither the document's audit date nor its revision.
                await db.execute(update(Document).where(Document.id == document_id).values(
                    thumbnail_id=thumbnail_id, updated_at=Document.updated_at,
                ))
                await db.commit()
                await cleanup_current_document_thumbnail(document_id)
                return result
            return None
        except Exception as exc:
            if publishing:
                await get_db().rollback()
                await cleanup_current_document_thumbnail(document_id)
            logger.debug("Document thumbnail capture failed (error_type={})", type(exc).__name__)
            return None


async def cleanup_current_document_thumbnail(document_id: UUID) -> None:
    """Remove obsolete files while protecting the currently published pointer."""
    db = get_db()
    try:
        await db.scalar(select(Document.id).where(Document.id == document_id).with_for_update())
        thumbnail_id = await db.scalar(select(Document.thumbnail_id).where(
            Document.id == document_id, Document.deleted_at.is_(None),
        ).with_for_update())
        await asyncio.to_thread(document_thumbnail_cache.invalidate, document_id, thumbnail_id)
        await db.commit()
    except Exception as exc:
        await db.rollback()
        logger.debug("Document thumbnail cleanup failed (error_type={})", type(exc).__name__)


def register_web_thumbnail_capture(
    capture: WebThumbnailCapture, *, html_capture: HtmlThumbnailCapture,
) -> None:
    """Inject the optional browser capability at the application composition root."""

    global _web_thumbnail_capture, _html_thumbnail_capture
    _web_thumbnail_capture = capture
    _html_thumbnail_capture = html_capture


def _printed_document_thumbnail(content: bytes) -> bytes | None:
    """Fit the first printed page without cropping or changing its proportions."""
    return _first_pdf_page_thumbnail(content)


def _first_pdf_page_thumbnail(source: bytes | str) -> bytes | None:
    with _pdfium_render_lock:
        import pypdfium2 as pdfium  # type: ignore

        with pdfium.PdfDocument(source) as document:
            if not len(document):
                return None
            page = document[0]
            try:
                bitmap = cast(Any, page).render(scale=2)
                try:
                    image = cast(Image.Image, bitmap.to_pil())
                    try:
                        return thumbnails.encode(image)
                    finally:
                        image.close()
                finally:
                    bitmap.close()
            finally:
                page.close()


def _reference(document_id: UUID, attachment_id: UUID) -> str:
    return f"document://{document_id}/attachments/{attachment_id}"


def _pdf_thumbnail(path: Path) -> bytes | None:
    try:
        return _first_pdf_page_thumbnail(str(path))
    except Exception:
        return None


async def render_file_thumbnail(path: Path, name: str, media_type: str) -> bytes | None:
    """Reuse bounded attachment renderers for an authorized catalogue source."""
    async with prepare_preview(PreviewFile(path, name, media_type)) as prepared:
        return await _render_file_thumbnail(prepared.path, prepared.name, prepared.media_type)


async def _render_file_thumbnail(path: Path, name: str, media_type: str) -> bytes | None:
    async with _document_capture_slots:
        media_type = media_type.split(";", 1)[0].strip().casefold()
        if source_code_media_type(name, media_type):
            return await asyncio.to_thread(_text_thumbnail, path)
        if supports_model(media_type, name):
            return await render_model_thumbnail(path, name, media_type)
        if Path(name).suffix.casefold() in OFFICE_EXTENSIONS:
            with TemporaryDirectory(prefix="file-thumbnail-") as temporary:
                directory = Path(temporary)
                prepared = await prepare_document(path, name, media_type, directory, preview_only=True)
                image = prepared.image_path(prepared.pages[0], directory) if prepared.pages else None
                return await asyncio.to_thread(thumbnails.from_image, image) if image is not None else None
        if media_type == "image/svg+xml" or name.casefold().endswith(".svg"):
            return await render_svg_thumbnail(path)
        if media_type.startswith("image/"):
            return await asyncio.to_thread(thumbnails.from_image, path)
        if media_type.startswith("video/"):
            return await asyncio.to_thread(_video_thumbnail, path)
        if media_type == "application/pdf" or name.casefold().endswith(".pdf"):
            return await asyncio.to_thread(_pdf_thumbnail, path)
        if media_type == "text/html":
            content = await asyncio.to_thread(_read_html, path)
            if content is not None:
                pdf = await render_html_pdf(content.decode("utf-8"), first_page_only=True)
                return await asyncio.to_thread(_printed_document_thumbnail, pdf)
            return None
        if media_type.startswith("text/") or media_type in {"application/json", "application/xml", "application/javascript"}:
            return await asyncio.to_thread(_text_thumbnail, path)
        return None


def _video_thumbnail(path: Path) -> bytes | None:
    """Decode one early representative video frame without scanning the whole file."""

    try:
        import av

        with av.open(str(path), mode="r") as container:
            if not container.streams.video:
                return None
            stream = container.streams.video[0]
            width = int(stream.codec_context.width or 0)
            height = int(stream.codec_context.height or 0)
            if width <= 0 or height <= 0 or width * height > 32_000_000:
                return None

            # Prefer a frame around 10% of the media, capped at five seconds,
            # so short black title frames do not dominate the preview.
            target_seconds = 0.0
            if container.duration is not None and container.duration > 0:
                duration_seconds = float(container.duration / av.time_base)
                target_seconds = min(max(duration_seconds * 0.1, 0.2), 5.0)
                container.seek(
                    int(target_seconds * av.time_base),
                    backward=True,
                    any_frame=False,
                )

            candidate: Image.Image | None = None
            for index, frame in enumerate(container.decode(video=0)):
                candidate = cast(Image.Image, cast(Any, frame).to_image())
                frame_time = frame.time
                if frame_time >= target_seconds or index >= 60:
                    return thumbnails.encode(candidate)
            return thumbnails.encode(candidate) if candidate is not None else None
    except Exception:
        return None


def _text_thumbnail(path: Path) -> bytes | None:
    try:
        with path.open(encoding="utf-8") as source:
            text = source.read(4_000)
    except (OSError, UnicodeError):
        return None
    image = Image.new("RGB", thumbnails.MAX_SIZE, "white")
    draw = ImageDraw.Draw(image)
    font = ImageFont.load_default(size=18)
    y = 18
    for raw_line in text.splitlines()[:12]:
        line = raw_line.expandtabs(2)[:72]
        draw.text((20, y), line, fill="#38424f", font=font)
        y += 23
    return thumbnails.encode(image)


def _web_url(path: Path, attachment: DocumentAttachmentPublic) -> str | None:
    media_type = attachment.media_type.split(";", 1)[0].strip().casefold()
    if media_type != "text/uri-list" and not attachment.name.casefold().endswith(".url"):
        return None
    try:
        with path.open(encoding="utf-8") as source:
            content = source.read(16_000)
    except (OSError, UnicodeError):
        return None
    for line in content.splitlines():
        candidate = line.strip()
        if candidate.casefold().startswith("url="):
            candidate = candidate[4:].strip()
        if candidate.startswith("https://"):
            return candidate
    return None


def _read_html(path: Path) -> bytes | None:
    # Match Chat's bounded private HTML materialization.
    with path.open("rb") as source:
        content = source.read(runtime_settings.BROWSER_HTML_MAX_BYTES + 1)
    return content if len(content) <= runtime_settings.BROWSER_HTML_MAX_BYTES else None


async def _generate(
    *,
    reference: str,
    attachment: DocumentAttachmentPublic,
    path: Path,
    actor_agent_id: int | HumanActor,
    force: bool = False,
) -> bytes | None:
    try:
        media_type = attachment.media_type.split(";", 1)[0].strip().casefold()
        web_url = await asyncio.to_thread(_web_url, path, attachment)
        if web_url is not None:
            if _web_thumbnail_capture is not None:
                # The browser writes under the target URL. Never duplicate this
                # image under the attachment URI or delete it with the shortcut.
                result = await _web_thumbnail_capture(actor_agent_id, web_url, refresh=True) if force else await _web_thumbnail_capture(actor_agent_id, web_url)
                return result[0] if result else None
            return None
        if not source_code_media_type(attachment.name, media_type) and (
            media_type == "text/html" or attachment.name.casefold().endswith((".html", ".htm"))
        ):
            if _html_thumbnail_capture is not None:
                content = await asyncio.to_thread(_read_html, path)
                if content is not None:
                    result = await _html_thumbnail_capture(actor_agent_id, reference, content, refresh=True) if force else await _html_thumbnail_capture(actor_agent_id, reference, content)
                    return result[0] if result else None
        content = await render_file_thumbnail(path, attachment.name, media_type)
        if content is not None and len(content) <= thumbnails.MAX_BYTES:
            # Removal while a renderer is running must not recreate its derivative.
            await document_attachment_service.document_attachment_path(
                attachment_document_id(reference), attachment.id, actor_agent_id=actor_agent_id,
            )
            await asyncio.to_thread(thumbnails.write, thumbnails.cache_path(reference), content)
        return content
    except Exception as exc:
        logger.debug(
            "Document attachment thumbnail generation failed (error_type={})",
            type(exc).__name__,
        )
        raise


def attachment_document_id(reference: str) -> UUID:
    return UUID(reference.split("/")[2])


async def generate_document_attachment_thumbnail(
    document_id: UUID, attachment_id: UUID, *, actor_agent_id: int | HumanActor, force: bool = False,
) -> bytes | None:
    """Await and reuse the same persistent derivative from Dream or HTTP."""
    reference = _reference(document_id, attachment_id)
    async with thumbnails.generation(reference):
        attachment, path = await document_attachment_service.document_attachment_path(
            document_id, attachment_id, actor_agent_id=actor_agent_id,
        )
        web_url = await asyncio.to_thread(_web_url, path, attachment)
        cached = await asyncio.to_thread(thumbnails.read, thumbnails.cache_path(web_url or reference))
        if cached is not None and not force:
            return cached
        return await _generate(reference=reference, attachment=attachment, path=path, actor_agent_id=actor_agent_id, force=force)


async def _generate_background(document_id: UUID, attachment_id: UUID, actor: int | HumanActor) -> None:
    from core.database import get_db_session
    try:
        async with get_db_session():
            await generate_document_attachment_thumbnail(document_id, attachment_id, actor_agent_id=actor)
    except Exception as exc:
        logger.debug("Attachment thumbnail failed (error_type={})", type(exc).__name__)


async def read_or_schedule_document_attachment_thumbnail(
    document_id: UUID,
    attachment_id: UUID,
    *,
    actor_agent_id: int | HumanActor,
    cached_only: bool = False,
) -> bytes | None:
    """Read a cached thumbnail or start one bounded background generation."""

    attachment, path = await document_attachment_service.document_attachment_path(
        document_id,
        attachment_id,
        actor_agent_id=actor_agent_id,
    )
    reference = _reference(document_id, attachment_id)
    web_url = await asyncio.to_thread(_web_url, path, attachment)
    cache_path = thumbnails.cache_path(web_url or reference)
    cached = await asyncio.to_thread(thumbnails.read, cache_path)
    if cached is not None or cached_only:
        return cached
    if reference not in _work_items:
        work = asyncio.create_task(
            _generate_background(document_id, attachment_id, actor_agent_id),
            name="document-attachment-thumbnail",
            context=Context(),
        )
        _work_items[reference] = work

        def forget(completed: asyncio.Task[None]) -> None:
            if _work_items.get(reference) is completed:
                _work_items.pop(reference, None)

        work.add_done_callback(forget)
    return None


async def delete_document_attachment_thumbnail(
    document_id: UUID,
    attachment_id: UUID,
) -> None:
    """Remove a cached derivative after its immutable source is deleted."""

    reference = _reference(document_id, attachment_id)
    work = _work_items.pop(reference, None)
    if work is not None:
        work.cancel()
        await asyncio.gather(work, return_exceptions=True)
    await asyncio.to_thread(thumbnails.delete, reference)


__all__ = [
    "read_document_thumbnail",
    "delete_document_attachment_thumbnail",
    "read_or_schedule_document_attachment_thumbnail",
    "register_web_thumbnail_capture",
]
