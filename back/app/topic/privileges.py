"""Compatibility translation labels for Python consumers."""

from core.authorize import Privileges as _Privileges

TOPIC_ACCESS = f"privilege.{_Privileges.TOPIC_ACCESS}"
TOPIC_EDIT = f"privilege.{_Privileges.TOPIC_EDIT}"
