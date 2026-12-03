"""Verify native DbAdmin identity initialization against isolated PostgreSQL."""

import base64
import json

import pytest
from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric import ec
from py_vapid import Vapid
from sqlalchemy import delete, select

from core.authorize.dbadmin import register_dbadmin as register_authorize
from core.database import native as native_database
from core.dbadmin import DbAdminDatasetResult, DbAdminFatalError, DbAdminNativeDataset, DbAdminRegistry
from core.dbadmin._internal.dataset_merge import merge_native_dataset
from core.native_runtime import RuntimeFeature, runtime_binary
from core.params.consts import Params
from core.params.dbadmin import register_dbadmin
from core.params.models import Param
from core.params.web_push import deserialize_vapid_keys
from core.util import decrypt_value, encrypt_value


_AUTH = Params.AUTH_SECRET_KEY
_VAPID = Params.WEB_PUSH_VAPID_KEYS
_IDENTITIES = (_AUTH, _VAPID)


def _dataset() -> DbAdminNativeDataset:
    assert runtime_binary(RuntimeFeature.PARAMETER_BOOTSTRAP_IDENTITY) is not None
    registry = DbAdminRegistry()
    register_authorize(registry)
    register_dbadmin(registry)
    keys = [dataset.key for dataset in registry.datasets]
    assert keys.index("core.authorize.admin_grants") < keys.index("core.params.identity") < keys.index("core.params.declarations")
    source = next(dataset for dataset in registry.datasets if dataset.key == "core.params.identity")
    assert isinstance(source, DbAdminNativeDataset) and source.required
    return source


async def _saved(factory) -> dict[str, str | None]:
    async with factory() as connection:
        return dict((await connection.execute(
            select(Param.name, Param.value).where(Param.name.in_(_IDENTITIES)),
        )).tuples().all())


@pytest.mark.asyncio
async def test_native_bootstrap_initializes_once_with_legacy_client_compatibility(committed_database, monkeypatch):
    monkeypatch.setenv("AUTH_SECRET_KEY", "obsolete-synthetic-authentication-key-not-to-import")
    monkeypatch.setenv("WEB_PUSH_VAPID_PRIVATE_KEY", "obsolete-invalid-private-key")
    monkeypatch.setenv("WEB_PUSH_VAPID_PUBLIC_KEY", "obsolete-invalid-public-key")
    async with committed_database.begin() as connection:
        await connection.execute(delete(Param).where(Param.name.in_(_IDENTITIES)))
        connection.add(Param(name="synthetic_identity_canary", value="untouched"))

    dataset = _dataset()
    assert await merge_native_dataset(dataset) == DbAdminDatasetResult(inserted=2)
    first = await _saved(committed_database)
    signing, vapid = first[_AUTH], first[_VAPID]
    assert signing is not None and vapid is not None
    clear_signing = decrypt_value(signing)
    assert isinstance(clear_signing, str) and len(clear_signing) == 64
    assert clear_signing != signing and "obsolete" not in clear_signing
    keys = deserialize_vapid_keys(decrypt_value(vapid))
    assert Vapid.from_string(keys.private_key).private_key is not None and keys.private_key not in vapid

    assert await merge_native_dataset(dataset) == DbAdminDatasetResult()
    assert await _saved(committed_database) == first
    async with committed_database() as connection:
        assert await connection.scalar(select(Param.value).where(Param.name == "synthetic_identity_canary")) == "untouched"


def _base64(value: bytes) -> str:
    return base64.urlsafe_b64encode(value).decode().rstrip("=")


def _vapid_data(encoding: str, *, mismatch: bool = False) -> str:
    key = ec.generate_private_key(ec.SECP256R1())
    if encoding == "raw":
        private = key.private_numbers().private_value.to_bytes(32, "big")
    else:
        format_ = serialization.PrivateFormat.PKCS8 if encoding == "pkcs8" else serialization.PrivateFormat.TraditionalOpenSSL
        private = key.private_bytes(serialization.Encoding.DER, format_, serialization.NoEncryption())
    public_key = ec.generate_private_key(ec.SECP256R1()).public_key() if mismatch else key.public_key()
    public = public_key.public_bytes(serialization.Encoding.X962, serialization.PublicFormat.UncompressedPoint)
    return json.dumps({"private_key": _base64(private), "public_key": _base64(public)})


@pytest.mark.asyncio
@pytest.mark.parametrize("encoding", ["raw", "pkcs8", "sec1"])
async def test_native_bootstrap_does_not_rotate_live_historical_identity(committed_database, encoding):
    signing = encrypt_value("current-synthetic-signing-key-with-live-browser-sessions")
    legacy = _vapid_data(encoding)
    assert Vapid.from_string(deserialize_vapid_keys(legacy).private_key).private_key is not None
    vapid = encrypt_value(legacy)
    async with committed_database.begin() as connection:
        await connection.execute(delete(Param).where(Param.name.in_(_IDENTITIES)))
        connection.add_all([Param(name=_AUTH, value=signing), Param(name=_VAPID, value=vapid)])

    assert await merge_native_dataset(_dataset()) == DbAdminDatasetResult()
    assert await _saved(committed_database) == {_AUTH: signing, _VAPID: vapid}


@pytest.mark.asyncio
@pytest.mark.parametrize("fault", ["signing_null", "signing_wrong_key", "vapid_mismatched"])
async def test_native_bootstrap_rejects_corruption_without_filling_or_rotating_any_identity(committed_database, fault):
    broken = _VAPID if fault == "vapid_mismatched" else _AUTH
    if fault == "signing_null":
        value = None
    elif fault == "signing_wrong_key":
        # A well-formed Fernet token with the wrong deployment key must not be accepted as plaintext.
        from cryptography.fernet import Fernet

        value = Fernet(Fernet.generate_key()).encrypt(b"synthetic wrong deployment signing key").decode()
    else:
        value = encrypt_value(_vapid_data("raw", mismatch=True))
    async with committed_database.begin() as connection:
        await connection.execute(delete(Param).where(Param.name.in_(_IDENTITIES)))
        connection.add(Param(name=broken, value=value))

    expected_error = "Web Push identity" if broken == _VAPID else "authentication signing key"
    with pytest.raises(DbAdminFatalError, match=expected_error) as refusal:
        await merge_native_dataset(_dataset())
    if value is not None:
        assert value not in str(refusal.value)
    assert await _saved(committed_database) == {broken: value}


@pytest.mark.asyncio
async def test_protected_native_dataset_configuration_is_not_in_frames_or_failure_messages(monkeypatch):
    master = "synthetic-master-key-must-not-be-in-output"
    password = "synthetic-pg-password-must-not-be-in-output"
    monkeypatch.setattr(native_database.settings, "POSTGRES_PASSWORD", password)

    async def fail(_binary, _command, frame, *, env, **_options):
        assert env["ENCRYPTION_MASTER_KEY"] == master
        assert master.encode() not in frame
        return 2, b"", f"unable to initialize {master} on postgres {password}".encode()

    monkeypatch.setattr(native_database, "capture_native_command", fail)
    with pytest.raises(native_database.NativePostgresError) as refusal:
        await native_database.run_postgres_command("unused", "dbadmin-run-native-data", {"key": "core.params.identity"},
                                                   protected_environment={"ENCRYPTION_MASTER_KEY": master})
    assert str(refusal.value).endswith("unable to initialize *** on postgres ***")
