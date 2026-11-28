"""Private, container-local workspaces for the Claude CLI."""

import os
from collections.abc import Generator
from contextlib import contextmanager
from fcntl import LOCK_EX, LOCK_NB, LOCK_UN, flock
from pathlib import Path
from shutil import rmtree
from tempfile import mkdtemp

from loguru import logger


WORKSPACE_ROOT = Path("/run/galaris-claude/workspaces")
_PREFIX = "claude-turn-"


@contextmanager
def _directory_handle(path: Path) -> Generator[int]:
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        yield fd
    finally:
        os.close(fd)


def _reap_orphans(root: Path) -> None:
    for path in root.glob(f"{_PREFIX}*"):
        try:
            with _directory_handle(path) as fd:
                flock(fd, LOCK_EX | LOCK_NB)
                rmtree(path)
        except (BlockingIOError, FileNotFoundError, NotADirectoryError):
            continue
        except OSError as exc:
            logger.warning("Claude abandoned workspace cleanup failed (errno={})", exc.errno)


@contextmanager
def turn_workspace(root: Path) -> Generator[Path]:
    root.mkdir(mode=0o700, parents=True, exist_ok=True)
    # Publish a directory and lock it under the same lock used by the reaper.
    with _directory_handle(root) as root_fd:
        flock(root_fd, LOCK_EX)
        _reap_orphans(root)
        workspace = Path(mkdtemp(dir=root, prefix=_PREFIX))
        with _directory_handle(workspace) as workspace_fd:
            flock(workspace_fd, LOCK_EX)
            flock(root_fd, LOCK_UN)
            try:
                yield workspace
            finally:
                try:
                    rmtree(workspace)
                except FileNotFoundError:
                    pass
                except OSError as exc:
                    logger.warning("Claude workspace cleanup failed (errno={})", exc.errno)
