//! Per-screen cooldown and streak reset bookkeeping.

use super::*;

impl SceneRunner {
    pub(super) fn remember(&mut self, screen: Screen) {
        if screen != Screen::Home {
            self.home_cool = 0;
            self.home_scrolls = 0;
            self.home_scroll.reset();
            self.home_scroll_settling = false;
            self.home_uncompleted_fallback_used = false;
        }
        if screen != Screen::ChaldeaGate {
            self.chaldea_cool = 0;
            self.chaldea_scrolls = 0;
            self.chaldea_scroll.reset();
            self.chaldea_scroll_settling = false;
        }
        if screen != Screen::EmptySpot {
            self.empty_spot_cool = 0;
            self.empty_spot_settle.reset();
        }
        if screen != Screen::BattleCommand {
            self.cmd_settle.reset();
        }
        if screen != Screen::Result {
            self.result_next_cool = 0;
        }
        if screen != Screen::FriendRequest {
            self.friend_cool = 0;
        }
        if screen != Screen::Dialog {
            self.last_dialog_sig = None;
            self.dialog_same_sig_streak = 0;
            self.dialog_prev_frame = None;
        }
        if screen != Screen::StoryMap {
            self.map_cool = 0;
            self.map_tap_attempts = 0;
        }
        // A notice over the list is feedback on the same tap, not a fresh selection.
        let selection_pending = matches!(
            screen,
            Screen::QuestDetail | Screen::Dialog | Screen::Unknown | Screen::Loading
                | Screen::Movie | Screen::EmptySpot | Screen::Network | Screen::ApEmpty
                | Screen::Banner
        );
        if !selection_pending && self.farm_selection.take().is_some() {
            self.quest_tap_attempts = 0;
        }
        if self.farm_selection.is_none() && !matches!(screen, Screen::QuestDetail | Screen::EmptySpot) {
            self.quest_cool = 0;
            self.farm_list_scrolls = 0;
            self.grand_duel_scroll.reset();
            self.grand_duel_saw_locked = false;
            self.last_quest_detail_reason = None;
        }
        if screen != Screen::Formation {
            self.form_cool = 0;
            self.formation_mc_checked = false;
            self.formation_tactic_attempts = 0;
        }
        if matches!(
            screen,
            Screen::Home
                | Screen::ChaldeaGate
                | Screen::StoryMap
                | Screen::QuestDetail
                | Screen::Support
                | Screen::Result
        ) {
            self.formation_scans = 0;
        }
        if matches!(
            screen,
            Screen::Support
                | Screen::Formation
                | Screen::Story
                | Screen::BattleSkill
                | Screen::BattleCommand
                | Screen::Result
        ) || (screen == Screen::EmptySpot && self.quest_cool == 0 && self.farm_selection.is_none())
        {
            self.quest_tap_attempts = 0;
        }
        if matches!(
            screen,
            Screen::StoryMap
                | Screen::QuestDetail
                | Screen::EmptySpot
                | Screen::BattleSkill
                | Screen::BattleCommand
        ) {
            self.chapter_advanced_this_clear = false;
        }
        if matches!(
            screen,
            Screen::QuestDetail
                | Screen::Support
                | Screen::Formation
                | Screen::Story
                | Screen::BattleSkill
                | Screen::BattleCommand
                | Screen::Result
        ) {
            self.map_recenter_attempts = 0;
            self.map_pan_steps = 0;
            self.last_progress_spot = None;
            self.last_map_node_name = None;
            self.empty_progress_spots.clear();
        }
        if screen == Screen::Home {
            self.last_progress_spot = None;
            if self.map_recenter_attempts == 0 {
                self.last_map_node_name = None;
                self.map_pan_steps = 0;
            }
            self.empty_progress_spots.clear();
        }
        if screen != Screen::Support && matches!(self.guest_pick, support_choice::GuestPick::Seen(_)) {
            self.guest_pick = support_choice::GuestPick::Idle;
        }
        if !matches!(
            screen,
            Screen::Support | Screen::Dialog | Screen::Banner | Screen::Unknown
        ) {
            self.support_scrolls = 0;
            self.support_refreshes = 0;
            self.support_class_attempts = 0;
            self.support_stagnant_scrolls = 0;
            self.guest_pick = support_choice::GuestPick::Idle;
            self.support_best_seen_score = 0;
            self.last_support_frame = None;
        }

        // Transient overlays and black animation frames inside a fight preserve policy state.
        if matches!(
            screen,
            Screen::Dialog
                | Screen::Banner
                | Screen::FriendRequest
                | Screen::Network
                | Screen::Movie
                | Screen::Loading
                | Screen::Unknown
        ) {
            return;
        }
        if matches!(screen, Screen::Result | Screen::Home | Screen::ChaldeaGate) {
            if screen == Screen::Result {
                if let Some(path) = &self.quest_intel_path {
                    let _ = self.quest_intel.save(path);
                }
                if let Some(path) = &self.calibration_path {
                    let _ = self.calibration.save(path);
                }
            }
            self.policy.reset();
            self.battle_turn = 0;
            self.battle_speed_toggled = false;
            self.skills_done = false;
            self.skills_planned = false;
            self.skill_replan_done = false;
            self.skills_cast_this_turn = false;
            self.post_skill_hud_wait_ticks = 0;
            self.turn_eval_report = None;
            self.last_known_np = [UNKNOWN; 3];
            if screen != Screen::Result {
                self.last_turn_pred_raw_dmg = 0;
                self.last_turn_pred_eff_dmg = 0;
                self.last_turn_ocr_total_dmg = None;
                self.last_turn_np_refund_est = None;
                self.last_turn_facecard_servants.clear();
                self.pending_dmg_report = None;
            }
            self.zero_dmg_turns = 0;
            self.pending_skills.clear();
            self.last_skill_target = 0;
            self.last_dispatched_skill = None;
            self.pending_order_change = None;
            self.skill_resolution_pending = false;
            self.skill_was_confirmed = false;
            self.skill_cd = [[0; 3]; 3];
            self.skill_ready_patches = Default::default();
            self.master_skill_cd = [0; 3];
            self.modal_confirm_attempts = 0;
            self.ally_modal_attempts = 0;
            self.last_battle_hud = None;
            self.turn_opened = false;
            self.seen_setup = false;
            self.field_servants = [0; 3];
            self.picked_support_id = None;
            self.backline_servants.clear();
            self.backline_skill_cd.clear();
            self.backline_np.clear();
            self.pre_attack_hougu_ready = None;
            self.turn_sealed_np = [false; 3];
            self.last_turn_np_slots.clear();
            self.pre_seal_cmd_cards.clear();
            self.peeking_cards = false;
            self.peek_attempted_this_turn = false;
            self.peeked_hand = None;
            self.card_owners = Default::default();
            self.command_owners = None;
            self.support_field_slot = None;
            self.turn_card_lock_slot = None;
            self.delayed_card_lock = None;
            return;
        }
        let in_fight = matches!(
            screen,
            Screen::BattleSkill | Screen::BattleCommand | Screen::BattleAnim | Screen::Defeat
        );
        if !in_fight {
            self.policy.reset();
            self.battle_turn = 0;
            self.battle_speed_toggled = false;
            self.skills_done = false;
            self.skills_planned = false;
            self.skill_replan_done = false;
            self.skills_cast_this_turn = false;
            self.post_skill_hud_wait_ticks = 0;
            self.turn_eval_report = None;
            self.last_known_np = [UNKNOWN; 3];
            self.last_turn_pred_raw_dmg = 0;
            self.last_turn_pred_eff_dmg = 0;
            self.last_turn_ocr_total_dmg = None;
            self.last_turn_np_refund_est = None;
            self.last_turn_facecard_servants.clear();
            self.pending_dmg_report = None;
            self.zero_dmg_turns = 0;
            self.pending_skills.clear();
            self.last_skill_target = 0;
            self.last_dispatched_skill = None;
            self.pending_order_change = None;
            self.skill_resolution_pending = false;
            self.skill_was_confirmed = false;
            self.skill_cd = [[0; 3]; 3];
            self.skill_ready_patches = Default::default();
            self.master_skill_cd = [0; 3];
            self.modal_confirm_attempts = 0;
            self.ally_modal_attempts = 0;
            self.last_battle_hud = None;
            self.turn_opened = false;
            self.field_servants = [0; 3];
            if !matches!(screen, Screen::Formation | Screen::Support) {
                self.picked_support_id = None;
                self.backline_servants.clear();
                self.backline_skill_cd.clear();
                self.backline_np.clear();
            }
            self.pre_attack_hougu_ready = None;
            self.turn_sealed_np = [false; 3];
            self.last_turn_np_slots.clear();
            self.pre_seal_cmd_cards.clear();
            self.peeking_cards = false;
            self.peek_attempted_this_turn = false;
            self.peeked_hand = None;
            self.card_owners = Default::default();
            self.command_owners = None;
            self.support_field_slot = None;
            self.turn_card_lock_slot = None;
            self.delayed_card_lock = None;
        } else if screen == Screen::BattleCommand && !self.peeking_cards {
            self.skills_done = false;
            self.skills_planned = false;
            self.skill_replan_done = false;
            self.post_skill_hud_wait_ticks = 0;
            self.turn_eval_report = None;
            self.pending_skills.clear();
            self.last_skill_target = 0;
            self.last_dispatched_skill = None;
            self.skill_resolution_pending = false;
            self.skill_was_confirmed = false;
            self.modal_confirm_attempts = 0;
            self.ally_modal_attempts = 0;
            self.turn_opened = false;
            self.peek_attempted_this_turn = false;
        }
    }
}
