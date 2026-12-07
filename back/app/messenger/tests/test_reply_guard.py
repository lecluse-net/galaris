from uuid import uuid4

from app.messenger import reply_guard


def test_reply_guard_is_scoped_by_work_in_same_room() -> None:
    room_id = "shared-room"
    first_work = uuid4()
    second_work = uuid4()

    reply_guard.clear_room(7, room_id, work_id=first_work)
    reply_guard.clear_room(7, room_id, work_id=second_work)
    reply_guard.note_reply(7, room_id, "first reply", work_id=first_work)

    assert reply_guard.replied_recently(7, room_id, work_id=first_work) is True
    assert reply_guard.replied_recently(7, room_id, work_id=second_work) is False
    assert (
        reply_guard.text_already_sent(
            7, room_id, "first reply", work_id=second_work
        )
        is False
    )


def test_clearing_retry_scope_does_not_clear_concurrent_work() -> None:
    room_id = "shared-room-retry"
    first_work = uuid4()
    second_work = uuid4()
    reply_guard.note_reply(7, room_id, "A", work_id=first_work)
    reply_guard.note_reply(7, room_id, "B", work_id=second_work)

    reply_guard.clear_room(7, room_id, work_id=first_work)

    assert reply_guard.replied_recently(7, room_id, work_id=first_work) is False
    assert reply_guard.replied_recently(7, room_id, work_id=second_work) is True


def test_same_room_id_on_two_connections_has_independent_delivery_state() -> None:
    work_id = uuid4()
    room_id = "42"
    reply_guard.clear_room(7, room_id, work_id=work_id, connection_id=10)
    reply_guard.clear_room(7, room_id, work_id=work_id, connection_id=11)
    reply_guard.note_reply(
        7,
        room_id,
        "Telegram reply",
        work_id=work_id,
        connection_id=10,
    )

    assert reply_guard.replied_recently(
        7, room_id, work_id=work_id, connection_id=10
    )
    assert not reply_guard.replied_recently(
        7, room_id, work_id=work_id, connection_id=11
    )
