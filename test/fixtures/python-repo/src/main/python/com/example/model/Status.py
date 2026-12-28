"""Status enumeration."""
from enum import Enum


class Status(Enum):
    """Possible statuses."""

    ACTIVE = 1
    INACTIVE = 2
    PENDING = 3
