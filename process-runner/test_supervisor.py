"""Recovery contracts at the Docker boundary of the separate Python runner."""

import asyncio
import os
from pathlib import Path
import subprocess
from threading import Event
import time
from types import SimpleNamespace
from unittest.mock import patch
from uuid import uuid4

import qualify
import supervisor as module


def check_recovery(tmp_path, lose_docker_replies):
    identity = str(uuid4())
    name = f"galaris-python-{identity}"
    created = Event()
    release_creation = Event()
    prolonged_outage = Event()
    docker_ready = Event()
    removed = Event()
    calls = []
    failures = 0
    payload = {"phase": "activity", "source": "output = {}", "values": {}, "handles": {}}

    def docker(*args):
        nonlocal failures
        calls.append(args[:2])
        result = ""
        if args[0] == "info":
            result = '{"runsc": {}}'
        elif args[:2] == ("container", "create"):
            created.set()
            assert release_creation.wait(5)
            if lose_docker_replies:
                raise subprocess.TimeoutExpired(args, 10)
        elif args[:2] == ("container", "ls") and created.is_set():
            if not docker_ready.is_set():
                failures += 1
                if failures == 3:
                    prolonged_outage.set()
                raise subprocess.CalledProcessError(1, args)
            if not removed.is_set():
                result = name
        elif args[:2] == ("container", "rm"):
            assert args[2:] == ("--force", name)
            removed.set()
            if lose_docker_replies:
                raise subprocess.TimeoutExpired(args, 10)
        return SimpleNamespace(stdout=result)

    def wait_before_retry(_delay):
        if prolonged_outage.is_set():
            assert docker_ready.wait(5)

    with (patch.object(module, "docker", docker),
          patch.object(module, "time", SimpleNamespace(time=time.time, sleep=wait_before_retry))):
        supervisor = module.Supervisor("sandbox@sha256:" + "a" * 64, tmp_path)
        assert not supervisor.submit(identity, payload)["stopped"]
        try:
            assert created.wait(5)
            assert not supervisor.cancel(identity)["stopped"]
            release_creation.set()
            assert prolonged_outage.wait(5)
            assert not supervisor.observe(identity)["stopped"]
        finally:
            release_creation.set()
            docker_ready.set()

        deadline = time.monotonic() + 2
        receipt = supervisor.observe(identity)
        while not receipt["stopped"] and time.monotonic() < deadline:
            time.sleep(.01)
            receipt = supervisor.observe(identity)
        assert receipt == {"status": "cancelled", "stopped": True}
        assert supervisor.submit(identity, payload) == receipt
        assert removed.is_set()
        assert calls.count(("container", "create")) == calls.count(("container", "rm")) == 1
        supervisor.db.close()
        supervisor.owner.close()


def check_campaign():
    pending = set()

    def request(method, key, payload=None):
        if method == "DELETE":
            pending.remove(key)
            return {"status": "cancelled", "stopped": True}
        assert method == "PUT"
        sample = payload["values"]["sample"]
        return {"status": "success", "stopped": True, "result": {"output": {"checksum": sample * sample + 17}}}

    with patch.object(qualify, "request", request):
        assert asyncio.run(qualify.campaign())["completed"] == 112

    def lost(method, key, payload=None):
        if method == "PUT":
            pending.add(key)
            raise OSError("Lost response after admission")
        return request(method, key, payload)

    with patch.object(qualify, "request", lost):
        try:
            asyncio.run(qualify.campaign())
        except ExceptionGroup as failure:
            assert all(isinstance(e, OSError) for e in failure.exceptions)
        else:
            raise AssertionError("Lost receipts must prevent qualification")
        assert not pending


if __name__ == "__main__":
    for lost in (False, True):
        check_recovery(Path(os.environ["TMPDIR"]) / str(uuid4()), lost)
    print("PASS: confirmed sandbox removal after Docker outages and lost replies")
    check_campaign()
    print("PASS: endurance client accounting and cleanup with simulated receipts")
