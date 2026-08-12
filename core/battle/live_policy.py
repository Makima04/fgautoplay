"""实机战斗策略：宝具、职阶/属性克制、技能效果启发式。

Live battle policy: NP slots, class/attribute advantage, skill effect heuristics.

Does not replace the offline sim — it bridges vision + team/quest data into
action selection for the navigation loop.
"""

from __future__ import annotations

import json
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Sequence

import cv2
import numpy as np

from core.battle.formulas import attribute_advantage, class_advantage
from core.battle.scorer import CardScorer
from core.battle.selector import CardSelector
from core.battle.skill_target_index import (
    effects_suggest_ally_target,
    skill_ui_target,
)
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
    is_support: bool = False


@dataclass
class SkillPlanItem:
    servant_slot: int
    skill_index: int  # 0–2
    target_slot: int | None = None  # ally frontline slot for target skills
    reason: str = ""
    # 索引/效果表明需要友方选人，但尚未指定 slot 时，执行层用默认槽 + 截图保底
    expect_ally_target: bool = False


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

        # 略抬高默认阈值，减少未满 NP 时三槽齐点
        self.np_ready_threshold = float(
            nav.get("np_ready_color_ratio", self.battle_cfg.get("np_ready_color_ratio", 0.40))
        )
        self.np_ready_v_min = float(
            nav.get("np_ready_v_min", self.battle_cfg.get("np_ready_v_min", 110.0))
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
        # wave OCR temporal buffer (recent raw readings for vote/median)
        self._wave_raw_hist: list[int] = []
        self._wave_confirmed: int | None = None
        # skill CD tracking: (slot, skill_index) -> turn last used
        self._skill_last_used: dict[tuple[int, int], int] = {}
        self._skill_cd_default: int = int(
            self.battle_cfg.get("default_skill_cd", 7)
        )
        self._loaded_team_path: str | None = None
        self._class_templates: dict[str, np.ndarray] = {}
        self._load_class_badge_templates()

        # 战场模拟接管（模式 B 精简）：技能/选卡走 sim planner
        self.use_sim_planner = bool(
            nav.get("use_sim_planner", self.battle_cfg.get("use_sim_planner", False))
        )
        self._live_sim: Any | None = None
        # 卡面/敌方视觉
        self.use_card_vision = bool(
            nav.get("use_card_vision", self.battle_cfg.get("use_card_vision", True))
        )
        self.use_enemy_vision = bool(
            nav.get("use_enemy_vision", self.battle_cfg.get("use_enemy_vision", True))
        )
        self._card_vision: Any | None = None
        self._enemy_vision: Any | None = None
        self._last_identified_cards: list[Any] | None = None
        self._last_enemy_obs: Any | None = None
        # 技能阶段同步的 NP 就绪（进指令卡前保留，供 plan / 假阴性兜底）
        self._skill_phase_np_ready: list[bool] = [False, False, False]
        self._skill_phase_np_gauges: list[float] = [0.0, 0.0, 0.0]

        # Auto-load team path from navigation config
        team_path = (
            nav.get("party_team_out")
            or self.battle_cfg.get("team")
            or "config/teams/story_live.yaml"
        )
        self.reload_team(str(team_path))
        if self.use_sim_planner:
            self._ensure_live_sim()
        self._init_vision_helpers()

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
            # 0/None = 未识别，战斗按满技估（避免 skill_levels:[0,0,0] 把效果算没）
            levels = [
                (int(x) if x is not None and int(x) > 0 else 10) for x in levels
            ][:3]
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
                    is_support=bool(
                        m.get("is_support")
                        or m.get("support")
                        or m.get("isSupport")
                        or m.get("friend")
                    ),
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

    # ------------------------------------------------------------------ vision
    def _init_vision_helpers(self) -> None:
        if self.use_card_vision and self._card_vision is None:
            try:
                from core.battle.card_vision import CommandCardVision
                from core.utils.config import get_project_root

                cap = get_project_root() / "artifacts" / "live_test" / "card_faces"
                self._card_vision = CommandCardVision(capture_dir=cap)
                meta = [
                    {
                        "collection": s.collection,
                        "name": s.name,
                        "className": s.class_name,
                        "is_support": bool(getattr(s, "is_support", False)),
                    }
                    for s in self.frontline
                ]
                self._card_vision.set_frontline_meta(meta)
            except Exception as exc:  # noqa: BLE001
                logger.warning("card_vision init fail: {}", exc)
                self._card_vision = None
        if self.use_enemy_vision and self._enemy_vision is None:
            try:
                from core.battle.enemy_vision import EnemyFieldVision

                self._enemy_vision = EnemyFieldVision()
            except Exception as exc:  # noqa: BLE001
                logger.warning("enemy_vision init fail: {}", exc)
                self._enemy_vision = None

    def capture_frontline_faces(self, image: np.ndarray, *, skill_phase: bool = True) -> int:
        """技能阶段抓取前排立绘参考，供指令卡归属。"""
        self._init_vision_helpers()
        if self._card_vision is None or image is None:
            return 0
        return int(self._card_vision.capture_frontline_refs(image, skill_phase=skill_phase))

    def observe_enemies(self, image: np.ndarray) -> Any | None:
        """读敌方存活/血条，缓存到 ``_last_enemy_obs``。"""
        self._init_vision_helpers()
        if self._enemy_vision is None or image is None:
            return None
        quest = self.current_enemies()
        qdicts = [
            {
                "name": e.name,
                "className": e.class_name,
                "attribute": e.attribute,
            }
            for e in quest
        ]
        # max hp：优先 quest 数据；sim 占位超大值（dummy）不用
        max_hps = None
        sim = self._live_sim
        if sim is not None:
            try:
                ens = sim.current_enemies()
                cand = [float(e.max_hp or e.hp or 0) for e in ens]
                # 过滤 dummy（LiveSim 无 quest 时常用 1e5）
                if cand and all(500 <= h <= 50_000 for h in cand):
                    max_hps = cand
            except Exception:  # noqa: BLE001
                max_hps = None
        obs = self._enemy_vision.observe(
            image, max_hps=max_hps, quest_enemies=qdicts or None
        )
        self._last_enemy_obs = obs
        if sim is not None:
            try:
                sim.sync_enemies_from_vision(obs)
            except Exception as exc:  # noqa: BLE001
                logger.debug("sim enemy sync: {}", exc)
        return obs

    def identify_command_cards(
        self,
        image: np.ndarray,
        colors: list[tuple[CardColor, float]] | None = None,
    ) -> list[Any]:
        """指令卡立绘归属 + 助战标记。"""
        self._init_vision_helpers()
        if self._card_vision is None or image is None:
            return []
        ids = self._card_vision.identify_hand(image, colors=colors or [], save_crops=True)
        self._last_identified_cards = list(ids)
        return ids

    # ------------------------------------------------------------------ sim
    def _ensure_live_sim(self) -> Any | None:
        """懒加载 LiveSimController；失败时保持 None 并降级旧策略。"""
        if self._live_sim is not None:
            return self._live_sim
        if not self.use_sim_planner:
            return None
        try:
            from core.battle.live_sim import LiveSimController

            team = self._loaded_team_path or "config/teams/story_live.yaml"
            self._live_sim = LiveSimController(
                team,
                quest_id=self.quest_id,
                phase=self.quest_phase,
                settings=self.settings,
            )
            logger.info(
                "live_sim attached quest={} p{} summary={}",
                self.quest_id,
                self.quest_phase,
                self._live_sim.plan_summary().splitlines()[0]
                if self._live_sim.plan_summary()
                else "",
            )
        except Exception as exc:  # noqa: BLE001
            logger.warning("live_sim init failed, fallback heuristics: {}", exc)
            self._live_sim = None
        return self._live_sim

    # ------------------------------------------------------------------ state
    def on_battle_turn(self, turn: int | None = None) -> None:
        if turn is not None:
            self.turn = int(turn)
        else:
            self.turn += 1
        sim = self._ensure_live_sim() if self.use_sim_planner else None
        if sim is not None:
            sim.on_turn(self.turn)

    def on_wave_clear(self) -> None:
        self.wave_index = min(self.wave_index + 1, max(0, len(self.quest_waves) - 1))
        # soft reset skill tracking between waves is optional; keep CDs

    def _wave_max_allowed(self) -> int:
        """Story waves are usually 1–3; allow up to 5 without quest data."""
        if self.quest_waves:
            return max(1, min(5, len(self.quest_waves)))
        return 5

    def on_wave_seen(self, wave_number: int) -> bool:
        """Synchronize policy to 1-based wave. Return True only on *confirmed increase*.

        Decreases / flicker / impossible jumps do not clear skills or advance sim.
        """
        if wave_number < 1:
            return False
        max_w = self._wave_max_allowed()
        if wave_number > max_w:
            return False
        if self.quest_waves and wave_number > len(self.quest_waves):
            return False
        new_index = wave_number - 1
        # only advance on increase (never jump backwards from OCR flicker)
        if new_index < self.wave_index:
            logger.debug(
                "on_wave_seen ignore decrease {}→{}",
                self.wave_index + 1,
                wave_number,
            )
            return False
        changed = new_index > self.wave_index
        if new_index != self.wave_index:
            self.wave_index = new_index
            self._wave_confirmed = wave_number
            if changed:
                sim = self._ensure_live_sim() if self.use_sim_planner else None
                if sim is not None:
                    sim.on_wave(wave_number)
        elif self._wave_confirmed is None:
            self._wave_confirmed = wave_number
        return changed

    def detect_wave_number(self, image: np.ndarray | None) -> int | None:
        """Read ``wave/total`` with temporal vote + impossible-jump rejection."""
        if image is None or image.size == 0:
            return None
        from core.support.digits import read_number

        ih, iw = image.shape[:2]
        x, y, w, h = scale_roi((1318, 15, 37, 45), self.design_size, (iw, ih))
        patch = image[max(0, y) : min(ih, y + h), max(0, x) : min(iw, x + w)]
        raw = read_number(
            patch,
            min_digits=1,
            max_digits=1,
            threshold=0.35,
            min_value=1,
            max_value=9,
        )
        if raw is None:
            return self._wave_confirmed

        max_w = self._wave_max_allowed()
        # hard reject out-of-range (e.g. OCR 7 on 3-wave story)
        if raw < 1 or raw > max_w:
            if self._wave_confirmed is None:
                # opening flicker: story default wave 1 so first-turn skills can run
                logger.info("wave OCR reject out-of-range raw={} → default 1", raw)
                return 1
            logger.info("wave OCR reject out-of-range raw={}", raw)
            return self._wave_confirmed

        confirmed = self._wave_confirmed
        if confirmed is None and self.wave_index >= 0:
            # wave_index starts 0 before any reading; don't invent confirmed=1 yet
            confirmed = self.wave_index + 1 if self.wave_index > 0 else None

        # always record raw once, then vote
        self._wave_raw_hist.append(int(raw))
        self._wave_raw_hist = self._wave_raw_hist[-5:]

        # reject impossible jumps (1→7) unless buffered votes agree
        if confirmed is not None and raw > confirmed + 1:
            votes = sum(1 for v in self._wave_raw_hist if v == raw)
            if votes < 3:
                logger.info(
                    "wave OCR jump {}→{} rejected (votes={}/{})",
                    confirmed,
                    raw,
                    votes,
                    len(self._wave_raw_hist),
                )
                return confirmed
        elif confirmed is not None and raw < confirmed:
            # wave never decreases mid-battle
            votes = sum(1 for v in self._wave_raw_hist if v == raw)
            if votes < 3:
                return confirmed

        # median / mode over recent frames
        hist = list(self._wave_raw_hist)
        if len(hist) >= 3:
            med = int(np.median(np.array(hist, dtype=np.int32)))
            # prefer value that appears most if tied with median
            from collections import Counter

            mode_val, mode_n = Counter(hist).most_common(1)[0]
            if mode_n >= 2:
                voted = int(mode_val)
            else:
                voted = med
        else:
            voted = int(raw)

        # second clamp after vote
        if voted < 1 or voted > max_w:
            return confirmed
        if confirmed is not None and voted > confirmed + 1:
            # still a jump: need strong agreement
            if hist.count(voted) < 3:
                return confirmed
        if confirmed is not None and voted < confirmed:
            if hist.count(voted) < 3:
                return confirmed
        return voted

    def reset_battle(self) -> None:
        self.wave_index = 0
        self.turn = 0
        self._wave_raw_hist.clear()
        self._wave_confirmed = None
        self._skill_last_used.clear()
        if self.use_sim_planner:
            self._live_sim = None
            self._ensure_live_sim()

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

    def apply_np_vision_context(self, nav: Any) -> None:
        """把本场 face 样本 + 技能阶段 NP 同步到 NavigationActions。"""
        setter = getattr(nav, "set_np_vision_context", None)
        if not callable(setter):
            return
        samples: list[Any] = []
        by_slot: dict[int, list[Any]] = {}
        cv = self._card_vision
        if cv is not None:
            for r in getattr(cv, "refs", []) or []:
                for face in getattr(r, "face_samples", []) or []:
                    if face is None or getattr(face, "size", 0) == 0:
                        continue
                    samples.append(face)
                    by_slot.setdefault(int(r.slot), []).append(face)
        setter(
            face_samples=samples,
            face_by_slot=by_slot,
            skill_gauges=self._skill_phase_np_gauges,
            skill_ready=self._skill_phase_np_ready,
        )

    # ------------------------------------------------------------------ NP
    def detect_np_ready(self, image: np.ndarray) -> list[bool]:
        """指令阶段宝具就绪：立绘匹配 +（技能阶段 ≥100 或 bar）。无样本不高亮即 ready。"""
        if image is None or getattr(image, "size", 0) == 0:
            return [False, False, False]
        try:
            from core.navigation.actions import NavigationActions

            class _D:
                def __init__(self, im: np.ndarray, design: tuple[int, int]):
                    self._im = im
                    self._design = design

                def screenshot(self) -> np.ndarray:
                    return self._im

                def get_design_size(self) -> tuple[int, int]:
                    return self._design

                def click_logic(self, *a: Any, **k: Any) -> None:
                    return None

            nav = NavigationActions(_D(image, self.design_size), settings=self.settings)
            nav.np_clicks = list(self.np_clicks)
            nav.np_rois = list(self.np_rois)
            self.apply_np_vision_context(nav)
            return list(nav.detect_np_slots_ready(image))
        except Exception as exc:  # noqa: BLE001
            logger.debug("detect_np_ready dual-insurance fail: {}", exc)
            return [False, False, False]

    def sync_np_from_skill_phase(
        self,
        image: np.ndarray | None = None,
        *,
        gauges: Sequence[float] | None = None,
        ready: Sequence[bool] | None = None,
        nav: Any | None = None,
    ) -> list[bool]:
        """技能阶段同步 NP 到 frontline 估计与 LiveSim。

        可传入已算好的 gauges/ready，或 image（经 nav.detect_skill_phase_np）。
        返回 ready_ge_100 列表。
        """
        if gauges is None or ready is None:
            gauges_out: list[float] | None = None
            ready_out: list[bool] | None = None
            if image is not None:
                try:
                    if nav is not None and hasattr(nav, "detect_skill_phase_np"):
                        gauges_out, ready_out = nav.detect_skill_phase_np(image)
                    else:
                        from core.navigation.actions import NavigationActions

                        class _D:
                            def __init__(self, im: np.ndarray, design: tuple[int, int]):
                                self._im = im
                                self._design = design

                            def screenshot(self) -> np.ndarray:
                                return self._im

                            def get_design_size(self) -> tuple[int, int]:
                                return self._design

                            def click_logic(self, *a: Any, **k: Any) -> None:
                                return None

                        tmp = NavigationActions(
                            _D(image, self.design_size), settings=self.settings
                        )
                        gauges_out, ready_out = tmp.detect_skill_phase_np(image)
                except Exception as exc:  # noqa: BLE001
                    logger.warning("detect_skill_phase_np failed: {}", exc)
            gauges = gauges_out if gauges_out is not None else (gauges or [0.0, 0.0, 0.0])
            ready = ready_out if ready_out is not None else (ready or [False, False, False])

        gauges_l = [float(g) for g in list(gauges)[:3]]
        while len(gauges_l) < 3:
            gauges_l.append(0.0)
        ready_l = [bool(r) for r in list(ready)[:3]]
        while len(ready_l) < 3:
            ready_l.append(False)
        for i, g in enumerate(gauges_l):
            if g >= 100.0:
                ready_l[i] = True

        self._skill_phase_np_gauges = gauges_l
        self._skill_phase_np_ready = ready_l

        for svt in self.frontline:
            slot = int(svt.slot)
            if 0 <= slot < 3:
                g = gauges_l[slot]
                if g > svt.np_gauge_est:
                    svt.np_gauge_est = g
                elif ready_l[slot] and svt.np_gauge_est < 100.0:
                    svt.np_gauge_est = 100.0

        sim = self._live_sim
        if sim is None and self.use_sim_planner:
            sim = self._ensure_live_sim()
        if sim is not None and hasattr(sim, "sync_np_from_skill_phase"):
            try:
                sim.sync_np_from_skill_phase(gauges=gauges_l, ready=ready_l)
            except Exception as exc:  # noqa: BLE001
                logger.debug("live_sim skill-phase NP sync: {}", exc)

        logger.info(
            "policy skill-phase NP gauges={} ready={}",
            [round(g) for g in gauges_l],
            ready_l,
        )
        return ready_l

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
            # 兼容旧行为：前排全技能；索引标明需友方选人时填默认目标
            items: list[SkillPlanItem] = []
            for svt in self.frontline:
                for si in range(3):
                    if self._skill_on_cd(svt.slot, si):
                        continue
                    items.append(self._make_skill_plan_item(svt, si, reason="all"))
            return items
        if mode == "script":
            return self._plan_skills_script()
        # auto：优先 sim planner
        if self.use_sim_planner:
            sim = self._ensure_live_sim()
            if sim is not None:
                try:
                    items = sim.plan_skills(turn=self.turn)
                    if items:
                        return items
                    logger.info("sim plan_skills empty, fallback heuristics")
                except Exception as exc:  # noqa: BLE001
                    logger.warning("sim plan_skills error: {}", exc)
        return self._plan_skills_auto()

    def _ally_ui_needed(
        self, svt: FrontlineServant, skill_index: int, effects: list[dict] | None
    ) -> bool:
        """效果 target=ally 或技能索引 ui_target=ally/mixed → 需要友方选人。"""
        if effects_suggest_ally_target(effects):
            return True
        kind = skill_ui_target(svt.collection, skill_index + 1)
        return kind in ("ally", "mixed")

    def _make_skill_plan_item(
        self,
        svt: FrontlineServant,
        skill_index: int,
        *,
        reason: str,
        effects: list[dict] | None = None,
        target_slot: int | None = None,
        score: float | None = None,
    ) -> SkillPlanItem:
        fx = effects
        if fx is None and skill_index < len(svt.skill_effects):
            fx = svt.skill_effects[skill_index]
        need = self._ally_ui_needed(svt, skill_index, fx)
        tgt = target_slot
        if need and tgt is None:
            tgt = self._best_ally_slot()
        r = reason if score is None else f"{reason}={score:.1f}"
        return SkillPlanItem(
            servant_slot=svt.slot,
            skill_index=skill_index,
            target_slot=tgt,
            reason=r,
            expect_ally_target=need,
        )

    def _skill_on_cd(self, slot: int, skill_index: int) -> bool:
        key = (slot, skill_index)
        last = self._skill_last_used.get(key)
        if last is None:
            return False
        return (self.turn - last) < self._skill_cd_default

    def mark_skills_used(self, items: list[SkillPlanItem]) -> None:
        used: list[SkillPlanItem] = []
        for it in items:
            if hasattr(it, "servant_slot"):
                slot, si = int(it.servant_slot), int(it.skill_index)
                used.append(it)
            elif isinstance(it, (list, tuple)) and len(it) >= 2:
                slot, si = int(it[0]), int(it[1])
            else:
                continue
            self._skill_last_used[(slot, si)] = self.turn
        sim = self._live_sim if self.use_sim_planner else None
        if sim is not None and used:
            try:
                sim.mark_skills_used(used)
            except Exception as exc:  # noqa: BLE001
                logger.debug("sim mark_skills_used: {}", exc)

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
                    # 无数据时仍给低优先级；索引可补选人信息
                    candidates.append(
                        (
                            2.0,
                            self._make_skill_plan_item(
                                svt, si, reason="unknown_fx", effects=[]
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
                        self._make_skill_plan_item(
                            svt,
                            si,
                            reason="auto",
                            effects=effects,
                            target_slot=target,
                            score=score,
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
        # 只有明确的 ally/ptone/other_ally 或索引 ally 才需要弹出目标选择面板。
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
            elif t in ("atk_mod", "atk", "upatk") or (
                t in ("attack", "attackafterfunction", "damagefunction")
                and abs(val) <= 3.0
            ):
                av = abs(val)
                if t in ("atk_mod", "atk", "upatk") and av > 300.0:
                    score += 8.0
                else:
                    has_atk = True
                    mod = av if av <= 3.0 else av / 100.0
                    score += 15.0 + mod * 40.0
            elif t in ("attack", "attackafterfunction", "damagefunction"):
                # 大数值是伤害函数，不是 ATK buff（Ciel s2 ≈ 2000+）
                score += 8.0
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

            if tgt in ("ally", "ptone", "other_ally", "ptother", "ptanother"):
                # 选 ATK 未知时：优先 slot0（通常主 C）
                target = self._best_ally_slot()
            # self / party / all 均不需要 UI 目标点击；保留已有 ally 目标。
            # 索引先验在 _make_skill_plan_item / _ally_ui_needed 中补全。

        if has_np_charge and not has_atk and not has_card and svt.np_gauge_est >= 100:
            score *= 0.15
        if has_atk or has_card or has_np_charge:
            col = getattr(svt, "collection", None)
            cls = str(getattr(svt, "class_name", "") or "").lower()
            if col == 355 or (bool(getattr(svt, "is_support", False)) and cls == "berserker"):
                score *= 1.4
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

    def plan_attack(
        self,
        colors: list[tuple[CardColor, float]],
        *,
        image: np.ndarray | None = None,
        card_rois: list | None = None,
        count: int = 3,
        np_ready: list[bool] | None = None,
        allow_np: bool = True,
    ) -> Any:
        """完整出卡计划：``np_slots`` + ``command_indices``（sim 优先）。

        ``play_command_cards`` 应先按 ``np_slots`` 点宝具，再点指令卡，
        避免 ``select_card_indices`` 丢弃 sim 的宝具计划。
        """
        from core.battle.live_sim import LiveCardPick

        count = max(0, min(int(count), 5, len(colors) or 5))
        if count <= 0:
            return LiveCardPick()

        identified = None
        enemy_obs = None
        if image is not None:
            try:
                if self.use_enemy_vision:
                    enemy_obs = self.observe_enemies(image)
            except Exception as exc:  # noqa: BLE001
                logger.debug("enemy vision: {}", exc)
            try:
                if self.use_card_vision:
                    identified = self.identify_command_cards(image, colors)
            except Exception as exc:  # noqa: BLE001
                logger.debug("card vision: {}", exc)

        if self.use_sim_planner:
            sim = self._ensure_live_sim()
            if sim is not None:
                try:
                    if np_ready is None and image is not None and allow_np:
                        np_ready = self.detect_np_ready(image)
                    # 保险 1：技能阶段 ≥100 写入 sim gauge，供规划列 np_slots。
                    # 真正点击必须再过指令阶段保险 2（face_match）；不要把
                    # skill-phase 并进 vision np_ready 去 force 点宝具。
                    if allow_np and any(self._skill_phase_np_ready):
                        if hasattr(sim, "sync_np_from_skill_phase"):
                            sim.sync_np_from_skill_phase(
                                gauges=self._skill_phase_np_gauges,
                                ready=self._skill_phase_np_ready,
                            )
                    sim_g = (
                        sim.np_gauge_snapshot()
                        if hasattr(sim, "np_gauge_snapshot")
                        else []
                    )
                    logger.info(
                        "plan_attack pre np_ready_vision={} np_gauge_sim={}",
                        list(np_ready) if np_ready is not None else None,
                        [round(g) for g in sim_g],
                    )
                    pick = sim.plan_cards(
                        colors,
                        np_ready=np_ready if allow_np else None,
                        count=count,
                        identified=identified,
                        enemy_obs=enemy_obs or self._last_enemy_obs,
                        allow_np=allow_np,
                    )
                    logger.info(
                        "plan_attack sim np={} cmd={} score={:.0f}",
                        pick.np_slots,
                        pick.command_indices,
                        pick.score,
                    )
                    return pick
                except Exception as exc:  # noqa: BLE001
                    logger.warning("sim plan_attack failed: {}", exc)

        # 非 sim / sim 失败：指令卡 selector；宝具留给 vision click_ready_nps
        cmd = self._select_command_indices_fallback(
            colors, image=image, card_rois=card_rois, count=count
        )
        return LiveCardPick(command_indices=cmd, np_slots=[], notes=["selector_fallback"])

    def _select_command_indices_fallback(
        self,
        colors: list[tuple[CardColor, float]],
        *,
        image: np.ndarray | None = None,
        card_rois: list | None = None,
        count: int = 3,
    ) -> list[int]:
        """CardSelector / 颜色优先级，不含 sim 宝具计划。"""
        count = max(0, min(int(count), 5, len(colors) or 5))
        if count <= 0:
            return []
        infos = self.annotate_cards(colors, image=image, card_rois=card_rois)
        if len(infos) < count:
            return list(range(min(count, len(infos))))
        try:
            if count != self.selector.select_count:
                sel = CardSelector(self.scorer, select_count=count)
                selected = sel.select(infos)
            else:
                selected = self.selector.select(infos)
            idxs = [c.index for c in selected]
            seen: set[int] = set()
            out: list[int] = []
            for i in idxs:
                if i not in seen and 0 <= i < len(colors):
                    seen.add(i)
                    out.append(i)
            return out[:count]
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

    def select_card_indices(
        self,
        colors: list[tuple[CardColor, float]],
        *,
        image: np.ndarray | None = None,
        card_rois: list | None = None,
        count: int = 3,
        np_ready: list[bool] | None = None,
    ) -> list[int]:
        """Return ordered command-card indices (unique, length ≤ count).

        When ``use_sim_planner`` is on, prefer sim damage plan; else CardSelector.
        注意：完整计划（含宝具）请用 :meth:`plan_attack`；本方法只返回指令卡下标。
        """
        count = max(0, min(int(count), 5, len(colors) or 5))
        if count <= 0:
            return []

        # sim 路径：走 plan_attack，只暴露 command_indices（兼容旧调用）
        if self.use_sim_planner:
            try:
                pick = self.plan_attack(
                    colors,
                    image=image,
                    card_rois=card_rois,
                    count=count,
                    np_ready=np_ready,
                    allow_np=True,
                )
                idxs = [
                    i
                    for i in (getattr(pick, "command_indices", None) or [])
                    if 0 <= int(i) < len(colors)
                ]
                seen: set[int] = set()
                out: list[int] = []
                for i in idxs:
                    ii = int(i)
                    if ii not in seen:
                        seen.add(ii)
                        out.append(ii)
                if out:
                    return out[:count]
            except Exception as exc:  # noqa: BLE001
                logger.warning("sim select_card_indices failed: {}", exc)

        return self._select_command_indices_fallback(
            colors, image=image, card_rois=card_rois, count=count
        )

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
