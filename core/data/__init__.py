"""游戏数据访问：Atlas 常量、关卡敌人、从者数值。"""

from core.data.atlas import (
    AtlasClient,
    extract_enemy_summary,
    load_combat_constants_summary,
)

__all__ = [
    "AtlasClient",
    "extract_enemy_summary",
    "load_combat_constants_summary",
]
