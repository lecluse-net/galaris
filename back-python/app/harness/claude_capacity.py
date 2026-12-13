"""Share Claude process capacity across runs and workers of one backend container."""

import asyncio
import os
from collections.abc import AsyncGenerator, Generator
from contextlib import asynccontextmanager, contextmanager
from fcntl import LOCK_EX, LOCK_NB, flock
from pathlib import Path

from core import settings

from .claude_workspace import WORKSPACE_ROOT


CAPACITY_ROOT = WORKSPACE_ROOT.parent / "slots"


@contextmanager
def _try_lock(path: Path) -> Generator[bool]:
    fd = os.open(path, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    try:
        try:
            flock(fd, LOCK_EX | LOCK_NB)
        except BlockingIOError:
            yield False
        else:
            yield True
    finally:
        os.close(fd)


@asynccontextmanager
async def claude_slot(root: Path = CAPACITY_ROOT) -> AsyncGenerator[Path]:
    root.mkdir(mode=0o700, parents=True, exist_ok=True)
    while True:
        for index in range(settings.CLAUDE_MAX_PROCESSES):
            with _try_lock(root / f"{index}.reservation") as reserved:
                if not reserved:
                    continue
                process = root / f"{index}.process"
                with _try_lock(process) as idle:
                    if not idle:
                        continue
                # The launcher holds the second lock across execve. It keeps
                # the slot occupied even if the SDK loses its Python owner.
                yield process
                return
        await asyncio.sleep(0.1)
