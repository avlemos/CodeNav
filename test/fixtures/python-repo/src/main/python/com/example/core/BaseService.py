"""Base service module."""


class BaseService:
    """Base service with common behavior."""

    version = "1.0"

    def __init__(self, name):
        """Initialize the service."""
        self.name = name

    def get_name(self):
        """Get the service name."""
        return self.name
