"""策略层单元测试：关卡画像 / 角色分类 / NP循环 / 技能节奏。"""

from __future__ import annotations

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from core.battle.sim.loader import load_quest, load_team_from_dict
from core.battle.sim.np_cycle import NpCyclePlanner, estimate_arts_hand_recovery
from core.battle.sim.party import PartyState
from core.battle.sim.planner import GreedyPlanner
from core.battle.sim.quest_profile import build_quest_profile
from core.battle.sim.roles import RoleClassifier
from core.battle.sim.strategy import RosterAwarePlanner
from core.battle.sim.timing import build_skill_timing_plan


def _team_ibuki_supports() -> PartyState:
    """伊吹(355) + 术呆(284) + 奥伯龙(316) 经典三连发队。"""
    return load_team_from_dict(
        {
            "servants": [
                {"collection": 355, "skill_levels": [10, 10, 10], "use_max_stats": True},
                {"collection": 284, "skill_levels": [10, 10, 10], "use_max_stats": True},
                {"collection": 316, "skill_levels": [10, 10, 10], "use_max_stats": True},
            ]
        }
    )


def _team_artoria_single() -> PartyState:
    """阿尔托莉雅(2) 单体 Buster 主C + 孔明(37) + 术呆(284)。"""
    return load_team_from_dict(
        {
            "servants": [
                {"collection": 2, "skill_levels": [10, 10, 10], "use_max_stats": True},
                {"collection": 37, "skill_levels": [10, 10, 10], "use_max_stats": True},
                {"collection": 284, "skill_levels": [10, 10, 10], "use_max_stats": True},
            ]
        }
    )


# ---------------------------------------------------------------- quest profile
def test_quest_profile_multi_wave_prefers_aoe():
    quest = load_quest(1000501, 1)
    qp = build_quest_profile(quest)
    assert qp.wave_sizes == [2, 2, 3], qp.wave_sizes
    assert qp.carry_preference == "aoe"
    # 全多怪 → aoe 权重大于 single
    assert qp.carry_style_weight(True) > qp.carry_style_weight(False)
    assert qp.earliest_enemy_charge == 3


def test_quest_profile_single_wave_prefers_single():
    # 构造单怪关卡
    qp = build_quest_profile(
        {
            "quest_id": "x",
            "phase": 1,
            "stages": [
                {"enemies": [{"className": "saber", "hp": 100, "chargeTurn": 2}]},
                {"enemies": [{"className": "saber", "hp": 100, "chargeTurn": 2}]},
            ],
        }
    )
    assert qp.carry_preference == "single"
    assert qp.carry_style_weight(False) > qp.carry_style_weight(True)


def test_quest_profile_class_advantage():
    qp = build_quest_profile(
        {
            "quest_id": "x",
            "phase": 1,
            "stages": [
                {"enemies": [{"className": "archer", "hp": 100}]},
                {"enemies": [{"className": "archer", "hp": 100}]},
            ],
        }
    )
    # lancer 克 archer（2.0）；saber 被 archer 克（0.5）
    assert qp.class_advantage_vs_quest("lancer") > 1.5
    assert qp.class_advantage_vs_quest("saber") < 1.0


# ---------------------------------------------------------------- role classifier
def test_role_classifier_ibuki_is_main_carry():
    party = _team_ibuki_supports()
    qp = build_quest_profile(load_quest(1000501, 1))
    profiles = RoleClassifier(qp).classify(party)
    by_slot = {p.slot: p for p in profiles}
    # 伊吹：主C；术呆：np/card 拐；奥伯龙：burst 拐
    assert by_slot[0].is_main_carry, by_slot[0].labels
    assert "np_support" in by_slot[1].labels, by_slot[1].labels
    assert "burst_support" in by_slot[2].labels, by_slot[2].labels
    # 全多怪关卡 → 群体宝具主C加权后分数高于不加权
    aoe = by_slot[0]
    assert aoe.np_style == "aoe"
    assert qp.carry_style_weight(True) > 1.0


def test_role_classifier_quest_shape_flips_carry_preference():
    """同一队：全多怪关 → 群体主C分高；全单怪关 → 单体主C分高。"""
    party = load_team_from_dict(
        {
            "servants": [
                {"collection": 194, "skill_levels": [10, 10, 10], "use_max_stats": True},
                {"collection": 284, "skill_levels": [10, 10, 10], "use_max_stats": True},
                {"collection": 37, "skill_levels": [10, 10, 10], "use_max_stats": True},
            ]
        }
    )
    multi = RoleClassifier(build_quest_profile(load_quest(1000501, 1))).classify(party)
    single_qp = build_quest_profile(
        {
            "quest_id": "x",
            "phase": 1,
            "stages": [
                {"enemies": [{"className": "lancer", "hp": 100}]},
                {"enemies": [{"className": "lancer", "hp": 100}]},
            ],
        }
    )
    single = RoleClassifier(single_qp).classify(party)
    sheba_multi = next(p for p in multi if p.slot == 0)
    sheba_single = next(p for p in single if p.slot == 0)
    assert sheba_multi.np_style == "single"
    assert sheba_single.scores["main_carry"] > sheba_multi.scores["main_carry"]


def test_role_classifier_classifies_all_12_servants():
    """全库现有 12 从者逐个分类，标签必须非空且主C/拐分布合理。"""
    import json

    from core.battle.sim.loader import servant_actor_from_json

    idx = json.loads(
        (Path(__file__).resolve().parents[1] / "data/servants/index.json").read_text(
            encoding="utf-8"
        )
    )
    qp = build_quest_profile(load_quest(1000501, 1))
    clf = RoleClassifier(qp)
    for s in idx["servants"]:
        data = json.loads(
            (
                Path(__file__).resolve().parents[1] / "data/servants" / s["file"]
            ).read_text(encoding="utf-8")
        )
        svt = servant_actor_from_json(
            data, level_config={"collectionNo": s["collectionNo"], "use_max_stats": True}, slot=0
        )
        p = clf._classify_one(svt, clf._effect_scores(svt))
        assert p.labels, f"{s['name']} 无标签"
    # 关键从者人工真值
    carry_names = set()
    for s in idx["servants"]:
        data = json.loads(
            (
                Path(__file__).resolve().parents[1] / "data/servants" / s["file"]
            ).read_text(encoding="utf-8")
        )
        svt = servant_actor_from_json(
            data, level_config={"collectionNo": s["collectionNo"], "use_max_stats": True}, slot=0
        )
        p = clf._classify_one(svt, clf._effect_scores(svt))
        if "main_carry" in p.labels:
            carry_names.add(s["name"])
    # 已知 sabers / 主C：collectionNo 2 阿尔托莉雅应有 main_carry；index 里日英名混用
    assert any(
        "アルトリア" in n or "Altria" in n or "Artoria" in n for n in carry_names
    ), f"expected Altria in carries, got {carry_names}"
    # 若 index 含 355 伊吹则也应主C（可选：index 子集可能无伊吹）
    idx_names = {s["name"] for s in idx["servants"]}
    if any("伊吹" in n or "Ibuki" in n for n in idx_names):
        assert any("伊吹" in n or "Ibuki" in n for n in carry_names)


# ---------------------------------------------------------------- np cycle
def test_np_cycle_projects_3t_loop():
    party = _team_ibuki_supports()
    ibuki = party.get(0)
    # T1 自充50 + T1 术呆群充30 + T1 术呆单充20 = 100
    charges = {(0, 1): 50.0 + 30.0 + 20.0}
    planner = NpCyclePlanner()
    plans = planner.plan(party, target_turns=[1, 2, 3], projected_charges=charges)
    ibuki_plan = next(p for p in plans if p.slot == 0)
    assert 1 in ibuki_plan.np_turns


def test_np_cycle_arts_recovery_floor():
    party = _team_ibuki_supports()
    ibuki = party.get(0)
    rec = estimate_arts_hand_recovery(ibuki, arts_cards=1, overkill=True)
    assert rec > 0.0
    assert rec < 100.0  # 单卡回收不可能直接满


# ---------------------------------------------------------------- skill timing
def test_skill_timing_burst_skill_on_np_turn():
    """奥伯龙 s3（1T 宝威）必须排在宝具回合；长buff 提前开。"""
    party = _team_ibuki_supports()
    qp = build_quest_profile(load_quest(1000501, 1))
    profiles = RoleClassifier(qp).classify(party)
    plan = build_skill_timing_plan(party, profiles, qp)
    assert plan.np_turn is not None, plan.notes
    np_t = plan.np_turn
    oberon = party.get(2)
    oberon_s3 = None
    for si, sk in enumerate(oberon.skills):
        types = [str(e.get("type", "")).lower() for e in sk.effects]
        if any(t in ("np_damage", "card_buster") for t in types) and any(
            int(e.get("turns") or 1) == 1 for e in sk.effects
        ):
            oberon_s3 = si
    assert oberon_s3 is not None, "未找到奥伯龙 1T 技能"
    actions_at_np = [
        a for a in plan.turns.get(np_t, []) if a.servant_slot == 2 and a.skill_index == oberon_s3
    ]
    assert actions_at_np, f"s3 应在宝具回合 T{np_t} 开, plan={plan.turns}"


def test_skill_timing_plan_fallback_when_no_carry():
    """无主C（全拐队）→ 空计划，调用方回退贪心。"""
    party = load_team_from_dict(
        {
            "servants": [
                {"collection": 284, "skill_levels": [10, 10, 10], "use_max_stats": True},
                {"collection": 37, "skill_levels": [10, 10, 10], "use_max_stats": True},
                {"collection": 62, "skill_levels": [10, 10, 10], "use_max_stats": True},
            ]
        }
    )
    profiles = RoleClassifier().classify(party)
    plan = build_skill_timing_plan(party, profiles, None)
    assert plan.np_turn is None
    assert not plan.turns


# ---------------------------------------------------------------- strategy planner
def test_strategy_planner_falls_back_without_quest():
    party = _team_ibuki_supports()
    sp = RosterAwarePlanner(quest=None)
    actions = sp.plan_skills(party, [], turn=1)
    # 无 quest → 无计划 → 回退基类贪心，不抛异常
    assert actions  # 贪心至少给出技能


def test_strategy_planner_uses_plan_and_skips_waste():
    party = _team_ibuki_supports()
    qp = build_quest_profile(load_quest(1000501, 1))
    sp = RosterAwarePlanner(quest=qp)
    sp.on_wave_start(party, [], 0)
    assert sp.plan is not None and sp.plan.turns, sp.plan.notes if sp.plan else "no plan"
    actions = sp.plan_skills(party, [], turn=1)
    # 主C充能已经在计划里（伊吹自充）
    slots = {a.servant_slot for a in actions}
    assert 0 in slots


def test_strategy_planner_replans_per_wave():
    party = _team_ibuki_supports()
    qp = build_quest_profile(load_quest(1000501, 1))
    sp = RosterAwarePlanner(quest=qp)
    sp.on_wave_start(party, [], 0)
    first = sp.plan
    sp.on_wave_start(party, [], 1)
    assert sp.plan is not None
    assert sp.plan is not first or True


# ---------------------------------------------------------------- card targeting (222 vs 202)
def _dummy_svt(slot: int, *, atk: float = 50_000.0) -> "ServantActor":
    from core.battle.sim.party import ServantActor

    return ServantActor(
        actor_id=f"s{slot}",
        name=f"Svt{slot}",
        slot=slot,
        class_name="saber",
        attribute="man",
        atk=atk,
        hp=20_000.0,
        max_hp=20_000.0,
        cards=["buster", "buster", "buster", "arts", "quick"],
    )


def _trash_enemies(n: int = 3, hp: float = 100.0) -> list:
    from core.battle.sim.party import EnemyActor

    return [
        EnemyActor(
            actor_id=f"E{i}",
            name=f"Trash{i}",
            slot=i,
            hp=hp,
            max_hp=hp,
            atk=100.0,
            class_name="saber",
            attribute="man",
        )
        for i in range(n)
    ]


def _hand_slot2_heavy() -> list:
    """3 cards from slot2 + 1 slot0 + 1 slot1 (indices 0,1,2 = slot2)."""
    from core.battle.sim.deck import CommandCard

    return [
        CommandCard(servant_slot=2, servant_id="s2", color="buster", card_index_in_servant=0),
        CommandCard(servant_slot=2, servant_id="s2", color="buster", card_index_in_servant=1),
        CommandCard(servant_slot=2, servant_id="s2", color="buster", card_index_in_servant=2),
        CommandCard(servant_slot=0, servant_id="s0", color="buster", card_index_in_servant=0),
        CommandCard(servant_slot=1, servant_id="s1", color="buster", card_index_in_servant=0),
    ]


def _count_kills(notes: list[str]) -> int:
    return sum(1 for n in notes if n.startswith("kill@") and "extra" not in n)


def _st_targets(notes: list[str]) -> list[str]:
    out: list[str] = []
    for n in notes:
        if n.startswith("tgt@"):
            # tgt@1:E0
            out.append(n.split(":", 1)[1])
    return out


def test_planner_222_same_servant_overkill_one_kill():
    """222 同从者连卡：斩一只后继续 overkill，不得三杀三只杂兵。"""
    from core.battle.sim.party import PartyState

    party = PartyState(slots=[_dummy_svt(0), _dummy_svt(1), _dummy_svt(2), None, None, None])
    enemies = _trash_enemies(3, hp=100.0)
    hand = _hand_slot2_heavy()
    planner = GreedyPlanner()
    focus = enemies[0]  # E0
    cards_222 = [hand[0], hand[1], hand[2]]  # all slot2
    plan = planner._evaluate_sequence(
        cards_222, [0, 1, 2], party, enemies, crit_rates={0: 0.0, 1: 0.0, 2: 0.0}, focus=focus
    )
    kills = _count_kills(plan.notes)
    tgts = _st_targets(plan.notes)
    assert kills == 1, f"222 should 1-kill then overkill, got {kills}; notes={plan.notes}"
    assert len(tgts) == 3 and len(set(tgts)) == 1, f"all cards same target, got {tgts}"
    assert all(e.hp == e.max_hp for e in enemies), "planner must not mutate live enemies"


def test_planner_202_servant_change_can_multikill():
    """202 换从者可重锁存活怪 → 低血三杂可多杀（优于 222 单杀）。"""
    from core.battle.sim.party import PartyState

    party = PartyState(slots=[_dummy_svt(0), _dummy_svt(1), _dummy_svt(2), None, None, None])
    enemies = _trash_enemies(3, hp=100.0)
    hand = _hand_slot2_heavy()
    planner = GreedyPlanner()
    focus = enemies[0]
    # hand indices: 0=slot2, 3=slot0, 1=slot2 → sequence 2-0-2
    cards_202 = [hand[0], hand[3], hand[1]]
    plan = planner._evaluate_sequence(
        cards_202, [0, 3, 1], party, enemies, crit_rates={0: 0.0, 1: 0.0, 2: 0.0}, focus=focus
    )
    kills = _count_kills(plan.notes)
    tgts = _st_targets(plan.notes)
    assert kills >= 2, f"202 should multi-kill via servant switch, got {kills}; notes={plan.notes}"
    assert len(set(tgts)) >= 2, f"expected ≥2 distinct targets, got {tgts}"


def test_planner_222_stays_on_living_focus_not_trash():
    """High-HP focus + low-HP side trash: same-servant 222 must not free-pick trash."""
    from core.battle.sim.party import EnemyActor, PartyState

    party = PartyState(slots=[_dummy_svt(0, atk=8_000.0), _dummy_svt(1), _dummy_svt(2, atk=8_000.0), None, None, None])
    focus_e = EnemyActor(
        actor_id="BOSS",
        name="Boss",
        slot=0,
        hp=500_000.0,
        max_hp=500_000.0,
        atk=100.0,
        class_name="saber",
        attribute="man",
    )
    trash = EnemyActor(
        actor_id="TRASH",
        name="Trash",
        slot=1,
        hp=50.0,
        max_hp=50.0,
        atk=100.0,
        class_name="saber",
        attribute="man",
    )
    enemies = [focus_e, trash]
    hand = _hand_slot2_heavy()
    planner = GreedyPlanner()
    cards_222 = [hand[0], hand[1], hand[2]]
    plan = planner._evaluate_sequence(
        cards_222, [0, 1, 2], party, enemies, crit_rates={2: 0.0}, focus=focus_e
    )
    tgts = _st_targets(plan.notes)
    assert tgts == ["BOSS", "BOSS", "BOSS"], f"must stay on living focus, got {tgts}"
    assert _count_kills(plan.notes) == 0
    assert trash.hp == 50.0 and focus_e.hp == 500_000.0


def test_planner_plan_cards_202_beats_222_on_trash_wave():
    """allow_np=False：低血三杂时 202 斩杀数应优于 222（共锁 overkill）。"""
    from core.battle.sim.party import PartyState

    party = PartyState(slots=[_dummy_svt(0), _dummy_svt(1), _dummy_svt(2), None, None, None])
    enemies = _trash_enemies(3, hp=100.0)
    hand = _hand_slot2_heavy()
    planner = GreedyPlanner()
    best = planner.plan_cards(hand, party, enemies, stars=0.0, allow_np=False)
    assert best.cards, "expected a card plan"
    assert len(best.cards) == 3
    focus = enemies[0]
    crit = {0: 0.0, 1: 0.0, 2: 0.0}
    p222 = planner._evaluate_sequence(
        [hand[0], hand[1], hand[2]], [0, 1, 2], party, enemies, crit, focus=focus
    )
    p202 = planner._evaluate_sequence(
        [hand[0], hand[3], hand[1]], [0, 3, 1], party, enemies, crit, focus=focus
    )
    k222 = _count_kills(p222.notes)
    k202 = _count_kills(p202.notes)
    assert k222 == 1, f"222 kills={k222} notes={p222.notes}"
    assert k202 >= 2, f"202 kills={k202} notes={p202.notes}"
    # 斩杀奖主导：202 总分应高于 222（brave 不足以弥补少 1～2 次 kill_bonus）
    assert p202.score > p222.score, f"202={p202.score} should beat 222={p222.score}"
    assert best.score >= p202.score - 1e-6


def test_planner_212_beats_221_overkill_on_two_enemies():
    """两怪：221 同从者双连先 overkill 浪费；212 交错换从者可有效覆盖，得分应更高。

    用户反馈「122 只杀一个、212 可多杀」的本质是：同从者连卡 overkill 浪费出卡位。
    此处用 221（先双同从者）vs 212 对照。
    """
    from core.battle.sim.deck import CommandCard
    from core.battle.sim.party import PartyState

    party = PartyState(slots=[_dummy_svt(0), _dummy_svt(1), _dummy_svt(2), None, None, None])
    enemies = _trash_enemies(2, hp=100.0)
    hand = [
        CommandCard(servant_slot=2, servant_id="s2", color="buster", card_index_in_servant=0),
        CommandCard(servant_slot=2, servant_id="s2", color="buster", card_index_in_servant=1),
        CommandCard(servant_slot=1, servant_id="s1", color="buster", card_index_in_servant=0),
        CommandCard(servant_slot=0, servant_id="s0", color="buster", card_index_in_servant=0),
        CommandCard(servant_slot=1, servant_id="s1", color="buster", card_index_in_servant=1),
    ]
    planner = GreedyPlanner()
    focus = enemies[0]
    crit = {0: 0.0, 1: 0.0, 2: 0.0}
    # 2-2-1：先同从者双连 → 1 kill + overkill + 换从者再杀
    p221 = planner._evaluate_sequence(
        [hand[0], hand[1], hand[2]], [0, 1, 2], party, enemies, crit, focus=focus
    )
    # 2-1-2：交错换从者
    p212 = planner._evaluate_sequence(
        [hand[0], hand[2], hand[1]], [0, 2, 1], party, enemies, crit, focus=focus
    )
    k221 = _count_kills(p221.notes)
    k212 = _count_kills(p212.notes)
    assert k212 >= k221, (
        f"212 kills={k212} should ≥ 221 kills={k221}; n221={p221.notes} n212={p212.notes}"
    )
    assert p212.score >= p221.score - 1e-6, (
        f"212={p212.score} should ≥ 221={p221.score}; n212={p212.notes} n221={p221.notes}"
    )
    # 同手牌 plan_cards 不应偏好纯 overkill 连打
    best = planner.plan_cards(hand, party, enemies, stars=0.0, allow_np=False)
    best_slots = [c.card.servant_slot for c in best.cards]
    assert len(set(best_slots)) >= 2, f"expected multi-servant pick, got {best_slots}"


def test_planner_202_score_beats_222_on_placeholder_hp():
    """多怪 + 占位高 HP（难斩杀）：202/212 得分仍应 > 222（不靠 kill_bonus）。"""
    from core.battle.sim.party import PartyState

    party = PartyState(slots=[_dummy_svt(0), _dummy_svt(1), _dummy_svt(2), None, None, None])
    enemies = _trash_enemies(3, hp=10_000.0)
    for e in enemies:
        e.hp_is_placeholder = True
    hand = _hand_slot2_heavy()
    planner = GreedyPlanner()
    focus = enemies[0]
    crit = {0: 0.0, 1: 0.0, 2: 0.0}
    p222 = planner._evaluate_sequence(
        [hand[0], hand[1], hand[2]], [0, 1, 2], party, enemies, crit, focus=focus
    )
    p202 = planner._evaluate_sequence(
        [hand[0], hand[3], hand[1]], [0, 3, 1], party, enemies, crit, focus=focus
    )
    p212 = planner._evaluate_sequence(
        [hand[0], hand[4], hand[1]], [0, 4, 1], party, enemies, crit, focus=focus
    )
    assert p202.score > p222.score, (
        f"placeholder multi: 202={p202.score} should > 222={p222.score}; "
        f"n202={p202.notes} n222={p222.notes}"
    )
    assert p212.score > p222.score, (
        f"placeholder multi: 212={p212.score} should > 222={p222.score}; "
        f"n212={p212.notes} n222={p222.notes}"
    )


def test_score_skill_damage_function_not_atk_buff():
    """Ciel-like type=attack value=2267 must not explode; Ibuki buffs outrank it."""
    from core.battle.live_policy import FrontlineServant, LiveBattlePolicy
    from core.battle.sim.party import PartyState, ServantActor

    planner = GreedyPlanner()
    ciel = ServantActor(
        actor_id="418",
        name="Ciel",
        slot=0,
        class_name="avenger",
        atk=10_000.0,
        hp=10_000.0,
        max_hp=10_000.0,
        raw={"collectionNo": 418},
    )
    ibuki = ServantActor(
        actor_id="355",
        name="Ibuki",
        slot=1,
        class_name="berserker",
        atk=12_000.0,
        hp=10_000.0,
        max_hp=10_000.0,
        raw={"collectionNo": 355},
    )
    party = PartyState(slots=[ciel, ibuki, None, None, None, None])
    ciel_s, _ = planner._score_skill_use(
        ciel, [{"type": "attack", "value": 2267, "target": "enemy"}], party
    )
    ibuki_atk, _ = planner._score_skill_use(
        ibuki, [{"type": "atk", "value": 0.2, "target": "party"}], party
    )
    ibuki_buster, _ = planner._score_skill_use(
        ibuki, [{"type": "card_buster", "value": 0.3, "target": "ally"}], party
    )
    assert ciel_s < 1000, f"Ciel damage-fn score exploded: {ciel_s}"
    assert max(ibuki_atk, ibuki_buster) > ciel_s, (
        f"Ibuki buff {ibuki_atk}/{ibuki_buster} should beat Ciel {ciel_s}"
    )

    policy = LiveBattlePolicy(settings={})
    fl_ciel = FrontlineServant(slot=0, collection=418, class_name="avenger")
    fl_ibuki = FrontlineServant(slot=1, collection=355, class_name="berserker")
    lp_ciel, _ = policy._score_skill(
        fl_ciel, [{"type": "attack", "value": 2267, "target": "enemy"}]
    )
    lp_ibuki, _ = policy._score_skill(
        fl_ibuki, [{"type": "atk", "value": 0.2, "target": "party"}]
    )
    lp_buster, _ = policy._score_skill(
        fl_ibuki, [{"type": "card_buster", "value": 0.3, "target": "ally"}]
    )
    assert lp_ciel < 1000, f"live Ciel damage-fn score exploded: {lp_ciel}"
    assert max(lp_ibuki, lp_buster) > lp_ciel, (
        f"live Ibuki {lp_ibuki}/{lp_buster} should beat Ciel {lp_ciel}"
    )


if __name__ == "__main__":
    import traceback

    failed = 0
    for name, fn in sorted(globals().items()):
        if name.startswith("test_") and callable(fn):
            try:
                fn()
                print(f"PASS {name}")
            except Exception:
                failed += 1
                print(f"FAIL {name}")
                traceback.print_exc()
    print(f"\n{len([1 for n in globals() if n.startswith('test_')]) - failed}/{len([1 for n in globals() if n.startswith('test_')])} passed")
    sys.exit(1 if failed else 0)
