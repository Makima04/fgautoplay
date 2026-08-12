"""战斗单位：从者 / 敌人 / 队伍 / Combat units for MVP sim."""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Any, Sequence

from core.battle.buffs import BuffState, SkillCooldownState
from core.battle.deck import parse_card_type
from core.battle.formulas import CardColor
from core.battle.skills_presets import SkillEffectDict, get_skill_effects


def _milli_rate(v: float | int, scale: float = 1000.0) -> float:
    """Atlas 千分比 → 浮点（1000=1.0）。"""
    try:
        return float(v) / scale
    except (TypeError, ValueError):
        return 0.0


def _np_gain_percent(atlas_val: float | int) -> float:
    """Atlas npGain 数组值 → 公式用 NP% 基数（如 38 → 0.38）。"""
    try:
        return float(atlas_val) / 100.0
    except (TypeError, ValueError):
        return 0.0


def _star_gen_rate(atlas_val: float | int) -> float:
    """Atlas starGen（如 49）→ 0.049。"""
    try:
        return float(atlas_val) / 1000.0
    except (TypeError, ValueError):
        return 0.0


def parse_cards_list(raw: Sequence[Any] | None) -> list[CardColor]:
    """解析 servant.cards（Atlas \"1\"/\"2\"/\"3\"）。"""
    if not raw:
        return ["quick", "quick", "arts", "buster", "buster"]
    return [parse_card_type(c) for c in raw]


def hits_for_card(
    hits_distribution: dict[str, list[int]],
    color: CardColor,
    card_index: int | None = None,
) -> list[int]:
    """取 hit 分布；键为 Atlas 类型 1/2/3/4 或颜色名。"""
    color_to_atlas = {"arts": "1", "buster": "2", "quick": "3", "extra": "4"}
    keys_try: list[str] = []
    if color in color_to_atlas:
        keys_try.append(color_to_atlas[color])
    keys_try.append(color)
    if card_index is not None:
        keys_try.append(str(card_index))
    for k in keys_try:
        if k in hits_distribution and hits_distribution[k]:
            return list(hits_distribution[k])
    return [100]


@dataclass
class ServantCombatant:
    """可参战从者状态。"""

    servant_id: str
    collection_no: int
    name: str
    class_name: str
    attribute: str
    atk: float
    hp: float
    max_hp: float
    cards: list[CardColor] = field(default_factory=list)
    # hits：Atlas hitsDistribution
    hits_distribution: dict[str, list[int]] = field(default_factory=dict)
    star_absorb: float = 100.0
    star_gen: float = 0.1  # 出星率浮点
    # 各卡色 NP 获得基数（百分比点数，如 0.38）
    np_gain_arts: float = 0.5
    np_gain_quick: float = 0.5
    np_gain_buster: float = 0.0
    np_gain_extra: float = 0.5
    np_gain_np: float = 0.5
    np_gauge: float = 0.0  # 0–300（可溢出到 200/300）
    skill_cds: SkillCooldownState = field(default_factory=SkillCooldownState)
    # skills[i] = {name, cd_max, effects, skill_id}
    skills: list[dict[str, Any]] = field(default_factory=list)
    buffs: BuffState = field(default_factory=BuffState)
    # 宝具
    np_card: CardColor = "arts"
    np_multiplier: float = 4.5  # AOE 默认近似 450%
    np_hits: list[int] = field(default_factory=lambda: [100])
    np_name: str = "NP"
    is_support: bool = False
    # 职阶技能简化：开战时写入的永久 atk/card mod 已合并进 buffs 或下面字段
    passive_atk_mod: float = 0.0
    passive_card_buster: float = 0.0
    slot: int = 0
    raw: dict[str, Any] = field(default_factory=dict, repr=False)

    @property
    def is_alive(self) -> bool:
        return self.hp > 0

    def np_gain_rate_for(self, color: CardColor, is_np: bool = False) -> float:
        if is_np:
            return self.np_gain_np
        c = (color or "arts").lower()
        if c == "arts":
            return self.np_gain_arts
        if c == "quick":
            return self.np_gain_quick
        if c == "buster":
            return self.np_gain_buster
        if c == "extra":
            return self.np_gain_extra
        return self.np_gain_arts

    def hits_for(self, color: CardColor, is_np: bool = False) -> list[int]:
        if is_np and self.np_hits:
            return list(self.np_hits)
        return hits_for_card(self.hits_distribution, color)

    def effective_star_absorb(self) -> float:
        # star_absorb_mod 作倍率加成：base * (1 + bonus) 若 bonus 大则像 300% 集星
        bonus = self.buffs.star_absorb_bonus()
        base = max(0.0, float(self.star_absorb))
        if bonus >= 1.0:
            # 预设里用 3.0 表示约 +300% 权重 → base * (1+3)
            return base * (1.0 + bonus)
        return base * (1.0 + bonus)

    def charge_np(self, amount: float) -> None:
        self.np_gauge = min(300.0, max(0.0, self.np_gauge + amount))

    def take_damage(self, dmg: float) -> float:
        dealt = min(self.hp, max(0.0, dmg))
        self.hp -= dealt
        if self.hp < 0:
            self.hp = 0.0
        return dealt

    def skill_ready(self, skill_index: int) -> bool:
        return self.is_alive and self.skill_cds.ready(skill_index)

    def get_skill_effects(self, skill_index: int) -> list[SkillEffectDict]:
        if 0 <= skill_index < len(self.skills):
            eff = self.skills[skill_index].get("effects")
            if eff:
                return list(eff)
        return get_skill_effects(
            collection_no=self.collection_no,
            skill_num=skill_index + 1,
            servant_json=self.raw or None,
        )

    def skill_max_cd(self, skill_index: int) -> int:
        if 0 <= skill_index < len(self.skills):
            return int(self.skills[skill_index].get("cd_max", 7))
        return 7

    @classmethod
    def from_json(
        cls,
        data: dict[str, Any],
        *,
        level_config: dict[str, Any] | None = None,
        slot: int = 0,
    ) -> ServantCombatant:
        """从 Atlas nice servant JSON + 可选等级配置构建。

        level_config 可含：
        - atk / hp 覆盖
        - use_max: bool 默认 True 用 atkMax/hpMax
        - np_level / np_multiplier
        - skill_levels: [10,10,10]
        - skill_effects: 覆盖
        - np_gauge 初始
        """
        cfg = dict(level_config or {})
        use_max = bool(cfg.get("use_max", True))
        atk = float(cfg.get("atk") or (data.get("atkMax") if use_max else data.get("atkBase")) or 0)
        hp = float(cfg.get("hp") or (data.get("hpMax") if use_max else data.get("hpBase")) or 0)
        if "atk" in cfg:
            atk = float(cfg["atk"])
        if "hp" in cfg:
            hp = float(cfg["hp"])

        cards = parse_cards_list(data.get("cards"))
        hits_raw = data.get("hitsDistribution") or {}
        hits: dict[str, list[int]] = {str(k): list(v) for k, v in hits_raw.items()}

        np_gain = data.get("npGain") or {}
        arts_g = (np_gain.get("arts") or [50])[0]
        quick_g = (np_gain.get("quick") or [50])[0]
        buster_g = (np_gain.get("buster") or [0])[0]
        extra_g = (np_gain.get("extra") or [50])[0]
        np_g = (np_gain.get("np") or np_gain.get("arts") or [50])[0]

        # 宝具
        nps = data.get("noblePhantasms") or []
        np0 = nps[0] if nps else {}
        np_card = parse_card_type(np0.get("card", "1"))
        np_hits = list(np0.get("npDistribution") or np0.get("hitsDistribution") or [100])
        if isinstance(np_hits, dict):
            # unexpected shape; fall back
            np_hits = [100]
        np_name = str(np0.get("name") or "NP")
        # NP damage multiplier: explicit override > npGrowth[np_level-1] > default 4.5
        # npGrowth values are Atlas permille (4500 → 4.5); percent→fraction if >10.
        np_multiplier = float(cfg.get("np_multiplier", cfg.get("np_mult", 0)) or 0)
        if np_multiplier <= 0:
            np_level = int(cfg.get("np_level", cfg.get("npLevel", 1)) or 1)
            np_level = max(1, min(5, np_level))
            growth = np0.get("npGrowth") or np0.get("npMultipliers")
            raw_mul = None
            if isinstance(growth, list) and growth:
                raw_mul = growth[min(len(growth) - 1, np_level - 1)]
            if raw_mul is None:
                # damageNp function svals from enhanced servant JSON
                for fn in np0.get("functions") or []:
                    if str(fn.get("funcType") or "").startswith("damageNp"):
                        for key in (f"sval_np{np_level}", "sval_np1", "sval_np5"):
                            sample = fn.get(key)
                            if isinstance(sample, dict) and sample.get("Value") is not None:
                                raw_mul = sample["Value"]
                                break
                        if raw_mul is not None:
                            break
            if raw_mul is not None:
                v = float(raw_mul)
                # percent/permille → fraction if >10 (4500→4.5, 450→4.5, 4.5 stays)
                if v > 10:
                    np_multiplier = v / 1000.0 if v > 100 else v / 100.0
                else:
                    np_multiplier = v
            elif not any(
                str(fn.get("funcType") or "").startswith("damageNp")
                for fn in np0.get("functions") or []
            ):
                # 辅助宝具（无敌/回血/充能等，无伤害函数）倍率 = 0
                np_multiplier = 0.0
            else:
                np_multiplier = 4.5

        # 技能 CD（取 skill level 对应 CD；默认 10 级 → 列表最后）
        # Priority: team YAML skill_effects → JSON skill_effects → presets → atlas functions
        skill_levels = list(cfg.get("skill_levels") or [10, 10, 10])
        skills_out: list[dict[str, Any]] = []
        for i, sk in enumerate(data.get("skills") or []):
            cds = sk.get("coolDown") or [8]
            raw_lv = skill_levels[i] if i < len(skill_levels) else 10
            try:
                lv = int(raw_lv) if raw_lv is not None else 10
            except (TypeError, ValueError):
                lv = 10
            if lv <= 0:
                lv = 10
            # coolDown 列表 index 0 = lv1
            cd_idx = max(0, min(len(cds) - 1, lv - 1))
            cd_max = int(cds[cd_idx]) if cds else 7
            sid = sk.get("id")
            skill_num = int(sk.get("num", i + 1))
            effects = get_skill_effects(
                collection_no=int(data.get("collectionNo") or 0),
                skill_num=skill_num,
                skill_id=int(sid) if sid is not None else None,
                servant_json=data,
                manual_effects=(cfg.get("skill_effects") or {}).get(str(skill_num))
                or (cfg.get("skill_effects") or {}).get(skill_num)
                or (cfg.get("skill_effects") or {}).get(str(i + 1))
                or (cfg.get("skill_effects") or {}).get(i + 1),
                skill_level=lv,
                allow_atlas=True,
            )
            skills_out.append(
                {
                    "num": skill_num,
                    "name": sk.get("name", f"Skill{i+1}"),
                    "skill_id": sid,
                    "cd_max": cd_max,
                    "effects": effects,
                }
            )
        # 若 JSON 无 skills 但有预设 / atlas
        if not skills_out:
            cno = int(data.get("collectionNo") or 0)
            for n in (1, 2, 3):
                lv = skill_levels[n - 1] if n - 1 < len(skill_levels) else 10
                effects = get_skill_effects(
                    collection_no=cno,
                    skill_num=n,
                    servant_json=data,
                    skill_level=lv,
                    allow_atlas=True,
                )
                skills_out.append(
                    {
                        "num": n,
                        "name": f"Skill{n}",
                        "skill_id": None,
                        "cd_max": 7,
                        "effects": effects,
                    }
                )

        # 简易职阶技能
        passive_buster = 0.0
        passive_atk = 0.0
        # Madness E ≈ B+2%, Dragonkin EX B+约 12% 等 — 粗略
        for p in data.get("classPassive") or []:
            name = str(p.get("name", "")).lower()
            if "madness" in name or "狂化" in str(p.get("name", "")):
                passive_buster += 0.02
            if "dragon" in name:
                passive_buster += 0.12

        cno = int(data.get("collectionNo") or cfg.get("collectionNo") or 0)
        sid = str(data.get("id") or cno)
        unit = cls(
            servant_id=sid,
            collection_no=cno,
            name=str(data.get("name") or f"Svt{cno}"),
            class_name=str(data.get("className") or "saber"),
            attribute=str(data.get("attribute") or "man"),
            atk=atk,
            hp=hp,
            max_hp=hp,
            cards=cards,
            hits_distribution=hits,
            star_absorb=float(data.get("starAbsorb") or 100),
            star_gen=_star_gen_rate(data.get("starGen") or 100),
            np_gain_arts=_np_gain_percent(arts_g),
            np_gain_quick=_np_gain_percent(quick_g),
            np_gain_buster=_np_gain_percent(buster_g),
            np_gain_extra=_np_gain_percent(extra_g),
            np_gain_np=_np_gain_percent(np_g),
            np_gauge=float(cfg.get("np_gauge", 0)),
            skill_cds=SkillCooldownState([0, 0, 0]),
            skills=skills_out,
            buffs=BuffState(),
            np_card=np_card,
            np_multiplier=np_multiplier,
            np_hits=np_hits,
            np_name=np_name,
            is_support=bool(cfg.get("is_support", False)),
            passive_atk_mod=passive_atk,
            passive_card_buster=passive_buster,
            slot=slot,
            raw=data,
        )
        if passive_buster:
            unit.buffs.apply("card_buster_mod", passive_buster, turns=None, source="classPassive")
        if passive_atk:
            unit.buffs.apply("atk_mod", passive_atk, turns=None, source="classPassive")
        return unit


@dataclass
class EnemyCombatant:
    """关卡敌人。"""

    name: str
    hp: float
    max_hp: float
    atk: float = 0.0
    class_name: str = "saber"
    attribute: str = "human"
    traits: list[str] = field(default_factory=list)
    charge: int = 0
    charge_max: int = 3
    # serverMod: tdRate/tdAttackRate/starRate 为千分比
    server_mod_td: float = 1.0  # NP 补正
    server_mod_star: float = 0.0  # 被出星
    server_mod_td_atk: float = 1.0
    lv: int = 1
    raw: dict[str, Any] = field(default_factory=dict, repr=False)

    @property
    def is_alive(self) -> bool:
        return self.hp > 0

    def take_damage(self, dmg: float) -> float:
        dealt = min(self.hp, max(0.0, dmg))
        self.hp -= dealt
        if self.hp < 0:
            self.hp = 0.0
        return dealt

    def tick_charge(self) -> bool:
        """敌方行动条 +1；满则返回 True（将释放攻击）并清零。"""
        self.charge += 1
        if self.charge >= self.charge_max:
            self.charge = 0
            return True
        return False

    @classmethod
    def from_quest_enemy(cls, data: dict[str, Any]) -> EnemyCombatant:
        sm = data.get("serverMod") or {}
        hp = float(data.get("hp") or 0)
        return cls(
            name=str(data.get("name") or "Enemy"),
            hp=hp,
            max_hp=hp,
            atk=float(data.get("atk") or 0),
            class_name=str(data.get("className") or "saber"),
            attribute=str(data.get("attribute") or "human"),
            traits=list(data.get("traits") or []),
            charge=0,
            charge_max=int(data.get("chargeTurn") or 3),
            server_mod_td=_milli_rate(sm.get("tdRate", 1000)),
            server_mod_star=_milli_rate(sm.get("starRate", 0)),
            server_mod_td_atk=_milli_rate(sm.get("tdAttackRate", 1000)),
            lv=int(data.get("lv") or 1),
            raw=data,
        )


@dataclass
class Party:
    """6 人队伍：槽 0–2 前线，3–5 后排；退场自动补位。"""

    slots: list[ServantCombatant | None] = field(
        default_factory=lambda: [None] * 6
    )
    # 补位时可选回调
    on_frontline_change: Any = None

    def __post_init__(self) -> None:
        while len(self.slots) < 6:
            self.slots.append(None)
        self.slots = self.slots[:6]
        for i, s in enumerate(self.slots):
            if s is not None:
                s.slot = i

    @property
    def frontline(self) -> list[ServantCombatant | None]:
        return self.slots[0:3]

    @property
    def backline(self) -> list[ServantCombatant | None]:
        return self.slots[3:6]

    def alive_members(self) -> list[ServantCombatant]:
        return [s for s in self.slots if s is not None and s.is_alive]

    def alive_frontline(self) -> list[ServantCombatant]:
        return [s for s in self.frontline if s is not None and s.is_alive]

    def is_party_alive(self) -> bool:
        return any(s is not None and s.is_alive for s in self.slots)

    def get(self, slot: int) -> ServantCombatant | None:
        if 0 <= slot < len(self.slots):
            return self.slots[slot]
        return None

    def substitute_on_death(self) -> list[str]:
        """前线阵亡时，从后排按序补到空前线位。返回日志行。"""
        logs: list[str] = []
        changed = False
        for fi in range(3):
            cur = self.slots[fi]
            if cur is not None and cur.is_alive:
                continue
            # 找后排存活
            for bi in range(3, 6):
                back = self.slots[bi]
                if back is not None and back.is_alive:
                    self.slots[fi] = back
                    self.slots[bi] = None
                    back.slot = fi
                    logs.append(
                        f"substitute: slot{bi} {back.name} -> front slot{fi}"
                    )
                    changed = True
                    break
            else:
                # 前线该位保持阵亡单位或 None
                if cur is not None and not cur.is_alive:
                    logs.append(f"fallen: slot{fi} {cur.name}")
        if changed and callable(self.on_frontline_change):
            self.on_frontline_change(self)
        return logs

    def frontline_for_deck(self) -> list[ServantCombatant | None]:
        """牌组用前线：阵亡视为空（不贡献指令卡）。"""
        out: list[ServantCombatant | None] = []
        for s in self.frontline:
            if s is not None and s.is_alive:
                out.append(s)
            else:
                out.append(None)
        return out
