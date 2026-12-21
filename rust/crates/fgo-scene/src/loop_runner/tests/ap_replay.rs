use super::*;

fn row(text: &str, y: f64) -> OcrBox {
    OcrBox {
        text: text.into(),
        x0: 450.,
        x1: 576.,
        y0: y - 15.,
        y1: y + 15.,
        score: 0.99,
    }
}

struct Replay {
    runner: SceneRunner,
    device: FakeDevice,
    frame: RgbImage,
}

impl Replay {
    // Replay classified frames through the production screen counter and action dispatcher.
    fn step(&mut self, screen: Screen, boxes: &[OcrBox]) -> (Option<String>, String) {
        self.runner.record_screen(screen);
        self.runner.state = self.runner.state.on_screen(screen);
        let (_, _, stop, detail) = self
            .runner
            .apply(screen, &self.frame, boxes, None, None, &mut self.device)
            .unwrap();
        (stop, detail)
    }

    fn confirm(search: bool) -> Self {
        let config = SceneConfig {
            apple_policy: if search {
                ApplePolicy::PreferSmall
            } else {
                ApplePolicy::Gold
            },
            nav_mode: QuestNavMode::FreeFarm,
            farm_max_runs: 10,
            refill_limit: Some(1),
            dry_run: false,
            ..Default::default()
        };
        let mut replay = Self {
            runner: SceneRunner::new(
                Detect::from_bank(HashMap::new()),
                config,
                SupportConfig::default(),
            ),
            device: FakeDevice::new(vec![]),
            frame: RgbImage::new(1280, 720),
        };
        replay.runner.state = FlowState::PostBattle(PostBattlePhase::FriendPrompt);
        replay.runner.record_screen(Screen::Dialog);
        let (act, _, stop, _) = replay
            .runner
            .apply(
                Screen::Dialog,
                &replay.frame,
                &[
                    row("是否连续进行同一关卡？", 265.),
                    OcrBox {
                        x0: 760.,
                        x1: 920.,
                        ..row("连续出击", 560.)
                    },
                ],
                Some((427, 560)),
                Some("ocr_dialog_repeat"),
                &mut replay.device,
            )
            .unwrap();
        assert_eq!(act, "repeat_quest");
        assert_eq!(stop, None);
        let stock = |y| OcrBox { x0: 850., x1: 960., ..row("3个持有", y) };
        let cost = |y| row("消耗1个，回复行动力", y);
        let top = [row("黄金果实", 295.), stock(295.), cost(357.)];
        let bottom = [
            row("青铜果实", 320.),
            stock(320.), cost(382.),
            row("赤铜果实", 469.),
            stock(469.), cost(531.),
            row("白银果实", 173.),
            stock(173.), cost(235.),
        ];
        let mut action = |boxes: &[OcrBox], expected: &str| {
            let (stop, detail) = replay.step(Screen::ApEmpty, boxes);
            assert_eq!(stop, None, "{detail}");
            assert!(detail.starts_with(expected), "{detail}");
            let (stop, detail) = replay.step(Screen::ApEmpty, boxes);
            assert_eq!(stop, None);
            assert_eq!(detail, "ap_recovery_cooldown");
        };
        if search {
            action(&top, "ap_scroll_for_small_apple");
            action(&bottom, "ap_select_apple(青铜果实)");
            action(&bottom, "ap_select_apple(赤铜果实)");
            action(&bottom, "ap_select_apple(白银果实)");
            action(&bottom, "ap_scroll_up_for_apple");
        }
        action(&top, "ap_select_apple(黄金果实)");
        let button = OcrBox {
            x0: 800.,
            x1: 872.,
            ..row("决定", 565.)
        };
        let (stop, detail) = replay.step(
            Screen::ApEmpty,
            &[
                row("消耗1个黄金果实", 218.),
                row("回复行动力100%", 256.),
                row("回复后行动力：145/139", 407.),
                button,
            ],
        );
        assert_eq!(stop, None, "{detail}");
        assert!(detail.starts_with("ap_confirm_pending kind=3"), "{detail}");
        assert_eq!(replay.runner.streak, if search { 13 } else { 3 });
        assert_eq!(replay.device.taps.last(), Some(&(836, 565)));
        replay
    }
}

#[test]
fn ap_replay_t358_waits_then_commits_once() {
    for search in [true, false] {
        for delay in [1, 0, 12] {
            let mut replay = Replay::confirm(search);
            let taps = replay.device.taps.len();
            for _ in 0..delay {
                let (stop, detail) = replay.step(Screen::ApEmpty, &[]);
                assert_eq!(stop, None, "search={search} delay={delay} {detail}");
                assert!(detail.starts_with("ap_pending"));
            }
            assert_eq!(replay.runner.apples_used(), 0);
            assert_eq!(replay.device.taps.len(), taps);
            assert_eq!(replay.step(Screen::Support, &[]).0, None);
            assert_eq!(replay.runner.apples_used(), 1);
            replay.step(Screen::Formation, &[]);
            assert_eq!(replay.runner.apples_used(), 1);
            assert_eq!(
                replay.step(Screen::ApEmpty, &[]).0.as_deref(),
                Some("ap_limit")
            );
        }
    }
}

#[test]
fn ap_replay_alternating_modals_timeout_without_retry() {
    let mut replay = Replay::confirm(true);
    let taps = replay.device.taps.len();
    for _ in 0..6 {
        for screen in [
            Screen::ApEmpty,
            Screen::Dialog,
            Screen::Unknown,
            Screen::Loading,
        ] {
            assert_eq!(replay.step(screen, &[]).0, None);
        }
    }
    assert_eq!(
        replay.step(Screen::ApEmpty, &[]).0.as_deref(),
        Some("ap_unverified")
    );
    assert_eq!(replay.device.taps.len(), taps);
    assert_eq!(replay.runner.apples_used(), 0);
}

#[cfg(target_os = "macos")]
#[test]
fn ap_replay_residual_gold_frame_to_real_support() {
    let mut replay = Replay::confirm(true);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    replay.runner.detect = Detect::from_dir(&root.join("assets/cn"));
    for file in ["20_ap_single_gold.png", "08_support.png"] {
        let frame = image::open(root.join("artifacts/raw").join(file))
            .unwrap()
            .to_rgb8();
        replay.device.frames.push(Ok(image::imageops::resize(
            &frame,
            1280,
            720,
            image::imageops::FilterType::Triangle,
        )));
    }
    let taps = replay.device.taps.len();
    let (pending, _) = replay.runner.tick(&mut replay.device);
    assert_eq!(pending.stop, None, "{}", pending.detail);
    assert!(
        pending.detail.starts_with("ap_pending waited=1/12"),
        "{}",
        pending.detail
    );
    assert_eq!(replay.device.taps.len(), taps);
    assert_eq!(replay.runner.apples_used(), 0);
    let (support, _) = replay.runner.tick(&mut replay.device);
    assert_eq!(support.screen, Screen::Support, "{}", support.detail);
    assert_eq!(support.stop, None);
    assert_eq!(replay.runner.apples_used(), 1);
}
