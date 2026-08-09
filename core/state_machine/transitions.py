"""状态转移表（文档 / 校验用）/ Transition table for docs and soft validation.

状态机默认在非法转移时 **仅告警仍允许**，保证视觉驱动下的灵活性。
Unexpected transitions log a warning but are still allowed by default.
"""

from __future__ import annotations

from .states import State

# 允许的转移：from → set of to
# Allowed transitions: source → destinations
ALLOWED_TRANSITIONS: dict[State, set[State]] = {
    State.INIT: {
        State.HOME,
        State.BATTLE_COMMAND,
        State.RESULT,
        State.UNKNOWN,
        State.ERROR,
    },
    State.UNKNOWN: {
        State.HOME,
        State.BATTLE_COMMAND,
        State.RESULT,
        State.ERROR,
        State.UNKNOWN,
    },
    State.HOME: {
        State.BATTLE_COMMAND,
        State.RESULT,
        State.UNKNOWN,
        State.ERROR,
        State.HOME,
    },
    State.BATTLE_COMMAND: {
        State.UNKNOWN,
        State.RESULT,
        State.HOME,
        State.ERROR,
        State.BATTLE_COMMAND,
    },
    State.RESULT: {
        State.HOME,
        State.UNKNOWN,
        State.BATTLE_COMMAND,
        State.ERROR,
        State.RESULT,
    },
    State.ERROR: {
        # ERROR 通常终止；允许回到 INIT 以便重试
        # ERROR typically stops; INIT allowed for retry
        State.INIT,
        State.ERROR,
    },
}


def validate_transition(src: State, dst: State) -> bool:
    """检查 ``src → dst`` 是否在允许表中。

    Return True if transition ``src → dst`` is listed in
    :data:`ALLOWED_TRANSITIONS`.

    Args:
        src: 源状态 / Source state.
        dst: 目标状态 / Destination state.

    Returns:
        是否允许 / Whether the transition is allowed.
    """
    if src == dst:
        return True
    allowed = ALLOWED_TRANSITIONS.get(src)
    if allowed is None:
        return False
    return dst in allowed
