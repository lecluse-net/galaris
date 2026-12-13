"""Administrative Mail connection, journal, and approval routes."""

from typing import Literal
import asyncio
import imaplib
from uuid import UUID

from fastapi import APIRouter, Depends, HTTPException, Query, status
from loguru import logger

from core.authorize import Privileges, authorize, check_privilege
from core.user import user_service, require_web_session
from core.database import get_db
from app.agent import current_dialogue_scope, current_management_scope
from app.connection.facade import get_connection, has_any_active_tool_connection

from .assertions import MailApproverAssertion
from .schemas import (
    MailApproverOption,
    MailConnectionTest,
    MailFolderOption,
    MailDeliveryAgentOption,
    MailDeliveryDetail,
    MailDeliveryPage,
    MailDeliveryReview,
    MailStatus,
    MailInboundPage,
    MailInboundDetail,
)
from .contracts import MailMessageDetail, MailSendReceipt
from . import service


router = APIRouter(prefix="/mail", tags=["mail"])


@router.get("/browser/message", response_model=MailMessageDetail)
@authorize(privileges=[Privileges.MAIL_ACCESS, Privileges.MAIL_EDIT])
async def read_browser_message(
    agent_id: int = Query(gt=0),
    message_ref: str = Query(max_length=2048),
    body_offset: int = Query(default=0, ge=0),
    body_limit: int = Query(default=20_000, ge=1, le=50_000),
    connection_id: int | None = Query(default=None, gt=0),
) -> MailMessageDetail:
    from .browser_service import read_message

    if not (await current_management_scope()).allows(agent_id):
        raise HTTPException(404, "Agent not found")
    from app.services import bind_protocol_connection, reset_protocol_connection
    token = bind_protocol_connection("mail", agent_id, connection_id) if connection_id is not None else None
    try:
        async with asyncio.timeout(120):
            return await read_message(agent_id, message_ref, body_offset=body_offset, body_limit=body_limit)
    except (PermissionError, FileNotFoundError) as exc:
        raise HTTPException(404, "Mail resource unavailable") from exc
    except ValueError as exc:
        raise HTTPException(422, "Invalid Mail resource or inactive connection") from exc
    except TimeoutError as exc:
        raise HTTPException(504, "Mail provider timed out") from exc
    except (OSError, imaplib.IMAP4.error) as exc:
        raise HTTPException(502, "Mail provider unavailable") from exc
    finally:
        if token is not None:
            reset_protocol_connection(token)


@router.get("/inbound", response_model=MailInboundPage)
@authorize(privileges=[Privileges.MAIL_ACCESS, Privileges.MAIL_EDIT])
async def list_inbound_mail(
    agent_id: int | None = Query(default=None, gt=0),
    search: str = Query(default="", max_length=200),
    offset: int = Query(default=0, ge=0),
    limit: int = Query(default=50, ge=1, le=500),
) -> MailInboundPage:
    from .inbound import list_receipts

    scope = await current_management_scope()
    if agent_id is not None and not scope.allows(agent_id) and not (await current_dialogue_scope(agent_id=agent_id)).allows(agent_id):
        raise HTTPException(status_code=status.HTTP_404_NOT_FOUND)
    return await list_receipts(current_user_id=_current_user_id(), agent_ids=scope.agent_ids,
        agent_id=agent_id, search=search, offset=offset, limit=limit, include_work=await _can_read_work_items())


@router.get("/inbound/{receipt_id}", response_model=MailInboundDetail)
@authorize(privileges=[Privileges.MAIL_ACCESS, Privileges.MAIL_EDIT])
async def read_inbound_mail(receipt_id: UUID) -> MailInboundDetail:
    from .inbound import get_receipt

    scope = await current_management_scope()
    result = await get_receipt(receipt_id, current_user_id=_current_user_id(), agent_ids=scope.agent_ids,
        include_work=await _can_read_work_items())
    if result is None:
        raise HTTPException(status_code=status.HTTP_404_NOT_FOUND)
    return result


async def _can_read_work_items() -> bool:
    user = await user_service.get_current_user()
    return await check_privilege(user, [Privileges.WORK_ACCESS, Privileges.WORK_EDIT], get_db())


def _current_user_id() -> int:
    user_id = user_service.get_current_user_id()
    if user_id is None:
        raise HTTPException(status_code=status.HTTP_401_UNAUTHORIZED)
    return user_id


def _review_error(exc: Exception) -> HTTPException:
    if isinstance(exc, service.MailDeliveryNotFoundError):
        return HTTPException(status_code=status.HTTP_404_NOT_FOUND, detail="Mail delivery not found")
    if isinstance(exc, service.MailApprovalForbiddenError):
        return HTTPException(
            status_code=status.HTTP_403_FORBIDDEN,
            detail="Only the configured approver can review this Mail delivery",
        )
    if isinstance(exc, service.MailDeliveryStateError):
        return HTTPException(status_code=status.HTTP_409_CONFLICT, detail=str(exc))
    return HTTPException(status_code=status.HTTP_400_BAD_REQUEST, detail=str(exc))


@router.get("/status", response_model=MailStatus)
@authorize(privileges=[Privileges.MAIL_ACCESS, Privileges.MAIL_EDIT])
async def read_mail_status() -> MailStatus:
    scope = await current_management_scope()
    return MailStatus(
        enabled=await has_any_active_tool_connection(
            "mail", agent_ids=scope.agent_ids, protocol=True
        )
    )


@router.get("/outbound", response_model=MailDeliveryPage)
@authorize(privileges=[Privileges.MAIL_ACCESS, Privileges.MAIL_EDIT])
async def list_outbound_mail(
    scope: Literal["pending", "history", "all"] = Query(default="history"),
    agent_id: int | None = Query(default=None, gt=0),
    search: str = Query(default="", max_length=200),
    offset: int = Query(default=0, ge=0),
    limit: int = Query(default=50, ge=1, le=500),
) -> MailDeliveryPage:
    management_scope = await current_management_scope()
    if agent_id is not None and not management_scope.allows(agent_id) and not (await current_dialogue_scope(agent_id=agent_id)).allows(agent_id):
        raise HTTPException(status_code=status.HTTP_404_NOT_FOUND)
    return await service.list_deliveries(
        current_user_id=_current_user_id(),
        scope=scope,
        agent_id=agent_id,
        search_text=search,
        offset=offset,
        limit=limit,
        agent_ids=management_scope.agent_ids,
    )


@router.get("/outbound/agents", response_model=list[MailDeliveryAgentOption])
@authorize(privileges=[Privileges.MAIL_ACCESS, Privileges.MAIL_EDIT])
async def list_outbound_mail_agents() -> list[MailDeliveryAgentOption]:
    scope = await current_management_scope()
    return await service.list_delivery_agents(agent_ids=scope.agent_ids)


@router.get("/approvers", response_model=list[MailApproverOption])
@authorize(
    privileges=[
        Privileges.CONNECTION_ACCESS,
        Privileges.SERVICE_EDIT,
        Privileges.CONNECTION_EDIT,
    ]
)
async def list_mail_approvers() -> list[MailApproverOption]:
    return await service.list_approvers()


@router.get("/outbound/{delivery_id}", response_model=MailDeliveryDetail)
@authorize(privileges=[Privileges.MAIL_ACCESS, Privileges.MAIL_EDIT])
async def read_outbound_mail(delivery_id: UUID) -> MailDeliveryDetail:
    try:
        scope = await current_management_scope()
        return await service.get_delivery(
            delivery_id,
            current_user_id=_current_user_id(),
            agent_ids=scope.agent_ids,
        )
    except service.MailDeliveryNotFoundError as exc:
        raise _review_error(exc) from exc


@router.post("/outbound/{delivery_id}/approve", response_model=MailSendReceipt, dependencies=[Depends(require_web_session)])
@authorize(
    privileges=Privileges.MAIL_EDIT,
    assertion=MailApproverAssertion,
)
async def approve_outbound_mail(delivery_id: UUID) -> MailSendReceipt:
    user = await user_service.get_current_user()
    if not await check_privilege(user, Privileges.PERMISSION_DECIDE, get_db()):
        raise HTTPException(403, "Mail review requires permission decisions")
    try:
        scope = await current_management_scope()
        return await service.approve_delivery(
            delivery_id,
            current_user_id=_current_user_id(),
            agent_ids=scope.agent_ids,
        )
    except (
        service.MailDeliveryNotFoundError,
        service.MailApprovalForbiddenError,
        service.MailDeliveryStateError,
        ValueError,
    ) as exc:
        raise _review_error(exc) from exc


@router.post("/outbound/{delivery_id}/reject", response_model=MailDeliveryDetail, dependencies=[Depends(require_web_session)])
@authorize(
    privileges=Privileges.MAIL_EDIT,
    assertion=MailApproverAssertion,
)
async def reject_outbound_mail(
    delivery_id: UUID,
    review: MailDeliveryReview,
) -> MailDeliveryDetail:
    user = await user_service.get_current_user()
    if not await check_privilege(user, Privileges.PERMISSION_DECIDE, get_db()):
        raise HTTPException(403, "Mail review requires permission decisions")
    try:
        scope = await current_management_scope()
        return await service.reject_delivery(
            delivery_id,
            current_user_id=_current_user_id(),
            reason=review.reason,
            agent_ids=scope.agent_ids,
        )
    except (
        service.MailDeliveryNotFoundError,
        service.MailApprovalForbiddenError,
        service.MailDeliveryStateError,
    ) as exc:
        raise _review_error(exc) from exc


@router.post("/connections/{connection_id}/test", response_model=MailConnectionTest)
@authorize(privileges=[Privileges.CONNECTION_ACCESS, Privileges.CONNECTION_EDIT])
async def test_connection(connection_id: int) -> MailConnectionTest:
    try:
        connection = await get_connection(connection_id)
        scope = await current_management_scope()
        if connection is None or not scope.allows(connection.agent_id):
            raise HTTPException(status_code=status.HTTP_404_NOT_FOUND)
        result = await service.test_connection(connection_id)
    except HTTPException:
        raise
    except ValueError as exc:
        raise HTTPException(status_code=status.HTTP_400_BAD_REQUEST, detail=str(exc)) from exc
    except Exception as exc:
        logger.warning(
            "Mail connection test failed for connection {} (error_type={})",
            connection_id,
            type(exc).__name__,
        )
        raise HTTPException(
            status_code=status.HTTP_502_BAD_GATEWAY,
            detail="The IMAP or SMTP server rejected the connection test",
        ) from exc
    return MailConnectionTest(connection_id=connection_id, status=result)


@router.get("/connections/{connection_id}/mailboxes", response_model=list[MailFolderOption], dependencies=[Depends(require_web_session)])
@authorize(privileges=Privileges.CONNECTION_EDIT)
async def list_connection_mailboxes(connection_id: int) -> list[MailFolderOption]:
    from .imap_client import mailbox_display_name

    connection = await get_connection(connection_id)
    if connection is None or not (await current_management_scope()).allows(connection.agent_id):
        raise HTTPException(404, "Connection not found")
    try:
        async with asyncio.timeout(120):
            folders = await service.connection_mailboxes(connection_id)
        return [MailFolderOption(**folder.model_dump(), label=mailbox_display_name(folder.name)) for folder in folders]
    except ValueError as exc:
        raise HTTPException(400, "Save a valid Mail connection before loading folders") from exc
    except TimeoutError as exc:
        raise HTTPException(504, "Mail provider timed out") from exc
    except (OSError, imaplib.IMAP4.error) as exc:
        raise HTTPException(502, "Mail provider unavailable") from exc


__all__ = ["router"]
