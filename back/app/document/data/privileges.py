"""Compatibility translation labels for Python consumers."""

from core.authorize import Privileges as _Privileges

DATASET_ADMIN = f"privilege.{_Privileges.DATASET_ADMIN}"
DATASET_EDIT = f"privilege.{_Privileges.DATASET_EDIT}"
DATASET_READ = f"privilege.{_Privileges.DATASET_READ}"
