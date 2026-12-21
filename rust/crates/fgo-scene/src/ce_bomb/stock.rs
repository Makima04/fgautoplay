//! The target CE, the small CE being made and the current fodder tier
//! have independent lifetimes. Only a verified empty search advances a tier.
use super::*;

#[derive(Debug, Clone, Default)]
pub(super) struct Stock {
    pub second: bool,
    pub fodder: Option<u8>,
    pub big_level: Option<u8>,
    pub pending_base: Option<(u8, u8)>,
    pub used: u32,
    pub partial: u32,
    pub stored_on_page: bool,
    // Evidence from a complete material scan, independent of local production.
    pub minis_exhausted: bool,
    pub last_material_rarity: Option<u8>,
    pub leaving_materials: bool,
}

impl CeBombOp {
    pub fn minis_used(&self) -> u32 {
        self.stock.used
    }
    pub fn incomplete_minis(&self) -> u32 {
        self.stock.partial
    }
    pub(super) fn saving(&self) -> bool {
        self.cfg.base_mode == CeBombBaseMode::TwoStageStar1
    }
    pub(super) fn mini_mode(&self) -> CeBombBaseMode {
        if self.saving() && self.stock.second {
            CeBombBaseMode::TwoStageStar2
        } else {
            self.cfg.base_mode
        }
    }
    pub(super) fn picker_mode(&self) -> CeBombBaseMode {
        if self.phase == CeBombPhase::MakeMiniBombs {
            self.mini_mode()
        } else {
            self.cfg.base_mode
        }
    }
    pub(super) fn accepts_base(&self, pair: (u8, u8)) -> bool {
        eligible_base(self.picker_mode(), self.phase, pair)
            && !(self.saving()
                && self.phase == CeBombPhase::FeedBigBomb
                && self.stock.big_level.is_some_and(|lvl| lvl != pair.0))
    }
    pub(super) fn next_tier(&self, below: u8) -> Option<u8> {
        [
            (3, self.cfg.use_star3_fodder),
            (2, self.cfg.use_star2_fodder),
            (1, self.cfg.use_star1_fodder),
        ]
        .into_iter()
        .find_map(|(star, enabled)| (enabled && star < below).then_some(star))
    }
    pub(super) fn lower_tier(&mut self) {
        self.stock.fodder = self.stock.fodder.and_then(|star| self.next_tier(star));
        self.empty_recommend_streak = 0;
        self.just_executed_recommend = false;
        self.guard.reset();
    }
    pub(super) fn open_material_search(&mut self) {
        self.merge_picker = Some(merge::MergePicker::default());
        self.scan = Default::default();
    }
    pub(super) fn reset_search(&mut self) {
        self.base_filter = BaseFilter::Reset;
        self.base_filter_scrolls = 0;
        self.base_pick_slot_idx = 0;
        self.scan = Default::default();
        self.stock.pending_base = None;
        self.merge_picker = None;
        self.guard.reset();
    }
    pub(super) fn exhausted_base_page(
        &mut self,
        boxes: &[OcrBox],
        dry: bool,
        dev: &mut dyn DeviceIo,
    ) -> OperationRoundResult {
        if self.phase == CeBombPhase::MakeMiniBombs {
            let merge = self.mini_bombs_batch > 0
                || (self.stock.stored_on_page && !self.stock.minis_exhausted);
            if merge || (self.saving() && !self.stock.second) {
                self.reset_search();
                if merge {
                    self.phase = CeBombPhase::FeedBigBomb;
                    let pair = (self.current_level, self.current_cap);
                    if self.saving()
                        && self.stock.big_level == Some(pair.0)
                        && self.accepts_base(pair)
                    {
                        if let Some(tap) = find_button(boxes, &["关闭"], [0., 0., 180., 95.]) {
                            self.stock.pending_base = Some(pair);
                            return self.tap_and_retry(tap, dry, dev, "resume_current_big_bomb");
                        }
                    }
                } else {
                    self.stock.second = true;
                    self.stock.minis_exhausted = false;
                }
                return OperationRoundResult::Retry {
                    wait_ms: 350,
                    tap: None,
                    detail: if merge {
                        "no_more_mini_bases_switch_to_merge_big_bomb"
                    } else {
                        "一星基底与小丸子已用完，切换二星基底，目标仍为 Lv.50"
                    }
                    .into(),
                };
            }
        }
        if self.phase == CeBombPhase::MakeMiniBombs && self.stock.fodder.is_none() {
            return self.finish_with(CeBombStopReason::InsufficientFodder {
                bombs_completed: self.bombs_completed,
                mini_bombs_total: self.mini_bombs_total,
                rounds_done: self.rounds_done,
            });
        }
        self.finish_with(CeBombStopReason::NoEligibleBase {
            phase: self.phase,
            bombs_completed: self.bombs_completed,
            mini_bombs_total: self.mini_bombs_total,
            rounds_done: self.rounds_done,
        })
    }
}
