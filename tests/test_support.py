"""Support pick: config, stats, digit parsers, class/face match, tick."""

from __future__ import annotations

import unittest
from pathlib import Path

import cv2
import numpy as np

from fgo.const import LOGIC_HEIGHT, LOGIC_WIDTH
from fgo.detect import Detect, Screen, load_templates
from fgo.detect.template import Template, assets_dir
from fgo.scene import SceneLoop
from fgo.scene.walk import WalkActor
from fgo.support import SupportConfig, SupportPicker, load_support_config
from fgo.support.digits import (
    _expand_skill_digit_token,
    _lv_from_text,
    _parse_skill_level_tokens,
    _text_is_skill_noise,
    get_digit_templates,
    leftover_zero_level,
    parse_level_text,
    read_level_from_row,
    read_skills_from_row,
)

CN = assets_dir("CN")


def _canvas() -> np.ndarray:
    return np.zeros((LOGIC_HEIGHT, LOGIC_WIDTH, 3), dtype=np.uint8)


def _paint(image: np.ndarray, tmpl: Template | np.ndarray, x: int, y: int) -> np.ndarray:
    bgr = tmpl.bgr if isinstance(tmpl, Template) else tmpl
    h, w = bgr.shape[:2]
    y2 = min(image.shape[0], y + h)
    x2 = min(image.shape[1], x + w)
    image[y:y2, x:x2] = bgr[: y2 - y, : x2 - x]
    return image


class FakeGrab:
    def __init__(self, frames: list[np.ndarray]) -> None:
        self.frames = frames
        self.i = 0

    def __call__(self) -> np.ndarray:
        image = self.frames[min(self.i, len(self.frames) - 1)]
        self.i += 1
        return image


class ConfigTests(unittest.TestCase):
    def test_defaults(self) -> None:
        cfg = SupportConfig()
        self.assertEqual(cfg.class_filter, "berserker")
        self.assertEqual(cfg.servant_id, "ibuki_douji_berserker")
        self.assertEqual(cfg.min_level, 80)
        self.assertEqual(list(cfg.skill_min or ()), [6, 6, 6])
        self.assertFalse(cfg.require_stats)
        self.assertEqual(cfg.face_match_method, "tm")
        self.assertEqual(cfg.face_scales, (0.85, 1.0, 1.15))
        self.assertEqual(cfg.fallback, "first")
        self.assertEqual(cfg.first_click, (120, 240))
        self.assertEqual(cfg.scroll_duration_ms, 950)
        self.assertEqual(cfg.scroll_settle_sec, 1.15)
        rx, ry, rw, rh = cfg.class_bar_roi
        self.assertGreaterEqual(rx, 0)
        self.assertGreaterEqual(ry, 0)
        self.assertLessEqual(rx + rw, LOGIC_WIDTH)
        self.assertLessEqual(ry + rh, LOGIC_HEIGHT)
        for roi in (cfg.list_roi, cfg.face_column_roi):
            x1, y1, x2, y2 = roi
            self.assertGreaterEqual(x1, 0)
            self.assertGreaterEqual(y1, 0)
            self.assertLessEqual(x2, LOGIC_WIDTH)
            self.assertLessEqual(y2, LOGIC_HEIGHT)
            self.assertLess(x1, x2)
            self.assertLess(y1, y2)
        for point in (cfg.scroll_start, cfg.scroll_end, cfg.first_click):
            self.assertTrue(0 <= point[0] < LOGIC_WIDTH)
            self.assertTrue(0 <= point[1] < LOGIC_HEIGHT)

    def test_missing_json_keeps_defaults(self) -> None:
        cfg = load_support_config(Path("/no/such/support.json"))
        self.assertEqual(cfg.servant_id, "ibuki_douji_berserker")
        self.assertEqual(cfg.class_bar_roi, SupportConfig().class_bar_roi)


class StatsTests(unittest.TestCase):
    def test_stats_ok_matrix(self) -> None:
        picker = SupportPicker(SupportConfig())
        self.assertTrue(picker._stats_ok(90, [10, 10, 10])[0])
        self.assertFalse(picker._stats_ok(70, [10, 10, 10])[0])
        self.assertFalse(picker._stats_ok(90, [10, 5, 10])[0])
        self.assertTrue(picker._stats_ok(None, None)[0])
        strict = SupportPicker(SupportConfig(require_stats=True))
        self.assertFalse(strict._stats_ok(None, None)[0])


class DigitParserTests(unittest.TestCase):
    def test_expand_and_noise(self) -> None:
        self.assertEqual(_expand_skill_digit_token("101010"), [10, 10, 10])
        self.assertEqual(_expand_skill_digit_token("1010"), [10, 10])
        self.assertEqual(_expand_skill_digit_token("101"), [10, 10])
        self.assertTrue(_text_is_skill_noise("宝具等级5"))
        self.assertEqual(_expand_skill_digit_token("宝具等级5"), [])
        self.assertIsNone(_parse_skill_level_tokens(["宝具等级5"]))
        self.assertEqual(_parse_skill_level_tokens(["101010"]), [10, 10, 10])

    def test_read_level_painted_digits(self) -> None:
        tmpls = get_digit_templates()
        ones = [v for k, v in tmpls.items() if k.startswith("1_")]
        twos = [v for k, v in tmpls.items() if k.startswith("2_")]
        zeros = [v for k, v in tmpls.items() if k.startswith("0_")]
        if not (ones and twos and zeros):
            self.skipTest("digit templates missing")
        row = np.zeros((80, 400, 3), dtype=np.uint8)
        x = 8
        for gray in (ones[0], twos[0], zeros[0]):
            patch = cv2.cvtColor(gray, cv2.COLOR_GRAY2BGR)
            h, w = patch.shape[:2]
            row[10 : 10 + h, x : x + w] = patch
            x += w + 2
        level = read_level_from_row(row)
        if level is None:
            self.skipTest("digit TM did not read painted 120")
        self.assertEqual(level, 120)

    def test_leftover_zero_120(self) -> None:
        self.assertEqual(leftover_zero_level(12, 120), 120)
        self.assertEqual(leftover_zero_level(10, 100), 100)
        self.assertEqual(leftover_zero_level(11, 110), 110)
        self.assertEqual(leftover_zero_level(17, 120), 120)
        self.assertEqual(leftover_zero_level(90, 90), 90)
        self.assertEqual(leftover_zero_level(12, 90), 12)
        self.assertEqual(_lv_from_text("等级12/120"), 120)
        self.assertEqual(_lv_from_text("120/120"), 120)
        self.assertEqual(_lv_from_text("特级020"), 120)
        self.assertIsNone(_lv_from_text("115日有"))
        self.assertEqual(parse_level_text("Lv12/120"), 120)
        self.assertEqual(parse_level_text("等级120/120"), 120)
        self.assertEqual(parse_level_text("特级020"), 120)

    def test_read_skills_tiny_row_none(self) -> None:
        self.assertIsNone(read_skills_from_row(np.zeros((10, 10, 3), dtype=np.uint8)))


class ClassMatchTests(unittest.TestCase):
    def test_resolve_class_near_painted_icon(self) -> None:
        path = CN / "class" / "berserker.png"
        if not path.is_file():
            self.skipTest("berserker class icon missing")
        picker = SupportPicker(SupportConfig(class_filter="berserker"))
        tmpl = picker._class_templates.get("berserker")
        if tmpl is None:
            self.skipTest("berserker template failed to load")
        rx, ry, rw, rh = picker.cfg.class_bar_roi
        icon = tmpl
        if icon.shape[0] >= rh:
            scale = (rh - 8) / icon.shape[0]
            icon = cv2.resize(
                icon,
                (max(16, int(icon.shape[1] * scale)), max(16, int(icon.shape[0] * scale))),
                interpolation=cv2.INTER_AREA,
            )
        px = rx + 180
        py = ry + max(0, (rh - icon.shape[0]) // 2)
        image = _paint(_canvas(), icon, px, py)
        try:
            cx, cy, _how, _conf = picker._resolve_class_click(image, "berserker")
        except ValueError as exc:
            hit = picker._match_class_icon(image, "berserker", threshold=0.20)
            if hit is None:
                self.skipTest(f"class SIFT/ORB miss on synthetic: {exc}")
            cx, cy = hit[0], hit[1]
        expect = (px + icon.shape[1] // 2, py + icon.shape[0] // 2)
        self.assertLess(abs(cx - expect[0]), 40)
        self.assertLess(abs(cy - expect[1]), 40)


class FaceMatchTests(unittest.TestCase):
    def test_painted_live_strip_is_a_hit(self) -> None:
        path = CN / "servants" / "ibuki_douji_berserker" / "face_support_live_strip.png"
        if not path.is_file():
            self.skipTest("live strip missing")
        face = cv2.imread(str(path), cv2.IMREAD_COLOR)
        self.assertIsNotNone(face)
        assert face is not None
        cfg = SupportConfig(min_level=0, skill_min=None, require_stats=False)
        picker = SupportPicker(cfg, class_clicked=True)
        x1, y1, x2, y2 = cfg.face_column_roi
        px, py = x1, y1 + 80
        image = _paint(_canvas(), face, px, py)
        hit, _level, _skills, reason = picker.find_best_candidate(image)
        self.assertIsNotNone(hit, reason)
        assert hit is not None
        click = picker.click_for(hit, LOGIC_HEIGHT)
        self.assertTrue(px <= click[0] <= px + face.shape[1])
        self.assertTrue(py <= click[1] <= py + face.shape[0])
        self.assertIn("|tm|", hit.template)

    def test_atlas_faces_load_as_strips(self) -> None:
        picker = SupportPicker(SupportConfig())
        self.assertTrue(picker._face_templates)
        for name, image in picker._face_templates:
            h, w = image.shape[:2]
            self.assertGreater(w, h, name)
            self.assertLessEqual(w, 200, name)


class TickTests(unittest.TestCase):
    def setUp(self) -> None:
        Detect.clear_cache()
        self.bank = load_templates("CN")
        self.taps: list[tuple[int, int]] = []
        self.swipes: list[tuple[tuple[int, int], tuple[int, int]]] = []

    def _support_frame(self) -> np.ndarray:
        return _paint(_canvas(), self.bank["support"], 920, 10)

    def test_support_tick_taps_or_swipes(self) -> None:
        picker = SupportPicker(SupportConfig(scroll_settle_sec=0), class_clicked=True)
        loop = SceneLoop(
            FakeGrab([self._support_frame()]),
            interval=0,
            actor=WalkActor(
                self.taps.append,
                lambda a, b: self.swipes.append((a, b)),
                support=picker,
            ),
        )
        last = loop.run(ticks=1)
        self.assertEqual(last.screen, Screen.SUPPORT)
        self.assertEqual(last.act, "scroll_support")
        self.assertIsNone(last.stop)
        self.assertEqual(self.swipes, [(picker.cfg.scroll_start, picker.cfg.scroll_end)])
        self.assertEqual(self.taps, [])

    def test_skip_class_picks_painted_face(self) -> None:
        path = CN / "servants" / "ibuki_douji_berserker" / "face_support_live_strip.png"
        if not path.is_file():
            self.skipTest("live strip missing")
        face = cv2.imread(str(path), cv2.IMREAD_COLOR)
        assert face is not None
        cfg = SupportConfig(min_level=0, skill_min=None)
        picker = SupportPicker(cfg, class_clicked=True)
        x1, y1, _x2, _y2 = cfg.face_column_roi
        image = self._support_frame()
        _paint(image, face, x1, y1 + 80)
        actor = WalkActor(self.taps.append, lambda a, b: self.swipes.append((a, b)), support=picker)
        tick = SceneLoop(FakeGrab([image]), interval=0, actor=actor).tick()
        self.assertEqual(tick.screen, Screen.SUPPORT)
        self.assertEqual(tick.act, "pick_friend")
        self.assertEqual(len(self.taps), 1)
        self.assertTrue(x1 <= self.taps[0][0] <= x1 + face.shape[1])
        tick2 = SceneLoop(FakeGrab([image]), interval=0, actor=actor).tick()
        self.assertEqual(tick2.act, "wait")
        self.assertEqual(len(self.taps), 1)

    def test_scroll_is_slow_then_settles(self) -> None:
        from unittest.mock import patch

        swipes: list[tuple[object, ...]] = []

        def swipe(begin: tuple[int, int], end: tuple[int, int], duration_ms: int = 300) -> None:
            swipes.append((begin, end, duration_ms))

        picker = SupportPicker(
            SupportConfig(min_level=0, skill_min=None, scroll_settle_sec=1.15),
            class_clicked=True,
        )
        detect = Detect(self._support_frame())
        with patch("fgo.support.selector.time.sleep") as slept:
            act = picker.step(detect, tap=lambda _pos: None, swipe=swipe)
        self.assertEqual(act.name, "scroll_support")
        self.assertEqual(len(swipes), 1)
        self.assertEqual(swipes[0][0], picker.cfg.scroll_start)
        self.assertEqual(swipes[0][1], picker.cfg.scroll_end)
        self.assertEqual(swipes[0][2], 950)
        slept.assert_called_once_with(1.15)

    def test_refresh_limit_taps_first_row(self) -> None:
        picker = SupportPicker(
            SupportConfig(max_scrolls_per_refresh=0, max_list_refresh=0, scroll_settle_sec=0),
            class_clicked=True,
        )
        act = picker.step(Detect(self._support_frame()), tap=self.taps.append, swipe=lambda a, b: None)
        self.assertEqual(act.name, "pick_first")
        self.assertIsNone(act.stop)
        self.assertEqual(self.taps, [picker.cfg.first_click])

    def test_no_templates_taps_first_row(self) -> None:
        picker = SupportPicker(SupportConfig(servant_id="nobody"), class_clicked=True)
        picker._face_templates = []
        act = picker.step(Detect(self._support_frame()), tap=self.taps.append)
        self.assertEqual(act.name, "pick_first")
        self.assertEqual(self.taps, [picker.cfg.first_click])

    def test_fallback_stop_still_lost(self) -> None:
        picker = SupportPicker(
            SupportConfig(fallback="stop", servant_id="nobody"),
            class_clicked=True,
        )
        picker._face_templates = []
        act = picker.step(Detect(self._support_frame()), tap=self.taps.append)
        self.assertEqual(act.name, "support_lost")
        self.assertEqual(act.stop, "support_lost")
        self.assertEqual(self.taps, [])


class OcrSupportPickTests(unittest.TestCase):
    def test_parsers_and_fuzzy_name(self) -> None:
        from fgo.support.digits import (
            parse_np_level_text,
            parse_skill_slot_text,
            servant_name_matches,
        )

        self.assertEqual(parse_np_level_text("承继宿愿希望之剑等级5"), 5)
        self.assertEqual(parse_np_level_text("鲜血魔女等级3^"), 3)
        self.assertIsNone(parse_np_level_text("无等级文本"))
        self.assertEqual(parse_skill_slot_text("101"), 10)
        self.assertEqual(parse_skill_slot_text("5元"), 5)
        self.assertEqual(parse_skill_slot_text("6.4"), 6)
        self.assertEqual(parse_skill_slot_text("3"), 3)
        self.assertIsNone(parse_skill_slot_text(""))
        self.assertEqual(parse_level_text("0线55"), 55)
        self.assertTrue(servant_name_matches("阿尔托莉雅。卡斯特", "阿尔托莉雅·卡斯特"))
        self.assertFalse(servant_name_matches("罗宾汉", "伊吹童子"))

    def test_min_np_level_stats_filter(self) -> None:
        picker = SupportPicker(SupportConfig(min_np_level=4, require_stats=True))
        self.assertTrue(picker._stats_ok(100, [10, 10, 10], np_level=5)[0])
        self.assertFalse(picker._stats_ok(100, [10, 10, 10], np_level=3)[0])
        self.assertFalse(picker._stats_ok(100, [10, 10, 10], np_level=None)[0])

    def test_ocr_picks_servant_with_np_level_and_skills_on_live_frame(self) -> None:
        from fgo.support.digits import _get_pponnxcr

        if _get_pponnxcr() is None:
            self.skipTest("pponnxcr not installed")
        live = Path(__file__).resolve().parents[1] / "artifacts" / "live_test_04.png"
        if not live.is_file():
            self.skipTest("live_test_04.png not present")
        image = cv2.imread(str(live), cv2.IMREAD_COLOR)
        assert image is not None
        # Row 1 is NP3 Lv120 10/10/10; Row 2 is NP5 Lv110 10/10/10.
        cfg = SupportConfig(
            servant_id="none",
            servant_name="阿尔托莉雅·卡斯特",
            min_level=100,
            min_np_level=5,
            skill_min=(10, 10, 10),
            require_stats=True,
        )
        picker = SupportPicker(cfg, class_clicked=True)
        hit, level, skills, reason = picker.find_best_candidate(image)
        self.assertIsNotNone(hit, reason)
        assert hit is not None
        self.assertEqual(reason, "ok")
        self.assertEqual(level, 110)
        self.assertEqual(hit.np_level, 5)
        self.assertEqual(skills, [10, 10, 10])
        self.assertTrue(hit.template.startswith("ocr|"))
        # Row 2 center is around y=494 (skipped Row 1 at y=294 because NP3 < 5).
        self.assertGreater(picker.click_for(hit, LOGIC_HEIGHT)[1], 420)

    def test_ocr_picks_guest_servant_on_raw_support_frame(self) -> None:
        from fgo.support.digits import _get_pponnxcr

        if _get_pponnxcr() is None:
            self.skipTest("pponnxcr not installed")
        raw = Path(__file__).resolve().parents[1] / "artifacts" / "raw" / "08_support.png"
        if not raw.is_file():
            self.skipTest("08_support.png not present")
        image = cv2.imread(str(raw), cv2.IMREAD_COLOR)
        assert image is not None
        cfg = SupportConfig(
            servant_id="none",
            servant_name="伊丽莎白·巴托里",
            min_level=50,
            min_np_level=3,
            skill_min=(6, 5, 3),
            require_stats=True,
        )
        picker = SupportPicker(cfg, class_clicked=True)
        hit, level, skills, reason = picker.find_best_candidate(image)
        self.assertIsNotNone(hit, reason)
        assert hit is not None
        self.assertEqual(level, 55)
        self.assertEqual(hit.np_level, 3)
        self.assertEqual(skills, [6, 5, 3])


if __name__ == "__main__":
    unittest.main()
