//! Card-selection simulation, damage estimation, and skill/NP scaling helpers for `Turn`.

use crate::policy::{ServantRuntimeStats, UNKNOWN};
use crate::servants_data::ServantSpec;
use crate::skill_effects::{ExactServantProfile, find_exact_profile};

use super::ActiveBuffs;

pub(super) const RESIST_MUL: [f64; 3] = [1.0, 2.0, 0.5]; // neutral / weak (2.0x) / resist (0.5x)
pub(super) const COLOR_ATK: [f64; 3] = [1.0, 0.8, 1.5]; // Arts / Quick / Buster base card multiplier
const COLOR_NP: [f64; 3] = [3.0, 1.0, 0.0]; // Arts / Quick / Buster base NP weight
const COLOR_STAR: [f64; 3] = [0.0, 2.0, 0.2]; // Arts / Quick / Buster base star weight
const POS_MUL: [f64; 3] = [1.0, 1.2, 1.4];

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

#[derive(Default)]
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
    let atk_mul = 1.0 + (buffs.atk_up + ce.atk_up) as f64 / 100.0;
    let np_dmg_mul = 1.0 + (buffs.np_dmg_up + ce.np_dmg_up) as f64 / 100.0;
    if let Some(p) = find_exact_profile(spec.id) {
        if let Some(atk) = effective_atk(runtime, Some(p)) {
            if atk > 0 && p.np_mul > 0 {
                let col_idx = (p.np_color as usize).min(2);
                let col_mod = COLOR_ATK[col_idx];
                let card_mul = 1.0 + (buffs.card_up[col_idx] + ce.card_up[col_idx]) as f64 / 100.0;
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
                    * (p.np_mul as f64 / 100.0)
                    * np_scale
                    * col_mod
                    * class_mul
                    * adv_mul
                    * MIN_ROLL
                    * atk_mul
                    * card_mul
                    * np_dmg_mul) as i32;
            }
        }
    }
    let base = if is_area { AREA_NP_DMG } else { SINGLE_NP_DMG };
    ((base as f64) * np_scale * resist_mul * atk_mul * np_dmg_mul) as i32
}

#[allow(clippy::too_many_arguments)]
pub(super) fn simulate_hand(
    card: &[usize],
    color: &[i32; 8],
    group: &[usize; 8],
    sealed: &[bool; 5],
    resist: &[f64; 8],
    critical: &[f64; 5],
    needs_np: &[bool; 3],
    card_base_dmg: &[f64; 3],
    is_berserker: &[bool; 3],
    np_types: &[u8; 3],
    np_dmgs: &[i32; 3],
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
    let has_known_hp = sim_hp.iter().any(|&h| h > 0);
    if has_known_hp && (cur_target < 0 || sim_hp[cur_target as usize] <= 0) {
        cur_target = next_living(&sim_hp).unwrap_or(cur_target);
    }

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
                + (active_buffs[s].atk_up + runtime_stats[s].ce_effect.atk_up) as f64 / 100.0)
                .max(0.5);
            let atk_ratio = (base_atk_mul + support_np_atk_bonus) / base_atk_mul;
            let dmg = (np_dmgs[s] as f64) * atk_ratio;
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
                    np_utility -= cost;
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
                    np_utility -= cost;
                    // Against multiple enemies, leading with a Buster ST NP (e.g. NP-B-B) gives
                    // the +0.5 Buster first-card bonus AND retargets immediately upon kill instead
                    // of wasting facecards chipping a target the NP alone can one-shot.
                    // Only worth a lead when normal cards follow: with an all-NP hand there is
                    // no wasted facecard damage to recover, and a useful support NP should lead.
                    if living_count >= 2
                        && pos == 0
                        && color[idx] == 2
                        && card[pos + 1..].iter().any(|&i| i < 5)
                    {
                        np_utility += 15_000.0;
                    }
                }
                _ => {
                    // Support NP (np_type == 2, e.g. Castoria): zero direct damage, grants +30% ATK
                    // to subsequent cards/NPs in the same turn, so it should lead (pos 0) rather
                    // than trail behind attacking NPs. Only award the large survival bonus when
                    // enemy NP is full or an ally is low HP; otherwise let real additive damage
                    // decide between Support NP + 2 NPs vs 2 NPs + a high-crit facecard.
                    let enemies_still_alive = !has_known_hp || sim_hp.iter().any(|&h| h > 0);
                    if support_np_useful && enemies_still_alive {
                        support_np_atk_bonus += 0.30;
                        let pos_val = if support_np_survival {
                            match pos {
                                0 => 22_000.0,
                                1 => 16_000.0,
                                _ => 8_000.0,
                            }
                        } else {
                            match pos {
                                0 => 4_000.0,
                                1 => 2_000.0,
                                _ => 0.0,
                            }
                        };
                        np_utility += pos_val;
                    } else {
                        np_utility -= 15_000.0;
                    }
                }
            }
            if prev_was_np && np_t != 2 {
                // Slight Overcharge chain bonus when chaining damage NPs on a boss.
                np_utility += 500.0;
            }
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
        let atk_mul = 1.0 + (b.atk_up + ce.atk_up) as f64 / 100.0 + support_np_atk_bonus;
        let card_mul = 1.0 + (b.card_up[col_idx] + ce.card_up[col_idx]) as f64 / 100.0;
        let first_dmg_add = if first_buster { 0.5 } else { 0.0 };
        let buster_chain_add = if chain == ChainType::Buster && col == 2 {
            0.2
        } else {
            0.0
        };
        // True FGO crit expectation: (1-p)*1 + p*2*(1+crit_up) = 1 + p*(1 + 2*crit_up).
        let crit_rate = (critical[idx] + if first_quick { 0.2 } else { 0.0 }).min(1.0);
        let crit_up_frac = (b.crit_up + ce.crit_up) as f64 / 100.0;
        let crit_mul = 1.0 + crit_rate * (1.0 + 2.0 * crit_up_frac);
        let adv_mul = if (resist[idx] - 1.0).abs() > 0.01 {
            resist[idx]
        } else if is_berserker[s_idx] {
            1.5
        } else {
            1.0
        };
        let card_dmg = card_base_dmg[s_idx]
            * (POS_MUL[pos.min(2)] * col_atk * card_mul + first_dmg_add + buster_chain_add)
            * atk_mul
            * crit_mul
            * adv_mul;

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

        let np_gain = (col_np * POS_MUL[pos.min(2)] + if first_arts { 1.0 } else { 0.0 })
            * crit_mul
            * if overkill { 1.35 } else { 1.0 };
        if needs_np[srv] {
            np_score += np_gain * 5.0;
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
        let s_idx = srv.min(2);
        let atk_mul =
            1.0 + (active_buffs[s_idx].atk_up + runtime_stats[s_idx].ce_effect.atk_up) as f64 / 100.0;
        let extra_mul = match chain {
            ChainType::Arts | ChainType::Quick | ChainType::Buster => 3.5,
            _ => 2.0,
        };
        let extra_dmg = card_base_dmg[s_idx] * extra_mul * atk_mul * resist[card[0]];
        if has_known_hp && cur_target >= 0 && sim_hp[cur_target as usize] > 0 {
            let rem = sim_hp[cur_target as usize] as f64;
            raw_dmg += extra_dmg;
            effective_dmg += extra_dmg.min(rem);
            sim_hp[cur_target as usize] = (rem - extra_dmg).max(0.0) as i32;
            if sim_hp[cur_target as usize] == 0 {
                kills += 1;
            }
        } else if !has_known_hp {
            raw_dmg += extra_dmg;
            effective_dmg += extra_dmg;
        } else {
            corpse_locked = true;
            if needs_np[srv] {
                np_score += 4.0;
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
            let needing = (0..3).filter(|&s| seen[s] && needs_np[s]).count();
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

    // Unified objective: kills + wave-clear (-1 turn reward) + effective damage + NP/star + NP opportunity cost.
    let wave_cleared = living_count > 0 && kills >= living_count;
    let np_count = card.iter().filter(|&&idx| idx >= 5).count() as u8;
    let wave_clear_bonus = if wave_cleared { 60_000.0 } else { 0.0 };
    let score = (kills as f64) * 40_000.0
        + wave_clear_bonus
        + effective_dmg
        + np_score * 180.0
        + star_score * 60.0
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
