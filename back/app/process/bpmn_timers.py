"""ISO 8601 literals used by BPMN timer event definitions."""

from __future__ import annotations

from calendar import monthrange
from datetime import datetime, timedelta
import re

from pydantic import AwareDatetime, BaseModel

_NUMBER = r"[0-9]+(?:[.,][0-9]{1,6})?"
_DURATION = re.compile(
    rf"P(?:(?P<weeks>{_NUMBER})W|(?:(?P<years>[0-9]+)Y)?(?:(?P<months>[0-9]+)M)?"
    rf"(?:(?P<days>{_NUMBER})D)?(?:T(?:(?P<hours>{_NUMBER})H)?(?:(?P<minutes>{_NUMBER})M)?"
    rf"(?:(?P<seconds>{_NUMBER})S)?)?)"
)
_REPEATS = re.compile(r"R([0-9]*)")
_SECONDS_PER_UNIT = {"weeks": 604800, "days": 86400, "hours": 3600, "minutes": 60, "seconds": 1}


class Duration(BaseModel, frozen=True):
    months: int = 0
    elapsed: timedelta = timedelta()

    def at(self, anchor: datetime, index: int) -> datetime:
        """Keep the anchor's day where possible, including after a short month."""
        if self.months:
            year, month = divmod(anchor.year * 12 + anchor.month - 1 + self.months * index, 12)
            anchor = anchor.replace(year=year, month=month + 1, day=min(anchor.day, monthrange(year, month + 1)[1]))
        return anchor + self.elapsed * index


def parse_duration(text: str) -> Duration:
    match = _DURATION.fullmatch(text)
    if match is None or not any(match.groups()) or text.endswith("T"):
        raise ValueError("Expected an ISO 8601 timer duration")
    components = [(key, value) for key, value in match.groupdict().items() if value is not None]
    parts: dict[str, int] = {}
    microseconds = 0
    for index, (key, value) in enumerate(components):
        whole, separator, fraction = value.replace(",", ".").partition(".")
        parts[key] = int(whole)
        if separator:
            if index != len(components) - 1:
                raise ValueError("Only the smallest duration component can have a fraction")
            microseconds = int(fraction.ljust(6, "0")) * _SECONDS_PER_UNIT[key]
    years = parts.pop("years", 0)
    months = parts.pop("months", 0)
    try:
        elapsed = timedelta(microseconds=microseconds, **parts)
    except OverflowError as error:
        raise ValueError("The timer duration exceeds the supported calendar range") from error
    if years * 12 + months > 119_988:
        raise ValueError("The timer duration exceeds the supported calendar range")
    return Duration(months=years * 12 + months, elapsed=elapsed)


def parse_timer_date(text: str) -> datetime:
    value = datetime.fromisoformat(text)
    if value.tzinfo is None:
        raise ValueError("A BPMN timer date needs a time zone")
    return value


class TimerCycleCursor(BaseModel, frozen=True):
    anchor: AwareDatetime
    duration: Duration
    index: int
    stop: int | None = None

    def due(self, index: int | None = None) -> datetime | None:
        index = self.index if index is None else index
        if self.stop is not None and index >= self.stop:
            return None
        try:
            return self.duration.at(self.anchor, index)
        except (ValueError, OverflowError):
            return None

    def next(self) -> TimerCycleCursor | None:
        next_cursor = self.model_copy(update={"index": self.index + 1})
        return next_cursor if next_cursor.due() is not None else None

    def first_at_or_after(self, at: datetime) -> TimerCycleCursor | None:
        """Skip occurrences before activation, including ancient open schedules."""
        low = self.index

        def before(index: int) -> bool:
            value = self.due(index)
            return value < at if value is not None else index < 0

        if not before(low):
            return self if self.due() is not None else None
        if self.stop is not None:
            high = self.stop
        else:
            step = 1
            while before(low + step):
                step *= 2
            high = low + step
        while low + 1 < high:
            middle = (low + high) // 2
            if before(middle):
                low = middle
            else:
                high = middle
        found = self.model_copy(update={"index": high})
        return found if found.due() is not None else None


class TimerCycle(BaseModel, frozen=True):
    repetitions: int | None
    duration: Duration
    start: AwareDatetime | None = None
    end: AwareDatetime | None = None

    def activate(self, admitted: datetime) -> TimerCycleCursor | None:
        if self.repetitions == 0:
            return None
        if self.end is not None:
            # End-anchored intervals run backward from the last occurrence.
            earliest = 1 - self.repetitions if self.repetitions is not None else -1
            cursor = TimerCycleCursor(anchor=self.end, duration=self.duration, index=earliest, stop=1)
            if self.repetitions is None:
                while (due := cursor.due()) is not None and due > admitted:
                    cursor = cursor.model_copy(update={"index": cursor.index * 2})
            return cursor.first_at_or_after(admitted)
        first = 0 if self.start is not None else 1
        stop = first + self.repetitions if self.repetitions is not None else None
        cursor = TimerCycleCursor(anchor=self.start or admitted, duration=self.duration, index=first, stop=stop)
        return cursor.first_at_or_after(admitted)


def parse_cycle(text: str) -> TimerCycle:
    parts = text.split("/")
    if len(parts) not in (2, 3) or (count := _REPEATS.fullmatch(parts[0])) is None:
        raise ValueError("Expected an ISO 8601 timer cycle")
    repetitions = int(count[1]) if count[1] else None
    start = end = None
    if len(parts) == 2:
        duration = parse_duration(parts[1])
    elif parts[1].startswith("P"):
        duration = parse_duration(parts[1])
        end = parse_timer_date(parts[2])
    else:
        start = parse_timer_date(parts[1])
        duration = (parse_duration(parts[2]) if parts[2].startswith("P")
                    else Duration(elapsed=parse_timer_date(parts[2]) - start))
    if not duration.months and duration.elapsed <= timedelta():
        raise ValueError("A BPMN timer cycle requires a positive duration")
    return TimerCycle(repetitions=repetitions, duration=duration, start=start, end=end)
