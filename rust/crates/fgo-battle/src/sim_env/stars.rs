//! Star allocation is stochastic even at fixed total stars. Keep its random
//! stream separate from deck order, enemy targeting and damage rolls.
use super::{BattleSimEnv, SimServant, SkillAction, TargetMode, TimedBuff, find_exact_profile};
use crate::skill_effects::SkillEffect;

struct StarRng(u64);

impl StarRng {
    fn draw(&mut self, bound: u64) -> u64 {
        // SplitMix64. A new distribution for the same hand reuses the same draws.
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut x = self.0;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
        (x ^ (x >> 31)) % bound
    }
}

impl BattleSimEnv {
    fn distribute(&mut self, keep: [i32; 5]) {
        let stars = self.stars.clamp(0, 50);
        if stars == 0 || stars == 50 {
            self.hand_crit = [stars / 5; 5];
            return;
        }
        let mut rng = StarRng(self.star_seed);
        let mut bonus = [50, 20, 20, 0, 0];
        for i in (1..5).rev() {
            bonus.swap(i, rng.draw(i as u64 + 1) as usize);
        }
        let weights: [u64; 5] = std::array::from_fn(|i| {
            let s = &self.party[self.hand_groups[i].min(2)];
            let color = self.hand_colors[i].clamp(0, 2) as usize;
            let base = find_exact_profile(s.id).map_or(100, |p| p.star_absorb);
            let rate = s.buffs.iter().map(|b| b.star_weight[color]).sum::<i32>();
            (base as u64 * (1000 + rate).max(0) as u64 / 1000) + bonus[i]
        });
        let mut counts = keep;
        let assigned = counts.iter().sum::<i32>();
        // A later battery should not replay the random draws used by earlier stars.
        for _ in 0..assigned {
            rng.draw(1);
        }
        for _ in assigned..stars {
            let mut pool =
                std::array::from_fn::<_, 5, _>(|i| if counts[i] < 10 { weights[i] } else { 0 });
            let mut sum = pool.iter().sum();
            if sum == 0 {
                // Even suppressed cards can receive stars once every other card is full.
                pool = counts.map(|n| u64::from(n < 10));
                sum = pool.iter().sum();
            }
            let mut ticket = rng.draw(sum);
            for (count, weight) in counts.iter_mut().zip(pool) {
                if ticket < weight {
                    *count += 1;
                    break;
                }
                ticket -= weight;
            }
        }
        self.hand_crit = counts;
    }

    pub(crate) fn apply_stars_to_hand_crit(&mut self) {
        self.distribute([0; 5]);
    }

    pub(super) fn grant_stars(&mut self, amount: i32) {
        let assigned = self.hand_crit.iter().sum::<i32>();
        self.stars = (self.stars.max(assigned) + amount).clamp(0, 99);
        self.distribute(self.hand_crit);
    }

    /// Only accept a complete observation. A hidden command-screen counter
    /// must not overwrite an observed allocation with a speculative star count.
    pub(crate) fn observe_card_crits(&mut self, crits: [i32; 5]) {
        if crits.iter().all(|c| (0..=10).contains(c)) {
            self.hand_crit = crits;
            let allocated = crits.iter().sum::<i32>();
            self.stars = if allocated == 50 {
                self.stars.max(50)
            } else {
                allocated
            };
        } else {
            self.apply_stars_to_hand_crit();
        }
    }

    pub(super) fn apply_star_skill(
        &mut self,
        act: SkillAction,
        eff: SkillEffect,
        level: Option<u32>,
    ) {
        let lv = (level.unwrap_or(10).clamp(1, 10) - 1) as usize;
        let mut reweight = false;
        for modifier in eff.star_mods {
            let values = modifier.values;
            let value = values[lv.min(values.len() - 1)];
            for (slot, s) in self.party.iter_mut().enumerate() {
                let receives = match modifier.target {
                    TargetMode::Party => true,
                    TargetMode::SelfOnly => slot == act.servant,
                    TargetMode::SingleAlly => slot == act.target.saturating_sub(1).min(2),
                    TargetMode::OtherAllies => slot != act.servant,
                    TargetMode::Enemy => false,
                };
                if !receives || s.hp <= 0 || value == 0 {
                    continue;
                }
                let mut buff = TimedBuff {
                    turns_left: modifier.turns,
                    ..Default::default()
                };
                let at = |i: usize| {
                    if modifier.colors & (1 << i) != 0 {
                        value
                    } else {
                        0
                    }
                };
                if modifier.weight {
                    buff.star_weight = std::array::from_fn(at);
                    reweight = true;
                } else {
                    buff.star_drop = std::array::from_fn(at);
                }
                s.buffs.push(buff);
            }
        }
        let gain = eff
            .star_gain_levels
            .get(lv)
            .copied()
            .unwrap_or(eff.star_gain);
        if reweight {
            self.stars = (self.stars + gain).min(99);
            self.apply_stars_to_hand_crit();
        } else if gain > 0 {
            self.grant_stars(gain);
        }
    }
}

/// Shared hit partition for NP and star generation. The final hit absorbs
/// integer rounding. The hit reaching the target's HP starts Overkill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Hits {
    pub normal: i32,
    pub overkill: i32,
}

impl Hits {
    pub fn new(hp: i32, damage: i32, weights: &[u8]) -> Self {
        let count = weights.len() as i32;
        let mut normal = count;
        let hp = i64::from(hp.max(0));
        let damage = i64::from(damage);
        if damage > 0 && damage >= hp {
            let sum = weights.iter().map(|&w| i64::from(w)).sum::<i64>().max(1);
            let mut dealt = 0;
            for (i, &w) in weights.iter().enumerate() {
                // The final hit uses the remainder rather than rounding down again.
                dealt = if i + 1 == weights.len() {
                    damage
                } else {
                    dealt + damage * i64::from(w) / sum
                };
                if dealt >= hp {
                    normal = i as i32;
                    break;
                }
            }
        }
        Self {
            normal,
            overkill: count - normal,
        }
    }

    /// Expected drops in thousandths of a star. Round once across the turn.
    /// Atlas CN NiceCard order, simulator color order A/Q/B/Extra.
    pub fn drops(
        self,
        s: &SimServant,
        color: usize,
        pos: usize,
        card_mul: f64,
        quick: bool,
        crit: f64,
    ) -> i32 {
        let card = [[0, 0, 0], [800, 1300, 1800], [100, 150, 200], [1000; 3]][color][pos];
        let base = find_exact_profile(s.id).map_or(0, |p| p.star_gen + p.passive_star_gen[color]);
        let skill = s.buffs.iter().map(|b| b.star_drop[color]).sum::<i32>();
        let rate =
            base + skill + (card as f64 * card_mul.max(0.0)) as i32 + if quick { 200 } else { 0 };
        // No server-specific target star-rate adjustment is assumed.
        let per_hit = |r: i32| {
            let normal = r.clamp(0, 3000);
            normal + (((r + 200).clamp(0, 3000) - normal) as f64 * crit).round() as i32
        };
        self.normal * per_hit(rate) + self.overkill * per_hit(rate + 300)
    }
}

#[cfg(test)]
mod tests {
    use super::Hits;
    use crate::sim_env::{BattleSimEnv, SimEnemy, SimQuest, SimServant};

    #[test]
    fn star_allocation_conserves_stars_and_preserves_observed_crits() {
        let mut env = BattleSimEnv::new(
            SimQuest { name: "Stars".into(), waves: vec![vec![SimEnemy::new("Boss", 1, 50_000, 5)]] },
            [SimServant::new(450, 0), SimServant::new(142, 0), SimServant::new(376, 0)],
            7,
        );
        for stars in [0, 1, 17, 49, 50, 99] {
            env.stars = stars;
            env.apply_stars_to_hand_crit();
            let allocated = env.hand_crit;
            assert_eq!(allocated.iter().sum::<i32>(), stars.min(50));
            assert!(allocated.iter().all(|n| (0..=10).contains(n)));
            env.apply_stars_to_hand_crit();
            assert_eq!(env.hand_crit, allocated);
        }
        let observed = [0, 1, 4, 10, 2];
        env.observe_card_crits(observed);
        assert_eq!(env.hand_crit, observed);
        assert_eq!(env.stars, 17);
        env.grant_stars(3);
        assert_eq!(env.hand_crit.iter().sum::<i32>(), 20);
        assert!(env.hand_crit.into_iter().zip(observed).all(|(new, old)| new >= old));
    }

    #[test]
    fn lethal_hit_counts_for_overkill_and_final_hit_takes_rounding_remainder() {
        assert_eq!(Hits::new(33, 101, &[33, 67]), Hits { normal: 0, overkill: 2 });
        assert_eq!(Hits::new(101, 101, &[33, 67]), Hits { normal: 1, overkill: 1 });
        assert_eq!(Hits::new(102, 101, &[33, 67]), Hits { normal: 2, overkill: 0 });
        assert_eq!(Hits::new(0, 0, &[33, 67]), Hits { normal: 2, overkill: 0 });
    }
}
