"""状态枚举与状态处理器基类 / State enum and handler ABC.

状态机使用显式 ``State`` 枚举驱动流转。视觉层若提供 ``GameState``，
通过 :func:`state_from_vision` 将识别结果映射到本模块的 ``State``。
"""

from __future__ import annotations

from abc import ABC, abstractmethod
from enum import Enum
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from .context import StateContext


class State(str, Enum):
    """有限状态机状态 / Explicit FSM states.

    字符串值与视觉层常见状态名对齐，便于 ``State(vision_value)`` 直接转换。
    String values align with typical vision GameState names for easy mapping.
    """

    INIT = "init"
    UNKNOWN = "unknown"
    HOME = "home"
    BATTLE_COMMAND = "battle_command"
    RESULT = "result"
    ERROR = "error"


# 视觉层可能使用的别名 → 本机 State
# Aliases that vision GameState might emit → our State
_VISION_STATE_ALIASES: dict[str, State] = {
    "init": State.INIT,
    "unknown": State.UNKNOWN,
    "home": State.HOME,
    "main": State.HOME,
    "lobby": State.HOME,
    "battle_command": State.BATTLE_COMMAND,
    "battle": State.BATTLE_COMMAND,
    "battle_cmd": State.BATTLE_COMMAND,
    "command": State.BATTLE_COMMAND,
    "command_card": State.BATTLE_COMMAND,
    "result": State.RESULT,
    "results": State.RESULT,
    "result_screen": State.RESULT,
    "error": State.ERROR,
}


def state_from_vision(value: Any) -> State:
    """将视觉层状态值映射为 ``State``。

    Map a vision-layer state (enum / str / None) to :class:`State`.

    Args:
        value: ``VisionFrame.state``、枚举、字符串或 ``None``。
            VisionFrame.state, enum, string, or None.

    Returns:
        对应的 :class:`State`；无法识别时返回 :attr:`State.UNKNOWN`。
        Matching State, or UNKNOWN when unrecognized.
    """
    if value is None:
        return State.UNKNOWN

    # Enum-like: prefer .value
    raw = getattr(value, "value", value)
    key = str(raw).strip().lower()

    # Direct State match
    try:
        return State(key)
    except ValueError:
        pass

    return _VISION_STATE_ALIASES.get(key, State.UNKNOWN)


class StateHandler(ABC):
    """单个状态的进入 / 更新 / 退出钩子。

    Per-state lifecycle hooks. ``update`` 返回下一状态或 ``None`` 表示保持。
    """

    #: 本处理器绑定的状态 / Bound state for this handler
    name: State

    def on_enter(self, ctx: StateContext) -> None:
        """进入该状态时调用 / Called when entering this state."""

    @abstractmethod
    def update(self, ctx: StateContext) -> State | None:
        """单次 tick 更新。

        One tick of state logic.

        Returns:
            下一状态，或 ``None`` 表示继续停留在当前状态。
            Next state, or None to remain in the current state.
        """

    def on_exit(self, ctx: StateContext) -> None:
        """离开该状态时调用 / Called when leaving this state."""
