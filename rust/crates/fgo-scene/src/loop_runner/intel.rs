//! Battle HUD cache, calibration updates, and quest wave intel helpers.

use super::*;

impl SceneRunner {
    pub(super) fn cached_battle_numeric_hud(
        &mut self,
        frame: &RgbImage,
        include_bottom_hud: bool,
    ) -> BattleNumericHudOcr {
        if let Some(cached) = self.active_battle_hud_ocr {
            if !include_bottom_hud || cached.has_bottom_hud {
                return cached;
            }
        }
        let ot = Instant::now();
        let hud = read_battle_numeric_hud_batched(
            frame,
            &self.ocr_rois,
            self.config.numeric_ocr_mode,
            include_bottom_hud,
        );
        self.tick_ocr_ms += ot.elapsed().as_secs_f64() * 1000.0;
        self.active_battle_hud_ocr = Some(hud);
        hud
    }

    /// Returns true only when quest intel (verified against the live battle) confirms that
    /// `current_stage` is a single-enemy wave.
    pub(super) fn current_wave_is_single_enemy(
        &self,
        current_stage: i32,
        stage_total: i32,
        current_enemy_hp: [i32; 3],
    ) -> bool {
        let key = self.active_quest_intel_key();
        let Some(rec) = self.quest_intel.find_record(&key) else {
            return false;
        };
        if stage_total > 0 && rec.total_waves > 0 && rec.total_waves != stage_total {
            return false;
        }
        let cur_max = current_enemy_hp.iter().copied().filter(|&hp| hp > 0).max().unwrap_or(0);
        if let Some(w) = rec.waves.get(&current_stage) {
            if w.enemy_count != 1 {
                return false;
            }
            if cur_max > 0 && w.max_hp > 0 && (cur_max as f64) > (w.max_hp as f64) * 2.5 {
                return false;
            }
            return true;
        }
        false
    }

    pub(super) fn update_calibration_from_last_turn(
        &mut self,
        after_wave: Option<(i32, [i32; 3])>,
        observed_np: Option<[i32; 3]>,
    ) {
        let before_sum: i32 = self.last_turn_enemy_hp.iter().filter(|&&h| h > 0).sum();
        let same_wave = after_wave.is_some_and(|(st, _)| st == self.last_turn_stage);
        // Multi-reinforcement waves (or enemy heals) cause at least one slot's HP to rise
        // (including `0 -> >0` fresh spawns), invalidating `before_sum - after_sum` as damage.
        let any_enemy_hp_increased = same_wave
            && after_wave.is_some_and(|(_, after_hp)| {
                (0..3).any(|i| after_hp[i] > self.last_turn_enemy_hp[i])
            });
        let hp_delta_valid = same_wave && !any_enemy_hp_increased;
        let actual_eff = if hp_delta_valid {
            let after_sum: i32 = after_wave.unwrap().1.iter().filter(|&&h| h > 0).sum();
            (before_sum - after_sum).max(0)
        } else {
            0
        };
        // Exclude support NPs (np_type == 2, e.g. Castoria #284) so a support-NP + 2-facecard
        // turn calibrates facecard damage and never pollutes the support servant's NP multiplier.
        let attacking_np_slots: Vec<usize> = self
            .last_turn_np_slots
            .iter()
            .copied()
            .filter(|&slot| {
                let sid = self.field_servants.get(slot).copied().unwrap_or(0);
                fgo_battle::find_exact_profile(sid).is_none_or(|p| p.np_type != 2)
            })
            .collect();
        if attacking_np_slots.is_empty() && hp_delta_valid {
            // `last_turn_pred_eff_dmg` is already normalized to `1.00x` Expected roll
            // (directly from `BattleSimEnv::Expected`, or `/ 0.90` fallback for HeuristicPolicy).
            let mean_pred_eff = self.last_turn_pred_eff_dmg;
            if self.last_turn_facecard_servants.len() == 1 {
                self.calibration.observe_facecard_damage_for(
                    self.last_turn_facecard_servants[0],
                    actual_eff,
                    mean_pred_eff,
                );
            } else {
                self.calibration
                    .observe_facecard_damage(actual_eff, mean_pred_eff);
            }
        } else if attacking_np_slots.len() == 1 {
            let slot = attacking_np_slots[0];
            let sid = self.field_servants.get(slot).copied().unwrap_or(0);
            if let Some(tot) = self.last_turn_ocr_total_dmg {
                self.calibration
                    .observe_np_damage(sid, tot, self.last_turn_pred_raw_dmg);
            } else if hp_delta_valid && actual_eff > 0 {
                self.calibration
                    .observe_np_damage(sid, actual_eff, self.last_turn_pred_eff_dmg);
            }
        }
        if let (Some((slot, sid, pred_rf)), Some(nps)) =
            (self.last_turn_np_refund_est.take(), observed_np)
        {
            if slot < 3 && nps[slot] >= 0 {
                self.calibration.observe_np_refund(sid, nps[slot], pred_rf);
            }
        }
    }

    pub(super) fn active_mystic_code(&self) -> Option<(u32, u8)> {
        let acct = self.story_progress.active_account();
        if let Some(target_id) = self.config.preferred_mystic_code_id {
            let level = self
                .roster
                .owned_mystic_codes(acct)
                .into_iter()
                .find(|m| m.id == target_id)
                .map(|m| m.level)
                .or_else(|| {
                    self.equipped_mystic_code
                        .filter(|&(id, _)| id == target_id)
                        .map(|(_, lv)| lv)
                })
                .unwrap_or(1);
            return Some((target_id, level));
        }
        self.equipped_mystic_code
            .or_else(|| self.roster.equipped_mystic_code(acct))
    }

    pub(super) fn active_enemy_class(&self) -> Option<u8> {
        let intel_key = self.active_quest_intel_key();
        self.quest_intel
            .dominant_enemy_class(&intel_key)
            .or_else(|| self.quest_intel.dominant_enemy_class(&self.current_quest))
    }

    /// Resolve the active account's optimal pre-battle strategy from `QuestPhysics × RosterCache`.
    pub(super) fn resolve_battle_plan(&self) -> BattlePlan {
        let intel_key = self.active_quest_intel_key();
        let key = if !intel_key.is_empty() {
            intel_key
        } else {
            self.current_quest.clone()
        };
        let mut physics = QuestPhysics::from_intel(&self.quest_intel, &key);
        if physics.enemy_class.is_none() {
            physics.enemy_class = self.quest_intel.dominant_enemy_class(&self.current_quest);
        }
        if !physics.t1_pierce_nuke {
            physics.t1_pierce_nuke = self.quest_intel.has_t1_pierce_nuke(&self.current_quest);
        }
        if physics.fallback_tactic.is_none() {
            physics.fallback_tactic = self.quest_intel.quest_tactic(&self.current_quest).cloned();
        }
        plan_quest_strategy(&physics, &self.roster, self.active_account())
    }

    /// True on Turn 1 when the current quest has an objective Turn-1 Pierce-Invincibility nuke
    /// (e.g. Goetia's Turn-1 Ars Almadel Salomonis).
    pub(super) fn active_enemy_pierce_nuke(&self) -> bool {
        if self.battle_turn > 1 {
            return false;
        }
        let intel_key = self.active_quest_intel_key();
        self.quest_intel.has_t1_pierce_nuke(&intel_key)
            || self.quest_intel.has_t1_pierce_nuke(&self.current_quest)
    }

    /// Active enemy NP damage resistance `(resist_pct, remaining_turns)` on the current battle
    /// turn, computed from objective static quest buffs (e.g. Goetia's 3-turn Nega-Summon).
    pub(super) fn active_enemy_np_resist(&self) -> (u8, u8) {
        let intel_key = self.active_quest_intel_key();
        let (pct, total_turns) = {
            let r = self.quest_intel.enemy_np_resist(&intel_key);
            if r.1 > 0 {
                r
            } else {
                self.quest_intel.enemy_np_resist(&self.current_quest)
            }
        };
        if pct == 0 || total_turns == 0 {
            return (0, 0);
        }
        let elapsed = self.battle_turn.saturating_sub(1).min(255) as u8;
        let rem = total_turns.saturating_sub(elapsed);
        if rem > 0 { (pct, rem) } else { (0, 0) }
    }

    /// Build an isolated quest intelligence key:
    /// - For confirmed main-story quests, append the active phase `(p/n)` so different
    ///   phases of the same section never merge/pollute each other.
    /// - Reject `"default"` / UI-noise keys so mid-battle or formation-only starts never
    ///   read or overwrite a shared junk bucket.
    pub(super) fn active_quest_intel_key(&self) -> String {
        if !crate::quest_intel::is_cacheable_quest_key(&self.current_quest) {
            return String::new();
        }
        let base = self.current_quest.trim();
        if self.active_quest_is_main && !base.contains('/') && !base.contains('／') {
            if let Some((_, q, phase)) = self.story_progress.current() {
                if q.phase_count > 1 {
                    return format!(
                        "{base} ({}/{})",
                        (phase + 1).min(q.phase_count),
                        q.phase_count
                    );
                }
            }
        }
        base.to_string()
    }

    pub(super) fn upcoming_max_hp(&self, stage_hint: i32) -> Option<i32> {
        let key = self.active_quest_intel_key();
        self.quest_intel.upcoming_wave_max_hp(&key, stage_hint)
    }

    pub(super) fn upcoming_waves_intel(&self, stage_hint: i32) -> Vec<[i32; 3]> {
        let key = self.active_quest_intel_key();
        self.quest_intel.upcoming_waves(&key, stage_hint)
    }

    pub(super) fn upcoming_intel_validated(
        &self,
        stage: i32,
        stage_total: i32,
        enemy_hp: [i32; 3],
    ) -> (Option<i32>, Vec<[i32; 3]>) {
        let key = self.active_quest_intel_key();
        (
            self.quest_intel
                .upcoming_wave_max_hp_validated(&key, stage, stage_total, enemy_hp),
            self.quest_intel
                .upcoming_waves_validated(&key, stage, stage_total, enemy_hp),
        )
    }

    pub(super) fn upcoming_wave_enemies_validated(
        &self,
        stage: i32,
        stage_total: i32,
        enemy_hp: [i32; 3],
    ) -> Vec<Vec<fgo_battle::UpcomingEnemySpec>> {
        let key = self.active_quest_intel_key();
        self.quest_intel
            .upcoming_wave_enemies_validated(&key, stage, stage_total, enemy_hp)
    }
}
