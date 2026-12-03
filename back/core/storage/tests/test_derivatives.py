"""Derived text/vectors are disposable and can never outlive a retired source."""

import asyncio
from uuid import uuid4

import pytest
from sqlalchemy import select, text

from core.native_runtime import RuntimeFeature, runtime_binary
from core.storage import (StoredFileDerivative, file_path, register_file, retire_file_reference,
                          publish_file_derivative, read_file_derivative, write_file_derivative)
from core.storage import derivatives
from core.storage.models import FileStore


@pytest.fixture
def require_native_publication(monkeypatch):
    assert runtime_binary(RuntimeFeature.STORAGE_DERIVATIVE_PUBLICATION) is not None

    async def unexpected(*args, **kwargs):
        pytest.fail("The native publication may not use the contextual Python writer")

    monkeypatch.setattr(derivatives, "write_file_derivative", unexpected)


@pytest.mark.asyncio
async def test_derivative_retirement_is_atomic_and_rollback_preserves_the_index(db):
    identity = uuid4()
    uri = f'chat://synthetic/{identity}'
    path = file_path(identity)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b'Synthetic original')
    record = await register_file(identity, name='Synthetic.txt', media_type='text/plain', alias=uri)
    digest = record.sha256
    key = 'a' * 64
    assert await write_file_derivative(identity, 'document-rag', key, {'chunks': ['Synthetic passage']}, source_sha256=digest)
    await db.commit()
    assert await read_file_derivative(identity, 'document-rag', key) == {'chunks': ['Synthetic passage']}
    assert await read_file_derivative(identity, 'document-rag', 'b' * 64) is None
    assert await retire_file_reference(uri) == [identity]
    assert await db.scalar(select(StoredFileDerivative.id)) is None
    await db.rollback()
    assert await read_file_derivative(identity, 'document-rag', key) is not None
    assert await retire_file_reference(uri) == [identity]
    await db.commit()
    assert await read_file_derivative(identity, 'document-rag', key) is None
    assert not await write_file_derivative(identity, 'document-rag', key, {'late': True}, source_sha256=digest)
    assert await db.scalar(select(StoredFileDerivative.id)) is None


@pytest.mark.asyncio
@pytest.mark.parametrize("native", [False, True])
async def test_late_derivative_publication_waits_for_retirement_and_cannot_recreate_data(
    committed_database, request, native,
):
    if native:
        request.getfixturevalue("require_native_publication")
    identity = uuid4()
    uri = f'chat://synthetic/{identity}'
    path = file_path(identity)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b'Synthetic original')
    async with committed_database() as db:
        record = await register_file(identity, name='Synthetic.txt', media_type='text/plain', alias=uri, session=db)
        digest = record.sha256
        await db.commit()
    from core.database.database import db_session_ctx
    entered = asyncio.Event()

    async def publish():
        if native:
            entered.set()
            return await publish_file_derivative(identity, 'document-rag', 'a' * 64,
                                                 {'late': True}, source_sha256=digest)
        async with committed_database() as db:
            token = db_session_ctx.set(db)
            try:
                entered.set()
                saved = await write_file_derivative(identity, 'document-rag', 'a' * 64,
                                                    {'late': True}, source_sha256=digest)
                await db.commit()
                return saved
            finally:
                db_session_ctx.reset(token)

    async with committed_database() as deleting:
        assert await retire_file_reference(uri, session=deleting) == [identity]
        pending = asyncio.create_task(publish())
        try:
            await entered.wait()
            if native:
                # Observe the actual independent SQLx waiter before releasing the
                # source lock. After the retirement commits, it may not upsert.
                async with committed_database() as observer, asyncio.timeout(5):
                    while not await observer.scalar(text("""
                        SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                        WHERE datname=current_database() AND application_name='galaris-file-derivative'
                          AND wait_event_type='Lock')
                    """)):
                        assert not pending.done()
                        await observer.rollback()
                        await asyncio.sleep(0.01)
            await deleting.commit()
            assert await asyncio.wait_for(pending, 5) is False
        finally:
            if not pending.done():
                pending.cancel()
                await asyncio.gather(pending, return_exceptions=True)
    async with committed_database() as db:
        assert await db.scalar(select(StoredFileDerivative.id)) is None


@pytest.mark.asyncio
@pytest.mark.usefixtures("require_native_publication")
async def test_native_publication_owns_commit_ignores_stale_hash_and_rolls_back_rejected_update(
    committed_database, capfd,
):
    from core.database import get_db_session

    identity = uuid4()
    path = file_path(identity)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b"Synthetic original")
    uri = f"document://synthetic/{identity}"
    async with committed_database() as db:
        record = await register_file(identity, name="Synthetic.txt", media_type="text/plain", alias=uri, session=db)
        digest = record.sha256
        await db.commit()

    namespace, key = "document-rag", "a" * 64
    async with get_db_session() as caller:
        caller.add(FileStore(code="synthetic-pending"))
        await caller.flush()
        assert await publish_file_derivative(identity, namespace, key, {"chunks": ["synthetic"]},
                                             source_sha256=digest)
        await caller.rollback()
    async with get_db_session() as db:
        assert await db.scalar(select(FileStore.id).where(FileStore.code == "synthetic-pending")) is None
        assert await read_file_derivative(identity, namespace, key) == {"chunks": ["synthetic"]}
        await db.execute(text("""
            ALTER TABLE file_derivatives ADD CONSTRAINT synthetic_rejection
            CHECK (NOT (payload ? 'reject'))
        """))

    assert not await publish_file_derivative(identity, namespace, "b" * 64, {"stale": True},
                                             source_sha256="b" * 64)
    rejected = "synthetic payload must not appear in stderr"
    with pytest.raises(RuntimeError, match="without a response frame"):
        await publish_file_derivative(identity, namespace, "c" * 64, {"reject": rejected},
                                      source_sha256=digest)
    stderr = capfd.readouterr().err
    assert "SQLSTATE 23514" in stderr
    assert rejected not in stderr
    async with get_db_session():
        assert await read_file_derivative(identity, namespace, key) == {"chunks": ["synthetic"]}
        assert await read_file_derivative(identity, namespace, "b" * 64) is None
        assert await read_file_derivative(identity, namespace, "c" * 64) is None


@pytest.mark.asyncio
@pytest.mark.usefixtures("require_native_publication")
async def test_native_publication_keeps_large_payload_and_exact_json_numbers(committed_database):
    identity = uuid4()
    path = file_path(identity)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b"Synthetic original")
    async with committed_database() as db:
        record = await register_file(identity, name="Synthetic.txt", media_type="text/plain", session=db)
        digest = record.sha256
        await db.commit()

    size = 17 * 1024 * 1024  # Greater than the ordinary native 16 MiB JSON control frame.
    exact = 10**38 + 1
    assert await publish_file_derivative(identity, "document-rag", "a" * 64, {"chunk": "x" * size, "number": exact},
                                         source_sha256=digest)
    async with committed_database() as db:
        row = (await db.execute(text("""
            SELECT octet_length(payload->>'chunk'), payload->>'number' FROM file_derivatives WHERE file_id=:file_id
        """), {"file_id": identity})).one()
        assert tuple(row) == (size, str(exact))
