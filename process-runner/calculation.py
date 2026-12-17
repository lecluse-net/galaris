"""Pure calculations in a fresh Monty VM. No external functions or OS handlers."""

import asyncio
from datetime import datetime, timezone
import json
import sys

from pydantic_monty import AsyncMonty


async def main() -> None:
    raw = sys.stdin.buffer.readline(2_000_001)
    if len(raw) > 2_000_000:
        raise ValueError("Calculation input exceeds the message limit")
    request = json.loads(raw)
    if request["phase"] != "calculation" or request["handles"] or len(request["source"]) > 200_000:
        raise ValueError("Invalid calculation")
    inputs = request["values"]
    inputs.setdefault("output", {})
    source = request["source"] + "\n{'output': output}\n"
    limits = {"max_memory": 32_000_000, "max_feed_duration_secs": 1.0, "max_turn_duration_secs": 1.0,
              "max_recursion_depth": 128, "max_suspensions": 32, "max_total_sleep_secs": 0}
    policy = {"datetime": datetime(2026, 1, 1, tzinfo=timezone.utc), "sleep": "zero", "random_start": {"seed": 0}}
    async with AsyncMonty(min_processes=1, max_processes=1, request_timeout=3) as pool:
        async with pool.checkout(limits=limits, os_policy=policy) as session:
            result = await session.feed_run(source, inputs=inputs, print_callback=lambda _stream, _text: None)
    frame = json.dumps({"result": result}, ensure_ascii=False, allow_nan=False).encode() + b"\n"
    if len(frame) > 2_000_000:
        raise ValueError("Calculation result exceeds the message limit")
    sys.stdout.buffer.write(frame)


if __name__ == "__main__":
    asyncio.run(main())
