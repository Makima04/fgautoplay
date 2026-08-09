"""状态机：界面状态检测与流转 / State machine package.

公开 API::

    from core.state_machine import (
        StateMachine,
        StateContext,
        State,
        StateHandler,
        build_default_handlers,
    )
"""

from .context import StateContext
from .handlers import build_default_handlers
from .machine import StateMachine, create_machine
from .states import State, StateHandler, state_from_vision
from .transitions import ALLOWED_TRANSITIONS, validate_transition

__all__ = [
    "ALLOWED_TRANSITIONS",
    "State",
    "StateContext",
    "StateHandler",
    "StateMachine",
    "build_default_handlers",
    "create_machine",
    "state_from_vision",
    "validate_transition",
]
