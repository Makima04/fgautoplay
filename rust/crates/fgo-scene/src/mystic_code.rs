//! Standalone Master Mystic Code (`御主装备`) viewer, scanner, and switcher module.
//!
//! Designed to be invoked on demand (e.g. via the GUI "扫描御主礼装" button) to read all owned
//! Mystic Codes and their levels once into `config/roster.json`, and also reused by Formation
//! auto-equip when switching to the simulator-selected optimal Mystic Code.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use fgo_battle::{find_mystic_code_by_name, find_mystic_code_by_skills};
use fgo_device::DeviceIo;
use image::RgbImage;

use crate::formation::{OwnedMysticCode, RosterCache};
use crate::vision_ocr::{OcrBox, ocr_roi};

pub const FORMATION_MASTER_EQUIP_POS: (i32, i32) = (75, 675);
pub const MASTER_EQUIP_CLOSE_POS: (i32, i32) = (85, 45);
const SWIPE_START: (i32, i32) = (1050, 300);
const SWIPE_END: (i32, i32) = (700, 300);
const SWIPE_DURATION_MS: u32 = 280;
const SWIPE_SETTLE_MS: u64 = 520;
const MAX_SCAN_STEPS: usize = 30;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MasterEquipPanel {
    pub name: String,
    pub mc_id: Option<u32>,
    pub canonical_name: Option<String>,
    pub level: Option<u8>,
    pub is_equipped: bool,
    pub skill_names: [String; 3],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MysticCodeScanResult {
    pub account: String,
    pub owned: Vec<OwnedMysticCode>,
    pub equipped_mc_id: Option<u32>,
    pub returned_to_formation: bool,
}

fn box_center(b: &OcrBox) -> (i32, i32) {
    (
        (0.5 * (b.x0 + b.x1)).round() as i32,
        (0.5 * (b.y0 + b.y1)).round() as i32,
    )
}

fn joined_text(boxes: &[OcrBox]) -> String {
    boxes
        .iter()
        .map(|b| b.text.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse_level_out_of_10(text: &str) -> Option<u8> {
    // Prefer the number immediately preceding "/10" (e.g. "等级 3/10" -> 3).
    if let Some(slash) = text.find('/') {
        let left = &text[..slash];
        let digits: String = left
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_digit() || c.is_whitespace())
            .filter(|c| c.is_ascii_digit())
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        if let Ok(v) = digits.parse::<u8>() {
            if (1..=10).contains(&v) {
                return Some(v);
            }
        }
    }
    let mut cur = String::new();
    for ch in text.chars() {
        if ch.is_ascii_digit() {
            cur.push(ch);
        } else if !cur.is_empty() {
            if let Ok(v) = cur.parse::<u8>() {
                if (1..=10).contains(&v) {
                    return Some(v);
                }
            }
            cur.clear();
        }
    }
    if !cur.is_empty() {
        if let Ok(v) = cur.parse::<u8>() {
            if (1..=10).contains(&v) {
                return Some(v);
            }
        }
    }
    None
}

/// Check if a 1280×720 normalized frame is currently on the `御主装备` Mystic Code screen.
pub fn is_master_equip_screen(frame: &RgbImage) -> bool {
    let header = joined_text(&ocr_roi(frame, 940, 0, 1280, 95, 1));
    if header.contains("御主装备") {
        return true;
    }
    let card_hdr = joined_text(&ocr_roi(frame, 520, 90, 1180, 165, 1));
    card_hdr.contains("滑动可更换魔术礼装")
        || (card_hdr.contains("魔术礼装") && !card_hdr.contains("开始任务"))
}

fn is_formation_screen(frame: &RgbImage) -> bool {
    let start_area = joined_text(&ocr_roi(frame, 980, 580, 1280, 720, 1));
    start_area.contains("开始任务")
        || start_area.contains("开始出击")
        || start_area.contains("战斗开始")
}

fn find_formation_equip_button(frame: &RgbImage) -> (i32, i32) {
    let boxes = ocr_roi(frame, 0, 620, 230, 720, 1);
    boxes
        .iter()
        .find(|b| b.text.contains("御主装备") || b.text.contains("御主"))
        .map(box_center)
        .unwrap_or(FORMATION_MASTER_EQUIP_POS)
}

fn find_close_button(frame: &RgbImage) -> (i32, i32) {
    let boxes = ocr_roi(frame, 0, 0, 230, 110, 1);
    boxes
        .iter()
        .find(|b| b.text.contains("关闭") || b.text.contains("返回"))
        .map(box_center)
        .unwrap_or(MASTER_EQUIP_CLOSE_POS)
}

/// Read the currently displayed Mystic Code card on the `御主装备` screen (1280×720 logical).
pub fn read_master_equip_panel(frame: &RgbImage) -> MasterEquipPanel {
    let badge_text = joined_text(&ocr_roi(frame, 680, 125, 785, 175, 2));
    let is_equipped = badge_text.contains("装备中") || badge_text.contains("装备");

    let raw_name = joined_text(&ocr_roi(frame, 780, 142, 1180, 174, 3));
    let name = raw_name
        .replace("装备中", "")
        .trim()
        .to_string();

    let lv_text = joined_text(&ocr_roi(frame, 775, 175, 965, 238, 2));
    let level = parse_level_out_of_10(&lv_text);

    let skill_names = [
        joined_text(&ocr_roi(frame, 620, 504, 785, 542, 3)),
        joined_text(&ocr_roi(frame, 805, 504, 965, 542, 3)),
        joined_text(&ocr_roi(frame, 985, 504, 1155, 542, 3)),
    ];

    let matched = find_mystic_code_by_name(&name)
        .or_else(|| find_mystic_code_by_skills(&skill_names));

    MasterEquipPanel {
        name,
        mc_id: matched.map(|m| m.id),
        canonical_name: matched.map(|m| m.name.to_string()),
        level,
        is_equipped,
        skill_names,
    }
}

fn enter_master_equip_from_formation(
    device: &mut dyn DeviceIo,
    formation_frame: &RgbImage,
) -> Result<(), String> {
    let btn = find_formation_equip_button(formation_frame);
    device
        .tap(btn.0, btn.1)
        .map_err(|e| format!("点击御主装备失败: {e}"))?;
    for _ in 0..6 {
        thread::sleep(Duration::from_millis(380));
        let frame = device
            .screenshot()
            .map_err(|e| format!("截屏失败: {e}"))?;
        if is_master_equip_screen(&frame) {
            return Ok(());
        }
    }
    Err("未能进入「御主装备」界面".to_string())
}

fn swipe_next_mystic_code(device: &mut dyn DeviceIo) -> Result<(), String> {
    device
        .swipe(
            SWIPE_START.0,
            SWIPE_START.1,
            SWIPE_END.0,
            SWIPE_END.1,
            SWIPE_DURATION_MS,
        )
        .map_err(|e| format!("滑动切换御主礼装失败: {e}"))?;
    thread::sleep(Duration::from_millis(SWIPE_SETTLE_MS));
    Ok(())
}

/// Standalone manual scan: starts from `队伍确认` or `御主装备`, swipes through all owned Mystic Codes
/// once until wrapping around, saves them to `config/roster.json`, restores the originally equipped
/// outfit if started from `队伍确认`, and closes back to `队伍确认`.
pub fn scan_owned_mystic_codes<F: FnMut(&str)>(
    device: &mut dyn DeviceIo,
    account: &str,
    roster_path: &Path,
    log_cb: F,
) -> Result<MysticCodeScanResult, String> {
    scan_owned_mystic_codes_with_cancel(device, account, roster_path, None, log_cb)
}

/// Cancellable variant of [`scan_owned_mystic_codes`]: stops cleanly when `cancel` turns `false`.
pub fn scan_owned_mystic_codes_with_cancel<F: FnMut(&str)>(
    device: &mut dyn DeviceIo,
    account: &str,
    roster_path: &Path,
    cancel: Option<&AtomicBool>,
    mut log_cb: F,
) -> Result<MysticCodeScanResult, String> {
    let is_cancelled = || cancel.is_some_and(|c| !c.load(Ordering::SeqCst));
    let init_frame = device
        .screenshot()
        .map_err(|e| format!("截屏失败: {e}"))?;

    let started_from_formation = if is_master_equip_screen(&init_frame) {
        false
    } else if is_formation_screen(&init_frame) {
        log_cb("[MC_SCAN] 检测到「队伍确认」，点击「御主装备」进入扫描…");
        enter_master_equip_from_formation(device, &init_frame)?;
        true
    } else {
        return Err("请先将游戏画面停留在「队伍确认」或「御主装备」界面再点击扫描".to_string());
    };

    let mut owned: Vec<OwnedMysticCode> = Vec::new();
    let mut first_mc_id: Option<u32> = None;
    let mut first_name: Option<String> = None;
    let mut initial_equipped_id: Option<u32> = None;

    for step in 0..MAX_SCAN_STEPS {
        if is_cancelled() {
            log_cb("[MC_SCAN] 收到取消信号，停止扫描御主礼装");
            break;
        }
        let mut frame = device
            .screenshot()
            .map_err(|e| format!("截屏失败: {e}"))?;
        let mut panel = read_master_equip_panel(&frame);
        if panel.mc_id.is_none() && panel.name.is_empty() {
            thread::sleep(Duration::from_millis(350));
            frame = device
                .screenshot()
                .map_err(|e| format!("截屏失败: {e}"))?;
            panel = read_master_equip_panel(&frame);
        }

        if step == 0 {
            first_mc_id = panel.mc_id;
            if !panel.name.is_empty() {
                first_name = Some(panel.name.clone());
            }
        } else {
            let wrapped_id = first_mc_id.is_some() && panel.mc_id == first_mc_id;
            let wrapped_name = first_name
                .as_deref()
                .is_some_and(|n| !n.is_empty() && n == panel.name);
            if wrapped_id || wrapped_name {
                break;
            }
        }

        if panel.is_equipped && panel.mc_id.is_some() {
            initial_equipped_id = panel.mc_id;
        }

        if let Some(mc_id) = panel.mc_id {
            if !owned.iter().any(|m| m.id == mc_id) {
                let canonical = panel
                    .canonical_name
                    .clone()
                    .unwrap_or_else(|| panel.name.clone());
                let level = panel.level.unwrap_or(1).clamp(1, 10);
                log_cb(&format!(
                    "[MC_SCAN] #{}: {} Lv.{} (id={}{})",
                    owned.len() + 1,
                    canonical,
                    level,
                    mc_id,
                    if panel.is_equipped { ", 装备中" } else { "" }
                ));
                owned.push(OwnedMysticCode {
                    id: mc_id,
                    name: canonical,
                    level,
                });
            }
        } else {
            log_cb(&format!(
                "[MC_SCAN] 第 {} 张未识别礼装: name='{}' lv={:?} skills={:?}",
                step + 1,
                panel.name,
                panel.level,
                panel.skill_names
            ));
        }

        swipe_next_mystic_code(device)?;
    }

    if owned.is_empty() {
        return Err("未能从「御主装备」读取到任何魔术礼装".to_string());
    }

    let equipped_mc_id = initial_equipped_id.or(first_mc_id);

    // If we started from Formation, make sure we return to `initial_equipped_id` and close cleanly.
    let mut returned_to_formation = false;
    if started_from_formation {
        if let Some(target_eq) = equipped_mc_id {
            for _ in 0..(owned.len() + 2) {
                let frame = device
                    .screenshot()
                    .map_err(|e| format!("截屏失败: {e}"))?;
                let p = read_master_equip_panel(&frame);
                if p.mc_id == Some(target_eq) {
                    let close_pos = find_close_button(&frame);
                    device
                        .tap(close_pos.0, close_pos.1)
                        .map_err(|e| format!("关闭御主装备失败: {e}"))?;
                    thread::sleep(Duration::from_millis(450));
                    returned_to_formation = true;
                    break;
                }
                swipe_next_mystic_code(device)?;
            }
        }
        if !returned_to_formation {
            device
                .tap(MASTER_EQUIP_CLOSE_POS.0, MASTER_EQUIP_CLOSE_POS.1)
                .map_err(|e| format!("关闭御主装备失败: {e}"))?;
            thread::sleep(Duration::from_millis(450));
            returned_to_formation = true;
        }
    }

    let mut roster = RosterCache::load(roster_path);
    roster.set_mystic_codes_for(account, owned.clone(), equipped_mc_id);
    roster
        .save(roster_path)
        .map_err(|e| format!("保存 {} 失败: {e}", roster_path.display()))?;
    log_cb(&format!(
        "[MC_SCAN] 完成！账号 '{}' 共录入 {} 套魔术礼装 -> {}",
        account,
        owned.len(),
        roster_path.display()
    ));

    Ok(MysticCodeScanResult {
        account: account.to_string(),
        owned,
        equipped_mc_id,
        returned_to_formation,
    })
}

fn close_master_equip_with_retry(
    device: &mut dyn DeviceIo,
    initial_frame: &RgbImage,
) -> Result<bool, String> {
    let mut frame = initial_frame.clone();
    for attempt in 0..3 {
        let close_pos = find_close_button(&frame);
        device
            .tap(close_pos.0, close_pos.1)
            .map_err(|e| format!("关闭御主装备失败: {e}"))?;
        thread::sleep(Duration::from_millis(500));
        frame = device
            .screenshot()
            .map_err(|e| format!("截屏失败: {e}"))?;
        if !is_master_equip_screen(&frame) {
            return Ok(true);
        }
        if attempt == 2 {
            device
                .tap(MASTER_EQUIP_CLOSE_POS.0, MASTER_EQUIP_CLOSE_POS.1)
                .map_err(|e| format!("关闭御主装备失败: {e}"))?;
            thread::sleep(Duration::from_millis(500));
        }
    }
    Ok(false)
}

/// Switch equipped Mystic Code from `队伍确认` (`Formation`) to `target_mc_id` and return to `队伍确认`.
/// Returns `Ok(Some(mc_id))` if `target_mc_id` was selected and confirmed, or `Ok(None)` if not found.
pub fn equip_mystic_code_from_formation(
    device: &mut dyn DeviceIo,
    formation_frame: &RgbImage,
    target_mc_id: u32,
    max_steps: usize,
) -> Result<Option<u32>, String> {
    enter_master_equip_from_formation(device, formation_frame)?;
    let steps = max_steps.clamp(2, MAX_SCAN_STEPS);
    let mut first_mc_id: Option<u32> = None;
    let mut found = None;

    for step in 0..steps {
        let frame = device
            .screenshot()
            .map_err(|e| format!("截屏失败: {e}"))?;
        let panel = read_master_equip_panel(&frame);
        if step == 0 {
            first_mc_id = panel.mc_id;
        } else if first_mc_id.is_some() && panel.mc_id == first_mc_id {
            // Wrapped around without finding target.
            break;
        }
        if panel.mc_id == Some(target_mc_id) {
            found = Some(target_mc_id);
            let _ = close_master_equip_with_retry(device, &frame)?;
            return Ok(found);
        }
        swipe_next_mystic_code(device)?;
    }

    // Target not found; return safely to Formation.
    let frame = device
        .screenshot()
        .map_err(|e| format!("截屏失败: {e}"))?;
    let _ = close_master_equip_with_retry(device, &frame)?;
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn parses_master_equip_level_variants() {
        assert_eq!(parse_level_out_of_10("等级 3/10"), Some(3));
        assert_eq!(parse_level_out_of_10("10/10"), Some(10));
        assert_eq!(parse_level_out_of_10("等级 1 / 10"), Some(1));
        assert_eq!(parse_level_out_of_10(""), None);
    }

    #[test]
    fn reads_real_master_equip_screenshot() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let img_path = root.join("artifacts/raw/13_master_equip.png");
        if !img_path.is_file() {
            return;
        }
        let frame = image::open(&img_path).expect("open 13_master_equip.png").to_rgb8();
        assert!(is_master_equip_screen(&frame));
        let panel = read_master_equip_panel(&frame);
        assert_eq!(panel.mc_id, Some(30), "expected 魔术协会制服 (id=30): {panel:?}");
        assert_eq!(panel.level, Some(3), "expected Lv3: {panel:?}");
        assert!(panel.is_equipped, "expected 装备中 badge: {panel:?}");
        assert!(
            panel.skill_names.iter().any(|s| !s.is_empty()),
            "expected skill names OCR: {:?}",
            panel.skill_names
        );
    }
}
