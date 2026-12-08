"""Coordinate an explicitly admitted Work tree without expanding it after a restart."""

from datetime import datetime, timezone
from typing import Any, cast
from uuid import UUID

from sqlalchemy import select

from core.database import get_db
from .models import Work, WorkStatus
from . import replacement, work_service


async def members(root_id: UUID, *, lock: bool = False) -> list[Work]:
    tree = select(Work.id).where(Work.id == root_id).cte(recursive=True)
    tree = tree.union(select(Work.id).join(tree, Work.parent_id == tree.c.id))
    query = select(Work).where(Work.id.in_(select(tree.c.id))).order_by(Work.id)
    if lock:
        query = query.with_for_update()
    return list(await get_db().scalars(query.execution_options(populate_existing=True, include_historized=True)))


def snapshot(work: Work) -> dict[str, Any]:
    return {
        "work_id": str(work.id), "agent_id": work.agent_id,
        "parent_id": str(work.parent_id) if work.parent_id else None,
        "lease_token": str(work.lease_token) if work.lease_token else None,
        "run": (work.data or {}).get("_agent_run_identity"),
        "completed": work.status.name == "SUCCESS",
    }


async def stage(root: Work) -> list[Work]:
    rows = await members(root.id, lock=True)
    for work in rows:
        wait = (work.data or {}).get("awaiting_reply")
        if work.deleted_at is not None or work.goal_id is not None or wait and (not isinstance(wait, dict) or cast(dict[str, Any], wait).get("kind") != "process"):
            raise work_service.WorkEditConflict("Replacement cannot silently stop a Goal or an unknown external wait.")
    ids = [work.id for work in rows]
    for key, blocked_ids in replacement.replacement_blockers().items():
        blocked = await get_db().scalar(select(Work.id).where(Work.id.in_(ids),
            Work.id.in_(blocked_ids())).limit(1).execution_options(include_historized=True))
        if blocked is not None and key not in replacement.replacement_coordinators():
            raise work_service.WorkEditConflict("The external owner cannot coordinate replacement.")
    return rows


def stable(rows: list[Work], records: list[dict[str, Any]]) -> bool:
    by_id = {str(work.id): work for work in rows}
    if set(by_id) != {str(record["work_id"]) for record in records}:
        return False
    for record in records:
        work = by_id[str(record["work_id"])]
        if (work.deleted_at is not None or work.status not in {WorkStatus.SUCCESS, WorkStatus.ERROR}
            or work.agent_id != record["agent_id"]
            or (str(work.parent_id) if work.parent_id else None) != record["parent_id"]
            or (work.data or {}).get("_agent_run_identity") != record.get("run")
            or work.lease_token is not None and str(work.lease_token) != record.get("lease_token")):
            return False
    return True


async def reconcile(successor: Work, state: dict[str, Any]) -> None:
    db = get_db()
    assert successor.source_work_id is not None
    root_id, successor_id = successor.source_work_id, successor.id
    records = [dict(value) for value in cast(list[dict[str, Any]], state["members"])]
    rows = await members(root_id)
    root = next((work for work in rows if work.id == root_id), None)
    unchanged = root is not None and replacement.predecessor_matches(root, successor, state) and stable(rows, records)
    await db.commit()  # No Work lock spans external stop requests.
    diagnostics: list[str] = []
    if unchanged:
        ids = [work.id for work in rows]
        for key, coordinate in replacement.replacement_coordinators().items():
            try:
                await coordinate(ids)
            except Exception as exc:
                diagnostics.append(f"{key}:{type(exc).__name__}")
                await db.rollback()
        for record in records:
            run = record.get("run")
            run = cast(dict[str, Any], run) if isinstance(run, dict) else {}
            work = await db.get(Work, UUID(str(record["work_id"])), populate_existing=True)
            matches = (work is not None and (work.data or {}).get("_agent_run_identity") == record.get("run")
                and work.agent_id == record.get("agent_id") and work.deleted_at is None)
            needs_stop = matches and work is not None and not await replacement.predecessor_stopped(work, record)
            await db.commit()
            if needs_stop and run.get("request_run_id") and run.get("driver_code"):
                try:
                    receipt = await replacement.cancel_agent_run(str(run["driver_code"]),
                        UUID(str(run["request_run_id"])), work_id=UUID(str(record["work_id"])))
                    record["cancellation"] = receipt.model_dump(mode="json")
                except (RuntimeError, ValueError):
                    pass
    root = await db.scalar(select(Work).where(Work.id == root_id).with_for_update().execution_options(populate_existing=True))
    refreshed = await db.scalar(select(Work).where(Work.id == successor_id).with_for_update().execution_options(populate_existing=True))
    if root is None or refreshed is None or refreshed.status in {WorkStatus.SUCCESS, WorkStatus.ERROR}:
        await db.commit()
        return
    successor = refreshed
    current = replacement.replacement_state(successor)
    if current.get("state") != "pending":
        await db.commit()
        return
    # Preserve a concurrent worker's confirmed receipt for the same frozen run.
    saved_records = current.get("members", [])
    for saved in saved_records:
        if not isinstance(saved, dict):
            continue
        saved = cast(dict[str, Any], saved)
        receipt = saved.get("cancellation")
        if isinstance(receipt, dict) and cast(dict[str, Any], receipt).get("state") == "confirmed":
            for record in records:
                if record.get("work_id") == saved.get("work_id") and record.get("run") == saved.get("run"):
                    record["cancellation"] = receipt
    rows = await members(root_id, lock=True)
    unchanged = replacement.predecessor_matches(root, successor, current) and stable(rows, records)
    by_id = {str(work.id): work for work in rows}
    stopped = unchanged and all([await replacement.predecessor_stopped(by_id[str(record["work_id"])], record) for record in records])
    ids = [work.id for work in rows]
    for blocked_ids in replacement.replacement_blockers().values():
        if await db.scalar(select(Work.id).where(Work.id.in_(ids), Work.id.in_(blocked_ids()))
            .limit(1).execution_options(include_historized=True)) is not None:
            stopped = False
    current.update(members=records, checked_at=datetime.now(timezone.utc).isoformat(), diagnostics=diagnostics)
    if not unchanged:
        current["state"] = "conflict"
    elif stopped:
        current["state"] = "confirmed"
        work_service.release(successor, "replacement")
    successor.data = {**(successor.data or {}), replacement.REPLACEMENT_KEY: current}
    await db.commit()
    if stopped:
        await work_service.publish_updated(successor)
        from .scheduler import wake
        wake(successor.id)
