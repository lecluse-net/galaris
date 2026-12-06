"""Issue authorizations and retain the active key until a replacement is verified."""

from base64 import urlsafe_b64encode
from dataclasses import dataclass
import json
import re
import time
from uuid import UUID

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from pydantic import SecretStr
from sqlalchemy import ScalarResult, Select, select
from sqlalchemy.exc import ProgrammingError

from app.connection import Connection
from core.database import get_db
from core.util import decrypt_value, encrypt_value

from .contracts import SshConnectionConfig
from .models import ConsoleExecCredential


def _b64url(data: bytes) -> str:
    return urlsafe_b64encode(data).rstrip(b"=").decode("ascii")


_HEADER = _b64url(b'{"alg":"EdDSA","typ":"galaris-exec+jwt"}')
_IDENTITY_TAG = b"GALXKEY1"
_TOKEN_LIFETIME_SECONDS = 30


class ExecCredentialSchemaUnavailable(RuntimeError):
    """The application's database schema cannot store Console installation keys yet."""


@dataclass(frozen=True)
class ExecAuthorization:
    installation: UUID
    connection_scope: str
    encrypted_signing_key: SecretStr

    def _private_key(self) -> Ed25519PrivateKey:
        seed = decrypt_value(self.encrypted_signing_key.get_secret_value())
        return Ed25519PrivateKey.from_private_bytes(bytes.fromhex(seed))

    def public_identity(self) -> bytes:
        public_key = self._private_key().public_key().public_bytes_raw()
        return _IDENTITY_TAG + self.installation.bytes + bytes.fromhex(self.connection_scope) + public_key

    @property
    def connection_directory(self) -> str:
        return bytes.fromhex(self.connection_scope)[:16].hex()

    def sign_command(
        self, challenge: str, arguments: list[str], stdin: bytes = b"",
    ) -> SecretStr:
        if not re.fullmatch(r"[A-Za-z0-9_-]{43}", challenge):
            raise ValueError("Invalid galaris-exec challenge")
        issued = int(time.time())
        claims = {
            "aud": str(self.installation), "jti": challenge,
            "iat": issued, "exp": issued + _TOKEN_LIFETIME_SECONDS,
            "argv": arguments, "stdin": _b64url(stdin),
        }
        payload = _b64url(json.dumps(claims, separators=(",", ":")).encode())
        signed = f"{_HEADER}.{payload}"
        signature = self._private_key().sign(signed.encode("ascii"))
        return SecretStr(f"{signed}.{_b64url(signature)}")


def _authorization(row: ConsoleExecCredential) -> ExecAuthorization:
    return ExecAuthorization(row.id, row.connection_scope, SecretStr(row.encrypted_signing_key))


async def _lock_connection(connection_id: int) -> None:
    identity = await get_db().scalar(select(Connection.id).where(Connection.id == connection_id).with_for_update())
    if identity is None:
        raise ValueError("The Console connection no longer exists")


async def _read_credentials(statement: Select[tuple[ConsoleExecCredential]]) -> ScalarResult[ConsoleExecCredential]:
    try:
        return await get_db().scalars(statement)
    except ProgrammingError as exc:
        if getattr(exc.orig, "sqlstate", None) == "42P01":
            raise ExecCredentialSchemaUnavailable("The Console credentials table is missing") from exc
        raise


async def _credentials(connection_id: int) -> dict[str, ConsoleExecCredential]:
    records = await _read_credentials(
        select(ConsoleExecCredential).where(ConsoleExecCredential.connection_id == connection_id)
    )
    return {row.phase: row for row in records}


async def stage_exec_authorization(config: SshConnectionConfig) -> ExecAuthorization:
    """Create a fresh key for a deployment attempt under the caller's transaction."""
    await _lock_connection(config.connection_id)
    if "staged" in await _credentials(config.connection_id):
        raise ValueError("A galaris-exec installation is already pending for this connection")
    key = Ed25519PrivateKey.generate()
    row = ConsoleExecCredential(
        connection_id=config.connection_id,
        connection_scope=config.recovery_scope,
        phase="staged",
        encrypted_signing_key=encrypt_value(key.private_bytes_raw().hex()),
    )
    db = get_db()
    db.add(row)
    await db.flush()
    return _authorization(row)


async def pending_exec_authorization(config: SshConnectionConfig) -> ExecAuthorization:
    """Recover a deployment whose upload or promotion was interrupted."""
    await _lock_connection(config.connection_id)
    staged = (await _credentials(config.connection_id)).get("staged")
    if staged is None:
        return await stage_exec_authorization(config)
    if staged.connection_scope != config.recovery_scope:
        raise ValueError("The pending galaris-exec release belongs to the previous SSH target")
    return _authorization(staged)


async def replace_pending_exec_authorization(config: SshConnectionConfig, inactive_installation: UUID) -> ExecAuthorization:
    """Replace the staged key after the caller has confirmed that release is inactive."""
    await _lock_connection(config.connection_id)
    staged = (await _credentials(config.connection_id)).get("staged")
    if staged is None or staged.id != inactive_installation or staged.connection_scope != config.recovery_scope:
        raise ValueError("The pending galaris-exec release changed before replacement")
    db = get_db()
    await db.delete(staged)
    await db.flush()
    return await stage_exec_authorization(config)


async def activate_exec_authorization(config: SshConnectionConfig, verified_installation: UUID) -> None:
    """Promote the exact deployment verified by the caller and retire its predecessor."""
    await _lock_connection(config.connection_id)
    rows = await _credentials(config.connection_id)
    active = rows.get("active")
    if active is not None and active.id == verified_installation and active.connection_scope == config.recovery_scope:
        return
    staged = rows.get("staged")
    if staged is None or staged.id != verified_installation or staged.connection_scope != config.recovery_scope:
        raise ValueError("The verified galaris-exec installation no longer matches this connection")
    db = get_db()
    if active is not None:
        await db.delete(active)
        await db.flush()
    staged.phase = "active"
    await db.flush()


async def active_exec_authorization(config: SshConnectionConfig) -> ExecAuthorization | None:
    records = await _read_credentials(select(ConsoleExecCredential).where(
        ConsoleExecCredential.connection_id == config.connection_id,
        ConsoleExecCredential.connection_scope == config.recovery_scope,
        ConsoleExecCredential.phase == "active",
    ))
    row = records.one_or_none()
    return _authorization(row) if row is not None else None


async def lock_exec_authorizations_for_removal(config: SshConnectionConfig) -> list[ExecAuthorization]:
    await _lock_connection(config.connection_id)
    rows = await _credentials(config.connection_id)
    return [_authorization(row) for row in rows.values() if row.connection_scope == config.recovery_scope]


async def forget_removed_exec_authorizations(config: SshConnectionConfig) -> None:
    db = get_db()
    for row in (await _credentials(config.connection_id)).values():
        if row.connection_scope == config.recovery_scope:
            await db.delete(row)
    await db.flush()
