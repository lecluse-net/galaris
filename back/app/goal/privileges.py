"""Compatibility translation labels for Python consumers."""

from core.authorize import Privileges as _Privileges

GOAL_ACCESS = f"privilege.{_Privileges.GOAL_ACCESS}"
GOAL_CONFIG_ACCESS = f"privilege.{_Privileges.GOAL_CONFIG_ACCESS}"
GOAL_CONFIG_EDIT = f"privilege.{_Privileges.GOAL_CONFIG_EDIT}"
GOAL_EDIT = f"privilege.{_Privileges.GOAL_EDIT}"
