"""Manual executor test.

Usage:
    docker compose exec backend python tests/manual/test_executor.py
"""

import os
from uuid import UUID
from app.agent.executor_service import run as executor_run
from app.work import work_service

async def main():
    work_id = UUID(os.environ["MANUAL_WORK_ID"])

    print("=" * 60)
    print(f"🤖 Executor Test: {work_id}")
    print("=" * 60)

    work = await work_service.get_by_id(work_id)

    if work is None:
        return

    print(f"  - ID: {work.id}")
    print(f"  - Label: {work.label}")
    if work.objective is not None:
        print(f"  - Objective: {work.objective.strip()}")

    # Execute the work item.
    result = await executor_run(work, save_change=False)
    
    print("\n" + "=" * 60)
    print("📊 Execution result:")
    print("=" * 60)
    print(f"✅ Success: {result.success}")
    print(f"📝 Result: {result.result}")
    print(f"💰 Cost: ${result.cost:.4f}")
    print(f"⏱️  Execution time: {result.execution_time:.2f}s")
    print(f"🛠️  Tools used: {', '.join(result.tools_used) if result.tools_used else 'None'}")
    
    print("\n" + "=" * 60)
    print("📝 COMPLETE PROMPT")
    print("=" * 60)
    print(result.prompt)
    
    if result.error:
        print(f"❌ Error: {result.error}")
