"""Compatibility translation labels for Python consumers."""

from core.authorize import Privileges as _Privileges

TASK_ACCESS = f"privilege.{_Privileges.TASK_ACCESS}"
TASK_CONFIG_ACCESS = f"privilege.{_Privileges.TASK_CONFIG_ACCESS}"
TASK_CONFIG_EDIT = f"privilege.{_Privileges.TASK_CONFIG_EDIT}"
TASK_EDIT = f"privilege.{_Privileges.TASK_EDIT}"
TASK_PURGE = f"privilege.{_Privileges.TASK_PURGE}"
