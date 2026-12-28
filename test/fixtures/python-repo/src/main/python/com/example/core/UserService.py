"""User service module."""
from com.example.core.BaseService import BaseService


class UserService(BaseService):
    """Service for managing users."""

    def __init__(self, name):
        """Initialize the user service."""
        super().__init__(name)

    def create_user(self, email):
        """Create a new user."""
        base = BaseService(self.get_name())
        return {"email": email, "base": base}

    class Address:
        """Nested address class."""

        def __init__(self, city):
            self.city = city
