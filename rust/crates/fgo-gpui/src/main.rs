//! FGO Autoplay — Zero-Copy macOS GPUI Workbench (`FGA · APRIL EDITION`).
//!
//! Renders Scrcpy H.264 frames decoded by Apple VideoToolbox (`420f` IOSurface `CVPixelBuffer`)
//! directly into Metal via a rate-limited `VideoViewport` child entity (`gpui::surface()`).

mod config;
mod dispatch_client;
mod input;
mod member_runner;
mod secret_store;
mod server_client;
mod servants;
mod theme;
mod viewport;
mod worker;
mod views;

use std::collections::{BTreeSet, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use fgo_device::ScrcpyFrameStream;
use fgo_scene::battle_recorder::load_raw_manifest;
use fgo_scene::{
    ApplePolicy, AutoRaiseConfig, AutoRaiseTarget, CeBombBaseMode, CeBombConfig,
    ChaldeaGateScope, EnhanceDb, LiveRecordingConfig, OcrRoiConfig, PipelineConfig, QuestNavMode,
    RecordedBattleSession, RecordingSessionSummary, RosterCache, RunRecordStore, SceneConfig,
    StoryProgressTracker, SupportConfig, delete_recorded_session, describe_battle_script,
    export_session_to_fga, format_cst_pretty, list_recorded_sessions, load_recorded_session,
    now_unix_secs, recordings_root,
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
use crate::dispatch_client::{
    AccountBinding, AccountChange, DEMO_DISPATCH_URL, DispatchClient,
    DispatchLaunchMode, DispatchProcess, IssuedBatch, LIVE_DISPATCH_URL, Overview,
    format_order_time, needs_dispatch_poll, normalize_loopback_url, order_phase_label,
    order_state_label, read_local_live_admin_token, should_reset_on_mode_change, validate_alias,
};
use crate::input::{TextInput, TextInputChanged};
use crate::member_runner::{MemberRunnerConfig, MemberRunnerHandle};
use crate::server_client::{
    IssuedResp, MemberKeyResp, MemberMeResp, ServerClient, ServiceType, SrvAdminOverview,
    SrvMemberAction, format_daily_quests_spec, parse_daily_quests_spec,
};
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
    MemberOrderLiveState,
    bind_frame_wakeup, compact_transport_badge, export_stream_regression_pack, open_in_finder,
    spawn_account_switch_worker, spawn_auto_raise_worker, spawn_ce_bomb_worker,
    spawn_dex_scan_worker, spawn_idle_preview, spawn_manual_recorder,
    spawn_mystic_code_scan_worker, spawn_replay_analyzer, spawn_scene_worker,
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
    Dispatch,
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
        Tab::Dispatch,
    ];
    const SYSTEM: &'static [Tab] = &[Tab::Config, Tab::Logs];

    fn label(self) -> &'static str {
        match self {
            Tab::Dashboard => "控制台",
            Tab::Pipeline => "一条龙",
            Tab::AutoRaise => "自动养成",
            Tab::CeBomb => "礼装搓丸子",
            Tab::Replay => "战斗复盘",
            Tab::Dispatch => "委托调度",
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
            Tab::Dispatch => "⇄",
            Tab::Config => "⚙",
            Tab::Logs => "≡",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DispatchSubTab {
    Orders,
    Accounts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DispatchMode {
    Server,
    LegacyLocal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ServerRole {
    Member,
    Admin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ServerAdminSubTab {
    Orders,
    Members,
}

struct ServerPanelState {
    mode: DispatchMode,
    role: ServerRole,
    subtab: ServerAdminSubTab,
    url: String,
    admin_user: String,
    admin_pass: String,
    admin_token: String,
    admin_name: String,
    member_token: String,
    member_key_saved: bool,
    issue_count: u32,
    issue_note: String,
    issue_quest: String,
    issue_service_type: Option<ServiceType>,
    issue_runs: u32,
    issue_alias: String,
    issue_monthly_days: u32,
    issue_monthly_reset_hour: u32,
    issue_monthly_login: bool,
    issue_monthly_presents: bool,
    issue_monthly_missions: bool,
    issue_daily_spec: String,
    editing_order_id: Option<String>,
    editing_service_type: Option<ServiceType>,
    edit_paused: bool,
    edit_login: bool,
    edit_presents: bool,
    edit_missions: bool,
    edit_days: u32,
    edit_reset_hour: u32,
    edit_runs: u32,
    edit_alias: String,
    edit_quest: String,
    edit_daily_spec: String,
    new_member_name: String,
    new_member_conc: i32,
    filter: String,
    page: u32,
    epoch: u64,
    busy: bool,
    poll_running: bool,
    error: Option<String>,
    overview: Option<SrvAdminOverview>,
    issued: Option<IssuedResp>,
    shown_member_key: Option<MemberKeyResp>,
    member_me: Option<MemberMeResp>,
    confirm_release_id: Option<String>,
    confirm_delete_id: Option<String>,
    confirm_live_runner: bool,
    local_busy_flag: Arc<AtomicBool>,
    worker_proc: Option<MemberRunnerHandle>,
    worker_gen: u64,
    worker_logs: VecDeque<String>,
    active_order: Option<MemberOrderLiveState>,
}

impl Default for ServerPanelState {
    fn default() -> Self {
        Self {
            mode: DispatchMode::Server,
            role: ServerRole::Admin,
            subtab: ServerAdminSubTab::Orders,
            url: LIVE_DISPATCH_URL.to_string(),
            admin_user: String::new(),
            admin_pass: String::new(),
            admin_token: String::new(),
            admin_name: String::new(),
            member_token: String::new(),
            member_key_saved: false,
            issue_count: 1,
            issue_note: String::new(),
            issue_quest: String::new(),
            issue_service_type: None,
            issue_runs: 1,
            issue_alias: String::new(),
            issue_monthly_days: 30,
            issue_monthly_reset_hour: 4,
            issue_monthly_login: true,
            issue_monthly_presents: true,
            issue_monthly_missions: true,
            issue_daily_spec: String::new(),
            editing_order_id: None,
            editing_service_type: None,
            edit_paused: false,
            edit_login: true,
            edit_presents: true,
            edit_missions: true,
            edit_days: 30,
            edit_reset_hour: 4,
            edit_runs: 1,
            edit_alias: String::new(),
            edit_quest: String::new(),
            edit_daily_spec: String::new(),
            new_member_name: String::new(),
            new_member_conc: 1,
            filter: String::new(),
            page: 0,
            epoch: 0,
            busy: false,
            poll_running: false,
            error: None,
            overview: None,
            issued: None,
            shown_member_key: None,
            member_me: None,
            confirm_release_id: None,
            confirm_delete_id: None,
            confirm_live_runner: false,
            local_busy_flag: Arc::new(AtomicBool::new(false)),
            worker_proc: None,
            worker_gen: 0,
            worker_logs: VecDeque::new(),
            active_order: None,
        }
    }
}

impl ServerPanelState {
    fn push_worker_line(&mut self, line: String) {
        if self.worker_logs.len() >= 80 {
            self.worker_logs.pop_front();
        }
        self.worker_logs.push_back(line);
    }

    fn clear_admin_session(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.admin_token.clear();
        self.admin_name.clear();
        self.overview = None;
        self.issued = None;
        self.shown_member_key = None;
        self.confirm_release_id = None;
        self.busy = false;
    }
}

struct DispatchState {
    url: String,
    token: String,
    connected: bool,
    mode_key: Option<(String, bool, bool)>,
    busy: bool,
    poll_running: bool,
    poll_gen: u64,
    request_seq: u64,
    error: Option<String>,
    last_updated_at: Option<i64>,
    overview: Option<Overview>,
    state_filter: String,
    page: u32,
    subtab: DispatchSubTab,
    issue_account: String,
    issue_count: u32,
    issuing: bool,
    issue_error: Option<String>,
    issued_batch: Option<IssuedBatch>,
    confirm_discard_batch: bool,
    saved_txt_notice: Option<String>,
    editor_open: bool,
    editing_alias: Option<String>,
    editing_previous: Vec<String>,
    draft_alias: String,
    draft_nickname: String,
    draft_instances: BTreeSet<String>,
    saving_account: bool,
    account_error: Option<String>,
    confirm_release_id: Option<String>,
    confirm_retry_id: Option<String>,
    releasing_order: bool,
    process: Option<DispatchProcess>,
    process_gen: u64,
    process_stopping: bool,
    confirm_start_live: bool,
    launcher_logs: VecDeque<String>,
}

impl Default for DispatchState {
    fn default() -> Self {
        Self {
            url: LIVE_DISPATCH_URL.to_string(),
            token: String::new(),
            connected: false,
            mode_key: None,
            busy: false,
            poll_running: false,
            poll_gen: 0,
            request_seq: 0,
            error: None,
            last_updated_at: None,
            overview: None,
            state_filter: String::new(),
            page: 0,
            subtab: DispatchSubTab::Orders,
            issue_account: String::new(),
            issue_count: 1,
            issuing: false,
            issue_error: None,
            issued_batch: None,
            confirm_discard_batch: false,
            saved_txt_notice: None,
            editor_open: false,
            editing_alias: None,
            editing_previous: Vec::new(),
            draft_alias: String::new(),
            draft_nickname: String::new(),
            draft_instances: BTreeSet::new(),
            saving_account: false,
            account_error: None,
            confirm_release_id: None,
            confirm_retry_id: None,
            releasing_order: false,
            process: None,
            process_gen: 0,
            process_stopping: false,
            confirm_start_live: false,
            launcher_logs: VecDeque::new(),
        }
    }
}

impl DispatchState {
    fn clear_session_data(&mut self) {
        self.overview = None;
        self.mode_key = None;
        self.last_updated_at = None;
        self.state_filter.clear();
        self.page = 0;
        self.subtab = DispatchSubTab::Orders;
        self.issue_account.clear();
        self.issuing = false;
        self.issue_error = None;
        self.issued_batch = None;
        self.confirm_discard_batch = false;
        self.saved_txt_notice = None;
        self.editor_open = false;
        self.editing_alias = None;
        self.editing_previous.clear();
        self.draft_alias.clear();
        self.draft_nickname.clear();
        self.draft_instances.clear();
        self.saving_account = false;
        self.account_error = None;
        self.confirm_release_id = None;
        self.confirm_retry_id = None;
        self.releasing_order = false;
    }

    fn push_launcher_line(&mut self, line: String) {
        if self.launcher_logs.len() >= 40 {
            self.launcher_logs.pop_front();
        }
        self.launcher_logs.push_back(line);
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
    AccountSwitch,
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
    account_switch_input: Entity<TextInput>,
    dispatch_url_input: Entity<TextInput>,
    dispatch_token_input: Entity<TextInput>,
    dispatch_count_input: Entity<TextInput>,
    dispatch_alias_input: Entity<TextInput>,
    dispatch_nickname_input: Entity<TextInput>,
    srv_url_input: Entity<TextInput>,
    srv_admin_user_input: Entity<TextInput>,
    srv_admin_pass_input: Entity<TextInput>,
    srv_member_key_input: Entity<TextInput>,
    srv_issue_note_input: Entity<TextInput>,
    srv_issue_quest_input: Entity<TextInput>,
    srv_issue_runs_input: Entity<TextInput>,
    srv_issue_alias_input: Entity<TextInput>,
    srv_issue_daily_input: Entity<TextInput>,
    srv_issue_count_input: Entity<TextInput>,
    srv_edit_alias_input: Entity<TextInput>,
    srv_edit_quest_input: Entity<TextInput>,
    srv_edit_runs_input: Entity<TextInput>,
    srv_edit_daily_input: Entity<TextInput>,
    srv_member_name_input: Entity<TextInput>,
    dispatch: DispatchState,
    srv: ServerPanelState,
    _subscriptions: Vec<Subscription>,

    // Auto-Raise & Support visual servant picker filters
    ar_only_dex: bool,
    ar_rarity: RarityFilter,
    ar_class: ClassFilter,
    ar_search_query: String,
    sup_rarity: RarityFilter,
    sup_class: ClassFilter,
    sup_search_query: String,
    account_switch_target: String,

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
    live_farm_runs: Option<Arc<AtomicU32>>,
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
        let account_switch_input = cx.new(|cx| {
            TextInput::new("", "目标 Bilibili 昵称（仅切换登录记录中的账号）", cx)
        });
        let dispatch_url_input = cx.new(|cx| {
            TextInput::new(LIVE_DISPATCH_URL, "http://127.0.0.1:8732", cx)
        });
        let dispatch_token_input = cx.new(|cx| {
            TextInput::new("", "粘贴管理密钥（仅存内存，不会写入配置或日志）", cx)
                .with_masked(true)
        });
        let dispatch_count_input = cx.new(|cx| TextInput::new("1", "1–100", cx));
        let dispatch_alias_input = cx.new(|cx| {
            TextInput::new("", "例如 player_b（英文字母、数字、下划线）", cx)
        });
        let dispatch_nickname_input = cx.new(|cx| {
            TextInput::new("", "登录记录中显示的完整 B 站昵称", cx)
        });
        let saved_member_token = secret_store::load_member_token().unwrap_or_default();
        let member_key_saved = !saved_member_token.is_empty();
        let srv_url_init = settings.srv_url.clone();
        let srv_init = ServerPanelState {
            role: if settings.srv_role_member {
                ServerRole::Member
            } else {
                ServerRole::Admin
            },
            url: srv_url_init.clone(),
            member_token: saved_member_token.clone(),
            member_key_saved,
            ..ServerPanelState::default()
        };

        let srv_url_input = cx.new(|cx| {
            TextInput::new(srv_url_init, "https://... 或 http://127.0.0.1:8732", cx)
        });
        let srv_admin_user_input = cx.new(|cx| TextInput::new("", "管理员账号名", cx));
        let srv_admin_pass_input = cx.new(|cx| {
            TextInput::new("", "管理员密码（仅存内存）", cx).with_masked(true)
        });
        let srv_member_key_input = cx.new(|cx| {
            TextInput::new(
                saved_member_token,
                "粘贴管理员发放的成员密钥（加密存入系统钥匙串）",
                cx,
            )
            .with_masked(true)
        });
        let srv_issue_note_input = cx.new(|cx| TextInput::new("", "备注（如 player_a，可选）", cx));
        let srv_issue_quest_input = cx.new(|cx| TextInput::new("", "关卡名 / 目标章节", cx));
        let srv_issue_runs_input = cx.new(|cx| TextInput::new("1", "次数/天数", cx));
        let srv_issue_alias_input = cx.new(|cx| TextInput::new("", "本地账号别名（可选）", cx));
        let srv_issue_daily_input = cx.new(|cx| TextInput::new("", "每日刷本：关卡*次数; 关卡2*2", cx));
        let srv_issue_count_input = cx.new(|cx| TextInput::new("1", "数量", cx));
        let srv_edit_alias_input = cx.new(|cx| TextInput::new("", "本地账号别名（留空清除）", cx));
        let srv_edit_quest_input = cx.new(|cx| TextInput::new("", "关卡名 / 目标章节", cx));
        let srv_edit_runs_input = cx.new(|cx| TextInput::new("30", "天数/次数", cx));
        let srv_edit_daily_input = cx.new(|cx| TextInput::new("", "每日刷本：关卡*次数; 关卡2*2", cx));
        let srv_member_name_input = cx.new(|cx| TextInput::new("", "成员名（如 mac-mini-01）", cx));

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
            &account_switch_input,
            |this, _inp, ev: &TextInputChanged, _cx| {
                this.account_switch_target = ev.0.clone();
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
        subscriptions.push(cx.subscribe(
            &dispatch_url_input,
            |this, _inp, ev: &TextInputChanged, cx| {
                this.dispatch.url = ev.0.clone();
                this.dispatch.confirm_start_live = false;
                cx.notify();
            },
        ));
        subscriptions.push(cx.subscribe(
            &dispatch_token_input,
            |this, _inp, ev: &TextInputChanged, cx| {
                this.dispatch.token = ev.0.trim().to_string();
                this.dispatch.error = None;
                cx.notify();
            },
        ));
        subscriptions.push(cx.subscribe(
            &dispatch_count_input,
            |this, _inp, ev: &TextInputChanged, cx| {
                if let Ok(n) = ev.0.trim().parse::<u32>() {
                    this.dispatch.issue_count = n.clamp(1, 100);
                }
                cx.notify();
            },
        ));
        subscriptions.push(cx.subscribe(
            &dispatch_alias_input,
            |this, _inp, ev: &TextInputChanged, cx| {
                this.dispatch.draft_alias = ev.0.trim().to_string();
                this.dispatch.account_error = None;
                cx.notify();
            },
        ));
        subscriptions.push(cx.subscribe(
            &dispatch_nickname_input,
            |this, _inp, ev: &TextInputChanged, cx| {
                this.dispatch.draft_nickname = ev.0.clone();
                this.dispatch.account_error = None;
                cx.notify();
            },
        ));
        subscriptions.push(cx.subscribe(
            &srv_url_input,
            |this, _inp, ev: &TextInputChanged, cx| {
                this.srv.url = ev.0.clone();
                this.settings.srv_url = ev.0.clone();
                this.save_settings();
                this.srv.error = None;
                cx.notify();
            },
        ));
        subscriptions.push(cx.subscribe(
            &srv_admin_user_input,
            |this, _inp, ev: &TextInputChanged, cx| {
                this.srv.admin_user = ev.0.clone();
                cx.notify();
            },
        ));
        subscriptions.push(cx.subscribe(
            &srv_admin_pass_input,
            |this, _inp, ev: &TextInputChanged, cx| {
                this.srv.admin_pass = ev.0.clone();
                cx.notify();
            },
        ));
        subscriptions.push(cx.subscribe(
            &srv_member_key_input,
            |this, _inp, ev: &TextInputChanged, cx| {
                this.srv.member_token = ev.0.trim().to_string();
                this.srv.error = None;
                cx.notify();
            },
        ));
        subscriptions.push(cx.subscribe(
            &srv_issue_note_input,
            |this, _inp, ev: &TextInputChanged, cx| {
                this.srv.issue_note = ev.0.clone();
                cx.notify();
            },
        ));
        subscriptions.push(cx.subscribe(
            &srv_issue_quest_input,
            |this, _inp, ev: &TextInputChanged, cx| {
                this.srv.issue_quest = ev.0.clone();
                cx.notify();
            },
        ));
        subscriptions.push(cx.subscribe(
            &srv_issue_runs_input,
            |this, _inp, ev: &TextInputChanged, cx| {
                if let Ok(n) = ev.0.trim().parse::<u32>() {
                    if this.srv.issue_service_type == Some(ServiceType::MonthlyLoop) {
                        this.srv.issue_monthly_days = n.clamp(1, 365);
                    } else {
                        this.srv.issue_runs = n.clamp(1, 999);
                    }
                }
                cx.notify();
            },
        ));
        subscriptions.push(cx.subscribe(
            &srv_issue_alias_input,
            |this, _inp, ev: &TextInputChanged, cx| {
                this.srv.issue_alias = ev.0.clone();
                cx.notify();
            },
        ));
        subscriptions.push(cx.subscribe(
            &srv_issue_daily_input,
            |this, _inp, ev: &TextInputChanged, cx| {
                this.srv.issue_daily_spec = ev.0.clone();
                cx.notify();
            },
        ));
        subscriptions.push(cx.subscribe(
            &srv_edit_alias_input,
            |this, _inp, ev: &TextInputChanged, cx| {
                this.srv.edit_alias = ev.0.clone();
                cx.notify();
            },
        ));
        subscriptions.push(cx.subscribe(
            &srv_edit_quest_input,
            |this, _inp, ev: &TextInputChanged, cx| {
                this.srv.edit_quest = ev.0.clone();
                cx.notify();
            },
        ));
        subscriptions.push(cx.subscribe(
            &srv_edit_runs_input,
            |this, _inp, ev: &TextInputChanged, cx| {
                if let Ok(n) = ev.0.trim().parse::<u32>() {
                    if this.srv.editing_service_type == Some(ServiceType::MonthlyLoop) {
                        this.srv.edit_days = n.clamp(1, 365);
                    } else {
                        this.srv.edit_runs = n.clamp(1, 999);
                    }
                }
                cx.notify();
            },
        ));
        subscriptions.push(cx.subscribe(
            &srv_edit_daily_input,
            |this, _inp, ev: &TextInputChanged, cx| {
                this.srv.edit_daily_spec = ev.0.clone();
                cx.notify();
            },
        ));
        subscriptions.push(cx.subscribe(
            &srv_issue_count_input,
            |this, _inp, ev: &TextInputChanged, cx| {
                if let Ok(n) = ev.0.trim().parse::<u32>() {
                    this.srv.issue_count = n.clamp(1, 100);
                }
                cx.notify();
            },
        ));
        subscriptions.push(cx.subscribe(
            &srv_member_name_input,
            |this, _inp, ev: &TextInputChanged, cx| {
                this.srv.new_member_name = ev.0.clone();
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
            account_switch_input,
            dispatch_url_input,
            dispatch_token_input,
            dispatch_count_input,
            dispatch_alias_input,
            dispatch_nickname_input,
            srv_url_input,
            srv_admin_user_input,
            srv_admin_pass_input,
            srv_member_key_input,
            srv_issue_note_input,
            srv_issue_quest_input,
            srv_issue_runs_input,
            srv_issue_alias_input,
            srv_issue_daily_input,
            srv_issue_count_input,
            srv_edit_alias_input,
            srv_edit_quest_input,
            srv_edit_runs_input,
            srv_edit_daily_input,
            srv_member_name_input,
            dispatch: DispatchState::default(),
            srv: srv_init,
            _subscriptions: subscriptions,
            ar_only_dex: false,
            ar_rarity: RarityFilter::Star5,
            ar_class: ClassFilter::All,
            ar_search_query: String::new(),
            sup_rarity: RarityFilter::Star5,
            sup_class: ClassFilter::All,
            sup_search_query: String::new(),
            account_switch_target: String::new(),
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
            live_farm_runs: None,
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

    fn is_local_running(&self) -> bool {
        self.worker_running
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
    }

    fn is_member_busy(&self) -> bool {
        self.srv
            .worker_proc
            .as_ref()
            .is_some_and(|h| h.busy.load(Ordering::SeqCst))
    }

    fn is_running(&self) -> bool {
        self.is_local_running() || self.is_member_busy()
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

    fn set_farm_runs(&mut self, runs: u32) {
        self.settings.farm_max_runs = runs;
        if let Some(target) = &self.live_farm_runs {
            target.store(runs, Ordering::Relaxed);
        }
        self.save_settings();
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
        if self.is_local_running() {
            if let Some(flag) = &self.worker_running {
                flag.store(false, Ordering::SeqCst);
            }
            self.push_log("[UI] 已发送停止信号，等待当前动作安全收尾...".into());
        } else if self.is_member_busy() {
            if let Some(proc) = &self.srv.worker_proc {
                proc.stop();
            }
            self.push_log("[UI] 已发送下线停止信号，正在安全停止成员接单...".into());
        } else {
            self.push_log("[UI] 当前无运行中的任务。".into());
        }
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
        self.last_tick = None;
        self.live_farm_runs = (pipeline.is_none() && scene_cfg.nav_mode == QuestNavMode::FreeFarm)
            .then(|| Arc::new(AtomicU32::new(scene_cfg.farm_max_runs)));
        let running = spawn_scene_worker(
            prev_join,
            self.settings.serial.clone(),
            self.settings.use_scrcpy,
            self.settings.use_hybrid_scrcpy,
            self.root.clone(),
            self.assets.clone(),
            scene_cfg,
            self.live_farm_runs.clone(),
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

    fn start_account_switch(&mut self, cx: &mut Context<Self>) {
        if self.is_running() {
            return;
        }
        let target = self.account_switch_target.trim().to_string();
        if target.is_empty() {
            self.status_toast = Some("请先输入目标账号昵称".into());
            cx.notify();
            return;
        }
        let prev_join = self
            .idle_preview
            .take()
            .and_then(|mut h| h.cancel_and_take_join());
        self.active_stream = None;
        self.last_stop_reason = None;
        self.status_toast = Some(format!("正在切换至账号 '{target}'..."));
        self.run_kind = RunKind::AccountSwitch;
        let running = spawn_account_switch_worker(
            prev_join,
            self.settings.serial.clone(),
            self.settings.use_scrcpy,
            self.settings.use_hybrid_scrcpy,
            self.root.clone(),
            target,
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
                if visible {
                    self.ensure_dispatch_poll(cx);
                    self.ensure_server_poll(cx);
                }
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
                let member_order_active = self.is_member_busy() || self.srv.active_order.is_some();
                if !member_order_active {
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
                self.live_farm_runs = None;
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
            AppEvent::AccountSwitched(name) => {
                self.story_progress.set_active_account(name.clone());
                self.roster_cache =
                    RosterCache::load(&self.root.join("config").join("roster.json"));
                self.status_toast = Some(format!("已切换至账号 {name}"));
                self.push_log(format!("[ACCOUNT] 本地账号上下文已同步至 '{name}'"));
            }
            AppEvent::DispatchOverview {
                gen,
                seq,
                url,
                result,
            } => {
                if gen != self.dispatch.poll_gen || seq < self.dispatch.request_seq {
                    return;
                }
                self.dispatch.busy = false;
                match result {
                    Ok(ov) => {
                        if should_reset_on_mode_change(
                            self.dispatch.mode_key.as_ref(),
                            &url,
                            &ov.info,
                        ) {
                            self.dispatch.clear_session_data();
                        }
                        self.dispatch.mode_key = Some((url.clone(), ov.info.live, ov.info.pool));
                        self.dispatch.connected = true;
                        self.dispatch.error = None;
                        self.dispatch.last_updated_at = Some(now_unix_secs() as i64);
                        if let Some(aliases) = &ov.accounts {
                            if !aliases.iter().any(|a| a == &self.dispatch.issue_account) {
                                self.dispatch.issue_account =
                                    aliases.first().cloned().unwrap_or_default();
                            }
                        } else {
                            self.dispatch.issue_account.clear();
                        }
                        if ov.management.is_none() {
                            self.dispatch.subtab = DispatchSubTab::Orders;
                            self.dispatch.editor_open = false;
                        }
                        self.dispatch.overview = Some(ov);
                        self.ensure_dispatch_poll(cx);
                    }
                    Err(err) => {
                        if err.is_unauthorized() {
                            self.disconnect_dispatch(Some(err.message()), cx);
                        } else {
                            let msg = err.message();
                            self.dispatch.error = Some(msg);
                            if self.dispatch.overview.is_none() {
                                self.dispatch.connected = false;
                            }
                        }
                    }
                }
            }
            AppEvent::DispatchIssued { gen, result } => {
                if gen != self.dispatch.poll_gen {
                    return;
                }
                self.dispatch.issuing = false;
                match result {
                    Ok(batch) => {
                        let count = batch.codes.len();
                        self.dispatch.issue_error = None;
                        self.dispatch.confirm_discard_batch = false;
                        self.dispatch.saved_txt_notice = None;
                        self.dispatch.issued_batch = Some(batch);
                        self.dispatch.page = 0;
                        self.dispatch.state_filter.clear();
                        self.status_toast = Some(format!("已生成 {count} 张兑换码"));
                        self.refresh_dispatch_overview(cx);
                    }
                    Err(err) => {
                        if err.is_unauthorized() {
                            self.disconnect_dispatch(Some(err.message()), cx);
                        } else {
                            self.dispatch.issue_error = Some(err.message());
                        }
                    }
                }
            }
            AppEvent::DispatchAccountSaved { gen, result } => {
                if gen != self.dispatch.poll_gen {
                    return;
                }
                self.dispatch.saving_account = false;
                match result {
                    Ok(alias) => {
                        self.dispatch.editor_open = false;
                        self.dispatch.editing_alias = None;
                        self.dispatch.editing_previous.clear();
                        self.dispatch.draft_alias.clear();
                        self.dispatch.draft_nickname.clear();
                        self.dispatch.draft_instances.clear();
                        self.dispatch_alias_input.update(cx, |inp, cx| inp.set_value("", cx));
                        self.dispatch_nickname_input
                            .update(cx, |inp, cx| inp.set_value("", cx));
                        self.dispatch.account_error = None;
                        self.dispatch.issue_account = alias.clone();
                        self.status_toast = Some(format!("账号 {alias} 已保存"));
                        self.refresh_dispatch_overview(cx);
                    }
                    Err(err) => {
                        if err.is_unauthorized() {
                            self.disconnect_dispatch(Some(err.message()), cx);
                        } else {
                            self.dispatch.account_error = Some(err.message());
                        }
                    }
                }
            }
            AppEvent::DispatchOrderReleased { gen, result } => {
                if gen != self.dispatch.poll_gen {
                    return;
                }
                self.dispatch.releasing_order = false;
                self.dispatch.confirm_release_id = None;
                match result {
                    Ok(id) => {
                        self.dispatch.error = None;
                        self.status_toast = Some(format!("已关闭待核查订单 {}", &id[..id.len().min(8)]));
                        self.refresh_dispatch_overview(cx);
                    }
                    Err(err) => {
                        if err.is_unauthorized() {
                            self.disconnect_dispatch(Some(err.message()), cx);
                        } else {
                            self.dispatch.error = Some(err.message());
                        }
                    }
                }
            }
            AppEvent::DispatchOrderRetried { gen, result } => {
                if gen != self.dispatch.poll_gen {
                    return;
                }
                self.dispatch.releasing_order = false;
                self.dispatch.confirm_retry_id = None;
                match result {
                    Ok(id) => {
                        self.dispatch.error = None;
                        self.status_toast = Some(format!("已重排订单 {}", &id[..id.len().min(8)]));
                        self.refresh_dispatch_overview(cx);
                    }
                    Err(err) => {
                        if err.is_unauthorized() {
                            self.disconnect_dispatch(Some(err.message()), cx);
                        } else {
                            self.dispatch.error = Some(err.message());
                        }
                    }
                }
            }
            AppEvent::DispatchProcessLine { gen, line } => {
                if gen == self.dispatch.process_gen {
                    self.dispatch.push_launcher_line(line);
                }
            }
            AppEvent::DispatchAutoToken { gen, mode, token } => {
                if gen != self.dispatch.process_gen || mode != DispatchLaunchMode::DemoPool {
                    return;
                }
                self.dispatch.url = mode.url().to_string();
                self.dispatch_url_input
                    .update(cx, |inp, cx| inp.set_value(mode.url(), cx));
                self.dispatch.token = token;
                self.dispatch_token_input
                    .update(cx, |inp, cx| inp.set_value("", cx));
                self.dispatch.error = None;
                self.dispatch.push_launcher_line("[已连接演示服务并载入内存密钥]".into());
                self.connect_dispatch(cx);
            }
            AppEvent::DispatchLiveReady { gen } => {
                if gen != self.dispatch.process_gen {
                    return;
                }
                self.dispatch.url = LIVE_DISPATCH_URL.to_string();
                self.dispatch_url_input
                    .update(cx, |inp, cx| inp.set_value(LIVE_DISPATCH_URL, cx));
                match read_local_live_admin_token() {
                    Ok(token) => {
                        self.dispatch.token = token;
                        self.dispatch_token_input
                            .update(cx, |inp, cx| inp.set_value("", cx));
                        self.dispatch.push_launcher_line("[已读取本机实机管理密钥并连接]".into());
                        self.connect_dispatch(cx);
                    }
                    Err(msg) => {
                        self.dispatch.error = Some(msg);
                    }
                }
            }
            AppEvent::DispatchProcessExited { gen, mode, code } => {
                if gen != self.dispatch.process_gen {
                    return;
                }
                let was_stopping = self.dispatch.process_stopping;
                self.dispatch.process = None;
                self.dispatch.process_stopping = false;
                self.dispatch.push_launcher_line(match (was_stopping, code) {
                    (true, _) => format!("[已停止 {}]", mode.label()),
                    (false, Some(c)) => format!("[{} 已退出，状态码 {c}]", mode.label()),
                    (false, None) => format!("[{} 已退出]", mode.label()),
                });
                if self.dispatch.mode_key.as_ref().is_some_and(|(u, _, _)| u == mode.url()) {
                    self.disconnect_dispatch(None, cx);
                }
            }
            AppEvent::SrvAdminLogin { gen, result } => {
                if gen != self.srv.epoch {
                    return;
                }
                self.srv.busy = false;
                self.srv.admin_pass.clear();
                self.srv_admin_pass_input.update(cx, |i, cx| i.set_value("", cx));
                match result {
                    Ok(resp) => {
                        self.srv.admin_token = resp.token;
                        self.srv.admin_name = resp.username;
                        self.srv.error = None;
                        self.status_toast = Some(format!("管理员 {} 已登录", self.srv.admin_name));
                        self.refresh_server_admin(cx);
                        self.ensure_server_poll(cx);
                    }
                    Err(e) => self.srv.error = Some(e.msg()),
                }
            }
            AppEvent::SrvAdminOverview { gen, result } => {
                if gen != self.srv.epoch {
                    return;
                }
                self.srv.busy = false;
                match result {
                    Ok(ov) => {
                        self.srv.overview = Some(ov);
                        self.srv.error = None;
                    }
                    Err(e) => {
                        if e.is_unauth() {
                            self.srv.clear_admin_session();
                        }
                        self.srv.error = Some(e.msg());
                    }
                }
            }
            AppEvent::SrvAdminIssued { gen, result } => {
                if gen != self.srv.epoch {
                    return;
                }
                self.srv.busy = false;
                match result {
                    Ok(resp) => {
                        let n = resp.codes.len();
                        self.srv.issued = Some(resp);
                        self.srv.error = None;
                        self.srv.page = 0;
                        self.status_toast = Some(format!("已生成 {n} 张兑换码"));
                        self.refresh_server_admin(cx);
                    }
                    Err(e) => self.srv.error = Some(e.msg()),
                }
            }
            AppEvent::SrvAdminMemberDone { gen, result } => {
                if gen != self.srv.epoch {
                    return;
                }
                self.srv.busy = false;
                match result {
                    Ok(maybe_key) => {
                        self.srv.error = None;
                        if let Some(k) = maybe_key {
                            self.srv.new_member_name.clear();
                            self.srv_member_name_input.update(cx, |i, cx| i.set_value("", cx));
                            self.srv.shown_member_key = Some(k);
                        }
                        self.status_toast = Some("成员状态已更新".into());
                        self.refresh_server_admin(cx);
                    }
                    Err(e) => self.srv.error = Some(e.msg()),
                }
            }
            AppEvent::SrvAdminOpDone { gen, label, result } => {
                if gen != self.srv.epoch {
                    return;
                }
                self.srv.busy = false;
                self.srv.confirm_release_id = None;
                self.srv.confirm_delete_id = None;
                match result {
                    Ok(_) => {
                        if label == "订单配置已更新" {
                            self.srv.editing_order_id = None;
                            self.srv.editing_service_type = None;
                        }
                        self.srv.error = None;
                        self.status_toast = Some(label.to_string());
                        self.refresh_server_admin(cx);
                    }
                    Err(e) => self.srv.error = Some(e.msg()),
                }
            }
            AppEvent::SrvMemberMe { gen, result } => {
                if gen != self.srv.epoch {
                    return;
                }
                self.srv.busy = false;
                match result {
                    Ok(me) => {
                        self.srv.member_me = Some(me);
                        self.srv.error = None;
                        self.ensure_server_poll(cx);
                    }
                    Err(e) => {
                        if e.is_unauth() {
                            self.srv.member_me = None;
                        }
                        self.srv.error = Some(e.msg());
                    }
                }
            }
            AppEvent::SrvMemberOrder { gen, state } => {
                if gen == self.srv.worker_gen {
                    if state.is_none() {
                        self.last_tick = None;
                        self.cached_battle_hud_tick = None;
                        self.cached_plan_tick = None;
                    }
                    self.srv.active_order = state;
                }
            }
            AppEvent::SrvWorkerLine { gen, line } => {
                if gen == self.srv.worker_gen {
                    self.push_log(format!("[成员] {line}"));
                    self.srv.push_worker_line(line);
                }
            }
            AppEvent::SrvWorkerExited { gen, code } => {
                if gen == self.srv.worker_gen {
                    self.srv.worker_proc = None;
                    self.srv.active_order = None;
                    self.last_tick = None;
                    self.cached_battle_hud_tick = None;
                    self.cached_plan_tick = None;
                    self.srv.push_worker_line(match code {
                        Some(c) => format!("[成员接单线程已退出，状态码 {c}]"),
                        None => "[成员接单线程已退出]".into(),
                    });
                }
            }
            AppEvent::Log(line) => {
                self.push_log(line);
            }
            AppEvent::WorkerStopped(reason) => {
                self.worker_running = None;
                self.live_farm_runs = None;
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
        if tab == Tab::Dispatch {
            self.ensure_dispatch_poll(cx);
            self.ensure_server_poll(cx);
        }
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

}

impl Render for FgoGpuiApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let local = self
            .worker_running
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst));
        self.srv.local_busy_flag.store(local, Ordering::Relaxed);
        let body = match self.active_tab {
            Tab::Dashboard => self.render_dashboard(cx),
            Tab::Pipeline => self.render_pipeline(cx),
            Tab::AutoRaise => self.render_auto_raise(cx),
            Tab::CeBomb => self.render_ce_bomb(cx),
            Tab::Replay => self.render_replay(cx),
            Tab::Dispatch => self.render_dispatch_hub(cx),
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
