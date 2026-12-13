"""A bounded event queue."""

import dataclasses
import enum

EVENT_COUNT_MAX = 64


class QueueFullError(Exception):
    """The queue holds EVENT_COUNT_MAX events already."""


class Kind(enum.Enum):
    CREATED = enum.auto()
    DELETED = enum.auto()


@dataclasses.dataclass(frozen=True)
class Event:
    kind: Kind
    value: int


class EventQueue:
    def __init__(self, limit: int) -> None:
        assert 0 < limit <= EVENT_COUNT_MAX
        self.limit = limit
        self.events: list[Event] = []

    def push(self, event: Event) -> None:
        if len(self.events) == self.limit:
            raise QueueFullError
        assert len(self.events) < self.limit
        self.events.append(event)
        assert self.events[-1] is event

    def pop(self) -> Event | None:
        if not self.events:
            return None
        count_before = len(self.events)
        assert count_before <= self.limit
        event = self.events.pop(0)
        assert len(self.events) == count_before - 1
        return event
