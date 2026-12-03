# Authorization module — Advanced RBAC
# Public API exports

# Context variables (leaf module, no dependencies — imported first to keep
# the public API available even during circular import resolution)
from .context import role_id_ctx, assignment_id_ctx
from .cache import RequestAuthorizationCache, request_privilege_cache
from .constants import ADMIN_ROLE_CODE, ADMIN_ROLE_DISPLAY_NAME

# Models
from .models import Role, Privilege, PrivilegeList, RolePrivilege, Assignment

# Assertions
from .assertions import (
    AssertionContext,
    BaseAssertion,
    EntityAssertion,
    CompositeAssertion,
    OwnUserOrPrivilegeAssertion,
    RequireAllPrivilegesAssertion,
)

# Decorators
from .decorators import authorize, independent_auth, public

# Services
from .authorize_service import AuthorizeService
from .privilege_service import PrivilegeService
from .logic import check_privilege, privilege_clause, check_assigned_privilege
from .admin_guard import AdministratorConflictError, preserve_administrator
from .assignment_service import assign_initial_roles, assigned_roles_by_user

# Providers
from .guard_provider import GuardProvider, GuardConfig, global_authorization_guard
from .resource_rules import RuleProvider, ResourceRule

# Model scanner
from .model_scanner import scan_models, _get_all_subclasses  # pyright: ignore[reportPrivateUsage]

# Privileges (auto-generated, may not exist yet)
try:
    from .definitions import Privileges
except ImportError:
    pass


__all__ = [
    "AdministratorConflictError",
    "ADMIN_ROLE_CODE",
    "ADMIN_ROLE_DISPLAY_NAME",
    "preserve_administrator",
    "assign_initial_roles",
    "assigned_roles_by_user",
    "role_id_ctx",
    "assignment_id_ctx",
    "request_privilege_cache",
    "RequestAuthorizationCache",
    "Role",
    "Privilege",
    "PrivilegeList",
    "RolePrivilege",
    "Assignment",
    "AssertionContext",
    "BaseAssertion",
    "EntityAssertion",
    "CompositeAssertion",
    "OwnUserOrPrivilegeAssertion",
    "RequireAllPrivilegesAssertion",
    "authorize",
    "independent_auth",
    "public",
    "AuthorizeService",
    "PrivilegeService",
    "check_privilege", "check_assigned_privilege",
    "privilege_clause",
    "GuardProvider",
    "GuardConfig",
    "global_authorization_guard",
    "RuleProvider",
    "ResourceRule",
    "scan_models",
    "_get_all_subclasses",
    "Privileges",
]
