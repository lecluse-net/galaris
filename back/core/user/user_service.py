"""
User management service.

Usage:
    >>> from core.user import user_service
    >>> users = await user_service.get_users()
    >>> user = await user_service.get_user_by_id(1)
    >>> current_user = await user_service.get_current_user()
"""

from contextvars import ContextVar
from contextlib import contextmanager
from collections.abc import Generator, Sequence
from secrets import token_urlsafe
from sqlalchemy import select, func, delete as sqlalchemy_delete, text
from sqlalchemy.sql.elements import ColumnElement
from sqlalchemy.orm import load_only
from sqlalchemy.exc import IntegrityError
from typing import List, Literal, Optional
from uuid import UUID, uuid4
from pwdlib import PasswordHash
from pwdlib.hashers.bcrypt import BcryptHasher
from starlette.concurrency import run_in_threadpool
from loguru import logger

from core.database import get_db, lock_resource_sharing
from core.i18n import render_prompt, tr
from core.params import runtime_settings
from .models import User
from .lifecycle import apply_admin_user_settings, notify_user_avatar_changed, project_user_activation
from .schemas import UserAdminCreate, UserCreate, UserListEntry, UserListRole, UserListTeam, UserRegistration, UserUpdate


class RegistrationClosedError(Exception):
    """Raised when public registration is disabled and an account already exists."""


class UserConflictError(ValueError):
    """An account cannot be removed while other resources still reference it."""


class PendingInvitationError(ValueError):
    """An invited user must accept their invitation before signing in."""


class InvalidAvatarTypeError(ValueError):
    """Raised when an avatar's declared media type is unsupported."""


class AvatarTooLargeError(ValueError):
    """Raised when an avatar exceeds the bounded upload size."""


class InvalidAvatarContentError(ValueError):
    """Raised when avatar bytes do not match their declared image media type."""


_INITIAL_REGISTRATION_LOCK_ID = 20_042_655_670_611
AVATAR_MAX_BYTES = 5_000_000
AVATAR_MEDIA_TYPES = frozenset(
    {"image/gif", "image/jpeg", "image/png", "image/webp"}
)

# Password hashing context.
_pwd_context = PasswordHash([BcryptHasher()])

# Context variable holding the current user ID.
_user_id_ctx: ContextVar[Optional[int]] = ContextVar("user_id_ctx", default=None)

# Per-context cache avoids repeated database calls.
_cached_user: ContextVar[Optional[User]] = ContextVar("cached_user", default=None)

# Context variable holding a raw non-JWT user token.
_raw_token_ctx: ContextVar[Optional[str]] = ContextVar("raw_token_ctx", default=None)
session_family_ctx: ContextVar[str | None] = ContextVar("session_family", default=None)


def encrypt_password(password: str) -> str:
    """Hash a password with bcrypt."""
    return _pwd_context.hash(password)


def verify_password(plain_password: str, hashed_password: str) -> bool:
    """Verify a password against its hash."""
    return _pwd_context.verify(plain_password, hashed_password)


async def get_current_user() -> Optional[User]:
    """
    Return the current user from a per-context cache.

    The cache avoids repeated database calls from SQLAlchemy hooks and multiple
    authorization checks within the same request.

    Returns:
        The context User, or None.
    """

    user_id = get_current_user_id()
    if user_id is None:
        return None

    # Check the cache first.
    cached = _cached_user.get()
    if cached is not None:
        return cached

    user = await get_user_by_id(user_id)
    if user is not None:
        # Cache for later calls in the same context.
        _cached_user.set(user)

    return user


def clear_cache() -> None:
    """
    Clear the current-user cache.

    Use this after changing users or to force a reload.
    """
    _cached_user.set(None)


def get_current_user_id() -> Optional[int]:
    """
    Return the current user ID from context.

    This performs no database query.

    Returns:
        The context user ID, or None.
    """
    return _user_id_ctx.get()


def get_current_raw_token() -> Optional[str]:
    """
    Return the current raw token from context.

    Returns:
        The token value, or None.
    """
    return _raw_token_ctx.get()


def set_current_raw_token(token_value: Optional[str]) -> None:
    """
    Set the current raw token in context.

    Args:
        token_value: Token value, or None to clear it.
    """
    _raw_token_ctx.set(token_value)


def has_current_user() -> bool:
    return get_current_user_id() is not None


@contextmanager
def user_identity_context(user: User) -> Generator[None]:
    """Temporarily bind an already authenticated identity for domain ACL checks."""
    user_token = _user_id_ctx.set(user.id)
    cache_token = _cached_user.set(user)
    try:
        yield
    finally:
        _cached_user.reset(cache_token)
        _user_id_ctx.reset(user_token)


def set_current_user(user: Optional[User]) -> None:
    """
    Set the current user in context.

    Args:
        user: User to set, or None to clear the context.
    """
    user_id = user.id if user is not None else None
    _user_id_ctx.set(user_id)

    clear_cache()


def _user_list_filters(
    search: str | None, role_id: int | None, team_id: int | None, is_active: bool | None,
) -> list[ColumnElement[bool]]:
    filters: list[ColumnElement[bool]] = []
    if search:
        term = f"%{search}%"
        filters.append(User.email.ilike(term) | User.display_name.ilike(term))
    if role_id is not None:
        from core.authorize import Assignment

        filters.append(User.id.in_(select(Assignment.user_id).where(
            Assignment.role_id == role_id, Assignment.deleted_at.is_(None),
        )))
    if team_id is not None:
        from core.team import TeamModel, TeamUserModel

        filters.append(User.id.in_(select(TeamUserModel.user_id)
            .join(TeamModel, TeamModel.id == TeamUserModel.team_id)
            .where(TeamUserModel.team_id == team_id, TeamModel.deleted_at.is_(None))))
    if is_active is not None:
        filters.append(User.is_active.is_(is_active))
    return filters


async def get_users(
    skip: int = 0, limit: int = 50, search: Optional[str] = None,
    *, sort_by: Literal["id", "email", "display_name", "is_active", "created_at"] = "id",
    descending: bool = False, active_only: bool = False,
    public_only: bool = False,
    role_id: int | None = None, team_id: int | None = None, is_active: bool | None = None,
) -> List[User]:
    """Return a page of users matching the requested filters."""
    db = get_db()
    query = select(User).where(*_user_list_filters(search, role_id, team_id, is_active))
    if public_only:
        query = query.options(load_only(
            User.id, User.email, User.display_name, User.language, User.document_open_mode, User.document_library_mode,
            User.is_active, User.invitation_pending, User.avatar_key, User.avatar_mime_type, User.created_at,
            raiseload=True,
        ))
    if active_only:
        query = query.where(User.is_active.is_(True))

    column = getattr(User, sort_by)
    query = query.order_by(column.desc() if descending else column.asc(), User.id).offset(skip).limit(limit)
    result = await db.execute(query)
    return list(result.scalars().all())


async def count_users(
    search: str | None = None, *,
    role_id: int | None = None, team_id: int | None = None, is_active: bool | None = None,
) -> int:
    query = select(func.count(User.id)).where(*_user_list_filters(search, role_id, team_id, is_active))
    return int(await get_db().scalar(query) or 0)


async def user_list_access(users: Sequence[User]) -> list[UserListEntry]:
    from core.authorize import Privileges, assigned_roles_by_user, check_privilege

    entries = [UserListEntry.model_validate(user) for user in users]
    if not entries:
        return entries
    db = get_db()
    actor = await get_current_user()
    user_ids = [entry.id for entry in entries]
    if await check_privilege(actor, [Privileges.READ_ASSIGNMENT, Privileges.MANAGE_ASSIGNMENT], db):
        roles = await assigned_roles_by_user(user_ids)
        for entry in entries:
            entry.assignments = [UserListRole.model_validate(role) for role in roles.get(entry.id, [])]
    if await check_privilege(actor, Privileges.TEAM_ACCESS, db):
        from core.team import membership_teams_by_user

        teams = await membership_teams_by_user(user_ids)
        for entry in entries:
            entry.teams = [UserListTeam.model_validate(team) for team in teams.get(entry.id, [])]
    return entries


async def get_user_by_id(user_id: int) -> Optional[User]:
    """Get a user by ID."""
    db = get_db()
    result = await db.execute(select(User).where(User.id == user_id))
    return result.scalar_one_or_none()


async def get_user_by_email(email: str) -> Optional[User]:
    """Get a user by email."""
    db = get_db()
    result = await db.execute(select(User).where(User.email == email))
    return result.scalar_one_or_none()


async def is_registration_open() -> bool:
    """Allow bootstrap or explicitly enabled signup, counting inactive accounts too."""
    return runtime_settings.ALLOW_USER_REGISTRATION or await get_db().scalar(select(User.id).limit(1)) is None


async def is_initial_admin_required() -> bool:
    """No existing account, including inactive accounts, may be treated as a fresh install."""
    return await get_db().scalar(select(User.id).limit(1)) is None


async def register_public_user(user_data: UserRegistration) -> User:
    """Serialize public signup and grant administration only to the first account."""
    db = get_db()

    # Serialize bootstrap attempts across processes. The transaction-scoped
    # PostgreSQL lock is released automatically on commit or rollback.
    await db.execute(
        text("SELECT pg_advisory_xact_lock(:lock_id)"),
        {"lock_id": _INITIAL_REGISTRATION_LOCK_ID},
    )
    user_count = (
        await db.execute(select(func.count()).select_from(User))
    ).scalar_one()
    if user_count != 0:
        if not runtime_settings.ALLOW_USER_REGISTRATION:
            raise RegistrationClosedError
        return await create(UserCreate(**user_data.model_dump(), is_active=True))

    # The administrative role is reference data and must exist before the
    # public bootstrap can succeed; never create an unprivileged first account.
    from core.authorize.models import Assignment, Role
    from core.authorize import ADMIN_ROLE_CODE

    admin_role = (
        await db.execute(select(Role).where(Role.code == ADMIN_ROLE_CODE))
    ).scalar_one_or_none()
    if admin_role is None:
        raise RuntimeError("The admin role is unavailable during initial registration")

    new_user = User(
        email=user_data.email,
        hashed_password=await run_in_threadpool(encrypt_password, user_data.password),
        display_name=user_data.display_name,
        language=user_data.language,
        is_active=True,
    )
    await _insert_user(new_user)
    db.add(
        Assignment(
            user_id=new_user.id,
            role_id=admin_role.id,
            is_default=True,
        )
    )
    await db.commit()
    await db.refresh(new_user)
    logger.info(
        "Created initial administrator user_id={} role={}",
        new_user.id,
        ADMIN_ROLE_CODE,
    )
    from .lifecycle import notify_user_access_changed
    await notify_user_access_changed(new_user.id)
    return new_user


async def create(
    user_data: UserCreate | UserAdminCreate, *,
    role_ids: Sequence[int] = (),
    default_role_id: int | None = None,
    team_ids: Sequence[int] = (),
    managed_team_ids: Sequence[int] = (),
    settings: dict[str, dict[str, object]] | None = None,
) -> User:
    """Create a user through the authenticated administration API."""
    db = get_db()

    # Reject duplicate email addresses.
    existing = await get_user_by_email(user_data.email)
    if existing:
        raise ValueError(
            render_prompt(
                await tr("user_api.errors.email_registered"),
                email=user_data.email,
            )
        )

    invited = isinstance(user_data, UserAdminCreate) and user_data.invite
    hashed_password = await run_in_threadpool(encrypt_password, user_data.password or token_urlsafe(32))
    new_user = User(
        email=user_data.email,
        hashed_password=hashed_password,
        display_name=user_data.display_name,
        is_active=user_data.is_active and not invited,
        invitation_pending=invited,
        language=user_data.language,
    )

    await _insert_user(new_user)
    if role_ids:
        from core.authorize import assign_initial_roles

        await assign_initial_roles(new_user.id, role_ids, default_role_id)
    if team_ids:
        from core.team import assign_team_manager, set_human_membership

        for team_id in dict.fromkeys(team_ids):
            await set_human_membership(team_id, new_user.id, True)
        for team_id in dict.fromkeys(managed_team_ids):
            await assign_team_manager(team_id, new_user.id)
    if settings:
        await apply_admin_user_settings(new_user.id, settings)
    await db.commit()
    await db.refresh(new_user)

    from .lifecycle import notify_user_access_changed
    await notify_user_access_changed(new_user.id)
    if team_ids:
        from core.team import notify_team_access_changed

        await notify_team_access_changed()
    return new_user


async def _insert_user(user: User) -> None:
    db = get_db()
    if user.is_active:
        await lock_resource_sharing()
    db.add(user)
    await db.flush()
    if user.is_active:
        await project_user_activation(user.id, True)


async def update(user_id: int, user_update: UserUpdate, *, settings: dict[str, dict[str, object]] | None = None) -> Optional[User]:
    """Update an existing user."""
    db = get_db()
    # Password hashing can take hundreds of milliseconds. Keep it outside
    # the shared lock when the admin form also supplies the activation state.
    hashed_password = await run_in_threadpool(encrypt_password, user_update.password) if user_update.password else None
    if user_update.is_active is False:
        from core.authorize import preserve_administrator

        await preserve_administrator(user_id=user_id)

    query = select(User).where(User.id == user_id)
    if user_update.is_active is not None:
        await lock_resource_sharing()
    if user_update.is_active is not None or user_update.email is not None or hashed_password is not None:
        query = query.with_for_update().execution_options(populate_existing=True)
    result = await db.execute(query)
    user = result.scalar_one_or_none()
    if not user:
        return None
    if user.invitation_pending and (user_update.is_active is True or hashed_password is not None):
        raise PendingInvitationError(await tr("user_api.errors.invitation_pending"))

    if user_update.email and user_update.email != user.email:
        existing = await get_user_by_email(user_update.email)
        if existing:
            raise ValueError(
                render_prompt(
                    await tr("user_api.errors.email_in_use"),
                    email=user_update.email,
                )
            )
        user.email = user_update.email
        user.invitation_digest = None
        user.invitation_expires_at = None

    if user_update.display_name is not None:
        user.display_name = user_update.display_name

    revoke_persistent_sessions = bool(user_update.password) or user_update.is_active is False

    if hashed_password is not None:
        user.hashed_password = hashed_password

    if revoke_persistent_sessions:
        user.auth_version += 1

    activation_changed = user_update.is_active is not None and user_update.is_active != user.is_active
    if user_update.is_active is not None:
        user.is_active = user_update.is_active

    if user_update.language is not None:
        user.language = user_update.language

    if user_update.document_open_mode is not None:
        user.document_open_mode = user_update.document_open_mode
    if user_update.document_library_mode is not None:
        user.document_library_mode = user_update.document_library_mode

    if activation_changed:
        await db.flush()
        await project_user_activation(user.id, user.is_active)

    if settings:
        await apply_admin_user_settings(user.id, settings)

    if revoke_persistent_sessions:
        from .refresh_session_service import revoke_all_user_sessions

        # Flush account changes under the same owner lock as token rotation;
        # revocation commits both together, leaving no usable session window.
        await db.flush()
        await revoke_all_user_sessions(user.id)
    else:
        await db.commit()
    await db.refresh(user)

    clear_cache()

    if user_update.is_active is not None or user_update.language is not None:
        from .lifecycle import notify_user_access_changed
        await notify_user_access_changed(user.id)
    return user


def _detect_avatar_media_type(content: bytes) -> str | None:
    if content.startswith(b"\x89PNG\r\n\x1a\n"):
        return "image/png"
    if content.startswith(b"\xff\xd8\xff"):
        return "image/jpeg"
    if content.startswith((b"GIF87a", b"GIF89a")):
        return "image/gif"
    if (
        len(content) >= 12
        and content.startswith(b"RIFF")
        and content[8:12] == b"WEBP"
    ):
        return "image/webp"
    return None


async def update_avatar(
    user_id: int,
    content: bytes,
    declared_media_type: str | None,
) -> User | None:
    """Validate and replace a user's avatar with a cache-busting URL key."""

    if declared_media_type not in AVATAR_MEDIA_TYPES:
        raise InvalidAvatarTypeError
    if len(content) > AVATAR_MAX_BYTES:
        raise AvatarTooLargeError
    detected_media_type = _detect_avatar_media_type(content)
    if detected_media_type is None or detected_media_type != declared_media_type:
        raise InvalidAvatarContentError

    db = get_db()
    user = await db.scalar(select(User).where(User.id == user_id))
    if user is None:
        return None
    user.avatar = content
    user.avatar_mime_type = detected_media_type
    user.avatar_key = uuid4()
    await _queue_avatar_invalidation(user.id)
    await db.commit()
    await db.refresh(user)
    clear_cache()
    await notify_user_avatar_changed(user.id)
    return user


async def get_avatar_by_key(avatar_key: UUID) -> tuple[bytes, str] | None:
    """Return avatar bytes and their verified media type for an opaque URL key."""

    row = (
        await get_db().execute(
            select(User.avatar, User.avatar_mime_type).where(
                User.avatar_key == avatar_key,
                User.avatar.is_not(None),
                User.avatar_mime_type.is_not(None),
            )
        )
    ).one_or_none()
    if row is None:
        return None
    content, media_type = row
    if content is None or media_type is None:
        return None
    return content, media_type


async def _queue_avatar_invalidation(user_id: int) -> None:
    # PostgreSQL delivers this advisory wakeup only after the avatar commits.
    # The legacy socket writer and the native listener are distinct transports.
    await get_db().execute(
        text("SELECT pg_notify('galaris_user_avatar', :user_id)"),
        {"user_id": str(user_id)},
    )


async def delete_avatar(user_id: int) -> User | None:
    """Remove a user's avatar and invalidate its public opaque URL."""

    db = get_db()
    user = await db.scalar(select(User).where(User.id == user_id))
    if user is None:
        return None
    user.avatar = None
    user.avatar_mime_type = None
    user.avatar_key = None
    await _queue_avatar_invalidation(user.id)
    await db.commit()
    await db.refresh(user)
    clear_cache()
    await notify_user_avatar_changed(user.id)
    return user


async def delete(user_id: int) -> bool:
    """Delete a user."""
    db = get_db()
    from core.authorize import preserve_administrator

    await preserve_administrator(user_id=user_id)
    await lock_resource_sharing()

    result = await db.execute(select(User).where(User.id == user_id))
    user = result.scalar_one_or_none()
    if not user:
        return False

    try:
        await db.execute(sqlalchemy_delete(User).where(User.id == user_id))
        await db.commit()
    except IntegrityError as exc:
        await db.rollback()
        clear_cache()
        if getattr(exc.orig, "sqlstate", None) != "23503":
            raise
        raise UserConflictError(await tr("user_api.errors.account_in_use")) from exc

    clear_cache()

    return True
