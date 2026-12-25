//! OCR-driven ephemeral Bilibili SDK login flow (password & SMS modes).
//!
//! Strictly for user-initiated, loopback personal demo sessions:
//! - Never logs, prints, or embeds credentials in error strings.
//! - Never taps or attempts to solve/bypass CAPTCHA or anti-bot challenges;
//!   when one appears, emits `LoginEvent::WaitingCaptcha` and waits passively
//!   until the user completes it in the visible emulator window.
//! - Strictly verifies the active SDK login form surface before every text input.
//! - Reuses `account_switch` safety guards blocking `账号注销`, `清除缓存`, and `区服选择`.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use fgo_device::DeviceIo;

use crate::account_switch::{
    find_return_title_button, find_return_title_confirm_yes, find_welcome_switch_button,
    is_credential_or_captcha_screen, is_login_history_modal, is_startup_prompt,
    is_title_or_tap_prompt, login_surface_with_frame, LoginSurface,
};
use crate::ocr_screen::{
    classify_ocr_boxes, find_interrupted_battle_decline_button, is_interrupted_battle_prompt,
    summarize_ocr_boxes,
};
use crate::screen_graph::{classify_nav_screen, NavScreen, ScreenGraph};
use crate::vision_ocr::{ocr_image_logical, OcrBox};

const FORBIDDEN_TERMS: &[&str] = &["注销", "账号注销", "清除缓存", "区服选择"];
const MAX_WAIT_HUMAN_SECS: u64 = 180;
const MAX_LOGIN_RESTARTS: usize = 1;

#[derive(Debug, Clone, Copy)]
struct LoginTiming {
    restart_settle: Duration,
    title_wait_before_restart: Duration,
    title_wait_after_restart: Duration,
    title_poll: Duration,
}

impl Default for LoginTiming {
    fn default() -> Self {
        Self {
            restart_settle: Duration::from_millis(1500),
            title_wait_before_restart: Duration::from_secs(15),
            title_wait_after_restart: Duration::from_secs(30),
            title_poll: Duration::from_millis(200),
        }
    }
}

#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginMode {
    Password,
    Sms,
}

#[derive(serde::Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum EphemeralLoginInput {
    Password { account: String, password: String },
    Sms { phone: String },
}

fn scrub_string(s: &mut String) {
    zeroize::Zeroize::zeroize(s);
}

impl Drop for EphemeralLoginInput {
    fn drop(&mut self) {
        match self {
            Self::Password { account, password } => {
                scrub_string(account);
                scrub_string(password);
            }
            Self::Sms { phone } => scrub_string(phone),
        }
    }
}

impl fmt::Debug for EphemeralLoginInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Password { .. } => f.write_str("EphemeralLoginInput::Password(<redacted>)"),
            Self::Sms { .. } => f.write_str("EphemeralLoginInput::Sms(<redacted>)"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginEvent {
    WaitingSms,
    WaitingCaptcha,
    Status(String),
}

fn bx_cx(b: &OcrBox) -> f64 {
    (b.x0 + b.x1) * 0.5
}

fn center_in(b: &OcrBox, x0: f64, y0: f64, x1: f64, y1: f64) -> bool {
    let cx = bx_cx(b);
    let cy = b.cy();
    cx >= x0 && cx <= x1 && cy >= y0 && cy <= y1
}

fn is_forbidden(text: &str) -> bool {
    FORBIDDEN_TERMS.iter().any(|t| text.contains(t))
}

fn has_text_in(boxes: &[OcrBox], x0: f64, y0: f64, x1: f64, y1: f64, needles: &[&str]) -> bool {
    boxes
        .iter()
        .any(|b| center_in(b, x0, y0, x1, y1) && needles.iter().any(|n| b.text.contains(n)))
}

fn find_box_in<'a>(
    boxes: &'a [OcrBox],
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    predicate: impl Fn(&str) -> bool,
) -> Option<&'a OcrBox> {
    boxes.iter().find(|b| {
        let t = b.text.trim();
        !is_forbidden(t) && center_in(b, x0, y0, x1, y1) && predicate(t)
    })
}

fn center_of(b: &OcrBox) -> (i32, i32) {
    (bx_cx(b).round() as i32, b.cy().round() as i32)
}

/// True ONLY for anti-bot / human-verification overlays (never tapped by automation).
pub fn is_captcha_challenge(boxes: &[OcrBox]) -> bool {
    const TERMS: &[&str] = &[
        "滑动验证",
        "安全验证",
        "请完成验证",
        "请完成安全验证",
        "人机验证",
        "点击依次",
        "按顺序点击",
        "请按语序",
        "向右滑动",
        "拖动滑块",
        "请拖动",
        "滑块验证",
    ];
    boxes
        .iter()
        .any(|b| TERMS.iter().any(|t| b.text.contains(t)))
}

/// True when the Bilibili SDK password-login form is visible.
pub fn is_bilibili_password_form(boxes: &[OcrBox]) -> bool {
    if is_captcha_challenge(boxes) || find_agreement_confirm_button(boxes).is_some() {
        return false;
    }
    let has_pwd = has_text_in(
        boxes,
        300.0,
        120.0,
        980.0,
        560.0,
        &[
            "请输入密码",
            "输入密码",
            "密码登录",
            "账号密码登录",
            "忘记密码",
        ],
    );
    let has_acct_or_submit = has_text_in(
        boxes,
        300.0,
        120.0,
        980.0,
        580.0,
        &[
            "请输入账号",
            "手机号/邮箱",
            "邮箱号/手机号",
            "请输入手机号/邮箱",
            "账号",
            "用户名",
        ],
    ) || find_sdk_submit_button(boxes).is_some();
    let is_sms_only = has_text_in(boxes, 580.0, 200.0, 960.0, 480.0, &["获取验证码"])
        && !has_text_in(
            boxes,
            300.0,
            200.0,
            960.0,
            480.0,
            &["请输入密码", "输入密码"],
        );
    has_pwd && has_acct_or_submit && !is_sms_only
}

/// True when the Bilibili SDK SMS-login form (legacy tab form or 2-step phone entry modal)
/// is visible.
pub fn is_bilibili_sms_form(boxes: &[OcrBox]) -> bool {
    if is_captcha_challenge(boxes) || find_agreement_confirm_button(boxes).is_some() {
        return false;
    }
    let has_sms_action = has_text_in(
        boxes,
        300.0,
        120.0,
        980.0,
        560.0,
        &["获取验证码", "重新获取", "短信验证码", "请输入验证码"],
    );
    if has_sms_action {
        return true;
    }
    let has_pwd_field = has_text_in(
        boxes,
        300.0,
        120.0,
        980.0,
        520.0,
        &["请输入密码", "输入密码", "忘记密码", "账号密码登录"],
    );
    let has_sms_phone = boxes.iter().any(|b| {
        center_in(b, 300.0, 180.0, 980.0, 480.0)
            && b.text.contains("请输入手机号")
            && !b.text.contains("邮箱")
    });
    if has_pwd_field || !has_sms_phone {
        return false;
    }
    // Legacy tabbed SMS form (`短信登录` / `验证码登录` header) OR newer 2-step Bilibili SDK
    // phone entry (`+86` + `请输入手机号` + `下一步` / `未注册绑定` / `账号密码`).
    has_text_in(
        boxes,
        300.0,
        120.0,
        980.0,
        280.0,
        &["短信登录", "验证码登录"],
    ) || find_sms_next_button(boxes).is_some()
        || has_text_in(
            boxes,
            340.0,
            300.0,
            940.0,
            580.0,
            &["未注册绑定", "账号密码"],
        )
}

/// Locate `切换其他账号` / `使用其他账号` inside the `登录记录` modal.
pub fn find_switch_other_account_button(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    if !is_login_history_modal(boxes) {
        return None;
    }
    find_box_in(boxes, 420.0, 220.0, 880.0, 620.0, |t| {
        t.contains("切换其他账号") || t.contains("使用其他账号") || t.contains("其他账号登录")
    })
    .map(center_of)
}

/// Locate the `密码登录` tab (legacy top tab) or the clickable pink person icon above `账号密码`
/// (newer 2-step SDK modal, where tapping only the text label below the icon does not fire).
pub fn find_password_login_tab(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    if let Some(b) = find_box_in(boxes, 300.0, 100.0, 980.0, 310.0, |t| {
        t == "密码登录" || t == "账号密码登录" || t == "账号登录"
    }) {
        return Some(center_of(b));
    }
    let b = find_box_in(boxes, 420.0, 360.0, 860.0, 560.0, |t| {
        t == "账号密码" || t == "密码登录" || t == "账号密码登录"
    })?;
    let (cx, cy) = center_of(b);
    let tap_y = if b.text.trim() == "账号密码" {
        (cy - 44).max(320)
    } else {
        cy
    };
    Some((cx, tap_y))
}

/// Locate the `下一步` button inside the newer 2-step Bilibili SDK phone entry modal.
pub fn find_sms_next_button(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    find_box_in(boxes, 340.0, 270.0, 940.0, 520.0, |t| t == "下一步").map(center_of)
}

/// Locate the `短信登录` / `验证码登录` tab inside the SDK login modal.
pub fn find_sms_login_tab(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    find_box_in(boxes, 300.0, 100.0, 980.0, 310.0, |t| {
        t == "短信登录" || t == "验证码登录" || t == "手机号登录"
    })
    .map(center_of)
}

/// Locate the primary `登录` / `登录/注册` submit button inside the SDK login modal.
pub fn find_sdk_submit_button(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    find_box_in(boxes, 340.0, 330.0, 940.0, 620.0, |t| {
        matches!(
            t,
            "登录" | "登录/注册" | "登 录" | "立即登录" | "同意并登录"
        )
    })
    .map(center_of)
}

/// Locate the account input field inside the password-login form.
pub fn find_password_account_field(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    find_box_in(boxes, 330.0, 190.0, 920.0, 410.0, |t| {
        t.contains("请输入账号")
            || t.contains("手机号/邮箱")
            || t.contains("邮箱/手机号")
            || t.contains("输入账号")
            || t == "账号"
    })
    .map(center_of)
}

/// Locate the password input field inside the password-login form.
pub fn find_password_secret_field(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    find_box_in(boxes, 330.0, 260.0, 920.0, 490.0, |t| {
        t.contains("请输入密码") || t.contains("输入密码") || t == "密码"
    })
    .map(center_of)
}

/// Locate the phone number input field inside the SMS-login form.
pub fn find_sms_phone_field(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    find_box_in(boxes, 330.0, 190.0, 920.0, 410.0, |t| {
        t.contains("请输入手机号") || t.contains("输入手机号") || t == "手机号"
    })
    .map(center_of)
}

/// Locate the `获取验证码` button inside the SMS-login form.
pub fn find_get_sms_button(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    find_box_in(boxes, 560.0, 220.0, 980.0, 500.0, |t| {
        t.contains("获取验证码") || t.contains("发送验证码")
    })
    .map(center_of)
}

/// Locate the SMS verification code input field inside the SMS-login form.
pub fn find_sms_code_field(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    find_box_in(boxes, 330.0, 260.0, 820.0, 500.0, |t| {
        t.contains("请输入验证码") || t.contains("短信验证码") || t == "验证码"
    })
    .map(center_of)
}

/// Detect the standalone agreement consent modal (`用户协议` / `隐私政策` + `同意`).
pub fn find_agreement_confirm_button(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    if is_captcha_challenge(boxes) {
        return None;
    }
    let has_policy = boxes.iter().any(|b| {
        b.text.contains("用户协议")
            || b.text.contains("用户使用协议")
            || b.text.contains("隐私政策")
    });
    if !has_policy {
        return None;
    }
    find_box_in(boxes, 420.0, 340.0, 960.0, 660.0, |t| {
        matches!(t, "同意" | "同意并继续" | "同意并登录" | "已阅读并同意")
    })
    .map(center_of)
}

/// Approximate checkbox position for `已阅读并同意` on the login form.
/// When Vision OCR folds the checkbox circle into the text box (e.g. `"• 已阅读并同意…"`),
/// click inside its left edge rather than outside to the left.
pub fn find_agreement_checkbox(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    let b = find_box_in(boxes, 300.0, 390.0, 880.0, 660.0, |t| {
        t.contains("已阅读并同意") || t.contains("阅读并同意")
    })?;
    let trimmed = b.text.trim_start();
    let x = if trimmed.starts_with(['•', '·', '○', '◯', '◦', '□']) {
        b.x0 + 8.0
    } else {
        (b.x0 - 16.0).max(20.0)
    };
    Some((x.round() as i32, b.cy().round() as i32))
}

fn has_sms_sent_indicator(boxes: &[OcrBox]) -> bool {
    boxes.iter().any(|b| {
        let t = b.text.trim();
        t.contains("已发送")
            || t.contains("重新获取")
            || t.contains("秒后")
            || (t.ends_with('s')
                && t.len() <= 5
                && t[..t.len() - 1].bytes().all(|c| c.is_ascii_digit()))
    })
}

fn has_login_error(boxes: &[OcrBox]) -> bool {
    const TERMS: &[&str] = &[
        "密码错误",
        "账号或密码错误",
        "账号不存在",
        "验证码错误",
        "验证码已过期",
        "登录失败",
        "手机号格式",
    ];
    boxes
        .iter()
        .any(|b| TERMS.iter().any(|t| b.text.contains(t)))
}

fn capture(device: &mut dyn DeviceIo) -> Result<Vec<OcrBox>, String> {
    let frame = device.screenshot().map_err(|e| e.to_string())?;
    Ok(ocr_image_logical(&frame))
}

fn is_running(keep_running: &AtomicBool) -> bool {
    keep_running.load(Ordering::Relaxed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreLoginBattleAction {
    RestartFromActiveBattle,
    DeclineInterruptedBattle((i32, i32)),
    RestartFromInterruptedBattle,
    AdvanceResult((i32, i32)),
    DeclineFriendRequest((i32, i32)),
    AdvanceStory((i32, i32), &'static str),
    DismissSafeDialog((i32, i32), &'static str),
}

fn emit_login_action(
    last_action_tag: &mut Option<String>,
    last_wait_diag: &mut Option<(String, Instant)>,
    on_event: &mut impl FnMut(LoginEvent),
    tag: String,
    msg: String,
) {
    if last_action_tag.as_deref() != Some(tag.as_str()) {
        on_event(LoginEvent::Status(msg));
        *last_action_tag = Some(tag);
        *last_wait_diag = None;
    }
}

fn is_safe_pre_login_dialog_reason(reason: &str) -> bool {
    matches!(
        reason,
        "ocr_dialog_skip"
            | "ocr_dialog_skip_movie"
            | "ocr_dialog_reward"
            | "ocr_dialog_daily_mission"
            | "ocr_dialog_upgrade_reward"
            | "ocr_dialog_repeat"
    )
}

fn classify_pre_login_battle_action(boxes: &[OcrBox]) -> Option<PreLoginBattleAction> {
    if is_credential_or_captcha_screen(boxes)
        || is_login_history_modal(boxes)
        || find_welcome_switch_button(boxes).is_some()
        || find_switch_other_account_button(boxes).is_some()
        || find_return_title_confirm_yes(boxes).is_some()
    {
        return None;
    }
    if is_interrupted_battle_prompt(boxes) {
        return Some(match find_interrupted_battle_decline_button(boxes) {
            Some(pos) => PreLoginBattleAction::DeclineInterruptedBattle(pos),
            None => PreLoginBattleAction::RestartFromInterruptedBattle,
        });
    }
    let hit = classify_ocr_boxes(boxes, fgo_detect::SCREEN_PRIORITY)?;
    match hit.screen {
        fgo_detect::Screen::BattleSkill
        | fgo_detect::Screen::BattleCommand
        | fgo_detect::Screen::Defeat => Some(PreLoginBattleAction::RestartFromActiveBattle),
        fgo_detect::Screen::Result => {
            Some(PreLoginBattleAction::AdvanceResult(hit.tap.unwrap_or((640, 400))))
        }
        fgo_detect::Screen::FriendRequest => Some(PreLoginBattleAction::DeclineFriendRequest(
            hit.tap.unwrap_or((330, 610)),
        )),
        fgo_detect::Screen::Story => hit
            .tap
            .map(|pos| PreLoginBattleAction::AdvanceStory(pos, hit.reason)),
        fgo_detect::Screen::Dialog if is_safe_pre_login_dialog_reason(hit.reason) => hit
            .tap
            .map(|pos| PreLoginBattleAction::DismissSafeDialog(pos, hit.reason)),
        _ => None,
    }
}

/// Drive the Bilibili SDK login flow using one-shot memory credentials.
/// Pauses passively on CAPTCHAs (calls `on_event(WaitingCaptcha)`) and polls
/// `poll_sms()` after requesting an SMS code (calls `on_event(WaitingSms)`).
/// Stops cleanly when `keep_running` becomes `false`.
pub fn login_with_ephemeral_credentials(
    device: &mut dyn DeviceIo,
    mode: LoginMode,
    fetch: impl FnOnce() -> Result<EphemeralLoginInput, String>,
    keep_running: &AtomicBool,
    on_event: impl FnMut(LoginEvent),
    poll_sms: impl FnMut() -> Option<String>,
) -> Result<(), String> {
    login_inner(
        device,
        mode,
        fetch,
        keep_running,
        on_event,
        poll_sms,
        ocr_image_logical,
        LoginTiming::default(),
    )
}

#[allow(clippy::too_many_arguments)]
fn login_inner(
    device: &mut dyn DeviceIo,
    mode: LoginMode,
    fetch: impl FnOnce() -> Result<EphemeralLoginInput, String>,
    keep_running: &AtomicBool,
    mut on_event: impl FnMut(LoginEvent),
    mut poll_sms: impl FnMut() -> Option<String>,
    mut ocr: impl FnMut(&image::RgbImage) -> Vec<OcrBox>,
    timing: LoginTiming,
) -> Result<(), String> {
    let graph = ScreenGraph::default_cn();
    let started = Instant::now();
    let mut form_entered = false;
    let mut agreement_tapped = false;
    let mut fetch = Some(fetch);
    let mut take_input = || fetch.take().ok_or("login_already_taken")?();
    let mut pending_password: Option<(zeroize::Zeroizing<String>, Instant)> = None;
    let mut pwd_account_typed = false;
    let mut pwd_secret_typed = false;
    let mut sms_phone_typed = false;
    let mut sms_next_tapped = false;
    let mut sms_requested = false;
    let mut sms_code_typed = false;
    let mut submitted = false;
    let mut captcha_notified = false;
    let mut captcha_since: Option<Instant> = None;
    let mut sms_wait_notified = false;
    let mut sms_wait_since: Option<Instant> = None;
    let mut myroom_scrolls = 0usize;
    let mut restarts = 0usize;
    let mut title_seen_since: Option<Instant> = None;
    let mut previous_close = None;
    let mut last_action_tag: Option<String> = None;
    let mut last_wait_diag: Option<(String, Instant)> = None;

    loop {
        if !is_running(keep_running) {
            return Err("login_cancelled".into());
        }
        if started.elapsed() >= Duration::from_secs(600) {
            return Err("ephemeral_login_timeout".into());
        }
        let frame = device.screenshot().map_err(|e| e.to_string())?;
        let boxes = ocr(&frame);
        let last_close = previous_close.take();

        if let Some((_, since)) = &pending_password {
            if since.elapsed() > Duration::from_secs(15) || !is_bilibili_password_form(&boxes) {
                return Err("password_form_lost_before_typing".into());
            }
        }

        // 1. Human verification (CAPTCHA): NEVER tap challenge area; wait passively.
        if is_captcha_challenge(&boxes) {
            let since = *captcha_since.get_or_insert_with(Instant::now);
            if !captcha_notified {
                on_event(LoginEvent::WaitingCaptcha);
                captcha_notified = true;
            }
            if since.elapsed() >= Duration::from_secs(MAX_WAIT_HUMAN_SECS) {
                return Err("captcha_wait_timeout".into());
            }
            thread::sleep(Duration::from_millis(1200));
            continue;
        }
        captcha_notified = false;
        captcha_since = None;

        // 2. Standalone agreement confirmation modal.
        if let Some((x, y)) = find_agreement_confirm_button(&boxes) {
            title_seen_since = None;
            device.tap(x, y).map_err(|e| e.to_string())?;
            agreement_tapped = true;
            thread::sleep(Duration::from_millis(900));
            continue;
        }

        // 3. Explicit login error feedback.
        if submitted && has_login_error(&boxes) {
            return Err("bilibili_login_rejected".into());
        }

        // Share the verified account-switch foreground classifier. A background HUD
        // cannot establish successful login while a notice is still covering it.
        let surface = login_surface_with_frame(&boxes, Some(&frame));
        if let LoginSurface::Close(x, y) = surface {
            if last_close == Some((x, y)) {
                device.tap(x, y).map_err(|e| e.to_string())?;
                thread::sleep(Duration::from_millis(1100));
            } else {
                previous_close = Some((x, y));
                thread::sleep(Duration::from_millis(350));
            }
            continue;
        }
        if submitted {
            if surface == LoginSurface::Terminal {
                return Ok(());
            }
            if let Some((x, y)) = find_interrupted_battle_decline_button(&boxes) {
                device.tap(x, y).map_err(|e| e.to_string())?;
                thread::sleep(Duration::from_millis(1200));
                continue;
            }
            if is_interrupted_battle_prompt(&boxes) {
                return Err("interrupted_battle_prompt".into());
            }
            if is_startup_prompt(&boxes) || is_title_or_tap_prompt(&boxes) {
                device.tap(640, 420).map_err(|e| e.to_string())?;
                thread::sleep(Duration::from_millis(1600));
                continue;
            }
            if find_welcome_switch_button(&boxes).is_some() {
                thread::sleep(Duration::from_millis(600));
                continue;
            }
            // Still sitting on the login form after submit? Retry agreement check once if needed.
            if !agreement_tapped
                && (is_bilibili_password_form(&boxes) || is_bilibili_sms_form(&boxes))
            {
                if let Some((x, y)) = find_agreement_checkbox(&boxes) {
                    device.tap(x, y).map_err(|e| e.to_string())?;
                    agreement_tapped = true;
                    thread::sleep(Duration::from_millis(500));
                    if let Some((sx, sy)) = find_sdk_submit_button(&boxes) {
                        device.tap(sx, sy).map_err(|e| e.to_string())?;
                    }
                    thread::sleep(Duration::from_millis(1200));
                    continue;
                }
            }
            thread::sleep(Duration::from_millis(1000));
            continue;
        }

        // 5. Advance verified pre-login startup prompts (`从者`/`小贴士`/`游戏提示` + `请点击游戏界面`)
        // before running the battle/result safety classifier, matching `account_switch.rs`.
        if !form_entered && is_startup_prompt(&boxes) {
            title_seen_since = None;
            device.tap(640, 420).map_err(|e| e.to_string())?;
            thread::sleep(Duration::from_millis(350));
            continue;
        }

        // Handle active battles / interrupted-battle dialogs by cold-restarting the app once via
        // the device layer instead of aborting mid-turn or silently tapping "否" (losing AP).
        // Post-battle settlement (`Result` / `FriendRequest` / `Story` / safe dialogs) advances.
        if !form_entered {
            match classify_pre_login_battle_action(&boxes) {
                Some(
                    action @ (PreLoginBattleAction::RestartFromActiveBattle
                    | PreLoginBattleAction::RestartFromInterruptedBattle),
                ) => {
                    let (msg, exhausted_err) = match action {
                        PreLoginBattleAction::RestartFromActiveBattle => (
                            "检测到活跃战斗，正在强退并重开游戏以切换账号…",
                            "battle_restart_limit_exceeded",
                        ),
                        PreLoginBattleAction::RestartFromInterruptedBattle => (
                            "检测到中断战斗恢复弹窗，正在强退并重开游戏以切换账号…",
                            "interrupted_battle_prompt",
                        ),
                        _ => unreachable!(),
                    };
                    if restarts >= MAX_LOGIN_RESTARTS {
                        return Err(exhausted_err.into());
                    }
                    on_event(LoginEvent::Status(msg.into()));
                    device
                        .restart_app(fgo_device::FGO_CN_PACKAGE)
                        .map_err(|e| e.to_string())?;
                    restarts += 1;
                    title_seen_since = None;
                    previous_close = None;
                    last_action_tag = None;
                    last_wait_diag = None;
                    if !timing.restart_settle.is_zero() {
                        thread::sleep(timing.restart_settle);
                    }
                    continue;
                }
                Some(PreLoginBattleAction::DeclineInterruptedBattle((x, y))) => {
                    title_seen_since = None;
                    emit_login_action(
                        &mut last_action_tag,
                        &mut last_wait_diag,
                        &mut on_event,
                        "interrupted_battle_decline".into(),
                        format!("检测到中断战斗恢复确认（不消耗 AP/道具/量子），点击「不进入」({x},{y})…"),
                    );
                    device.tap(x, y).map_err(|e| e.to_string())?;
                    thread::sleep(Duration::from_millis(1200));
                    continue;
                }
                Some(PreLoginBattleAction::AdvanceResult((x, y))) => {
                    title_seen_since = None;
                    emit_login_action(
                        &mut last_action_tag,
                        &mut last_wait_diag,
                        &mut on_event,
                        "result".into(),
                        format!("正在推进战后结算 ({x},{y})…"),
                    );
                    device.tap(x, y).map_err(|e| e.to_string())?;
                    thread::sleep(Duration::from_millis(900));
                    continue;
                }
                Some(PreLoginBattleAction::DeclineFriendRequest((x, y))) => {
                    emit_login_action(
                        &mut last_action_tag,
                        &mut last_wait_diag,
                        &mut on_event,
                        "friend_request".into(),
                        format!("正在跳过好友申请 ({x},{y})…"),
                    );
                    device.tap(x, y).map_err(|e| e.to_string())?;
                    thread::sleep(Duration::from_millis(900));
                    continue;
                }
                Some(PreLoginBattleAction::AdvanceStory((x, y), reason)) => {
                    emit_login_action(
                        &mut last_action_tag,
                        &mut last_wait_diag,
                        &mut on_event,
                        format!("story:{reason}"),
                        format!("正在跳过战后剧情 ({reason}) ({x},{y})…"),
                    );
                    device.tap(x, y).map_err(|e| e.to_string())?;
                    thread::sleep(Duration::from_millis(900));
                    continue;
                }
                Some(PreLoginBattleAction::DismissSafeDialog((x, y), reason)) => {
                    emit_login_action(
                        &mut last_action_tag,
                        &mut last_wait_diag,
                        &mut on_event,
                        format!("dialog:{reason}"),
                        format!("正在处理安全弹窗 ({reason}) ({x},{y})…"),
                    );
                    device.tap(x, y).map_err(|e| e.to_string())?;
                    thread::sleep(Duration::from_millis(900));
                    continue;
                }
                None => {}
            }
        }

        // 6. Execute credential entry strictly when verified on the target SDK form.
        match mode {
            LoginMode::Password => {
                if is_bilibili_sms_form(&boxes) && !is_bilibili_password_form(&boxes) {
                    form_entered = true;
                    if let Some((x, y)) = find_password_login_tab(&boxes) {
                        device.tap(x, y).map_err(|e| e.to_string())?;
                        thread::sleep(Duration::from_millis(800));
                        continue;
                    }
                }
                if is_bilibili_password_form(&boxes) {
                    form_entered = true;
                    if !agreement_tapped {
                        if let Some((x, y)) = find_agreement_checkbox(&boxes) {
                            device.tap(x, y).map_err(|e| e.to_string())?;
                            agreement_tapped = true;
                            thread::sleep(Duration::from_millis(400));
                            continue;
                        }
                    }
                    if !pwd_account_typed {
                        if let Some((x, y)) = find_password_account_field(&boxes) {
                            device.tap(x, y).map_err(|e| e.to_string())?;
                            thread::sleep(Duration::from_millis(350));
                            // Re-verify form surface immediately before typing.
                            let check = capture(device)?;
                            if is_captcha_challenge(&check) || !is_bilibili_password_form(&check) {
                                continue;
                            }
                            let mut input = take_input()?;
                            let EphemeralLoginInput::Password { account, password } = &mut input
                            else {
                                return Err("login_mode_mismatch".into());
                            };
                            device
                                .input_text_ascii(account)
                                .map_err(|_| "account_input_failed".to_string())?;
                            pending_password = Some((
                                zeroize::Zeroizing::new(std::mem::take(password)),
                                Instant::now(),
                            ));
                            drop(input);
                            pwd_account_typed = true;
                            thread::sleep(Duration::from_millis(400));
                            continue;
                        }
                    }
                    if pwd_account_typed && !pwd_secret_typed {
                        if let Some((x, y)) = find_password_secret_field(&boxes) {
                            device.tap(x, y).map_err(|e| e.to_string())?;
                            thread::sleep(Duration::from_millis(350));
                            let check = capture(device)?;
                            if is_captcha_challenge(&check) || !is_bilibili_password_form(&check) {
                                continue;
                            }
                            let (password, _) =
                                pending_password.take().ok_or("login_secret_missing")?;
                            device
                                .input_text_ascii(&password)
                                .map_err(|_| "password_input_failed".to_string())?;
                            drop(password);
                            pwd_secret_typed = true;
                            thread::sleep(Duration::from_millis(500));
                            continue;
                        }
                    }
                    if pwd_account_typed && pwd_secret_typed {
                        if let Some((x, y)) = find_sdk_submit_button(&boxes) {
                            device.tap(x, y).map_err(|e| e.to_string())?;
                            submitted = true;
                            thread::sleep(Duration::from_millis(1600));
                            continue;
                        }
                        // Soft keyboard may cover the submit button; tap safe upper header area.
                        device.tap(640, 145).map_err(|e| e.to_string())?;
                        thread::sleep(Duration::from_millis(600));
                        continue;
                    }
                }
            }
            LoginMode::Sms => {
                if is_bilibili_password_form(&boxes) && !is_bilibili_sms_form(&boxes) {
                    form_entered = true;
                    if let Some((x, y)) = find_sms_login_tab(&boxes) {
                        device.tap(x, y).map_err(|e| e.to_string())?;
                        thread::sleep(Duration::from_millis(800));
                        continue;
                    }
                }
                if is_bilibili_sms_form(&boxes) {
                    form_entered = true;
                    if !agreement_tapped {
                        if let Some((x, y)) = find_agreement_checkbox(&boxes) {
                            device.tap(x, y).map_err(|e| e.to_string())?;
                            agreement_tapped = true;
                            thread::sleep(Duration::from_millis(400));
                            continue;
                        }
                    }
                    if !sms_phone_typed {
                        if let Some((x, y)) = find_sms_phone_field(&boxes) {
                            device.tap(x, y).map_err(|e| e.to_string())?;
                            thread::sleep(Duration::from_millis(350));
                            let check = capture(device)?;
                            if is_captcha_challenge(&check) || !is_bilibili_sms_form(&check) {
                                continue;
                            }
                            let input = take_input()?;
                            let EphemeralLoginInput::Sms { phone } = &input else {
                                return Err("login_mode_mismatch".into());
                            };
                            device
                                .input_text_ascii(phone)
                                .map_err(|_| "phone_input_failed".to_string())?;
                            drop(input);
                            sms_phone_typed = true;
                            thread::sleep(Duration::from_millis(450));
                            continue;
                        }
                    }
                    if sms_phone_typed && !sms_requested {
                        if let Some((x, y)) = find_get_sms_button(&boxes) {
                            device.tap(x, y).map_err(|e| e.to_string())?;
                            sms_requested = true;
                            thread::sleep(Duration::from_millis(1200));
                            continue;
                        }
                        // Newer 2-step Bilibili SDK phone entry advances via `下一步` before
                        // showing `获取验证码` / `请输入验证码`.
                        if !sms_next_tapped {
                            if let Some((x, y)) = find_sms_next_button(&boxes) {
                                device.tap(x, y).map_err(|e| e.to_string())?;
                                sms_next_tapped = true;
                                thread::sleep(Duration::from_millis(1200));
                                continue;
                            }
                        }
                    }
                    if sms_requested && !sms_code_typed {
                        // Wait for user to complete any captcha or submit SMS code on the web page.
                        if !sms_wait_notified
                            && (has_sms_sent_indicator(&boxes) || !is_captcha_challenge(&boxes))
                        {
                            on_event(LoginEvent::WaitingSms);
                            sms_wait_notified = true;
                            sms_wait_since = Some(Instant::now());
                        }
                        if sms_wait_since.is_some_and(|t| {
                            t.elapsed() >= Duration::from_secs(MAX_WAIT_HUMAN_SECS)
                        }) {
                            return Err("sms_code_wait_timeout".into());
                        }
                        if let Some(mut code) = poll_sms() {
                            let Some((x, y)) = find_sms_code_field(&boxes) else {
                                scrub_string(&mut code);
                                return Err("sms_code_field_missing".into());
                            };
                            device.tap(x, y).map_err(|e| {
                                scrub_string(&mut code);
                                e.to_string()
                            })?;
                            thread::sleep(Duration::from_millis(350));
                            let check = capture(device).inspect_err(|_| scrub_string(&mut code))?;
                            if is_captcha_challenge(&check) || !is_bilibili_sms_form(&check) {
                                scrub_string(&mut code);
                                return Err("sms_form_lost_before_typing".into());
                            }
                            let typed = device.input_text_ascii(&code);
                            scrub_string(&mut code);
                            typed.map_err(|_| "sms_code_input_failed".to_string())?;
                            sms_code_typed = true;
                            thread::sleep(Duration::from_millis(500));
                            continue;
                        }
                        thread::sleep(Duration::from_millis(1500));
                        continue;
                    }
                    if sms_code_typed {
                        if let Some((x, y)) = find_sdk_submit_button(&boxes) {
                            device.tap(x, y).map_err(|e| e.to_string())?;
                            submitted = true;
                            thread::sleep(Duration::from_millis(1600));
                            continue;
                        }
                        device.tap(640, 145).map_err(|e| e.to_string())?;
                        thread::sleep(Duration::from_millis(600));
                        continue;
                    }
                }
            }
        }

        // 7. Navigate from wherever FGO is into `登录记录` -> `切换其他账号`.
        if let Some((x, y)) = find_switch_other_account_button(&boxes) {
            title_seen_since = None;
            device.tap(x, y).map_err(|e| e.to_string())?;
            thread::sleep(Duration::from_millis(1000));
            continue;
        }
        if let Some((x, y)) = find_welcome_switch_button(&boxes) {
            title_seen_since = None;
            device.tap(x, y).map_err(|e| e.to_string())?;
            thread::sleep(Duration::from_millis(1100));
            continue;
        }
        if let Some((x, y)) = find_return_title_confirm_yes(&boxes) {
            title_seen_since = None;
            device.tap(x, y).map_err(|e| e.to_string())?;
            thread::sleep(Duration::from_millis(2400));
            continue;
        }
        // Before `submitted == true`, NEVER blindly tap `请点击游戏界面` on the title screen
        // (that logs into the previous cached account and can open an old battle-resume dialog).
        // Skip this branch when a login/CAPTCHA/history modal is already drawn over the title
        // screen so translucent background `清除缓存`/`区服选择` never trigger false restarts.
        if !is_credential_or_captcha_screen(&boxes)
            && !is_login_history_modal(&boxes)
            && is_title_or_tap_prompt(&boxes)
        {
            let since = *title_seen_since.get_or_insert_with(Instant::now);
            if restarts < MAX_LOGIN_RESTARTS && since.elapsed() >= timing.title_wait_before_restart
            {
                on_event(LoginEvent::Status(
                    "标题页未出现账号切换入口，正在强退并重开游戏以触发 SDK 登录…".into(),
                ));
                device
                    .restart_app(fgo_device::FGO_CN_PACKAGE)
                    .map_err(|e| e.to_string())?;
                restarts += 1;
                title_seen_since = None;
                previous_close = None;
                last_action_tag = None;
                last_wait_diag = None;
                if !timing.restart_settle.is_zero() {
                    thread::sleep(timing.restart_settle);
                }
                continue;
            }
            if restarts >= MAX_LOGIN_RESTARTS && since.elapsed() >= timing.title_wait_after_restart
            {
                return Err("account_switch_banner_not_seen".into());
            }
            emit_login_action(
                &mut last_action_tag,
                &mut last_wait_diag,
                &mut on_event,
                "wait:title_switch".into(),
                "停留在标题页等待账号切换横幅或登录窗口（不盲点进入旧账号）…".into(),
            );
            if !timing.title_poll.is_zero() {
                thread::sleep(timing.title_poll);
            }
            continue;
        }
        title_seen_since = None;
        let nav = classify_nav_screen(&boxes);
        if nav == Some(NavScreen::MyRoom) {
            if let Some((x, y)) = find_return_title_button(&boxes) {
                device.tap(x, y).map_err(|e| e.to_string())?;
                thread::sleep(Duration::from_millis(1000));
                continue;
            }
            if myroom_scrolls < 8 {
                myroom_scrolls += 1;
                device
                    .swipe(933, 545, 933, 95, 450)
                    .map_err(|e| e.to_string())?;
                thread::sleep(Duration::from_millis(900));
                continue;
            }
            return Err("return_title_button_not_found".into());
        }
        if let Some(cur) = nav {
            if let Some(plan) = graph.shortest_path(cur, NavScreen::MyRoom) {
                if let Some(first) = plan.first() {
                    let (x, y) = first.action.resolve_tap(&boxes);
                    device.tap(x, y).map_err(|e| e.to_string())?;
                    thread::sleep(Duration::from_millis(1100));
                    continue;
                }
            }
        }
        if !form_entered && !is_credential_or_captcha_screen(&boxes) {
            let preview = summarize_ocr_boxes(&boxes, 6);
            let key = format!("{surface:?}|{preview}");
            let should_emit = match &last_wait_diag {
                Some((prev, at)) => prev != &key || at.elapsed() >= Duration::from_secs(10),
                None => true,
            };
            if should_emit {
                let extra = if preview.is_empty() {
                    String::new()
                } else {
                    format!(" {preview}")
                };
                on_event(LoginEvent::Status(format!(
                    "前置界面暂未匹配，等待中（surface={surface:?}）{extra}"
                )));
                last_wait_diag = Some((key, Instant::now()));
                last_action_tag = None;
            }
        }
        thread::sleep(Duration::from_millis(800));
    }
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
    fn detects_password_and_sms_forms_and_captcha_separately() {
        let pwd_form = vec![
            bx("密码登录", 490.0, 175.0, 610.0, 215.0),
            bx("短信登录", 670.0, 175.0, 790.0, 215.0),
            bx("请输入账号/手机号/邮箱", 450.0, 250.0, 780.0, 290.0),
            bx("请输入密码", 450.0, 325.0, 680.0, 365.0),
            bx("登录", 590.0, 415.0, 690.0, 455.0),
            bx("已阅读并同意用户协议", 470.0, 490.0, 790.0, 520.0),
        ];
        assert!(is_bilibili_password_form(&pwd_form));
        assert!(!is_bilibili_sms_form(&pwd_form));
        assert!(!is_captcha_challenge(&pwd_form));
        assert_eq!(find_password_account_field(&pwd_form), Some((615, 270)));
        assert_eq!(find_password_secret_field(&pwd_form), Some((565, 345)));
        assert_eq!(find_sdk_submit_button(&pwd_form), Some((640, 435)));
        assert_eq!(find_agreement_checkbox(&pwd_form), Some((454, 505)));

        let sms_form = vec![
            bx("短信登录", 670.0, 175.0, 790.0, 215.0),
            bx("请输入手机号", 450.0, 250.0, 680.0, 290.0),
            bx("请输入验证码", 450.0, 325.0, 640.0, 365.0),
            bx("获取验证码", 690.0, 325.0, 820.0, 365.0),
            bx("登录/注册", 570.0, 415.0, 710.0, 455.0),
        ];
        assert!(is_bilibili_sms_form(&sms_form));
        assert!(!is_bilibili_password_form(&sms_form));
        assert_eq!(find_sms_phone_field(&sms_form), Some((565, 270)));
        assert_eq!(find_get_sms_button(&sms_form), Some((755, 345)));
        assert_eq!(find_sms_code_field(&sms_form), Some((545, 345)));
        assert_eq!(find_sdk_submit_button(&sms_form), Some((640, 435)));

        // Captcha must suppress both form flags so automation never clicks or types under a challenge.
        let mut captcha = pwd_form.clone();
        captcha.push(bx("请完成安全验证", 520.0, 160.0, 760.0, 200.0));
        assert!(is_captcha_challenge(&captcha));
        assert!(!is_bilibili_password_form(&captcha));
        assert!(!is_bilibili_sms_form(&captcha));
        assert!(find_agreement_confirm_button(&captcha).is_none());
    }

    #[test]
    fn locates_switch_other_account_and_redacts_debug() {
        let history = vec![
            bx("登录记录", 560.0, 195.0, 720.0, 235.0),
            bx("上次登录", 500.0, 290.0, 620.0, 320.0),
            bx("登录", 590.0, 385.0, 690.0, 425.0),
            bx("切换其他账号", 555.0, 465.0, 725.0, 500.0),
        ];
        assert_eq!(find_switch_other_account_button(&history), Some((640, 483)));

        let pwd = EphemeralLoginInput::Password {
            account: "secret-user".into(),
            password: "secret-password".into(),
        };
        let dbg = format!("{pwd:?}");
        assert!(!dbg.contains("secret-user"));
        assert!(!dbg.contains("secret-password"));
    }

    #[test]
    fn rejects_non_login_surfaces_and_forbidden_terms() {
        let terminal = vec![
            bx("终端", 1170.0, 10.0, 1265.0, 50.0),
            bx("菜单", 1150.0, 635.0, 1225.0, 670.0),
        ];
        assert!(!is_bilibili_password_form(&terminal));
        assert!(!is_bilibili_sms_form(&terminal));
        assert!(find_password_account_field(&terminal).is_none());
        assert!(find_sdk_submit_button(&terminal).is_none());

        let forbidden = vec![
            bx("登录记录", 560.0, 195.0, 720.0, 235.0),
            bx("账号注销", 560.0, 465.0, 720.0, 500.0),
        ];
        assert!(find_switch_other_account_button(&forbidden).is_none());
    }

    #[test]
    fn startup_servant_intro_advances_instead_of_aborting_as_active_battle() {
        struct StartupMock {
            frame: image::RgbImage,
            taps: Vec<(i32, i32)>,
            cancel: std::sync::Arc<AtomicBool>,
        }
        impl DeviceIo for StartupMock {
            fn screenshot(&mut self) -> Result<image::RgbImage, fgo_device::DeviceError> {
                Ok(self.frame.clone())
            }
            fn tap(&mut self, x: i32, y: i32) -> Result<(), fgo_device::DeviceError> {
                self.taps.push((x, y));
                self.cancel.store(false, Ordering::Relaxed);
                Ok(())
            }
            fn swipe(
                &mut self,
                _x0: i32,
                _y0: i32,
                _x1: i32,
                _y1: i32,
                _ms: u32,
            ) -> Result<(), fgo_device::DeviceError> {
                panic!("unexpected swipe");
            }
            fn reconnect(&mut self) -> Result<(), fgo_device::DeviceError> {
                Ok(())
            }
        }

        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/28_startup_servant_intro.png");
        let frame = image::open(&path)
            .unwrap_or_else(|e| panic!("failed to open {}: {e}", path.display()))
            .to_rgb8();
        let keep_running = std::sync::Arc::new(AtomicBool::new(true));
        let mut dev = StartupMock {
            frame,
            taps: Vec::new(),
            cancel: std::sync::Arc::clone(&keep_running),
        };
        let res = login_with_ephemeral_credentials(
            &mut dev,
            LoginMode::Password,
            || panic!("startup prompts must never fetch credentials"),
            &keep_running,
            |_| {},
            || None,
        );
        assert_eq!(res, Err("login_cancelled".into()));
        assert_eq!(dev.taps, vec![(640, 420)]);
    }

    #[test]
    fn post_battle_result_and_friend_request_advance_while_active_battle_aborts() {
        let result_exp = vec![
            bx("战斗结果", 500.0, 55.0, 640.0, 100.0),
            bx("获得经验值", 620.0, 215.0, 760.0, 250.0),
            bx("御主经验", 620.0, 285.0, 720.0, 320.0),
            bx("请点击游戏界面", 490.0, 625.0, 790.0, 665.0),
        ];
        assert_eq!(
            classify_pre_login_battle_action(&result_exp),
            Some(PreLoginBattleAction::AdvanceResult((640, 400)))
        );

        let result_next = vec![
            bx("获得的战利品", 120.0, 35.0, 340.0, 80.0),
            bx("下一步", 1040.0, 620.0, 1180.0, 670.0),
        ];
        assert_eq!(
            classify_pre_login_battle_action(&result_next),
            Some(PreLoginBattleAction::AdvanceResult((1110, 645)))
        );

        let friend_req = vec![
            bx("好友申请", 540.0, 110.0, 740.0, 155.0),
            bx("结束", 280.0, 590.0, 380.0, 640.0),
        ];
        assert_eq!(
            classify_pre_login_battle_action(&friend_req),
            Some(PreLoginBattleAction::DeclineFriendRequest((330, 615)))
        );

        let active_cmd = vec![
            bx("返回", 1100.0, 635.0, 1200.0, 680.0),
            bx("技击", 140.0, 530.0, 230.0, 570.0),
            bx("力击", 360.0, 530.0, 450.0, 570.0),
        ];
        assert_eq!(
            classify_pre_login_battle_action(&active_cmd),
            Some(PreLoginBattleAction::RestartFromActiveBattle)
        );

        let target_modal = vec![
            bx("请选择对象", 540.0, 145.0, 740.0, 185.0),
            bx("战斗菜单", 1140.0, 200.0, 1250.0, 240.0),
            bx("御主技能", 1140.0, 320.0, 1250.0, 360.0),
        ];
        assert_eq!(
            classify_pre_login_battle_action(&target_modal),
            Some(PreLoginBattleAction::RestartFromActiveBattle)
        );

        let interrupted = vec![
            bx("是否继续中断的战斗？", 470.0, 250.0, 810.0, 300.0),
            bx("否", 390.0, 540.0, 470.0, 585.0),
            bx("是", 800.0, 540.0, 880.0, 585.0),
        ];
        assert_eq!(
            classify_pre_login_battle_action(&interrupted),
            Some(PreLoginBattleAction::RestartFromInterruptedBattle)
        );

        let defeat = vec![bx("败北", 560.0, 240.0, 720.0, 310.0)];
        assert_eq!(
            classify_pre_login_battle_action(&defeat),
            Some(PreLoginBattleAction::RestartFromActiveBattle)
        );
    }

    #[test]
    fn active_battle_restarts_once_then_stops_without_looping() {
        struct BattleMock {
            frame: image::RgbImage,
            restarts: Vec<String>,
            taps: Vec<(i32, i32)>,
        }
        impl DeviceIo for BattleMock {
            fn screenshot(&mut self) -> Result<image::RgbImage, fgo_device::DeviceError> {
                Ok(self.frame.clone())
            }
            fn tap(&mut self, x: i32, y: i32) -> Result<(), fgo_device::DeviceError> {
                self.taps.push((x, y));
                Ok(())
            }
            fn swipe(
                &mut self,
                _x0: i32,
                _y0: i32,
                _x1: i32,
                _y1: i32,
                _ms: u32,
            ) -> Result<(), fgo_device::DeviceError> {
                panic!("unexpected swipe");
            }
            fn restart_app(&mut self, package: &str) -> Result<(), fgo_device::DeviceError> {
                self.restarts.push(package.to_string());
                Ok(())
            }
            fn reconnect(&mut self) -> Result<(), fgo_device::DeviceError> {
                Ok(())
            }
        }

        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/10_attack.png");
        let frame = image::open(&path)
            .unwrap_or_else(|e| panic!("failed to open {}: {e}", path.display()))
            .to_rgb8();
        let keep_running = AtomicBool::new(true);
        let mut dev = BattleMock {
            frame,
            restarts: Vec::new(),
            taps: Vec::new(),
        };
        let fast = LoginTiming {
            restart_settle: Duration::ZERO,
            title_wait_before_restart: Duration::ZERO,
            title_wait_after_restart: Duration::ZERO,
            title_poll: Duration::ZERO,
        };
        let res = login_inner(
            &mut dev,
            LoginMode::Password,
            || panic!("active battle must never fetch credentials"),
            &keep_running,
            |_| {},
            || None,
            ocr_image_logical,
            fast,
        );
        assert_eq!(res, Err("battle_restart_limit_exceeded".into()));
        assert_eq!(dev.restarts, vec![fgo_device::FGO_CN_PACKAGE.to_string()]);
        assert!(dev.taps.is_empty());
    }

    #[test]
    fn title_screen_never_blind_taps_and_restarts_once_when_switch_banner_missing() {
        use image::{Rgb, RgbImage};
        struct DummyDev {
            restarts: Vec<String>,
            taps: Vec<(i32, i32)>,
            cancel: Option<std::sync::Arc<AtomicBool>>,
        }
        impl DeviceIo for DummyDev {
            fn screenshot(&mut self) -> Result<RgbImage, fgo_device::DeviceError> {
                Ok(RgbImage::from_pixel(4, 4, Rgb([0, 0, 0])))
            }
            fn tap(&mut self, x: i32, y: i32) -> Result<(), fgo_device::DeviceError> {
                self.taps.push((x, y));
                if let Some(flag) = &self.cancel {
                    flag.store(false, Ordering::Relaxed);
                }
                Ok(())
            }
            fn swipe(
                &mut self,
                _x0: i32,
                _y0: i32,
                _x1: i32,
                _y1: i32,
                _ms: u32,
            ) -> Result<(), fgo_device::DeviceError> {
                panic!("unexpected swipe");
            }
            fn restart_app(&mut self, package: &str) -> Result<(), fgo_device::DeviceError> {
                self.restarts.push(package.to_string());
                Ok(())
            }
            fn reconnect(&mut self) -> Result<(), fgo_device::DeviceError> {
                Ok(())
            }
        }

        let fast = LoginTiming {
            restart_settle: Duration::ZERO,
            title_wait_before_restart: Duration::ZERO,
            title_wait_after_restart: Duration::ZERO,
            title_poll: Duration::ZERO,
        };
        let title_boxes = vec![
            bx("区服选择", 1100.0, 620.0, 1230.0, 665.0),
            bx("请点击游戏界面", 490.0, 610.0, 790.0, 655.0),
        ];

        // 1. Title screen with no welcome banner: never taps (640,420), restarts once, then stops.
        let keep_running = AtomicBool::new(true);
        let mut dev = DummyDev {
            restarts: Vec::new(),
            taps: Vec::new(),
            cancel: None,
        };
        let res = login_inner(
            &mut dev,
            LoginMode::Password,
            || panic!("must not fetch credentials without login form"),
            &keep_running,
            |_| {},
            || None,
            |_| title_boxes.clone(),
            fast,
        );
        assert_eq!(res, Err("account_switch_banner_not_seen".into()));
        assert_eq!(dev.restarts, vec![fgo_device::FGO_CN_PACKAGE.to_string()]);
        assert!(dev.taps.is_empty());

        // 2. Title screen followed by welcome banner: never taps (640,420), taps `切换账号`.
        let welcome_over_title = vec![
            bx("测试用户欢迎回来", 180.0, 28.0, 420.0, 68.0),
            bx("切换账号", 1040.0, 28.0, 1180.0, 68.0),
            bx("区服选择", 1100.0, 620.0, 1230.0, 665.0),
            bx("请点击游戏界面", 490.0, 610.0, 790.0, 655.0),
        ];
        let keep2 = std::sync::Arc::new(AtomicBool::new(true));
        let mut dev2 = DummyDev {
            restarts: Vec::new(),
            taps: Vec::new(),
            cancel: Some(std::sync::Arc::clone(&keep2)),
        };
        let mut call_idx = 0usize;
        let res2 = login_inner(
            &mut dev2,
            LoginMode::Password,
            || panic!("must not fetch credentials before login form"),
            &keep2,
            |_| {},
            || None,
            |_| {
                call_idx += 1;
                if call_idx == 1 {
                    title_boxes.clone()
                } else {
                    welcome_over_title.clone()
                }
            },
            LoginTiming {
                title_wait_before_restart: Duration::from_secs(60),
                ..fast
            },
        );
        assert_eq!(res2, Err("login_cancelled".into()));
        assert!(dev2.restarts.is_empty());
        assert_eq!(dev2.taps, vec![(1110, 48)]);

        // 3. Interrupted battle dialog: never taps 是/否, restarts once, then stops.
        let interrupted = vec![
            bx("是否继续中断的战斗？", 470.0, 250.0, 810.0, 300.0),
            bx("否", 390.0, 540.0, 470.0, 585.0),
            bx("是", 800.0, 540.0, 880.0, 585.0),
        ];
        let keep3 = AtomicBool::new(true);
        let mut dev3 = DummyDev {
            restarts: Vec::new(),
            taps: Vec::new(),
            cancel: None,
        };
        let res3 = login_inner(
            &mut dev3,
            LoginMode::Password,
            || panic!("must not fetch credentials on interrupted battle dialog"),
            &keep3,
            |_| {},
            || None,
            |_| interrupted.clone(),
            fast,
        );
        assert_eq!(res3, Err("interrupted_battle_prompt".into()));
        assert_eq!(dev3.restarts, vec![fgo_device::FGO_CN_PACKAGE.to_string()]);
        assert!(dev3.taps.is_empty());

        // 4. Unrecognized credential modal over translucent title screen must NOT fall into the
        //    title-screen wait or trigger `account_switch_banner_not_seen`.
        let unknown_modal_over_title = vec![
            bx("清除缓存", 140.0, 535.0, 270.0, 575.0),
            bx("区服选择", 1010.0, 535.0, 1140.0, 575.0),
            bx("请输入手机号", 560.0, 260.0, 720.0, 290.0),
            bx("其他登录方式", 560.0, 430.0, 720.0, 460.0),
        ];
        let keep4 = std::sync::Arc::new(AtomicBool::new(true));
        let mut dev4 = DummyDev {
            restarts: Vec::new(),
            taps: Vec::new(),
            cancel: None,
        };
        let mut seen = 0usize;
        let res4 = login_inner(
            &mut dev4,
            LoginMode::Password,
            || panic!("must not fetch credentials on unrecognized modal"),
            &keep4,
            |_| {},
            || None,
            |_| {
                seen += 1;
                if seen >= 2 {
                    keep4.store(false, Ordering::Relaxed);
                }
                unknown_modal_over_title.clone()
            },
            fast,
        );
        assert_eq!(res4, Err("login_cancelled".into()));
        assert!(dev4.restarts.is_empty());
        assert!(dev4.taps.is_empty());
    }

    #[test]
    fn recognizes_real_2step_bilibili_sdk_login_screenshots() {
        let raw_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../artifacts/raw");
        let load = |name: &str| {
            let p = raw_dir.join(name);
            let img = image::open(&p)
                .unwrap_or_else(|e| panic!("failed to open {}: {e}", p.display()))
                .to_rgb8();
            ocr_image_logical(&img)
        };

        // 1. Entry phone screen (`+86 | 请输入手机号 | 下一步 | 账号密码`).
        let phone = load("34_bilibili_login_phone.png");
        assert!(is_bilibili_sms_form(&phone), "phone screen must match sms form: {phone:?}");
        assert!(!is_bilibili_password_form(&phone), "phone screen must not match password form");
        assert!(find_agreement_confirm_button(&phone).is_none());
        assert!(find_sms_phone_field(&phone).is_some(), "phone field missing: {phone:?}");
        assert!(find_sms_next_button(&phone).is_some(), "next button missing: {phone:?}");
        let pwd_btn = find_password_login_tab(&phone).expect("账号密码 icon target missing");
        let chk_btn = find_agreement_checkbox(&phone).expect("agreement checkbox missing");
        // Live emulator verified tapping only the `账号密码` text label (y≈479) is a no-op;
        // the clickable hitbox is the pink circular person icon centered at (640, 435).
        assert!(
            (pwd_btn.0 - 640).abs() <= 15 && (pwd_btn.1 - 435).abs() <= 15,
            "账号密码 icon target off-center: {pwd_btn:?}"
        );
        // Leading `• ` merged into OCR text box must still land on the checkbox circle (~472, 514).
        assert!(
            (464..=485).contains(&chk_btn.0) && (504..=524).contains(&chk_btn.1),
            "agreement checkbox target off-center: {chk_btn:?}"
        );

        // 2. Agreement consent popup (`用户使用协议 / 隐私政策` + `同意并继续`).
        let agree = load("35_bilibili_agreement_modal.png");
        assert!(find_agreement_confirm_button(&agree).is_some(), "agree button missing: {agree:?}");
        assert!(!is_bilibili_sms_form(&agree), "agreement popup must suppress sms form");
        assert!(!is_bilibili_password_form(&agree), "agreement popup must suppress password form");

        // 3. Password form (`账号密码登录 | 请输入账号/邮箱号/手机号 | 请输入密码 | 登录`).
        let pwd = load("36_bilibili_login_password.png");
        assert!(is_bilibili_password_form(&pwd), "password form missing: {pwd:?}");
        assert!(!is_bilibili_sms_form(&pwd), "password form must not match sms form");
        assert!(find_password_account_field(&pwd).is_some(), "account field missing: {pwd:?}");
        assert!(find_password_secret_field(&pwd).is_some(), "password field missing: {pwd:?}");
        assert!(find_sdk_submit_button(&pwd).is_some(), "submit 登录 button missing: {pwd:?}");
    }

    #[test]
    fn recognizes_real_interrupted_battle_confirm_and_declines_safely() {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/37_interrupted_battle_confirm.png");
        let img = image::open(&p)
            .unwrap_or_else(|e| panic!("failed to open {}: {e}", p.display()))
            .to_rgb8();
        let boxes = ocr_image_logical(&img);
        assert!(
            is_interrupted_battle_prompt(&boxes),
            "interrupted battle dialog missing: {boxes:?}"
        );
        // Background title screen (`清除缓存` + `区服选择`) must not hijack as `ocr_dialog_title_enter`.
        assert!(
            classify_ocr_boxes(&boxes, fgo_detect::SCREEN_PRIORITY).is_none(),
            "background title screen must not override interrupted-battle modal"
        );
        let decline = find_interrupted_battle_decline_button(&boxes)
            .expect("safe 不进入 button missing on no-AP-loss modal");
        assert!(
            (380..=500).contains(&decline.0) && (530..=585).contains(&decline.1),
            "unexpected 不进入 button coords: {decline:?}"
        );
        assert_eq!(
            classify_pre_login_battle_action(&boxes),
            Some(PreLoginBattleAction::DeclineInterruptedBattle(decline))
        );
    }

    #[test]
    fn pre_login_advances_story_and_safe_dialogs_while_blocking_credentials() {
        // Real post-battle story cutscene seen on live device (`跳过` + dialogue).
        let story = vec![
            bx("跳过", 1161.0, 26.0, 1220.0, 58.0),
            bx("？？？", 33.0, 506.0, 136.0, 547.0),
            bx("⋯Arrrrrrrrrrrrrrrrr！", 89.0, 584.0, 506.0, 621.0),
        ];
        assert_eq!(
            classify_pre_login_battle_action(&story),
            Some(PreLoginBattleAction::AdvanceStory((1191, 42), "ocr_story_skip"))
        );

        let skip_confirm = vec![
            bx("是否跳过剧情？", 500.0, 260.0, 780.0, 310.0),
            bx("否", 420.0, 535.0, 480.0, 580.0),
            bx("是", 800.0, 535.0, 860.0, 580.0),
        ];
        assert_eq!(
            classify_pre_login_battle_action(&skip_confirm),
            Some(PreLoginBattleAction::DismissSafeDialog((830, 558), "ocr_dialog_skip"))
        );

        let movie_prompt = vec![
            bx("是否播放该影片？", 480.0, 260.0, 800.0, 310.0),
            bx("不收看", 380.0, 540.0, 500.0, 585.0),
            bx("收看", 780.0, 540.0, 880.0, 585.0),
        ];
        assert_eq!(
            classify_pre_login_battle_action(&movie_prompt),
            Some(PreLoginBattleAction::DismissSafeDialog(
                (440, 563),
                "ocr_dialog_skip_movie"
            ))
        );

        let reward = vec![
            bx("通关报酬", 540.0, 180.0, 740.0, 230.0),
            bx("确认", 590.0, 540.0, 690.0, 585.0),
        ];
        assert_eq!(
            classify_pre_login_battle_action(&reward),
            Some(PreLoginBattleAction::DismissSafeDialog(
                (640, 563),
                "ocr_dialog_reward"
            ))
        );

        let repeat = vec![
            bx("是否连续进行同一关卡？", 460.0, 250.0, 820.0, 300.0),
            bx("关闭", 390.0, 540.0, 470.0, 585.0),
            bx("连续出击", 770.0, 540.0, 910.0, 585.0),
        ];
        assert_eq!(
            classify_pre_login_battle_action(&repeat),
            Some(PreLoginBattleAction::DismissSafeDialog(
                (430, 563),
                "ocr_dialog_repeat"
            ))
        );

        // Credential forms and CAPTCHAs must never be touched by pre-login advancement.
        let pwd_with_skip = vec![
            bx("请输入密码", 450.0, 325.0, 680.0, 365.0),
            bx("跳过", 1161.0, 26.0, 1220.0, 58.0),
        ];
        assert_eq!(classify_pre_login_battle_action(&pwd_with_skip), None);

        let captcha_with_skip = vec![
            bx("滑动验证", 520.0, 260.0, 760.0, 310.0),
            bx("跳过", 1161.0, 26.0, 1220.0, 58.0),
        ];
        assert_eq!(classify_pre_login_battle_action(&captcha_with_skip), None);

        // Non-whitelisted generic dialogs (e.g. box full / unknown modal) stay untouched.
        let box_full = vec![
            bx("持有数已达上限", 480.0, 260.0, 800.0, 310.0),
            bx("关闭", 590.0, 540.0, 690.0, 585.0),
        ];
        assert_eq!(classify_pre_login_battle_action(&box_full), None);
    }
}
