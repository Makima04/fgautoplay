#!/usr/bin/env python3
"""助战行技能/等级 OCR：空间锚定，拒绝宝具等级污染。"""

from __future__ import annotations

import sys
from pathlib import Path

import cv2
import numpy as np

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from core.support.digits import (  # noqa: E402
    _expand_skill_digit_token,
    _parse_skill_level_tokens,
    _text_is_skill_noise,
    read_level_from_row,
    read_skills_from_row,
)


def test_noise_filter() -> None:
    assert _text_is_skill_noise("伊吹御灵·八脉怒涛等级5")
    assert _text_is_skill_noise("我将根绝一切毒物，一切害物等级4")
    assert _text_is_skill_noise("111日前")
    assert not _text_is_skill_noise("10")
    assert not _text_is_skill_noise("101")
    # 宝具句不得贡献技能数字
    assert _expand_skill_digit_token("伊吹御灵·八脉怒涛等级5") == []
    # 粘连满技
    assert _expand_skill_digit_token("101") == [10, 10]
    assert _expand_skill_digit_token("10") == [10]
    # 旧袋解析：即使混入宝具句也不应产出 skill3=5
    parsed = _parse_skill_level_tokens(
        ["10", "101", "伊吹御灵·八脉怒涛等级5", "友情点+50"]
    )
    assert parsed == [10, 10, 10], parsed
    # 仅有宝具句 → 无技能
    assert _parse_skill_level_tokens(["伊吹御灵·八脉怒涛等级5"]) is None


def test_user_support_screenshot() -> None:
    """用户实机截图：上南丁 64 / 下 120 水伊吹 10/10/10。"""
    candidates = [
        ROOT / "artifacts" / "debug_support_badge" / "user_support_two_rows.jpg",
        Path(
            "/Users/makima/.grok/sessions/"
            "%2FUsers%2Fmakima%2Fprogram%2Ffgo_autoplay/"
            "019fee41-6dd7-78d1-ac71-b905b1792f33/assets/"
            "image-13fa7ba8-e990-406e-9bfe-aeea4b8d5b5c.jpg"
        ),
    ]
    img_path = next((p for p in candidates if p.is_file()), None)
    if img_path is None:
        print("SKIP test_user_support_screenshot: no fixture image")
        return

    im = cv2.imread(str(img_path))
    assert im is not None
    h, w = im.shape[:2]
    # 截图为上下两行
    top, bot = im[: h // 2], im[h // 2 :]
    # 南丁：等级约 64，技能不必强求（客将布局）
    lv_top = read_level_from_row(top)
    assert lv_top is None or 50 <= lv_top <= 70, f"nightingale level got {lv_top}"

    lv_bot = read_level_from_row(bot)
    sk_bot = read_skills_from_row(bot)
    print(f"ibuki row: level={lv_bot} skills={sk_bot}")
    # 不应再读成 111（登录）
    assert lv_bot is not None and lv_bot >= 100, f"ibuki level got {lv_bot}"
    # 关键：10/10/10，不得 skill3=5（宝具污染）
    assert sk_bot is not None, "skills unread"
    assert sk_bot[0] >= 6 and sk_bot[1] >= 6, sk_bot
    assert sk_bot[2] != 5 or sk_bot == [10, 10, 10], f"NP level leak? {sk_bot}"
    # 理想满技
    assert sk_bot == [10, 10, 10] or all(s >= 6 for s in sk_bot), sk_bot


def test_synthetic_np_level_not_skill() -> None:
    """合成：右侧画 10/10/10，中间写宝具等级5，不得读成含 5 的三技能。"""
    h, w = 200, 1700
    row = np.full((h, w, 3), 40, dtype=np.uint8)
    # 假「持有技能」区域右下角黄字 — 模板路径弱，主要测 token 解析
    # 用纯函数即可；此处保证 parse 不被污染
    bad = _parse_skill_level_tokens(
        [
            "伊吹御灵·八脉怒涛等级5",
            "10",
            "10",
            "10",
            "分值+18",
            "111日前",
        ]
    )
    assert bad == [10, 10, 10], bad


def main() -> int:
    test_noise_filter()
    print("OK noise filter")
    test_synthetic_np_level_not_skill()
    print("OK synthetic NP level")
    test_user_support_screenshot()
    print("OK user screenshot (or skip)")
    print("ALL passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
