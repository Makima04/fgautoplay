use super::*;
use crate::ocr_screen::classify_ocr_boxes_in_state;

fn label(text: &str, x: f64, y: f64) -> OcrBox {
    OcrBox {
        text: text.into(),
        x0: x - 32.,
        x1: x + 32.,
        y0: y - 12.,
        y1: y + 12.,
        score: 0.99,
    }
}

fn list() -> Vec<OcrBox> {
    vec![
        label("返回", 75., 43.),
        label("冠位戴冠战", 1100., 44.),
        label("Duel", 1150., 75.),
        label("上次执行", 680., 181.),
        label("AP40", 815., 260.),
    ]
}

fn notice(body: &str) -> Vec<OcrBox> {
    let mut boxes = list();
    boxes.push(label(body, 640., 326.));
    boxes.push(label("关闭", 640., 564.));
    boxes
}

struct Farm {
    runner: SceneRunner,
    dev: FakeDevice,
    frame: RgbImage,
}

impl Farm {
    fn start() -> Self {
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig {
                nav_mode: QuestNavMode::FreeFarm,
                farm_max_runs: 5,
                dry_run: false,
                ..Default::default()
            },
            SupportConfig::default(),
        );
        runner.quests_completed = 3;
        let mut farm = Self {
            runner,
            dev: FakeDevice::new(vec![]),
            frame: RgbImage::new(1280, 720),
        };
        farm.step(&list(), "wait", None);
        farm.step(&list(), "decide", None);
        assert_eq!(farm.dev.taps, [(720, 221)]);
        farm
    }

    fn step(&mut self, boxes: &[OcrBox], expected: &str, stop: Option<&str>) -> String {
        let r = &mut self.runner;
        let hit = classify_ocr_boxes_in_state(
            boxes,
            r.state.allowed_screens(),
            r.config.nav_mode,
            r.state,
        );
        let (screen, tap, reason) = hit.map_or((Screen::Unknown, None, None), |hit| {
            (hit.screen, hit.tap, Some(hit.reason))
        });
        r.record_screen(screen);
        r.state = r.state.on_screen(screen);
        let (act, _, stopped, detail) = r
            .apply(screen, &self.frame, boxes, tap, reason, &mut self.dev)
            .unwrap();
        assert_eq!(act, expected, "{screen:?} {detail}");
        assert_eq!(stopped.as_deref(), stop, "{detail}");
        assert_eq!(r.quests_completed, 3);
        detail
    }

    fn settle(&mut self) {
        self.step(&list(), "wait", None);
        for _ in 0..TAP_COOLDOWN {
            self.step(&list(), "wait", None);
        }
    }
}

#[test]
fn farm_selection_t1524_closes_once_and_keeps_repeated_notice_on_screen() {
    for body in ["", "此关卡暂时无法挑战"] {
        let mut farm = Farm::start();
        let boxes = notice(body);
        let detail = farm.step(&boxes, "confirm", None);
        assert!(detail.contains(if body.is_empty() { "未知" } else { body }));
        assert!(!detail.contains("AP40") && !detail.contains("冠位戴冠战"));
        farm.step(&boxes, "wait", None);
        farm.step(&[], "wait", None);
        farm.step(&boxes, "wait", None);
        farm.settle();
        assert_eq!(farm.dev.taps, [(720, 221), (640, 564)]);
        farm.step(&list(), "decide", None);
        farm.step(&boxes, "farm_notice_blocked", Some("farm_notice_blocked"));
        assert_eq!(farm.dev.taps, [(720, 221), (640, 564), (640, 221)]);
        assert!(farm.dev.swipes.is_empty());
    }
}

#[test]
fn farm_selection_stale_notice_times_out_without_retapping() {
    let mut farm = Farm::start();
    let boxes = notice("条件不足");
    farm.step(&boxes, "confirm", None);
    for _ in 1..DIALOG_STUCK_LIMIT {
        farm.step(&boxes, "wait", None);
    }
    farm.step(&boxes, "farm_selection_stuck", Some("farm_selection_stuck"));
    assert_eq!(farm.dev.taps.len(), 2);
}

#[test]
fn farm_selection_rechecks_row_after_notice_and_resets_on_support() {
    let mut farm = Farm::start();
    farm.step(&notice("提示"), "confirm", None);
    farm.settle();
    let mut moved = list();
    moved[3] = label("上次执行", 680., 367.);
    farm.step(&moved, "farm_target_changed", Some("farm_target_changed"));
    assert_eq!(farm.dev.taps.len(), 2);

    let mut farm = Farm::start();
    farm.step(&notice("提示"), "confirm", None);
    farm.settle();
    farm.step(&list(), "decide", None);
    farm.runner.remember(Screen::Support);
    assert!(farm.runner.farm_selection.is_none());
    assert_eq!(farm.runner.quest_tap_attempts, 0);
    assert_eq!(farm.runner.quest_cool, 0);
    farm.runner.record_screen(Screen::Support);
    farm.step(&list(), "wait", None);
    farm.step(&list(), "decide", None);
    farm.step(&notice("提示"), "confirm", None);
}

#[test]
fn farm_selection_no_feedback_preserves_four_attempt_budget() {
    let mut farm = Farm::start();
    for n in 1..=4 {
        for _ in 0..TAP_COOLDOWN {
            farm.step(&list(), "wait", None);
        }
        if n < 4 {
            farm.step(&list(), "decide", None);
        } else {
            farm.step(&list(), "quest_stuck", Some("quest_stuck"));
        }
    }
    assert_eq!(farm.dev.taps.len(), 4);
}

#[cfg(target_os = "macos")]
#[test]
fn farm_selection_real_duel_list_and_challenge_use_difficulty_check() {
    let mut farm = Farm::start();
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../artifacts/raw/grand_duel");
    let read = |name: &str| image::open(dir.join(name)).unwrap().to_rgb8();
    let list = ocr_image_logical(&read("archer_vii_list.png"));
    let hit =
        classify_ocr_boxes_for_mode(&list, fgo_detect::SCREEN_PRIORITY, QuestNavMode::FreeFarm)
            .unwrap();
    assert_eq!(hit.screen, Screen::QuestDetail);
    farm.frame = read("archer_vii_confirm.png");
    let boxes = ocr_image_logical(&farm.frame);
    assert!(duel_challenge(&boxes), "{boxes:?}");
    for expected in [5, 6] {
        farm.runner.confirmed_duel_stage = Some(expected);
        let detail = farm.step(&boxes, "duel_mismatch", Some("duel_mismatch"));
        assert!(detail.contains("VII"), "{detail}");
        assert_eq!(farm.dev.taps.len(), 1);
    }
    farm.runner.confirmed_duel_stage = Some(7);
    farm.step(&boxes, "confirm", None);
    assert_eq!(farm.runner.confirmed_field.unwrap().class_id, 2);
    let hd = image::imageops::resize(
        &farm.frame,
        1920,
        1080,
        image::imageops::FilterType::CatmullRom,
    );
    let logical = fgo_device::Viewport::from_frame(1920, 1080).normalize(&hd);
    let (stage, detail) = crate::ocr_screen::read_duel_stage(&logical, &ocr_image_logical(&hd));
    assert_eq!(stage, Some(7), "{detail}");
    // Unmodified live 1920x1080 full-brightness capture (max_white=252 vs dimmed 203).
    let live_hd = read("archer_vii_confirm_live.png");
    assert_eq!(live_hd.dimensions(), (1920, 1080));
    let live_logical = fgo_device::Viewport::from_frame(1920, 1080).normalize(&live_hd);
    let live_boxes = ocr_image_logical(&live_hd);
    let (live_stage, live_detail) = crate::ocr_screen::read_duel_stage(&live_logical, &live_boxes);
    assert_eq!(live_stage, Some(7), "{live_detail}");
    assert!(
        crate::cn_field::by_title(&live_detail).is_some_and(|f| f.bonus.class_id == 2),
        "{live_detail}"
    );
    // Dimmed variant must remain invariant under adaptive contrast normalization.
    let mut live_dim = live_logical.clone();
    for p in live_dim.pixels_mut() {
        p.0 = p.0.map(|c| (c as f32 * 0.65) as u8);
    }
    let (dim_stage, dim_detail) = crate::ocr_screen::read_duel_stage(&live_dim, &live_boxes);
    assert_eq!(dim_stage, Some(7), "{dim_detail}");
    assert_eq!(farm.dev.taps.len(), 2);
    assert!(farm.dev.taps[1].0 > 660);
}

#[test]
fn farm_selection_does_not_intercept_ap_or_full_inventory() {
    let mut farm = Farm::start();
    farm.runner.config.refill_limit = Some(0);
    farm.step(
        &[label("行动力回复", 640., 125.)],
        "ap_limit",
        Some("ap_limit"),
    );
    assert_eq!(farm.dev.taps.len(), 1);
    let mut farm = Farm::start();
    farm.step(&notice("从者持有数已达上限"), "box_full", Some("box_full"));
    assert_eq!(farm.dev.taps.len(), 1);
}

#[test]
fn farm_selection_unknown_and_loading_do_not_erase_retry_budget() {
    let mut farm = Farm::start();
    farm.step(&[], "wait", None);
    farm.runner.remember(Screen::Loading);
    assert_eq!(farm.runner.quest_cool, TAP_COOLDOWN);
    farm.settle();
    assert_eq!(farm.dev.taps.len(), 1);
    farm.step(&list(), "decide", None);
    assert_eq!(farm.runner.quest_tap_attempts, 2);
}

#[test]
fn farm_selection_new_task_discards_prior_notice() {
    let mut farm = Farm::start();
    farm.step(&notice("提示"), "confirm", None);
    farm.runner.reset_quest_counter();
    assert!(farm.runner.farm_selection.is_none());
    assert_eq!(farm.runner.quest_tap_attempts, 0);
    assert_eq!(farm.runner.quest_cool, 0);
    assert_eq!(farm.runner.quests_completed, 0);
}

#[test]
fn farm_selection_distinct_notices_are_not_repeats() {
    let mut farm = Farm::start();
    farm.step(&notice("首次提示"), "confirm", None);
    farm.settle();
    farm.step(&list(), "decide", None);
    farm.step(&notice("另一条提示"), "confirm", None);
    farm.settle();
    farm.step(&list(), "decide", None);
    farm.step(
        &notice("首 次 提 示"),
        "farm_notice_blocked",
        Some("farm_notice_blocked"),
    );
    assert_eq!(farm.dev.taps.len(), 5);
}

fn live_decision(f: &mut Farm, completed: u32, repeat: bool, stop: bool, total: u32) {
    f.runner.quests_completed = completed;
    f.runner.quest_cool = 0;
    f.runner.farm_selection = None;
    f.runner.streak = 2;
    let (screen, boxes, reason) = if repeat {
        f.runner.state = FlowState::PostBattle(PostBattlePhase::RepeatOrExit);
        (Screen::Dialog, vec![label("连续出击", 850., 560.)], Some("ocr_dialog_repeat"))
    } else {
        (Screen::QuestDetail, list(), None)
    };
    let (act, tap, stopped, detail) = f.runner.apply(
        screen, &f.frame, &boxes, Some((720, 221)), reason, &mut f.dev,
    ).unwrap();
    assert_eq!(stopped.as_deref(), stop.then_some("farm_runs_completed"), "{act} {detail}");
    if stop {
        assert!(if repeat { tap.unwrap().0 < 640 } else { tap.is_none() });
    } else {
        assert_eq!(act, if repeat { "repeat_quest" } else { "decide" }, "{detail}");
    }
    assert!(detail.contains(&format!("{completed}/{total}")), "{detail}");
}

#[test]
fn live_farm_extend() {
    for repeat in [true, false] {
        let mut f = Farm::start();
        let target = Arc::new(AtomicU32::new(5));
        f.runner = f.runner.with_live_farm_runs(Some(target.clone()));
        target.store(10, Ordering::Relaxed);
        live_decision(&mut f, 5, repeat, false, 10);
        live_decision(&mut f, 10, repeat, true, 10);
    }
}

#[test]
fn live_farm_reduce() {
    for repeat in [true, false] {
        let mut f = Farm::start();
        let target = Arc::new(AtomicU32::new(10));
        f.runner = f.runner.with_live_farm_runs(Some(target.clone()));
        live_decision(&mut f, 7, repeat, false, 10);
        target.store(5, Ordering::Relaxed);
        live_decision(&mut f, 8, repeat, true, 5);
        assert_eq!(f.runner.quests_completed, 8);
    }
}

#[test]
fn live_farm_session() {
    let mut f = Farm::start();
    let old = Arc::new(AtomicU32::new(5));
    f.runner = f.runner.with_live_farm_runs(Some(old.clone()));
    for n in [6, 5, 10, 0] {
        old.store(n, Ordering::Relaxed);
        assert_eq!(f.runner.farm_target(), n);
    }
    live_decision(&mut f, 7, true, false, 0);
    old.store(5, Ordering::Relaxed);
    live_decision(&mut f, 7, true, true, 5);

    let mut next = Farm::start();
    assert_eq!(next.runner.farm_target(), 5);
    next.runner = next.runner.with_live_farm_runs(Some(Arc::new(AtomicU32::new(11))));
    old.store(1, Ordering::Relaxed);
    live_decision(&mut next, 7, true, false, 11);
}

#[test]
fn unattended_farm_stops_before_login_navigation_or_extra_battles() {
    let mut f = Farm::start();
    f.runner = f.runner.with_unattended_farm(None);
    for (screen, boxes, expected) in [
        (Screen::Unknown, vec![label("请输入验证码", 640., 300.)], "farm_route_lost"),
        (Screen::Home, vec![], "farm_route_lost"),
        (Screen::Formation, vec![], "farm_unexpected_restart"),
    ] {
        f.runner.quests_completed = 5;
        let (_, tap, stop, _) = f.runner
            .apply(screen, &f.frame, &boxes, None, None, &mut f.dev)
            .unwrap();
        assert_eq!(stop.as_deref(), Some(expected));
        assert!(tap.is_none());
    }
    assert_eq!(f.dev.taps, [(720, 221)]);
}

#[test]
fn before_sortie_fence_aborts_repeat_and_start_quest_taps() {
    struct FenceDevice {
        taps: Vec<(i32, i32)>,
        fenced: Vec<&'static str>,
        block: bool,
    }
    impl DeviceIo for FenceDevice {
        fn screenshot(&mut self) -> Result<RgbImage, fgo_device::DeviceError> {
            Ok(RgbImage::new(1280, 720))
        }
        fn tap(&mut self, x: i32, y: i32) -> Result<(), fgo_device::DeviceError> {
            self.taps.push((x, y));
            Ok(())
        }
        fn swipe(&mut self, _: i32, _: i32, _: i32, _: i32, _: u32) -> Result<(), fgo_device::DeviceError> {
            Ok(())
        }
        fn before_sortie(&mut self, kind: &str) -> Result<(), fgo_device::DeviceError> {
            self.fenced.push(if kind == "repeat_quest" {
                "repeat_quest"
            } else {
                "start_quest"
            });
            if self.block {
                Err(fgo_device::DeviceError::Connection("fence_failed".into()))
            } else {
                Ok(())
            }
        }
        fn reconnect(&mut self) -> Result<(), fgo_device::DeviceError> {
            Ok(())
        }
    }

    // 1. Repeat quest prompt (`连续出击`) must never tap when fence fails.
    let mut f = Farm::start();
    f.runner.quests_completed = 1;
    let repeat_boxes = vec![
        label("连续出击", 852., 560.),
        label("关闭", 428., 560.),
    ];
    let mut dev = FenceDevice {
        taps: Vec::new(),
        fenced: Vec::new(),
        block: true,
    };
    let res = f
        .runner
        .apply(
            Screen::Dialog,
            &f.frame,
            &repeat_boxes,
            Some((852, 560)),
            Some("ocr_dialog_repeat"),
            &mut dev,
        );
    assert!(res.is_err());
    assert_eq!(dev.fenced, ["repeat_quest"]);
    assert!(dev.taps.is_empty());

    // 2. Formation `start_quest` must never tap when fence fails.
    let formation_boxes = vec![label("开始任务", 1165., 660.)];
    dev.fenced.clear();
    let res = f.runner.apply(
        Screen::Formation,
        &f.frame,
        &formation_boxes,
        Some((1165, 660)),
        None,
        &mut dev,
    );
    assert!(res.is_err());
    assert_eq!(dev.fenced, ["start_quest"]);
    assert!(dev.taps.is_empty());
}
