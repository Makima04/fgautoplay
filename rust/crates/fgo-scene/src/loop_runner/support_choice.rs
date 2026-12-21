//! Selection rules for ordinary smart Chaldea Gate quests.
use crate::pixel_digits::detect_support_card_frames;
use crate::support::{normalize_servant_name, support_scrollbar_at_bottom, SupportRow};
use crate::vision_ocr::OcrBox;
use image::RgbImage;

// Vision renders the same separator differently in full, cropped and HD reads.
fn guest_name(text: &str) -> String {
    normalize_servant_name(text).replace(['•', '．'], "")
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct GuestIdentity {
    pub click: (i32, i32),
    name: String,
}

impl GuestIdentity {
    pub fn servant_id(&self) -> Option<i32> {
        // A forced guest need not be in the database. Never guess a form from the active tab.
        let ids = fgo_battle::skill_effects::ocr_servant_candidates(&self.name, None);
        let [id] = ids.as_slice() else { return None };
        let profile = fgo_battle::find_exact_profile(*id)?;
        profile
            .aliases
            .iter()
            .any(|alias| guest_name(alias) == self.name)
            .then_some(*id)
    }
}

#[derive(Default)]
pub(super) enum GuestPick {
    #[default]
    Idle,
    Seen(GuestIdentity),
    Tapped,
}

pub(super) fn unique_guest(
    frame: &RgbImage,
    boxes: &[OcrBox],
    rows: &[SupportRow],
) -> Option<GuestIdentity> {
    let [row] = rows else { return None };
    let identity = guest_name(&row.servant_name);
    if !identity.chars().any(char::is_alphanumeric)
        || row.is_edge_clipped()
        || support_scrollbar_at_bottom(frame).is_some()
    {
        return None;
    }
    let cards = detect_support_card_frames(frame);
    // The empty animated background also produces short brightness bands.
    // Keep edge fragments as vetoes and require a full-height interior card.
    let mut candidates = cards
        .iter()
        .filter(|c| c.clipped_top || c.clipped_bot || c.vis_bot - c.vis_top >= 174);
    let card = candidates.next()?;
    if candidates.next().is_some() {
        return None;
    }
    if card.clipped_top
        || card.clipped_bot
        || !(card.top..card.bot).contains(&row.anchor_y)
        || !(card.top..card.bot).contains(&row.click.1)
        || boxes.iter().any(|b| b.cy() > f64::from(card.bot + 10))
    {
        return None;
    }
    let label = boxes.iter().any(|b| {
        (220.0..360.0).contains(&b.x0)
            && (card.top..row.anchor_y - 20).contains(&(b.cy() as i32))
            && b.text.split_whitespace().collect::<String>() == "客将从者"
    });
    let name = boxes.iter().any(|b| {
        (330.0..650.0).contains(&b.x0)
            && (b.cy() - f64::from(row.anchor_y)).abs() < 22.0
            && guest_name(&b.text) == identity
    });
    (label && name).then_some(GuestIdentity {
        click: row.click,
        name: identity,
    })
}

pub(super) fn sim_pick(
    win_rate: f64,
    turns: f64,
    waves: usize,
    strict: bool,
    exhausted: bool,
) -> (bool, &'static str) {
    if win_rate == 0.0 {
        (
            exhausted,
            if exhausted {
                "sim_loss_fallback"
            } else {
                "sim_all_lost"
            },
        )
    } else if !strict {
        (true, "sim_won")
    } else if win_rate >= 0.95 && turns <= waves.max(1) as f64 + 1.5 {
        (true, "sim_fast")
    } else {
        (false, "sim_seek_fast")
    }
}
