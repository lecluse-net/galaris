"""Fixed invocation of the supported pre-v3 editor uninstaller."""

import sys

from editor_native import main

if __name__ == "__main__":
    allowed = (["uninstall"], ["uninstall", "--force"])
    if sys.argv[1:] not in allowed:
        raise SystemExit(2)
    raise SystemExit(main(sys.argv[1:]))
