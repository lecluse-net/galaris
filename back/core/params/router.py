from fastapi import APIRouter, HTTPException, status
from pydantic import ValidationError
from core.authorize import authorize, check_privilege, role_id_ctx
from core.i18n import render_prompt, tr
from .schemas import (
    ParamListItem,
    ParamUpdate,
    ParamUpdateResponse,
    ParamsListResponse,
    PromptParamMetadata,
)
from . import native_listing, params_service
from .access import parameter_privileges, PARAMETER_READ_PRIVILEGES, PARAMETER_WRITE_PRIVILEGES
from core.database import get_db
from core.user import user_service

from loguru import logger

router = APIRouter(prefix="/params", tags=["params"])


async def _not_found(name: str) -> str:
    return render_prompt(await tr("params_api.errors.not_found"), name=name)


async def _prompt_metadata(
    name: str,
    value: str | None,
    based_on_digest: object,
) -> PromptParamMetadata | None:
    if not params_service.is_prompt(name):
        return None
    current_digest = params_service.prompt_default_digest(name)
    stored_digest = based_on_digest if isinstance(based_on_digest, str) else None
    return PromptParamMetadata(
        default_value=await params_service.declared_default(name) or "",
        customized=value is not None,
        default_changed=(
            value is not None
            and stored_digest is not None
            and stored_digest != current_digest
        ),
    )


@router.get("", response_model=ParamsListResponse)
@authorize(privileges=list(PARAMETER_READ_PRIVILEGES))
async def read_params() -> ParamsListResponse:
    """Return all parameter names and values.

    The frontend owns translated labels and descriptions indexed by name.
    """
    logger.info("Listing application parameters")
    user = await user_service.get_current_user()
    assert user is not None
    db = get_db()
    if (binary := native_listing.binary_for(db)) is not None:
        result = await native_listing.list_parameters(binary, user_id=user.id, role_id=role_id_ctx.get())
        if result is None:  # Permissions changed after the initial HTTP guard.
            raise HTTPException(
                status_code=403,
                detail=render_prompt(
                    await tr("authorize_api.errors.missing_privilege"),
                    privileges=list(PARAMETER_READ_PRIVILEGES),
                ),
            )
        return result

    params = await params_service.get_all_with_metadata()
    params_list: list[ParamListItem] = []
    allowed: dict[tuple[str, ...], bool] = {}
    for param in params:
        if params_service.is_internal(param.name):
            continue
        required = parameter_privileges(param.name)
        if required not in allowed:
            allowed[required] = await check_privilege(user, list(required), db)
        if not allowed[required]:
            continue
        secret = params_service.is_secret(param.name)
        revealed = params_service.reveal(param.name, param.value)
        prompt = await _prompt_metadata(
            param.name,
            revealed,
            getattr(param, "default_digest", None),
        )
        params_list.append(
            ParamListItem(
                name=param.name,
                value=(
                    None
                    if secret
                    else await params_service.value_for_display(param.name, revealed)
                ),
                secret=secret,
                configured=bool(revealed),
                prompt=prompt,
            )
        )

    return ParamsListResponse(params=params_list)

@router.put("/{name}", response_model=ParamUpdateResponse, status_code=status.HTTP_200_OK)
@authorize(privileges=list(PARAMETER_WRITE_PRIVILEGES))
async def update_param(
    name: str,
    param_update: ParamUpdate,
) -> ParamUpdateResponse:
    """Update an existing parameter value.

    Args:
        name: Parameter name.
        param_update: Request containing the new value.
    """
    logger.info("Updating parameter {}", name)

    if params_service.is_internal(name) or not await params_service.has(name):
        raise HTTPException(status_code=404, detail=await _not_found(name))

    user = await user_service.get_current_user()
    assert user is not None
    if not await check_privilege(user, list(parameter_privileges(name, write=True)), get_db()):
        raise HTTPException(status_code=403, detail="Missing parameter domain privilege")

    if name == "goal.runtime.settings":
        # The Goal API also validates the composite value, global scope and events.
        raise HTTPException(status_code=403, detail="Use the Goal settings API")

    secret = params_service.is_secret(name)
    if param_update.prompt_action is not None and not params_service.is_prompt(name):
        raise HTTPException(
            status_code=status.HTTP_422_UNPROCESSABLE_ENTITY,
            detail="prompt_action is only valid for prompt parameters",
        )
    if secret and param_update.value is None and not param_update.clear_secret:
        current = await params_service.get(name)
        return ParamUpdateResponse(
            status="success",
            name=name,
            value=None,
            secret=True,
            configured=bool(current),
        )

    requested_value = None if param_update.clear_secret else param_update.value
    if param_update.prompt_action == "use_default":
        requested_value = None
    elif param_update.prompt_action == "keep_custom":
        requested_value = await params_service.get(name)
    try:
        success = await params_service.set(name, requested_value)
    except (ValidationError, ValueError) as exc:
        raise HTTPException(
            status_code=status.HTTP_422_UNPROCESSABLE_ENTITY,
            detail=str(exc),
        ) from exc

    if not success:
        raise HTTPException(
            status_code=status.HTTP_404_NOT_FOUND,
            detail=await _not_found(name),
        )

    saved_value = params_service.normalize(name, requested_value)
    if (
        params_service.is_prompt(name)
        and saved_value == await params_service.declared_default(name)
    ):
        saved_value = None
    prompt = await _prompt_metadata(
        name,
        saved_value,
        params_service.prompt_default_digest(name),
    )
    return ParamUpdateResponse(
        status="success",
        name=name,
        value=(
            None
            if secret
            else await params_service.value_for_display(name, saved_value)
        ),
        secret=secret,
        configured=bool(saved_value),
        prompt=prompt,
    )
