#!/usr/bin/env python3
"""卡面归属 / 助战 / 敌方血条 回归（使用已有实机截图）。"""

from __future__ import annotations

import sys
from pathlib import Path

_ROOT = Path(__file__).resolve().parents[1]
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))

import cv2

import numpy as np

from core.battle.card_vision import CommandCardVision
from core.battle.enemy_vision import EnemyFieldVision, _sanitize_remain
from core.navigation.actions import NavigationActions
from core.vision.types import CardColor

# 切片函数在 scripts/（非包），按文件加载
import importlib.util

_fetch_spec = importlib.util.spec_from_file_location(
    "fetch_all_command_card_faces",
    _ROOT / "scripts" / "fetch_all_command_card_faces.py",
)
_fetch_mod = importlib.util.module_from_spec(_fetch_spec)
assert _fetch_spec.loader is not None
_fetch_spec.loader.exec_module(_fetch_mod)
split_card_stack = _fetch_mod.split_card_stack
composite_to_bgr = _fetch_mod.composite_to_bgr


def test_sanitize_remain() -> None:
    """Valid story remain is 1–3; 4–9 and bar contradictions are discarded."""
    assert _sanitize_remain(7, 0) is None
    assert _sanitize_remain(9, 3) is None
    assert _sanitize_remain(4, 1) is None
    assert _sanitize_remain(2, 0) == 2
    assert _sanitize_remain(3, 3) == 3
    assert _sanitize_remain(2, 3) is None
    assert _sanitize_remain(1, 1) == 1
    assert _sanitize_remain(None, 2) is None
    print("OK sanitize remain")


def test_split_card_stack() -> None:
    """假堆叠图按 47px 切开，片数/高度正确；alpha 合成深色底。"""
    slice_px = 47
    n = 4
    w = 80
    stack = np.zeros((slice_px * n, w, 3), dtype=np.uint8)
    colors = [(20, 40, 200), (40, 180, 30), (200, 20, 20), (10, 10, 10)]
    for i, col in enumerate(colors):
        stack[i * slice_px : (i + 1) * slice_px] = col
    faces = split_card_stack(stack, slice_px=slice_px)
    assert len(faces) == n, len(faces)
    for i, face in enumerate(faces):
        assert face.shape == (slice_px, w, 3), (i, face.shape)
        assert int(face[0, 0, 0]) == colors[i][0], (i, face[0, 0])

    # 余数不足一片则丢弃
    leftover = np.vstack([stack, np.full((20, w, 3), 255, dtype=np.uint8)])
    faces_l = split_card_stack(leftover, slice_px=slice_px)
    assert len(faces_l) == n, len(faces_l)

    # BGRA：透明区合成深色底，不是绿边
    bgra = np.zeros((slice_px * 2, 60, 4), dtype=np.uint8)
    bgra[0:slice_px, :, :3] = (0, 255, 0)
    bgra[0:slice_px, :, 3] = 255
    bgra[slice_px:, :, :3] = (255, 0, 0)
    bgra[slice_px:, :, 3] = 0  # 全透明
    faces_a = split_card_stack(bgra, slice_px=slice_px)
    assert len(faces_a) == 2
    assert faces_a[0].shape[2] == 3
    assert tuple(int(x) for x in faces_a[0][0, 0]) == (0, 255, 0)
    # 透明片 → 深色底（~30），绝不是源里的纯绿
    pix = faces_a[1][0, 0]
    assert int(pix[1]) < 80, pix
    assert max(int(x) for x in pix) < 80, pix
    composed = composite_to_bgr(bgra[slice_px:])
    assert composed.shape[2] == 3
    print("OK split_card_stack")


def test_frontline_face_priors_load() -> None:
    """任意 collection 只要 all/ 有 card_face_fgopy_* 就能加载；三人 live 仍在。"""
    vision = CommandCardVision()
    vision.set_frontline_meta(
        [
            {"collection": 418, "is_support": False},
            {"collection": 284, "is_support": False},
            {"collection": 355, "is_support": True},
        ]
    )
    assert len(vision.refs) == 3
    for ref in vision.refs:
        assert ref.face_samples, f"empty face_samples col={ref.collection}"
    # live 优先：三人首张应是实机 FACE（~100 高），不是 47px FGO-py 片
    for ref in vision.refs:
        h0 = int(ref.face_samples[0].shape[0])
        assert h0 >= 80, (ref.collection, ref.face_samples[0].shape)
        assert len(ref.face_samples) <= 8, (ref.collection, len(ref.face_samples))

    # 非三人：阿尔托莉雅 Saber #2 / 玛修 #1
    other = CommandCardVision()
    other.set_frontline_meta(
        [
            {"collection": 2},
            {"collection": 1},
            {"collection": 99999},
        ]
    )
    assert other.refs[0].face_samples, "collection 2 should load card_face_fgopy_*"
    assert other.refs[1].face_samples, "collection 1 should load card_face_fgopy_*"
    # 不存在的 collection 不崩，样本为空
    assert other.refs[2].collection == 99999
    assert other.refs[2].face_samples == []
    assert other.refs[2].strip_samples == []
    # Atlas 菜单头不得进 face_samples（#2 只有 47px 切片）
    for samp in other.refs[0].face_samples:
        assert samp.shape[0] == 47, samp.shape
    print(
        "OK prior load",
        [(r.collection, len(r.face_samples), len(r.strip_samples)) for r in vision.refs],
        "other",
        [(r.collection, len(r.face_samples)) for r in other.refs],
    )


def test_identify_live_frames_no_regression() -> None:
    """t10 / 04_pre_cards / 02_card_loop 三人归属不得回退。"""
    nav = NavigationActions(_Fake(), settings={})
    meta = [
        {"collection": 418, "is_support": False},
        {"collection": 284, "is_support": False},
        {"collection": 355, "is_support": True},
    ]
    cases = [
        (
            _ROOT / "artifacts/live_test/card_sim_test/04_pre_cards.png",
            [0, 2, 2, 0, 0],
            [False, True, True, False, False],
        ),
        (
            _ROOT / "artifacts/live_test/battle_diag_20260813_0002/shots/t10.png",
            [2, 0, 2, 0, 0],
            [True, False, True, False, False],
        ),
        (
            _ROOT / "artifacts/live_test/two_quest_run/shots/02_card_loop.png",
            [1, 1, 0, 2, 1],
            [False, False, False, True, False],
        ),
    ]
    for path, expect_slots, expect_sup in cases:
        assert path.is_file(), path
        im = cv2.imread(str(path))
        assert im is not None, path
        vision = CommandCardVision()
        vision.set_frontline_meta(meta)
        colors = nav.classify_card_colors_hsv(im)
        ids = vision.identify_hand(im, colors=colors, save_crops=False)
        slots = [c.servant_slot for c in ids]
        sup = [c.is_support for c in ids]
        print(path.name, slots, sup)
        assert slots == expect_slots, (path.name, slots, expect_slots)
        assert sup == expect_sup, (path.name, sup, expect_sup)
        for c in ids:
            assert "card_art_weak" not in (c.reason or ""), c.reason
    print("OK live-frame identify (t10 / 04 / loop)")


def test_four_castoria_cluster_not_unknown() -> None:
    """第一手 4 张 Castoria：卡0=助战伊吹 slot2，卡1–4 同一非助战槽，不得整簇 unknown。"""
    path = _ROOT / "artifacts/live_test/battle_live_20260813_080040/00_start.png"
    if not path.is_file():
        path = _ROOT / "artifacts/live_test/battle_live_20260813_075221/shots/t01.png"
    if not path.is_file():
        print("skip four-castoria cluster (missing fixture)")
        return
    im = cv2.imread(str(path))
    assert im is not None, path
    nav = NavigationActions(_Fake(), settings={})
    vision = CommandCardVision()
    vision.set_frontline_meta(
        [
            {"collection": 418, "is_support": False},
            {"collection": 284, "is_support": False},
            {"collection": 355, "is_support": True},
        ]
    )
    colors = nav.classify_card_colors_hsv(im)
    ids = vision.identify_hand(im, colors=colors, save_crops=False)
    assert len(ids) == 5, ids
    print(
        "four-castoria",
        [(c.index, c.servant_slot, c.is_support, round(c.art_conf, 2), c.reason) for c in ids],
    )
    assert ids[0].servant_slot == 2, ids[0]
    assert ids[0].is_support is True, ids[0]
    rest = ids[1:]
    assert all(c.servant_slot is not None for c in rest), rest
    assert all("unknown_low_conf" not in (c.reason or "") for c in rest), rest
    slots = {c.servant_slot for c in rest}
    assert len(slots) == 1, slots
    assert 1 in slots, slots
    assert all(c.is_support is False for c in rest), rest
    print("OK four-castoria cluster")


class _Fake:
    def click_logic(self, *a, **k):
        pass


def main() -> int:
    test_sanitize_remain()
    test_split_card_stack()
    test_frontline_face_priors_load()
    test_identify_live_frames_no_regression()
    test_four_castoria_cluster_not_unknown()
    img_path = _ROOT / "artifacts/live_test/card_sim_test/04_pre_cards.png"
    skill_path = _ROOT / "artifacts/live_test/card_sim_test/01_start.png"
    assert img_path.is_file(), f"missing fixture {img_path}"
    im = cv2.imread(str(img_path))
    skill = cv2.imread(str(skill_path)) if skill_path.is_file() else None

    # --- templates ---
    for name in ("buster", "arts", "quick"):
        p = _ROOT / f"assets/templates/cards/{name}.png"
        assert p.is_file(), f"missing template {p}"
        tmpl = cv2.imread(str(p))
        assert tmpl is not None and tmpl.size > 0, name
    print("OK card color templates")

    nav = NavigationActions(_Fake(), settings={})
    colors = nav.classify_card_colors_hsv(im)
    assert len(colors) == 5
    col_names = [c.value if hasattr(c, "value") else str(c) for c, _ in colors]
    print("colors", [(n, round(cf, 2)) for n, cf in zip(col_names, [c[1] for c in colors])])
    # 04_pre_cards 真实 B/Q/B/B/Q；图标 TM 后不得整手同一色
    assert len(set(col_names)) >= 2, col_names
    assert col_names == ["buster", "quick", "buster", "buster", "quick"], col_names

    if skill is not None:
        skill_cols = nav.classify_card_colors_hsv(skill)
        assert all(c[0] == CardColor.UNKNOWN for c in skill_cols), skill_cols
        print("OK skill-phase colors all UNKNOWN")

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
            {"collection": 284, "is_support": False},
            {"collection": 355, "is_support": True},
        ]
    )
    if skill is not None:
        cv.capture_frontline_refs(skill, skill_phase=True)
    ids = cv.identify_hand(im, colors=colors)
    assert len(ids) == 5
    sup = [c.is_support for c in ids]
    print("support", sup)
    # 04_pre_cards：0/3/4 Ciel，1/2 助战水伊吹（不是 Castoria）
    assert sup[1] is True and sup[2] is True, sup
    assert sup[0] is False and sup[4] is False, sup
    assert not all(c.is_support for c in ids)
    for c in ids:
        assert "card_art_weak" not in (c.reason or ""), c.reason
    assert ids[0].servant_slot == 0, ids[0]
    assert ids[1].servant_slot == 2, ids[1]
    assert ids[2].servant_slot == 2, ids[2]
    assert ids[3].servant_slot == 0, ids[3]
    assert ids[4].servant_slot == 0, ids[4]
    print(
        "ownership",
        [(c.index, c.color, c.servant_slot, c.is_support, round(c.art_conf, 2), c.reason) for c in ids],
    )

    # 低分构造：无 refs / 无样本 → slot=None，禁止 card_art_weak
    cv_low = CommandCardVision()
    blank = np.zeros((1080, 1920, 3), dtype=np.uint8)
    rng = np.random.default_rng(0)
    for i in range(5):
        x, y, w, h = 114 + 386 * i, 646, 162, 100
        blank[y : y + h, x : x + w] = rng.integers(0, 255, (h, w, 3), dtype=np.uint8)
    low_ids = cv_low.identify_hand(
        blank, colors=[(CardColor.BUSTER, 0.9)] * 5, save_crops=False
    )
    print(
        "low-conf",
        [(c.index, c.servant_slot, c.reason) for c in low_ids] if low_ids else "degenerate-empty",
    )
    if low_ids:
        assert all(c.servant_slot is None for c in low_ids), low_ids
        assert all("card_art_weak" not in (c.reason or "") for c in low_ids)
        assert any("unknown_low_conf" in (c.reason or "") for c in low_ids)
    print("OK card-face + enemy vision")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
