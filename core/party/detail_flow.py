"""编队/从者选择：长按打开详情 → 读技能 → 关闭。"""

from __future__ import annotations

import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import cv2
import numpy as np

from core.party.detail_reader import DetailReader
from core.party.formation_reader import (
    FormationReader,
    FormationSlot,
    classify_party_ui_screen,
    is_formation_confirm_screen,
)
from core.utils.logger import get_logger

logger = get_logger("party.detail_flow")

# 编队确认 6 槽中心（逻辑 1920×1080）
FORMATION_SLOT_CENTERS = (
    (210, 420),
    (485, 420),
    (760, 420),
    (1035, 420),
    (1310, 420),
    (1585, 420),
)

# 从者选择网格（6 列 × 3 行可见）左上格中心与步长
SELECT_GRID_ORIGIN = (220, 320)
SELECT_GRID_STEP = (280, 300)
SELECT_COLS = 6

# 详情技能面板滚动：能力总览 → 礼装 → 持有技能，通常需 3～5 次上滑
SKILL_SCROLL_DURATION_MS = 700
SKILL_SCROLL_SETTLE_SEC = 0.75
SKILL_SCROLL_SWIPES_MAX = 6


@dataclass
class PartyMemberDetail:
    slot: int
    collection_no: int | None = None
    name: str = ""
    class_name: str = ""
    identity_conf: float = 0.0
    skill_levels: list[int | None] = field(default_factory=lambda: [None, None, None])
    atk: int | None = None
    hp: int | None = None
    level: int | None = None
    is_support: bool = False
    is_empty: bool = False
    detail_ok: bool = False
    reason: str = ""


class PartyDetailFlow:
    """长按读详情技能（仅在队伍确认界面操作自己的从者）。"""

    def __init__(
        self,
        device: Any,
        *,
        long_press_ms: int = 1000,
        after_open_sec: float = 1.5,
        after_close_sec: float = 0.8,
        debug_dir: Path | str | None = None,
    ) -> None:
        self.device = device
        self.long_press_ms = long_press_ms
        self.after_open_sec = after_open_sec
        self.after_close_sec = after_close_sec
        self.detail = DetailReader()
        self.formation = FormationReader()
        self.debug_dir = Path(debug_dir) if debug_dir else None
        if self.debug_dir:
            self.debug_dir.mkdir(parents=True, exist_ok=True)

    def _shot(self) -> np.ndarray:
        return self.device.screenshot()

    def _long_press(self, x: float, y: float) -> None:
        lp = getattr(self.device, "long_press_logic", None)
        if callable(lp):
            lp(x, y, duration_ms=self.long_press_ms, random_offset=0)
        else:
            # NavigationActions 包装
            d = getattr(self.device, "device", self.device)
            if hasattr(d, "long_press_logic"):
                d.long_press_logic(x, y, duration_ms=self.long_press_ms, random_offset=0)
            else:
                raise RuntimeError("device 不支持 long_press_logic")

    def _click(self, x: float, y: float) -> None:
        if hasattr(self.device, "click_logic"):
            self.device.click_logic(x, y, random_offset=2)
        elif hasattr(self.device, "click_xy"):
            self.device.click_xy(x, y, random_offset=2)
        else:
            self.device.device.click_logic(x, y, random_offset=2)

    def _swipe(self, x1: float, y1: float, x2: float, y2: float, ms: int = 400) -> None:
        if hasattr(self.device, "swipe_logic"):
            self.device.swipe_logic(x1, y1, x2, y2, duration_ms=ms)
        else:
            self.device.device.swipe_logic(x1, y1, x2, y2, duration_ms=ms)

    def _close_detail(self) -> None:
        # 优先点左上关闭
        self._click(80, 55)
        time.sleep(self.after_close_sec)
        img = self._shot()
        if self.detail.is_detail_screen(img):
            # 再点一次 / 系统返回区
            self._click(60, 50)
            time.sleep(0.5)

    def _ensure_ability_tab(self, image: np.ndarray) -> np.ndarray:
        if not self.detail.is_ability_tab(image):
            self._click(980, 160)
            time.sleep(0.5)
            image = self._shot()
        return image

    def _scroll_skills_into_view(self) -> tuple[np.ndarray, list[int | None]]:
        """慢滑直到「持有技能」段露出并尽量读满 1–3。

        能力总览 / 概念礼装 帧不参与合并（避免等级60、礼装「技能1」污染）。
        返回 (best_img, merged_skills)。
        """
        best_img = self._shot()
        merged: list[int | None] = [None, None, None]
        best_n = 0
        saw_held = False

        # 首帧仅当已在持有技能段才采纳
        if self.detail.has_held_skills_section(best_img):
            saw_held = True
            skills0 = self.detail.parse(best_img).skill_levels
            merged = self.detail.merge_skill_levels(merged, skills0)
            best_n = sum(1 for s in merged if s is not None)
            if best_n >= 3:
                return best_img, merged

        for i in range(SKILL_SCROLL_SWIPES_MAX):
            self._swipe(
                1450,
                720,
                1450,
                400,
                ms=SKILL_SCROLL_DURATION_MS,
            )
            time.sleep(SKILL_SCROLL_SETTLE_SEC)
            img = self._shot()
            if self.debug_dir:
                cv2.imwrite(
                    str(self.debug_dir / f"skill_scroll_{i+1}.png"), img
                )
            if self.detail.looks_overscrolled(img):
                logger.info("技能区疑似滑过头，回滑")
                self._swipe(
                    1450,
                    400,
                    1450,
                    700,
                    ms=SKILL_SCROLL_DURATION_MS,
                )
                time.sleep(SKILL_SCROLL_SETTLE_SEC)
                img = self._shot()
                if self.debug_dir:
                    cv2.imwrite(str(self.debug_dir / "skill_scroll_back.png"), img)

            if not self.detail.has_held_skills_section(img):
                logger.debug("scroll{} 未见持有技能，继续滑", i + 1)
                continue

            saw_held = True
            skills = self.detail.parse(img).skill_levels
            # 只填空，不覆盖
            merged = self.detail.merge_skill_levels(merged, skills)
            n = sum(1 for s in merged if s is not None)
            if n > best_n:
                best_n = n
                best_img = img
            if n >= 3:
                return img, merged
            # 已有 2 个时再多滑几次找 skill3，勿过早退出导致第三技能恒为 None
            if n >= 2 and i >= max(2, SKILL_SCROLL_SWIPES_MAX // 2):
                return img, merged

        if not saw_held:
            logger.warning("滚动结束仍未见「持有技能」段")
        return best_img, merged

    def _member_from_identity(
        self, slot: int, pre: FormationSlot | None
    ) -> PartyMemberDetail:
        out = PartyMemberDetail(slot=slot)
        if pre is not None:
            out.collection_no = pre.collection_no
            out.name = pre.name
            out.class_name = pre.class_name
            out.identity_conf = pre.confidence
            out.is_support = pre.is_support
            if pre.level is not None:
                out.level = pre.level
            if pre.atk is not None:
                out.atk = pre.atk
            if pre.hp is not None:
                out.hp = pre.hp
            if any(s is not None for s in pre.skill_levels):
                out.skill_levels = list(pre.skill_levels)
        return out

    def read_one_at(
        self,
        x: float,
        y: float,
        *,
        slot: int = 0,
        pre_identity: FormationSlot | None = None,
        scroll_skills: bool = True,
    ) -> PartyMemberDetail:
        """在 (x,y) 长按打开详情并解析技能（不读 ATK/HP）。"""
        out = self._member_from_identity(slot, pre_identity)

        logger.info("长按打开详情 slot={} @({},{})", slot + 1, int(x), int(y))
        self._long_press(x, y)
        time.sleep(self.after_open_sec)
        img = self._shot()

        if self.debug_dir:
            cv2.imwrite(str(self.debug_dir / f"slot{slot+1}_after_press.png"), img)

        if not self.detail.is_detail_screen(img):
            # 有时需要先短按再长按
            logger.warning("未进入详情，尝试先点击再长按")
            self._click(x, y)
            time.sleep(0.4)
            self._long_press(x, y)
            time.sleep(self.after_open_sec)
            img = self._shot()
            if self.debug_dir:
                cv2.imwrite(
                    str(self.debug_dir / f"slot{slot+1}_after_press2.png"), img
                )

        if not self.detail.is_detail_screen(img):
            out.reason = "not_detail"
            logger.error("slot{} 未能打开详情", slot + 1)
            return out

        img = self._ensure_ability_tab(img)
        # 详情页只读技能；ATK/HP 已在编队卡面写入 pre_identity / 外层
        # 以滚动过程合并结果为准，不再用末帧总览覆盖
        merged_skills: list[int | None] | None = None
        if scroll_skills:
            img, merged_skills = self._scroll_skills_into_view()
            img = self._ensure_ability_tab(img)

        if self.debug_dir:
            cv2.imwrite(str(self.debug_dir / f"slot{slot+1}_detail.png"), img)

        if merged_skills is not None and any(s is not None for s in merged_skills):
            out.skill_levels = list(merged_skills)
            # 末帧若仍在持有技能段，只填空补全
            if self.detail.has_held_skills_section(img):
                out.skill_levels = self.detail.merge_skill_levels(
                    out.skill_levels, self.detail.parse(img).skill_levels
                )
        else:
            parsed = self.detail.parse(img)
            out.skill_levels = list(parsed.skill_levels)
        # 保留编队卡已读的 atk/hp/level（详情不覆盖）
        if pre_identity is not None:
            if out.atk is None and pre_identity.atk is not None:
                out.atk = pre_identity.atk
            if out.hp is None and pre_identity.hp is not None:
                out.hp = pre_identity.hp
            if out.level is None and pre_identity.level is not None:
                out.level = pre_identity.level
        n_ok = sum(1 for s in out.skill_levels if s is not None and 1 <= s <= 10)
        out.detail_ok = n_ok >= 1
        out.reason = "ok" if n_ok >= 2 else ("skills_partial" if n_ok else "skills_empty")

        # 关闭
        self._close_detail()
        return out

    def read_formation_party(
        self,
        *,
        slots: range | list[int] | None = None,
        identify: bool = True,
        skip_support_longpress: bool = True,
        skill_frames: int = 0,
        support_skills: dict[int, list[int]] | None = None,
        support_skills_by_collection: dict[int, list[int]] | None = None,
    ) -> list[PartyMemberDetail]:
        """编队确认界面：身份 + 卡面 ATK/HP + 自机长按详情技能。

        Parameters
        ----------
        skip_support_longpress:
            True（默认）时助战位不长按；技能来自选助战时的缓存
            （``support_skills`` / ``support_skills_by_collection``）。
        skill_frames:
            已废弃，忽略（不再编队多帧采技能）。
        support_skills:
            slot_index(0-5) -> [s1,s2,s3]
        support_skills_by_collection:
            collection_no -> [s1,s2,s3]（与助战选择缓存对接）
        """
        del skill_frames
        slot_ids = list(slots) if slots is not None else list(range(6))
        img0 = self._shot()
        kind = classify_party_ui_screen(img0)
        if self.debug_dir:
            cv2.imwrite(str(self.debug_dir / "00_start.png"), img0)

        if not is_formation_confirm_screen(img0):
            reason = f"wrong_screen:{kind}"
            logger.error(
                "当前不在队伍确认界面（detected={}），拒绝长按。请停在队伍确认页。",
                kind,
            )
            return [
                PartyMemberDetail(slot=i, reason=reason, detail_ok=False)
                for i in slot_ids
            ]

        identities: list[FormationSlot | None] = [None] * 6
        if identify:
            try:
                found = self.formation.identify_all(img0)
                for s in found:
                    if 0 <= s.index < 6:
                        identities[s.index] = s
            except Exception as exc:  # noqa: BLE001
                logger.warning("编队身份识别失败: {}", exc)

        # 编队卡面读 ATK/HP/等级（含礼装）——不进详情
        try:
            slots_for_stats = [
                s
                if s is not None
                else FormationSlot(index=i)
                for i, s in enumerate(identities)
            ]
            # 保证 6 槽
            while len(slots_for_stats) < 6:
                slots_for_stats.append(FormationSlot(index=len(slots_for_stats)))
            self.formation.apply_atk_hp_from_image(slots_for_stats, img0)
            for s in slots_for_stats:
                if 0 <= s.index < 6:
                    if identities[s.index] is None:
                        identities[s.index] = s
                    else:
                        identities[s.index].atk = s.atk
                        identities[s.index].hp = s.hp
                        if s.level is not None:
                            identities[s.index].level = s.level
        except Exception as exc:  # noqa: BLE001
            logger.warning("编队卡面 ATK/HP 读取失败: {}", exc)

        sk_by_slot = dict(support_skills or {})
        sk_by_col = dict(support_skills_by_collection or {})

        results: list[PartyMemberDetail] = []
        for i in slot_ids:
            pre = identities[i]
            # 空槽：不长按、不 OCR，直接记 empty
            if pre is not None and pre.is_empty:
                results.append(
                    PartyMemberDetail(
                        slot=i,
                        is_empty=True,
                        detail_ok=True,
                        reason="empty_slot",
                    )
                )
                logger.info("成员 slot{} 空位，跳过", i + 1)
                continue
            # 二次确认裁切（身份未标 empty 时）
            card = self.formation._crop_card(img0, i)
            if card.size == 0 or self.formation._is_empty_card(card):
                results.append(
                    PartyMemberDetail(
                        slot=i,
                        is_empty=True,
                        detail_ok=True,
                        reason="empty_slot",
                    )
                )
                logger.info("成员 slot{} 空位（裁切检测），跳过", i + 1)
                continue
            is_sup = bool(pre is not None and pre.is_support)
            # 未识别到 is_support 时也可用卡面红标再检
            if not is_sup and pre is None:
                try:
                    card = self.formation._crop_card(img0, i)
                    is_sup = self.formation._detect_support_badge(card)
                except Exception:  # noqa: BLE001
                    is_sup = False

            if skip_support_longpress and is_sup:
                skills: list[int | None] | None = None
                if i in sk_by_slot:
                    skills = [int(x) for x in sk_by_slot[i]]
                elif pre is not None and pre.collection_no is not None:
                    col = int(pre.collection_no)
                    if col in sk_by_col:
                        skills = [int(x) for x in sk_by_col[col]]
                if skills is not None:
                    mem = self._member_from_identity(i, pre)
                    mem.is_support = True
                    while len(skills) < 3:
                        skills.append(None)
                    mem.skill_levels = list(skills[:3])
                    n = sum(1 for s in mem.skill_levels if s is not None and s > 0)
                    mem.detail_ok = n >= 1
                    mem.reason = (
                        "support_select_cache" if n >= 1 else "support_skills_empty"
                    )
                    if pre is not None:
                        mem.atk = mem.atk or pre.atk
                        mem.hp = mem.hp or pre.hp
                        mem.level = mem.level or pre.level
                    results.append(mem)
                    logger.info(
                        "成员 slot{} #{} support skills={} ok={} ({})",
                        i + 1,
                        mem.collection_no,
                        mem.skill_levels,
                        mem.detail_ok,
                        mem.reason,
                    )
                    continue
                # 标了助战但无选助战缓存：可能是红标误检 → 回退长按详情
                logger.warning(
                    "槽{} #{} 标为助战但无技能缓存，回退长按详情",
                    i + 1,
                    pre.collection_no if pre else None,
                )

            cx, cy = FORMATION_SLOT_CENTERS[i]
            # 点在卡面上半脸区更稳
            cy = 380
            mem = self.read_one_at(
                cx,
                cy,
                slot=i,
                pre_identity=pre,
                scroll_skills=True,
            )
            # 再次确保 ATK/HP 来自编队卡
            if pre is not None:
                if pre.atk is not None:
                    mem.atk = pre.atk
                if pre.hp is not None:
                    mem.hp = pre.hp
                if pre.level is not None and mem.level is None:
                    mem.level = pre.level
            results.append(mem)
            logger.info(
                "成员 slot{} #{} skills={} atk={} hp={} ok={}",
                i + 1,
                mem.collection_no,
                mem.skill_levels,
                mem.atk,
                mem.hp,
                mem.detail_ok,
            )
            # 关闭详情后确认仍在编队页，再处理下一槽
            time.sleep(0.3)
            img_chk = self._shot()
            if not is_formation_confirm_screen(img_chk):
                kind2 = classify_party_ui_screen(img_chk)
                logger.error(
                    "读完 slot{} 后离开编队页（detected={}），中止后续槽位",
                    i + 1,
                    kind2,
                )
                # 剩余槽标记 wrong_screen
                done = {m.slot for m in results}
                for j in slot_ids:
                    if j not in done:
                        results.append(
                            PartyMemberDetail(
                                slot=j,
                                reason=f"wrong_screen:{kind2}",
                                detail_ok=False,
                            )
                        )
                break
        return results

    def to_team_dict(
        self,
        members: list[PartyMemberDetail],
        *,
        quest_id: int | None = None,
        phase: int = 1,
        mystic_code: int = 20,
        fallback_skills: dict[int, list[int]] | None = None,
        fallback_stats: dict[int, dict[str, int]] | None = None,
    ) -> dict[str, Any]:
        data: dict[str, Any] = {
            "name": "party_detail_live",
            "seed": 42,
            "max_turns": 40,
            "ignore_enemy_damage": False,
            "enable_enemy_damage": True,
            "runs": 1,
            "mystic_code": mystic_code,
            "mc_skill_level": 10,
            "servants": [],
        }
        if quest_id is not None:
            data["quest_id"] = quest_id
            data["phase"] = phase
        fb_sk = fallback_skills or {}
        fb_st = fallback_stats or {}
        for m in members:
            if m.collection_no is None:
                data["servants"].append({"empty": True})
                continue
            skills = m.skill_levels
            if any(s is None for s in skills) and m.slot in fb_sk:
                skills = fb_sk[m.slot]
            sk_out: list[int] = []
            for s in skills:
                if s is None or s <= 0:
                    sk_out.append(0)
                else:
                    sk_out.append(int(min(10, s)))
            while len(sk_out) < 3:
                sk_out.append(0)
            entry: dict[str, Any] = {
                "collection": m.collection_no,
                "skill_levels": sk_out[:3],
                "np_level": 1,
            }
            atk = m.atk
            hp = m.hp
            level = m.level
            if m.slot in fb_st:
                atk = atk or fb_st[m.slot].get("atk")
                hp = hp or fb_st[m.slot].get("hp")
                level = level or fb_st[m.slot].get("level")
            if atk is not None and hp is not None:
                entry["use_max_stats"] = False
                entry["atk"] = int(atk)
                entry["hp"] = int(hp)
            else:
                entry["use_max_stats"] = True
            if level is not None:
                entry["level"] = int(level)
            if m.is_support:
                entry["is_support"] = True
            data["servants"].append(entry)
        return data
