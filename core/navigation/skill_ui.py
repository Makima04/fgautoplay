"""战斗技能 UI 检测：技能确认框 / 友方「请选择对象」。

设计坐标空间：1920×1080（与 design 截图一致）。
特征来自 2026-08 实机标定，避免依赖「攻击钮够暗」等脆条件。
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any

import cv2
import numpy as np

# 友方选人立绘中心（与 NavigationActions.DEFAULT_SKILL_TARGET_POINTS 对齐）
ALLY_PORTRAIT_POINTS: list[tuple[int, int]] = [
    (500, 560),
    (960, 580),
    (1440, 580),
]
# 「决定」按钮采样区（技能使用确认）
CONFIRM_BTN_ROI = (1180, 600, 200, 70)  # x,y,w,h
# 「取消」按钮采样区（与决定对称，中心约 640,635）
CANCEL_BTN_ROI = (520, 600, 200, 70)
# 确认框中部正文（暗底）
CONFIRM_DIALOG_ROI = (500, 280, 920, 280)
# 「请选择对象」标题带
TARGET_TITLE_ROI = (700, 200, 520, 90)
# 冷却确认：取消亮 / 决定灰（t04 实测 cancel≈207 decide≈116 dlg≈46）
_CD_CANCEL_MIN = 170.0
_CD_DECIDE_MAX = 150.0
_CD_DECIDE_MIN = 70.0
_CD_DIALOG_MAX = 80.0
# 底部中带（选人时为黑遮罩）。勿采样 x≈900：选人时可能仍亮到立绘下沿。
BOTTOM_SAMPLE_XS = (640, 800, 1020)
BOTTOM_SAMPLE_Y = 720
# 技能图标行（选人遮罩下会变暗）
SKILL_ROW_ROI = (100, 840, 1300, 60)


@dataclass
class SkillUiDetectResult:
    skill_confirm: bool
    ally_target_select: bool
    detail: dict[str, Any]


def _gray(image: np.ndarray) -> np.ndarray:
    if image.ndim == 2:
        return image
    return cv2.cvtColor(image, cv2.COLOR_BGR2GRAY)


def _roi_mean(gray: np.ndarray, roi: tuple[int, int, int, int]) -> float:
    x, y, w, h = roi
    h_img, w_img = gray.shape[:2]
    x0, y0 = max(0, x), max(0, y)
    x1, y1 = min(w_img, x + w), min(h_img, y + h)
    if x1 <= x0 or y1 <= y0:
        return 0.0
    return float(gray[y0:y1, x0:x1].mean())


def _portrait_grays(gray: np.ndarray) -> list[int]:
    h, w = gray.shape[:2]
    out: list[int] = []
    for x, y in ALLY_PORTRAIT_POINTS:
        if 0 <= y < h and 0 <= x < w:
            out.append(int(gray[y, x]))
        else:
            out.append(0)
    return out


def detect_ally_target_select(image: np.ndarray) -> bool:
    """是否「请选择对象」友方选人界面。

    正例：中部三立绘亮 + 底部中带黑 + 技能行被遮罩压暗。
    负例：普通技能阶段（底部不黑）、技能确认框（立绘位不亮）。
    """
    g = _gray(image)
    portraits = _portrait_grays(g)
    n_bright = sum(1 for p in portraits if p > 50)
    bot = [int(g[BOTTOM_SAMPLE_Y, x]) for x in BOTTOM_SAMPLE_XS if x < g.shape[1]]
    bot_dark = bool(bot) and all(v < 25 for v in bot)
    skills_mean = _roi_mean(g, SKILL_ROW_ROI)
    # 标题区偏暗（白字在黑底上 std 可能高，mean 仍偏低）
    title_mean = _roi_mean(g, TARGET_TITLE_ROI)
    return n_bright >= 2 and bot_dark and skills_mean < 55 and title_mean < 40


def detect_skill_confirm(image: np.ndarray) -> bool:
    """是否「技能使用」确认框（有明亮「决定」）。

    与选人界面互斥：选人时立绘亮、决定区并不特别亮。
    冷却弹窗决定是灰的，这里保持 False（见 detect_skill_confirm_on_cooldown）。
    """
    if detect_ally_target_select(image):
        return False
    g = _gray(image)
    btn = _roi_mean(g, CONFIRM_BTN_ROI)
    portraits = _portrait_grays(g)
    n_bright = sum(1 for p in portraits if p > 50)
    # 确认框：决定很亮，三立绘采样点暗
    return btn > 170 and n_bright < 2


def detect_skill_confirm_on_cooldown(image: np.ndarray) -> bool:
    """冷却技能点开的确认框：中部暗对话框 + 取消亮 + 决定灰。

    待命技能栏取消区只有 ~110，不会误触发。亮决定走 detect_skill_confirm。
    """
    if detect_ally_target_select(image):
        return False
    if detect_skill_confirm(image):
        return False
    g = _gray(image)
    cancel = _roi_mean(g, CANCEL_BTN_ROI)
    decide = _roi_mean(g, CONFIRM_BTN_ROI)
    dlg = _roi_mean(g, CONFIRM_DIALOG_ROI)
    portraits = _portrait_grays(g)
    n_bright = sum(1 for p in portraits if p > 50)
    return (
        cancel > _CD_CANCEL_MIN
        and _CD_DECIDE_MIN < decide < _CD_DECIDE_MAX
        and dlg < _CD_DIALOG_MAX
        and n_bright < 2
    )


def detect_skill_ui(image: np.ndarray) -> SkillUiDetectResult:
    g = _gray(image)
    portraits = _portrait_grays(g)
    detail = {
        "portraits": portraits,
        "btn_mean": round(_roi_mean(g, CONFIRM_BTN_ROI), 1),
        "cancel_mean": round(_roi_mean(g, CANCEL_BTN_ROI), 1),
        "dialog_mean": round(_roi_mean(g, CONFIRM_DIALOG_ROI), 1),
        "title_mean": round(_roi_mean(g, TARGET_TITLE_ROI), 1),
        "skills_mean": round(_roi_mean(g, SKILL_ROW_ROI), 1),
        "bot": [
            int(g[BOTTOM_SAMPLE_Y, x])
            for x in BOTTOM_SAMPLE_XS
            if x < g.shape[1]
        ],
    }
    ally = detect_ally_target_select(image)
    confirm = detect_skill_confirm(image)
    cd_confirm = detect_skill_confirm_on_cooldown(image)
    detail["ally_target_select"] = ally
    detail["skill_confirm"] = confirm
    detail["skill_confirm_cooldown"] = cd_confirm
    return SkillUiDetectResult(
        skill_confirm=confirm,
        ally_target_select=ally,
        detail=detail,
    )
