"""Publish scheduler facts without tying worker progress to API readers."""

from __future__ import annotations

import asyncio
from collections.abc import Awaitable, Callable
from uuid import uuid4

from loguru import logger
from sqlalchemy import func, update
from sqlalchemy.dialects.postgresql import insert

from core.database import get_db_session

from .contracts import DreamRuntimeSnapshot
from .models import DreamMonitoring
from .registry import mechanisms
from .schemas import DreamRuntimeView


class MonitoringPublisher:
    """One writer per scheduler. A replacement fences late writes from its predecessor."""

    def __init__(self, snapshot: Callable[[], Awaitable[DreamRuntimeSnapshot]]) -> None:
        self._snapshot = snapshot
        self._identity = uuid4()
        self._changed = asyncio.Event()
        self._registered = False
        self._task: asyncio.Task[None] | None = None

    def start(self) -> None:
        self._task = asyncio.create_task(self._run(), name="dream-monitoring")

    def changed(self) -> None:
        self._changed.set()

    async def stop(self) -> None:
        if self._task is not None:
            self._task.cancel()
            await asyncio.gather(self._task, return_exceptions=True)
            self._task = None
        if self._registered:
            try:
                async with asyncio.timeout(2):
                    await self.publish()
            except Exception:
                logger.exception("Could not publish the final Dream observation")

    async def publish(self) -> bool | None:
        """Return demand for pending counts, or None after publisher replacement."""
        runtime = DreamRuntimeView.model_validate(
            await self._snapshot(), from_attributes=True
        ).model_dump(mode="json")
        async with get_db_session() as db:
            if not self._registered:
                create = insert(DreamMonitoring).values(
                    id=1, publisher=self._identity, runtime=runtime, published_at=func.clock_timestamp()
                )
                requested = await db.scalar(
                    create.on_conflict_do_update(
                        index_elements=[DreamMonitoring.id],
                        set_={
                            "publisher": self._identity,
                            "runtime": create.excluded.runtime,
                            "published_at": create.excluded.published_at,
                            "pending": None,
                            "pending_at": None,
                        },
                    ).returning(DreamMonitoring.pending_requested)
                )
            else:
                requested = await db.scalar(
                    update(DreamMonitoring)
                    .where(DreamMonitoring.id == 1, DreamMonitoring.publisher == self._identity)
                    .values(runtime=runtime, published_at=func.clock_timestamp())
                    .returning(DreamMonitoring.pending_requested)
                )
        self._registered = True
        return requested

    async def count_pending(self) -> None:
        # Keep the observation row unlocked throughout the potentially expensive
        # scan. Publish all mechanisms together, in registration order.
        async with get_db_session() as db:
            counts = [
                {"mechanism_key": mechanism.key, "pending": await mechanism.count_pending()}
                for mechanism in mechanisms()
                if getattr(mechanism, "monitoring_visible", True)
            ]
            await db.execute(
                update(DreamMonitoring)
                .where(
                    DreamMonitoring.id == 1,
                    DreamMonitoring.publisher == self._identity,
                    DreamMonitoring.pending_requested,
                )
                .values(pending=counts, pending_at=func.clock_timestamp(), pending_requested=False)
            )

    async def _refresh_counts(self) -> None:
        try:
            async with asyncio.timeout(20):
                await self.count_pending()
        except Exception:
            logger.exception("Could not observe Dream pending counts")
            # Wake the readers with an unavailable observation. Don't keep
            # scanning after every browser has abandoned its request.
            try:
                async with get_db_session() as db:
                    await db.execute(
                        update(DreamMonitoring)
                        .where(DreamMonitoring.id == 1, DreamMonitoring.publisher == self._identity)
                        .values(pending=None, pending_at=None, pending_requested=False)
                    )
            except Exception:
                logger.exception("Could not clear failed Dream observation")
                await asyncio.sleep(5)

    async def _run(self) -> None:
        counts: asyncio.Task[None] | None = None
        try:
            while True:
                self._changed.clear()
                try:
                    requested = await self.publish()
                    if requested is None:
                        return
                    if requested and (counts is None or counts.done()):
                        counts = asyncio.create_task(self._refresh_counts(), name="dream-pending")
                except Exception:
                    logger.exception("Could not publish Dream runtime")
                    await asyncio.sleep(5)
                    continue
                # Coalesce rapid internal transitions, heartbeat even while idle.
                await asyncio.sleep(0.1)
                try:
                    await asyncio.wait_for(self._changed.wait(), timeout=1.9)
                except TimeoutError:
                    pass
        finally:
            if counts is not None:
                counts.cancel()
                await asyncio.gather(counts, return_exceptions=True)
