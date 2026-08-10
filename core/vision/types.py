"""视觉层结构化输出类型 / Structured vision output types."""

from __future__ import annotations

from dataclasses import dataclass, field
from enum import Enum
from typing import Optional


class CardColor(str, Enum):
    """指令卡颜色 / Command card color."""

    BUSTER = "buster"
    ARTS = "arts"
    QUICK = "quick"
    UNKNOWN = "unknown"


class GameState(str, Enum):
    """游戏界面状态 / Detected game UI state."""

    INIT = "init"
    UNKNOWN = "unknown"
    HOME = "home"
    BATTLE_COMMAND = "battle_command"
    RESULT = "result"
    ERROR = "error"
    # 预留给后续扩展 / Reserved for future
    SUPPORT = "support"
    FORMATION = "formation"  # 队伍确认 / Formation
    AP_RECOVER = "ap_recover"


@dataclass
class MatchResult:
    """单次模板匹配结果 / One template match result."""

    name: str
    confidence: float
    location: tuple[int, int]  # top-left in image coords
    size: tuple[int, int]  # w, h
    found: bool


@dataclass
class CommandCard:
    """单张指令卡检测结果 / One command card detection result."""

    index: int  # 0-4 left to right
    color: CardColor
    color_confidence: float
    is_np: bool = False
    servant_id: Optional[str] = None
    servant_confidence: float = 0.0
    crit_stars: int = 0
    roi: tuple[int, int, int, int] | None = None  # x,y,w,h in image coords
    click_point: tuple[int, int] | None = None  # 逻辑坐标点击中心（供 click_logic）


@dataclass
class VisionFrame:
    """一帧结构化视觉输出 / One frame of structured vision output."""

    state: GameState
    state_confidence: float
    cards: list[CommandCard] = field(default_factory=list)
    matches: dict[str, MatchResult] = field(default_factory=dict)
    image_size: tuple[int, int] = (0, 0)  # w, h
