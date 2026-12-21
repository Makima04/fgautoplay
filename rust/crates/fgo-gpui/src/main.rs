//! FGO Autoplay — Zero-Copy macOS GPUI Workbench (`FGA · APRIL EDITION`).
//!
//! Renders Scrcpy H.264 frames decoded by Apple VideoToolbox (`420f` IOSurface `CVPixelBuffer`)
//! directly into Metal via a rate-limited `VideoViewport` child entity (`gpui::surface()`).

mod config;
mod input;
mod servants;
mod theme;
mod viewport;
mod worker;

use std::collections::{BTreeSet, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_channel::{Receiver, Sender};
use fgo_device::ScrcpyFrameStream;
use fgo_scene::battle_recorder::load_raw_manifest;
use fgo_scene::{
    ApplePolicy, AutoRaiseConfig, AutoRaiseTarget, CeBombBaseMode, CeBombConfig,
    ChaldeaGateScope, EnhanceDb, LiveRecordingConfig, OcrRoiConfig, PipelineConfig, QuestNavMode,
    RecordedBattleSession, RecordingSessionSummary, RosterCache, RunRecordStore, SceneConfig,
    StoryProgressTracker, SupportConfig, delete_recorded_session, describe_battle_script,
    export_session_to_fga, format_cst_pretty, list_recorded_sessions, load_recorded_session,
    recordings_root,
};
use crate::servants::{
    ClassFilter, RarityFilter, class_icon_path, format_qp_cn, format_with_commas,
    matches_servant_filters, material_icon_path, rarity_stars, servant_icon_path,
};
use gpui::{
    AnyElement, App, Application, AsyncApp, Bounds, ClipboardItem, Context, Div, ElementId, Entity,
    FontWeight, IntoElement, Render, SharedString, Styled, Subscription, TitlebarOptions,
    WeakEntity, Window, WindowBounds, WindowOptions, div, img, prelude::*, px, rgb, size,
};

use crate::config::UiSettings;
use crate::input::{TextInput, TextInputChanged};
use crate::theme::{
    accent_amber, accent_blue, accent_green, accent_purple, accent_red, ahoge_gold, amber_bg,
    badge, bg_accent_tint, bg_canvas, bg_chrome, bg_elevated, bg_hover, bg_surface, border_divider,
    border_subtle, card_arts, card_buster, card_quick, comic_banded_card, comic_card, comic_shadow,
    green_bg, ink_outline, primary_button, red_bg, secondary_button, text_muted, text_primary,
    text_secondary,
};
use crate::viewport::{VideoViewport, ViewportTapEvent};
use crate::worker::{
    AppEvent, AutoRaiseLiveState, CeBombLiveState, EventChannels, IdlePreviewHandle,
    bind_frame_wakeup, compact_transport_badge, export_stream_regression_pack, open_in_finder,
    spawn_auto_raise_worker, spawn_ce_bomb_worker, spawn_dex_scan_worker, spawn_idle_preview,
    spawn_manual_recorder, spawn_mystic_code_scan_worker, spawn_replay_analyzer,
    spawn_scene_worker,
};

const MAX_LOG_LINES: usize = 500;

fn preview_delay(last: Option<Instant>, now: Instant) -> Duration {
    const INTERVAL: Duration = Duration::from_nanos(1_000_000_000 / 30);
    last.map_or(Duration::ZERO, |t| INTERVAL.saturating_sub(now.duration_since(t)))
}

#[test]
fn preview_is_immediate_after_idle_and_coalesces_fast_frames() {
    let start = Instant::now();
    assert!(preview_delay(None, start).is_zero());
    let deadline = start + preview_delay(Some(start), start);
    for ms in [1, 16, 25, 33] {
        let now = start + Duration::from_millis(ms);
        assert_eq!(now + preview_delay(Some(start), now), deadline);
    }
    assert!(preview_delay(Some(start), start + Duration::from_millis(34)).is_zero());
}

const SUPPORT_CLASS_TABS: &[(&str, &str)] = &[
    ("recommend", "推荐"),
    ("all", "全部"),
    ("saber", "剑"),
    ("archer", "弓"),
    ("lancer", "枪"),
    ("rider", "骑"),
    ("caster", "术"),
    ("assassin", "杀"),
    ("berserker", "狂"),
    ("extra", "EX"),
    ("mix", "混合"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Dashboard,
    Pipeline,
    AutoRaise,
    CeBomb,
    Replay,
    Config,
    Logs,
}

impl Tab {
    const CORE: &'static [Tab] = &[
        Tab::Dashboard,
        Tab::Pipeline,
        Tab::AutoRaise,
        Tab::CeBomb,
        Tab::Replay,
    ];
    const SYSTEM: &'static [Tab] = &[Tab::Config, Tab::Logs];

    fn label(self) -> &'static str {
        match self {
            Tab::Dashboard => "控制台",
            Tab::Pipeline => "一条龙",
            Tab::AutoRaise => "自动养成",
            Tab::CeBomb => "礼装搓丸子",
            Tab::Replay => "战斗复盘",
            Tab::Config => "编队与配置",
            Tab::Logs => "运行日志",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Tab::Dashboard => "◈",
            Tab::Pipeline => "⚡",
            Tab::AutoRaise => "✦",
            Tab::CeBomb => "❖",
            Tab::Replay => "▶",
            Tab::Config => "⚙",
            Tab::Logs => "≡",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConfigSubTab {
    Support,
    Account,
    Engine,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogFilter {
    All,
    Errors,
    Battle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunKind {
    Idle,
    Scene,
    Pipeline,
    AutoRaise,
    CeBomb,
    DexScan,
    MysticCodeScan,
    Recording,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReplayFrameKind {
    Skill,
    Command,
}

struct FgoGpuiApp {
    root: PathBuf,
    assets: PathBuf,
    app_icon_path: PathBuf,
    active_tab: Tab,
    config_subtab: ConfigSubTab,
    log_filter: LogFilter,

    // Persistent configs (shared 1:1 with project config/)
    settings: UiSettings,
    support_cfg: SupportConfig,
    pipeline_cfg: PipelineConfig,
    run_records: RunRecordStore,
    auto_raise_cfg: AutoRaiseConfig,
    ce_bomb_cfg: CeBombConfig,
    enhance_db: EnhanceDb,
    story_progress: StoryProgressTracker,
    roster_cache: RosterCache,
    ocr_rois: OcrRoiConfig,

    // Isolated child entities & subscriptions
    viewport: Entity<VideoViewport>,
    farm_keyword_input: Entity<TextInput>,
    farm_support_input: Entity<TextInput>,
    battle_script_input: Entity<TextInput>,
    support_names_input: Entity<TextInput>,
    serial_input: Entity<TextInput>,
    rec_quest_hint_input: Entity<TextInput>,
    ar_search_input: Entity<TextInput>,
    sup_search_input: Entity<TextInput>,
    _subscriptions: Vec<Subscription>,

    // Auto-Raise & Support visual servant picker filters
    ar_only_dex: bool,
    ar_rarity: RarityFilter,
    ar_class: ClassFilter,
    ar_search_query: String,
    sup_rarity: RarityFilter,
    sup_class: ClassFilter,
    sup_search_query: String,

    // Replay & manual recording state
    recordings: Vec<RecordingSessionSummary>,
    selected_recording_dir: Option<PathBuf>,
    selected_session: Option<RecordedBattleSession>,
    selected_turn_idx: usize,
    replay_frame_kind: ReplayFrameKind,
    rec_quest_hint: String,
    rec_run_mcts: bool,
    rec_taps: usize,
    rec_keyframes: usize,
    rec_touch_device: Option<String>,
    replay_analyzing: bool,

    // Async event channels & zero-copy preview stream
    events: EventChannels,
    frame_pending: Arc<AtomicBool>,
    last_preview: Option<Instant>,
    app_visible: bool,
    preview_visible: Arc<AtomicBool>,
    active_stream: Option<ScrcpyFrameStream>,

    // Preview & automation runtime state
    idle_preview: Option<IdlePreviewHandle>,
    preview_status: String,
    transport_label: String,
    run_kind: RunKind,
    worker_running: Option<Arc<AtomicBool>>,
    last_tick: Option<fgo_scene::TickResult>,
    cached_battle_hud_tick: Option<fgo_scene::TickResult>,
    cached_plan_tick: Option<fgo_scene::TickResult>,
    last_stop_reason: Option<String>,
    auto_raise_live: AutoRaiseLiveState,
    ce_bomb_live: CeBombLiveState,
    status_toast: Option<String>,
    logs: VecDeque<String>,
}

fn find_project_root() -> PathBuf {
    let mut candidates = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.to_path_buf());
        }
    }
    for base in candidates {
        let mut cur = base.as_path();
        loop {
            if cur.join("assets").is_dir() && cur.join("config").is_dir() {
                return cur.to_path_buf();
            }
            match cur.parent() {
                Some(p) => cur = p,
                None => break,
            }
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn resolve_app_icon(root: &Path) -> PathBuf {
    let candidates = [
        root.join("rust/crates/fgo-gpui/assets/app_icon.png"),
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/app_icon.png"),
        root.join("assets/app_icon.png"),
    ];
    for p in candidates {
        if p.is_file() {
            return p;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(res) = exe.parent().and_then(|d| d.parent()).map(|p| p.join("Resources/app_icon.png")) {
            if res.is_file() {
                return res;
            }
        }
    }
    root.join("rust/crates/fgo-gpui/assets/app_icon.png")
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn fallback_label(code: &str) -> &'static str {
    match code {
        "refresh" => "刷新重试 (refresh)",
        "stop" => "未命中停机 (stop)",
        _ => "兜底选首位 (first)",
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

/// Drive one event channel into the GPUI foreground loop. Data and control planes each get
/// their own pump; both serialize through `Entity::update` on the UI thread.
fn spawn_event_pump(rx: Receiver<AppEvent>, cx: &mut Context<FgoGpuiApp>) {
    cx.spawn(async move |this: WeakEntity<FgoGpuiApp>, cx: &mut AsyncApp| {
        while let Ok(ev) = rx.recv().await {
            if this
                .update(cx, |view, cx| {
                    view.handle_event(ev, cx);
                })
                .is_err()
            {
                break;
            }
        }
    })
    .detach();
}

#[cfg(target_os = "macos")]
fn observe_visibility(events: &EventChannels) {
    // One process-lifetime observer, registered once for the main window.
    static CONTROL: std::sync::OnceLock<Sender<AppEvent>> = std::sync::OnceLock::new();
    extern "C" fn changed(visible: bool) {
        if let Some(tx) = CONTROL.get() {
            let _ = tx.try_send(AppEvent::Visibility(visible));
        }
    }
    unsafe extern "C" {
        fn fgo_observe_visibility(changed: extern "C" fn(bool));
    }
    if CONTROL.set(events.control.clone()).is_ok() {
        unsafe { fgo_observe_visibility(changed) };
    }
}

fn needs_idle_preview(kind: RunKind, tab: Tab, app_visible: bool) -> bool {
    kind == RunKind::Idle && tab == Tab::Dashboard && app_visible
}

#[test]
fn only_visible_idle_dashboard_owns_preview_connection() {
    assert!(needs_idle_preview(RunKind::Idle, Tab::Dashboard, true));
    assert!(!needs_idle_preview(RunKind::Idle, Tab::Dashboard, false));
    assert!(!needs_idle_preview(RunKind::Idle, Tab::Config, true));
    for kind in [RunKind::Scene, RunKind::AutoRaise, RunKind::Recording] {
        for visible in [false, true] {
            assert!(!needs_idle_preview(kind, Tab::Dashboard, visible));
        }
    }
}

impl FgoGpuiApp {
    fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let root = find_project_root();
        let assets = root.join("assets").join("cn");
        let app_icon_path = resolve_app_icon(&root);
        let cfg_dir = root.join("config");

        let settings = UiSettings::load(&cfg_dir.join("ui_settings.json"));
        let support_cfg = SupportConfig::load(&cfg_dir.join("support.json"));
        let pipeline_cfg = PipelineConfig::load(&cfg_dir.join("pipeline.json"));
        let run_records = RunRecordStore::load(&cfg_dir.join("run_records.json"));
        let mut auto_raise_cfg = AutoRaiseConfig::load(&cfg_dir.join("auto_raise.json"));
        auto_raise_cfg.sanitize();
        let ce_bomb_cfg = CeBombConfig::load(&cfg_dir.join("ce_bomb.json"));
        let enhance_db = EnhanceDb::load(&root.join("data").join("enhance_materials_cn.json"));
        let story_progress = StoryProgressTracker::load(
            &root.join("data").join("quests").join("main"),
            Some(cfg_dir.join("story_progress.json")),
        );
        let roster_cache = RosterCache::load(&cfg_dir.join("roster.json"));
        let ocr_rois = OcrRoiConfig::load(&cfg_dir.join("ocr_rois.json"));
        let recordings = list_recorded_sessions(&recordings_root(&root));
        let selected_recording_dir = recordings.first().map(|r| r.dir.clone());
        let selected_session = selected_recording_dir
            .as_ref()
            .and_then(|d| load_recorded_session(d).ok());

        let (data_tx, data_rx): (Sender<AppEvent>, Receiver<AppEvent>) =
            async_channel::bounded(256);
        let (control_tx, control_rx): (Sender<AppEvent>, Receiver<AppEvent>) =
            async_channel::unbounded();
        let events = EventChannels {
            data: data_tx,
            control: control_tx,
        };
        let frame_pending = Arc::new(AtomicBool::new(false));
        let preview_visible = Arc::new(AtomicBool::new(true));

        // High-frequency data plane: coalesced/droppable updates.
        spawn_event_pump(data_rx, cx);
        // Control plane: lifecycle events that must never be dropped under load.
        spawn_event_pump(control_rx, cx);

        let icon_for_vp = app_icon_path.clone();
        let viewport = cx.new(move |_cx| VideoViewport::new(icon_for_vp));
        let tap_passthrough_init = settings.tap_passthrough;
        viewport.update(cx, |vp, cx| {
            vp.set_tap_passthrough(tap_passthrough_init, true, cx);
        });

        let farm_kw_init = settings.farm_quest_keyword.clone();
        let farm_sup_init = settings.farm_support_servant.clone();
        let battle_script_init = settings.battle_script.clone();
        let sup_names_init = support_cfg.servant_names.join(", ");
        let serial_init = settings.serial.clone();

        let farm_keyword_input = cx.new(|cx| {
            TextInput::new(farm_kw_init, "关卡关键词 (留空选上次执行)", cx)
        });
        let farm_support_input = cx.new(|cx| {
            TextInput::new(farm_sup_init, "指定助战 (如: 摩根 / 术呆 / 杀狐)", cx)
        });
        let battle_script_input = cx.new(|cx| {
            TextInput::new(battle_script_init, "如: a1,b2,4,#,c3,5 (留空全自动)", cx)
        });
        let support_names_input = cx.new(|cx| {
            TextInput::new(sup_names_init, "逗号分隔助战名单 (也可在下方点选从者图标)", cx)
        });
        let serial_input = cx.new(|cx| TextInput::new(serial_init, "127.0.0.1:5555", cx));
        let rec_quest_hint_input = cx.new(|cx| {
            TextInput::new("", "手打录制关卡备注 (可选，如: 90++ / 终局)", cx)
        });
        let ar_search_input = cx.new(|cx| {
            TextInput::new("", "搜索从者名 / 职阶 / ID (如: 摩根 / 术 / 309)", cx)
        });
        let sup_search_input = cx.new(|cx| {
            TextInput::new("", "搜索从者名 / 职阶快速勾选助战", cx)
        });

        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe(
            &viewport,
            |this, _vp, ev: &ViewportTapEvent, cx| {
                if !this.is_running() {
                    if let Some(preview) = &this.idle_preview {
                        let _ = preview.tap_tx.send((ev.lx, ev.ly));
                        this.push_log(format!("[TAP] 画面透传点击 ({}, {})", ev.lx, ev.ly));
                        cx.notify();
                    }
                }
            },
        ));
        subscriptions.push(cx.subscribe(
            &farm_keyword_input,
            |this, _inp, ev: &TextInputChanged, _cx| {
                this.settings.farm_quest_keyword = ev.0.clone();
                this.save_settings();
            },
        ));
        subscriptions.push(cx.subscribe(
            &farm_support_input,
            |this, _inp, ev: &TextInputChanged, _cx| {
                this.settings.farm_support_servant = ev.0.clone();
                this.save_settings();
            },
        ));
        subscriptions.push(cx.subscribe(
            &support_names_input,
            |this, _inp, ev: &TextInputChanged, cx| {
                this.support_cfg.servant_names = ev
                    .0
                    .split([',', '，', '/', '、'])
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                this.save_support();
                cx.notify();
            },
        ));
        subscriptions.push(cx.subscribe(
            &serial_input,
            |this, _inp, ev: &TextInputChanged, _cx| {
                this.settings.serial = ev.0.trim().to_string();
                this.save_settings();
            },
        ));
        subscriptions.push(cx.subscribe(
            &rec_quest_hint_input,
            |this, _inp, ev: &TextInputChanged, _cx| {
                this.rec_quest_hint = ev.0.clone();
            },
        ));
        subscriptions.push(cx.subscribe(
            &ar_search_input,
            |this, _inp, ev: &TextInputChanged, cx| {
                this.ar_search_query = ev.0.clone();
                cx.notify();
            },
        ));
        subscriptions.push(cx.subscribe(
            &sup_search_input,
            |this, _inp, ev: &TextInputChanged, cx| {
                this.sup_search_query = ev.0.clone();
                cx.notify();
            },
        ));
        subscriptions.push(cx.subscribe(
            &battle_script_input,
            |this, _inp, ev: &TextInputChanged, cx| {
                this.settings.battle_script = ev.0.clone();
                this.save_settings();
                cx.notify();
            },
        ));

        let mut app = Self {
            root,
            assets,
            app_icon_path,
            active_tab: Tab::Dashboard,
            config_subtab: ConfigSubTab::Support,
            log_filter: LogFilter::All,
            settings,
            support_cfg,
            pipeline_cfg,
            run_records,
            auto_raise_cfg,
            ce_bomb_cfg,
            enhance_db,
            story_progress,
            roster_cache,
            ocr_rois,
            viewport,
            farm_keyword_input,
            farm_support_input,
            battle_script_input,
            support_names_input,
            serial_input,
            rec_quest_hint_input,
            ar_search_input,
            sup_search_input,
            _subscriptions: subscriptions,
            ar_only_dex: false,
            ar_rarity: RarityFilter::Star5,
            ar_class: ClassFilter::All,
            ar_search_query: String::new(),
            sup_rarity: RarityFilter::Star5,
            sup_class: ClassFilter::All,
            sup_search_query: String::new(),
            recordings,
            selected_recording_dir,
            selected_session,
            selected_turn_idx: 0,
            replay_frame_kind: ReplayFrameKind::Skill,
            rec_quest_hint: String::new(),
            rec_run_mcts: false,
            rec_taps: 0,
            rec_keyframes: 0,
            rec_touch_device: None,
            replay_analyzing: false,
            events,
            frame_pending,
            last_preview: None,
            app_visible: true,
            preview_visible,
            active_stream: None,
            idle_preview: None,
            preview_status: "正在连接 Scrcpy 零拷贝画面...".into(),
            transport_label: "未连接".into(),
            run_kind: RunKind::Idle,
            worker_running: None,
            last_tick: None,
            cached_battle_hud_tick: None,
            cached_plan_tick: None,
            last_stop_reason: None,
            auto_raise_live: AutoRaiseLiveState::default(),
            ce_bomb_live: CeBombLiveState::default(),
            status_toast: None,
            logs: VecDeque::with_capacity(MAX_LOG_LINES),
        };
        app.push_log(format!(
            "[GPUI] FGA · APRIL EDITION 启动完成 (零拷贝 Metal Surface) | 根目录: {}",
            app.root.display()
        ));
        #[cfg(target_os = "macos")]
        observe_visibility(&app.events);
        app.start_idle_preview(cx);
        app
    }

    fn is_running(&self) -> bool {
        self.worker_running
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
    }

    fn is_recording(&self) -> bool {
        self.run_kind == RunKind::Recording && self.is_running()
    }

    fn servant_display_name(&self, sid: i32) -> String {
        if sid <= 0 {
            return "未识别".into();
        }
        if let Some(rec) = self.enhance_db.get(sid) {
            format!("{} (#{sid})", rec.name)
        } else {
            format!("#{sid}")
        }
    }

    fn push_log(&mut self, line: String) {
        if self.logs.len() >= MAX_LOG_LINES {
            self.logs.pop_front();
        }
        self.logs.push_back(line);
    }

    fn save_settings(&self) {
        let _ = self
            .settings
            .save(&self.root.join("config").join("ui_settings.json"));
    }

    fn save_support(&self) {
        let _ = self
            .support_cfg
            .save(&self.root.join("config").join("support.json"));
    }

    fn save_pipeline(&self) {
        let _ = self
            .pipeline_cfg
            .save(&self.root.join("config").join("pipeline.json"));
    }

    fn save_auto_raise(&mut self) {
        self.auto_raise_cfg.sanitize();
        let _ = self
            .auto_raise_cfg
            .save(&self.root.join("config").join("auto_raise.json"));
    }

    fn save_ce_bomb(&mut self) {
        self.ce_bomb_cfg.sanitize();
        let _ = self
            .ce_bomb_cfg
            .save(&self.root.join("config").join("ce_bomb.json"));
    }

    fn sync_viewport_passthrough(&self, cx: &mut Context<Self>) {
        let enabled = self.settings.tap_passthrough;
        let interactive = !self.is_running();
        self.viewport.update(cx, |vp, cx| {
            vp.set_tap_passthrough(enabled, interactive, cx);
        });
    }

    fn attach_stream(
        &mut self,
        stream: ScrcpyFrameStream,
        transport: String,
        cx: &mut Context<Self>,
    ) {
        self.transport_label = transport;
        // A pending wakeup always pulls the latest frame of the current stream.
        self.last_preview = None;
        bind_frame_wakeup(
            &stream,
            self.events.clone(),
            Arc::clone(&self.frame_pending),
            Arc::clone(&self.preview_visible),
        );
        self.viewport.update(cx, |vp, cx| {
            vp.pull_from_stream(&stream, cx);
        });
        self.active_stream = Some(stream);
    }

    fn start_idle_preview(&mut self, cx: &mut Context<Self>) {
        if self.run_kind != RunKind::Idle {
            return;
        }
        self.active_stream = None;
        self.sync_viewport_passthrough(cx);
        if !needs_idle_preview(self.run_kind, self.active_tab, self.app_visible) {
            if let Some(old) = &self.idle_preview {
                old.pause();
            }
            self.transport_label = "预览暂停".into();
            self.viewport.update(cx, |vp, cx| vp.clear_surface(cx));
            return;
        }
        let previous = self.idle_preview.take().and_then(|mut h| h.cancel_and_take_join());
        self.preview_status = format!("正在连接 {} ...", self.settings.serial);
        let status = self.preview_status.clone();
        self.viewport.update(cx, |vp, cx| {
            vp.clear_surface(cx);
            vp.set_status(status, cx);
        });
        self.idle_preview = Some(spawn_idle_preview(
            previous,
            self.settings.serial.clone(),
            self.settings.use_scrcpy,
            self.root.clone(),
            self.events.clone(),
        ));
    }

    fn stop_active_worker(&mut self) {
        if let Some(flag) = &self.worker_running {
            flag.store(false, Ordering::SeqCst);
        }
        self.push_log("[UI] 已发送停止信号，等待当前动作安全收尾...".into());
    }

    fn start_scene(
        &mut self,
        single_shot: bool,
        pipeline: Option<PipelineConfig>,
        cx: &mut Context<Self>,
    ) {
        if self.is_running() {
            return;
        }
        let prev_join = self
            .idle_preview
            .take()
            .and_then(|mut h| h.cancel_and_take_join());
        self.active_stream = None;
        self.cached_battle_hud_tick = None;
        self.cached_plan_tick = None;
        self.last_stop_reason = None;
        self.status_toast = None;

        let mut scene_cfg = SceneConfig::default();
        self.settings.apply_to_scene(&mut scene_cfg);

        self.run_kind = if pipeline.is_some() {
            RunKind::Pipeline
        } else {
            RunKind::Scene
        };
        let running = spawn_scene_worker(
            prev_join,
            self.settings.serial.clone(),
            self.settings.use_scrcpy,
            self.settings.use_hybrid_scrcpy,
            self.root.clone(),
            self.assets.clone(),
            scene_cfg,
            self.support_cfg.clone(),
            self.ocr_rois.clone(),
            single_shot,
            pipeline,
            self.events.clone(),
        );
        self.worker_running = Some(running);
        self.active_tab = Tab::Dashboard;
        self.preview_visible.store(self.app_visible, Ordering::Relaxed);
        self.sync_viewport_passthrough(cx);
    }

    fn start_auto_raise(&mut self, cx: &mut Context<Self>) {
        if self.is_running() {
            return;
        }
        self.save_auto_raise();
        let prev_join = self
            .idle_preview
            .take()
            .and_then(|mut h| h.cancel_and_take_join());
        self.active_stream = None;
        self.cached_battle_hud_tick = None;
        self.cached_plan_tick = None;
        self.last_stop_reason = None;
        self.status_toast = None;
        self.auto_raise_live = AutoRaiseLiveState {
            stage: self.auto_raise_cfg.initial_stage(),
            ..Default::default()
        };
        self.run_kind = RunKind::AutoRaise;
        let running = spawn_auto_raise_worker(
            prev_join,
            self.settings.serial.clone(),
            self.settings.use_scrcpy,
            self.settings.use_hybrid_scrcpy,
            self.settings.dry_run,
            self.root.clone(),
            self.assets.clone(),
            self.auto_raise_cfg.clone(),
            self.enhance_db.clone(),
            self.events.clone(),
        );
        self.worker_running = Some(running);
        self.sync_viewport_passthrough(cx);
    }

    fn start_dex_scan(&mut self, cx: &mut Context<Self>) {
        if self.is_running() {
            return;
        }
        let prev_join = self
            .idle_preview
            .take()
            .and_then(|mut h| h.cancel_and_take_join());
        self.active_stream = None;
        self.last_stop_reason = None;
        self.status_toast = Some("正在扫描账户图鉴...".into());
        self.run_kind = RunKind::DexScan;
        let account = self.story_progress.active_account().to_string();
        let running = spawn_dex_scan_worker(
            prev_join,
            self.settings.serial.clone(),
            self.settings.use_scrcpy,
            self.settings.use_hybrid_scrcpy,
            self.root.clone(),
            account,
            self.events.clone(),
        );
        self.worker_running = Some(running);
        self.sync_viewport_passthrough(cx);
    }

    fn start_mystic_code_scan(&mut self, cx: &mut Context<Self>) {
        if self.is_running() {
            return;
        }
        let prev_join = self
            .idle_preview
            .take()
            .and_then(|mut h| h.cancel_and_take_join());
        self.active_stream = None;
        self.last_stop_reason = None;
        self.status_toast = Some("正在扫描御主礼装...".into());
        self.run_kind = RunKind::MysticCodeScan;
        let account = self.story_progress.active_account().to_string();
        let running = spawn_mystic_code_scan_worker(
            prev_join,
            self.settings.serial.clone(),
            self.settings.use_scrcpy,
            self.settings.use_hybrid_scrcpy,
            self.root.clone(),
            account,
            self.events.clone(),
        );
        self.worker_running = Some(running);
        self.sync_viewport_passthrough(cx);
    }

    fn start_ce_bomb(&mut self, cx: &mut Context<Self>) {
        if self.is_running() {
            return;
        }
        self.save_ce_bomb();
        let prev_join = self
            .idle_preview
            .take()
            .and_then(|mut h| h.cancel_and_take_join());
        self.active_stream = None;
        self.last_stop_reason = None;
        self.status_toast = Some("自动搓丸子已启动".into());
        self.ce_bomb_live = CeBombLiveState {
            phase: if self.ce_bomb_cfg.base_mode.is_two_stage() {
                fgo_scene::CeBombPhase::MakeMiniBombs
            } else {
                fgo_scene::CeBombPhase::Direct
            },
            current_cap: self.ce_bomb_cfg.base_mode.big_bomb_cap(),
            mini_bombs_per_merge: self.ce_bomb_cfg.mini_bombs_per_merge,
            ..Default::default()
        };
        self.run_kind = RunKind::CeBomb;
        let running = spawn_ce_bomb_worker(
            prev_join,
            self.settings.serial.clone(),
            self.settings.use_scrcpy,
            self.settings.use_hybrid_scrcpy,
            self.settings.dry_run,
            self.root.clone(),
            self.ce_bomb_cfg.clone(),
            self.events.clone(),
        );
        self.worker_running = Some(running);
        self.sync_viewport_passthrough(cx);
    }

    fn start_manual_recording(&mut self, cx: &mut Context<Self>) {
        if self.is_running() {
            return;
        }
        let prev_join = self
            .idle_preview
            .take()
            .and_then(|mut h| h.cancel_and_take_join());
        self.active_stream = None;
        self.last_stop_reason = None;
        self.status_toast = Some("手打录制已启动".into());
        self.rec_taps = 0;
        self.rec_keyframes = 0;
        self.rec_touch_device = None;
        self.run_kind = RunKind::Recording;

        let acct = self.story_progress.active_account().to_string();
        let eq_mc = self.roster_cache.equipped_mystic_code(&acct);
        let cfg = LiveRecordingConfig {
            project_root: self.root.clone(),
            assets_dir: self.assets.clone(),
            serial: self.settings.serial.clone(),
            account: acct,
            use_scrcpy: self.settings.use_scrcpy,
            quest_hint: self.rec_quest_hint.trim().to_string(),
            mystic_code_id: eq_mc.map(|(id, _)| id),
            mystic_code_lv: eq_mc.map(|(_, lv)| lv),
        };
        let running = spawn_manual_recorder(prev_join, cfg, self.events.clone());
        self.worker_running = Some(running);
        self.sync_viewport_passthrough(cx);
    }

    fn sync_support_names_input(&self, cx: &mut Context<Self>) {
        let joined = self.support_cfg.servant_names.join(", ");
        self.support_names_input.update(cx, |inp, cx| {
            inp.set_value(joined, cx);
        });
    }

    fn toggle_support_servant(&mut self, name: String, cx: &mut Context<Self>) {
        if let Some(pos) = self
            .support_cfg
            .servant_names
            .iter()
            .position(|n| n == &name)
        {
            self.support_cfg.servant_names.remove(pos);
        } else {
            self.support_cfg.servant_names.push(name);
        }
        self.save_support();
        self.sync_support_names_input(cx);
    }

    fn toggle_auto_raise_servant(&mut self, servant_id: i32) {
        if let Some(pos) = self
            .auto_raise_cfg
            .queue
            .iter()
            .position(|t| t.servant_id == servant_id)
        {
            self.auto_raise_cfg.queue.remove(pos);
        } else {
            self.auto_raise_cfg
                .queue
                .push(AutoRaiseTarget::new(servant_id));
        }
        self.save_auto_raise();
    }

    fn select_recording(&mut self, dir: PathBuf) {
        self.selected_session = load_recorded_session(&dir).ok();
        self.selected_recording_dir = Some(dir);
        self.selected_turn_idx = 0;
    }

    fn refresh_recordings(&mut self) {
        self.recordings = list_recorded_sessions(&recordings_root(&self.root));
        if let Some(cur) = &self.selected_recording_dir {
            if cur.is_dir() {
                self.selected_session = load_recorded_session(cur).ok();
                return;
            }
        }
        self.selected_recording_dir = self.recordings.first().map(|r| r.dir.clone());
        self.selected_session = self
            .selected_recording_dir
            .as_ref()
            .and_then(|d| load_recorded_session(d).ok());
        self.selected_turn_idx = 0;
    }

    fn analyze_selected_recording(&mut self) {
        if self.replay_analyzing {
            return;
        }
        let Some(dir) = self.selected_recording_dir.clone() else {
            self.status_toast = Some("请先选择一场录制对局".into());
            return;
        };
        self.replay_analyzing = true;
        self.status_toast = Some("正在后台执行离线复盘分析...".into());
        self.push_log(format!("[REPLAY] 开始离线解析: {}", dir.display()));
        spawn_replay_analyzer(
            dir,
            self.assets.clone(),
            self.ocr_rois.clone(),
            self.roster_cache.clone(),
            self.rec_run_mcts,
            self.events.clone(),
        );
    }

    fn present_preview(&mut self, cx: &mut Context<Self>) {
        self.frame_pending.store(false, Ordering::Release);
        if self.preview_visible.load(Ordering::Relaxed) {
            if let Some(stream) = &self.active_stream {
                self.last_preview = Some(Instant::now());
                self.viewport.update(cx, |vp, cx| vp.pull_from_stream(stream, cx));
            }
        }
    }

    fn handle_event(&mut self, ev: AppEvent, cx: &mut Context<Self>) {
        match ev {
            AppEvent::FrameReady => {
                let delay = preview_delay(self.last_preview, Instant::now());
                if delay.is_zero() {
                    self.present_preview(cx);
                } else {
                    // Keep pending set until presentation. One trailing wakeup also
                    // displays the final frame if the stream goes quiet mid-interval.
                    let timer = cx.background_executor().timer(delay);
                    cx.spawn(async move |this, cx| {
                        timer.await;
                        let _ = this.update(cx, |view, cx| view.present_preview(cx));
                    }).detach();
                }
                return;
            }
            #[cfg(target_os = "macos")]
            AppEvent::Visibility(visible) => {
                self.app_visible = visible;
                self.update_preview_visibility(cx);
            }
            AppEvent::Preview { active, result } => {
                if !active.load(Ordering::SeqCst) {
                    return;
                }
                match result {
                    Ok((stream, transport)) => {
                        self.preview_status = "实时画面已连接".into();
                        self.viewport.update(cx, |vp, cx| vp.set_status("实时画面已连接", cx));
                        self.attach_stream(stream, transport, cx);
                    }
                    Err(msg) => {
                        self.preview_status = format!("预览未连接: {msg}");
                        self.transport_label = "未连接".into();
                        self.active_stream = None;
                        let status = self.preview_status.clone();
                        self.viewport.update(cx, |vp, cx| {
                            vp.clear_surface(cx);
                            vp.set_status(status, cx);
                        });
                    }
                }
            }
            AppEvent::WorkerStream { stream, transport } => {
                self.preview_status = "任务实时画面".into();
                self.attach_stream(stream, transport, cx);
            }
            AppEvent::Transport(label) => {
                self.transport_label = label;
            }
            AppEvent::Tick(tick) => {
                if let Some(reason) = &tick.stop {
                    self.last_stop_reason = Some(reason.clone());
                }
                if let Some(sup) = tick.auto_filled_support.clone() {
                    if self.settings.farm_support_servant.trim().is_empty() {
                        self.settings.farm_support_servant = sup.clone();
                        self.farm_support_input.update(cx, |inp, cx| {
                            inp.set_value(sup.clone(), cx);
                        });
                        self.save_settings();
                        self.status_toast = Some(format!("已自动锁定周回助战: {sup}"));
                    }
                }
                let in_battle = tick.state.starts_with("Battle") || tick.battle_turn > 0;
                if tick.battle_hud.is_some() {
                    self.cached_battle_hud_tick = Some(tick.clone());
                } else if !in_battle {
                    self.cached_battle_hud_tick = None;
                }
                if tick.plan_summary.is_some() {
                    self.cached_plan_tick = Some(tick.clone());
                } else if !in_battle {
                    self.cached_plan_tick = None;
                }
                self.last_tick = Some(tick);
            }
            AppEvent::AutoRaiseUpdate(state) => {
                self.auto_raise_live = state;
            }
            AppEvent::CeBombUpdate(state) => {
                self.ce_bomb_live = state;
            }
            AppEvent::RecorderProgress {
                taps,
                keyframes,
                touch_device,
            } => {
                self.rec_taps = taps;
                self.rec_keyframes = keyframes;
                if let Some(dev) = touch_device {
                    self.rec_touch_device = Some(dev);
                }
            }
            AppEvent::RecorderStopped {
                session_dir,
                reason,
                taps,
                keyframes,
            } => {
                self.worker_running = None;
                self.run_kind = RunKind::Idle;
                self.active_stream = None;
                self.rec_taps = taps;
                self.rec_keyframes = keyframes;
                self.status_toast = Some(format!("录制已保存 ({taps} 点击 / {keyframes} 关键帧)"));
                self.push_log(format!(
                    "[REC] 录制结束: {reason} | 点击={taps} 关键帧={keyframes}"
                ));
                self.refresh_recordings();
                if let Some(dir) = session_dir {
                    self.select_recording(dir);
                    self.active_tab = Tab::Replay;
                    self.preview_visible.store(false, Ordering::Relaxed);
                }
                self.start_idle_preview(cx);
            }
            AppEvent::ReplayAnalyzed(res) => {
                self.replay_analyzing = false;
                match res {
                    Ok((dir, session, _md)) => {
                        let turns = session.total_turns;
                        let div = session.diverged_turns();
                        self.selected_recording_dir = Some(dir);
                        self.selected_session = Some(session);
                        self.recordings = list_recorded_sessions(&recordings_root(&self.root));
                        self.status_toast = Some(format!("复盘完成: {turns} 回合 / {div} 处分歧"));
                        self.push_log(format!(
                            "[REPLAY] 离线复盘完成: {turns} 回合, AI分歧 {div} 回合"
                        ));
                    }
                    Err(err) => {
                        self.status_toast = Some(format!("复盘失败: {err}"));
                        self.push_log(format!("[ERROR] 离线复盘失败: {err}"));
                    }
                }
            }
            AppEvent::Log(line) => {
                self.push_log(line);
            }
            AppEvent::WorkerStopped(reason) => {
                self.worker_running = None;
                self.run_kind = RunKind::Idle;
                self.active_stream = None;
                self.cached_battle_hud_tick = None;
                self.cached_plan_tick = None;
                self.status_toast = Some(format!("已停止: {reason}"));
                self.push_log(format!("[STATE] 运行已结束: {reason}"));
                self.run_records =
                    RunRecordStore::load(&self.root.join("config").join("run_records.json"));
                self.roster_cache =
                    RosterCache::load(&self.root.join("config").join("roster.json"));
                self.refresh_recordings();
                self.start_idle_preview(cx);
            }
        }
        cx.notify();
    }

    fn switch_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.active_tab = tab;
        self.update_preview_visibility(cx);
    }

    fn update_preview_visibility(&mut self, cx: &mut Context<Self>) {
        let show_preview = self.active_tab == Tab::Dashboard && self.app_visible;
        if self.preview_visible.swap(show_preview, Ordering::Relaxed) == show_preview {
            return;
        }
        if self.run_kind == RunKind::Idle {
            self.start_idle_preview(cx);
        } else if show_preview {
            if let Some(stream) = &self.active_stream {
                self.viewport.update(cx, |vp, cx| {
                    vp.pull_from_stream(stream, cx);
                });
            }
        }
    }

    fn export_regression_now(&mut self) {
        let Some(stream) = &self.active_stream else {
            self.status_toast = Some("当前没有活动画面流，无法导出回归包".into());
            return;
        };
        let recent: Vec<String> = self.logs.iter().rev().take(20).cloned().collect();
        match export_stream_regression_pack(
            &self.root,
            stream,
            self.last_tick.as_ref(),
            self.settings.nav_mode,
            recent,
        ) {
            Ok(dir) => {
                let msg = format!("已导出回归样本包: {}", dir.display());
                self.status_toast = Some("已导出回归样本包".into());
                self.push_log(format!("[DIAG] {msg}"));
                open_in_finder(&dir);
            }
            Err(err) => {
                self.status_toast = Some(format!("导出失败: {err}"));
            }
        }
    }

    // ── Sidebar (`196px`) ─────────────────────────────────────────────────────

    fn render_sidebar(&self, cx: &mut Context<Self>) -> Div {
        let running = self.is_running();
        let transport_short = compact_transport_badge(&self.transport_label);
        let fps = self.viewport.read(cx).fps();
        let fps_text = if fps > 0.5 {
            format!("{fps:.0} FPS")
        } else {
            "IDLE".into()
        };
        let has_icon = self.app_icon_path.is_file();

        let make_group = |title: &'static str, tabs: &'static [Tab], cx: &mut Context<Self>| {
            let mut g = div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .px(px(8.0))
                        .pt(px(4.0))
                        .pb(px(2.0))
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(text_muted())
                        .child(title),
                );
            for &tab in tabs {
                let active = self.active_tab == tab;
                let btn = div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "nav-tab-{}",
                        tab.label()
                    ))))
                    .px(px(11.0))
                    .py(px(8.0))
                    .rounded(px(9.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .text_sm()
                    .font_weight(if active {
                        FontWeight::EXTRA_BOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .bg(if active { ahoge_gold() } else { bg_chrome() })
                    .text_color(if active { ink_outline() } else { text_secondary() })
                    .border_2()
                    .border_color(if active { ink_outline() } else { bg_chrome() })
                    .when(active, |d| d.shadow(comic_shadow(2.0)))
                    .hover(|s| s.bg(if active { ahoge_gold() } else { bg_hover() }))
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        this.switch_tab(tab, cx);
                        cx.notify();
                    }))
                    .child(div().text_sm().child(tab.icon()))
                    .child(tab.label());
                g = g.child(btn);
            }
            g
        };

        let core_group = make_group("核心作业", Tab::CORE, cx);
        let sys_group = make_group("配置与诊断", Tab::SYSTEM, cx);

        div()
            .w(px(196.0))
            .h_full()
            .bg(bg_chrome())
            .border_r_2()
            .border_color(ink_outline())
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            // Brand header (`32×32` Q-Saber sticker + `FGA` + `APRIL EDITION`)
            .child(
                div()
                    .pb(px(10.0))
                    .border_b_2()
                    .border_color(border_divider())
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .child(
                        div()
                            .w(px(34.0))
                            .h(px(34.0))
                            .rounded(px(8.0))
                            .bg(ahoge_gold())
                            .border_2()
                            .border_color(ink_outline())
                            .shadow(comic_shadow(2.0))
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(has_icon, |d| {
                                d.child(img(self.app_icon_path.clone()).size_full())
                            })
                            .when(!has_icon, |d| {
                                d.child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::EXTRA_BOLD)
                                        .text_color(ink_outline())
                                        .child("FGA"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .text_base()
                                            .font_weight(FontWeight::EXTRA_BOLD)
                                            .text_color(ink_outline())
                                            .child("FGA"),
                                    )
                                    .child(badge("APRIL", ahoge_gold(), ink_outline())),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(text_muted())
                                    .child("APRIL EDITION"),
                            ),
                    ),
            )
            // Grouped navigation rail
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(core_group)
                    .child(sys_group),
            )
            // Bottom clickable device status card -> jumps to Config -> Engine
            .child(
                div()
                    .id("sidebar-device-card")
                    .bg(bg_surface())
                    .border_2()
                    .border_color(ink_outline())
                    .rounded(px(10.0))
                    .shadow(comic_shadow(2.0))
                    .p(px(10.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(bg_hover()))
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.config_subtab = ConfigSubTab::Engine;
                        this.switch_tab(Tab::Config, cx);
                        cx.notify();
                    }))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(if running {
                                        accent_green()
                                    } else {
                                        text_primary()
                                    })
                                    .child(if running { "● 运行中" } else { "○ 待机" }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(accent_blue())
                                    .child(fps_text),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(text_secondary())
                            .truncate()
                            .child(self.settings.serial.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(text_muted())
                            .truncate()
                            .child(transport_short),
                    ),
            )
    }

    // ── Header (`54px`) ───────────────────────────────────────────────────────

    fn render_header(&self, cx: &mut Context<Self>) -> Div {
        let running = self.is_running();
        let recording = self.is_recording();

        let (pill_label, pill_bg, pill_fg) = if recording {
            ("手打录制中", red_bg(), accent_red())
        } else if running {
            match self.run_kind {
                RunKind::Pipeline => ("一条龙运行中", green_bg(), accent_green()),
                RunKind::AutoRaise => ("自动养成中", amber_bg(), accent_amber()),
                RunKind::CeBomb => ("搓丸子中", amber_bg(), accent_amber()),
                RunKind::DexScan => ("图鉴扫描中", bg_accent_tint(), accent_blue()),
                RunKind::MysticCodeScan => ("礼装扫描中", bg_accent_tint(), accent_blue()),
                _ => ("自动运行中", green_bg(), accent_green()),
            }
        } else if self.last_stop_reason.is_some() {
            ("异常停机", red_bg(), accent_red())
        } else {
            ("待机就绪", bg_elevated(), text_secondary())
        };

        let telemetry = if recording {
            format!(
                "已捕获 {} 次点击 · {} 帧关键画面{}",
                self.rec_taps,
                self.rec_keyframes,
                self.rec_touch_device
                    .as_deref()
                    .map(|d| format!(" · {d}"))
                    .unwrap_or_default()
            )
        } else if let Some(t) = &self.last_tick {
            format!(
                "T{} · {} · {} · {:.0}ms",
                t.n,
                t.state,
                t.screen.as_str(),
                t.elapsed_ms
            )
        } else {
            format!(
                "账号: {} · {}",
                self.story_progress.active_account(),
                self.preview_status
            )
        };

        let rec_btn = if recording {
            secondary_button("■ 停止录制", true)
                .id("hdr-stop-rec")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.stop_active_worker();
                    cx.notify();
                }))
        } else {
            secondary_button("● 录制手打", false)
                .id("hdr-start-rec")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.start_manual_recording(cx);
                    cx.notify();
                }))
        };

        let cta = if running {
            primary_button("■ 停止运行", accent_red(), rgb(0xFFFFFF))
                .id("cta-stop")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.stop_active_worker();
                    cx.notify();
                }))
        } else {
            primary_button("▶ 启动", accent_green(), rgb(0xFFFFFF))
                .id("cta-start")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    match this.active_tab {
                        Tab::Pipeline => {
                            let pcfg = this.pipeline_cfg.clone();
                            this.start_scene(false, Some(pcfg), cx);
                        }
                        Tab::AutoRaise => this.start_auto_raise(cx),
                        Tab::CeBomb => this.start_ce_bomb(cx),
                        _ => this.start_scene(false, None, cx),
                    }
                    cx.notify();
                }))
        };

        div()
            .h(px(54.0))
            .w_full()
            .bg(bg_surface())
            .border_b_2()
            .border_color(ink_outline())
            .px(px(16.0))
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_color(text_primary())
                            .child(self.active_tab.label()),
                    )
                    .child(badge(pill_label, pill_bg, pill_fg))
                    .child(
                        div()
                            .text_xs()
                            .text_color(text_muted())
                            .truncate()
                            .child(telemetry),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .when_some(self.status_toast.clone(), |d, toast| {
                        d.child(badge(toast, amber_bg(), accent_amber()))
                    })
                    .when(!running || recording, |d| d.child(rec_btn))
                    .child(cta),
            )
    }

    // ── Tab 1: Dashboard (控制台) ──────────────────────────────────────────────

    fn render_dashboard(&self, cx: &mut Context<Self>) -> AnyElement {
        let toolbar = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        secondary_button(
                            if self.settings.tap_passthrough {
                                "点按透传: 开"
                            } else {
                                "点按透传: 关"
                            },
                            self.settings.tap_passthrough,
                        )
                        .id("btn-tap-passthrough")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.settings.tap_passthrough = !this.settings.tap_passthrough;
                            this.save_settings();
                            this.sync_viewport_passthrough(cx);
                            cx.notify();
                        })),
                    )
                    .child(
                        secondary_button("单帧识别", false)
                            .id("btn-single-shot")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.start_scene(true, None, cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        secondary_button("导出回归包", false)
                            .id("btn-export-reg")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.export_regression_now();
                                cx.notify();
                            })),
                    )
                    .child(
                        secondary_button("重连画面", false)
                            .id("btn-reconnect-preview")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.start_idle_preview(cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                secondary_button(
                    if self.settings.show_log_drawer {
                        "收起实时动态"
                    } else {
                        "展开实时动态"
                    },
                    self.settings.show_log_drawer,
                )
                .id("btn-toggle-drawer")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.settings.show_log_drawer = !this.settings.show_log_drawer;
                    this.save_settings();
                    cx.notify();
                })),
            );

        let mut left_col = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(toolbar.flex_shrink_0())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h(px(300.0))
                    .overflow_hidden()
                    .child(self.viewport.clone()),
            );

        if self.settings.show_log_drawer {
            let mut log_rows = div()
                .flex_1()
                .min_h_0()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .text_xs()
                .text_color(text_secondary());
            for line in self.logs.iter().rev().take(6).rev() {
                let color = if line.contains("[ERROR]") || line.contains("stop=") {
                    accent_red()
                } else if line.contains("[DIAG]") || line.contains("[REC]") {
                    accent_amber()
                } else {
                    text_secondary()
                };
                log_rows = log_rows.child(
                    div()
                        .flex_shrink_0()
                        .h(px(16.0))
                        .whitespace_nowrap()
                        .text_color(color)
                        .child(truncate_chars(line, 110)),
                );
            }
            left_col = left_col.child(
                div()
                    .flex_shrink_0()
                    .w_full()
                    .min_w_0()
                    .h(px(144.0))
                    .bg(bg_surface())
                    .border_2()
                    .border_color(ink_outline())
                    .rounded(px(10.0))
                    .shadow(comic_shadow(2.0))
                    .p(px(10.0))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::EXTRA_BOLD)
                                    .text_color(ink_outline())
                                    .child("实时动态"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(text_muted())
                                    .child(format!("共 {} 条", self.logs.len())),
                            ),
                    )
                    .child(log_rows),
            );
        }

        let right_col = self.render_mission_sidebar(cx);

        div()
            .flex_1()
            .size_full()
            .p(px(14.0))
            .flex()
            .gap(px(14.0))
            .overflow_hidden()
            .child(left_col)
            .child(right_col)
            .into_any_element()
    }

    fn render_battle_script_box(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let raw = self.settings.battle_script.trim();
        let (status_color, status_text) = if raw.is_empty() {
            (text_muted(), "全自动 Lookahead 模式".to_string())
        } else {
            match describe_battle_script(raw) {
                Ok(summary) => (accent_green(), format!("✓ {summary} · 剧本结束后自动补刀")),
                Err(err) => (accent_red(), format!("✕ {err} (无法启动)")),
            }
        };

        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(text_secondary())
                            .child("固定战斗剧本 (FGA 轴，留空全自动):"),
                    )
                    .when(!raw.is_empty(), |d| {
                        d.child(
                            secondary_button("清空", false)
                                .id("battle-script-clear")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.settings.battle_script.clear();
                                    this.battle_script_input.update(cx, |inp, cx| {
                                        inp.set_value(String::new(), cx);
                                    });
                                    this.save_settings();
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(self.battle_script_input.clone())
            .when(!raw.is_empty(), |d| d.child(
                secondary_button(if self.settings.allow_axis_fallback { "断轴后自动接管" } else { "断轴时暂停" }, false)
                    .id("axis-mode").on_click(cx.listener(|this, _, _, cx| {
                        this.settings.allow_axis_fallback = !this.settings.allow_axis_fallback;
                        this.save_settings();
                        cx.notify();
                    }))
            ))
            .child(div().flex().gap(px(6.)).items_center()
                .child(div().text_xs().child(format!("补体力上限 {} 次", self.settings.refill_limit)))
                .child(secondary_button("−", false).id("refill-less").on_click(cx.listener(|this, _, _, cx| {
                    this.settings.refill_limit = this.settings.refill_limit.saturating_sub(1);
                    this.save_settings();
                    cx.notify();
                })))
                .child(secondary_button("+", false).id("refill-more").on_click(cx.listener(|this, _, _, cx| {
                    this.settings.refill_limit = this.settings.refill_limit.saturating_add(1);
                    this.save_settings();
                    cx.notify();
                }))))
            .child(
                div()
                    .text_xs()
                    .text_color(status_color)
                    .child(status_text),
            )
    }

    fn render_mission_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mode = self.settings.nav_mode;

        let mode_row = div()
            .flex()
            .flex_wrap()
            .gap(px(6.0))
            .child(
                secondary_button("主线推图", mode == QuestNavMode::MainStory)
                    .id("mode-main-story")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.settings.nav_mode = QuestNavMode::MainStory;
                        this.save_settings();
                        cx.notify();
                    })),
            )
            .child(
                secondary_button("迦勒底之门", mode == QuestNavMode::ChaldeaGate)
                    .id("mode-chaldea")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.settings.nav_mode = QuestNavMode::ChaldeaGate;
                        this.save_settings();
                        cx.notify();
                    })),
            )
            .child(
                secondary_button("自由周回", mode == QuestNavMode::FreeFarm)
                    .id("mode-free-farm")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.settings.nav_mode = QuestNavMode::FreeFarm;
                        this.save_settings();
                        cx.notify();
                    })),
            )
            .child(
                secondary_button("冠位戴冠战", mode == QuestNavMode::GrandDuel)
                    .id("mode-grand-duel")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.settings.nav_mode = QuestNavMode::GrandDuel;
                        this.save_settings();
                        cx.notify();
                    })),
            );

        let mode_body = match mode {
            QuestNavMode::MainStory => {
                let chapters = self.story_progress.chapters();
                let cur_war = self.story_progress.current().map(|(c, _, _)| c.war_id);
                let cur_ch_idx = cur_war
                    .and_then(|w| chapters.iter().position(|c| c.war_id == w))
                    .unwrap_or(0);
                let cur_ch_label = chapters
                    .get(cur_ch_idx)
                    .map(|c| {
                        if !c.name.is_empty() && c.name != "-" {
                            c.name.clone()
                        } else {
                            c.long_name.clone()
                        }
                    })
                    .unwrap_or_else(|| "未加载章节".into());

                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                secondary_button("◀ 上章", false)
                                    .id("story-ch-prev")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        let chs = this.story_progress.chapters();
                                        if chs.is_empty() {
                                            return;
                                        }
                                        let cur = this
                                            .story_progress
                                            .current()
                                            .and_then(|(c, _, _)| {
                                                chs.iter().position(|x| x.war_id == c.war_id)
                                            })
                                            .unwrap_or(0);
                                        let prev = cur.saturating_sub(1);
                                        let war = chs[prev].war_id;
                                        this.story_progress.set_position(war, 0, 0);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(text_primary())
                                    .truncate()
                                    .child(cur_ch_label),
                            )
                            .child(
                                secondary_button("下章 ▶", false)
                                    .id("story-ch-next")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        let chs = this.story_progress.chapters();
                                        if chs.is_empty() {
                                            return;
                                        }
                                        let cur = this
                                            .story_progress
                                            .current()
                                            .and_then(|(c, _, _)| {
                                                chs.iter().position(|x| x.war_id == c.war_id)
                                            })
                                            .unwrap_or(0);
                                        let next = (cur + 1).min(chs.len().saturating_sub(1));
                                        let war = chs[next].war_id;
                                        this.story_progress.set_position(war, 0, 0);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(text_secondary())
                            .child(format!("进度: {}", self.story_progress.summary_label())),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(6.0))
                            .child(
                                secondary_button("← 上一节", false)
                                    .id("story-prev")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.story_progress.step_quest(-1);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                secondary_button("下一节 →", false)
                                    .id("story-next")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.story_progress.step_quest(1);
                                        cx.notify();
                                    })),
                            ),
                    )
            }
            QuestNavMode::ChaldeaGate => {
                let scope = self.settings.chaldea_gate_scope;
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_xs()
                            .text_color(text_secondary())
                            .child("清本范围:"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.0))
                            .child(
                                secondary_button("强化 + 幕间", scope == ChaldeaGateScope::Both)
                                    .id("cg-both")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.settings.chaldea_gate_scope = ChaldeaGateScope::Both;
                                        this.save_settings();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                secondary_button("仅强化", scope == ChaldeaGateScope::RankUpOnly)
                                    .id("cg-rankup")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.settings.chaldea_gate_scope =
                                            ChaldeaGateScope::RankUpOnly;
                                        this.save_settings();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                secondary_button(
                                    "仅幕间",
                                    scope == ChaldeaGateScope::InterludeOnly,
                                )
                                .id("cg-interlude")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.settings.chaldea_gate_scope =
                                        ChaldeaGateScope::InterludeOnly;
                                    this.save_settings();
                                    cx.notify();
                                })),
                            ),
                    )
            }
            QuestNavMode::FreeFarm => div()
                .flex()
                .flex_col()
                .gap(px(7.0))
                .child(
                    div()
                        .text_xs()
                        .text_color(text_secondary())
                        .child("目标关卡关键词:"),
                )
                .child(self.farm_keyword_input.clone())
                .child(
                    div()
                        .text_xs()
                        .text_color(text_secondary())
                        .child("指定周回助战:"),
                )
                .child(self.farm_support_input.clone())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .text_color(text_secondary())
                                .child({
                                    let done = self
                                        .last_tick
                                        .as_ref()
                                        .map(|t| t.quests_completed)
                                        .unwrap_or(0);
                                    let max_runs = self.settings.farm_max_runs;
                                    if done > 0 || self.is_running() {
                                        if max_runs > 0 {
                                            format!("场次进度: 已完成 {done} / {max_runs} 场")
                                        } else {
                                            format!("场次进度: 已完成 {done} 场 (无限)")
                                        }
                                    } else {
                                        format!("目标场次: {max_runs} (0=无限)")
                                    }
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(4.0))
                                .child(
                                    secondary_button("-1", false)
                                        .id("farm-runs-dec")
                                        .on_click(cx.listener(|this, _ev, _window, cx| {
                                            this.settings.farm_max_runs =
                                                this.settings.farm_max_runs.saturating_sub(1);
                                            this.save_settings();
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    secondary_button("+1", false)
                                        .id("farm-runs-inc")
                                        .on_click(cx.listener(|this, _ev, _window, cx| {
                                            this.settings.farm_max_runs =
                                                this.settings.farm_max_runs.saturating_add(1);
                                            this.save_settings();
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    secondary_button("+5", false)
                                        .id("farm-runs-inc5")
                                        .on_click(cx.listener(|this, _ev, _window, cx| {
                                            this.settings.farm_max_runs =
                                                this.settings.farm_max_runs.saturating_add(5);
                                            this.save_settings();
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .text_color(text_secondary())
                                .child(format!("苹果: {}", self.settings.apple_policy.label())),
                        )
                        .child(
                            secondary_button("切换苹果 ↻", false)
                                .id("farm-apple-cycle")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    let all = ApplePolicy::ALL;
                                    let idx = all
                                        .iter()
                                        .position(|&p| p == this.settings.apple_policy)
                                        .unwrap_or(0);
                                    this.settings.apple_policy = all[(idx + 1) % all.len()];
                                    this.save_settings();
                                    cx.notify();
                                })),
                        ),
                )
                .child({
                    let acct = self.story_progress.active_account().to_string();
                    let owned_mcs = self.roster_cache.owned_mystic_codes(&acct);
                    let mc_label = match self.settings.preferred_mystic_code_id {
                        Some(id) => owned_mcs
                            .iter()
                            .find(|m| m.id == id)
                            .map(|m| format!("指定: {} Lv.{}", m.name, m.level))
                            .unwrap_or_else(|| format!("指定: #{id}")),
                        None if self.settings.auto_switch_mystic_code => "自动最优".to_string(),
                        None => "保持游戏当前".to_string(),
                    };
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .text_color(text_secondary())
                                .child(format!("礼装: {mc_label}")),
                        )
                        .child(
                            secondary_button("切换礼装 ↻", self.settings.preferred_mystic_code_id.is_some())
                                .id("farm-mc-cycle")
                                .on_click(cx.listener(move |this, _ev, _window, cx| {
                                    let acct = this.story_progress.active_account().to_string();
                                    let mcs = this.roster_cache.owned_mystic_codes(&acct);
                                    if mcs.is_empty() {
                                        this.settings.preferred_mystic_code_id = None;
                                    } else {
                                        this.settings.preferred_mystic_code_id = match this.settings.preferred_mystic_code_id {
                                            None => Some(mcs[0].id),
                                            Some(cur) => {
                                                let pos = mcs.iter().position(|m| m.id == cur);
                                                match pos {
                                                    Some(i) if i + 1 < mcs.len() => Some(mcs[i + 1].id),
                                                    _ => None,
                                                }
                                            }
                                        };
                                    }
                                    this.save_settings();
                                    cx.notify();
                                })),
                        )
                })
                .child(self.render_battle_script_box(cx)),
            QuestNavMode::GrandDuel => div()
                .flex()
                .flex_col()
                .gap(px(7.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .text_color(text_secondary())
                                .child(format!("苹果: {}", self.settings.apple_policy.label())),
                        )
                        .child(
                            secondary_button("切换苹果 ↻", false)
                                .id("farm-apple-cycle")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    let all = ApplePolicy::ALL;
                                    let idx = all
                                        .iter()
                                        .position(|&p| p == this.settings.apple_policy)
                                        .unwrap_or(0);
                                    this.settings.apple_policy = all[(idx + 1) % all.len()];
                                    this.save_settings();
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(text_secondary())
                        .child("逐关解锁并首通冠位钻研战 I~VII，全部打完后自动停机（不进入认定战）。"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(text_secondary())
                        .child("指定助战 (可选，留空按默认):"),
                )
                .child(self.farm_support_input.clone())
                .child(self.render_battle_script_box(cx))
                .child(
                    div()
                        .text_xs()
                        .text_color(text_secondary())
                        .child({
                            let done = self
                                .last_tick
                                .as_ref()
                                .map(|t| t.quests_completed)
                                .unwrap_or(0);
                            format!("本轮已通关: {done} 关 · 战后自动关闭连刷返回列表")
                        }),
                ),
        };

        let (mission_outer, mission_body) = comic_banded_card(
            "当前作业",
            amber_bg(),
            ink_outline(),
            Some(badge(
                match mode {
                    QuestNavMode::MainStory => "主线".to_string(),
                    QuestNavMode::ChaldeaGate => "迦勒底之门".to_string(),
                    QuestNavMode::FreeFarm => {
                        let done = self
                            .last_tick
                            .as_ref()
                            .map(|t| t.quests_completed)
                            .unwrap_or(0);
                        let max_runs = self.settings.farm_max_runs;
                        if done > 0 || self.is_running() {
                            if max_runs > 0 {
                                format!("周回 {done}/{max_runs}")
                            } else {
                                format!("周回 {done}场")
                            }
                        } else {
                            "周回".to_string()
                        }
                    }
                    QuestNavMode::GrandDuel => {
                        let done = self
                            .last_tick
                            .as_ref()
                            .map(|t| t.quests_completed)
                            .unwrap_or(0);
                        if done > 0 || self.is_running() {
                            format!("戴冠战 {done}关")
                        } else {
                            "戴冠战".to_string()
                        }
                    }
                },
                bg_surface(),
                ink_outline(),
            )),
        );
        let mission_card = mission_outer.child(mission_body.child(mode_row).child(mode_body));

        let mut col = div()
            .id("mission-sidebar")
            .w(px(352.0))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(mission_card.flex_shrink_0());

        if let Some(reason) = &self.last_stop_reason {
            let (err_outer, err_body) = comic_banded_card(
                "异常停机",
                red_bg(),
                accent_red(),
                Some(badge(reason.clone(), bg_surface(), accent_red())),
            );
            col = col.child(
                err_outer.child(
                    err_body
                        .child(
                            div()
                                .text_xs()
                                .text_color(text_secondary())
                                .child("自动化已触发安全熔断。可导出回归样本包或查看 logs/latest.log 定位画面。"),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(6.0))
                                .child(
                                    secondary_button("导出回归包", false)
                                        .id("err-export-reg")
                                        .on_click(cx.listener(|this, _ev, _window, cx| {
                                            this.export_regression_now();
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    secondary_button("打开 logs/", false)
                                        .id("err-open-logs")
                                        .on_click(cx.listener(|this, _ev, _window, _cx| {
                                            open_in_finder(&this.root.join("logs"));
                                        })),
                                ),
                        ),
                ),
            );
        }

        // Rich Battle Visual HUD card
        col.child(self.render_battle_hud_card())
    }

    fn render_battle_hud_card(&self) -> Div {
        let turn_badge = self.last_tick.as_ref().map(|t| {
            badge(
                format!("Turn {}", t.battle_turn),
                bg_surface(),
                accent_blue(),
            )
        });
        let (outer, mut body) =
            comic_banded_card("战斗视觉 HUD", bg_accent_tint(), accent_blue(), turn_badge);

        let Some(tick) = &self.last_tick else {
            return outer.child(body.child(
                div()
                    .text_xs()
                    .text_color(text_muted())
                    .child("启动任务或点击「单帧识别」后，此处将实时显示波次、敌方 HP 血条、己方 NP 充能、3×3 技能冷却、5 张手牌色块与出卡规划。"),
            ));
        };

        body = body.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .text_xs()
                .text_color(text_secondary())
                .child(format!("状态: {} · {}", tick.state, tick.screen.as_str()))
                .child(format!("动作: {}", tick.act)),
        );

        let active_hud = tick.battle_hud.as_ref().or_else(|| {
            self.cached_battle_hud_tick
                .as_ref()
                .and_then(|t| t.battle_hud.as_ref())
        });
        let active_plan = tick.plan_summary.as_ref().or_else(|| {
            self.cached_plan_tick
                .as_ref()
                .and_then(|t| t.plan_summary.as_ref())
        });

        if let Some(hud) = active_hud {
            // Wave + Enemy HP bars
            let mut enemy_row = div().flex().gap(px(6.0));
            let max_hp = hud.enemy_hp.iter().copied().max().unwrap_or(1).max(1);
            for i in 0..3 {
                let hp = hud.enemy_hp[i];
                let (cur_np, max_np) = hud.enemy_np[i];
                let ratio = if hp > 0 {
                    (hp as f32 / max_hp as f32).clamp(0.08, 1.0)
                } else {
                    0.0
                };
                let bar_px = ratio * 84.0;
                enemy_row = enemy_row.child(
                    div()
                        .flex_1()
                        .p(px(6.0))
                        .rounded(px(7.0))
                        .bg(bg_elevated())
                        .border_1()
                        .border_color(border_subtle())
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_xs()
                                .child(
                                    div()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(text_primary())
                                        .child(format!("敌{}", i + 1)),
                                )
                                .child(
                                    div()
                                        .text_color(text_muted())
                                        .child(if max_np > 0 {
                                            format!("{cur_np}/{max_np}")
                                        } else {
                                            "-".into()
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(if hp > 0 { accent_red() } else { text_muted() })
                                .child(if hp > 0 {
                                    format!("{hp}")
                                } else {
                                    "已击倒".into()
                                }),
                        )
                        .child(
                            div()
                                .w(px(84.0))
                                .h(px(5.0))
                                .rounded(px(3.0))
                                .bg(border_divider())
                                .overflow_hidden()
                                .child(
                                    div()
                                        .w(px(bar_px))
                                        .h_full()
                                        .bg(accent_red()),
                                ),
                        ),
                );
            }

            // Servant NP bars + 3x3 skills
            let mut ally_col = div().flex().flex_col().gap(px(6.0));
            for s in 0..3 {
                let np = hud.servant_np[s];
                let ready = hud.hougu_ready[s] || np >= 100;
                let fill_px = if np > 0 {
                    ((np as f32 / 100.0).clamp(0.0, 1.0)) * 120.0
                } else {
                    0.0
                };
                let name = if hud.field_servants[s] > 0 {
                    self.servant_display_name(hud.field_servants[s])
                } else {
                    format!("前排 #{}", s + 1)
                };

                let mut sk_row = div().flex().gap(px(4.0));
                for j in 0..3 {
                    let cd = hud.skill_cooldowns[s][j];
                    let sk_ready = hud.skills_ready[s][j] && cd == 0;
                    let (lbl, sbg, sfg) = if sk_ready {
                        (format!("S{}", j + 1), green_bg(), accent_green())
                    } else if cd > 0 {
                        (format!("CD{cd}"), amber_bg(), accent_amber())
                    } else {
                        (format!("S{}", j + 1), bg_elevated(), text_muted())
                    };
                    sk_row = sk_row.child(
                        div()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(5.0))
                            .bg(sbg)
                            .border_1()
                            .border_color(border_subtle())
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(sfg)
                            .child(lbl),
                    );
                }

                ally_col = ally_col.child(
                    div()
                        .p(px(6.0))
                        .rounded(px(7.0))
                        .bg(bg_elevated())
                        .border_1()
                        .border_color(if ready { ink_outline() } else { border_subtle() })
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(text_primary())
                                        .truncate()
                                        .child(name),
                                )
                                .child(sk_row),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .w(px(120.0))
                                        .h(px(6.0))
                                        .rounded(px(3.0))
                                        .bg(border_divider())
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .w(px(fill_px))
                                                .h_full()
                                                .bg(if ready {
                                                    ahoge_gold()
                                                } else {
                                                    accent_blue()
                                                }),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(if ready {
                                            accent_amber()
                                        } else {
                                            accent_blue()
                                        })
                                        .child(if np >= 0 {
                                            if ready {
                                                format!("NP {np}% ★")
                                            } else {
                                                format!("NP {np}%")
                                            }
                                        } else if ready {
                                            "宝具就绪 ★".into()
                                        } else {
                                            "NP -".into()
                                        }),
                                ),
                        ),
                );
            }

            // 5 Command cards
            let mut card_row = div().flex().gap(px(5.0));
            for i in 0..5 {
                let (lbl, cbg) = match hud.card_colors[i] {
                    0 => ("Arts", card_arts()),
                    1 => ("Quick", card_quick()),
                    2 => ("Buster", card_buster()),
                    _ => ("—", border_subtle()),
                };
                card_row = card_row.child(
                    div()
                        .flex_1()
                        .py(px(3.0))
                        .rounded(px(6.0))
                        .bg(cbg)
                        .border_1()
                        .border_color(ink_outline())
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(0xFFFFFF))
                        .child(lbl),
                );
            }

            body = body
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(ink_outline())
                                .child("敌方波次与血量"),
                        )
                        .child(badge(
                            format!("Wave {}/{}", hud.stage, hud.stage_total),
                            amber_bg(),
                            accent_amber(),
                        )),
                )
                .child(enemy_row)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(ink_outline())
                        .child("前排充能与技能"),
                )
                .child(ally_col)
                .child(card_row);
        }

        if let Some(plan) = active_plan {
            body = body.child(
                div()
                    .p(px(8.0))
                    .rounded(px(8.0))
                    .bg(amber_bg())
                    .border_1()
                    .border_color(ink_outline())
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(accent_purple())
                    .child(format!(
                        "出卡规划: {} ({}) · 预计击杀 {} · 预计伤害 {}",
                        plan.cards, plan.chain_label, plan.expected_kills, plan.expected_damage
                    )),
            );
        }

        outer.child(body)
    }

    // ── Tab 2: Pipeline (一条龙) ───────────────────────────────────────────────

    fn render_pipeline(&self, cx: &mut Context<Self>) -> AnyElement {
        let acct = self.story_progress.active_account().to_string();
        let now = now_unix_secs();

        let mut task_list = div().flex().flex_col().gap(px(10.0));
        for (idx, task) in self.pipeline_cfg.tasks.iter().enumerate() {
            let rec = self.run_records.get(&acct, &task.id);
            let done_today =
                task.daily_once && self.run_records.is_done_today(&acct, &task.id, now);
            let status_text = if done_today {
                "今日已完成".to_string()
            } else if let Some(r) = rec {
                format!(
                    "{} ({}/{})",
                    r.status.label(),
                    r.completed_runs,
                    r.target_runs
                )
            } else {
                "未运行".to_string()
            };

            let row = comic_card()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    secondary_button(
                                        if task.enabled {
                                            "✓ 已启用"
                                        } else {
                                            "○ 未启用"
                                        },
                                        task.enabled,
                                    )
                                    .id(ElementId::Name(SharedString::from(format!(
                                        "pipe-toggle-{idx}"
                                    ))))
                                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                                        if let Some(t) = this.pipeline_cfg.tasks.get_mut(idx) {
                                            t.enabled = !t.enabled;
                                            this.save_pipeline();
                                            cx.notify();
                                        }
                                    })),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(text_primary())
                                        .child(task.kind.label()),
                                )
                                .when(task.daily_once, |d| {
                                    d.child(badge("每日一次", amber_bg(), accent_amber()))
                                }),
                        )
                        .child(badge(
                            status_text,
                            if done_today {
                                green_bg()
                            } else {
                                bg_elevated()
                            },
                            if done_today {
                                accent_green()
                            } else {
                                text_secondary()
                            },
                        )),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(text_muted())
                        .child(task.kind.description()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div().text_xs().text_color(text_secondary()).child(format!(
                                "目标场次: {} | 苹果: {}",
                                task.target_runs,
                                task.apple_policy.label()
                            )),
                        )
                        .child(
                            secondary_button("-1", false)
                                .id(ElementId::Name(SharedString::from(format!(
                                    "pipe-dec-{idx}"
                                ))))
                                .on_click(cx.listener(move |this, _ev, _window, cx| {
                                    if let Some(t) = this.pipeline_cfg.tasks.get_mut(idx) {
                                        t.target_runs = t.target_runs.saturating_sub(1);
                                        this.save_pipeline();
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(
                            secondary_button("+1", false)
                                .id(ElementId::Name(SharedString::from(format!(
                                    "pipe-inc-{idx}"
                                ))))
                                .on_click(cx.listener(move |this, _ev, _window, cx| {
                                    if let Some(t) = this.pipeline_cfg.tasks.get_mut(idx) {
                                        t.target_runs = t.target_runs.saturating_add(1);
                                        this.save_pipeline();
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(
                            secondary_button("+5", false)
                                .id(ElementId::Name(SharedString::from(format!(
                                    "pipe-inc5-{idx}"
                                ))))
                                .on_click(cx.listener(move |this, _ev, _window, cx| {
                                    if let Some(t) = this.pipeline_cfg.tasks.get_mut(idx) {
                                        t.target_runs = t.target_runs.saturating_add(5);
                                        this.save_pipeline();
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(
                            secondary_button("切换苹果 ↻", false)
                                .id(ElementId::Name(SharedString::from(format!(
                                    "pipe-apple-{idx}"
                                ))))
                                .on_click(cx.listener(move |this, _ev, _window, cx| {
                                    if let Some(t) = this.pipeline_cfg.tasks.get_mut(idx) {
                                        let all = ApplePolicy::ALL;
                                        let pos = all
                                            .iter()
                                            .position(|&p| p == t.apple_policy)
                                            .unwrap_or(0);
                                        t.apple_policy = all[(pos + 1) % all.len()];
                                        this.save_pipeline();
                                        cx.notify();
                                    }
                                })),
                        ),
                );
            task_list = task_list.child(row);
        }

        div()
            .id("tab-pipeline")
            .flex_1()
            .size_full()
            .overflow_y_scroll()
            .p(px(18.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div().text_sm().text_color(text_secondary()).child(format!(
                            "账号: {acct} · 已启用 {} 项任务 (config/pipeline.json)",
                            self.pipeline_cfg.enabled_count()
                        )),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .child(
                                secondary_button("重置今日记录", false)
                                    .id("pipe-reset-records")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        let acct = this.story_progress.active_account().to_string();
                                        this.run_records.reset_account(&acct);
                                        let _ = this.run_records.save(
                                            &this.root.join("config").join("run_records.json"),
                                        );
                                        this.status_toast = Some("已重置今日运行记录".into());
                                        cx.notify();
                                    })),
                            )
                            .child(
                                primary_button("⚡ 运行一条龙", ahoge_gold(), ink_outline())
                                    .id("pipe-launch")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        let pcfg = this.pipeline_cfg.clone();
                                        this.start_scene(false, Some(pcfg), cx);
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(task_list)
            .into_any_element()
    }

    // ── Tab 3: Auto-Raise (自动养成) ──────────────────────────────────────────

    fn render_auto_raise(&self, cx: &mut Context<Self>) -> AnyElement {
        let cfg = &self.auto_raise_cfg;
        let live = &self.auto_raise_live;
        let acct = self.story_progress.active_account();
        let dex_vec = self.roster_cache.dex_servants(acct);
        let has_dex = !dex_vec.is_empty();
        let dex_set: HashSet<i32> = dex_vec.iter().copied().collect();

        let mut skill_steppers = div().flex().flex_wrap().items_center().gap(px(10.0));
        for sk_idx in 0..3 {
            let val = cfg.target_skills[sk_idx];
            skill_steppers = skill_steppers.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(text_secondary())
                            .child(format!("技能{}: Lv.{val}", sk_idx + 1)),
                    )
                    .child(
                        secondary_button("-", false)
                            .id(ElementId::Name(SharedString::from(format!(
                                "ar-sk-dec-{sk_idx}"
                            ))))
                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                this.auto_raise_cfg.target_skills[sk_idx] =
                                    this.auto_raise_cfg.target_skills[sk_idx]
                                        .saturating_sub(1)
                                        .max(1);
                                this.save_auto_raise();
                                cx.notify();
                            })),
                    )
                    .child(
                        secondary_button("+", false)
                            .id(ElementId::Name(SharedString::from(format!(
                                "ar-sk-inc-{sk_idx}"
                            ))))
                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                this.auto_raise_cfg.target_skills[sk_idx] =
                                    (this.auto_raise_cfg.target_skills[sk_idx] + 1).min(9);
                                this.save_auto_raise();
                                cx.notify();
                            })),
                    ),
            );
        }
        skill_steppers = skill_steppers.child(
            secondary_button("一键 9/9/9", false)
                .id("ar-sk-999")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.auto_raise_cfg.target_skills = [9, 9, 9];
                    this.save_auto_raise();
                    cx.notify();
                })),
        );

        let (ctrl_outer, ctrl_body) = comic_banded_card(
            "自动养成参数",
            amber_bg(),
            ink_outline(),
            Some(badge(
                format!("强化库 {} 名 · {}", self.enhance_db.len(), cfg.mode_label()),
                bg_surface(),
                accent_blue(),
            )),
        );
        let controls = ctrl_outer.child(
            ctrl_body
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(8.0))
                        .child(
                            secondary_button(
                                if cfg.raise_level {
                                    "✓ 自动升级/再临"
                                } else {
                                    "○ 自动升级/再临"
                                },
                                cfg.raise_level,
                            )
                            .id("ar-toggle-lv")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.auto_raise_cfg.raise_level = !this.auto_raise_cfg.raise_level;
                                this.save_auto_raise();
                                cx.notify();
                            })),
                        )
                        .child(
                            secondary_button(
                                if cfg.raise_skills {
                                    "✓ 自动升技能"
                                } else {
                                    "○ 自动升技能"
                                },
                                cfg.raise_skills,
                            )
                            .id("ar-toggle-sk")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.auto_raise_cfg.raise_skills =
                                    !this.auto_raise_cfg.raise_skills;
                                this.save_auto_raise();
                                cx.notify();
                            })),
                        )
                        .child(
                            secondary_button(
                                if cfg.auto_buy_pure_prism {
                                    "✓ 缺素材自动白方块补货"
                                } else {
                                    "○ 自动白方块补货"
                                },
                                cfg.auto_buy_pure_prism,
                            )
                            .id("ar-toggle-prism")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.auto_raise_cfg.auto_buy_pure_prism =
                                    !this.auto_raise_cfg.auto_buy_pure_prism;
                                this.save_auto_raise();
                                cx.notify();
                            })),
                        )
                        .child(
                            secondary_button(
                                if cfg.continue_on_servant_blocked {
                                    "✓ 卡素材继续下一位"
                                } else {
                                    "○ 卡素材即停机"
                                },
                                cfg.continue_on_servant_blocked,
                            )
                            .id("ar-toggle-cont")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.auto_raise_cfg.continue_on_servant_blocked =
                                    !this.auto_raise_cfg.continue_on_servant_blocked;
                                this.save_auto_raise();
                                cx.notify();
                            })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(text_secondary())
                                .child(format!("目标等级: Lv.{}", cfg.target_level)),
                        )
                        .child(
                            secondary_button("-10", false)
                                .id("ar-lv-dec10")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.auto_raise_cfg.target_level = this
                                        .auto_raise_cfg
                                        .target_level
                                        .saturating_sub(10)
                                        .max(1);
                                    this.save_auto_raise();
                                    cx.notify();
                                })),
                        )
                        .child(
                            secondary_button("-1", false)
                                .id("ar-lv-dec1")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.auto_raise_cfg.target_level = this
                                        .auto_raise_cfg
                                        .target_level
                                        .saturating_sub(1)
                                        .max(1);
                                    this.save_auto_raise();
                                    cx.notify();
                                })),
                        )
                        .child(
                            secondary_button("+1", false)
                                .id("ar-lv-inc1")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.auto_raise_cfg.target_level =
                                        (this.auto_raise_cfg.target_level + 1).min(90);
                                    this.save_auto_raise();
                                    cx.notify();
                                })),
                        )
                        .child(
                            secondary_button("+10", false)
                                .id("ar-lv-inc10")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.auto_raise_cfg.target_level =
                                        (this.auto_raise_cfg.target_level + 10).min(90);
                                    this.save_auto_raise();
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .pl(px(10.0))
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(text_secondary())
                                .child(format!("白方块上限: {}", cfg.max_pure_prisms)),
                        )
                        .child(
                            secondary_button("-20", false)
                                .id("ar-prism-dec")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.auto_raise_cfg.max_pure_prisms =
                                        this.auto_raise_cfg.max_pure_prisms.saturating_sub(20);
                                    this.save_auto_raise();
                                    cx.notify();
                                })),
                        )
                        .child(
                            secondary_button("+20", false)
                                .id("ar-prism-inc")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.auto_raise_cfg.max_pure_prisms =
                                        this.auto_raise_cfg.max_pure_prisms.saturating_add(20);
                                    this.save_auto_raise();
                                    cx.notify();
                                })),
                        ),
                )
                .child(skill_steppers)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_xs()
                                .text_color(text_muted())
                                .child("安全约束：绝不自动喂圣杯 (≤90) / 绝不自动吃传承结晶 (技能≤9)"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_end()
                                .child(
                                    if self.run_kind == RunKind::AutoRaise && self.is_running() {
                                        primary_button("■ 停止自动养成", accent_red(), rgb(0xFFFFFF))
                                            .id("ar-launch")
                                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                                this.stop_active_worker();
                                                cx.notify();
                                            }))
                                    } else {
                                        primary_button("✦ 启动自动养成", ahoge_gold(), ink_outline())
                                            .id("ar-launch")
                                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                                this.start_auto_raise(cx);
                                                cx.notify();
                                            }))
                                    },
                                ),
                        ),
                ),
        );

        // Queue management card (with servant portraits + reorder)
        let mut queue_rows = div().flex().flex_wrap().gap(px(8.0));
        if cfg.queue.is_empty() {
            queue_rows = queue_rows.child(
                div()
                    .text_xs()
                    .text_color(text_muted())
                    .child("队列为空：点击下方从者头像即可加入队列；留空启动则会直接养成游戏内当前已选中的从者。"),
            );
        } else {
            let q_len = cfg.queue.len();
            for (idx, item) in cfg.queue.iter().enumerate() {
                let rec = self.enhance_db.get(item.servant_id);
                let name = rec
                    .map(|r| r.name.clone())
                    .unwrap_or_else(|| format!("#{}", item.servant_id));
                let sub = rec
                    .map(|r| format!("{} · {}", r.class_cn, rarity_stars(r.rarity)))
                    .unwrap_or_else(|| format!("ID {}", item.servant_id));
                let lv = cfg.effective_target_level_for(Some(item), rec);
                let sk = cfg.effective_target_skills_for(Some(item));
                let icon_path = servant_icon_path(&self.root, item.servant_id);

                queue_rows = queue_rows.child(
                    div()
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(10.0))
                        .bg(amber_bg())
                        .border_2()
                        .border_color(ink_outline())
                        .shadow(comic_shadow(2.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .w(px(36.0))
                                .h(px(36.0))
                                .rounded(px(7.0))
                                .bg(bg_surface())
                                .border_1()
                                .border_color(ink_outline())
                                .overflow_hidden()
                                .flex()
                                .items_center()
                                .justify_center()
                                .when_some(icon_path, |d, p| d.child(img(p).size_full()))
                                .when(servant_icon_path(&self.root, item.servant_id).is_none(), |d| {
                                    d.child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::BOLD)
                                            .child(format!("#{}", idx + 1)),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::EXTRA_BOLD)
                                        .text_color(ink_outline())
                                        .child(format!("{}. {name}", idx + 1)),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(text_secondary())
                                        .child(format!(
                                            "{sub} · Lv.{lv} / {}-{}-{}",
                                            sk[0], sk[1], sk[2]
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(3.0))
                                .when(idx > 0, |d| {
                                    d.child(
                                        secondary_button("←", false)
                                            .id(ElementId::Name(SharedString::from(format!(
                                                "ar-q-up-{idx}"
                                            ))))
                                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                                if idx > 0 && idx < this.auto_raise_cfg.queue.len() {
                                                    this.auto_raise_cfg.queue.swap(idx - 1, idx);
                                                    this.save_auto_raise();
                                                    cx.notify();
                                                }
                                            })),
                                    )
                                })
                                .when(idx + 1 < q_len, |d| {
                                    d.child(
                                        secondary_button("→", false)
                                            .id(ElementId::Name(SharedString::from(format!(
                                                "ar-q-dn-{idx}"
                                            ))))
                                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                                if idx + 1 < this.auto_raise_cfg.queue.len() {
                                                    this.auto_raise_cfg.queue.swap(idx, idx + 1);
                                                    this.save_auto_raise();
                                                    cx.notify();
                                                }
                                            })),
                                    )
                                })
                                .child(
                                    secondary_button("×", false)
                                        .id(ElementId::Name(SharedString::from(format!(
                                            "ar-q-rm-{idx}"
                                        ))))
                                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                                            if idx < this.auto_raise_cfg.queue.len() {
                                                this.auto_raise_cfg.queue.remove(idx);
                                                this.save_auto_raise();
                                                cx.notify();
                                            }
                                        })),
                                ),
                        ),
                );
            }
        }
        let queue_card = comic_card()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_color(ink_outline())
                            .child(format!("养成队列 ({} 名)", cfg.queue.len())),
                    )
                    .when(!cfg.queue.is_empty(), |d| {
                        d.child(
                            secondary_button("清空队列", false)
                                .id("ar-q-clear")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.auto_raise_cfg.queue.clear();
                                    this.save_auto_raise();
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(queue_rows);

        // Material requirements ledger (aggregated across queue, respecting raise_level / raise_skills)
        let mat_targets: Vec<(i32, u8, [u8; 3])> = cfg
            .queue
            .iter()
            .map(|t| {
                let rec = self.enhance_db.get(t.servant_id);
                (
                    t.servant_id,
                    cfg.effective_target_level_for(Some(t), rec),
                    cfg.effective_target_skills_for(Some(t)),
                )
            })
            .collect();
        let (total_qp, mat_rows) = self.enhance_db.preview_queue_requirements_scoped(
            &mat_targets,
            cfg.raise_level,
            cfg.raise_skills,
        );
        let total_prisms: u64 = mat_rows
            .iter()
            .filter(|m| m.pure_prism_buyable)
            .map(|m| (m.total_amount as u64) * (m.unit_pure_prisms as u64))
            .sum();

        let (mat_outer, mut mat_body) = comic_banded_card(
            "所需材料总览",
            bg_accent_tint(),
            accent_blue(),
            Some(badge(
                format!(
                    "QP {} · {} 种 · 白方块约 {}",
                    format_qp_cn(total_qp),
                    mat_rows.len(),
                    format_with_commas(total_prisms)
                ),
                bg_surface(),
                accent_blue(),
            )),
        );
        if mat_rows.is_empty() {
            mat_body = mat_body.child(
                div()
                    .text_xs()
                    .text_color(text_muted())
                    .child("在左侧从者图鉴中勾选至少 1 名从者后，此处将实时汇总灵基再临与技能强化所需的全部素材、QP 与白方块估算。"),
            );
        } else {
            let mut mat_grid = div().flex().flex_wrap().gap(px(6.0));
            for m in &mat_rows {
                let m_icon = material_icon_path(&self.root, m.id);
                let has_icon = m_icon.is_some();
                mat_grid = mat_grid.child(
                    div()
                        .w(px(174.0))
                        .p(px(6.0))
                        .rounded(px(8.0))
                        .bg(bg_elevated())
                        .border_1()
                        .border_color(if m.pure_prism_buyable {
                            border_subtle()
                        } else {
                            accent_red()
                        })
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .w(px(34.0))
                                .h(px(34.0))
                                .rounded(px(6.0))
                                .bg(bg_surface())
                                .border_1()
                                .border_color(border_subtle())
                                .overflow_hidden()
                                .flex()
                                .items_center()
                                .justify_center()
                                .when_some(m_icon, |d, p| d.child(img(p).size_full()))
                                .when(!has_icon, |d| {
                                    d.child(
                                        div()
                                            .text_xs()
                                            .text_color(text_muted())
                                            .child("◆"),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(4.0))
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(text_primary())
                                                .truncate()
                                                .child(m.name.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(FontWeight::EXTRA_BOLD)
                                                .text_color(ink_outline())
                                                .child(format!("×{}", m.total_amount)),
                                        ),
                                )
                                .child(if m.pure_prism_buyable {
                                    div()
                                        .text_xs()
                                        .text_color(accent_green())
                                        .child(format!(
                                            "白方块 {}/个 (共 {})",
                                            m.unit_pure_prisms,
                                            m.total_amount * m.unit_pure_prisms
                                        ))
                                } else {
                                    div()
                                        .text_xs()
                                        .text_color(accent_red())
                                        .child("不可白方块兑换")
                                }),
                        ),
                );
            }
            mat_body = mat_body.child(mat_grid);
        }
        let materials_card = mat_outer.child(mat_body);

        // Servant Dex Picker (Rarity + Class Icons + Search + Portrait Grid)
        let mut rarity_row = div().flex().flex_wrap().items_center().gap(px(5.0));
        if has_dex {
            rarity_row = rarity_row.child(
                secondary_button(
                    if self.ar_only_dex {
                        format!("✓ 仅图鉴已召唤 ({})", dex_set.len())
                    } else {
                        format!("○ 仅图鉴已召唤 ({})", dex_set.len())
                    },
                    self.ar_only_dex,
                )
                .id("ar-only-dex")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.ar_only_dex = !this.ar_only_dex;
                    cx.notify();
                })),
            );
        }
        let scanning_dex = self.run_kind == RunKind::DexScan && self.is_running();
        rarity_row = rarity_row.child(
            secondary_button(
                if scanning_dex {
                    "■ 停止扫描图鉴"
                } else {
                    "↻ 扫描账户图鉴"
                },
                scanning_dex,
            )
            .id("ar-scan-dex")
            .on_click(cx.listener(move |this, _ev, _window, cx| {
                if this.run_kind == RunKind::DexScan && this.is_running() {
                    this.stop_active_worker();
                } else {
                    this.start_dex_scan(cx);
                }
                cx.notify();
            })),
        );
        for &rf in RarityFilter::ALL {
            let active = self.ar_rarity == rf;
            rarity_row = rarity_row.child(
                secondary_button(rf.label(), active)
                    .id(ElementId::Name(SharedString::from(format!(
                        "ar-rar-{}",
                        rf.label()
                    ))))
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        this.ar_rarity = rf;
                        cx.notify();
                    })),
            );
        }

        let mut class_row = div().flex().flex_wrap().items_center().gap(px(5.0));
        for &cf in ClassFilter::ALL {
            let active = self.ar_class == cf;
            let c_icon = class_icon_path(&self.root, cf.icon_stem());
            class_row = class_row.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "ar-cls-{}",
                        cf.icon_stem()
                    ))))
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(8.0))
                    .bg(if active { ahoge_gold() } else { bg_elevated() })
                    .border_2()
                    .border_color(if active {
                        ink_outline()
                    } else {
                        border_subtle()
                    })
                    .when(active, |d| d.shadow(comic_shadow(2.0)))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        this.ar_class = cf;
                        cx.notify();
                    }))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .when_some(c_icon, |d, p| d.child(img(p).w(px(16.0)).h(px(16.0))))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(if active {
                                FontWeight::EXTRA_BOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(if active {
                                ink_outline()
                            } else {
                                text_primary()
                            })
                            .child(cf.label()),
                    ),
            );
        }

        let matched: Vec<_> = self
            .enhance_db
            .all()
            .iter()
            .filter(|rec| {
                matches_servant_filters(
                    rec,
                    self.ar_only_dex,
                    has_dex,
                    &dex_set,
                    self.ar_rarity,
                    self.ar_class,
                    &self.ar_search_query,
                )
            })
            .collect();
        let total_matched = matched.len();
        const MAX_GRID: usize = 96;

        let mut picker_grid = div().flex().flex_wrap().gap(px(8.0));
        for rec in matched.into_iter().take(MAX_GRID) {
            let sid = rec.id;
            let q_pos = cfg.queue.iter().position(|t| t.servant_id == sid);
            let selected = q_pos.is_some();
            let icon_p = servant_icon_path(&self.root, sid);
            let has_ic = icon_p.is_some();

            picker_grid = picker_grid.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!("ar-svt-{sid}"))))
                    .w(px(94.0))
                    .p(px(6.0))
                    .rounded(px(9.0))
                    .bg(if selected { amber_bg() } else { bg_elevated() })
                    .border_2()
                    .border_color(if selected {
                        ink_outline()
                    } else {
                        border_subtle()
                    })
                    .when(selected, |d| d.shadow(comic_shadow(2.0)))
                    .hover(|s| s.bg(if selected { amber_bg() } else { bg_hover() }))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        this.toggle_auto_raise_servant(sid);
                        cx.notify();
                    }))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .w(px(54.0))
                            .h(px(54.0))
                            .rounded(px(7.0))
                            .bg(bg_surface())
                            .border_1()
                            .border_color(if selected {
                                ink_outline()
                            } else {
                                border_subtle()
                            })
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when_some(icon_p, |d, p| d.child(img(p).size_full()))
                            .when(!has_ic, |d| {
                                d.child(
                                    div()
                                        .text_xs()
                                        .text_color(text_muted())
                                        .child(format!("#{sid}")),
                                )
                            }),
                    )
                    .child(
                        div()
                            .w_full()
                            .text_xs()
                            .font_weight(if selected {
                                FontWeight::EXTRA_BOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(text_primary())
                            .truncate()
                            .child(rec.name.clone()),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .child(
                                div()
                                    .text_color(if rec.rarity >= 5 {
                                        accent_amber()
                                    } else {
                                        text_muted()
                                    })
                                    .child(format!("{}★", rec.rarity)),
                            )
                            .child(if let Some(pos) = q_pos {
                                div()
                                    .font_weight(FontWeight::EXTRA_BOLD)
                                    .text_color(accent_green())
                                    .child(format!("✓#{}", pos + 1))
                            } else {
                                div()
                                    .text_color(text_muted())
                                    .truncate()
                                    .child(rec.class_cn.clone())
                            }),
                    ),
            );
        }

        let picker_card = comic_card()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_color(ink_outline())
                            .child(format!(
                                "选择养成从者 (匹配 {total_matched} 名{})",
                                if total_matched > MAX_GRID {
                                    format!("，前 {MAX_GRID} 名")
                                } else {
                                    String::new()
                                }
                            )),
                    )
                    .child(div().w(px(240.0)).child(self.ar_search_input.clone())),
            )
            .child(rarity_row.flex_shrink_0())
            .child(class_row.flex_shrink_0())
            .child(
                div()
                    .id("ar-picker-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(picker_grid),
            );

        let mut status_card = comic_card()
            .flex_shrink_0()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .text_color(ink_outline())
                    .child("实时养成进度"),
            )
            .child(div().text_xs().text_color(text_primary()).child(format!(
                "阶段: {} | 从者: {} | Lv.{} | 技能 {}-{}-{} | 已消耗白方块: {}",
                live.stage.label(),
                if live.active_servant_label.is_empty() {
                    "未开始"
                } else {
                    &live.active_servant_label
                },
                live.current_level,
                live.current_skills[0],
                live.current_skills[1],
                live.current_skills[2],
                live.pure_prisms_spent
            )))
            .when(!live.last_detail.is_empty(), |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(text_secondary())
                        .child(live.last_detail.clone()),
                )
            });

        if !live.reports.is_empty() {
            let mut rep_col = div().flex().flex_col().gap(px(3.0));
            for r in &live.reports {
                rep_col = rep_col.child(div().text_xs().text_color(accent_green()).child(r.clone()));
            }
            status_card = status_card.child(rep_col);
        }

        let left_col = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(queue_card.flex_shrink_0())
            .child(picker_card);

        let right_col = div()
            .id("ar-right-scroll")
            .w(px(404.0))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(controls.flex_shrink_0())
            .child(materials_card.flex_shrink_0())
            .child(status_card);

        div()
            .flex_1()
            .size_full()
            .p(px(14.0))
            .flex()
            .gap(px(14.0))
            .overflow_hidden()
            .child(left_col)
            .child(right_col)
            .into_any_element()
    }

    // ── Tab 3.5: CE Bomb (礼装搓丸子) ─────────────────────────────────────────

    fn render_ce_bomb(&self, cx: &mut Context<Self>) -> AnyElement {
        let cfg = &self.ce_bomb_cfg;
        let live = &self.ce_bomb_live;
        let running_bomb = self.run_kind == RunKind::CeBomb && self.is_running();
        let two_stage = cfg.base_mode.is_two_stage();

        let (guide_outer, guide_body) = comic_banded_card(
            "二阶省 QP 搓丸子流程说明",
            bg_accent_tint(),
            accent_blue(),
            Some(badge("低等级批量强化", bg_surface(), accent_blue())),
        );
        let guide_card = guide_outer.child(
            guide_body
                .child(
                    div()
                        .text_xs()
                        .text_color(text_primary())
                        .child("• 省 QP 模式先用 1★ 基底，再用 2★。普通素材按已勾选的 3★ → 2★ → 1★ 顺序使用。每张基底只喂一轮，未满级的保留。"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(text_primary())
                        .child("• 阶段 2（合成大丸子）：在素材页逐张选择 10/10 或 15/15 的小丸子，每轮最多 20 颗，保留满破礼装作为大丸子基底。"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(text_secondary())
                        .child("• 启动前请关闭游戏内「自动配置」并清空预选素材。已有的 1★ 或 2★ 满级小丸子也可能被使用，请先锁定要保留的礼装。"),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(accent_green())
                        .child("推荐素材须确认 4★ 和 5★ 均已关闭。素材状态无法核验时会停止。"),
                ),
        );

        let target_label = if cfg.max_bombs == 0 {
            "无限".to_string()
        } else {
            format!("{} 颗", cfg.max_bombs)
        };
        let status_card = comic_card()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_color(ink_outline())
                            .child("实时搓丸子进度"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(badge(
                                live.phase.label(),
                                if running_bomb {
                                    bg_accent_tint()
                                } else {
                                    bg_elevated()
                                },
                                if running_bomb {
                                    accent_blue()
                                } else {
                                    text_secondary()
                                },
                            ))
                            .child(badge(
                                live.stage.label(),
                                if running_bomb {
                                    amber_bg()
                                } else {
                                    bg_elevated()
                                },
                                if running_bomb {
                                    accent_amber()
                                } else {
                                    text_secondary()
                                },
                            )),
                    ),
            )
            .child(
                div().text_xs().text_color(text_primary()).child(format!(
                    "大丸子 {}/{} · 当前基底 Lv.{}/{} · 本批小丸子 {}/{} · 本次制成 {} 颗 · 已喂入 {} 颗 · 未满保留 {} 张 · 强化 {} 轮",
                    live.bombs_completed,
                    target_label,
                    live.current_level,
                    live.current_cap,
                    live.mini_bombs_batch,
                    live.mini_bombs_per_merge,
                    live.mini_bombs_total,
                    live.minis_used,
                    live.incomplete_minis,
                    live.rounds_done
                )),
            )
            .when(!live.last_detail.is_empty(), |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(text_secondary())
                        .child(live.last_detail.clone()),
                )
            });

        let mut base_row = div().flex().flex_wrap().gap(px(8.0));
        for &mode in CeBombBaseMode::ALL {
            let active = cfg.base_mode == mode;
            base_row = base_row.child(
                secondary_button(mode.label(), active)
                    .id(ElementId::Name(SharedString::from(format!(
                        "ceb-base-{}",
                        mode.short_label()
                    ))))
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        this.ce_bomb_cfg.base_mode = mode;
                        this.save_ce_bomb();
                        cx.notify();
                    })),
            );
        }

        let fodder_row = div()
            .flex()
            .flex_wrap()
            .gap(px(8.0))
            .child(
                secondary_button(
                    if cfg.use_star1_fodder {
                        "✓ 1★ 礼装"
                    } else {
                        "○ 1★ 礼装"
                    },
                    cfg.use_star1_fodder,
                )
                .id("ceb-fod-1")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.ce_bomb_cfg.use_star1_fodder = !this.ce_bomb_cfg.use_star1_fodder;
                    this.save_ce_bomb();
                    cx.notify();
                })),
            )
            .child(
                secondary_button(
                    if cfg.use_star2_fodder {
                        "✓ 2★ 礼装"
                    } else {
                        "○ 2★ 礼装"
                    },
                    cfg.use_star2_fodder,
                )
                .id("ceb-fod-2")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.ce_bomb_cfg.use_star2_fodder = !this.ce_bomb_cfg.use_star2_fodder;
                    this.save_ce_bomb();
                    cx.notify();
                })),
            )
            .child(
                secondary_button(
                    if cfg.use_star3_fodder {
                        "✓ 3★ 礼装"
                    } else {
                        "○ 3★ 礼装"
                    },
                    cfg.use_star3_fodder,
                )
                .id("ceb-fod-3")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.ce_bomb_cfg.use_star3_fodder = !this.ce_bomb_cfg.use_star3_fodder;
                    this.save_ce_bomb();
                    cx.notify();
                })),
            )
            .child(
                secondary_button(
                    if cfg.use_exp_fodder {
                        "✓ 经验礼装"
                    } else {
                        "○ 经验礼装"
                    },
                    cfg.use_exp_fodder,
                )
                .id("ceb-fod-exp")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.ce_bomb_cfg.use_exp_fodder = !this.ce_bomb_cfg.use_exp_fodder;
                    this.save_ce_bomb();
                    cx.notify();
                })),
            );

        let (ctrl_outer, ctrl_body) = comic_banded_card(
            "搓丸子参数配置",
            amber_bg(),
            ink_outline(),
            Some(badge("config/ce_bomb.json", bg_surface(), text_secondary())),
        );
        let ctrl_card = ctrl_outer.child(
            ctrl_body
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(text_secondary())
                        .child("搓丸子模式（默认二阶省 QP：先批量搓小丸子再合 Lv.50 大丸子）："),
                )
                .child(base_row)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(text_secondary())
                        .child("狗粮范围（与游戏内「推荐素材选择」配合，绝不吞 4★/5★）："),
                )
                .child(fodder_row)
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(text_secondary())
                                .child(if cfg.max_bombs == 0 {
                                    "目标大丸子数: 无限 (搓到狗粮/QP耗尽)".to_string()
                                } else {
                                    format!(
                                        "目标大丸子数: {} 颗 (满级 Lv.{})",
                                        cfg.max_bombs,
                                        cfg.base_mode.big_bomb_cap()
                                    )
                                }),
                        )
                        .child(
                            secondary_button("无限", cfg.max_bombs == 0)
                                .id("ceb-max-inf")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.ce_bomb_cfg.max_bombs = 0;
                                    this.save_ce_bomb();
                                    cx.notify();
                                })),
                        )
                        .child(
                            secondary_button("-1", false)
                                .id("ceb-max-dec")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.ce_bomb_cfg.max_bombs =
                                        this.ce_bomb_cfg.max_bombs.saturating_sub(1);
                                    this.save_ce_bomb();
                                    cx.notify();
                                })),
                        )
                        .child(
                            secondary_button("+1", false)
                                .id("ceb-max-inc")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.ce_bomb_cfg.max_bombs =
                                        this.ce_bomb_cfg.max_bombs.saturating_add(1).min(50);
                                    this.save_ce_bomb();
                                    cx.notify();
                                })),
                        )
                        .child(
                            secondary_button("+5", false)
                                .id("ceb-max-inc5")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.ce_bomb_cfg.max_bombs =
                                        this.ce_bomb_cfg.max_bombs.saturating_add(5).min(50);
                                    this.save_ce_bomb();
                                    cx.notify();
                                })),
                        ),
                )
                .when(two_stage, |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(text_secondary())
                                    .child(format!(
                                        "每批小丸子数: {} 颗 (凑满后自动喂给大丸子)",
                                        cfg.mini_bombs_per_merge
                                    )),
                            )
                            .child(
                                secondary_button("-5", false)
                                    .id("ceb-mini-dec")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.ce_bomb_cfg.mini_bombs_per_merge = this
                                            .ce_bomb_cfg
                                            .mini_bombs_per_merge
                                            .saturating_sub(5)
                                            .max(5);
                                        this.save_ce_bomb();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                secondary_button("+5", false)
                                    .id("ceb-mini-inc")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.ce_bomb_cfg.mini_bombs_per_merge =
                                            (this.ce_bomb_cfg.mini_bombs_per_merge + 5).min(40);
                                        this.save_ce_bomb();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                secondary_button("默认 20", cfg.mini_bombs_per_merge == 20)
                                    .id("ceb-mini-20")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.ce_bomb_cfg.mini_bombs_per_merge = 20;
                                        this.save_ce_bomb();
                                        cx.notify();
                                    })),
                            ),
                    )
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_xs()
                                .text_color(text_muted())
                                .child("提示：脚本会自动筛选未满破 Lv.1 小丸子与满破未满级大丸子；仓库狗粮或 QP 不足时会自动安全停机。"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_end()
                                .child(if running_bomb {
                                    primary_button("■ 停止搓丸子", accent_red(), rgb(0xFFFFFF))
                                        .id("ceb-launch")
                                        .on_click(cx.listener(|this, _ev, _window, cx| {
                                            this.stop_active_worker();
                                            cx.notify();
                                        }))
                                } else {
                                    primary_button("❖ 启动自动搓丸子", ahoge_gold(), ink_outline())
                                        .id("ceb-launch")
                                        .on_click(cx.listener(|this, _ev, _window, cx| {
                                            this.start_ce_bomb(cx);
                                            cx.notify();
                                        }))
                                }),
                        ),
                ),
        );

        div()
            .id("tab-ce-bomb")
            .flex_1()
            .size_full()
            .overflow_y_scroll()
            .p(px(18.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(ctrl_card.flex_shrink_0())
            .child(status_card.flex_shrink_0())
            .child(guide_card.flex_shrink_0())
            .into_any_element()
    }

    // ── Tab 4: Replay (战斗复盘) ──────────────────────────────────────────────

    fn render_replay(&self, cx: &mut Context<Self>) -> AnyElement {
        let recording = self.is_recording();

        let top_bar = comic_card().child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(div().flex_1().child(self.rec_quest_hint_input.clone()))
                .child(
                    secondary_button(
                        if self.rec_run_mcts {
                            "✓ MCTS 深度对照"
                        } else {
                            "○ MCTS 深度对照"
                        },
                        self.rec_run_mcts,
                    )
                    .id("rec-toggle-mcts")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.rec_run_mcts = !this.rec_run_mcts;
                        cx.notify();
                    })),
                )
                .child(if recording {
                    primary_button("■ 停止录制", accent_red(), rgb(0xFFFFFF))
                        .id("rec-stop-btn")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.stop_active_worker();
                            cx.notify();
                        }))
                } else {
                    primary_button("● 开始手打录制", ahoge_gold(), ink_outline())
                        .id("rec-start-btn")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.start_manual_recording(cx);
                            cx.notify();
                        }))
                })
                .child(
                    secondary_button("刷新", false)
                        .id("rec-refresh")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.refresh_recordings();
                            cx.notify();
                        })),
                )
                .child(
                    secondary_button("录制目录", false)
                        .id("rec-open-root")
                        .on_click(cx.listener(|this, _ev, _window, _cx| {
                            open_in_finder(&recordings_root(&this.root));
                        })),
                ),
        );

        // Left pane: compact session list (`244px`)
        let mut left_list = div()
            .id("replay-left-list")
            .w(px(244.0))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(8.0));

        if self.recordings.is_empty() {
            left_list = left_list.child(
                comic_card().flex_shrink_0().child(
                    div()
                        .text_xs()
                        .text_color(text_muted())
                        .child("artifacts/recordings/ 暂无录制对局。点击上方「开始手打录制」即可记录你的操作与 AI 影子对比。"),
                ),
            );
        } else {
            for (idx, sess) in self.recordings.iter().take(40).enumerate() {
                let is_sel = self.selected_recording_dir.as_ref() == Some(&sess.dir);
                let dir_sel = sess.dir.clone();
                let dir_del = sess.dir.clone();
                let clear_badge = if !sess.analyzed {
                    badge("未解析", bg_elevated(), text_muted())
                } else {
                    match sess.cleared {
                        Some(true) => badge("通关", green_bg(), accent_green()),
                        Some(false) => badge("未通关", red_bg(), accent_red()),
                        None => badge("已解析", bg_accent_tint(), accent_blue()),
                    }
                };

                left_list = left_list.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "rec-item-{idx}"
                        ))))
                        .flex_shrink_0()
                        .p(px(9.0))
                        .rounded(px(10.0))
                        .bg(if is_sel { amber_bg() } else { bg_surface() })
                        .border_2()
                        .border_color(if is_sel {
                            ink_outline()
                        } else {
                            border_subtle()
                        })
                        .when(is_sel, |d| d.shadow(comic_shadow(2.0)))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                            this.select_recording(dir_sel.clone());
                            cx.notify();
                        }))
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::EXTRA_BOLD)
                                        .text_color(text_primary())
                                        .truncate()
                                        .child(if sess.quest_hint.is_empty() {
                                            sess.session_id.clone()
                                        } else {
                                            sess.quest_hint.clone()
                                        }),
                                )
                                .child(clear_badge),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .child(badge(
                                            sess.source.badge_label().unwrap_or("本地录制"),
                                            bg_accent_tint(),
                                            accent_blue(),
                                        ))
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(text_muted())
                                                .child(format!(
                                                    "{}T · {}分歧",
                                                    sess.total_turns, sess.diverged_turns
                                                )),
                                        ),
                                )
                                .child(
                                    secondary_button("删", false)
                                        .id(ElementId::Name(SharedString::from(format!(
                                            "rec-del-{idx}"
                                        ))))
                                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                                            let _ = delete_recorded_session(&dir_del);
                                            if this.selected_recording_dir.as_ref()
                                                == Some(&dir_del)
                                            {
                                                this.selected_recording_dir = None;
                                                this.selected_session = None;
                                            }
                                            this.refresh_recordings();
                                            cx.notify();
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(text_secondary())
                                .truncate()
                                .child(format!(
                                    "{} · {}",
                                    format_cst_pretty(sess.started_unix),
                                    sess.frontline
                                )),
                        ),
                );
            }
        }

        // Right pane: session detail inspector
        let right_detail = self.render_replay_detail(cx);

        div()
            .flex_1()
            .size_full()
            .p(px(16.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .overflow_hidden()
            .child(top_bar)
            .child(
                div()
                    .flex_1()
                    .flex()
                    .gap(px(12.0))
                    .overflow_hidden()
                    .child(left_list)
                    .child(right_detail),
            )
            .into_any_element()
    }

    fn render_replay_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(dir) = &self.selected_recording_dir else {
            return div()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(comic_card().child(
                    div()
                        .text_xs()
                        .text_color(text_muted())
                        .child("在左侧选择一场对局以查看画面预览与逐回合人机决策对比。"),
                ))
                .into_any_element();
        };

        let dir_open = dir.clone();
        let header_actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .child(
                primary_button(
                    if self.replay_analyzing {
                        "解析中..."
                    } else {
                        "离线复盘分析"
                    },
                    ahoge_gold(),
                    ink_outline(),
                )
                .id("rec-analyze-btn")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.analyze_selected_recording();
                    cx.notify();
                })),
            )
            .when(self.selected_session.is_some(), |d| {
                d.child(
                    secondary_button("导出 FGA 脚本", false)
                        .id("rec-export-fga")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            if let Some(sess) = &this.selected_session {
                                let script = export_session_to_fga(sess);
                                cx.write_to_clipboard(ClipboardItem::new_string(script));
                                this.status_toast = Some("已复制 FGA 脚本到剪贴板".into());
                                cx.notify();
                            }
                        })),
                )
                .child(
                    secondary_button("设为战斗剧本", false)
                        .id("rec-apply-script")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            if let Some(sess) = &this.selected_session {
                                let script = export_session_to_fga(sess);
                                this.settings.battle_script = script.clone();
                                this.battle_script_input.update(cx, |inp, cx| {
                                    inp.set_value(script, cx);
                                });
                                let auto_sup = sess.inferred_support_servant_name();
                                if let Some(sup) = auto_sup.clone() {
                                    this.settings.farm_support_servant = sup.clone();
                                    this.farm_support_input.update(cx, |inp, cx| {
                                        inp.set_value(sup, cx);
                                    });
                                }
                                this.save_settings();
                                this.status_toast = Some(match auto_sup {
                                    Some(sup) => format!("已设为当前战斗剧本，并自动填入助战: {sup}"),
                                    None => "已设为当前战斗剧本（控制台可直接启动）".into(),
                                });
                                cx.notify();
                            }
                        })),
                )
            })
            .child(
                secondary_button("Finder 打开", false)
                    .id("rec-detail-open")
                    .on_click(cx.listener(move |_this, _ev, _window, _cx| {
                        open_in_finder(&dir_open);
                    })),
            );

        let Some(sess) = &self.selected_session else {
            let raw_kf = load_raw_manifest(dir).ok().and_then(|m| {
                m.keyframes
                    .first()
                    .map(|k| dir.join(&k.frame_file))
                    .filter(|p| p.is_file())
            });
            return div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    comic_card()
                        .flex_shrink_0()
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::EXTRA_BOLD)
                                        .text_color(ink_outline())
                                        .child("尚未离线解析 (仅含 raw_manifest.json)"),
                                )
                                .child(header_actions),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(text_secondary())
                                .child("点击右上角「离线复盘分析」重建每回合手牌、技能与 Shadow AI 对比报告。"),
                        )
                        .when_some(raw_kf, |d, frame_path| {
                            d.child(
                                div()
                                    .w(px(560.0))
                                    .h(px(315.0))
                                    .rounded(px(10.0))
                                    .bg(rgb(0x16171E))
                                    .border_2()
                                    .border_color(ink_outline())
                                    .overflow_hidden()
                                    .child(img(frame_path).size_full()),
                            )
                        }),
                )
                .into_any_element();
        };

        // Pinned top summary + action bar
        let summary_card = comic_card()
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .min_w_0()
                            .text_sm()
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_color(ink_outline())
                            .truncate()
                            .child(if sess.manifest.quest_hint.is_empty() {
                                sess.manifest.session_id.clone()
                            } else {
                                sess.manifest.quest_hint.clone()
                            }),
                    )
                    .child(header_actions),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(text_secondary())
                    .child(format!(
                        "前排: {} · 共 {} 回合 · 分歧 {} 回合 · 原始点击 {} 次",
                        sess.frontline_summary(),
                        sess.total_turns,
                        sess.diverged_turns(),
                        sess.manifest.raw_events.len()
                    )),
            );

        // Middle pinned column: exact 16:9 Turn Frame Preview (`460x259`, zero letterboxing)
        let preview_col = if !sess.turns.is_empty() {
            let active_idx = self.selected_turn_idx.min(sess.turns.len() - 1);
            let active_turn = &sess.turns[active_idx];
            let has_skill_frame = active_turn
                .state_before
                .frame_skill
                .as_deref()
                .is_some_and(|rel| dir.join(rel).is_file());
            let has_cmd_frame = active_turn
                .state_before
                .frame_command
                .as_deref()
                .is_some_and(|rel| dir.join(rel).is_file());

            let chosen_rel = match self.replay_frame_kind {
                ReplayFrameKind::Skill => active_turn
                    .state_before
                    .frame_skill
                    .as_deref()
                    .or(active_turn.state_before.frame_command.as_deref()),
                ReplayFrameKind::Command => active_turn
                    .state_before
                    .frame_command
                    .as_deref()
                    .or(active_turn.state_before.frame_skill.as_deref()),
            };
            let preview_abs = chosen_rel.map(|rel| dir.join(rel)).filter(|p| p.is_file());

            let mut turn_pills = div().flex().flex_wrap().items_center().gap(px(4.0));
            for (i, t) in sess.turns.iter().enumerate() {
                let is_cur = i == active_idx;
                let is_div = t.shadow_ai.as_ref().is_some_and(|ai| ai.diverged);
                let lbl = if is_div {
                    format!("T{} !", t.turn_index)
                } else {
                    format!("T{}", t.turn_index)
                };
                turn_pills = turn_pills.child(
                    secondary_button(lbl, is_cur)
                        .id(ElementId::Name(SharedString::from(format!(
                            "rec-turn-pill-{i}"
                        ))))
                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                            this.selected_turn_idx = i;
                            cx.notify();
                        })),
                );
            }

            let stage_toggle = div()
                .flex()
                .items_center()
                .gap(px(5.0))
                .child(
                    secondary_button(
                        if has_skill_frame {
                            "技能画面"
                        } else {
                            "技能(无)"
                        },
                        self.replay_frame_kind == ReplayFrameKind::Skill,
                    )
                    .id("rec-frame-skill")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.replay_frame_kind = ReplayFrameKind::Skill;
                        cx.notify();
                    })),
                )
                .child(
                    secondary_button(
                        if has_cmd_frame {
                            "出卡画面"
                        } else {
                            "出卡(无)"
                        },
                        self.replay_frame_kind == ReplayFrameKind::Command,
                    )
                    .id("rec-frame-cmd")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.replay_frame_kind = ReplayFrameKind::Command;
                        cx.notify();
                    })),
                );

            let (pv_outer, pv_body) = comic_banded_card(
                format!(
                    "画面预览 · Turn {} / Wave {}",
                    active_turn.turn_index, active_turn.wave
                ),
                bg_accent_tint(),
                accent_blue(),
                None,
            );
            let frame_box = if let Some(abs_path) = preview_abs {
                div()
                    .w(px(460.0))
                    .h(px(259.0))
                    .rounded(px(8.0))
                    .bg(rgb(0x16171E))
                    .border_2()
                    .border_color(ink_outline())
                    .overflow_hidden()
                    .child(img(abs_path).size_full())
            } else {
                div()
                    .w(px(460.0))
                    .h(px(259.0))
                    .rounded(px(8.0))
                    .bg(bg_elevated())
                    .border_1()
                    .border_color(border_subtle())
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(text_muted())
                    .child("该回合未保存关键帧截图")
            };

            // Compact state snapshot for active turn below the 16:9 frame
            let sb = &active_turn.state_before;
            let enemies_str: Vec<String> = sb
                .enemies
                .iter()
                .filter(|e| e.hp > 0)
                .map(|e| format!("敌{} HP {}", e.slot + 1, e.hp))
                .collect();
            let allies_str: Vec<String> = sb
                .servants
                .iter()
                .filter(|s| s.servant_id > 0 || !s.name.is_empty())
                .map(|s| {
                    let nm = if s.name.is_empty() {
                        format!("S{}", s.slot + 1)
                    } else {
                        s.name.clone()
                    };
                    format!("{nm} NP{}%", s.np)
                })
                .collect();

            div()
                .w(px(488.0))
                .flex_shrink_0()
                .h_full()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    pv_outer.flex_shrink_0().child(
                        pv_body
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(turn_pills)
                                    .child(stage_toggle),
                            )
                            .child(frame_box)
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(text_secondary())
                                    .child(format!(
                                        "暴击星: {} · 敌方: {}",
                                        sb.stars,
                                        if enemies_str.is_empty() {
                                            "—".into()
                                        } else {
                                            enemies_str.join(" / ")
                                        }
                                    )),
                            )
                            .when(!allies_str.is_empty(), |d| {
                                d.child(
                                    div()
                                        .text_xs()
                                        .text_color(text_muted())
                                        .child(format!("我方: {}", allies_str.join(" · "))),
                                )
                            }),
                    ),
                )
        } else {
            div()
                .w(px(320.0))
                .flex_shrink_0()
                .child(comic_card().child(
                    div()
                        .text_xs()
                        .text_color(text_muted())
                        .child("该对局暂无回合记录。"),
                ))
        };

        // Right scrollable column: turn-by-turn comparison cards
        let mut turns_col = div()
            .id("replay-turns-scroll")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(8.0));

        for (idx, turn) in sess.turns.iter().enumerate() {
            let is_selected_turn = idx == self.selected_turn_idx;
            let skills = turn.human_skills_compact();
            let human_sk = if skills.is_empty() {
                "无技能".to_string()
            } else {
                skills.join(" → ")
            };
            let human_cards = turn.human_cards_compact();
            let diverged = turn.shadow_ai.as_ref().is_some_and(|ai| ai.diverged);

            let mut tcard = div()
                .id(ElementId::Name(SharedString::from(format!(
                    "rec-turn-card-{idx}"
                ))))
                .flex_shrink_0()
                .w_full()
                .min_w_0()
                .bg(if is_selected_turn {
                    amber_bg()
                } else {
                    bg_surface()
                })
                .border_2()
                .border_color(if is_selected_turn {
                    ink_outline()
                } else {
                    border_subtle()
                })
                .rounded(px(10.0))
                .when(is_selected_turn, |d| d.shadow(comic_shadow(2.0)))
                .p(px(11.0))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _ev, _window, cx| {
                    this.selected_turn_idx = idx;
                    cx.notify();
                }))
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::EXTRA_BOLD)
                                .text_color(ink_outline())
                                .child(format!("Turn {} · Wave {}", turn.turn_index, turn.wave)),
                        )
                        .child(if diverged {
                            badge("人机分歧", red_bg(), accent_red())
                        } else {
                            badge("策略一致", green_bg(), accent_green())
                        }),
                )
                .child(
                    div()
                        .min_w_0()
                        .text_xs()
                        .text_color(text_primary())
                        .child(format!("手打: 技能 [{human_sk}] · {human_cards}")),
                );

            if let Some(ai) = &turn.shadow_ai {
                let la_sk = if ai.lookahead_skills.is_empty() {
                    "无".to_string()
                } else {
                    ai.lookahead_skills.join(" → ")
                };
                let la_cards = ai.lookahead_cards.as_deref().unwrap_or("—");
                tcard = tcard.child(
                    div()
                        .min_w_0()
                        .text_xs()
                        .text_color(accent_blue())
                        .child(format!("Shadow AI: 技能 [{la_sk}] · 出卡 [{la_cards}]")),
                );
                if let (Some(pred), Some(actual)) = (ai.human_sim_pred_damage, ai.actual_damage) {
                    let err_str = ai
                        .damage_error_pct
                        .map(|e| format!(" ({e:+.1}%)"))
                        .unwrap_or_default();
                    tcard = tcard.child(
                        div()
                            .min_w_0()
                            .text_xs()
                            .text_color(text_secondary())
                            .child(format!("伤害校验: 预测 {pred} vs 实测 {actual}{err_str}")),
                    );
                }
                if !ai.notes.is_empty() {
                    tcard = tcard.child(
                        div()
                            .min_w_0()
                            .text_xs()
                            .text_color(text_muted())
                            .child(ai.notes.join(" · ")),
                    );
                }
            }

            turns_col = turns_col.child(tcard);
        }

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(summary_card)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .gap(px(12.0))
                    .overflow_hidden()
                    .child(preview_col)
                    .child(turns_col),
            )
            .into_any_element()
    }

    // ── Tab 5: Config Center (编队与配置) ─────────────────────────────────────

    fn render_config(&self, cx: &mut Context<Self>) -> AnyElement {
        let subtabs = div()
            .flex()
            .gap(px(8.0))
            .child(
                secondary_button("助战策略", self.config_subtab == ConfigSubTab::Support)
                    .id("cfg-sub-support")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.config_subtab = ConfigSubTab::Support;
                        cx.notify();
                    })),
            )
            .child(
                secondary_button("账号资产", self.config_subtab == ConfigSubTab::Account)
                    .id("cfg-sub-account")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.config_subtab = ConfigSubTab::Account;
                        cx.notify();
                    })),
            )
            .child(
                secondary_button("设备与引擎", self.config_subtab == ConfigSubTab::Engine)
                    .id("cfg-sub-engine")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.config_subtab = ConfigSubTab::Engine;
                        cx.notify();
                    })),
            );

        let body = match self.config_subtab {
            ConfigSubTab::Support => self.render_config_support(cx),
            ConfigSubTab::Account => self.render_config_account(cx),
            ConfigSubTab::Engine => self.render_config_engine(cx),
        };

        div()
            .id("tab-config")
            .flex_1()
            .size_full()
            .overflow_y_scroll()
            .p(px(18.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(subtabs.flex_shrink_0())
            .child(body.flex_shrink_0())
            .into_any_element()
    }

    fn render_config_support(&self, cx: &mut Context<Self>) -> Div {
        let s = &self.support_cfg;

        let mut class_row = div().flex().flex_wrap().gap(px(5.0));
        for &(key, label) in SUPPORT_CLASS_TABS {
            let active = s.class_filter.eq_ignore_ascii_case(key);
            class_row = class_row.child(
                secondary_button(label, active)
                    .id(ElementId::Name(SharedString::from(format!(
                        "sup-cls-{key}"
                    ))))
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        this.support_cfg.class_filter = key.to_string();
                        this.save_support();
                        cx.notify();
                    })),
            );
        }

        let mut sk_row = div().flex().flex_wrap().items_center().gap(px(10.0));
        for i in 0..3 {
            let v = s.skill_min[i];
            sk_row = sk_row.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_xs()
                            .text_color(text_secondary())
                            .child(format!("最低S{}: {v}", i + 1)),
                    )
                    .child(
                        secondary_button("-", false)
                            .id(ElementId::Name(SharedString::from(format!(
                                "sup-sk-dec-{i}"
                            ))))
                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                this.support_cfg.skill_min[i] =
                                    this.support_cfg.skill_min[i].saturating_sub(1);
                                this.save_support();
                                cx.notify();
                            })),
                    )
                    .child(
                        secondary_button("+", false)
                            .id(ElementId::Name(SharedString::from(format!(
                                "sup-sk-inc-{i}"
                            ))))
                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                this.support_cfg.skill_min[i] =
                                    (this.support_cfg.skill_min[i] + 1).min(10);
                                this.save_support();
                                cx.notify();
                            })),
                    ),
            );
        }

        // Selected support chips (click to remove)
        let mut selected_chips = div().flex().flex_wrap().gap(px(6.0));
        if s.servant_names.is_empty() {
            selected_chips = selected_chips.child(
                div()
                    .text_xs()
                    .text_color(text_muted())
                    .child("尚未勾选目标助战，可在下方按职阶/星级筛选后点击从者头像勾选，或在文本框手动输入。"),
            );
        } else {
            for (idx, name) in s.servant_names.iter().enumerate() {
                let icon_p = self
                    .enhance_db
                    .all()
                    .iter()
                    .find(|r| r.name == *name)
                    .and_then(|r| servant_icon_path(&self.root, r.id));
                let name_rm = name.clone();
                selected_chips = selected_chips.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "sup-chip-rm-{idx}"
                        ))))
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(px(999.0))
                        .bg(ahoge_gold())
                        .border_2()
                        .border_color(ink_outline())
                        .shadow(comic_shadow(1.5))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                            this.toggle_support_servant(name_rm.clone(), cx);
                            cx.notify();
                        }))
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .when_some(icon_p, |d, p| {
                            d.child(
                                div()
                                    .w(px(18.0))
                                    .h(px(18.0))
                                    .rounded(px(999.0))
                                    .overflow_hidden()
                                    .border_1()
                                    .border_color(ink_outline())
                                    .child(img(p).size_full()),
                            )
                        })
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::EXTRA_BOLD)
                                .text_color(ink_outline())
                                .child(format!("{name} ×")),
                        ),
                );
            }
        }

        let (outer, body) = comic_banded_card(
            "助战筛选策略",
            amber_bg(),
            ink_outline(),
            Some(badge("config/support.json", bg_surface(), text_secondary())),
        );
        let strategy_card = outer.child(
            body.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(
                        secondary_button(
                            if s.enabled {
                                "✓ 启用助战筛选"
                            } else {
                                "○ 启用助战筛选"
                            },
                            s.enabled,
                        )
                        .id("sup-enabled")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.support_cfg.enabled = !this.support_cfg.enabled;
                            this.save_support();
                            cx.notify();
                        })),
                    )
                    .child(
                        secondary_button(
                            if s.smart_selection {
                                "✓ 智能职阶克制选人"
                            } else {
                                "○ 智能职阶克制选人"
                            },
                            s.smart_selection,
                        )
                        .id("sup-smart")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.support_cfg.smart_selection = !this.support_cfg.smart_selection;
                            this.save_support();
                            cx.notify();
                        })),
                    )
                    .child(
                        secondary_button(
                            if s.require_stats {
                                "✓ 严格校验练度"
                            } else {
                                "○ 允许缺省练度"
                            },
                            s.require_stats,
                        )
                        .id("sup-req-stats")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.support_cfg.require_stats = !this.support_cfg.require_stats;
                            this.save_support();
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(text_secondary())
                    .child("游戏内 11 职阶页签:"),
            )
            .child(class_row)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(text_secondary())
                            .child(format!("已勾选目标助战 ({} 名，点击标签可移除):", s.servant_names.len())),
                    )
                    .when(!s.servant_names.is_empty(), |d| {
                        d.child(
                            secondary_button("清空名单", false)
                                .id("sup-clear-names")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.support_cfg.servant_names.clear();
                                    this.save_support();
                                    this.sync_support_names_input(cx);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(selected_chips)
            .child(self.support_names_input.clone())
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_xs()
                            .text_color(text_secondary())
                            .child(format!("最低等级: Lv.{}", s.min_level)),
                    )
                    .child(
                        secondary_button("-10", false)
                            .id("sup-lv-dec")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.support_cfg.min_level =
                                    this.support_cfg.min_level.saturating_sub(10);
                                this.save_support();
                                cx.notify();
                            })),
                    )
                    .child(
                        secondary_button("+10", false)
                            .id("sup-lv-inc")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.support_cfg.min_level =
                                    (this.support_cfg.min_level + 10).min(120);
                                this.save_support();
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .pl(px(8.0))
                            .text_xs()
                            .text_color(text_secondary())
                            .child(format!("最低宝具: NP{}", s.min_np_level)),
                    )
                    .child(
                        secondary_button("-1", false)
                            .id("sup-np-dec")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.support_cfg.min_np_level =
                                    this.support_cfg.min_np_level.saturating_sub(1);
                                this.save_support();
                                cx.notify();
                            })),
                    )
                    .child(
                        secondary_button("+1", false)
                            .id("sup-np-inc")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.support_cfg.min_np_level =
                                    (this.support_cfg.min_np_level + 1).min(5);
                                this.save_support();
                                cx.notify();
                            })),
                    ),
            )
            .child(sk_row)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(text_secondary())
                                    .child(format!("未命中回退: {}", fallback_label(&s.fallback))),
                            )
                            .child(
                                secondary_button("切换回退 ↻", false)
                                    .id("sup-fallback-cycle")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.support_cfg.fallback = match this
                                            .support_cfg
                                            .fallback
                                            .as_str()
                                        {
                                            "first" => "refresh".into(),
                                            "refresh" => "stop".into(),
                                            _ => "first".into(),
                                        };
                                        this.save_support();
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        secondary_button("打开 config/ 目录", false)
                            .id("sup-open-cfg")
                            .on_click(cx.listener(|this, _ev, _window, _cx| {
                                open_in_finder(&this.root.join("config"));
                            })),
                    ),
            ),
        );

        // Visual Servant Icon Picker for Support Strategy (Class + Rarity + Search + Icon Grid)
        let mut rar_row = div().flex().flex_wrap().items_center().gap(px(5.0));
        for &rf in RarityFilter::ALL {
            let active = self.sup_rarity == rf;
            rar_row = rar_row.child(
                secondary_button(rf.label(), active)
                    .id(ElementId::Name(SharedString::from(format!(
                        "sup-pick-rar-{}",
                        rf.label()
                    ))))
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        this.sup_rarity = rf;
                        cx.notify();
                    })),
            );
        }

        let mut cls_row = div().flex().flex_wrap().items_center().gap(px(5.0));
        for &cf in ClassFilter::ALL {
            let active = self.sup_class == cf;
            let c_icon = class_icon_path(&self.root, cf.icon_stem());
            cls_row = cls_row.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "sup-pick-cls-{}",
                        cf.icon_stem()
                    ))))
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(8.0))
                    .bg(if active { ahoge_gold() } else { bg_elevated() })
                    .border_2()
                    .border_color(if active {
                        ink_outline()
                    } else {
                        border_subtle()
                    })
                    .when(active, |d| d.shadow(comic_shadow(2.0)))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        this.sup_class = cf;
                        cx.notify();
                    }))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .when_some(c_icon, |d, p| d.child(img(p).w(px(16.0)).h(px(16.0))))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(if active {
                                FontWeight::EXTRA_BOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(if active {
                                ink_outline()
                            } else {
                                text_primary()
                            })
                            .child(cf.label()),
                    ),
            );
        }

        let empty_dex = HashSet::new();
        let matched: Vec<_> = self
            .enhance_db
            .all()
            .iter()
            .filter(|rec| {
                matches_servant_filters(
                    rec,
                    false,
                    false,
                    &empty_dex,
                    self.sup_rarity,
                    self.sup_class,
                    &self.sup_search_query,
                )
            })
            .collect();
        let total_matched = matched.len();
        const MAX_GRID: usize = 96;

        let mut grid = div().flex().flex_wrap().gap(px(8.0));
        for rec in matched.into_iter().take(MAX_GRID) {
            let sid = rec.id;
            let name_click = rec.name.clone();
            let checked = s.servant_names.iter().any(|n| n == &rec.name);
            let icon_p = servant_icon_path(&self.root, sid);
            let has_ic = icon_p.is_some();

            grid = grid.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!("sup-svt-{sid}"))))
                    .w(px(94.0))
                    .p(px(6.0))
                    .rounded(px(9.0))
                    .bg(if checked { amber_bg() } else { bg_elevated() })
                    .border_2()
                    .border_color(if checked {
                        ink_outline()
                    } else {
                        border_subtle()
                    })
                    .when(checked, |d| d.shadow(comic_shadow(2.0)))
                    .hover(|st| st.bg(if checked { amber_bg() } else { bg_hover() }))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        this.toggle_support_servant(name_click.clone(), cx);
                        cx.notify();
                    }))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .w(px(54.0))
                            .h(px(54.0))
                            .rounded(px(7.0))
                            .bg(bg_surface())
                            .border_1()
                            .border_color(if checked {
                                ink_outline()
                            } else {
                                border_subtle()
                            })
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when_some(icon_p, |d, p| d.child(img(p).size_full()))
                            .when(!has_ic, |d| {
                                d.child(
                                    div()
                                        .text_xs()
                                        .text_color(text_muted())
                                        .child(format!("#{sid}")),
                                )
                            }),
                    )
                    .child(
                        div()
                            .w_full()
                            .text_xs()
                            .font_weight(if checked {
                                FontWeight::EXTRA_BOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(text_primary())
                            .truncate()
                            .child(rec.name.clone()),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .child(
                                div()
                                    .text_color(if rec.rarity >= 5 {
                                        accent_amber()
                                    } else {
                                        text_muted()
                                    })
                                    .child(format!("{}★", rec.rarity)),
                            )
                            .child(if checked {
                                div()
                                    .font_weight(FontWeight::EXTRA_BOLD)
                                    .text_color(accent_green())
                                    .child("✓ 已选")
                            } else {
                                div()
                                    .text_color(text_muted())
                                    .truncate()
                                    .child(rec.class_cn.clone())
                            }),
                    ),
            );
        }

        let picker_card = comic_card()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_color(ink_outline())
                            .child(format!(
                                "点选助战从者 (匹配 {total_matched} 名{})",
                                if total_matched > MAX_GRID {
                                    format!("，当前展示前 {MAX_GRID} 名")
                                } else {
                                    String::new()
                                }
                            )),
                    )
                    .child(div().w(px(260.0)).child(self.sup_search_input.clone())),
            )
            .child(rar_row)
            .child(cls_row)
            .child(grid);

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(strategy_card)
            .child(picker_card)
    }

    fn render_config_account(&self, cx: &mut Context<Self>) -> Div {
        let acct = self.story_progress.active_account().to_string();
        let mut all_accounts: BTreeSet<String> = self.roster_cache.accounts.keys().cloned().collect();
        all_accounts.insert(acct.clone());

        let mut acct_row = div().flex().flex_wrap().gap(px(6.0));
        for (idx, name) in all_accounts.into_iter().enumerate() {
            let active = name == acct;
            let name_click = name.clone();
            acct_row = acct_row.child(
                secondary_button(name, active)
                    .id(ElementId::Name(SharedString::from(format!(
                        "cfg-acct-{idx}"
                    ))))
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        this.story_progress.set_active_account(name_click.clone());
                        cx.notify();
                    })),
            );
        }

        let servants = self.roster_cache.account_servants(&acct);
        let dex = self.roster_cache.dex_servants(&acct);
        let mcs = self.roster_cache.owned_mystic_codes(&acct);
        let eq_mc = self.roster_cache.equipped_mystic_code(&acct);

        let mut svt_list = div().flex().flex_col().gap(px(5.0));
        if servants.is_empty() {
            svt_list = svt_list.child(
                div()
                    .text_xs()
                    .text_color(text_muted())
                    .child("尚未缓存该账号的从者练度。运行战斗或从者箱扫描后会自动写入 config/roster.json。"),
            );
        } else {
            for prof in servants.iter().take(30) {
                let name = self.servant_display_name(prof.servant_id);
                let lv = prof.level.map_or("-".into(), |v| format!("Lv.{v}"));
                let atk = prof.atk.map_or("-".into(), |v| format!("ATK {v}"));
                let np = prof.np_level.map_or("-".into(), |v| format!("NP{v}"));
                let sk = prof
                    .skills
                    .map_or("-".into(), |s| format!("{}/{}/{}", s[0], s[1], s[2]));
                let ce = prof.ce_name.as_deref().unwrap_or("—");
                svt_list = svt_list.child(
                    div()
                        .px(px(9.0))
                        .py(px(5.0))
                        .rounded(px(7.0))
                        .bg(bg_elevated())
                        .border_1()
                        .border_color(border_subtle())
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_xs()
                        .child(
                            div()
                                .font_weight(FontWeight::BOLD)
                                .text_color(text_primary())
                                .child(name),
                        )
                        .child(
                            div()
                                .text_color(text_secondary())
                                .child(format!("{lv} · {atk} · {np} · 技能 {sk} · 礼装 {ce}")),
                        ),
                );
            }
        }

        let pinned_mc = self.settings.preferred_mystic_code_id;
        let mut mc_row = div().flex().flex_wrap().gap(px(6.0));
        if mcs.is_empty() {
            mc_row = mc_row.child(
                div()
                    .text_xs()
                    .text_color(text_muted())
                    .child("暂无御主礼装缓存"),
            );
        } else {
            let auto_selected = pinned_mc.is_none();
            let auto_label = if self.settings.auto_switch_mystic_code {
                if auto_selected { "✓ 自动选择最优" } else { "自动选择最优" }
            } else if auto_selected {
                "✓ 保持游戏当前"
            } else {
                "保持游戏当前"
            };
            mc_row = mc_row.child(
                secondary_button(auto_label, auto_selected)
                    .id("cfg-mc-auto")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.settings.preferred_mystic_code_id = None;
                        this.save_settings();
                        cx.notify();
                    })),
            );
            for mc in mcs {
                let is_eq = eq_mc.is_some_and(|(id, _)| id == mc.id);
                let is_pinned = pinned_mc == Some(mc.id);
                let mc_id = mc.id;
                mc_row = mc_row.child(
                    secondary_button(
                        format!(
                            "{}{} Lv.{}{}",
                            if is_pinned { "✓ " } else { "" },
                            mc.name,
                            mc.level,
                            if is_eq { " ★" } else { "" }
                        ),
                        is_pinned,
                    )
                    .id(ElementId::Name(SharedString::from(format!(
                        "cfg-mc-{mc_id}"
                    ))))
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        if this.settings.preferred_mystic_code_id == Some(mc_id) {
                            this.settings.preferred_mystic_code_id = None;
                        } else {
                            this.settings.preferred_mystic_code_id = Some(mc_id);
                        }
                        this.save_settings();
                        cx.notify();
                    })),
                );
            }
        }

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                comic_card()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_color(ink_outline())
                            .child("账号切换与进度"),
                    )
                    .child(acct_row)
                    .child(div().text_xs().text_color(text_secondary()).child(format!(
                        "主线进度: {} | 已缓存从者: {} 名 | 图鉴已召唤: {} 名",
                        self.story_progress.summary_label(),
                        servants.len(),
                        dex.len()
                    ))),
            )
            .child(
                comic_card()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::EXTRA_BOLD)
                                    .text_color(ink_outline())
                                    .child(format!("御主魔术礼装 ({} 套)", mcs.len())),
                            )
                            .child({
                                let scanning_mc = self.run_kind == RunKind::MysticCodeScan
                                    && self.is_running();
                                secondary_button(
                                    if scanning_mc {
                                        "■ 停止扫描礼装"
                                    } else {
                                        "↻ 扫描御主礼装"
                                    },
                                    scanning_mc,
                                )
                                .id("cfg-scan-mc")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    if this.run_kind == RunKind::MysticCodeScan && this.is_running() {
                                        this.stop_active_worker();
                                    } else {
                                        this.start_mystic_code_scan(cx);
                                    }
                                    cx.notify();
                                }))
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(text_muted())
                            .child("在「队伍确认」或「御主装备」界面点击「扫描御主礼装」，将自动遍历并保存全部礼装及等级到 config/roster.json。"),
                    )
                    .child(mc_row),
            )
            .child(
                comic_card()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_color(ink_outline())
                            .child(format!("已缓存从者箱 (前 30 / 共 {} 名)", servants.len())),
                    )
                    .child(svt_list),
            )
    }

    fn render_config_engine(&self, cx: &mut Context<Self>) -> Div {
        let s = &self.settings;
        let (outer, body) = comic_banded_card(
            "设备与自动化引擎",
            bg_accent_tint(),
            accent_blue(),
            Some(badge("config/ui_settings.json", bg_surface(), accent_blue())),
        );
        outer.child(
            body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(text_secondary())
                            .child("ADB 序列号:"),
                    )
                    .child(div().w(px(220.0)).child(self.serial_input.clone()))
                    .child(
                        secondary_button("应用并重连", false)
                            .id("eng-reconnect")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.save_settings();
                                this.start_idle_preview(cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(
                        secondary_button(
                            if s.use_scrcpy {
                                "✓ Scrcpy 零拷贝视频流"
                            } else {
                                "○ Scrcpy 视频流 (当前 ADB)"
                            },
                            s.use_scrcpy,
                        )
                        .id("eng-scrcpy")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.settings.use_scrcpy = !this.settings.use_scrcpy;
                            this.save_settings();
                            this.start_idle_preview(cx);
                            cx.notify();
                        })),
                    )
                    .child(
                        secondary_button(
                            if s.use_hybrid_scrcpy {
                                "✓ 混合按需编码 (蓝栈省电)"
                            } else {
                                "○ 原版连续编码 (兼容模式)"
                            },
                            s.use_hybrid_scrcpy,
                        )
                        .id("eng-scrcpy-hybrid")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.settings.use_hybrid_scrcpy = !this.settings.use_hybrid_scrcpy;
                            this.save_settings();
                            cx.notify();
                        })),
                    )
                    .child(
                        secondary_button(
                            if s.dry_run {
                                "✓ Dry-Run 只读模式"
                            } else {
                                "○ Dry-Run 只读模式"
                            },
                            s.dry_run,
                        )
                        .id("eng-dry")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.settings.dry_run = !this.settings.dry_run;
                            this.save_settings();
                            cx.notify();
                        })),
                    )
                    .child(
                        secondary_button(
                            if s.auto_master_skill {
                                "✓ 自动御主技能"
                            } else {
                                "○ 自动御主技能"
                            },
                            s.auto_master_skill,
                        )
                        .id("eng-ms")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.settings.auto_master_skill = !this.settings.auto_master_skill;
                            this.save_settings();
                            cx.notify();
                        })),
                    )
                    .child(
                        secondary_button(
                            if s.auto_switch_mystic_code {
                                "✓ 自动切换御主礼装"
                            } else {
                                "○ 自动切换御主礼装"
                            },
                            s.auto_switch_mystic_code,
                        )
                        .id("eng-mc")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.settings.auto_switch_mystic_code =
                                !this.settings.auto_switch_mystic_code;
                            this.save_settings();
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(text_secondary())
                                    .child(format!("Tick 间隔: {}ms", s.interval_ms)),
                            )
                            .child(
                                secondary_button("-50", false)
                                    .id("eng-int-dec")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.settings.interval_ms =
                                            this.settings.interval_ms.saturating_sub(50).max(150);
                                        this.save_settings();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                secondary_button("+50", false)
                                    .id("eng-int-inc")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.settings.interval_ms =
                                            (this.settings.interval_ms + 50).min(2000);
                                        this.save_settings();
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(text_secondary())
                                    .child(format!("最大回合: {}", s.max_turns)),
                            )
                            .child(
                                secondary_button("-5", false)
                                    .id("eng-turn-dec")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.settings.max_turns =
                                            this.settings.max_turns.saturating_sub(5).max(5);
                                        this.save_settings();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                secondary_button("+5", false)
                                    .id("eng-turn-inc")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.settings.max_turns =
                                            (this.settings.max_turns + 5).min(100);
                                        this.save_settings();
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(text_secondary())
                                    .child(format!("未知容忍: {}", s.unknown_limit)),
                            )
                            .child(
                                secondary_button("-5", false)
                                    .id("eng-unk-dec")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.settings.unknown_limit =
                                            this.settings.unknown_limit.saturating_sub(5).max(10);
                                        this.save_settings();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                secondary_button("+5", false)
                                    .id("eng-unk-inc")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.settings.unknown_limit =
                                            (this.settings.unknown_limit + 5).min(120);
                                        this.save_settings();
                                        cx.notify();
                                    })),
                            ),
                    ),
            ),
        )
    }

    // ── Tab 6: Logs (运行日志) ────────────────────────────────────────────────

    fn render_logs(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut rows = div()
            .id("logs-scroll")
            .flex_1()
            .overflow_y_scroll()
            .bg(bg_surface())
            .border_2()
            .border_color(ink_outline())
            .rounded(px(12.0))
            .shadow(comic_shadow(2.0))
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(3.0))
            .text_xs();

        let mut shown = 0usize;
        for line in &self.logs {
            let keep = match self.log_filter {
                LogFilter::All => true,
                LogFilter::Errors => {
                    line.contains("[ERROR]") || line.contains("stop=") || line.contains("失败")
                }
                LogFilter::Battle => {
                    line.contains("Battle")
                        || line.contains("[DIAG]")
                        || line.contains("[REPLAY]")
                        || line.contains("[AUTO_RAISE]")
                        || line.contains("[CE_BOMB]")
                        || line.contains("[DEX]")
                        || line.contains("[MC_SCAN]")
                }
            };
            if !keep {
                continue;
            }
            shown += 1;
            let color = if line.contains("[ERROR]") || line.contains("stop=") {
                accent_red()
            } else if line.contains("[DIAG]")
                || line.contains("[AUTO_RAISE]")
                || line.contains("[CE_BOMB]")
                || line.contains("[REC]")
            {
                accent_amber()
            } else if line.contains("[SCRCPY")
                || line.contains("[GPUI]")
                || line.contains("[DEX]")
                || line.contains("[MC_SCAN]")
            {
                accent_blue()
            } else {
                text_primary()
            };
            rows = rows.child(div().text_color(color).child(line.clone()));
        }

        div()
            .flex_1()
            .size_full()
            .p(px(18.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                secondary_button("全部", self.log_filter == LogFilter::All)
                                    .id("log-flt-all")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.log_filter = LogFilter::All;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                secondary_button(
                                    "错误与停机",
                                    self.log_filter == LogFilter::Errors,
                                )
                                .id("log-flt-err")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.log_filter = LogFilter::Errors;
                                    cx.notify();
                                })),
                            )
                            .child(
                                secondary_button(
                                    "战斗与诊断",
                                    self.log_filter == LogFilter::Battle,
                                )
                                .id("log-flt-battle")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.log_filter = LogFilter::Battle;
                                    cx.notify();
                                })),
                            )
                            .child(
                                div()
                                    .pl(px(8.0))
                                    .text_xs()
                                    .text_color(text_muted())
                                    .child(format!("显示 {shown} / 共 {} 条", self.logs.len())),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .child(
                                secondary_button("清空界面日志", false)
                                    .id("logs-clear")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.logs.clear();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                secondary_button("打开 logs/ 目录", false)
                                    .id("logs-open-dir")
                                    .on_click(cx.listener(|this, _ev, _window, _cx| {
                                        open_in_finder(&this.root.join("logs"));
                                    })),
                            ),
                    ),
            )
            .child(rows)
            .into_any_element()
    }
}

impl Render for FgoGpuiApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.active_tab {
            Tab::Dashboard => self.render_dashboard(cx),
            Tab::Pipeline => self.render_pipeline(cx),
            Tab::AutoRaise => self.render_auto_raise(cx),
            Tab::CeBomb => self.render_ce_bomb(cx),
            Tab::Replay => self.render_replay(cx),
            Tab::Config => self.render_config(cx),
            Tab::Logs => self.render_logs(cx),
        };

        div()
            .size_full()
            .bg(bg_canvas())
            .text_color(text_primary())
            .flex()
            .child(self.render_sidebar(cx))
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(self.render_header(cx))
                    .child(body),
            )
    }
}

#[cfg(target_os = "macos")]
fn set_macos_dock_icon() {
    const ICON_PNG: &[u8] = include_bytes!("../assets/app_icon.png");
    unsafe extern "C" {
        fn fgo_set_macos_dock_icon(png_bytes: *const u8, len: usize);
    }
    unsafe {
        fgo_set_macos_dock_icon(ICON_PNG.as_ptr(), ICON_PNG.len());
    }
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    Application::new().run(move |cx: &mut App| {
        #[cfg(target_os = "macos")]
        set_macos_dock_icon();

        let bounds = Bounds::centered(None, size(px(1380.0), px(840.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("FGA".into()),
                    ..Default::default()
                }),
                window_min_size: Some(size(px(1100.0), px(700.0))),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| FgoGpuiApp::new(window, cx)),
        )
        .expect("open GPUI main window");
        cx.activate(true);
    });
}
