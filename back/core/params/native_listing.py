"""Use the packaged Params projection at the committed HTTP read boundary."""

from pathlib import Path

from pydantic import TypeAdapter
from sqlalchemy.ext.asyncio import AsyncEngine, AsyncSession

from core.database import run_postgres_command
from core.native_runtime import RuntimeFeature, runtime_binary
from core.util import get_encryption_service

from .schemas import ParamsListResponse


_RESPONSE: TypeAdapter[ParamsListResponse | None] = TypeAdapter(ParamsListResponse | None)


def binary_for(session: AsyncSession) -> Path | None:
    # A caller-owned connection may hold savepoints or uncommitted values that
    # an independent SQLx snapshot must not override.
    if not isinstance(session.bind, AsyncEngine) or session.new or session.dirty or session.deleted:
        return None
    return runtime_binary(RuntimeFeature.PARAMS_LIST)


async def list_parameters(
    binary: Path, *, user_id: int, role_id: int | None,
) -> ParamsListResponse | None:
    payload: dict[str, object] = {
        "user_id": user_id,
        "role_id": role_id,
        # A normalized key travels only through the trusted subprocess input.
        "encryption_key": get_encryption_service().native_key(),
    }
    return _RESPONSE.validate_json(await run_postgres_command(binary, "params-list", payload, timeout=15))
