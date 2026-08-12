"""关卡画像：从 quest JSON 推导关卡结构信息与主C形态偏好。

主C形态偏好（回答"单怪面要单体主C、全多怪要群体主C"）：
- 全部波次单敌 → 偏好单体（single）
- 全部波次多敌 → 偏好群体（aoe）
- 混合 → 按多敌波次占比加权
"""

from __future__ import annotations

from collections import Counter
from dataclasses import dataclass, field
from typing import Any

from core.battle.formulas import class_advantage


@dataclass
class QuestProfile:
    """关卡结构画像。"""

    quest_id: str = ""
    phase: int = 1
    # 每波敌人数量（按出场顺序）
    wave_sizes: list[int] = field(default_factory=list)
    # 每波敌人职阶分布
    wave_classes: list[Counter[str]] = field(default_factory=list)
    # 每波危险敌人（roleType=danger）数量
    danger_counts: list[int] = field(default_factory=list)
    # 全关卡最早的敌方宝具充能（chargeTurn 最小值；0 表示无宝具敌人）
    earliest_enemy_charge: int = 0
    total_enemy_hp: float = 0.0

    @property
    def total_waves(self) -> int:
        return len(self.wave_sizes)

    @property
    def single_enemy_waves(self) -> int:
        return sum(1 for n in self.wave_sizes if n <= 1)

    @property
    def multi_enemy_waves(self) -> int:
        return sum(1 for n in self.wave_sizes if n >= 2)

    @property
    def max_wave_size(self) -> int:
        return max(self.wave_sizes, default=0)

    @property
    def all_classes(self) -> Counter[str]:
        out: Counter[str] = Counter()
        for wc in self.wave_classes:
            out.update(wc)
        return out

    @property
    def carry_preference(self) -> str:
        """'single' | 'aoe' | 'mixed' —— 关卡对主C形态的偏好。"""
        if self.total_waves == 0:
            return "mixed"
        if self.multi_enemy_waves == 0:
            return "single"
        if self.single_enemy_waves == 0:
            return "aoe"
        return "mixed"

    def carry_style_weight(self, np_is_aoe: bool) -> float:
        """形态权重：按多敌波次占比在 [0.6, 1.4] 区间加权。

        全部多敌 → aoe 1.4 / single 0.6；全部单敌 → 反过来。
        """
        if self.total_waves == 0:
            return 1.0
        multi_ratio = self.multi_enemy_waves / self.total_waves
        if np_is_aoe:
            return 0.6 + 0.8 * multi_ratio
        return 0.6 + 0.8 * (1.0 - multi_ratio)

    def class_advantage_vs_quest(self, class_name: str) -> float:
        """该职阶对整关敌人的加权克制倍率（按每波平均，多怪波权重 ×2）。

        >1 表示有利，<1 表示被克制。
        """
        total = 0.0
        weight_sum = 0.0
        for wc, n in zip(self.wave_classes, self.wave_sizes):
            w = 1.0 if n <= 1 else 2.0  # 多怪波克制的边际收益更高
            if not wc:
                continue
            for cls, cnt in wc.items():
                total += class_advantage(class_name, cls) * cnt * w
                weight_sum += cnt * w
        return total / weight_sum if weight_sum else 1.0

    def summary(self) -> str:
        return (
            f"quest={self.quest_id}p{self.phase} waves={self.wave_sizes} "
            f"pref={self.carry_preference} danger={sum(self.danger_counts)} "
            f"charge<={self.earliest_enemy_charge}"
        )


def build_quest_profile(quest: dict[str, Any]) -> QuestProfile:
    """从 quest JSON（load_quest 输出）构建画像。"""
    profile = QuestProfile(quest_id=str(quest.get("quest_id", "")), phase=quest.get("phase", 1))
    charge_turns: list[int] = []
    for stage in quest.get("stages") or []:
        enemies = stage.get("enemies") or []
        wc: Counter[str] = Counter()
        danger = 0
        wave_hp = 0.0
        for e in enemies:
            cls = str(e.get("className") or "saber").lower()
            wc[cls] += 1
            if str(e.get("roleType") or "").lower() == "danger":
                danger += 1
            ct = int(e.get("chargeTurn") or 0)
            if ct > 0:
                charge_turns.append(ct)
            hp = float(e.get("hp") or 0)
            if isinstance(e.get("hp"), list):
                hp = float((e.get("hp") or [0])[0])
            wave_hp += hp
        profile.wave_sizes.append(len(enemies))
        profile.wave_classes.append(wc)
        profile.danger_counts.append(danger)
        profile.total_enemy_hp += wave_hp
    profile.earliest_enemy_charge = min(charge_turns, default=0)
    return profile
