#!/usr/bin/env -S python3 -I
"""Start the bundled Claude CLI with an explicit, run-local environment."""

import os
import signal
import sys
from ctypes import CDLL, get_errno
from fcntl import LOCK_EX, LOCK_NB, flock


_PR_SET_PDEATHSIG = 1


def _bind_to_worker(pid: int) -> None:
    # Linux PR_SET_PDEATHSIG also survives execve of the unprivileged CLI.
    if CDLL(None, use_errno=True).prctl(_PR_SET_PDEATHSIG, int(signal.SIGKILL), 0, 0, 0) != 0:
        raise OSError(get_errno(), "Could not bind Claude to its worker")
    if os.getppid() != pid:
        sys.exit(1)


def main() -> None:
    _bind_to_worker(int(os.environ["GALARIS_CLAUDE_WORKER_PID"]))
    slot = os.open(os.environ["GALARIS_CLAUDE_SLOT"], os.O_RDWR | os.O_NOFOLLOW)
    flock(slot, LOCK_EX | LOCK_NB)
    os.set_inheritable(slot, True)
    binary = os.environ["GALARIS_CLAUDE_BINARY"]
    workspace = os.environ["GALARIS_CLAUDE_WORKSPACE"]
    environment = {
        "PATH": "/usr/bin:/bin",
        "LANG": "C.UTF-8",
        "HOME": workspace,
        "CLAUDE_CONFIG_DIR": workspace,
        "TMPDIR": workspace,
        "CLAUDE_CODE_ENTRYPOINT": "sdk-py",
        "CLAUDE_AGENT_SDK_VERSION": os.environ["CLAUDE_AGENT_SDK_VERSION"],
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
        "ENABLE_TOOL_SEARCH": "false",
        "ANTHROPIC_BASE_URL": os.environ["GALARIS_CLAUDE_GATEWAY"],
        "ANTHROPIC_API_KEY": os.environ["GALARIS_CLAUDE_CREDENTIAL"],
    }
    if os.environ.get("GALARIS_CLAUDE_NATIVE_MEMORY") != "1":
        environment["CLAUDE_CODE_DISABLE_AUTO_MEMORY"] = "1"
    os.execve(binary, [binary, *sys.argv[1:]], environment)


if __name__ == "__main__":
    main()
