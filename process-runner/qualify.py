"""Opt-in endurance check for a dedicated TLS test supervisor."""

import asyncio
from datetime import datetime, timezone
from http.client import HTTPSConnection
import json
from math import ceil
import os
from statistics import median
from time import perf_counter
from urllib.parse import urlsplit
from uuid import uuid4

LIMIT = 2_000_000


def configuration():
    origin = urlsplit(os.environ["PROCESS_PYTHON_RUNNER_URL"])
    token = os.environ["PROCESS_PYTHON_RUNNER_TOKEN"]
    if (origin.scheme != "https" or not origin.hostname or origin.username is not None
            or origin.path not in ("", "/") or origin.query or origin.fragment
            or len(token) < 32 or not all(33 <= ord(c) <= 126 for c in token)):
        raise ValueError("A dedicated HTTPS origin and service token are required")
    return origin, token


def request(method, key, payload=None):
    origin, token = configuration()
    client = HTTPSConnection(origin.hostname, origin.port, timeout=4)
    try:
        client.request(method, f"/v1/invocations/{key}", json.dumps(payload) if payload else None,
                       {"Authorization": f"Bearer {token}", "Content-Type": "application/json"})
        response = client.getresponse()
        if response.status != 200:
            raise OSError(f"Runner returned HTTP {response.status}")
        raw = response.read(LIMIT + 1)
        if len(raw) > LIMIT:
            raise ValueError("Oversized receipt")
        receipt = json.loads(raw)
        if receipt["invocation_id"] != key or receipt.get("capability_call") is not None:
            raise ValueError("Unexpected runner receipt")
        return receipt
    finally:
        client.close()


async def stop(key):
    async with asyncio.timeout(60):
        while True:
            try:
                result = await asyncio.to_thread(request, "DELETE", key)
                if result.get("stopped") is True and result["status"] in ("success", "error", "cancelled"):
                    return
            except OSError:
                pass
            await asyncio.sleep(0.2)


async def campaign():
    pending = set()
    latencies = []

    async def worker(index):
        for sample in range(index * 28, (index + 1) * 28):
            key = str(uuid4())
            payload = {"phase": "activity", "values": {"sample": sample}, "handles": {},
                       "source": 'output = {"checksum": sample * sample + 17}'}
            pending.add(key)
            started = perf_counter()
            async with asyncio.timeout(45):
                result = await asyncio.to_thread(request, "PUT", key, payload)
                while result.get("stopped") is False and result["status"] == "running":
                    await asyncio.sleep(0.2)
                    result = await asyncio.to_thread(request, "GET", key)
                if (result.get("stopped") is not True or result["status"] != "success"
                        or result["result"]["output"] != {"checksum": sample * sample + 17}):
                    raise ValueError("Incorrect calculation or missing stop receipt")
            pending.remove(key)
            latencies.append(perf_counter() - started)

    started = perf_counter()
    try:
        async with asyncio.timeout(600), asyncio.TaskGroup() as workers:
            for index in range(4):
                workers.create_task(worker(index))
    except BaseException as error:
        cleanup = await asyncio.gather(*(stop(key) for key in pending), return_exceptions=True)
        unconfirmed = sum(isinstance(item, BaseException) for item in cleanup)
        if unconfirmed:
            error.add_note(f"Stop unconfirmed for {unconfirmed} invocations")
        raise

    elapsed = perf_counter() - started
    return {"completed_at": datetime.now(timezone.utc).isoformat(), "completed": len(latencies),
            "concurrency": 4, "elapsed_seconds": round(elapsed, 3),
            "runs_per_minute": round(len(latencies) * 60 / elapsed, 2),
            "median_seconds": round(median(latencies), 3),
            "p95_seconds": round(sorted(latencies)[ceil(0.95 * len(latencies)) - 1], 3)}


if __name__ == "__main__":
    configuration()
    print(json.dumps(asyncio.run(campaign()), indent=2))
