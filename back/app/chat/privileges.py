"""Compatibility translation labels for Python consumers."""

from core.authorize import Privileges as _Privileges

CHAT_ACCESS = f"privilege.{_Privileges.CHAT_ACCESS}"
CHAT_CALL = f"privilege.{_Privileges.CHAT_CALL}"
CHAT_IMPERSONATE = f"privilege.{_Privileges.CHAT_IMPERSONATE}"
CHAT_MANAGE = f"privilege.{_Privileges.CHAT_MANAGE}"
CHAT_SEND = f"privilege.{_Privileges.CHAT_SEND}"
