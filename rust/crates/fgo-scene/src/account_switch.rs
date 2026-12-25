//! OCR-first, zero-credential in-game account switcher for FGO CN (`com.bilibili.fatego`).
//!
//! Safety boundaries:
//! - Only selects accounts already cached in Bilibili SDK's `登录记录` dropdown.
//! - Never stores, reads, or enters passwords, SMS codes, QR logins, or CAPTCHAs.
//! - Explicitly blocks `账号注销`, `清除缓存`, `区服选择`, `切换其他账号`, and the
//!   right-side delete-history `×` icon (`x >= 760` in 1280×720 logical coordinates).

use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use fgo_device::DeviceIo;

use crate::ocr_screen::classify_ocr_boxes;
use crate::screen_graph::{NavScreen, ScreenGraph, classify_nav_screen};
use crate::vision_ocr::{OcrBox, ocr_image_logical};

/// Right-edge X guard inside the expanded `登录记录` dropdown: the small `×` delete-history
/// button sits near `x ≈ 790` (1280×720), so candidate rows must stay strictly left of this X.
pub const DROPDOWN_DELETE_GUARD_X: f64 = 760.0;

const FORBIDDEN_BUTTON_TERMS: &[&str] = &["注销", "账号注销", "清除缓存", "区服选择", "切换其他账号"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSwitchResult {
    pub target_account: String,
    pub switched_in_game: bool,
    pub entered_home: bool,
    pub detail: String,
}

fn norm(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '·' | ':' | '：'))
        .collect::<String>()
        .to_lowercase()
}

fn is_forbidden(text: &str) -> bool {
    FORBIDDEN_BUTTON_TERMS.iter().any(|bad| text.contains(bad))
}

fn bx_cx(b: &OcrBox) -> f64 {
    (b.x0 + b.x1) * 0.5
}

fn center_in(b: &OcrBox, x0: f64, y0: f64, x1: f64, y1: f64) -> bool {
    let cx = bx_cx(b);
    let cy = b.cy();
    cx >= x0 && cx <= x1 && cy >= y0 && cy <= y1
}

/// True when the screen shows a password, SMS, QR, or anti-bot/CAPTCHA gate.
/// Automation must immediately stop and hand off to the user without entering credentials.
pub fn is_credential_or_captcha_screen(boxes: &[OcrBox]) -> bool {
    const TERMS: &[&str] = &[
        "短信登录",
        "密码登录",
        "账号密码",
        "账号密码登录",
        "输入密码",
        "请输入密码",
        "手机号",
        "获取验证码",
        "验证码",
        "扫码登录",
        "滑动验证",
        "安全验证",
        "请完成验证",
        "人机验证",
        "点击依次",
        "登录/注册",
        "账号注册",
        "注册账号",
    ];
    boxes
        .iter()
        .any(|b| TERMS.iter().any(|t| b.text.contains(t)))
}

/// True when the centered white Bilibili SDK `登录记录` modal is visible.
pub fn is_login_history_modal(boxes: &[OcrBox]) -> bool {
    if is_credential_or_captcha_screen(boxes) {
        return false;
    }
    boxes.iter().any(|b| {
        center_in(b, 420.0, 140.0, 860.0, 290.0) && b.text.contains("登录记录")
    })
}

/// Locate the transient top welcome banner's `切换账号` button (1280×720).
pub fn find_welcome_switch_button(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    let has_welcome = boxes
        .iter()
        .any(|b| center_in(b, 80.0, 10.0, 1040.0, 95.0) && b.text.contains("欢迎回来"));
    if !has_welcome {
        return None;
    }
    boxes.iter().find_map(|b| {
        if center_in(b, 960.0, 10.0, 1220.0, 95.0)
            && b.text.contains("切换账号")
            && !is_forbidden(&b.text)
        {
            Some((bx_cx(b).round() as i32, b.cy().round() as i32))
        } else {
            None
        }
    })
}

/// Locate the `返回标题画面` item in My Room (`个人空间`), strictly rejecting `账号注销`.
pub fn find_return_title_button(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    boxes.iter().find_map(|b| {
        let t = b.text.trim();
        if center_in(b, 620.0, 85.0, 1230.0, 620.0)
            && t.contains("返回标题")
            && !is_forbidden(t)
        {
            Some((bx_cx(b).round() as i32, b.cy().round() as i32))
        } else {
            None
        }
    })
}

/// Locate the `是` button on the `是否返回标题画面？` confirmation dialog (never taps `否`).
pub fn find_return_title_confirm_yes(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    let has_prompt = boxes.iter().any(|b| {
        center_in(b, 260.0, 180.0, 1020.0, 440.0) && b.text.contains("返回标题画面")
    });
    if !has_prompt {
        return None;
    }
    boxes.iter().find_map(|b| {
        let t = b.text.trim();
        if center_in(b, 660.0, 470.0, 1020.0, 630.0) && t == "是" {
            Some((bx_cx(b).round() as i32, b.cy().round() as i32))
        } else {
            None
        }
    })
}

/// Locate the safe click target on the collapsed `登录记录` account dropdown row.
/// Keeps X strictly left of the delete-history icon zone (`DROPDOWN_DELETE_GUARD_X`).
pub fn find_login_history_dropdown_toggle(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    if !is_login_history_modal(boxes) {
        return None;
    }
    // Only consider the collapsed modal (pink `登录` button still visible).
    find_modal_login_button(boxes)?;
    let anchor = boxes.iter().find(|b| {
        center_in(b, 440.0, 255.0, 755.0, 355.0)
            && (b.text.contains("上次登录") || b.text.contains("最近登录"))
    })?;
    Some((640, (anchor.cy() - 8.0).clamp(275.0, 325.0).round() as i32))
}

/// True when the `登录记录` dropdown list is currently expanded (pink `登录` button is hidden
/// behind the cached-account card list).
pub fn is_login_dropdown_expanded(boxes: &[OcrBox]) -> bool {
    is_login_history_modal(boxes) && find_modal_login_button(boxes).is_none()
}

/// Locate the exact pink `登录` button inside the collapsed `登录记录` modal.
pub fn find_modal_login_button(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    boxes.iter().find_map(|b| {
        let t = b.text.trim();
        if center_in(b, 440.0, 345.0, 840.0, 455.0) && t == "登录" && !is_forbidden(t) {
            Some((bx_cx(b).round() as i32, b.cy().round() as i32))
        } else {
            None
        }
    })
}

/// Extract visible cached account nicknames from the `登录记录` modal/dropdown,
/// strictly ignoring right-edge delete icons (`x >= DROPDOWN_DELETE_GUARD_X`).
pub fn list_cached_account_names(boxes: &[OcrBox]) -> Vec<(String, (i32, i32))> {
    if !is_login_history_modal(boxes) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for b in boxes {
        let t = b.text.trim();
        if t.is_empty() || is_forbidden(t) {
            continue;
        }
        if !center_in(b, 450.0, 255.0, DROPDOWN_DELETE_GUARD_X - 5.0, 560.0) {
            continue;
        }
        if t.contains("登录记录")
            || t.contains("上次登录")
            || t.contains("最近登录")
            || t.contains("切换其他")
            || t == "登录"
            || t == "bilibili"
            || t.contains("游戏")
        {
            continue;
        }
        let tap_x = bx_cx(b).clamp(520.0, 710.0).round() as i32;
        let tap_y = b.cy().round() as i32;
        if !out.iter().any(|(existing, _): &(String, (i32, i32))| norm(existing) == norm(t)) {
            out.push((t.to_string(), (tap_x, tap_y)));
        }
    }
    out
}

/// Match a target nickname inside the expanded `登录记录` dropdown.
/// Exact normalized match only; keeps tap coordinates safely away from right-edge `×` icons.
pub fn find_saved_account_row(boxes: &[OcrBox], target_nickname: &str) -> Option<(i32, i32)> {
    let want = norm(target_nickname);
    if want.is_empty() {
        return None;
    }
    list_cached_account_names(boxes)
        .into_iter()
        .find(|(name, _)| norm(name) == want)
        .map(|(_, pos)| pos)
}

/// True on the FGO CN title screen (`区服选择` bottom-right or `清除缓存` bottom-left).
/// Distinct from post-battle `Result` cards even though both show `请点击游戏界面`.
pub fn is_title_screen(boxes: &[OcrBox]) -> bool {
    boxes.iter().any(|b| {
        let t = b.text.trim();
        (t.contains("区服选择") && center_in(b, 980.0, 500.0, 1280.0, 720.0))
            || (t.contains("清除缓存") && center_in(b, 0.0, 500.0, 320.0, 720.0))
    })
}

/// True on loading-tip or title screens where tapping center safely advances without hitting
/// `清除缓存` (bottom-left) or `区服选择` (bottom-right).
pub fn is_title_or_tap_prompt(boxes: &[OcrBox]) -> bool {
    is_title_screen(boxes)
        || boxes.iter().any(|b| {
            let t = b.text.trim();
            t.contains("请点击游戏界面") || t.contains("点击屏幕")
        })
}

/// The bottom prompt alone also appears after battle. Only a loading tip or
/// biography with its own header and body can advance before authentication.
pub fn is_startup_prompt(boxes: &[OcrBox]) -> bool {
    let has_prompt = boxes.iter().any(|b| {
        let t = b.text.trim();
        center_in(b, 300., 540., 980., 720.)
            && (t.contains("请点击游戏界面") || t.contains("点击游戏界面"))
    });
    if !has_prompt
        || is_credential_or_captcha_screen(boxes)
        || is_login_history_modal(boxes)
        || boxes.iter().any(|b| {
            [
                "战斗结果",
                "战利品",
                "与从者的牵绊",
                "获得经验值",
                "下一步",
                "撤退",
                "续关",
                "好友申请",
                "Order Complete",
                "Lostbelt Complete",
                "奠基复原",
                "宝具已强化",
                "技能已强化",
                "习得新技能",
            ]
            .iter()
            .any(|s| b.text.contains(s))
        })
    {
        return false;
    }
    // Real 1280x720 game coordinates: `从者`/`小贴士`/`游戏提示` sits at y ≈ 20..75, `职阶：...` at y ≈ 120..155.
    let heading = boxes.iter().any(|b| {
        center_in(b, 440., 0., 840., 110.) && matches!(b.text.trim(), "从者" | "小贴士" | "游戏提示")
    }) || boxes.iter().any(|b| {
        let t = b.text.trim();
        center_in(b, 420., 100., 860., 190.) && (t.starts_with("职阶：") || t.starts_with("职阶:"))
    });
    let body = boxes.iter().any(|b| {
        center_in(b, 160., 155., 1120., 580.) && !b.text.trim().is_empty()
    });
    heading && body
}

// A welcome toast can overlay the game title for only a few frames. Require
// both SDK anchors and the whole nickname, including punctuation and case.
fn welcome_matches(boxes: &[OcrBox], target: &str) -> bool {
    if target.is_empty() || is_credential_or_captcha_screen(boxes)
        || is_login_history_modal(boxes) || find_welcome_switch_button(boxes).is_none()
    {
        return false;
    }
    let mut names = boxes.iter()
        .filter(|b| center_in(b, 80., 10., 1040., 95.))
        .filter_map(|b| b.text.trim().strip_suffix("欢迎回来"));
    names.next().is_some_and(|name| name.trim() == target) && names.next().is_none()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LoginSurface {
    Blocked,
    Close(i32, i32),
    Terminal,
    Other,
}

// The terminal HUD remains visible underneath the friend-point dialog.
// A partially recognized dialog must block navigation even without a close button.
fn login_surface(boxes: &[OcrBox]) -> LoginSurface {
    login_surface_with_frame(boxes, None)
}

pub(crate) fn login_surface_with_frame(boxes: &[OcrBox], frame: Option<&image::RgbImage>) -> LoginSurface {
    use LoginSurface::*;
    if is_credential_or_captcha_screen(boxes) || is_login_history_modal(boxes) {
        return Blocked;
    }
    if crate::ocr_screen::is_explanation_sheet(boxes) {
        return match frame.and_then(fgo_detect::find_banner_close) {
            Some((x, y)) => Close(x, y),
            None => Blocked,
        };
    }
    let has = |label: &str, x, y, right, bottom| boxes.iter().any(|b| {
        b.text.trim() == label && center_in(b, x, y, right, bottom)
    });
    if has("游戏公告", 500., 0., 780., 80.) {
        return if has("公告", 180., 470., 460., 600.) { Close(1244, 36) } else { Blocked };
    }
    if has("游玩指引", 0., 110., 185., 230.) {
        return if has("最新情报", 0., 225., 185., 300.) && has("查找攻略", 0., 300., 185., 390.) {
            Close(1244, 36)
        } else {
            Blocked
        };
    }
    if has("友情点数", 500., 0., 780., 90.) {
        let mut buttons = boxes.iter().filter(|b| {
            b.text.trim() == "关闭" && center_in(b, 150., 585., 390., 675.)
        });
        if let Some(b) = buttons.next() {
            if buttons.next().is_none() && has("支援编队", 410., 585., 620., 675.) {
                return Close(bx_cx(b).round() as i32, b.cy().round() as i32);
            }
        }
        return Blocked;
    }
    if let Some(close) = login_reward_close_button(boxes) {
        return Close(close.0, close.1);
    }
    if let Some(close) = crate::ocr_screen::info_notice_close_button(boxes) {
        return Close(close.0, close.1);
    }
    if has("关闭", 120., 400., 1180., 690.) || has("确认", 120., 400., 1180., 690.)
        || has("支援编队", 410., 585., 620., 675.)
    {
        return Blocked;
    }
    let has_top_left_back_or_close = boxes.iter().any(|b| {
        center_in(b, 0.0, 0.0, 220.0, 100.0)
            && (b.text.contains("返回") || b.text.contains("关闭"))
    });
    let has_terminal = boxes
        .iter()
        .any(|b| center_in(b, 950.0, 0.0, 1280.0, 120.0) && (b.text.contains("终端") || b.text.to_ascii_lowercase().contains("terminal")));
    let has_shop_home = boxes.iter().any(|b| {
        center_in(b, 1020.0, 0.0, 1280.0, 120.0)
            && (b.text.contains("交换道具") || b.text.eq_ignore_ascii_case("shop"))
    }) && (boxes
        .iter()
        .any(|b| center_in(b, 0.0, 0.0, 220.0, 100.0) && b.text.contains("通知"))
        || boxes.iter().any(|b| {
            center_in(b, 140.0, 560.0, 420.0, 720.0)
                && (b.text.contains("行动力") || b.text.contains("等级") || b.text.contains("等級"))
        })
        || boxes.iter().any(|b| {
            center_in(b, 500.0, 160.0, 1240.0, 700.0)
                && (b.text.contains("迦勒底之门") || b.text.contains("特异点") || b.text.contains("主线物语"))
        }));
    let has_menu = boxes
        .iter()
        .any(|b| center_in(b, 1020.0, 560.0, 1280.0, 720.0) && b.text.contains("菜单"));
    if has_menu && !has_top_left_back_or_close && (has_terminal || has_shop_home) {
        Terminal
    } else {
        Other
    }
}

// Match any safe CN post-login reward popup (连续登录奖励 / 累计登录奖励 / 特别登录奖励, etc.)
// over the Terminal background by structural anchors instead of enumerating single titles.
fn login_reward_close_button(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    const FORBIDDEN: &[&str] = &[
        "登录记录", "密码", "验证码", "短信", "扫码", "安全验证",
        "协议", "隐私", "注销", "删除", "清除缓存", "绑定",
        "购买", "充值", "消费", "消耗", "补充", "苹果",
        "更新", "下载", "维护", "客服",
    ];
    if boxes
        .iter()
        .any(|b| FORBIDDEN.iter().any(|kw| b.text.contains(kw)))
    {
        return None;
    }
    let heading = boxes.iter().find(|b| {
        center_in(b, 380., 50., 900., 210.) && b.text.contains("登录奖励")
    })?;
    let has_body_anchor = boxes.iter().any(|b| {
        !std::ptr::eq(b, heading)
            && center_in(b, 200., 140., 1080., 540.)
            && ["礼物盒", "奖励", "连续第", "累计第"]
                .iter()
                .any(|kw| b.text.contains(kw))
    });
    if !has_body_anchor {
        return None;
    }
    let has_competing_action = boxes.iter().any(|b| {
        center_in(b, 120., 400., 1180., 690.)
            && matches!(b.text.trim(), "取消" | "否" | "确认" | "同意" | "是" | "登录")
    });
    if has_competing_action {
        return None;
    }
    let mut closes = boxes.iter().filter(|b| {
        b.text.trim() == "关闭" && center_in(b, 420., 450., 860., 690.)
    });
    let btn = closes.next()?;
    if closes.next().is_some() {
        return None;
    }
    Some((bx_cx(btn).round() as i32, btn.cy().round() as i32))
}

pub fn is_home_screen(boxes: &[OcrBox]) -> bool {
    login_surface(boxes) == LoginSurface::Terminal
}

/// Safe close button coordinate for known post-login overlays (`游戏公告`, `游玩指引`, `友情点数`,
/// `登录奖励`). Returns `None` on login/CAPTCHA modals, unknown overlays, or Terminal.
pub fn find_safe_login_overlay_close(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    match login_surface(boxes) {
        LoginSurface::Close(x, y) => Some((x, y)),
        _ => None,
    }
}

fn find_modal_close_button(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    boxes.iter().find_map(|b| {
        let t = b.text.trim();
        if center_in(b, 420.0, 450.0, 860.0, 690.0) && (t == "关闭" || t == "确认") {
            Some((bx_cx(b).round() as i32, b.cy().round() as i32))
        } else {
            None
        }
    })
}

fn cancelled(flag: Option<&AtomicBool>) -> bool {
    flag.is_some_and(|f| !f.load(Ordering::SeqCst))
}

/// Execute the full in-game Bilibili cached-account switch workflow:
/// `Any non-battle screen -> My Room -> 返回标题画面 -> 登录记录 dropdown -> select target -> 登录 -> Terminal`.
pub fn switch_account_in_game<F: FnMut(String)>(
    device: &mut dyn DeviceIo,
    target_nickname: &str,
    cancel: Option<&AtomicBool>,
    log: F,
) -> Result<AccountSwitchResult, String> {
    switch_cached(device, target_nickname, cancel, log, false)
}

/// Verify the restored SDK session twice, or recheck the selected history row before login.
pub fn switch_verified_account(
    device: &mut dyn DeviceIo,
    target: &str,
) -> Result<AccountSwitchResult, String> {
    switch_cached(device, target, None, |_| {}, true)
}

fn selected_account_matches(boxes: &[OcrBox], target: &str) -> bool {
    let names = list_cached_account_names(boxes);
    matches!(
        names.as_slice(),
        [(name, (_, 255..=355))] if name.eq_ignore_ascii_case(target)
    )
}

fn switch_cached<F: FnMut(String)>(
    device: &mut dyn DeviceIo,
    target_nickname: &str,
    cancel: Option<&AtomicBool>,
    mut log: F,
    verify: bool,
) -> Result<AccountSwitchResult, String> {
    let target = target_nickname.trim();
    if target.is_empty() {
        return Err("目标账号昵称不能为空".into());
    }

    let graph = ScreenGraph::default_cn();
    let mut selected_target = false;
    let mut clicked_login = false;
    let mut dropdown_opened = false;
    let mut myroom_scrolls = 0usize;
    let mut dropdown_scrolls = 0usize;
    let mut seen_names: Vec<String> = Vec::new();
    let mut previous_welcome = false;
    let mut restored = false;
    let mut previous_surface = LoginSurface::Other;
    let started = std::time::Instant::now();

    for step in 0..(if verify { 360 } else { 45 }) {
        if verify && started.elapsed() >= Duration::from_secs(120) {
            break;
        }
        if cancelled(cancel) {
            return Err("账号切换已取消".into());
        }
        let frame = device.screenshot().map_err(|e| format!("截图失败: {e}"))?;
        let boxes = ocr_image_logical(&frame);

        // Hard safety gate: never touch credentials, SMS, QR, or anti-bot verification.
        if is_credential_or_captcha_screen(&boxes) {
            return Err("检测到登录密码/短信/验证码界面，已安全停机，请手动完成登录后再试".into());
        }

        if verify {
            let matches = welcome_matches(&boxes, target);
            let repeated = matches && previous_welcome;
            previous_welcome = matches;
            if matches {
                restored |= repeated;
                previous_surface = LoginSurface::Other;
                thread::sleep(Duration::from_millis(120));
                continue;
            }
            if (restored || clicked_login) && find_welcome_switch_button(&boxes).is_some() {
                return Err("欢迎条与目标账号不一致".into());
            }
            if restored && is_login_history_modal(&boxes) {
                return Err("已恢复的登录会话失效".into());
            }
        }

        // Resolve the known pre-login screen before the generic reward-card classifier.
        if !clicked_login && !restored && is_startup_prompt(&boxes) {
            device.tap(640, 420).map_err(|e| e.to_string())?;
            thread::sleep(Duration::from_millis(300));
            continue;
        }

        // Refuse to abort an active battle mid-turn, but safely advance already-finished
        // post-battle settlement (`Result` / `FriendRequest`) so account switching can proceed.
        if !clicked_login && !restored {
            if let Some(hit) = classify_ocr_boxes(&boxes, fgo_detect::SCREEN_PRIORITY) {
                match hit.screen {
                    fgo_detect::Screen::BattleSkill
                    | fgo_detect::Screen::BattleCommand
                    | fgo_detect::Screen::Defeat => {
                        return Err("当前处于战斗界面，请先完成战斗再切换账号".into());
                    }
                    fgo_detect::Screen::Result => {
                        let (x, y) = hit.tap.unwrap_or((640, 400));
                        log(format!("[ACCOUNT] 步骤 {step}: 推进战后结算页 ({x},{y})"));
                        device.tap(x, y).map_err(|e| format!("推进结算页失败: {e}"))?;
                        thread::sleep(Duration::from_millis(900));
                        continue;
                    }
                    fgo_detect::Screen::FriendRequest => {
                        let (x, y) = hit.tap.unwrap_or((330, 610));
                        log(format!("[ACCOUNT] 步骤 {step}: 跳过战后好友申请 ({x},{y})"));
                        device.tap(x, y).map_err(|e| format!("跳过好友申请失败: {e}"))?;
                        thread::sleep(Duration::from_millis(900));
                        continue;
                    }
                    _ => {}
                }
            }
            // When FGO is already logged in behind a notice/reward dialog (no welcome toast),
            // dismiss the verified safe overlay so ScreenGraph can reach My Room -> login history.
            let surface = login_surface_with_frame(&boxes, Some(&frame));
            if let LoginSurface::Close(x, y) = surface {
                let stable = previous_surface == surface;
                previous_surface = surface;
                if stable {
                    log(format!("[ACCOUNT] 步骤 {step}: 关闭遮挡终端的弹窗 ({x},{y})，继续核验账号"));
                    device.tap(x, y).map_err(|e| format!("关闭弹窗失败: {e}"))?;
                    previous_surface = LoginSurface::Other;
                    thread::sleep(Duration::from_millis(1100));
                    continue;
                }
                thread::sleep(Duration::from_millis(350));
                continue;
            }
            previous_surface = LoginSurface::Other;
        }

        if verify && selected_target && is_login_history_modal(&boxes)
            && find_modal_login_button(&boxes).is_some()
            && !selected_account_matches(&boxes, target)
        {
            return Err("无法确认登录记录中已选的账号".into());
        }

        // Only a verified session may dismiss notices or advance past the title.
        if clicked_login || restored {
            if verify {
                let surface = login_surface_with_frame(&boxes, Some(&frame));
                let stable = previous_surface == surface;
                previous_surface = surface;
                match surface {
                    LoginSurface::Close(x, y) if stable => {
                        device.tap(x, y).map_err(|e| e.to_string())?;
                        previous_surface = LoginSurface::Other;
                        thread::sleep(Duration::from_millis(1100));
                        continue;
                    }
                    LoginSurface::Terminal if stable => {}
                    LoginSurface::Other if boxes.iter().any(|b| {
                        b.text.trim() == "点击屏幕" && center_in(b, 420., 500., 860., 690.)
                    }) => {
                        device.tap(640, 420).map_err(|e| e.to_string())?;
                        thread::sleep(Duration::from_millis(1600));
                        continue;
                    }
                    _ => {
                        thread::sleep(Duration::from_millis(400));
                        continue;
                    }
                }
            }
            if is_home_screen(&boxes) {
                log(format!("[ACCOUNT] 已成功切换至账号 '{target}' 并进入终端"));
                return Ok(AccountSwitchResult {
                    target_account: target.to_string(),
                    switched_in_game: clicked_login,
                    entered_home: true,
                    detail: format!("已核实 {target}"),
                });
            }
            if is_login_history_modal(&boxes) {
                if let Some((x, y)) = find_modal_login_button(&boxes) {
                    log(format!("[ACCOUNT] 步骤 {step}: 重试点击登录 ({x},{y})"));
                    let _ = device.tap(x, y);
                }
                thread::sleep(Duration::from_millis(1600));
                continue;
            }
            if is_title_or_tap_prompt(&boxes) {
                log(format!("[ACCOUNT] 步骤 {step}: 点击标题/加载界面进入游戏"));
                let _ = device.tap(640, 420);
                thread::sleep(Duration::from_millis(1800));
                continue;
            }
            if let Some((x, y)) = find_modal_close_button(&boxes) {
                log(format!("[ACCOUNT] 步骤 {step}: 关闭登录奖励/公告弹窗 ({x},{y})"));
                let _ = device.tap(x, y);
                thread::sleep(Duration::from_millis(1200));
                continue;
            }
            thread::sleep(Duration::from_millis(1500));
            continue;
        }

        // Fast path: transient top welcome banner right after login.
        if let Some((x, y)) = find_welcome_switch_button(&boxes) {
            log(format!("[ACCOUNT] 步骤 {step}: 点击顶栏切换账号 ({x},{y})"));
            device.tap(x, y).map_err(|e| format!("点击失败: {e}"))?;
            thread::sleep(Duration::from_millis(1200));
            continue;
        }

        // Handle expanded `登录记录` dropdown.
        if is_login_dropdown_expanded(&boxes) {
            dropdown_opened = true;
            for (name, _) in list_cached_account_names(&boxes) {
                if !seen_names.iter().any(|n| norm(n) == norm(&name)) {
                    seen_names.push(name);
                }
            }
            if let Some((x, y)) = find_saved_account_row(&boxes, target) {
                log(format!("[ACCOUNT] 步骤 {step}: 选中历史账号 '{target}' ({x},{y})"));
                device.tap(x, y).map_err(|e| format!("点击账号行失败: {e}"))?;
                selected_target = true;
                thread::sleep(Duration::from_millis(1000));
                continue;
            }
            if dropdown_scrolls < 2 {
                dropdown_scrolls += 1;
                log(format!("[ACCOUNT] 步骤 {step}: 下拉列表未见 '{target}'，尝试下滚 ({dropdown_scrolls}/2)"));
                device
                    .swipe(620, 490, 620, 300, 450)
                    .map_err(|e| format!("滑动下拉列表失败: {e}"))?;
                thread::sleep(Duration::from_millis(900));
                continue;
            }
            let summary = if seen_names.is_empty() {
                "无".to_string()
            } else {
                seen_names.join(" / ")
            };
            return Err(format!(
                "历史登录记录中未找到账号 '{target}'（当前可见：{summary}）。请先手动用「切换其他账号」登录一次后再自动切换。"
            ));
        }

        // Handle collapsed `登录记录` modal.
        if is_login_history_modal(&boxes) {
            if selected_target {
                let Some((x, y)) = find_modal_login_button(&boxes) else {
                    thread::sleep(Duration::from_millis(800));
                    continue;
                };
                log(format!("[ACCOUNT] 步骤 {step}: 点击登录进入账号 '{target}' ({x},{y})"));
                device.tap(x, y).map_err(|e| format!("点击登录失败: {e}"))?;
                clicked_login = true;
                thread::sleep(Duration::from_millis(2200));
                continue;
            }
            if !dropdown_opened {
                if let Some((x, y)) = find_login_history_dropdown_toggle(&boxes) {
                    log(format!("[ACCOUNT] 步骤 {step}: 展开登录记录下拉列表 ({x},{y})"));
                    device.tap(x, y).map_err(|e| format!("展开下拉失败: {e}"))?;
                    thread::sleep(Duration::from_millis(1000));
                    continue;
                }
            }
            thread::sleep(Duration::from_millis(1000));
            continue;
        }

        // Handle `是否返回标题画面？` confirmation modal.
        if let Some((x, y)) = find_return_title_confirm_yes(&boxes) {
            log(format!("[ACCOUNT] 步骤 {step}: 确认返回标题画面 ({x},{y})"));
            device.tap(x, y).map_err(|e| format!("确认返回标题失败: {e}"))?;
            thread::sleep(Duration::from_millis(2600));
            continue;
        }

        // Handle title / loading tap prompt while navigating to login modal.
        if verify && is_title_or_tap_prompt(&boxes) {
            // Do not sleep through a short SDK toast or enter an unverified account.
            thread::sleep(Duration::from_millis(150));
            continue;
        }
        if is_title_or_tap_prompt(&boxes) {
            log(format!("[ACCOUNT] 步骤 {step}: 点击加载提示进入标题弹窗"));
            let _ = device.tap(640, 420);
            thread::sleep(Duration::from_millis(1800));
            continue;
        }

        // In My Room (`个人空间`): find `返回标题画面` or scroll down.
        let nav = classify_nav_screen(&boxes);
        if nav == Some(NavScreen::MyRoom) {
            if let Some((x, y)) = find_return_title_button(&boxes) {
                log(format!("[ACCOUNT] 步骤 {step}: 点击返回标题画面 ({x},{y})"));
                device.tap(x, y).map_err(|e| format!("点击返回标题画面失败: {e}"))?;
                thread::sleep(Duration::from_millis(1100));
                continue;
            }
            if myroom_scrolls < 8 {
                myroom_scrolls += 1;
                log(format!("[ACCOUNT] 步骤 {step}: 个人空间下滚寻找「返回标题画面」({myroom_scrolls}/8)"));
                device
                    .swipe(933, 545, 933, 95, 450)
                    .map_err(|e| format!("个人空间下滑失败: {e}"))?;
                thread::sleep(Duration::from_millis(900));
                continue;
            }
            return Err("个人空间滚动到底仍未识别到「返回标题画面」".into());
        }

        // Navigate toward My Room using the existing ScreenGraph.
        if let Some(cur) = nav {
            if let Some(plan) = graph.shortest_path(cur, NavScreen::MyRoom) {
                if let Some(first) = plan.first() {
                    let (x, y) = first.action.resolve_tap(&boxes);
                    log(format!(
                        "[ACCOUNT] 步骤 {step}: 导航 {cur:?} -> {:?} ({x},{y})",
                        first.to
                    ));
                    device.tap(x, y).map_err(|e| format!("导航点击失败: {e}"))?;
                    thread::sleep(Duration::from_millis(1200));
                    continue;
                }
            }
        }

        thread::sleep(Duration::from_millis(if verify { 200 } else { 1200 }));
    }

    Err("切换账号超时：未能在限定步数内完成进入终端".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bx(text: &str, x0: f64, y0: f64, x1: f64, y1: f64) -> OcrBox {
        OcrBox {
            text: text.into(),
            x0,
            y0,
            x1,
            y1,
            score: 0.99,
        }
    }

    #[test]
    fn startup_biography_and_battle_reward_share_a_prompt() {
        let mut frame = vec![bx("请点击游戏界面", 500., 650., 780., 696.)];
        assert!(!is_startup_prompt(&frame));
        frame.push(bx("从者", 590., 25., 690., 67.));
        assert!(!is_startup_prompt(&frame));
        frame.push(bx("介绍正文", 200., 180., 830., 210.));
        assert!(is_startup_prompt(&frame));
        frame[1].text = "小贴士".into();
        assert!(is_startup_prompt(&frame));
        for reject in ["战斗结果", "下一步", "获得的战利品", "登录记录", "安全验证"] {
            frame.push(bx(reject, 520., 180., 730., 240.));
            assert!(!is_startup_prompt(&frame));
            frame.pop();
        }

        // Real 1280x720 servant bio where the gold header is missed or bottom prompt has glowing echo.
        let pulsing_bio = vec![
            bx("暗之高扬斯卡娅", 510., 80., 770., 115.),
            bx("职阶：降临者", 555., 120., 725., 155.),
            bx("在异闻带：BeastIV的封神时，", 320., 185., 820., 220.),
            bx("请请点击游戏界面面", 470., 645., 810., 695.),
        ];
        assert!(is_startup_prompt(&pulsing_bio));
        assert!(classify_ocr_boxes(&pulsing_bio, fgo_detect::SCREEN_PRIORITY).is_none());
    }

    #[test]
    fn welcome_requires_one_exact_identity_and_sdk_controls() {
        let mut toast = vec![bx("甲·A 欢迎回来", 120., 28., 420., 62.)];
        assert!(!welcome_matches(&toast, "甲·A"));
        toast.push(bx("与切换账号", 1070., 28., 1170., 62.));
        assert!(welcome_matches(&toast, "甲·A"));
        for wrong in ["甲", "甲A", "甲·a", "乙", ""] {
            assert!(!welcome_matches(&toast, wrong));
        }
        for other in ["乙 欢迎回来", "甲·A 欢迎回来", "短信登录", "安全验证"] {
            toast.push(bx(other, 470., 20., 750., 65.));
            assert!(!welcome_matches(&toast, "甲·A"));
            toast.pop();
        }
    }

    #[test]
    fn login_reward_dialogs_close_safely_and_reject_unsafe_or_partial_frames() {
        // Real OCR boxes captured from BlueStacks 127.0.0.1:5555 (efeb660c).
        let live_consecutive = vec![
            bx("通知", 83.7, 27.9, 132.1, 56.0),
            bx("连续登录奖励", 537.6, 111.3, 761.0, 152.8),
            bx("每日登录时将获得各式奖励作为礼物！", 453.3, 154.7, 869.3, 186.7),
            bx("连续登录7日即可获得呼符以及★4芙芙！", 446.5, 184.0, 842.8, 208.7),
            bx("连续第3日", 653.0, 310.6, 733.0, 329.4),
            bx("获得了第3日的登录奖励！", 530.2, 454.0, 753.5, 478.1),
            bx("※请在礼物盒中领取。", 546.8, 483.5, 731.4, 506.2),
            bx("关闭", 602.8, 543.3, 677.2, 582.3),
            bx("终端", 1172.1, 5.3, 1270.7, 54.0),
            bx("菜单", 1149.8, 636.0, 1222.3, 670.0),
        ];
        assert!(!is_home_screen(&live_consecutive));
        assert_eq!(login_surface(&live_consecutive), LoginSurface::Close(640, 563));

        // Variant: cumulative login bonus mentioning Saint Quartz as a gift must still close.
        let cumulative = vec![
            bx("累计登录奖励", 520., 110., 760., 152.),
            bx("累计第100日获得圣晶石30个，请在礼物盒中领取。", 400., 450., 880., 495.),
            bx("关闭", 600., 545., 680., 585.),
            bx("终端", 1172., 5., 1270., 54.),
            bx("菜单", 1150., 636., 1222., 670.),
        ];
        assert_eq!(login_surface(&cumulative), LoginSurface::Close(640, 565));

        // Partial frame (missing body anchor or missing close button) must block.
        let title_only = vec![
            bx("连续登录奖励", 537.6, 111.3, 761.0, 152.8),
            bx("关闭", 602.8, 543.3, 677.2, 582.3),
        ];
        assert_eq!(login_surface(&title_only), LoginSurface::Blocked);

        // Dangerous keywords, competing buttons, or duplicate close buttons must block.
        for bad_text in ["用户协议", "购买圣晶石", "验证码", "账号注销"] {
            let mut bad = live_consecutive.clone();
            bad.push(bx(bad_text, 560., 300., 720., 335.));
            assert_eq!(login_surface(&bad), LoginSurface::Blocked, "{bad_text}");
        }
        let mut two_btns = live_consecutive.clone();
        two_btns.push(bx("确认", 760., 543., 840., 582.));
        assert_eq!(login_surface(&two_btns), LoginSurface::Blocked);
        let mut dup_close = live_consecutive;
        dup_close.push(bx("关闭", 460., 543., 540., 582.));
        assert_eq!(login_surface(&dup_close), LoginSurface::Blocked);
    }

    #[test]
    fn friend_points_dialog_precedes_background_terminal() {
        let mut frame = vec![
            bx("终端", 1170., 10., 1274., 52.),
            bx("菜单", 1140., 631., 1232., 677.),
        ];
        assert!(is_home_screen(&frame));
        frame.push(bx("友情点数", 570., 20., 710., 62.));
        assert!(!is_home_screen(&frame));
        frame.push(bx("支援编队", 460., 600., 572., 648.));
        assert_eq!(login_surface(&frame), LoginSurface::Blocked);
        frame.push(bx("关闭", 230., 600., 312., 648.));
        assert_eq!(login_surface(&frame), LoginSurface::Close(271, 624));
        frame.push(bx("安全验证", 550., 300., 700., 340.));
        assert_eq!(login_surface(&frame), LoginSurface::Blocked);
    }

    #[test]
    fn only_close_confirmed_login_notices() {
        let mut notice = vec![bx("游戏公告", 560., 15., 720., 59.)];
        assert_eq!(login_surface(&notice), LoginSurface::Blocked);
        notice.push(bx("公告", 280., 520., 354., 566.));
        assert_eq!(login_surface(&notice), LoginSurface::Close(1244, 36));
        let mut guide = vec![
            bx("游玩指引", 33.4, 167.2, 150.8, 199.3),
            bx("最新情报", 35.3, 241.6, 152.6, 273.7),
        ];
        assert_eq!(login_surface(&guide), LoginSurface::Blocked);
        guide.push(bx("查找攻略", 35.3, 319.9, 150.7, 349.9));
        assert_eq!(login_surface(&guide), LoginSurface::Close(1244, 36));
    }

    #[test]
    fn pre_auth_overlay_guard_requires_two_stable_frames_without_skipping_verification() {
        let guide = vec![
            bx("游玩指引", 33.4, 167.2, 150.8, 199.3),
            bx("最新情报", 35.3, 241.6, 152.6, 273.7),
            bx("查找攻略", 35.3, 319.9, 150.7, 349.9),
        ];
        let mut prev = LoginSurface::Other;
        let first = login_surface(&guide);
        assert_eq!(first, LoginSurface::Close(1244, 36));
        assert_ne!(prev, first);
        prev = first;
        let second = login_surface(&guide);
        assert_eq!(prev, second);
        assert_eq!(second, LoginSurface::Close(1244, 36));
    }

    #[test]
    fn return_title_finder_rejects_account_deletion_and_cache_clear() {
        let boxes = vec![
            bx("返回标题画面", 760.0, 220.0, 1100.0, 280.0),
            bx("账号注销", 760.0, 340.0, 1100.0, 400.0),
            bx("清除缓存", 30.0, 560.0, 210.0, 620.0),
        ];
        assert_eq!(find_return_title_button(&boxes), Some((930, 250)));

        let only_danger = vec![
            bx("账号注销", 760.0, 340.0, 1100.0, 400.0),
            bx("返回标题并注销", 760.0, 220.0, 1100.0, 280.0),
        ];
        assert_eq!(find_return_title_button(&only_danger), None);
    }

    #[test]
    fn login_history_modal_dropdown_and_delete_icon_guard() {
        let collapsed = vec![
            bx("登录记录", 560.0, 195.0, 720.0, 235.0),
            bx("主账号Alpha", 545.0, 275.0, 690.0, 300.0),
            bx("上次登录: 3小时前", 545.0, 302.0, 710.0, 326.0),
            bx("登录", 590.0, 382.0, 690.0, 422.0),
            bx("切换其他账号", 560.0, 452.0, 720.0, 488.0),
        ];
        assert!(is_login_history_modal(&collapsed));
        assert!(selected_account_matches(&collapsed, "主账号Alpha"));
        // Vision OCR may confuse sans-serif ASCII O/o; keep non-ASCII & punctuation strict.
        assert!(selected_account_matches(&collapsed, "主账号alpha"));
        assert!(!selected_account_matches(&collapsed, "小号Beta"));
        assert!(!selected_account_matches(&collapsed, "主账号"));
        assert!(!selected_account_matches(&collapsed, "主账号 Alpha"));
        assert!(!is_login_dropdown_expanded(&collapsed));
        assert_eq!(find_modal_login_button(&collapsed), Some((640, 402)));
        let toggle = find_login_history_dropdown_toggle(&collapsed).unwrap();
        assert!(toggle.0 < DROPDOWN_DELETE_GUARD_X as i32);

        let expanded = vec![
            bx("登录记录", 560.0, 195.0, 720.0, 235.0),
            bx("主账号Alpha", 545.0, 285.0, 690.0, 310.0),
            bx("上次登录: 3小时前", 545.0, 312.0, 710.0, 336.0),
            bx("小号Beta", 545.0, 375.0, 670.0, 400.0),
            bx("小号Beta", 772.0, 375.0, 808.0, 400.0), // right-edge delete zone must be ignored
            bx("上次登录: 1天前", 545.0, 402.0, 700.0, 426.0),
        ];
        assert!(is_login_dropdown_expanded(&expanded));
        let row = find_saved_account_row(&expanded, "小号Beta").unwrap();
        assert!(row.0 < DROPDOWN_DELETE_GUARD_X as i32);
        assert_eq!(row.1, 388);
        assert_eq!(find_saved_account_row(&expanded, "不存在的号"), None);
    }

    #[test]
    fn credential_and_captcha_screens_hard_stop() {
        for text in ["短信登录", "请输入密码", "滑动验证", "请完成验证", "扫码登录"] {
            let boxes = vec![
                bx("登录记录", 560.0, 195.0, 720.0, 235.0),
                bx(text, 540.0, 300.0, 740.0, 340.0),
            ];
            assert!(is_credential_or_captcha_screen(&boxes), "{text}");
            assert!(!is_login_history_modal(&boxes), "{text}");
        }
    }

    #[test]
    fn confirm_return_title_never_clicks_no_and_welcome_toast_works() {
        let dialog = vec![
            bx("是否返回标题画面?", 470.0, 290.0, 810.0, 340.0),
            bx("否", 390.0, 540.0, 490.0, 590.0),
            bx("是", 790.0, 540.0, 890.0, 590.0),
        ];
        assert_eq!(find_return_title_confirm_yes(&dialog), Some((840, 565)));
        let no_only = vec![
            bx("是否返回标题画面?", 470.0, 290.0, 810.0, 340.0),
            bx("否", 390.0, 540.0, 490.0, 590.0),
        ];
        assert_eq!(find_return_title_confirm_yes(&no_only), None);

        let toast = vec![
            bx("某账号 欢迎回来", 120.0, 28.0, 420.0, 62.0),
            bx("切换账号", 1070.0, 28.0, 1170.0, 62.0),
        ];
        assert_eq!(find_welcome_switch_button(&toast), Some((1120, 45)));
    }
}
