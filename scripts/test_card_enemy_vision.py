#!/usr/bin/env python3
"""卡面归属 / 助战 / 敌方血条 回归（使用已有实机截图）。"""

from __future__ import annotations

import sys
from pathlib import Path

_ROOT = Path(__file__).resolve().parents[1]
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))

import cv2

from core.battle.card_vision import CommandCardVision
from core.battle.enemy_vision import EnemyFieldVision
from core.navigation.actions import NavigationActions


class _Fake:
    def click_logic(self, *a, **k):
        pass


def main() -> int:
    img_path = _ROOT / "artifacts/live_test/card_sim_test/04_pre_cards.png"
    skill_path = _ROOT / "artifacts/live_test/card_sim_test/01_start.png"
    assert img_path.is_file(), f"missing fixture {img_path}"
    im = cv2.imread(str(img_path))
    skill = cv2.imread(str(skill_path)) if skill_path.is_file() else None

    nav = NavigationActions(_Fake(), settings={})
    colors = nav.classify_card_colors_hsv(im)
    assert len(colors) == 5

    # --- enemies ---
    obs = EnemyFieldVision().observe(im, max_hps=[10687, 10687, 10687])
    print("enemies", obs.alive_count, [round(e.fill_ratio, 2) for e in obs.enemies])
    assert obs.alive_count == 3, obs.alive_count
    assert all(e.fill_ratio > 0.5 for e in obs.enemies)

    # --- cards ---
    cv = CommandCardVision(capture_dir=_ROOT / "artifacts/live_test/card_faces")
    cv.set_frontline_meta(
        [
            {"collection": 418, "is_support": False},
            {"collection": 284, "is_support": True},
            {"collection": 355, "is_support": False},
        ]
    )
    if skill is not None:
        cv.capture_frontline_refs(skill, skill_phase=True)
    ids = cv.identify_hand(im, colors=colors)
    assert len(ids) == 5
    sup = [c.is_support for c in ids]
    print("support", sup)
    # 截图中 1、2 为助战 Castoria（指令卡立绘 + 助战角标）
    assert sup[1] is True and sup[2] is True, sup
    assert sup[0] is False and sup[4] is False, sup
    # 助战卡挂到 support 槽（立绘匹配，非小头像）
    assert ids[1].servant_slot == 1 and ids[2].servant_slot == 1
    print(
        "ownership",
        [(c.index, c.color, c.servant_slot, c.is_support, round(c.art_conf, 2)) for c in ids],
    )
    print("OK card-art + enemy vision")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
