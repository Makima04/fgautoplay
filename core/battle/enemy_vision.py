"""敌方战场视觉：存活数、血条比例、读血（尽力）、剩余人数 UI。

设计分辨率 1920×1080：
- 顶部敌方血条为红色横条；条宽 ≈ 当前 bar 剩余比例
- 「敌方单位 还剩N名」可作人数校验
- 绝对 HP：fill_ratio × quest/max_hp（若有）；否则只给比例

一轮后可重复调用，同步到 LiveSim 的 EnemyActor.hp。
"""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Any, Sequence

import cv2
import numpy as np

from core.utils.logger import get_logger

logger = get_logger("battle.enemy_vision")

# 顶部敌方槽位搜索带（逻辑坐标）
ENEMY_BAND_Y0 = 45
ENEMY_BAND_Y1 = 95
ENEMY_BAND_X0 = 150
ENEMY_BAND_X1 = 1350

# 「还剩N名」区域（右上）
REMAIN_ROI = (1580, 50, 160, 55)

# 最少红条像素宽度视为存活
MIN_BAR_WIDTH = 28
MIN_BAR_AREA = 120


@dataclass
class EnemyVisionInfo:
    slot: int
    alive: bool = True
    hp: float | None = None
    max_hp: float | None = None
    fill_ratio: float = 1.0  # 0–1 当前 bar
    bar_width: int = 0
    bar_bbox: tuple[int, int, int, int] | None = None  # x,y,w,h
    name: str = ""
    class_name: str = ""


@dataclass
class EnemyFieldObservation:
    enemies: list[EnemyVisionInfo] = field(default_factory=list)
    alive_count: int = 0
    remain_ui: int | None = None  # 「还剩N名」
    notes: list[str] = field(default_factory=list)


def _red_mask(bgr: np.ndarray) -> np.ndarray:
    hsv = cv2.cvtColor(bgr, cv2.COLOR_BGR2HSV)
    m1 = cv2.inRange(hsv, (0, 70, 70), (12, 255, 255))
    m2 = cv2.inRange(hsv, (165, 70, 70), (180, 255, 255))
    m = cv2.bitwise_or(m1, m2)
    m = cv2.morphologyEx(m, cv2.MORPH_CLOSE, np.ones((3, 5), np.uint8))
    return m


def _sanitize_remain(remain: int | None, alive_count: int) -> int | None:
    """Story remain is 1–3. Discard OCR garbage and bar-count contradictions."""
    if remain is None:
        return None
    try:
        r = int(remain)
    except (TypeError, ValueError):
        return None
    if r < 1 or r > 3:
        return None
    if int(alive_count) >= 1 and r != int(alive_count):
        return None
    return r


def _read_remain_count(image: np.ndarray) -> int | None:
    """读右上「还剩N名」中的 N。"""
    x, y, w, h = REMAIN_ROI
    patch = image[y : y + h, x : x + w]
    if patch.size == 0:
        return None
    # 红色数字
    hsv = cv2.cvtColor(patch, cv2.COLOR_BGR2HSV)
    m1 = cv2.inRange(hsv, (0, 80, 80), (15, 255, 255))
    m2 = cv2.inRange(hsv, (160, 80, 80), (180, 255, 255))
    m = cv2.bitwise_or(m1, m2)
    if float(m.mean()) < 1.0:
        # 也可能是白/亮字
        gray = cv2.cvtColor(patch, cv2.COLOR_BGR2GRAY)
        _, m = cv2.threshold(gray, 160, 255, cv2.THRESH_BINARY)
    try:
        from core.support.digits import read_number_from_mask, read_number

        v = read_number_from_mask(
            m, min_digits=1, max_digits=1, min_value=1, max_value=9, threshold=0.28
        )
        if v is not None:
            return int(v)
        v2 = read_number(
            patch, min_digits=1, max_digits=1, threshold=0.32, min_value=1, max_value=9
        )
        return int(v2) if v2 is not None else None
    except Exception:  # noqa: BLE001
        return None


def _try_read_hp_digits(image: np.ndarray, bbox: tuple[int, int, int, int]) -> int | None:
    """在血条框内尽力读白色数字（常失败，仅作增强）。"""
    x, y, w, h = bbox
    # 数字通常叠在条上
    patch = image[max(0, y - 2) : y + h + 8, x : x + w]
    if patch.size == 0:
        return None
    try:
        from core.support.digits import read_number, read_number_from_mask

        up = cv2.resize(patch, None, fx=2.5, fy=2.5, interpolation=cv2.INTER_CUBIC)
        hsv = cv2.cvtColor(up, cv2.COLOR_BGR2HSV)
        white = cv2.inRange(hsv, (0, 0, 150), (180, 90, 255))
        v = read_number_from_mask(
            white,
            min_digits=4,
            max_digits=6,
            min_value=500,
            max_value=9_999_999,
            threshold=0.26,
        )
        if v is not None:
            return int(v)
        return read_number(
            up,
            min_digits=4,
            max_digits=6,
            threshold=0.32,
            min_value=500,
            max_value=9_999_999,
        )
    except Exception:  # noqa: BLE001
        return None


class EnemyFieldVision:
    """战场敌方条带解析。"""

    def __init__(self, *, max_enemies: int = 6) -> None:
        self.max_enemies = max_enemies

    def observe(
        self,
        image: np.ndarray,
        *,
        max_hps: Sequence[float] | None = None,
        quest_enemies: Sequence[Any] | None = None,
    ) -> EnemyFieldObservation:
        obs = EnemyFieldObservation()
        if image is None or getattr(image, "size", 0) == 0:
            obs.notes.append("empty_image")
            return obs

        ih, iw = image.shape[:2]
        # 假定逻辑 1920 或已 normalize
        band = image[ENEMY_BAND_Y0:ENEMY_BAND_Y1, ENEMY_BAND_X0:ENEMY_BAND_X1]
        if band.size == 0:
            obs.notes.append("no_band")
            return obs

        mask = _red_mask(band)
        n, _lab, st, _ = cv2.connectedComponentsWithStats(mask)
        boxes: list[tuple[int, int, int, int, int]] = []
        for i in range(1, n):
            x, y, w, h, a = st[i]
            if w >= MIN_BAR_WIDTH and h >= 4 and a >= MIN_BAR_AREA:
                # 映射回全图
                boxes.append((x + ENEMY_BAND_X0, y + ENEMY_BAND_Y0, w, h, a))
        boxes.sort(key=lambda b: b[0])

        # 合并过近框（同怪碎段）
        merged: list[tuple[int, int, int, int, int]] = []
        for b in boxes:
            if merged and b[0] - (merged[-1][0] + merged[-1][2]) < 25:
                x0 = merged[-1][0]
                y0 = min(merged[-1][1], b[1])
                x1 = max(merged[-1][0] + merged[-1][2], b[0] + b[2])
                y1 = max(merged[-1][1] + merged[-1][3], b[1] + b[3])
                merged[-1] = (x0, y0, x1 - x0, y1 - y0, merged[-1][4] + b[4])
            else:
                merged.append(b)
        # 过滤过矮/过窄噪点；典型敌方条 h≈12–25、w≥80
        merged = [b for b in merged if b[2] >= 80 and b[3] >= 8]
        # 按 y 中位数聚成一排（去掉偏离的 UI 红点）
        if merged:
            ys = sorted(b[1] + b[3] // 2 for b in merged)
            y_med = ys[len(ys) // 2]
            merged = [b for b in merged if abs((b[1] + b[3] // 2) - y_med) <= 18]
        boxes = merged[: self.max_enemies]

        # 估计满条宽度：本帧最大条宽（或固定 220）
        max_w = max((b[2] for b in boxes), default=220)
        max_w = max(max_w, 160)

        remain_raw = _read_remain_count(image)
        obs.remain_ui = remain_raw

        # quest max hp hints
        max_list: list[float | None] = []
        if max_hps:
            max_list = [float(x) if x is not None else None for x in max_hps]
        elif quest_enemies:
            for e in quest_enemies:
                if isinstance(e, dict):
                    max_list.append(float(e.get("hp") or e.get("max_hp") or 0) or None)
                else:
                    max_list.append(
                        float(getattr(e, "max_hp", 0) or getattr(e, "hp", 0) or 0) or None
                    )

        for i, (x, y, w, h, a) in enumerate(boxes):
            fill = min(1.0, float(w) / float(max_w))
            # 过窄可能是装饰
            alive = w >= MIN_BAR_WIDTH and fill > 0.05
            mh = max_list[i] if i < len(max_list) else None
            hp_est = None
            digits = _try_read_hp_digits(image, (x, y, w, h))
            # OCR 噪声大：仅在与 max_hp/fill 一致时采信
            if (
                digits is not None
                and 800 <= int(digits) <= 2_000_000
                and mh is not None
                and float(mh) > 0
                and 0.25 * float(mh) <= float(digits) <= 1.2 * float(mh)
            ):
                hp_est = float(digits)
            elif mh is not None and mh > 0:
                hp_est = float(mh) * fill
            else:
                mh = 10_000.0
                hp_est = mh * fill

            name = ""
            cls = ""
            if quest_enemies and i < len(quest_enemies):
                e = quest_enemies[i]
                if isinstance(e, dict):
                    name = str(e.get("name") or "")
                    cls = str(e.get("className") or e.get("class_name") or "")
                else:
                    name = str(getattr(e, "name", "") or "")
                    cls = str(getattr(e, "class_name", "") or "")

            info = EnemyVisionInfo(
                slot=i,
                alive=alive,
                hp=hp_est,
                max_hp=mh,
                fill_ratio=fill if alive else 0.0,
                bar_width=int(w),
                bar_bbox=(int(x), int(y), int(w), int(h)),
                name=name,
                class_name=cls,
            )
            obs.enemies.append(info)

        obs.alive_count = sum(1 for e in obs.enemies if e.alive)
        # 窄条 ~0.40 且场上另有满条：多为 UI 残影，保守丢掉
        if obs.alive_count >= 2:
            full = [e for e in obs.enemies if e.alive and e.fill_ratio >= 0.95]
            if full:
                kept: list[EnemyVisionInfo] = []
                for e in obs.enemies:
                    if (
                        e.alive
                        and e.fill_ratio <= 0.45
                        and e.bar_width > 0
                        and e.bar_width < 0.55 * max_w
                    ):
                        obs.notes.append(
                            f"drop_sticky_fill slot={e.slot} fill={e.fill_ratio:.2f}"
                        )
                        continue
                    kept.append(e)
                if kept:
                    for i, e in enumerate(kept):
                        e.slot = i
                    obs.enemies = kept
                    obs.alive_count = sum(1 for e in obs.enemies if e.alive)

        remain = _sanitize_remain(remain_raw, obs.alive_count)
        if remain_raw is not None and remain is None:
            obs.notes.append(
                f"remain_ui discarded raw={remain_raw} bars={obs.alive_count}"
            )
        elif remain is not None and remain_raw is not None and remain_raw != obs.alive_count:
            obs.notes.append(f"remain_ui={remain} vs bars={obs.alive_count}")
        obs.remain_ui = remain
        # 红条全漏检但 UI 显示还有敌人：仅当 remain 为 1–3 时占位，避免 6–9 假人
        if obs.alive_count == 0 and remain is not None and 1 <= remain <= 3:
            n_ph = min(int(remain), 3)
            obs.notes.append(f"alive0_fallback_remain={n_ph}")
            obs.enemies = []
            for i in range(n_ph):
                mh = max_list[i] if i < len(max_list) and max_list[i] else 10_000.0
                if mh is None or float(mh) <= 0:
                    mh = 10_000.0
                name = ""
                cls = ""
                if quest_enemies and i < len(quest_enemies):
                    e = quest_enemies[i]
                    if isinstance(e, dict):
                        name = str(e.get("name") or "")
                        cls = str(e.get("className") or e.get("class_name") or "")
                    else:
                        name = str(getattr(e, "name", "") or "")
                        cls = str(getattr(e, "class_name", "") or "")
                obs.enemies.append(
                    EnemyVisionInfo(
                        slot=i,
                        alive=True,
                        hp=float(mh),
                        max_hp=float(mh),
                        fill_ratio=1.0,
                        bar_width=0,
                        name=name,
                        class_name=cls,
                    )
                )
            obs.alive_count = n_ph
            logger.info(
                "enemy_vision alive=0 → placeholder from remain_ui={} n={}",
                remain,
                n_ph,
            )
        logger.info(
            "enemy_vision alive={} remain_ui={} fills={}",
            obs.alive_count,
            remain,
            [round(e.fill_ratio, 2) for e in obs.enemies],
        )
        return obs


__all__ = [
    "EnemyFieldVision",
    "EnemyFieldObservation",
    "EnemyVisionInfo",
    "_sanitize_remain",
]
