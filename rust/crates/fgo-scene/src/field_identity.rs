//! Frontline identity resolution for the live runner and offline recordings.
//! Keep class-bearing evidence separate from the name (names may contain 月, 兽, etc.).
use crate::ocr_rois::OcrRoiConfig;
use crate::vision_ocr::{ocr_int_roi, ocr_np_roi, ocr_roi};
use fgo_battle::{
    find_exact_profile, parse_class_id,
    skill_effects::{ocr_servant_candidates, EXACT_PROFILES},
    CLASS_BEAST, CLASS_UNBEAST,
};
use fgo_detect::{class_icon, Detect};
use image::RgbImage;

#[derive(Default, Clone, Copy)]
pub(crate) struct IdentityHint {
    pub previous: i32,
    pub formation: Option<u8>,
}

fn compatible(id: i32, class: u8) -> bool {
    find_exact_profile(id).is_some_and(|p| {
        p.class_id == class || (class == CLASS_BEAST && p.class_id == CLASS_UNBEAST)
    })
}

fn names(text: &str, class: Option<u8>) -> Vec<i32> {
    let mut ids = ocr_servant_candidates(text, class);
    // A short alias may only be registered on one of several same-name variants.
    if class.is_none() && ids.len() == 1 {
        if let Some(profile) = find_exact_profile(ids[0]) {
            ids.extend(
                EXACT_PROFILES
                    .iter()
                    .filter(|p| p.id != profile.id && p.name == profile.name)
                    .map(|p| p.id),
            );
        }
    }
    ids
}

fn resolve(
    name: &str,
    wide_name: &str,
    icon: Option<u8>,
    text: Option<u8>,
    hint: IdentityHint,
) -> Option<i32> {
    let candidates = |class| {
        let ids = names(name, class);
        if ids.is_empty() && !wide_name.is_empty() && name != wide_name {
            names(wide_name, class)
        } else {
            ids
        }
    };
    // A present HUD glyph is local to the current occupant. A single OCR flicker
    // must not switch an already identified servant to a same-name variant.
    if icon.is_none() && hint.previous > 0 && candidates(None).contains(&hint.previous) {
        return Some(hint.previous);
    }
    let class = icon.or(text).or(hint.formation);
    let ids = candidates(class);
    match ids.as_slice() {
        [id] => Some(*id),
        _ if ids.contains(&hint.previous) => Some(hint.previous),
        _ => None,
    }
}

/// Some(0) is a confirmed empty slot. None means the evidence is insufficient.
pub(crate) fn probe(
    detect: &Detect,
    frame: &RgbImage,
    rois: &OcrRoiConfig,
    pos: usize,
    hint: IdentityHint,
) -> Option<i32> {
    if pos >= 3 || frame.dimensions() != (1280, 720) {
        return None;
    }
    let x = 16 + 318 * pos as u32;
    let name_x = x + 96;
    let icon = class_icon::field_class(frame, pos);
    let class_text: String = ocr_roi(frame, x, 678, x + 100, 720, 3)
        .into_iter()
        .map(|b| b.text)
        .collect();
    let name: String = ocr_roi(frame, name_x, 686, name_x + 200, 718, 2)
        .into_iter()
        .map(|b| b.text)
        .collect();
    let class = parse_class_id(&class_text);
    if let Some(id) = resolve(&name, "", icon, class, hint) {
        return Some(id);
    }
    // Wider OCR gets context when the narrow line was clipped. Do not interpret
    // characters in the servant name as class text.
    let (prefix, rest): (Vec<_>, Vec<_>) = ocr_roi(frame, x, 678, name_x + 200, 720, 3)
        .into_iter()
        .partition(|b| (b.x0 + b.x1) * 0.5 < name_x as f64);
    let prefix: String = prefix.into_iter().map(|b| b.text).collect();
    let wide: String = rest.into_iter().map(|b| b.text).collect();
    let class = class.or_else(|| parse_class_id(&prefix));
    if let Some(id) = resolve(&name, &wide, icon, class, hint) {
        return Some(id);
    }
    if icon.is_none()
        && name.trim().is_empty()
        && wide.trim().is_empty()
        && class_text.trim().is_empty()
        && prefix.trim().is_empty()
    {
        let [x0, y0, x1, y1] = rois.servant_hp[pos];
        let [nx, ny, nx1, ny1] = rois.servant_np[pos];
        if ocr_int_roi(frame, x0, y0, x1, y1, 3, 1, 999_999).is_none()
            && ocr_np_roi(frame, nx, ny, nx1, ny1, 3).is_none()
        {
            return Some(0);
        }
    }
    let allowed = icon.or(class).or(hint.formation);
    // Incomplete portrait banks cannot disambiguate an unqualified shared name.
    if allowed.is_none() && (names(&name, None).len() > 1 || names(&wide, None).len() > 1) {
        return None;
    }
    let id = detect.get_field_servant(frame, pos);
    (id > 0 && allowed.is_none_or(|cid| compatible(id, cid))).then_some(id)
}

pub(crate) fn class_name_cn(cid: u8) -> &'static str {
    match cid {
        0 => "盾兵",
        1 => "剑兵",
        2 => "弓兵",
        3 => "枪兵",
        4 => "骑兵",
        5 => "术阶",
        6 => "暗匿者",
        7 => "狂战士",
        8 => "裁定者",
        9 => "复仇者",
        10 => "他人格",
        11 => "月之癌",
        12 => "降临者",
        13 => "伪装者",
        14 => "兽",
        15 => "反兽",
        20..=23 => "兽王",
        _ => "未知",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fgo_battle::{CLASS_ALTEREGO, CLASS_ARCHER, CLASS_CASTER, CLASS_RIDER};

    #[test]
    fn same_name_needs_independent_evidence() {
        let blank = IdentityHint::default();
        for name in ["幼体／提亚马特", "提亚马特", "伊什塔尔"] {
            assert_eq!(resolve(name, "", None, None, blank), None);
        }
        let initial = IdentityHint {
            formation: Some(CLASS_ARCHER),
            ..blank
        };
        assert_eq!(
            resolve("幼体／提亚马特", "", None, None, initial),
            Some(450)
        );
        assert_eq!(
            resolve("幼体／提亚马特", "", Some(CLASS_ALTEREGO), None, initial),
            Some(376)
        );
        assert_eq!(
            resolve(
                "伊什塔尔",
                "",
                Some(CLASS_RIDER),
                Some(CLASS_ARCHER),
                initial
            ),
            Some(182)
        );
        assert_eq!(
            resolve("幼体／提亚马特", "", Some(CLASS_CASTER), None, blank),
            None
        );
    }

    #[test]
    fn previous_identity_survives_ocr_noise_but_allows_a_replacement() {
        let prior = IdentityHint {
            previous: 450,
            formation: None,
        };
        assert_eq!(
            resolve("幼体／提亚马特", "", None, Some(CLASS_ALTEREGO), prior),
            Some(450)
        );
        assert_eq!(
            resolve("幼体／提亚马特", "", Some(CLASS_ALTEREGO), None, prior),
            Some(376)
        );
        assert_eq!(
            resolve("梅林", "", Some(CLASS_CASTER), None, prior),
            Some(150)
        );
        assert_eq!(
            resolve("", "伊什塔尔", Some(CLASS_ARCHER), None, prior),
            Some(142)
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn blank_slot_is_distinct_from_ambiguous_name() {
        let frame = RgbImage::new(1280, 720);
        let detect = Detect::from_bank(Default::default());
        let prior = IdentityHint {
            previous: 450,
            formation: None,
        };
        assert_eq!(
            probe(&detect, &frame, &OcrRoiConfig::default(), 0, prior),
            Some(0)
        );
    }
}
