//! Card-selection simulation, damage estimation, and skill/NP scaling helpers for `Turn`.

use crate::policy::{ServantRuntimeStats, UNKNOWN};
use crate::servants_data::ServantSpec;
use crate::skill_effects::{ExactServantProfile, PassiveEffect, find_exact_profile};

use super::ActiveBuffs;

pub(super) const COLOR_ATK: [f64; 3] = [1.0, 0.8, 1.5]; // Arts / Quick / Buster base card multiplier
const COLOR_NP: [f64; 3] = [3.0, 1.0, 0.0]; // Arts / Quick / Buster base NP weight
const COLOR_STAR: [f64; 3] = [0.0, 2.0, 0.2]; // Arts / Quick / Buster base star weight
const POS_MUL: [f64; 3] = [1.0, 1.2, 1.4];

/// Infer exact FGO class advantage multiplier (`2.0x` / `1.5x` / `1.0x` / `0.5x`) from:
/// - card-strip `resist_flag` (`0=neutral/unknown`, `1=WEAK`, `2=RESIST`)
/// - known `enemy_class` (`1..=14`, when available from `BattleSimEnv` or `QuestIntel`)
/// - `attacker_class` (distinguishing `1.5x` Berserker/AlterEgo/Pretender/Beast WEAK from `2.0x`).
pub(super) fn infer_resist_mul(
    attacker_class: u8,
    resist_flag: i32,
    enemy_class: Option<u8>,
) -> f64 {
    let known_aff = enemy_class
        .filter(|&ec| ec > 0)
        .map(|ec| crate::sim_env::class_affinity(attacker_class, ec));
    match resist_flag {
        2 => 0.5,
        1 => {
            if let Some(aff) = known_aff {
                if aff > 1.01 {
                    return aff;
                }
            }
            match attacker_class {
                7 | 10 | 13 | 14 => 1.5,
                _ => 2.0,
            }
        }
        _ => {
            if let Some(aff) = known_aff {
                aff
            } else if attacker_class == 7 {
                1.5
            } else {
                1.0
            }
        }
    }
}

// Conservative FGO minimum random damage roll (0.900-1.099 range per Atlas Academy / Chaldea Laplace).
pub(super) const MIN_ROLL: f64 = 0.90;
// Baseline single normal card neutral damage estimate when servant ATK is unknown.
pub(super) const BASE_CARD_DMG: f64 = 4_500.0;
const AREA_NP_DMG: i32 = 22_000;
const SINGLE_NP_DMG: i32 = 52_000;

/// Standard FGO NP1..NP5 scaling curve (NP1=1.00x, NP2=1.33x, NP3=1.50x, NP4=1.58x, NP5=1.67x).
pub(crate) const NP_LV_SCALE: [f64; 5] = [1.0, 1.333, 1.5, 1.583, 1.667];

/// Standard FGO class ATK multiplier (`NiceClassAttackRate`).
pub(crate) fn class_atk_bonus(class_id: u8) -> f64 {
    match class_id {
        2 => 0.95,         // Archer
        3 => 1.05,         // Lancer
        5 | 6 => 0.90,     // Caster / Assassin
        7 | 8 | 9 => 1.10, // Berserker / Ruler / Avenger
        _ => 1.00,
    }
}

#[derive(Clone, Default)]
pub(super) struct SimOutcome {
    pub(super) score: f64,
    pub(super) kills: u8,
    pub(super) wave_cleared: bool,
    pub(super) np_count: u8,
    pub(super) corpse_locked: bool,
    pub(super) chain_label: String,
    pub(super) raw_dmg: f64,
    pub(super) effective_dmg: f64,
}

/// Lexicographic comparator: among any two hands that both clear the current wave,
/// prefer using FEWER Noble Phantasms (0 NP > 1 NP > 2 NPs > 3 NPs), EXCEPT on a
/// final-wave Boss (>= 25k HP) where a guaranteed 1-NP clear is preferred over risky
/// 0-NP facecards (still strictly preferring 1 NP over 2/3 NPs).
pub(super) fn is_better_outcome(a: &SimOutcome, b: &SimOutcome, final_boss_wave: bool) -> bool {
    if a.wave_cleared && b.wave_cleared && a.np_count != b.np_count {
        if final_boss_wave {
            let rank = |n: u8| match n {
                1 => 0u8,
                0 => 1,
                n => n,
            };
            return rank(a.np_count) < rank(b.np_count);
        }
        return a.np_count < b.np_count;
    }
    a.score > b.score
}

fn next_living(hp: &[i32; 6]) -> Option<i32> {
    hp.iter()
        .enumerate()
        .find(|&(_, &v)| v > 0)
        .map(|(i, _)| i as i32)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChainType {
    None,
    Arts,
    Quick,
    Buster,
    Mighty,
}

fn detect_chain(color: &[i32; 8], card: &[usize], sealed: &[bool; 5]) -> ChainType {
    if card.len() < 3 || card.iter().any(|&i| i < 5 && sealed[i]) {
        return ChainType::None;
    }
    let mut seen = [false; 3];
    for &idx in card {
        let c = color[idx];
        if !(0..=2).contains(&c) {
            return ChainType::None;
        }
        seen[c as usize] = true;
    }
    match seen {
        [true, false, false] => ChainType::Arts,
        [false, true, false] => ChainType::Quick,
        [false, false, true] => ChainType::Buster,
        [true, true, true] => ChainType::Mighty,
        _ => ChainType::None,
    }
}

/// Conservative FGO skill-level scaling from Lv.10 static DB value to actual skill level (1..=10).
pub(crate) fn scale_by_skill_lv(lv10_val: i32, skill_lv: Option<u32>) -> i32 {
    if lv10_val <= 0 {
        return 0;
    }
    let Some(lv) = skill_lv else { return lv10_val };
    if lv == 0 {
        return 0;
    }
    let ratio = 0.67 + 0.33 * ((lv.clamp(1, 10) - 1) as f64 / 9.0);
    ((lv10_val as f64) * ratio).round() as i32
}

pub(super) fn scale_charge_by_skill_lv(lv10_charge: i32, skill_lv: Option<u32>) -> i32 {
    scale_by_skill_lv(lv10_charge, skill_lv)
}

/// Plausibility guard for OCR-derived ATK: reject abnormally truncated readings below
/// one-third of the servant's LvMax base ATK and fall back to `atk_max`.
pub(crate) fn effective_atk(
    runtime: ServantRuntimeStats,
    profile: Option<&ExactServantProfile>,
) -> Option<i32> {
    if let Some(p) = profile.filter(|p| p.atk_max > 0) {
        return Some(match runtime.real_atk {
            Some(atk) if atk >= p.atk_max / 3 => atk,
            _ => p.atk_max,
        });
    }
    runtime.real_atk.filter(|&atk| atk > 0)
}

pub(super) fn estimate_np_dmg(
    spec: ServantSpec,
    runtime: ServantRuntimeStats,
    buffs: ActiveBuffs,
    is_area: bool,
) -> i32 {
    estimate_np_dmg_with_resist(spec, runtime, buffs, is_area, 1.0)
}

pub(super) fn estimate_np_dmg_with_resist(
    spec: ServantSpec,
    runtime: ServantRuntimeStats,
    buffs: ActiveBuffs,
    is_area: bool,
    resist_mul: f64,
) -> i32 {
    let np_scale = runtime
        .np_level
        .map_or(1.0, |lv| NP_LV_SCALE[lv.clamp(1, 5) as usize - 1]);
    let ce = runtime.ce_effect;
    if let Some(p) = find_exact_profile(spec.id) {
        let active = p.active_np(runtime.skill_form);
        let lv_idx = runtime.np_level.unwrap_or(1).clamp(1, 5) as usize - 1;
        let exact_np_mul = active.np_muls[lv_idx];
        let atk_mul = 1.0 + (buffs.atk_up + ce.atk_up + p.passive.atk_up) as f64 / 100.0;
        let np_dmg_mul =
            1.0 + (buffs.np_dmg_up + ce.np_dmg_up + p.passive.np_dmg_up) as f64 / 100.0;
        if let Some(atk) = effective_atk(runtime, Some(p)) {
            if atk > 0 && exact_np_mul > 0 {
                let col_idx = (active.np_color as usize).min(2);
                let col_mod = COLOR_ATK[col_idx];
                let card_mul = 1.0
                    + (buffs.card_up[col_idx] + ce.card_up[col_idx] + p.passive.card_up[col_idx])
                        as f64
                        / 100.0;
                let class_mul = class_atk_bonus(p.class_id);
                // Berserkers deal universal 1.5x class advantage unless resist explicitly overrides it.
                let adv_mul = if (resist_mul - 1.0).abs() > 0.01 {
                    resist_mul
                } else if p.class_id == 7 {
                    1.5
                } else {
                    1.0
                };
                return (0.23
                    * (atk as f64)
                    * (exact_np_mul as f64 / 100.0)
                    * col_mod
                    * class_mul
                    * adv_mul
                    * MIN_ROLL
                    * atk_mul
                    * card_mul
                    * np_dmg_mul
                    + p.passive.flat_dmg as f64) as i32;
            }
        }
        let base = if is_area { AREA_NP_DMG } else { SINGLE_NP_DMG };
        return ((base as f64) * np_scale * resist_mul * atk_mul * np_dmg_mul
            + p.passive.flat_dmg as f64) as i32;
    }
    let atk_mul = 1.0 + (buffs.atk_up + ce.atk_up) as f64 / 100.0;
    let np_dmg_mul = 1.0 + (buffs.np_dmg_up + ce.np_dmg_up) as f64 / 100.0;
    let base = if is_area { AREA_NP_DMG } else { SINGLE_NP_DMG };
    ((base as f64) * np_scale * resist_mul * atk_mul * np_dmg_mul) as i32
}

#[allow(clippy::too_many_arguments)]
pub(super) fn simulate_hand(
    card: &[usize],
    color: &[i32; 8],
    group: &[usize; 8],
    sealed: &[bool; 5],
    resist_raw: &[i32; 8],
    critical: &[f64; 5],
    needs_np: &[bool; 3],
    card_base_dmg: &[f64; 3],
    class_ids: &[u8; 3],
    enemy_classes: &[Option<u8>; 6],
    passives: &[PassiveEffect; 3],
    extra_aoe: &[bool; 3],
    np_types: &[u8; 3],
    grants_solemn: &[bool; 3],
    support_np_party_atk: &[Option<f64>; 3],
    np_dmgs: &[i32; 3],
    np_resist_loss: &[i32; 3],
    active_buffs: &[ActiveBuffs; 3],
    runtime_stats: &[ServantRuntimeStats; 3],
    mut sim_hp: [i32; 6],
    break_bars: &[u8; 6],
    mut cur_target: i32,
    living_count: u8,
    remaining_after: f64,
    support_np_useful: bool,
    support_np_survival: bool,
) -> SimOutcome {
    let chain = detect_chain(color, card, sealed);
    let total_living_hp: i64 = sim_hp.iter().filter(|&&h| h > 0).map(|&h| h as i64).sum();
    let has_known_hp = total_living_hp > 0;
    if has_known_hp && (cur_target < 0 || sim_hp[cur_target as usize] <= 0) {
        cur_target = next_living(&sim_hp).unwrap_or(cur_target);
    }
    let mut dyn_needs_np = *needs_np;

    // First-card bonuses (Mighty Chain grants ALL THREE simultaneously!).
    let (first_buster, first_arts, first_quick) = match chain {
        ChainType::Mighty => (true, true, true),
        _ => {
            let c0 = card.first().map(|&i| color[i]).unwrap_or(UNKNOWN);
            (c0 == 2, c0 == 0, c0 == 1)
        }
    };

    let mut kills = 0u8;
    let mut effective_dmg = 0.0_f64;
    let mut raw_dmg = 0.0_f64;
    let mut np_score = 0.0_f64;
    let mut star_score = 0.0_f64;
    let mut np_utility = 0.0_f64;
    let mut corpse_locked = false;
    let mut prev_servant: Option<usize> = None;
    let mut prev_was_np = false;
    let mut np_chain_count: u8 = 0;
    let mut st_np_on_break_bar = 0u8;
    let mut support_np_atk_bonus = 0.0_f64;

    for (pos, &idx) in card.iter().enumerate() {
        let srv = group[idx];

        // Noble Phantasm slot (5..=7): simulated in-order alongside command cards!
        if idx >= 5 {
            let s = idx - 5;
            let np_t = np_types[s];
            // Support NP ATK up (+30%) is additive with existing atk_up, not multiplicative.
            let base_atk_mul = (1.0
                + (active_buffs[s].atk_up + runtime_stats[s].ce_effect.atk_up + passives[s].atk_up)
                    as f64
                    / 100.0)
                .max(0.5);
            let atk_ratio = (base_atk_mul + support_np_atk_bonus) / base_atk_mul;
            let dmg = (np_dmgs[s] as f64) * atk_ratio;
            // Firing a functional NP drains that servant's gauge to 0%, so subsequent cards/Arts
            // Chain genuinely recharge them. Never award fake recharge value for dumping an
            // attacking NP into 100% enemy NP resistance for 0 damage!
            if np_t == 2 || dmg > 0.0 {
                dyn_needs_np[s] = true;
            }
            // Temporary enemy NP resistance opportunity cost: burning an attacking NP while
            // resistance is active forfeits `(unresisted - resisted)` future damage.
            let resist_opportunity_cost = (np_resist_loss[s] as f64) * 0.5;
            match np_t {
                1 => {
                    // AoE NP hits all living enemies.
                    if has_known_hp {
                        for hp in &mut sim_hp {
                            if *hp > 0 {
                                let rem = *hp as f64;
                                raw_dmg += dmg;
                                effective_dmg += dmg.min(rem);
                                *hp = (rem - dmg).max(0.0) as i32;
                                if *hp == 0 {
                                    kills += 1;
                                }
                            }
                        }
                        if cur_target >= 0 && sim_hp[cur_target as usize] == 0 {
                            cur_target = next_living(&sim_hp).unwrap_or(cur_target);
                        }
                    } else {
                        raw_dmg += dmg;
                        effective_dmg += dmg;
                    }
                    // Cross-wave opportunity cost: high on early waves, tiny tie-breaker on final wave.
                    let cost = if remaining_after > 0.0 {
                        35_000.0 * remaining_after
                    } else {
                        1_500.0
                    };
                    np_utility -= cost + resist_opportunity_cost;
                }
                0 => {
                    // Single-target NP always retargets if current target is already dead.
                    if has_known_hp {
                        if cur_target < 0 || sim_hp[cur_target as usize] <= 0 {
                            if let Some(next_t) = next_living(&sim_hp) {
                                cur_target = next_t;
                            }
                        }
                        if cur_target >= 0 && sim_hp[cur_target as usize] > 0 {
                            let t = cur_target as usize;
                            if break_bars[t] > 0 {
                                st_np_on_break_bar += 1;
                            }
                            let rem = sim_hp[t] as f64;
                            raw_dmg += dmg;
                            effective_dmg += dmg.min(rem);
                            sim_hp[t] = (rem - dmg).max(0.0) as i32;
                            if sim_hp[t] == 0 {
                                kills += 1;
                                cur_target = next_living(&sim_hp).unwrap_or(cur_target);
                            }
                        }
                    } else {
                        raw_dmg += dmg;
                        effective_dmg += dmg;
                    }
                    let cost = if remaining_after > 0.0 {
                        20_000.0 * remaining_after
                    } else {
                        1_500.0
                    };
                    np_utility -= cost + resist_opportunity_cost;
                }
                _ if support_np_party_atk[s].is_none() => {}
                _ => {
                    // Support NP (np_type == 2): zero direct damage; apply data-driven party ATK
                    // / enemy DEF-down boost from `profile.np_effect` (e.g. Castoria +30% ATK,
                    // Waver -30% DEF, Merlin 0% Turn-0 ATK). Only award the large survival bonus
                    // when enemy NP is full or an ally is low HP.
                    let enemies_still_alive = !has_known_hp || sim_hp.iter().any(|&h| h > 0);
                    if support_np_useful && enemies_still_alive {
                        let bonus = support_np_party_atk[s].unwrap_or_default();
                        support_np_atk_bonus += bonus;
                        let pos_val = if support_np_survival {
                            match pos {
                                0 => 22_000.0,
                                1 => 16_000.0,
                                _ => 8_000.0,
                            }
                        } else if bonus > 0.0 {
                            match pos {
                                0 => 4_000.0,
                                1 => 2_000.0,
                                _ => 0.0,
                            }
                        } else {
                            match pos {
                                0 => 1_500.0,
                                1 => 500.0,
                                _ => 0.0,
                            }
                        };
                        // FGO Overcharge (OC) physics: placing a Solemn Defense NP (e.g. Castoria #284)
                        // after 1 or 2 preceding NPs raises OC1 -> OC2/OC3, granting +1/+2 extra party-wide
                        // Solemn Defense hit blocks across the next 3 turns.
                        let solemn_oc_bonus = if grants_solemn[s] && np_chain_count > 0 {
                            (np_chain_count as f64) * if support_np_survival { 14_000.0 } else { 5_000.0 }
                        } else {
                            0.0
                        };
                        np_utility += pos_val + solemn_oc_bonus;
                    } else {
                        np_utility -= 15_000.0;
                    }
                }
            }
            if prev_was_np && np_t != 2 {
                // Slight Overcharge chain bonus when chaining damage NPs on a boss.
                np_utility += 500.0;
            }
            np_chain_count = np_chain_count.saturating_add(1);
            prev_servant = None; // NPs break consecutive normal-card corpse-locking
            prev_was_np = true;
            continue;
        }

        prev_was_np = false;
        if sealed[idx] {
            prev_servant = Some(srv);
            continue;
        }

        // FGO Corpse-Locking Rule:
        // If current target is dead, switching to a DIFFERENT servant retargets the next living enemy;
        // staying on the SAME servant locks onto the corpse (0 effective damage to living enemies!).
        let mut locked_this_card = false;
        if has_known_hp && cur_target >= 0 && sim_hp[cur_target as usize] <= 0 {
            if prev_servant != Some(srv) {
                if let Some(next_t) = next_living(&sim_hp) {
                    cur_target = next_t;
                } else {
                    locked_this_card = true;
                }
            } else {
                locked_this_card = true;
                corpse_locked = true;
            }
        }
        prev_servant = Some(srv);

        let col = color[idx];
        let col_idx = col.clamp(0, 2) as usize;
        let col_atk = if (0..=2).contains(&col) {
            COLOR_ATK[col_idx]
        } else {
            1.0
        };
        let col_np = if (0..=2).contains(&col) {
            COLOR_NP[col_idx]
        } else {
            1.0
        };
        let col_star = if (0..=2).contains(&col) {
            COLOR_STAR[col_idx]
        } else {
            0.5
        };

        let s_idx = srv.min(2);
        let b = active_buffs[s_idx];
        let ce = runtime_stats[s_idx].ce_effect;
        let ps = passives[s_idx];
        let atk_mul = 1.0 + (b.atk_up + ce.atk_up + ps.atk_up) as f64 / 100.0 + support_np_atk_bonus;
        let card_mul =
            1.0 + (b.card_up[col_idx] + ce.card_up[col_idx] + ps.card_up[col_idx]) as f64 / 100.0;
        let first_dmg_add = if first_buster { 0.5 } else { 0.0 };
        let buster_chain_add = if chain == ChainType::Buster && col == 2 {
            0.2
        } else {
            0.0
        };
        // True FGO crit expectation: (1-p)*1 + p*2*(1+crit_up) = 1 + p*(1 + 2*crit_up).
        let crit_rate = (critical[idx] + if first_quick { 0.2 } else { 0.0 }).min(1.0);
        let crit_up_frac = (b.crit_up + ce.crit_up + ps.crit_up) as f64 / 100.0;
        let crit_mul = 1.0 + crit_rate * (1.0 + 2.0 * crit_up_frac);
        let target_enemy_class = if has_known_hp && cur_target >= 0 {
            enemy_classes.get(cur_target as usize).copied().flatten()
        } else {
            None
        };
        let adv_mul = infer_resist_mul(class_ids[s_idx], resist_raw[idx], target_enemy_class);
        let card_dmg = card_base_dmg[s_idx]
            * (POS_MUL[pos.min(2)] * col_atk * card_mul + first_dmg_add + buster_chain_add)
            * atk_mul
            * crit_mul
            * adv_mul
            + (ps.flat_dmg as f64);

        let mut overkill = locked_this_card;
        if !locked_this_card {
            if has_known_hp && cur_target >= 0 && sim_hp[cur_target as usize] > 0 {
                let rem = sim_hp[cur_target as usize] as f64;
                let dealt = card_dmg.min(rem);
                raw_dmg += card_dmg;
                effective_dmg += dealt;
                sim_hp[cur_target as usize] = (rem - card_dmg).max(0.0) as i32;
                if sim_hp[cur_target as usize] == 0 {
                    kills += 1;
                    if card_dmg > rem * 1.15 {
                        overkill = true;
                    }
                }
            } else if !has_known_hp {
                raw_dmg += card_dmg;
                effective_dmg += card_dmg;
            }
        }

        let np_gain_mul = (1.0 + ((b.np_gain_up + ps.np_gain_up) as f64) / 100.0).max(0.1);
        let crit_np_mul = 1.0 + crit_rate;
        let np_gain = (col_np * POS_MUL[pos.min(2)] * card_mul + if first_arts { 1.0 } else { 0.0 })
            * np_gain_mul
            * crit_np_mul
            * if overkill { 1.35 } else { 1.0 };
        if dyn_needs_np[srv] {
            np_score += np_gain * 3.5;
        }
        star_score += (col_star * POS_MUL[pos.min(2)] + if first_quick { 0.8 } else { 0.0 })
            * if overkill { 1.2 } else { 1.0 };
    }

    // Penalize stacking 2+ ST NPs onto the same Break-bar target in a single turn.
    if st_np_on_break_bar > 1 {
        np_utility -= 60_000.0 * ((st_np_on_break_bar - 1) as f64);
    }

    // Brave Chain: 3 cards from the same servant grant a 4th Extra Attack on the same target.
    let brave = card.len() == 3
        && !card.iter().any(|&i| i < 5 && sealed[i])
        && group[card[0]] == group[card[1]]
        && group[card[1]] == group[card[2]];
    if brave {
        let srv = group[card[0]];
        // On a card-locked turn (all 5 command cards belong to one servant), prefer keeping that
        // servant's own NP + facecard Brave Chain intact rather than splicing in another servant's
        // NP purely for a Mighty Chain bonus when the single target is already one-shot.
        let card_locked_self_np_brave = card.iter().any(|&i| i >= 5 && i - 5 == srv)
            && group[..5].iter().all(|&g| g == srv);
        if card_locked_self_np_brave {
            np_utility += 12_000.0;
        }
        let s_idx = srv.min(2);
        let ps = passives[s_idx];
        let atk_mul = 1.0
            + (active_buffs[s_idx].atk_up + runtime_stats[s_idx].ce_effect.atk_up + ps.atk_up)
                as f64
                / 100.0
            + support_np_atk_bonus;
        let extra_buff_mul = 1.0 + (active_buffs[s_idx].extra_up + ps.extra_up) as f64 / 100.0;
        let extra_mul = match chain {
            ChainType::Arts | ChainType::Quick | ChainType::Buster => 3.5,
            _ => 2.0,
        };
        let first_extra_mul = if first_buster { 1.5 } else { 1.0 };
        let base_extra_dmg =
            card_base_dmg[s_idx] * first_extra_mul * extra_mul * extra_buff_mul * atk_mul;
        if extra_aoe[s_idx] {
            // Independent AoE Extra Attack (e.g. U-Olga Marie): hits all living enemies
            // without corpse-locking (0.5x per target when >=2 alive, 1.0x when 1 alive).
            if has_known_hp {
                let alive = sim_hp.iter().filter(|&&h| h > 0).count();
                if alive > 0 {
                    let aoe_scale = if alive > 1 { 0.5 } else { 1.0 };
                    for (pos_e, hp) in sim_hp.iter_mut().enumerate() {
                        if *hp > 0 {
                            let ec = enemy_classes.get(pos_e).copied().flatten();
                            let adv_mul = infer_resist_mul(class_ids[s_idx], resist_raw[card[0]], ec);
                            let per_target = base_extra_dmg * aoe_scale * adv_mul + (ps.flat_dmg as f64);
                            let rem = *hp as f64;
                            raw_dmg += per_target;
                            effective_dmg += per_target.min(rem);
                            *hp = (rem - per_target).max(0.0) as i32;
                            if *hp == 0 {
                                kills += 1;
                            }
                        }
                    }
                }
            } else {
                let adv_mul = infer_resist_mul(class_ids[s_idx], resist_raw[card[0]], None);
                let per_target = base_extra_dmg
                    * (if living_count > 1 { 0.5 } else { 1.0 })
                    * adv_mul
                    + (ps.flat_dmg as f64);
                let total_extra = per_target * (living_count.max(1) as f64);
                raw_dmg += total_extra;
                effective_dmg += total_extra;
            }
        } else {
            // Normal ST Extra Attack: retargets only if Card 3 was an NP (`prev_was_np`).
            if has_known_hp && prev_was_np && (cur_target < 0 || sim_hp[cur_target as usize] <= 0) {
                if let Some(next_t) = next_living(&sim_hp) {
                    cur_target = next_t;
                }
            }
            if has_known_hp && cur_target >= 0 && sim_hp[cur_target as usize] > 0 {
                let target_ec = enemy_classes.get(cur_target as usize).copied().flatten();
                let adv_mul = infer_resist_mul(class_ids[s_idx], resist_raw[card[0]], target_ec);
                let extra_dmg = base_extra_dmg * adv_mul + (ps.flat_dmg as f64);
                let rem = sim_hp[cur_target as usize] as f64;
                raw_dmg += extra_dmg;
                effective_dmg += extra_dmg.min(rem);
                sim_hp[cur_target as usize] = (rem - extra_dmg).max(0.0) as i32;
                if sim_hp[cur_target as usize] == 0 {
                    kills += 1;
                }
            } else if !has_known_hp {
                let adv_mul = infer_resist_mul(class_ids[s_idx], resist_raw[card[0]], None);
                let extra_dmg = base_extra_dmg * adv_mul + (ps.flat_dmg as f64);
                raw_dmg += extra_dmg;
                effective_dmg += extra_dmg;
            } else {
                corpse_locked = true;
                if dyn_needs_np[srv] {
                    np_score += 4.0;
                }
            }
        }
    }

    // Chain-level bonuses
    match chain {
        ChainType::Arts => {
            let mut seen = [false; 3];
            for &idx in card {
                seen[group[idx]] = true;
            }
            let needing = (0..3).filter(|&s| seen[s] && dyn_needs_np[s]).count();
            np_score += 20.0 * (needing as f64);
        }
        ChainType::Quick => {
            star_score += 20.0;
        }
        ChainType::Mighty => {
            star_score += 6.0;
            np_score += 5.0;
        }
        _ => {}
    }

    let chain_label = match (chain, brave) {
        (ChainType::Buster, true) => "红Brave".into(),
        (ChainType::Arts, true) => "蓝Brave".into(),
        (ChainType::Quick, true) => "绿Brave".into(),
        (ChainType::Mighty, true) => "Mighty+Brave".into(),
        (ChainType::Buster, false) => "三红链".into(),
        (ChainType::Arts, false) => "三蓝链".into(),
        (ChainType::Quick, false) => "三绿链".into(),
        (ChainType::Mighty, false) => "Mighty混色".into(),
        (ChainType::None, true) => "Brave链".into(),
        (ChainType::None, false) => "常规出卡".into(),
    };

    // Unified objective: kills + wave-clear (-1 turn reward) + effective damage + bounded kill safety
    // + NP/star + NP opportunity cost.
    let wave_cleared = living_count > 0 && kills >= living_count;
    let np_count = card.iter().filter(|&&idx| idx >= 5).count() as u8;
    let wave_clear_bonus = if wave_cleared { 60_000.0 } else { 0.0 };
    // Bounded kill-safety margin (capped at 40% of effective_dmg) so solid Buster/Brave clears
    // beat razor-thin 1.05x Arts-first hands that can leave 114 HP on low damage rolls.
    let safety_bonus = if wave_cleared {
        (raw_dmg - effective_dmg).max(0.0).min(effective_dmg * 0.40) * 0.60
    } else {
        0.0
    };
    // On a final-wave guaranteed clear (`remaining_after <= 0.0 && wave_cleared`), next-turn NP
    // and stars have zero value — maximize kill reliability instead of gambling for NP.
    let future_turn_val = if wave_cleared && remaining_after <= 0.0 {
        0.0
    } else {
        1.0
    };
    // Against high-HP Bosses (>= 300k HP) that won't die this turn, prioritize NP charging
    // (Arts Chains) over marginal facecard crit damage.
    let np_weight = if !wave_cleared && total_living_hp >= 300_000 {
        420.0
    } else {
        180.0
    };
    let score = (kills as f64) * 40_000.0
        + wave_clear_bonus
        + effective_dmg
        + safety_bonus
        + (np_score * np_weight + star_score * 60.0) * future_turn_val
        + np_utility;
    SimOutcome {
        score,
        kills,
        wave_cleared,
        np_count,
        corpse_locked,
        chain_label,
        raw_dmg,
        effective_dmg,
    }
}
