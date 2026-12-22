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
    let hd = image::imageops::resize(
        &farm.frame,
        1920,
        1080,
        image::imageops::FilterType::CatmullRom,
    );
    let logical = fgo_device::Viewport::from_frame(1920, 1080).normalize(&hd);
    let (stage, detail) = crate::ocr_screen::read_duel_stage(&logical, &ocr_image_logical(&hd));
    assert_eq!(stage, Some(7), "{detail}");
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
