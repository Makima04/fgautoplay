"""实机 ↔ 战场模拟桥接（模式 B 精简版）。

Live device state → sim PartyState / enemies → planner → action indices.

目标：
- 用 ``RosterAwarePlanner`` / ``GreedyPlanner`` 接管实机技能与选卡决策
- 识别不完整时降级（NP 用视觉就绪位；手牌仅知颜色时用颜色+主 C 启发式归属）
- 不替代 navigation 执行层；只产出 plan
"""

from __future__ import annotations

from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Sequence

from core.battle.deck import CommandCard
from core.battle.formulas import CardColor
from core.battle.live_policy import SkillPlanItem
from core.battle.sim.loader import load_quest, load_quest_enemies, load_team, load_team_from_dict
from core.battle.sim.party import EnemyActor, PartyState
from core.battle.sim.planner import CardAction, GreedyPlanner, SkillAction, TurnPlan
from core.battle.sim.quest_profile import build_quest_profile
from core.battle.sim.strategy import RosterAwarePlanner
from core.utils.config import get_project_root, load_yaml
from core.utils.logger import get_logger

logger = get_logger("battle.live_sim")

# 可选类型（避免循环 import 硬依赖）
try:
    from core.battle.card_vision import IdentifiedCard
    from core.battle.enemy_vision import EnemyFieldObservation
except Exception:  # noqa: BLE001
    IdentifiedCard = Any  # type: ignore[misc, assignment]
    EnemyFieldObservation = Any  # type: ignore[misc, assignment]


def _normalize_color(c: Any) -> CardColor:
    if hasattr(c, "value"):
        c = c.value
    s = str(c or "unknown").strip().lower()
    if s in ("arts", "buster", "quick", "extra", "unknown"):
        return s  # type: ignore[return-value]
    return "unknown"  # type: ignore[return-value]


def _patch_skill_levels(raw: dict[str, Any]) -> dict[str, Any]:
    """编队导出常把未知技能写成 0；sim 需要有效等级，默认抬到 10。"""
    data = dict(raw)
    members = list(data.get("servants") or data.get("party") or data.get("members") or [])
    fixed = []
    for m in members:
        if not isinstance(m, dict):
            fixed.append(m)
            continue
        mm = dict(m)
        levels = mm.get("skill_levels") or mm.get("skills")
        if isinstance(levels, list):
            mm["skill_levels"] = [10 if int(x or 0) <= 0 else int(x) for x in levels[:3]]
            while len(mm["skill_levels"]) < 3:
                mm["skill_levels"].append(10)
        fixed.append(mm)
    if "servants" in data:
        data["servants"] = fixed
    elif "party" in data:
        data["party"] = fixed
    else:
        data["members"] = fixed
    return data


@dataclass
class LiveCardPick:
    """实机出卡计划。"""

    command_indices: list[int] = field(default_factory=list)  # 下方 5 指令卡 0–4
    np_slots: list[int] = field(default_factory=list)  # 上方宝具槽 0–2
    score: float = 0.0
    notes: list[str] = field(default_factory=list)
    focus_enemy_id: str | None = None


class LiveSimController:
    """持有一份 sim 状态，按实机回合重规划。"""

    def __init__(
        self,
        team: str | Path | dict[str, Any] | None = None,
        *,
        quest_id: int | None = None,
        phase: int = 1,
        settings: dict[str, Any] | None = None,
    ) -> None:
        self.settings = settings or {}
        nav = self.settings.get("navigation") or {}
        battle = self.settings.get("battle") or nav.get("battle") or {}

        team_ref = team or nav.get("party_team_out") or battle.get("team") or "config/teams/story_live.yaml"
        self.party = self._load_party(team_ref)
        self.quest_id = quest_id
        self.phase = int(phase)
        self.quest_meta: dict[str, Any] = {}
        self.waves: list[list[EnemyActor]] = []
        self.wave_index = 0
        self.turn = 0
        self.stars = 0.0

        # 从 team yaml 再取 quest
        if isinstance(team_ref, (str, Path)):
            p = Path(team_ref)
            if not p.is_absolute():
                p = get_project_root() / p
            if p.is_file():
                try:
                    raw = load_yaml(p)
                    qid = raw.get("quest_id") or raw.get("quest")
                    if qid is not None and self.quest_id is None:
                        if isinstance(qid, str) and "_p" in qid:
                            parts = qid.split("_p")
                            self.quest_id = int(parts[0])
                            self.phase = int(parts[1])
                        else:
                            self.quest_id = int(qid)
                    if raw.get("phase") is not None:
                        self.phase = int(raw["phase"])
                except Exception:  # noqa: BLE001
                    pass

        if self.quest_id is None:
            q = battle.get("quest_id") or nav.get("quest_id")
            if q is not None:
                try:
                    self.quest_id = int(q)
                except (TypeError, ValueError):
                    pass

        if self.quest_id is not None:
            try:
                self.quest_meta = load_quest(self.quest_id, self.phase)
                self.waves = load_quest_enemies(self.quest_id, self.phase)
            except Exception as exc:  # noqa: BLE001
                logger.warning("live_sim quest load fail: {}", exc)
                self.waves = []

        self.planner = self._make_planner()
        if self.waves:
            self.planner.on_wave_start(self.party, self.waves[0], 0) if hasattr(
                self.planner, "on_wave_start"
            ) else None
        logger.info(
            "LiveSim ready frontline={} quest={} p{} planner={}",
            [
                (s.slot, s.name, s.class_name)
                for s in self.party.alive_frontline()
            ],
            self.quest_id,
            self.phase,
            type(self.planner).__name__,
        )

    @staticmethod
    def _load_party(team_ref: str | Path | dict[str, Any]) -> PartyState:
        """加载队伍；缺失从者数据时跳过该槽（保证前排尽量可用）。"""
        from core.battle.sim.loader import _member_from_config  # type: ignore

        if isinstance(team_ref, dict):
            raw = _patch_skill_levels(team_ref)
        else:
            p = Path(team_ref)
            if not p.is_absolute():
                p = get_project_root() / p
            if p.suffix.lower() in (".yaml", ".yml") and p.is_file():
                raw = _patch_skill_levels(load_yaml(p) or {})
            else:
                return load_team(team_ref)

        members = list(raw.get("servants") or raw.get("party") or raw.get("members") or [])
        slots: list = []
        for i in range(6):
            if i >= len(members):
                slots.append(None)
                continue
            m = members[i]
            try:
                slots.append(_member_from_config(m, i, None))
            except Exception as exc:  # noqa: BLE001
                logger.warning("live_sim skip slot{}: {}", i, exc)
                slots.append(None)
        party = PartyState(slots=slots)
        # MC
        mc_ref = (
            raw.get("mystic_code")
            or raw.get("mysticCode")
            or raw.get("mc")
            or raw.get("mc_id")
            or raw.get("mcId")
        )
        if mc_ref is not None:
            try:
                from core.battle.sim.equipment import attach_mystic_code, load_mc

                mc_lv = int(
                    raw.get("mc_skill_level")
                    or raw.get("mcSkillLevel")
                    or raw.get("mc_level")
                    or 10
                )
                mc = load_mc(mc_ref, skill_level=mc_lv)
                attach_mystic_code(party, mc)
            except Exception as exc:  # noqa: BLE001
                logger.warning("live_sim MC skip: {}", exc)
        if not party.alive_frontline():
            raise RuntimeError("live_sim: no loadable frontline servants")
        return party

    def _make_planner(self) -> GreedyPlanner:
        if self.quest_meta.get("stages"):
            try:
                return RosterAwarePlanner(quest=build_quest_profile(self.quest_meta))
            except Exception as exc:  # noqa: BLE001
                logger.warning("RosterAwarePlanner fail, greedy: {}", exc)
        return GreedyPlanner()

    # ------------------------------------------------------------------ sync
    def on_wave(self, wave_number_1based: int | None) -> None:
        if wave_number_1based is None or wave_number_1based < 1:
            return
        idx = wave_number_1based - 1
        if self.waves and idx >= len(self.waves):
            return
        if idx != self.wave_index:
            self.wave_index = idx
            enemies = self.current_enemies()
            if hasattr(self.planner, "on_wave_start"):
                self.planner.on_wave_start(self.party, enemies, idx)
            logger.info("live_sim wave -> {}", wave_number_1based)

    def on_turn(self, turn: int | None = None) -> None:
        if turn is not None:
            self.turn = int(turn)
        else:
            self.turn += 1

    def sync_np_ready(self, ready: Sequence[bool] | None) -> None:
        """视觉宝具槽就绪 → 推高对应前排 NP 到 ≥100。"""
        if not ready:
            return
        front = self.party.alive_frontline()
        for i, flag in enumerate(ready[:3]):
            if not flag:
                continue
            # 前排按槽位对齐（slot 0/1/2）
            svt = self.party.get(i)
            if svt is None and i < len(front):
                svt = front[i]
            if svt is not None and svt.np_gauge < 100.0:
                svt.np_gauge = 100.0
                logger.info("sync NP ready slot{} -> 100 (vision)", i)

    def sync_np_from_skill_phase(
        self,
        gauges: Sequence[float] | None = None,
        ready: Sequence[bool] | None = None,
    ) -> None:
        """技能阶段 NP% / 满条检测 → 写入前排 np_gauge。

        ``gauges[i]`` 为 0–300 百分比；``ready[i]`` 为 ≥100 掩码。
        任一表明满则 ``can_use_np`` 可成立，供后续 plan_cards 出宝具。
        """
        front = self.party.alive_frontline()
        updated: list[tuple[int, float]] = []
        for i in range(3):
            svt = self.party.get(i)
            if svt is None and i < len(front):
                svt = front[i]
            if svt is None:
                continue
            g: float | None = None
            if gauges is not None and i < len(gauges):
                try:
                    gv = float(gauges[i])
                    if gv > 0:
                        g = gv
                except (TypeError, ValueError):
                    g = None
            if g is None and ready is not None and i < len(ready) and ready[i]:
                g = 100.0
            if g is None:
                continue
            # 只上调（避免 OCR 噪声把已同步值压低）
            if g > svt.np_gauge:
                svt.np_gauge = min(300.0, g)
                updated.append((i, svt.np_gauge))
            elif ready is not None and i < len(ready) and ready[i] and svt.np_gauge < 100.0:
                svt.np_gauge = 100.0
                updated.append((i, svt.np_gauge))
        if updated:
            logger.info("sync_np_from_skill_phase {}", updated)

    def np_gauge_snapshot(self) -> list[float]:
        """前排 0..2 的 np_gauge（空槽 0）。"""
        out: list[float] = []
        for i in range(3):
            svt = self.party.get(i)
            out.append(float(svt.np_gauge) if svt is not None else 0.0)
        return out

    def current_enemies(self) -> list[EnemyActor]:
        if not self.waves:
            # 占位敌人，保证 planner 能跑（无 quest 数据时）
            return [
                EnemyActor(
                    actor_id="dummy0",
                    name="dummy",
                    slot=0,
                    class_name="saber",
                    attribute="human",
                    atk=1000.0,
                    hp=100_000.0,
                    max_hp=100_000.0,
                    hp_is_placeholder=True,
                )
            ]
        wi = min(self.wave_index, len(self.waves) - 1)
        return list(self.waves[wi])

    # ------------------------------------------------------------------ skills
    def plan_skills(self, *, turn: int | None = None) -> list[SkillPlanItem]:
        if turn is not None:
            self.turn = int(turn)
        enemies = self.current_enemies()
        try:
            actions: list[SkillAction] = self.planner.plan_skills(
                self.party, enemies, turn=self.turn
            )
        except TypeError:
            actions = self.planner.plan_skills(self.party, enemies, turn=self.turn)  # type: ignore[call-arg]
        except Exception as exc:  # noqa: BLE001
            logger.warning("sim plan_skills failed: {}", exc)
            return []

        items: list[SkillPlanItem] = []
        for sa in actions:
            if getattr(sa, "kind", "servant") == "mc":
                # 实机 MC 技能点击尚未统一，先跳过
                logger.debug("skip MC skill in live_sim for now: {}", sa)
                continue
            items.append(
                SkillPlanItem(
                    servant_slot=int(sa.servant_slot),
                    skill_index=int(sa.skill_index),
                    target_slot=sa.target_slot,
                    reason=f"sim:{sa.reason}" if sa.reason else "sim",
                    expect_ally_target=sa.target_slot is not None,
                )
            )
        logger.info(
            "live_sim skills turn={} → {}",
            self.turn,
            [(i.servant_slot, i.skill_index, i.target_slot, i.reason) for i in items],
        )
        return items

    def mark_skills_used(self, items: Sequence[SkillPlanItem]) -> None:
        """执行后同步 sim CD / 粗略效果（仅 CD，不完整 apply）。"""
        for it in items:
            svt = self.party.get(it.servant_slot)
            if svt is None:
                continue
            if 0 <= it.skill_index < len(svt.skills):
                slot = svt.skills[it.skill_index]
                if slot.ready():
                    slot.start_cooldown()
                    # 粗略 NP 充能：读 effects
                    for e in slot.effects or []:
                        t = str(e.get("type", "")).lower()
                        if t in ("np_charge", "np", "charge"):
                            tgt = self.party.get(it.target_slot) if it.target_slot is not None else svt
                            if tgt is not None:
                                tgt.np_gauge = min(
                                    300.0, tgt.np_gauge + float(e.get("value") or 0)
                                )

    # ------------------------------------------------------------------ vision sync
    def sync_enemies_from_vision(self, obs: Any) -> None:
        """用屏幕观测更新当前波敌人 HP / 存活。"""
        if obs is None:
            return
        enemies = list(getattr(obs, "enemies", None) or [])
        if not enemies:
            return
        cur = self.current_enemies()
        # 扩展/裁剪到观测数量
        if not self.waves:
            self.waves = [[]]
            self.wave_index = 0
        live_list: list[EnemyActor] = []
        for i, ev in enumerate(enemies):
            base = cur[i] if i < len(cur) else None
            if base is not None:
                actor = base
            else:
                actor = EnemyActor(
                    actor_id=f"vis_{i}",
                    name=getattr(ev, "name", None) or f"enemy{i}",
                    slot=i,
                    class_name=getattr(ev, "class_name", None) or "saber",
                    attribute="human",
                    atk=1000.0,
                    hp=10_000.0,
                    max_hp=10_000.0,
                    hp_is_placeholder=True,
                )
            if not getattr(ev, "alive", True):
                actor.hp = 0.0
                actor.hp_is_placeholder = False
            else:
                hp = getattr(ev, "hp", None)
                mh = getattr(ev, "max_hp", None) or getattr(actor, "max_hp", None)
                fill = float(getattr(ev, "fill_ratio", 1.0) or 1.0)
                # 视觉默认 10_000 或无绝对值 → 占位血（planner 弱依赖 kill_bonus）
                had_quest_max = (
                    base is not None
                    and float(getattr(base, "max_hp", 0) or 0) > 0
                    and not bool(getattr(base, "hp_is_placeholder", False))
                    and float(base.max_hp) != 10_000.0
                )
                if hp is not None and float(hp) > 0:
                    actor.hp = float(hp)
                    if mh:
                        actor.max_hp = float(mh)
                    actor.hp_is_placeholder = not had_quest_max and float(
                        actor.max_hp or 0
                    ) == 10_000.0
                elif mh and float(mh) > 0:
                    actor.max_hp = float(mh)
                    actor.hp = float(mh) * max(0.0, min(1.0, fill))
                    actor.hp_is_placeholder = not had_quest_max and float(mh) == 10_000.0
                else:
                    # 无绝对值：用比例缩放现有 max
                    mh2 = float(actor.max_hp or 10_000.0)
                    actor.max_hp = mh2
                    actor.hp = mh2 * max(0.05, min(1.0, fill))
                    actor.hp_is_placeholder = not had_quest_max
            live_list.append(actor)
        # 写回当前波（可变列表）
        wi = min(self.wave_index, max(0, len(self.waves) - 1))
        if not self.waves:
            self.waves = [live_list]
        else:
            self.waves[wi] = live_list
        logger.info(
            "sync enemies vision: {}",
            [(e.slot, round(e.hp), round(e.max_hp)) for e in live_list],
        )

    # ------------------------------------------------------------------ cards
    def _assign_hand(
        self,
        colors: Sequence[tuple[Any, float] | Any],
        *,
        identified: Sequence[Any] | None = None,
    ) -> list[CommandCard]:
        """颜色手牌 → CommandCard。

        优先用视觉识别的 servant_slot；否则回退色池启发式。
        """
        front = self.party.alive_frontline()
        if not front:
            atk_order = [0, 1, 2]
        else:
            atk_order = [s.slot for s in sorted(front, key=lambda x: -x.atk)]

        pools: dict[int, list[CardColor]] = {}
        for s in front:
            pools[s.slot] = list(s.cards or [])[:5]

        # index -> slot from vision（servant_slot is None 不进 vis_slot）
        vis_slot: dict[int, int] = {}
        vision_ran = identified is not None
        if identified:
            for ic in identified:
                idx = int(getattr(ic, "index", -1))
                slot = getattr(ic, "servant_slot", None)
                if idx >= 0 and slot is not None:
                    vis_slot[idx] = int(slot)

        hand: list[CommandCard] = []
        for i, item in enumerate(colors[:5]):
            if isinstance(item, tuple):
                col = _normalize_color(item[0])
            else:
                col = _normalize_color(item)

            if vision_ran:
                if i not in vis_slot:
                    # 无归属：不塞给 atk 最高槽；unknown 色更不能当伊吹/Ciel
                    logger.debug("skip card{} col={} no vision slot", i, col)
                    continue
                owner = vis_slot[i]
                pool = pools.get(owner) or []
                if col in pool:
                    pool.remove(col)
                    pools[owner] = pool
            else:
                owner = atk_order[0] if atk_order else 0
                for slot in atk_order:
                    pool = pools.get(slot) or []
                    if col in pool:
                        owner = slot
                        pool.remove(col)
                        pools[slot] = pool
                        break
                else:
                    if atk_order:
                        owner = atk_order[0]
                        pool = pools.get(owner) or []
                        if pool:
                            pool.pop(0)
                            pools[owner] = pool
                    if col == "unknown":
                        # 无视觉且颜色 unknown：不要硬派给主 C
                        continue
            sid = ""
            svt = self.party.get(owner)
            if svt is not None:
                sid = str(svt.actor_id)
            hand.append(
                CommandCard(
                    servant_slot=owner,
                    servant_id=sid,
                    color=col,
                    card_index_in_servant=i,
                    is_np=False,
                )
            )
        if vis_slot:
            logger.info("hand ownership from vision: {}", vis_slot)
        return hand

    def plan_cards(
        self,
        colors: Sequence[tuple[Any, float] | Any],
        *,
        np_ready: Sequence[bool] | None = None,
        count: int = 3,
        stars: float | None = None,
        identified: Sequence[Any] | None = None,
        enemy_obs: Any | None = None,
        allow_np: bool = True,
    ) -> LiveCardPick:
        """根据视觉手牌 + sim 评分返回出卡计划。

        Returns:
            LiveCardPick: ``np_slots`` + ``command_indices``（互不重复指令卡下标）
        """
        count = max(0, min(3, int(count)))
        if count == 0:
            return LiveCardPick()

        if enemy_obs is not None:
            try:
                self.sync_enemies_from_vision(enemy_obs)
            except Exception as exc:  # noqa: BLE001
                logger.debug("enemy vision sync skip: {}", exc)

        if allow_np:
            self.sync_np_ready(np_ready)
        # plan 前日志：vision 与 skill-phase/sim 同步后的 gauge
        sim_gauges = self.np_gauge_snapshot()
        logger.info(
            "plan_cards pre np_ready_vision={} np_gauge_sim={}",
            list(np_ready) if np_ready is not None else None,
            [round(g) for g in sim_gauges],
        )
        hand = self._assign_hand(colors, identified=identified)
        if not hand:
            return LiveCardPick(command_indices=[], notes=["empty hand"])

        enemies = self.current_enemies()
        star_pool = self.stars if stars is None else float(stars)
        try:
            plan: TurnPlan = self.planner.plan_cards(
                hand,
                self.party,
                enemies,
                stars=star_pool,
                allow_np=bool(allow_np),
            )
        except Exception as exc:  # noqa: BLE001
            logger.warning("sim plan_cards failed: {}", exc)
            fb: list[int] = []
            for c in hand:
                vi = int(getattr(c, "card_index_in_servant", -1))
                if vi < 0 or str(c.color) == "unknown":
                    continue
                fb.append(vi)
                if len(fb) >= count:
                    break
            return LiveCardPick(command_indices=fb, notes=[f"fallback:{exc}"])

        np_slots: list[int] = []
        cmd: list[int] = []
        notes = list(plan.notes or [])

        for ca in plan.cards:
            if ca.is_np or (ca.card and ca.card.is_np):
                # 计划仍可列 np_slots；执行层无 face_match 则跳过（notes=np_needs_face）
                slot = int(ca.card.servant_slot)
                if 0 <= slot <= 2 and slot not in np_slots:
                    if np_ready is not None and slot < len(np_ready) and not np_ready[slot]:
                        notes.append(f"np_needs_face:{slot}")
                    else:
                        notes.append(f"np_plan:{slot}")
                    np_slots.append(slot)
                continue
            # 视觉下标存在 card_index_in_servant（hand 可能因 unknown 变短）
            card = ca.card
            hi = int(getattr(card, "card_index_in_servant", ca.hand_index)) if card else int(ca.hand_index)
            if hi < 0:
                continue
            if hi not in cmd:
                cmd.append(hi)

        # 配额：宝具 + 指令卡 ≤ count
        remaining = count
        use_np = np_slots[:remaining]
        remaining -= len(use_np)
        use_cmd = cmd[:remaining]

        # 不够则按颜色优先级补；unknown 不拿来凑 012
        if len(use_np) + len(use_cmd) < count:
            need = count - len(use_np) - len(use_cmd)
            order = {"buster": 0, "arts": 1, "quick": 2, "unknown": 9}
            ranked = sorted(
                range(len(hand)),
                key=lambda i: (
                    order.get(str(hand[i].color), 9),
                    i,
                ),
            )
            for i in ranked:
                vis = int(getattr(hand[i], "card_index_in_servant", i))
                if vis in use_cmd or vis < 0:
                    continue
                if str(hand[i].color) == "unknown":
                    continue
                use_cmd.append(vis)
                need -= 1
                if need <= 0:
                    break

        # 最终去重 + 截断
        seen: set[int] = set()
        unique_cmd: list[int] = []
        for i in use_cmd:
            if i in seen or not (0 <= i < 5):
                continue
            seen.add(i)
            unique_cmd.append(i)

        pick = LiveCardPick(
            command_indices=unique_cmd[: max(0, count - len(use_np))],
            np_slots=use_np,
            score=float(plan.score or 0.0),
            notes=notes,
            focus_enemy_id=plan.focus_enemy_id,
        )
        logger.info(
            "live_sim cards score={:.0f} np={} cmd={} notes={}",
            pick.score,
            pick.np_slots,
            pick.command_indices,
            pick.notes[:3],
        )
        return pick

    def plan_summary(self) -> str:
        if hasattr(self.planner, "plan_summary"):
            return str(self.planner.plan_summary())
        return f"LiveSim turn={self.turn} wave={self.wave_index} planner={type(self.planner).__name__}"


__all__ = ["LiveSimController", "LiveCardPick"]
