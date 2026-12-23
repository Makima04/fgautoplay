use super::{worker::Progress, Live, Result};
use fgo_detect::{Detect, Screen, SCREEN_PRIORITY};
use fgo_device::{resolve_adb_binary, AdbDevice, DeviceError, DeviceIo};
use fgo_scene::{
    account_switch::{is_home_screen, switch_verified_account},
    is_credential_or_captcha_screen, is_login_history_modal,
    loop_runner::{find_chaldea_gate_in_home_ocr, home_scroll_prefers_up_for_chaldea_gate},
    ocr_image_logical,
    ocr_screen::{classify_ocr_boxes_for_mode, find_farm_quest_card_in_ocr},
    ApplePolicy, OcrBox, QuestNavMode, SceneConfig, SceneRunner, SupportConfig,
};
use image::RgbImage;
use std::{path::Path, process::Command, thread, time::Duration};

// The login and battle loops can run for minutes inside a single call. Renew
// on device operations as well as ticks, and latch any failed renewal.
struct Device<'a, 'b> {
    adb: AdbDevice,
    progress: &'a mut Progress<'b>,
    stopped: bool,
    stop_reason: Option<String>,
}

impl Device<'_, '_> {
    fn check(&mut self) -> std::result::Result<(), DeviceError> {
        if let Some(reason) = &self.stop_reason {
            return Err(DeviceError::Connection(reason.clone()));
        }
        if self.stopped || self.progress.heartbeat().is_err() {
            self.stopped = true;
            return Err(DeviceError::Connection("Dispatch lease lost".into()));
        }
        Ok(())
    }
}

impl DeviceIo for Device<'_, '_> {
    fn screenshot(&mut self) -> std::result::Result<RgbImage, DeviceError> {
        self.check()?;
        self.adb.screenshot()
    }
    fn tap(&mut self, x: i32, y: i32) -> std::result::Result<(), DeviceError> {
        self.check()?;
        self.adb.tap(x, y)
    }
    fn swipe(
        &mut self,
        x: i32,
        y: i32,
        x1: i32,
        y1: i32,
        ms: u32,
    ) -> std::result::Result<(), DeviceError> {
        self.check()?;
        self.adb.swipe(x, y, x1, y1, ms)
    }
    fn before_sortie(&mut self, _kind: &str) -> std::result::Result<(), DeviceError> {
        if self.stopped || self.progress.commit_sortie().is_err() {
            self.stopped = true;
            let msg = "Failed to persist sortie checkpoint".to_string();
            self.stop_reason = Some(msg.clone());
            return Err(DeviceError::Connection(msg));
        }
        Ok(())
    }
    fn reconnect(&mut self) -> std::result::Result<(), DeviceError> {
        self.check()?;
        self.adb.reconnect()
    }
}

fn route_button(boxes: &[OcrBox], label: &str) -> Option<(i32, i32)> {
    if label == "迦勒底之门" {
        return find_chaldea_gate_in_home_ocr(boxes);
    }
    let mut matches = boxes.iter().filter(|b| {
        b.text.trim() == label
            && (500.0..=1245.0).contains(&((b.x0 + b.x1) * 0.5))
            && (95.0..=600.0).contains(&b.cy())
    });
    let b = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    Some((((b.x0 + b.x1) * 0.5).round() as i32, b.cy().round() as i32))
}

fn on_page(boxes: &[OcrBox], parent: Option<&String>) -> bool {
    let Some(name) = parent else {
        return is_home_screen(boxes);
    };
    let header: String = boxes
        .iter()
        .filter(|b| (b.x0 + b.x1) * 0.5 >= 760. && b.cy() < 100.)
        .map(|b| b.text.trim())
        .collect();
    header.contains(name)
        || (name == "迦勒底之门" && header.to_ascii_lowercase().contains("chaldea gate"))
}

fn navigate(device: &mut dyn DeviceIo, config: &Live) -> Result<()> {
    use fgo_scene::ocr_screen::verified_farm_card;
    use fgo_scene::{ScrollDecision, ScrollDir, ScrollListConfig, ScrollListOp};
    for level in 0..=config.route.len() {
        let parent = config.route[..level].last();
        let next = config.route.get(level);
        let cfg = if level == 0 {
            ScrollListConfig::home_banner_list()
        } else {
            ScrollListConfig::chaldea_gate()
        };
        let mut scroll = ScrollListOp::new(cfg);
        let mut previous: Option<(i32, i32)> = None;
        let mut misses = 0;
        let mut advanced = false;
        for _ in 0..(cfg.max_total_swipes * 3 + 10) {
            thread::sleep(Duration::from_millis(300));
            let frame = device.screenshot()?;
            let boxes = ocr_image_logical(&frame);
            if is_credential_or_captcha_screen(&boxes) || is_login_history_modal(&boxes) {
                return Err("Login verification needed".into());
            }
            if !on_page(&boxes, parent) {
                previous = None;
                misses = 0;
                continue;
            }
            let target = if let Some(label) = next {
                route_button(&boxes, label)
            } else {
                if !classify_ocr_boxes_for_mode(&boxes, SCREEN_PRIORITY, QuestNavMode::FreeFarm)
                    .is_some_and(|hit| hit.screen == Screen::QuestDetail)
                {
                    continue;
                }
                match config.max_ap {
                    Some(limit) => verified_farm_card(&boxes, &config.quest, limit),
                    None => find_farm_quest_card_in_ocr(&boxes, &config.quest),
                }
            };
            if let Some((x, y)) = target {
                misses = 0;
                if previous.is_some_and(|(px, py)| (px - x).abs() <= 4 && (py - y).abs() <= 4) {
                    if next.is_none() {
                        return Ok(());
                    }
                    device.tap(x, y)?;
                    println!("Opened menu level {}", level + 1);
                    thread::sleep(Duration::from_millis(900));
                    advanced = true;
                    break;
                }
                previous = target;
                continue;
            }
            previous = None;
            misses += 1;
            if misses < 2 {
                continue;
            }
            misses = 0;
            let hint = if next.is_some_and(|s| s == "迦勒底之门") {
                home_scroll_prefers_up_for_chaldea_gate(&boxes).map(|up| {
                    if up {
                        ScrollDir::Up
                    } else {
                        ScrollDir::Down
                    }
                })
            } else {
                None
            };
            match scroll.next_action(&frame, &boxes, hint, ScrollDir::Down) {
                ScrollDecision::Swipe {
                    from,
                    to,
                    duration_ms,
                    step,
                    ..
                } => {
                    device.swipe(from.0, from.1, to.0, to.1, duration_ms)?;
                    println!("Scanning level {level}, scroll {step}");
                    thread::sleep(Duration::from_millis(550));
                }
                ScrollDecision::Exhausted { .. } => break,
            }
        }
        if !advanced {
            return Err(format!("No verified target at menu level {level}").into());
        }
    }
    Err("Missing quest list".into())
}

fn scene(quest: &str, runs: u32) -> Result<SceneConfig> {
    if !(1..=3).contains(&runs) || quest.trim().is_empty() {
        return Err("Expected a named quest and 1–3 runs".into());
    }
    Ok(SceneConfig {
        nav_mode: QuestNavMode::FreeFarm,
        repeat_quest: true,
        farm_max_runs: runs,
        farm_quest_keyword: quest.to_owned(),
        apple_policy: ApplePolicy::Stop,
        refill_limit: Some(0),
        auto_switch_mystic_code: false,
        ..SceneConfig::default()
    })
}

// Do not capture frames or forward input while the owner is signing in.
fn wait_for_owner(device: &mut Device<'_, '_>) -> Result<()> {
    let (tx, rx) = std::sync::mpsc::channel();
    println!("Waiting for owner login. Verify the account at Terminal, then type READY here.");
    thread::spawn(move || {
        let mut line = String::new();
        let confirmed = std::io::stdin().read_line(&mut line).is_ok() && line.trim() == "READY";
        let _ = tx.send(confirmed);
    });
    loop {
        device.check()?;
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(true) => break,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            _ => return Err("Owner login not confirmed".into()),
        }
    }
    let boxes = ocr_image_logical(&device.screenshot()?);
    if !is_home_screen(&boxes)
        || is_credential_or_captcha_screen(&boxes)
        || is_login_history_modal(&boxes)
    {
        return Err("Terminal not confirmed after owner login".into());
    }
    Ok(())
}

fn terms_button(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    let text: String = boxes.iter().map(|b| b.text.trim()).collect();
    if ![
        "用户协议与隐私政策",
        "儿童隐私保护政策",
        "第三方合作目录",
        "个人信息",
    ]
    .iter()
    .all(|word| text.contains(word))
        || is_credential_or_captcha_screen(boxes)
    {
        return None;
    }
    let unique = |label: &str, x0: f64, x1: f64, y0: f64, y1: f64| {
        let mut found = boxes.iter().filter(|b| b.text.trim() == label);
        let b = found.next()?;
        let x = (b.x0 + b.x1) / 2.;
        (found.next().is_none() && (x0..=x1).contains(&x) && (y0..=y1).contains(&b.cy()))
            .then_some((x.round() as i32, b.cy().round() as i32))
    };
    unique("用户协议与隐私政策", 480., 800., 160., 260.)?;
    unique("拒绝", 480., 640., 450., 555.)?;
    unique("同意", 650., 800., 450., 555.)
}

pub fn accept_current_terms(config: &Live) -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let adb = resolve_adb_binary(Some(&root));
    let mut device = AdbDevice::new(&config.serial, Some(&root));
    device.connect()?;
    let mut last = None;
    for _ in 0..2 {
        let frame = device.screenshot()?;
        let button = terms_button(&ocr_image_logical(&frame))
            .ok_or("Current terms dialog not recognized")?;
        if last.is_some_and(|prev| prev != button) {
            return Err("Dialog moved".into());
        }
        last = Some(button);
    }
    let focus = Command::new(adb)
        .args([
            "-s",
            &config.serial,
            "shell",
            "dumpsys",
            "window",
            "displays",
        ])
        .output()?;
    if !focus.status.success()
        || !String::from_utf8_lossy(&focus.stdout)
            .lines()
            .any(|line| line.contains("mCurrentFocus=") && line.contains(" com.bilibili.fatego/"))
    {
        return Err("Game is not in foreground".into());
    }
    let (x, y) = last.ok_or("Missing button")?;
    device.tap(x, y)?;
    println!("Tapped the approved terms dialog once");
    Ok(())
}

fn other_login_button(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    if !is_login_history_modal(boxes) {
        return None;
    }
    let mut targets = boxes.iter().filter(|b| {
        b.text.trim() == "切换其他账号"
            && (430.0..=830.0).contains(&((b.x0 + b.x1) * 0.5))
            && (415.0..=585.0).contains(&b.cy())
    });
    let b = targets.next()?;
    targets
        .next()
        .is_none()
        .then_some((((b.x0 + b.x1) * 0.5).round() as i32, b.cy().round() as i32))
}

// At a fresh launch, intercept the transient Bilibili banner before entering
// an unrelated saved account. Never select a row or submit credentials here.
pub fn open_login(config: &Live) -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let adb = resolve_adb_binary(Some(&root));
    let mut device = AdbDevice::new(&config.serial, Some(&root));
    device.connect()?;
    launch_fgo(&adb, &config.serial)?;
    let mut tapped_loading = false;
    let mut switched = false;
    for _ in 0..110 {
        let frame = device.screenshot()?;
        let boxes = ocr_image_logical(&frame);
        if is_credential_or_captcha_screen(&boxes) {
            println!("Official sign-in screen ready");
            return Ok(());
        }
        if is_login_history_modal(&boxes) {
            if let Some((x, y)) = other_login_button(&boxes) {
                device.tap(x, y)?;
                println!("Requested other sign-in methods");
                return Ok(());
            }
        } else if !switched {
            if let Some((x, y)) = fgo_scene::find_welcome_switch_button(&boxes) {
                device.tap(x, y)?;
                switched = true;
                println!("Opening account history");
            } else if !tapped_loading && fgo_scene::account_switch::is_startup_prompt(&boxes) {
                device.tap(640, 420)?;
                tapped_loading = true;
                println!("Advanced loading prompt");
            }
        }
        thread::sleep(Duration::from_millis(200));
    }
    Err("No verified sign-in method found".into())
}

const PACKAGE: &str = "com.bilibili.fatego";

fn launcher(output: &str) -> Result<&str> {
    let mut found = output.lines().map(str::trim).filter(|line| {
        line.split_once('/').is_some_and(|(package, activity)| {
            package == PACKAGE
                && !activity.is_empty()
                && activity
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_'))
        })
    });
    let name = found.next().ok_or("FGO launcher unavailable")?;
    if found.next().is_some() {
        return Err("Multiple FGO launchers".into());
    }
    Ok(name)
}

fn launch_fgo(adb: &Path, serial: &str) -> Result<()> {
    let shell = |args: &[&str]| -> Result<String> {
        let out = Command::new(adb)
            .args(["-s", serial, "shell"])
            .args(args)
            .output()?;
        if !out.status.success()
            || [&out.stdout, &out.stderr]
                .iter()
                .any(|s| String::from_utf8_lossy(s).contains("Error:"))
        {
            return Err("Android failed to resolve or start FGO".into());
        }
        Ok(String::from_utf8(out.stdout)?)
    };
    let intent = [
        "-a",
        "android.intent.action.MAIN",
        "-c",
        "android.intent.category.LAUNCHER",
    ];
    let resolved = shell(
        &[
            &["cmd", "package", "resolve-activity", "--brief"][..],
            &intent,
            &["-p", PACKAGE],
        ]
        .concat(),
    )?;
    let component = launcher(&resolved)?;
    let result = shell(
        &[
            &["am", "start", "-W", "-n", component][..],
            &intent,
            &["-f", "0x10200000"],
        ]
        .concat(),
    )?;
    if !result.lines().any(|s| s.trim() == "Status: ok") {
        return Err("Android did not confirm launch".into());
    }
    for _ in 0..15 {
        let windows = shell(&["dumpsys", "window", "displays"])?;
        if windows
            .lines()
            .any(|l| l.contains("mCurrentFocus=") && l.contains(" com.bilibili.fatego/"))
        {
            return Ok(());
        }
        thread::sleep(Duration::from_secs(1));
    }
    Err("FGO did not enter foreground".into())
}

pub fn farm(config: &Live, progress: &mut Progress<'_>) -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let assets = root.join("assets/cn");
    let base_done = progress.done;
    let remaining = progress.job.runs.saturating_sub(base_done);
    let scene = scene(&config.quest, remaining)?;
    let interval = Duration::from_millis(scene.interval_ms);
    let detect = Detect::from_dir(&assets);
    if detect.template_count() == 0 {
        return Err("Missing assets/cn".into());
    }
    let mut runner = SceneRunner::new(
        detect,
        scene,
        SupportConfig::load(&root.join("config/support.json")),
    )
    .with_ce_templates_dir(&assets.join("ce"))
    .with_static_quests_dir(&root.join("data/quests/daily"))
    .with_unattended_farm(config.max_ap);
    let mut device = Device {
        adb: AdbDevice::new(&config.serial, Some(&root)),
        progress,
        stopped: false,
        stop_reason: None,
    };
    let adb = resolve_adb_binary(Some(&root));
    device.progress.set_phase("boot")?;
    if let Some(id) = &config.instance {
        super::bluestacks::ensure(id, &config.serial, &adb, device.progress)?;
    }
    device.adb.connect()?;
    device.check()?;
    launch_fgo(&adb, &config.serial)?;
    println!("FGO launched");
    device.progress.set_phase("login")?;
    if config.manual_login {
        wait_for_owner(&mut device)?;
    } else {
        let login = switch_verified_account(&mut device, &config.account)
            .map_err(|e| format!("login_verify_failed: {}", e.replace(&config.account, "<account>")))?;
        if login.switched_in_game {
            println!("Verified account from login history");
        } else {
            println!("Verified restored account from SDK welcome banner");
        }
    }
    println!("Terminal verified");
    device.progress.set_phase("navigate")?;
    navigate(&mut device, config)?;
    println!("Quest list verified");
    loop {
        let (tick, _) = runner.tick(&mut device);
        if tick.act != "wait" || tick.stop.is_some() {
            println!("{} {:?} {}", tick.n, tick.screen, tick.act);
        }
        device.check()?;
        device.progress.advance(base_done + tick.quests_completed)?;
        if let Some(reason) = tick.stop {
            if reason == "farm_runs_completed" && device.progress.done == device.progress.job.runs {
                return Ok(());
            }
            return Err(format!("Farm stopped: {reason}").into());
        }
        thread::sleep(interval);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terms_require_full_context_and_unique_positive_action() {
        let b = |s: &str, x, y| OcrBox {
            text: s.into(),
            score: 1.,
            x0: x,
            x1: x,
            y0: y,
            y1: y,
        };
        let mut boxes = vec![
            b("用户协议与隐私政策", 640., 210.),
            b("个人信息 儿童隐私保护政策 第三方合作目录", 500., 330.),
            b("同意", 711., 505.),
        ];
        assert_eq!(terms_button(&boxes), None);
        boxes.push(b("拒绝", 555., 505.));
        assert_eq!(terms_button(&boxes), Some((711, 505)));
        boxes.push(b("验证码", 555., 305.));
        assert_eq!(terms_button(&boxes), None);
        boxes.pop();
        boxes.push(b("同意", 720., 500.));
        assert_eq!(terms_button(&boxes), None);
    }

    #[test]
    fn switch_method_requires_login_history_and_never_targets_an_account() {
        let label = |text: &str, y| OcrBox {
            text: text.into(),
            score: 1.,
            x0: 550.,
            x1: 730.,
            y0: y,
            y1: y,
        };
        let mut boxes = vec![label("切换其他账号", 480.)];
        assert_eq!(other_login_button(&boxes), None);
        boxes.push(label("登录记录", 210.));
        boxes.push(label("登录", 396.));
        assert_eq!(other_login_button(&boxes), Some((640, 480)));
        boxes.push(label("切换其他账号", 510.));
        assert_eq!(other_login_button(&boxes), None);
        boxes.pop();
        boxes.push(label("短信登录", 380.));
        assert_eq!(other_login_button(&boxes), None);
    }

    #[test]
    fn resolves_only_an_unambiguous_fgo_launcher() {
        let valid = "com.bilibili.fatego/.EmptyClass";
        assert_eq!(launcher(&format!("priority=0\n{valid}\n")).unwrap(), valid);
        for line in [
            "other/.EmptyClass",
            "com.bilibili.fatego/.A;cmd",
            "No activity found",
        ] {
            assert!(launcher(line).is_err());
        }
        assert!(launcher(&format!("{valid}\n{valid}")).is_err());
    }

    #[test]
    fn bounded_runs_without_refills() {
        for invalid in [0, 4, u32::MAX] {
            assert!(scene("测试", invalid).is_err());
        }
        assert!(scene("", 1).is_err());
        let cfg = scene("测试", 3).unwrap();
        assert_eq!(cfg.farm_max_runs, 3);
        assert_eq!(cfg.apple_policy, ApplePolicy::Stop);
        assert_eq!(cfg.refill_limit, Some(0));
        assert_eq!(cfg.nav_mode, QuestNavMode::FreeFarm);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn gate_route_from_real_home_frame() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/chaldea_gate/02_home_gate_visible.png");
        let boxes = ocr_image_logical(&image::open(path).unwrap().to_rgb8());
        assert!(route_button(&boxes, "迦勒底之门").is_some());
        assert!(route_button(&boxes, "不存在的活动").is_none());
    }

    #[test]
    fn routing_rejects_a_menu_label_as_the_page_title() {
        let mut banner = OcrBox {
            text: "每日任务".into(),
            score: 1.0,
            x0: 830.,
            x1: 1020.,
            y0: 300.,
            y1: 325.,
        };
        let parent = String::from("每日任务");
        assert!(!on_page(std::slice::from_ref(&banner), Some(&parent)));
        assert!(route_button(std::slice::from_ref(&banner), &parent).is_some());
        banner.y0 = 16.;
        banner.y1 = 62.;
        assert!(on_page(std::slice::from_ref(&banner), Some(&parent)));
        assert!(route_button(std::slice::from_ref(&banner), &parent).is_none());
    }

    #[test]
    fn only_unique_visible_route_buttons() {
        let b = OcrBox {
            text: "每日任务".into(),
            score: 1.,
            x0: 620.,
            x1: 780.,
            y0: 160.,
            y1: 200.,
        };
        assert_eq!(
            route_button(std::slice::from_ref(&b), "每日任务"),
            Some((700, 180))
        );
        assert_eq!(route_button(std::slice::from_ref(&b), "每日"), None);
        assert_eq!(route_button(&[b.clone(), b], "每日任务"), None);
    }
}
