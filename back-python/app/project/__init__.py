"""Project task integration with the native domain."""

from .events import register_events
from .models import ProjectTask as ProjectTask

register_events()
