"""Detect layer: ROI + template probes on a 1280×720 frame."""

from fgo.detect.battle import CARD_COLOR_INDEX, CARD_COLOR_NAMES
from fgo.detect.detect import Detect, setup
from fgo.detect.screens import SCREEN_PRIORITY, Screen
from fgo.detect.template import (
    DEFAULT_THRESHOLD,
    Hit,
    Template,
    find,
    load_templates,
    match,
)

__all__ = [
    "CARD_COLOR_INDEX",
    "CARD_COLOR_NAMES",
    "DEFAULT_THRESHOLD",
    "SCREEN_PRIORITY",
    "Detect",
    "Hit",
    "Screen",
    "Template",
    "find",
    "load_templates",
    "match",
    "setup",
]
