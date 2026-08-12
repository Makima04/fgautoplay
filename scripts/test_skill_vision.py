#!/usr/bin/env python3
"""技能栏空间锚定 / 可用性 离线测试。"""

from __future__ import annotations

import sys
from pathlib import Path

import cv2

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from core.battle.skill_vision import (  # noqa: E402
    SkillBarLocator,
    collections_from_frontline,
    detect_servant_anchors,
    is_skill_usable,
    skill_points_from_anchors,
)
from core.battle.live_policy import FrontlineServant  # noqa: E402


def _load_skill_c() -> "cv2.Mat | None":
    path = ROOT / "artifacts/live_test/skill_c_live/00_start.png"
    if not path.is_file():
        return None
    im = cv2.imread(str(path))
    if im is not None and im.shape[1] != 1920:
        im = cv2.resize(im, (1920, 1080))
    return im


def test_detect_three_anchors_sorted() -> None:
    im = _load_skill_c()
    if im is None:
        print("skip anchors: no skill_c_live fixture")
        return
    anc = detect_servant_anchors(im)
    assert len(anc) >= 3, anc
    xs = [a.x for a in anc[:3]]
    assert xs == sorted(xs), xs
    # 三槽大致分布在左中右
    assert xs[0] < 400 < xs[1] < 900 < xs[2], xs


def test_anchor_offset_near_defaults() -> None:
    im = _load_skill_c()
    if im is None:
        print("skip offset: no skill_c_live fixture")
        return
    loc = SkillBarLocator(use_anchor=True, use_icon_match=False, refine_geometry=False)
    pts = loc.refresh_layout(im)
    assert len(pts) == 9
    # 与标定点接近（参考图上 shift≈0）
    for i, (x, y) in enumerate(pts):
        fx, fy = loc.skill_points[i]
        assert abs(x - fx) < 25, (i, x, fx)
        assert abs(y - fy) < 25, (i, y, fy)


def test_locate_stays_in_slot_band() -> None:
    im = _load_skill_c()
    if im is None:
        path = ROOT / "tests/fixtures/battle_wave1.jpg"
        im = cv2.imread(str(path))
        if im is not None and im.shape[1] != 1920:
            im = cv2.resize(im, (1920, 1080))
    assert im is not None
    loc = SkillBarLocator(use_anchor=True, use_icon_match=False, refine_geometry=True)
    loc.refresh_layout(im)
    for slot in range(3):
        for si in range(3):
            hit = loc.locate(im, slot, si, check_usable=False, refresh=False)
            fx, fy = loc.default_point(slot, si)
            # 不得漂到邻从者（槽间距 ~200+）
            assert abs(hit.x - fx) < 100, (slot, si, hit, fx)
            assert hit.method in (
                "anchor_offset",
                "anchor_offset+refined",
                "fixed",
                "geometry_refined",
            ), hit.method


def test_unusable_api() -> None:
    im = _load_skill_c()
    if im is None:
        print("skip unusable: no fixture")
        return
    loc = SkillBarLocator()
    hit = loc.locate(im, 1, 2, collection=284, check_usable=True)
    assert hit.servant_slot == 1 and hit.skill_index == 2
    assert isinstance(hit.usable, bool)
    ok, _ = is_skill_usable(im, 852, 885)
    assert isinstance(ok, bool)


def test_collections_from_frontline() -> None:
    fl = [
        FrontlineServant(
            slot=0, collection=418, name="c", class_name="moonCancer", attribute="human"
        ),
        FrontlineServant(
            slot=2, collection=355, name="i", class_name="berserker", attribute="earth"
        ),
    ]
    cols = collections_from_frontline(fl)
    assert cols[0] == 418 and cols[1] is None and cols[2] == 355


def test_skill_points_from_anchors_unit() -> None:
    from core.battle.skill_vision import ServantAnchor

    anchors = [
        ServantAnchor(154, 1000, 0),
        ServantAnchor(626, 997, 1),
        ServantAnchor(1051, 959, 2),
    ]
    pts = skill_points_from_anchors(anchors)
    assert pts is not None and len(pts) == 9
    # 与 REF 对齐时 shift=0
    assert pts[0] == (111, 885)
    assert pts[4] == (720, 885)


def main() -> int:
    test_detect_three_anchors_sorted()
    test_anchor_offset_near_defaults()
    test_locate_stays_in_slot_band()
    test_unusable_api()
    test_collections_from_frontline()
    test_skill_points_from_anchors_unit()
    print("ALL skill_vision tests passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
