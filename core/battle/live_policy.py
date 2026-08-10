"""实机战斗策略：宝具、职阶/属性克制、技能效果启发式。

Live battle policy: NP slots, class/attribute advantage, skill effect heuristics.

Does not replace the offline sim — it bridges vision + team/quest data into
action selection for the navigation loop.
"""

from __future__ import annotations

import json
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import cv2
import numpy as np

from core.battle.formulas import attribute_advantage, class_advantage
from core.battle.scorer import CardScorer
from core.battle.selector import CardSelector
from core.battle.skills_presets import get_skill_effects
from core.battle.types import CardInfo
from core.utils.config import get_project_root, load_yaml
from core.utils.coords import DEFAULT_DESIGN_SIZE, scale_roi
from core.utils.logger import get_logger
from core.vision.types import CardColor

logger = get_logger("battle.live_policy")

# ---------------------------------------------------------------------------
# Defaults (logic 1920×1080)
# ---------------------------------------------------------------------------

# 指令卡展开后上方 3 个宝具槽中心（实测：右槽满 NP 时高饱和高亮）
DEFAULT_NP_CLICKS: list[tuple[int, int]] = [
    (682, 270),
    (960, 270),
    (1238, 270),
]
DEFAULT_NP_ROIS: list[tuple[int, int, int, int]] = [
    (580, 160, 200, 220),
    (860, 160, 200, 220),
    (1140, 160, 200, 220),
]

# 敌方职阶角标搜索 ROI（战场上方）
DEFAULT_ENEMY_CLASS_ROI: tuple[int, int, int, int] = (700, 40, 1100, 280)

CLASS_NAMES: tuple[str, ...] = (
    "saber",
    "archer",
    "lancer",
    "rider",
    "caster",
    "assassin",
    "berserker",
    "ruler",
    "avenger",
    "alterego",
    "moon cancer",
    "foreigner",
    "pretender",
    "shielder",
)

# Atlas / 文件名常见写法规范化
_CLASS_ALIASES: dict[str, str] = {
    "mooncancer": "moon cancer",
    "moon_cancer": "moon cancer",
    "alter_ego": "alterego",
    "alterego": "alterego",
    "beast": "beast",
    "shilder": "shielder",
}


def normalize_class(name: str | None) -> str:
    if not name:
        return ""
    s = str(name).strip().lower().replace("-", "").replace(" ", "")
    # re-insert known multiword
    if s in ("mooncancer",):
        return "moon cancer"
    if s in _CLASS_ALIASES:
        return _CLASS_ALIASES[s]
    return str(name).strip().lower()


def normalize_attribute(name: str | None) -> str:
    if not name:
        return ""
    s = str(name).strip().lower()
    # NiceAttributeRelation 使用 human/sky/earth/star/beast
    aliases = {
        "man": "human",
        "人": "human",
        "human": "human",
        "天": "sky",
        "地": "earth",
        "星": "star",
        "兽": "beast",
        "sky": "sky",
        "earth": "earth",
        "star": "star",
        "beast": "beast",
    }
    return aliases.get(s, s)


@dataclass
class FrontlineServant:
    slot: int  # 0–2 frontline
    collection: int | None
    name: str = ""
    class_name: str = ""
    attribute: str = ""
    skill_levels: list[int] = field(default_factory=lambda: [10, 10, 10])
    # skill_index 0–2 → list of effect dicts
    skill_effects: list[list[dict[str, Any]]] = field(default_factory=list)
    np_gauge_est: float = 0.0


@dataclass
class SkillPlanItem:
    servant_slot: int
    skill_index: int  # 0–2
    target_slot: int | None = None  # ally frontline slot for target skills
    reason: str = ""


@dataclass
class LiveEnemyInfo:
    class_name: str = ""
    attribute: str = ""
    name: str = ""


class LiveBattlePolicy:
    """实机回合决策：技能顺序、宝具、带克制的选卡。"""

    def __init__(
        self,
        settings: dict[str, Any] | None = None,
        priority_config: dict[str, Any] | None = None,
    ) -> None:
        self.settings = settings or {}
        nav = self.settings.get("navigation") or {}
        battle_cfg = self.settings.get("battle") or nav.get("battle") or {}
        self.battle_cfg = dict(battle_cfg)

        self.prefer_np = bool(
            nav.get("prefer_np_cards", self.battle_cfg.get("prefer_np", True))
        )
        self.skill_mode = str(
            nav.get("skill_mode") or self.battle_cfg.get("skill_mode") or "auto"
        ).lower()
        self.use_class_advantage = bool(
            nav.get("use_class_advantage", self.battle_cfg.get("use_class_advantage", True))
        )
        self.use_attribute_advantage = bool(
            nav.get(
                "use_attribute_advantage",
                self.battle_cfg.get("use_attribute_advantage", True),
            )
        )

        # NP geometry
        self.np_clicks = list(DEFAULT_NP_CLICKS)
        self.np_rois = list(DEFAULT_NP_ROIS)
        custom_np = nav.get("np_clicks") or self.battle_cfg.get("np_clicks")
        if isinstance(custom_np, list) and custom_np:
            self.np_clicks = [(int(p[0]), int(p[1])) for p in custom_np if len(p) >= 2]
        custom_roi = nav.get("np_rois") or self.battle_cfg.get("np_rois")
        if isinstance(custom_roi, list) and custom_roi:
            self.np_rois = [
                (int(r[0]), int(r[1]), int(r[2]), int(r[3]))
                for r in custom_roi
                if len(r) >= 4
            ]

        self.np_ready_threshold = float(
            nav.get("np_ready_color_ratio", self.battle_cfg.get("np_ready_color_ratio", 0.32))
        )
        self.np_ready_v_min = float(
            nav.get("np_ready_v_min", self.battle_cfg.get("np_ready_v_min", 95.0))
        )

        self.priority_config = priority_config or {}
        self.scorer = CardScorer(self.priority_config)
        self.selector = CardSelector(self.scorer, select_count=self.scorer.select_count)
        lr = self.settings.get("logic_resolution") or {}
        self.design_size: tuple[int, int] = (
            int(lr.get("design_width", lr.get("width", DEFAULT_DESIGN_SIZE[0]))),
            int(lr.get("design_height", lr.get("height", DEFAULT_DESIGN_SIZE[1]))),
        )

        self.frontline: list[FrontlineServant] = []
        self.wave_index: int = 0
        self.quest_id: int | None = None
        self.quest_phase: int = 1
        self.quest_waves: list[list[LiveEnemyInfo]] = []
        self.enemies_override: list[LiveEnemyInfo] = []
        self.turn: int = 0
        # skill CD tracking: (slot, skill_index) -> turn last used
        self._skill_last_used: dict[tuple[int, int], int] = {}
        self._skill_cd_default: int = int(
            self.battle_cfg.get("default_skill_cd", 7)
        )
        self._loaded_team_path: str | None = None
        self._class_templates: dict[str, np.ndarray] = {}
        self._load_class_badge_templates()

        # Auto-load team path from navigation config
        team_path = (
            nav.get("party_team_out")
            or self.battle_cfg.get("team")
            or "config/teams/story_live.yaml"
        )
        self.reload_team(str(team_path))

    # ------------------------------------------------------------------ load
    def _load_class_badge_templates(self) -> None:
        root = get_project_root()
        dirs = [
            root / "assets/templates/third_party/fgo_py/class",
            root / "assets/templates/ui",
        ]
        patterns = [
            ("badge_Class{name}.png", True),
            ("class_{name}.png", False),
            ("{name}_1.png", False),
        ]
        name_map = {
            "saber": "Saber",
            "archer": "Archer",
            "lancer": "Lancer",
            "rider": "Rider",
            "caster": "Caster",
            "assassin": "Assassin",
            "berserker": "Berserker",
            "ruler": "Ruler",
            "avenger": "Avenger",
            "alterego": "Alterego",
            "moon cancer": "Mooncancer",
            "foreigner": "Foreigner",
            "shielder": "Shilder",
        }
        for cls, proper in name_map.items():
            for d in dirs:
                for pat, use_proper in patterns:
                    fname = pat.format(name=proper if use_proper else cls.replace(" ", ""))
                    path = d / fname
                    if not path.is_file():
                        # try lower
                        path = d / pat.format(name=cls.replace(" ", ""))
                    if path.is_file():
                        im = cv2.imread(str(path), cv2.IMREAD_COLOR)
                        if im is not None and im.size:
                            self._class_templates[cls] = im
                            break
                if cls in self._class_templates:
                    break
        logger.debug("class badge templates: {}", list(self._class_templates.keys()))

    def reload_team(self, path: str | Path) -> None:
        p = Path(path)
        if not p.is_absolute():
            p = get_project_root() / p
        self._loaded_team_path = str(p)
        if not p.is_file():
            logger.warning("team yaml missing: {}", p)
            self.frontline = []
            return
        try:
            raw = load_yaml(p)
        except Exception as exc:  # noqa: BLE001
            logger.warning("team yaml load fail: {}", exc)
            return
        self._apply_team_dict(raw)

    def _apply_team_dict(self, raw: dict[str, Any]) -> None:
        members = raw.get("servants") or raw.get("party") or raw.get("members") or []
        front: list[FrontlineServant] = []
        slot = 0
        for m in members:
            if not isinstance(m, dict):
                continue
            if m.get("empty"):
                continue
            cno = m.get("collection") or m.get("collectionNo") or m.get("collection_no")
            if cno is None:
                continue
            cno_i = int(cno)
            svt_json = self._load_servant_json(cno_i)
            class_name = normalize_class(
                m.get("className") or m.get("class") or (svt_json or {}).get("className")
            )
            attr = normalize_attribute(
                m.get("attribute") or (svt_json or {}).get("attribute")
            )
            name = str(m.get("name") or (svt_json or {}).get("name") or f"c{cno_i}")
            levels = m.get("skill_levels") or [10, 10, 10]
            levels = [int(x) for x in levels][:3]
            while len(levels) < 3:
                levels.append(10)
            manual_se = m.get("skill_effects") or {}
            effects_list: list[list[dict[str, Any]]] = []
            for si in range(3):
                manual = None
                if isinstance(manual_se, dict):
                    manual = manual_se.get(str(si + 1)) or manual_se.get(si + 1)
                effects_list.append(
                    list(
                        get_skill_effects(
                            collection_no=cno_i,
                            skill_num=si + 1,
                            servant_json=svt_json,
                            manual_effects=list(manual) if manual else None,
                            skill_level=levels[si],
                        )
                    )
                )
            front.append(
                FrontlineServant(
                    slot=slot,
                    collection=cno_i,
                    name=name,
                    class_name=class_name,
                    attribute=attr,
                    skill_levels=levels,
                    skill_effects=effects_list,
                    np_gauge_est=float(m.get("np_gauge", 0) or 0),
                )
            )
            slot += 1
            if slot >= 3:
                break
        self.frontline = front

        qid = raw.get("quest_id") or raw.get("quest") or self.battle_cfg.get("quest_id")
        if isinstance(qid, str) and "_p" in qid:
            # "1000501_p1"
            try:
                parts = qid.split("_p")
                self.quest_id = int(parts[0])
                self.quest_phase = int(parts[1])
            except ValueError:
                self.quest_id = None
        elif qid is not None:
            try:
                self.quest_id = int(qid)
            except (TypeError, ValueError):
                self.quest_id = None
        ph = raw.get("phase") or self.battle_cfg.get("phase")
        if ph is not None:
            try:
                self.quest_phase = int(ph)
            except (TypeError, ValueError):
                pass
        if self.quest_id is not None:
            self._load_quest_enemies(self.quest_id, self.quest_phase)

        # optional battle skill_script from team
        b = raw.get("battle") or {}
        if isinstance(b, dict):
            self.battle_cfg = {**self.battle_cfg, **b}
            if "skill_mode" in b:
                self.skill_mode = str(b["skill_mode"]).lower()

        logger.info(
            "live team loaded frontline={} quest={} p{} skill_mode={}",
            [(s.collection, s.class_name, s.attribute) for s in self.frontline],
            self.quest_id,
            self.quest_phase,
            self.skill_mode,
        )

    def _load_servant_json(self, collection: int) -> dict[str, Any] | None:
        try:
            from core.battle.loader import load_servant_json

            return load_servant_json(collection)
        except Exception:  # noqa: BLE001
            # try index scan
            sdir = get_project_root() / "data" / "servants"
            idx = sdir / "index.json"
            if idx.is_file():
                try:
                    data = json.loads(idx.read_text(encoding="utf-8"))
                    for s in data.get("servants") or []:
                        if int(s.get("collectionNo", -1)) == int(collection):
                            path = sdir / str(s["file"])
                            if path.is_file():
                                return json.loads(path.read_text(encoding="utf-8"))
                except Exception:  # noqa: BLE001
                    return None
            return None

    def _load_quest_enemies(self, quest_id: int, phase: int) -> None:
        self.quest_waves = []
        try:
            from core.battle.loader import load_quest

            quest = load_quest(quest_id, phase)
        except Exception as exc:  # noqa: BLE001
            logger.debug("quest load skip: {}", exc)
            return
        for stage in quest.get("stages") or []:
            wave: list[LiveEnemyInfo] = []
            for e in stage.get("enemies") or []:
                if not isinstance(e, dict):
                    continue
                wave.append(
                    LiveEnemyInfo(
                        class_name=normalize_class(e.get("className")),
                        attribute=normalize_attribute(e.get("attribute")),
                        name=str(e.get("name") or ""),
                    )
                )
            self.quest_waves.append(wave)
        logger.info(
            "quest enemies waves={} first={}",
            len(self.quest_waves),
            [(e.class_name, e.attribute) for e in (self.quest_waves[0] if self.quest_waves else [])],
        )

    # ------------------------------------------------------------------ state
    def on_battle_turn(self, turn: int | None = None) -> None:
        if turn is not None:
            self.turn = int(turn)
        else:
            self.turn += 1

    def on_wave_clear(self) -> None:
        self.wave_index = min(self.wave_index + 1, max(0, len(self.quest_waves) - 1))
        # soft reset skill tracking between waves is optional; keep CDs

    def on_wave_seen(self, wave_number: int) -> bool:
        """Synchronize the policy to the 1-based wave number shown in battle UI."""
        if wave_number < 1:
            return False
        if self.quest_waves and wave_number > len(self.quest_waves):
            return False
        new_index = wave_number - 1
        changed = new_index != self.wave_index
        self.wave_index = new_index
        return changed

    def detect_wave_number(self, image: np.ndarray | None) -> int | None:
        """Read the numerator from the stable ``wave/total`` battle indicator."""
        if image is None or image.size == 0:
            return None
        from core.support.digits import read_number

        ih, iw = image.shape[:2]
        x, y, w, h = scale_roi((1318, 15, 37, 45), self.design_size, (iw, ih))
        patch = image[max(0, y) : min(ih, y + h), max(0, x) : min(iw, x + w)]
        return read_number(
            patch,
            min_digits=1,
            max_digits=1,
            threshold=0.35,
            min_value=1,
            max_value=9,
        )

    def reset_battle(self) -> None:
        self.wave_index = 0
        self.turn = 0
        self._skill_last_used.clear()

    def current_enemies(self) -> list[LiveEnemyInfo]:
        if self.enemies_override:
            return list(self.enemies_override)
        if self.quest_waves:
            wi = min(self.wave_index, len(self.quest_waves) - 1)
            return list(self.quest_waves[wi])
        return []

    def focus_enemy(self) -> LiveEnemyInfo | None:
        enemies = self.current_enemies()
        return enemies[0] if enemies else None

    # ------------------------------------------------------------------ NP
    def detect_np_ready(self, image: np.ndarray) -> list[bool]:
        """检测上方 3 个宝具槽是否可点（满 NP 时立绘区域高饱和/高亮）。"""
        if image is None or image.size == 0:
            return [False, False, False]
        flags: list[bool] = []
        hsv = cv2.cvtColor(image, cv2.COLOR_BGR2HSV)
        ih, iw = image.shape[:2]
        for i, roi in enumerate(self.np_rois[:3]):
            x, y, w, h = scale_roi(roi, self.design_size, (iw, ih))
            x1 = min(image.shape[1], x + w)
            y1 = min(image.shape[0], y + h)
            x0 = max(0, x)
            y0 = max(0, y)
            patch = hsv[y0:y1, x0:x1]
            if patch.size == 0:
                flags.append(False)
                continue
            # colorful + bright pixels (NP portrait ready vs empty dark slot)
            mask = (patch[:, :, 1] > 70) & (patch[:, :, 2] > self.np_ready_v_min)
            ratio = float(mask.mean())
            v_mean = float(patch[:, :, 2].mean())
            ready = ratio >= self.np_ready_threshold and v_mean >= self.np_ready_v_min
            flags.append(ready)
            logger.debug(
                "NP slot{} ready={} ratio={:.2f} V={:.0f}",
                i,
                ready,
                ratio,
                v_mean,
            )
        while len(flags) < 3:
            flags.append(False)
        return flags[:3]

    def np_click_points(self, ready: list[bool] | None = None) -> list[tuple[int, int]]:
        pts: list[tuple[int, int]] = []
        for i, pt in enumerate(self.np_clicks[:3]):
            if ready is None or (i < len(ready) and ready[i]):
                pts.append((int(pt[0]), int(pt[1])))
        return pts

    # ------------------------------------------------------------------ skills
    def plan_skills(self, *, turn: int | None = None) -> list[SkillPlanItem]:
        """根据 skill_mode / 效果启发式生成本回合技能点击序列。"""
        if turn is not None:
            self.turn = int(turn)
        mode = self.skill_mode
        if mode in ("off", "none", "false", "0"):
            return []
        if mode == "all":
            # 兼容旧行为：前排全技能
            items: list[SkillPlanItem] = []
            for svt in self.frontline:
                for si in range(3):
                    if self._skill_on_cd(svt.slot, si):
                        continue
                    # 不要默认点击从者立绘作为目标：自身/全体技能没有目标面板，
                    # 盲点会打开从者详情。只有明确的 ally 目标才填 target_slot。
                    items.append(SkillPlanItem(svt.slot, si, reason="all"))
            return items
        if mode == "script":
            return self._plan_skills_script()
        # auto
        return self._plan_skills_auto()

    def _skill_on_cd(self, slot: int, skill_index: int) -> bool:
        key = (slot, skill_index)
        last = self._skill_last_used.get(key)
        if last is None:
            return False
        return (self.turn - last) < self._skill_cd_default

    def mark_skills_used(self, items: list[SkillPlanItem]) -> None:
        for it in items:
            self._skill_last_used[(it.servant_slot, it.skill_index)] = self.turn

    def _plan_skills_script(self) -> list[SkillPlanItem]:
        script = self.battle_cfg.get("skill_script") or []
        items: list[SkillPlanItem] = []
        if not isinstance(script, list):
            return items
        # support either per-turn maps or flat list
        for entry in script:
            if not isinstance(entry, dict):
                continue
            t = entry.get("turn")
            if t is not None and int(t) != int(self.turn):
                continue
            skills = entry.get("skills") or []
            for sk in skills:
                if isinstance(sk, (list, tuple)) and len(sk) >= 2:
                    items.append(
                        SkillPlanItem(
                            servant_slot=int(sk[0]),
                            skill_index=int(sk[1]),
                            target_slot=int(sk[2]) if len(sk) >= 3 else None,
                            reason="script",
                        )
                    )
            if t is not None:
                break
        return items

    def _plan_skills_auto(self) -> list[SkillPlanItem]:
        """效果启发式：充 NP → 加攻/色卡 → 其它；每从者每回合最多 2 个，全局最多 6。"""
        candidates: list[tuple[float, SkillPlanItem]] = []
        for svt in self.frontline:
            for si, effects in enumerate(svt.skill_effects):
                if self._skill_on_cd(svt.slot, si):
                    continue
                if not effects:
                    # 无数据时仍给低优先级，避免完全不放
                    candidates.append(
                        (
                            2.0,
                            SkillPlanItem(
                                svt.slot, si, reason="unknown_fx"
                            ),
                        )
                    )
                    continue
                score, target = self._score_skill(svt, effects)
                if score <= 0:
                    continue
                candidates.append(
                    (
                        score,
                        SkillPlanItem(
                            svt.slot,
                            si,
                            target_slot=target,
                            reason=f"auto={score:.1f}",
                        ),
                    )
                )
        candidates.sort(key=lambda x: -x[0])
        used_per_svt: dict[int, int] = {}
        out: list[SkillPlanItem] = []
        for score, item in candidates:
            n = used_per_svt.get(item.servant_slot, 0)
            if n >= 2:
                continue
            if len(out) >= 6:
                break
            out.append(item)
            used_per_svt[item.servant_slot] = n + 1
        # 稳定顺序：从左到右技能 1→3，避免乱点动画打架
        out.sort(key=lambda x: (x.servant_slot, x.skill_index))
        return out

    def _score_skill(
        self, svt: FrontlineServant, effects: list[dict[str, Any]]
    ) -> tuple[float, int | None]:
        score = 0.0
        # None 表示技能释放后不需要点目标。自身、队伍/全体技能都会走这里；
        # 只有明确的 ally/ptone/other_ally 才需要弹出目标选择面板。
        target: int | None = None
        has_np_charge = False
        has_atk = False
        has_card = False
        for e in effects:
            t = str(e.get("type", "")).lower()
            val = float(e.get("value", 0) or 0)
            tgt = str(e.get("target", "self")).lower()
            if t in ("np_charge", "np", "charge", "gain_np"):
                has_np_charge = True
                need = max(0.0, 100.0 - svt.np_gauge_est)
                score += 20.0 + min(need, abs(val)) * 0.5
                if tgt in ("party", "ptall"):
                    score += 10.0
            elif t in ("atk_mod", "atk", "attack", "upatk"):
                has_atk = True
                score += 15.0 + abs(val) * 40.0
            elif "card" in t or t in (
                "buster",
                "arts",
                "quick",
                "card_buster",
                "card_arts",
                "card_quick",
            ):
                has_card = True
                score += 12.0 + abs(val) * 30.0
            elif t in ("crit_damage", "crit_damage_mod", "crit_dmg", "upcriticaldamage"):
                score += 8.0 + abs(val) * 20.0
            elif t in (
                "stars_per_turn",
                "star_absorb",
                "star_absorb_mod",
                "gain_stars",
                "stars",
            ):
                score += 6.0
            elif t in ("skill_charge", "shorten_skill"):
                score += 5.0
            elif t in ("np_damage", "np_damage_mod", "upnpdamage"):
                score += 14.0 + abs(val) * 25.0
            else:
                score += 3.0

            if tgt in ("ally", "ptone", "other_ally"):
                # 选 ATK 未知时：优先 slot0（通常主 C）
                target = self._best_ally_slot()
            # self / party / all 均不需要 UI 目标点击；保留已有 ally 目标。

        if has_np_charge and not has_atk and not has_card and svt.np_gauge_est >= 100:
            score *= 0.15
        return score, target

    def _best_ally_slot(self) -> int:
        if not self.frontline:
            return 0
        # Prefer first non-empty (main damage)
        return self.frontline[0].slot

    def skill_point_index(self, servant_slot: int, skill_index: int) -> int:
        """Map to DEFAULT_SKILL_POINTS linear index 0–8."""
        return int(servant_slot) * 3 + int(skill_index)

    # ------------------------------------------------------------------ cards + advantage
    def annotate_cards(
        self,
        colors: list[tuple[CardColor, float]],
        *,
        image: np.ndarray | None = None,
        card_rois: list | None = None,
        servant_ids: list[str | None] | None = None,
    ) -> list[CardInfo]:
        """Build CardInfo list with class/attribute advantage flags."""
        enemies = self.current_enemies()
        # vision fallback for enemy classes
        if image is not None and self.use_class_advantage:
            vis = self.detect_enemy_classes(image)
            if vis:
                # merge: prefer vision class names onto first N enemies
                merged: list[LiveEnemyInfo] = []
                for i, cls in enumerate(vis):
                    base = enemies[i] if i < len(enemies) else LiveEnemyInfo()
                    merged.append(
                        LiveEnemyInfo(
                            class_name=cls or base.class_name,
                            attribute=base.attribute,
                            name=base.name,
                        )
                    )
                if len(enemies) > len(merged):
                    merged.extend(enemies[len(merged) :])
                enemies = merged or enemies

        focus = enemies[0] if enemies else None
        # card servant class via badge or team heuristic
        card_classes: list[str | None] = [None] * len(colors)
        card_attrs: list[str | None] = [None] * len(colors)
        if image is not None and card_rois is not None:
            ih, iw = image.shape[:2]
            for i, roi in enumerate(card_rois[: len(colors)]):
                scaled = scale_roi(roi, self.design_size, (iw, ih))
                cls = self.detect_class_in_roi(image, scaled)
                card_classes[i] = cls or None

        # If badge failed, try assign by matching known frontline only when unique class
        front_classes = [s.class_name for s in self.frontline if s.class_name]
        unique_front = list(dict.fromkeys(front_classes))

        cards: list[CardInfo] = []
        for i, (col, conf) in enumerate(colors):
            color = col.value if hasattr(col, "value") else str(col)
            sid = None
            if servant_ids and i < len(servant_ids):
                sid = servant_ids[i]
            cls = card_classes[i]
            attr = card_attrs[i]
            if not cls and len(unique_front) == 1:
                cls = unique_front[0]
                # same for attribute if single
                attrs = [s.attribute for s in self.frontline if s.attribute]
                if len(set(attrs)) == 1:
                    attr = attrs[0]
            # match servant_id to frontline collection/name
            if sid and not cls:
                for s in self.frontline:
                    if sid in (str(s.collection), s.name):
                        cls = s.class_name
                        attr = s.attribute
                        break
            # Unknown ownership stays neutral. Applying the best frontline matchup to
            # every unknown card makes mixed-class parties score all cards identically.
            class_adv = False
            class_dis = False
            attr_adv = False
            attr_dis = False
            if focus and self.use_class_advantage:
                if cls:
                    m = class_advantage(cls, focus.class_name)
                    if m >= 1.5:
                        class_adv = True
                    elif m <= 0.5:
                        class_dis = True
            if focus and self.use_attribute_advantage:
                if attr and focus.attribute:
                    ma = attribute_advantage(attr, focus.attribute)
                    if ma >= 1.1:
                        attr_adv = True
                    elif ma <= 0.9:
                        attr_dis = True

            cards.append(
                CardInfo(
                    index=i,
                    color=color,
                    is_np=False,
                    servant_id=sid or (cls or None),
                    crit_stars=0,
                    class_advantage=class_adv,
                    class_disadvantage=class_dis,
                    attribute_advantage=attr_adv,
                    attribute_disadvantage=attr_dis,
                )
            )
        return cards

    def select_card_indices(
        self,
        colors: list[tuple[CardColor, float]],
        *,
        image: np.ndarray | None = None,
        card_rois: list | None = None,
        count: int = 3,
    ) -> list[int]:
        """Return ordered command-card indices using scorer (with advantage)."""
        infos = self.annotate_cards(colors, image=image, card_rois=card_rois)
        if len(infos) < count:
            return list(range(min(count, len(infos))))
        # unknown colors get low score already
        try:
            selected = self.selector.select(infos)
            return [c.index for c in selected]
        except Exception as exc:  # noqa: BLE001
            logger.warning("selector failed, fallback B>A>Q: {}", exc)
            order = {"buster": 0, "arts": 1, "quick": 2, "unknown": 9}
            ranked = sorted(
                enumerate(colors),
                key=lambda it: (
                    order.get(
                        it[1][0].value if hasattr(it[1][0], "value") else str(it[1][0]),
                        9,
                    ),
                    -it[1][1],
                    it[0],
                ),
            )
            return [i for i, _ in ranked[:count]]

    # ------------------------------------------------------------------ vision class
    def detect_class_in_roi(
        self, image: np.ndarray, roi: tuple[int, int, int, int] | list[int]
    ) -> str | None:
        if not self._class_templates:
            return None
        x, y, w, h = [int(v) for v in roi[:4]]
        patch = image[max(0, y) : y + h, max(0, x) : x + w]
        if patch.size == 0:
            return None
        best_cls = None
        best_val = 0.55
        # class icon often bottom-left of card
        sub_rois = [
            patch,
            patch[int(h * 0.55) : h, 0 : int(w * 0.45)] if h > 10 and w > 10 else patch,
            patch[0 : int(h * 0.45), 0 : int(w * 0.45)] if h > 10 and w > 10 else patch,
        ]
        for cls, templ in self._class_templates.items():
            if templ is None or templ.size == 0:
                continue
            th, tw = templ.shape[:2]
            for sub in sub_rois:
                sh, sw = sub.shape[:2]
                if sh < 8 or sw < 8:
                    continue
                # multi-scale
                for scale in (0.35, 0.5, 0.7, 1.0, 1.3):
                    nw, nh = int(tw * scale), int(th * scale)
                    if nw < 8 or nh < 8 or nw >= sw or nh >= sh:
                        continue
                    t2 = cv2.resize(templ, (nw, nh), interpolation=cv2.INTER_AREA)
                    try:
                        res = cv2.matchTemplate(sub, t2, cv2.TM_CCOEFF_NORMED)
                        _, max_v, _, _ = cv2.minMaxLoc(res)
                    except cv2.error:
                        continue
                    if max_v > best_val:
                        best_val = float(max_v)
                        best_cls = cls
        return best_cls

    def detect_enemy_classes(self, image: np.ndarray) -> list[str]:
        x, y, w, h = DEFAULT_ENEMY_CLASS_ROI
        roi = (x, y, w, h)
        # try whole enemy band; return up to 3 best distinct? simplified: scan thirds
        found: list[str] = []
        third = w // 3
        for i in range(3):
            sub = (x + i * third, y, third, h)
            cls = self.detect_class_in_roi(image, sub)
            if cls:
                found.append(cls)
        return found
