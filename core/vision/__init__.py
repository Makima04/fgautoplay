"""视觉层：模板匹配、状态与指令卡识别。

Vision layer: template matching, state detection, and command card recognition.
"""

from core.vision.card_detector import CardDetector
from core.vision.engine import VisionEngine
from core.vision.matcher import TemplateMatcher
from core.vision.screen_classifier import (
    ScreenClassifier,
    ScreenObservation,
    ScreenState,
    classify_screen,
)
from core.vision.state_detector import StateDetector
from core.vision.types import (
    CardColor,
    CommandCard,
    GameState,
    MatchResult,
    VisionFrame,
)

__all__ = [
    "CardColor",
    "CardDetector",
    "CommandCard",
    "GameState",
    "MatchResult",
    "ScreenClassifier",
    "ScreenObservation",
    "ScreenState",
    "StateDetector",
    "TemplateMatcher",
    "VisionEngine",
    "VisionFrame",
    "classify_screen",
]
