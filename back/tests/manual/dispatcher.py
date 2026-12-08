"""Manual dispatcher test.

Usage:
    docker compose exec backend python tests/manual/test_dispatcher.py
"""

import asyncio
from uuid import UUID
from sqlalchemy.orm import joinedload
from core.database import AsyncSessionLocal
from app.work import Work
from app.agent import dispatcher_service


async def main():
    work_id = UUID("99767858-07b9-4d5e-afd6-d93df6518e07")

    print("=" * 60)
    print(f"📋 Work: {work_id}")
    print("=" * 60)

    async with AsyncSessionLocal() as db:
        # Load the work item and its agent eagerly to avoid asynchronous lazy loading.
        from sqlalchemy import select
        from app.work.models import Work as WorkModel

        result = await db.execute(
            select(WorkModel)
            .options(joinedload(WorkModel.agent))
            .where(WorkModel.id == work_id)
        )
        work: Work | None = result.scalar_one_or_none()

        if work is None:
            print(f"✗ Work {work_id} not found!")
            return

        # work.objective = "Write a note about Louis X of France"
        # work.objective = "Grade Emile's homework"
        # work.objective = "How is Filibert?"
        work.objective = (
            "Do you have information about the Six-Day War? I want a complete report "
            "written by a specialist."
        )

        print(f"  - ID: {work.id}")
        print(f"  - Label: {work.label}")
        if work.objective:
            print(f"  - Objective: {work.objective.strip()}")  # type: ignore
            
        print(f"  - Status: {work.status}")
        print(f"  - AI: {work.ai}")

        try:
            result = await dispatcher_service.run(
                work, use_default_params=True, use_memory=False
            )

            print("\n" + "=" * 60)
            print("📊 DISPATCHER RESULT")
            print("=" * 60)
            print(f"  - Route: {result.decision.route}")
            print(f"  - Cost: ${result.cost:.6f}")
            print(f"  - Duration: {result.execution_time:.2f}s")

            print("\n" + "=" * 60)
            print("📝 COMPLETE PROMPT")
            print("=" * 60)
            print(result.prompt)

        except Exception as e:
            print("\n✗ Error while running the dispatcher:")
            print(f"  {type(e).__name__}: {e}")
            import traceback

            traceback.print_exc()


if __name__ == "__main__":
    asyncio.run(main())
