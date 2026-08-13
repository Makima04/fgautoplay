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
    skill_cell_features,
    skill_points_from_anchors,
)
from core.battle.live_policy import FrontlineServant  # noqa: E402
from core.navigation.skill_ui import (  # noqa: E402
    detect_skill_confirm,
    detect_skill_confirm_on_cooldown,
)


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


def _load_png(rel: str) -> "cv2.Mat | None":
    path = ROOT / rel
    if not path.is_file():
        return None
    im = cv2.imread(str(path))
    if im is not None and im.shape[1] != 1920:
        im = cv2.resize(im, (1920, 1080))
    return im


def _print_usable_table(tag: str, im) -> list[tuple[int, int, bool, str]]:
    loc = SkillBarLocator(use_icon_match=False, refine_geometry=True)
    loc.refresh_layout(im)
    rows: list[tuple[int, int, bool, str]] = []
    print(f"\n=== usable table {tag} ===")
    print(f"{'slot':>4} {'si':>2} {'xy':>13} {'use':>5}  reason")
    for slot in range(3):
        for si in range(3):
            hit = loc.locate(im, slot, si, check_usable=True, refresh=False)
            feat = skill_cell_features(im, hit.x, hit.y)
            extra = (
                f" core_val={feat.core_val:.0f} gold={feat.gold:.2f} "
                f"core_bri={feat.core_bright:.2f}"
            )
            print(
                f"{slot:4d} {si:2d} ({hit.x:4d},{hit.y:4d}) "
                f"{str(hit.usable):>5}  {hit.reason}{extra}"
            )
            rows.append((slot, si, hit.usable, hit.reason))
    return rows


def test_live_00_start_ciel_s2_on_cooldown() -> None:
    """battle_live 00_start：Ciel 中间技冷却，红本/亮技仍可用。"""
    im = _load_png("artifacts/live_test/battle_live_20260813_012604/00_start.png")
    if im is None:
        print("skip live_00_start: missing fixture")
        return
    rows = _print_usable_table("battle_live_00_start", im)
    loc = SkillBarLocator(use_icon_match=False, refine_geometry=True)
    hit = loc.locate(im, 0, 1, check_usable=True)
    assert hit.usable is False, (hit.usable, hit.reason, hit.point)
    assert "cooldown" in hit.reason or "empty" in hit.reason, hit.reason
    s0 = loc.locate(im, 0, 0, check_usable=True, refresh=False)
    s2 = loc.locate(im, 0, 2, check_usable=True, refresh=False)
    assert s0.usable or s2.usable, (s0.reason, s2.reason)
    # 伊吹左侧爆发技是亮的
    ibuki0 = loc.locate(im, 2, 0, check_usable=True, refresh=False)
    assert ibuki0.usable is True, ibuki0.reason
    # 不得把 9 格全打成不可用
    n_ok = sum(1 for _s, _i, u, _r in rows if u)
    assert n_ok >= 2, rows
    # Castoria 空第三格不可用
    empty = loc.locate(im, 1, 2, check_usable=True, refresh=False)
    assert empty.usable is False, empty.reason


def test_t07_ready_skills_not_false_cd() -> None:
    """t07：Ciel S2（中间亮技）必须可用，不要把就绪技打成 CD。"""
    im = _load_png("artifacts/live_test/battle_diag_20260813_0002/shots/t07.png")
    if im is None:
        print("skip t07: missing fixture")
        return
    rows = _print_usable_table("t07", im)
    loc = SkillBarLocator(use_icon_match=False, refine_geometry=True)
    ciel1 = loc.locate(im, 0, 1, check_usable=True)
    assert ciel1.usable is True, ciel1.reason
    ciel2 = loc.locate(im, 0, 2, check_usable=True, refresh=False)
    assert ciel2.usable is True, ciel2.reason
    n_ok = sum(1 for _s, _i, u, _r in rows if u)
    assert n_ok >= 3, rows


def test_skill_c_live_opening_usable() -> None:
    """开局技能可用，空槽不可用。"""
    im = _load_skill_c()
    if im is None:
        print("skip skill_c_live usable: no fixture")
        return
    rows = _print_usable_table("skill_c_live", im)
    loc = SkillBarLocator(use_icon_match=False, refine_geometry=True)
    loc.refresh_layout(im)
    for slot, n_skills in ((0, 3), (1, 2), (2, 3)):
        for si in range(n_skills):
            hit = loc.locate(im, slot, si, check_usable=True, refresh=False)
            assert hit.usable is True, (slot, si, hit.reason)
    empty = loc.locate(im, 1, 2, check_usable=True, refresh=False)
    assert empty.usable is False, empty.reason
    n_ok = sum(1 for _s, _i, u, _r in rows if u)
    assert n_ok == 8, rows


def test_cooldown_confirm_detect() -> None:
    """t04 灰决定：旧 detect_skill_confirm=False，冷却检测=True。"""
    t04 = _load_png("artifacts/live_test/battle_live_20260813_012604/shots/t04.png")
    bright = _load_png("artifacts/live_test/20260810_2343/s3_skill2_confirm_dialog.png")
    idle = _load_skill_c()
    if t04 is None:
        print("skip cooldown confirm: missing t04")
        return
    assert detect_skill_confirm(t04) is False
    assert detect_skill_confirm_on_cooldown(t04) is True
    if bright is not None:
        assert detect_skill_confirm(bright) is True
        assert detect_skill_confirm_on_cooldown(bright) is False
    if idle is not None:
        assert detect_skill_confirm(idle) is False
        assert detect_skill_confirm_on_cooldown(idle) is False


def test_result_frame_geometry_not_fail_open() -> None:
    """结算/加载帧 geometry_refined conf=0 不得 usable=True。"""
    im = _load_png("artifacts/live_test/battle_live_20260813_080749/shots/t08.png")
    if im is None:
        print("skip t08 geometry fail-open: missing fixture")
        return
    loc = SkillBarLocator(use_icon_match=False, refine_geometry=True)
    loc.refresh_layout(im)
    for slot in range(3):
        for si in range(3):
            hit = loc.locate(im, slot, si, check_usable=True, refresh=False)
            if "geometry" in (hit.method or "") and hit.conf < 0.3:
                assert hit.usable is False, (slot, si, hit.method, hit.reason)


def test_skip_unusable_drops_cd_from_plan() -> None:
    """locate_plan / skip_unusable 吃到 usable=False 会丢掉 CD 技。"""
    im = _load_png("artifacts/live_test/battle_live_20260813_012604/00_start.png")
    if im is None:
        print("skip locate_plan cd: missing fixture")
        return
    loc = SkillBarLocator(use_icon_match=False, refine_geometry=True)
    kept = loc.locate_plan(im, [(0, 1), (0, 2), (2, 0)], skip_unusable=True)
    slots = [(h.servant_slot, h.skill_index) for h in kept]
    assert (0, 1) not in slots, slots
    assert any(s in slots for s in ((0, 2), (2, 0))), slots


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
    test_live_00_start_ciel_s2_on_cooldown()
    test_t07_ready_skills_not_false_cd()
    test_skill_c_live_opening_usable()
    test_cooldown_confirm_detect()
    test_result_frame_geometry_not_fail_open()
    test_skip_unusable_drops_cd_from_plan()
    print("ALL skill_vision tests passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
