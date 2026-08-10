#!/usr/bin/env python3
"""伤害公式冒烟测试（不依赖设备）。"""

from __future__ import annotations

import sys
from pathlib import Path

_ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(_ROOT))

from core.battle.formulas import (
    CombatConstants,
    DamageInput,
    calc_damage,
    class_advantage,
    damage_range,
)


def main() -> int:
    const = CombatConstants.from_data()
    print("attack_rate", const.attack_rate)
    print("crit_mul", const.critical_multiplier)
    print("class_rel saber->lancer", class_advantage("saber", "lancer", const.class_relation))
    print("class_rel saber->archer", class_advantage("saber", "archer", const.class_relation))
    print("class_rel berserker->saber", class_advantage("berserker", "saber", const.class_relation))

    base = DamageInput(
        servant_atk=10000,
        card="buster",
        card_position=1,
        first_card="buster",
        attacker_class="berserker",
        defender_class="saber",
        is_critical=False,
        random_mod=1.0,
    )
    d = calc_damage(base, const)
    print("Berserker B vs Saber avg", round(d.damage, 1), d.breakdown)

    lo, avg, hi = damage_range(
        DamageInput(
            servant_atk=12000,
            card="buster",
            card_position=1,
            first_card="buster",
            attacker_class="saber",
            defender_class="lancer",
            is_critical=True,
            atk_mod=0.2,
            card_mod=0.5,
        ),
        const,
    )
    print(f"Saber crit B vs Lancer +buffs: {lo:.0f} ~ {avg:.0f} ~ {hi:.0f}")

    # 粗检：克制应明显高于被克
    adv = calc_damage(
        DamageInput(10000, card="buster", attacker_class="saber", defender_class="lancer"),
        const,
    ).damage
    dis = calc_damage(
        DamageInput(10000, card="buster", attacker_class="saber", defender_class="archer"),
        const,
    ).damage
    print(f"advantage {adv:.0f} vs disadvantage {dis:.0f} ratio={adv/dis:.2f}")
    assert adv > dis * 1.5, "职阶克制未正确加载或计算"
    assert d.damage > 0
    print("OK")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
