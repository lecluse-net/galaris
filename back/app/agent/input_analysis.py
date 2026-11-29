"""Text alternatives for image inputs the executing model cannot see directly."""

from uuid import UUID

def input_image_instruction() -> str:
    from app.image import RESOURCE_IMAGE_INSTRUCTION

    return RESOURCE_IMAGE_INSTRUCTION


async def describe_input_image(
    data: bytes, media_type: str, *, agent_id: int,
    task_id: UUID | None = None, language: str | None = None,
) -> str:
    from app.image import describe_image

    return await describe_image(
        data, media_type,
        instruction=input_image_instruction(),
        agent_id=agent_id, task_id=task_id, language=language,
    )
