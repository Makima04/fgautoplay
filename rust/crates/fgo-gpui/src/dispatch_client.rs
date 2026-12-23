//! Thin loopback-only HTTP client and optional launcher handle for `fgo-dispatch`.
//!
//! Keeps `fgo-gpui` decoupled from `axum`, `tokio`, and `tokio-postgres`. Admin tokens stay
//! strictly in memory, are never logged, and can only be sent to `http://127.0.0.1:<port>`.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use reqwest::blocking::Client;
use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};

pub const DEMO_DISPATCH_URL: &str = "http://127.0.0.1:8731";
pub const LIVE_DISPATCH_URL: &str = "http://127.0.0.1:8732";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchLaunchMode {
    DemoPool,
    Live,
}

impl DispatchLaunchMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::DemoPool => "演示双实例 (8731)",
            Self::Live => "实机双实例 (8732)",
        }
    }

    pub fn url(self) -> &'static str {
        match self {
            Self::DemoPool => DEMO_DISPATCH_URL,
            Self::Live => LIVE_DISPATCH_URL,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PublicInfo {
    pub live: bool,
    pub admin: bool,
    pub pool: bool,
    pub quest: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct OrderCounts {
    pub unused: u64,
    pub queued: u64,
    pub running: u64,
    pub review: u64,
    pub completed: u64,
    pub closed: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct OrderRow {
    pub id: String,
    pub account: Option<String>,
    pub state: String,
    pub instance: Option<String>,
    pub done: i32,
    pub runs: Option<i32>,
    pub time: Option<i64>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub phase: Option<String>,
    #[serde(default)]
    pub ap_committed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AccountBinding {
    pub alias: String,
    pub instances: Vec<String>,
    pub busy: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct InstanceStatus {
    pub name: String,
    pub online: bool,
    pub seconds: Option<u64>,
    pub state: Option<String>,
    pub account: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ManagementState {
    pub bindings: Vec<AccountBinding>,
    pub instances: Vec<InstanceStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Overview {
    pub info: PublicInfo,
    #[serde(default)]
    pub accounts: Option<Vec<String>>,
    #[serde(default)]
    pub management: Option<ManagementState>,
    pub counts: OrderCounts,
    pub orders: Vec<OrderRow>,
    pub more: bool,
    pub max_batch: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct IssuedBatch {
    pub account: Option<String>,
    pub codes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum AccountChange {
    Add {
        alias: String,
        nickname: String,
        instances: Vec<String>,
    },
    Bind {
        alias: String,
        previous: Vec<String>,
        instances: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchError {
    InvalidUrl(String),
    Unauthorized,
    Http { status: u16, message: String },
    Transport(String),
}

impl DispatchError {
    pub fn message(&self) -> String {
        match self {
            Self::InvalidUrl(m) | Self::Transport(m) => m.clone(),
            Self::Unauthorized => "管理密钥无效或已变更，请重新输入。".into(),
            Self::Http { message, .. } => message.clone(),
        }
    }

    pub fn is_unauthorized(&self) -> bool {
        matches!(self, Self::Unauthorized)
    }
}

/// Strictly accept loopback HTTP origins (`127.0.0.1:<port>` or `localhost:<port>`).
/// Rejects remote hosts, credentials, paths, queries, and HTTPS redirects.
pub fn normalize_loopback_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("请填写本机服务地址（如 http://127.0.0.1:8732）。".into());
    }
    let rest = if let Some(after_http) = trimmed.strip_prefix("http://") {
        after_http
    } else if trimmed.contains("://") {
        return Err("仅允许本机 HTTP 地址（http://127.0.0.1:<端口>）。".into());
    } else {
        trimmed
    };
    if rest.contains(['/', '?', '#', '@', ' ']) {
        return Err("地址只能包含主机和端口，不能包含路径或参数。".into());
    }
    let Some((host, port_str)) = rest.split_once(':') else {
        return Err("请指定端口号（如 127.0.0.1:8732）。".into());
    };
    if host != "127.0.0.1" && host != "localhost" {
        return Err("出于安全考虑，仅允许连接 127.0.0.1 本机服务。".into());
    }
    let port: u16 = port_str
        .parse()
        .ok()
        .filter(|&p| p > 0)
        .ok_or_else(|| "端口号必须是 1–65535 的整数。".to_string())?;
    Ok(format!("http://127.0.0.1:{port}"))
}

pub fn validate_alias(raw: &str) -> bool {
    let s = raw.trim();
    !s.is_empty()
        && s.len() <= 64
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub fn needs_dispatch_poll(active_tab_is_dispatch: bool, app_visible: bool, connected: bool) -> bool {
    active_tab_is_dispatch && app_visible && connected
}

pub fn should_reset_on_mode_change(
    prev: Option<&(String, bool, bool)>,
    next_url: &str,
    next: &PublicInfo,
) -> bool {
    let Some((prev_url, prev_live, prev_pool)) = prev else {
        return false;
    };
    prev_url != next_url || *prev_live != next.live || *prev_pool != next.pool
}

pub fn order_state_label(state: &str) -> &'static str {
    match state {
        "unused" => "未使用",
        "queued" => "排队中",
        "running" => "执行中",
        "completed" => "已完成",
        "review" => "待核查",
        "closed" => "已关闭",
        _ => "未知",
    }
}

pub fn order_phase_label(phase: &str) -> &'static str {
    match phase {
        "queued" => "排队",
        "boot" => "启动",
        "login" => "登录",
        "navigate" => "导航",
        "sortie" => "已出击",
        "completed" => "完成",
        "legacy_unknown" => "旧单未知",
        _ => "未知",
    }
}

pub fn map_http_error(endpoint: &str, status: u16) -> DispatchError {
    if status == 401 {
        return DispatchError::Unauthorized;
    }
    let message = match (endpoint, status) {
        ("accounts", 400) => "请检查别名、完整昵称和至少一台模拟器。",
        ("accounts", 403) => "请使用独立的可写账号配置文件。",
        ("accounts", 404) => "当前服务版本较旧，不支持账号管理，请重启新版 fgo-dispatch。",
        ("accounts", 409) => "别名或昵称已存在，请检查账号列表。",
        ("accounts", 412) => "绑定或本机配置已变化，请关闭弹窗并刷新核对。",
        ("accounts", 422) => "请求字段不被服务接受，请检查别名和昵称格式。",
        ("accounts", 423) => "该账号还有排队、执行或待核查订单，请先处理订单。",
        ("accounts", 503) => "配置读写失败，请检查本机文件和数据库。",
        ("accounts", _) => "未能保存账号，请刷新后核对。",
        ("issue", 400) => "请检查账号别名与数量（1–100）。",
        ("issue", 404) => "当前服务未开启管理接口（缺少 FGO_ADMIN_TOKEN）。",
        ("issue", _) => "未收到兑换码，请先刷新记录核对数量，再决定是否重试。",
        ("overview", 400) => "查询筛选参数无效，请重置筛选后重试。",
        ("overview", 404) => "当前服务未开启管理接口（缺少 FGO_ADMIN_TOKEN）。",
        ("overview", _) => "服务暂不可用，请检查本机服务。",
        ("release", 404) => "当前服务版本较旧，不支持网页关闭核查，请重启新版 fgo-dispatch。",
        ("release", 409) => "该订单已不在待核查状态，请刷新列表。",
        ("release", _) => "未能关闭待核查订单，请刷新后核对。",
        ("retry", 404) => "当前服务版本较旧，不支持安全重试，请重启新版 fgo-dispatch。",
        ("retry", 409) => "该订单可能已扣 AP 或已不在待核查状态，请刷新核对。",
        ("retry", _) => "未能重试该订单，请刷新后核对。",
        _ => "本机服务返回异常状态。",
    };
    DispatchError::Http {
        status,
        message: message.to_string(),
    }
}

/// Format Unix timestamp in CST (UTC+8), matching `fgo-dispatch` operator locale.
pub fn format_order_time(unix_secs: Option<i64>) -> String {
    let Some(secs) = unix_secs else {
        return "—".into();
    };
    let shifted = secs.saturating_add(8 * 3600);
    let days = shifted.div_euclid(86_400);
    let sod = shifted.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let h = sod / 3600;
    let min = (sod % 3600) / 60;
    let s = sod % 60;
    format!("{y:04}-{m:02}-{d:02} {h:02}:{min:02}:{s:02}")
}

// Howard Hinnant's Euclidean civil-date conversion (UTC days since 1970-01-01).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    if m <= 2 {
        y += 1;
    }
    (y, m, d)
}

pub fn local_live_admin_token_path() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|h| h.join(".local/share/fgo-dispatch/live/admin.txt"))
}

pub fn read_local_live_admin_token() -> Result<String, String> {
    let path = local_live_admin_token_path()
        .ok_or_else(|| "未找到 HOME 目录，请手动粘贴管理密钥。".to_string())?;
    let raw = fs::read_to_string(&path)
        .map_err(|_| "未读取到 ~/.local/share/fgo-dispatch/live/admin.txt。".to_string())?;
    let token = raw.trim().to_string();
    if token.len() < 32 || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("本地管理密钥文件格式无效（需至少 32 位可见 ASCII 字符）。".into());
    }
    Ok(token)
}

pub fn sanitize_launcher_line(line: &str) -> (String, Option<String>) {
    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix("管理密钥") {
        let token = rest.trim();
        if token.len() >= 32 && token.bytes().all(|b| b.is_ascii_graphic()) {
            return ("[已自动捕获演示管理密钥到内存]".into(), Some(token.to_string()));
        }
        return ("[已隐藏管理密钥输出]".into(), None);
    }
    if trimmed.contains("兑换码") {
        return ("[已隐藏演示兑换码输出]".into(), None);
    }
    (trimmed.to_string(), None)
}

#[derive(Clone)]
pub struct DispatchClient {
    base: String,
    http: Client,
}

impl DispatchClient {
    pub fn new(raw_url: &str) -> Result<Self, DispatchError> {
        let base = normalize_loopback_url(raw_url).map_err(DispatchError::InvalidUrl)?;
        let http = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(6))
            .build()
            .map_err(|_| DispatchError::Transport("无法初始化本机 HTTP 客户端。".into()))?;
        Ok(Self { base, http })
    }

    pub fn base_url(&self) -> &str {
        &self.base
    }

    pub fn fetch_overview(
        &self,
        token: &str,
        state_filter: Option<&str>,
        page: u32,
    ) -> Result<Overview, DispatchError> {
        let mut req = self
            .http
            .get(format!("{}/api/admin/overview", self.base))
            .bearer_auth(token)
            .query(&[("page", page.to_string())]);
        if let Some(state) = state_filter.filter(|s| !s.is_empty()) {
            req = req.query(&[("state", state)]);
        }
        let res = req
            .send()
            .map_err(|_| DispatchError::Transport("无法刷新订单列表，请检查本机服务。".into()))?;
        let status = res.status().as_u16();
        if !res.status().is_success() {
            return Err(map_http_error("overview", status));
        }
        res.json::<Overview>()
            .map_err(|_| DispatchError::Transport("后台概览数据格式不兼容。".into()))
    }

    pub fn issue_codes(
        &self,
        token: &str,
        account: Option<&str>,
        count: u32,
    ) -> Result<IssuedBatch, DispatchError> {
        if !(1..=100).contains(&count) {
            return Err(DispatchError::Http {
                status: 400,
                message: "发码数量必须在 1–100 之间。".into(),
            });
        }
        let body = serde_json::json!({
            "account": account,
            "count": count,
        });
        let res = self
            .http
            .post(format!("{}/api/admin/issue", self.base))
            .bearer_auth(token)
            .json(&body)
            .send()
            .map_err(|_| {
                DispatchError::Transport("发码请求未完成，请先刷新记录核对数量后再重试。".into())
            })?;
        let status = res.status().as_u16();
        if !res.status().is_success() {
            return Err(map_http_error("issue", status));
        }
        res.json::<IssuedBatch>()
            .map_err(|_| DispatchError::Transport("发码响应解析失败，请先刷新记录核对数量。".into()))
    }

    pub fn save_account(&self, token: &str, change: &AccountChange) -> Result<String, DispatchError> {
        #[derive(Deserialize)]
        struct Saved {
            alias: String,
        }
        let res = self
            .http
            .post(format!("{}/api/admin/accounts", self.base))
            .bearer_auth(token)
            .json(change)
            .send()
            .map_err(|_| DispatchError::Transport("账号保存结果未知，请刷新核对。".into()))?;
        let status = res.status().as_u16();
        if !res.status().is_success() {
            return Err(map_http_error("accounts", status));
        }
        let saved = res
            .json::<Saved>()
            .map_err(|_| DispatchError::Transport("账号已响应但返回格式不兼容，请刷新核对。".into()))?;
        Ok(saved.alias)
    }

    pub fn release_order(&self, token: &str, id: &str) -> Result<String, DispatchError> {
        #[derive(Deserialize)]
        struct Released {
            id: String,
        }
        let body = serde_json::json!({ "id": id });
        let res = self
            .http
            .post(format!("{}/api/admin/release", self.base))
            .bearer_auth(token)
            .json(&body)
            .send()
            .map_err(|_| DispatchError::Transport("关闭核查请求未完成，请刷新列表核对。".into()))?;
        let status = res.status().as_u16();
        if !res.status().is_success() {
            return Err(map_http_error("release", status));
        }
        let released = res
            .json::<Released>()
            .map_err(|_| DispatchError::Transport("响应格式不兼容，请刷新核对。".into()))?;
        Ok(released.id)
    }

    pub fn retry_order(
        &self,
        token: &str,
        id: &str,
        force_ap_risk: bool,
    ) -> Result<String, DispatchError> {
        #[derive(Deserialize)]
        struct Retried {
            id: String,
        }
        let body = serde_json::json!({ "id": id, "force_ap_risk": force_ap_risk });
        let res = self
            .http
            .post(format!("{}/api/admin/retry", self.base))
            .bearer_auth(token)
            .json(&body)
            .send()
            .map_err(|_| DispatchError::Transport("重试请求未完成，请刷新列表核对。".into()))?;
        let status = res.status().as_u16();
        if !res.status().is_success() {
            return Err(map_http_error("retry", status));
        }
        let retried = res
            .json::<Retried>()
            .map_err(|_| DispatchError::Transport("响应格式不兼容，请刷新核对。".into()))?;
        Ok(retried.id)
    }
}

/// Optional managed child launcher wrapping the repository's existing Bash launchers.
/// Only terminates processes that this GPUI instance explicitly spawned.
pub struct DispatchProcess {
    pub mode: DispatchLaunchMode,
    child: Arc<Mutex<Option<Child>>>,
}

impl DispatchProcess {
    pub fn spawn(
        root: &Path,
        mode: DispatchLaunchMode,
        on_line: impl Fn(String) + Send + Sync + 'static,
        on_token: impl Fn(String) + Send + Sync + 'static,
        on_live_ready: impl Fn() + Send + Sync + 'static,
        on_exit: impl Fn(Option<i32>) + Send + 'static,
    ) -> Result<Self, String> {
        let script = match mode {
            DispatchLaunchMode::DemoPool => root.join("tools/run_dispatch_demo.sh"),
            DispatchLaunchMode::Live => root.join("tools/run_dispatch_live.sh"),
        };
        if !script.is_file() {
            return Err(format!("缺少启动脚本: {}", script.display()));
        }
        let mut cmd = Command::new("/bin/bash");
        cmd.arg(&script)
            .current_dir(root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if mode == DispatchLaunchMode::DemoPool {
            cmd.arg("--pool").env("FGO_PORT", "8731");
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("无法启动脚本: {e}"))?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let shared = Arc::new(Mutex::new(Some(child)));
        let on_line = Arc::new(on_line);
        let on_token = Arc::new(on_token);
        let on_live_ready = Arc::new(on_live_ready);

        if let Some(out) = stdout {
            let line_cb = Arc::clone(&on_line);
            let tok_cb = Arc::clone(&on_token);
            let ready_cb = Arc::clone(&on_live_ready);
            thread::spawn(move || {
                let mut sent_ready = false;
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    let (safe, captured) = sanitize_launcher_line(&line);
                    if let Some(tok) = captured {
                        tok_cb(tok);
                    }
                    if mode == DispatchLaunchMode::Live
                        && !sent_ready
                        && line.contains("管理后台")
                        && line.contains("8732/admin")
                    {
                        sent_ready = true;
                        ready_cb();
                    }
                    if !safe.is_empty() {
                        line_cb(safe);
                    }
                }
            });
        }
        if let Some(err) = stderr {
            let line_cb = Arc::clone(&on_line);
            thread::spawn(move || {
                for line in BufReader::new(err).lines().map_while(Result::ok) {
                    let (safe, _) = sanitize_launcher_line(&line);
                    if !safe.is_empty() {
                        line_cb(format!("[stderr] {safe}"));
                    }
                }
            });
        }
        let waiter = Arc::clone(&shared);
        thread::spawn(move || {
            let code = loop {
                let result = {
                    let mut guard = waiter.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(proc_child) = guard.as_mut() else {
                        break None;
                    };
                    proc_child.try_wait()
                };
                match result {
                    Ok(Some(status)) => {
                        if let Ok(mut guard) = waiter.lock() {
                            guard.take();
                        }
                        break status.code();
                    }
                    Ok(None) => thread::sleep(Duration::from_millis(200)),
                    Err(_) => break None,
                }
            };
            on_exit(code);
        });

        Ok(Self {
            mode,
            child: shared,
        })
    }

    pub fn request_stop(&self) {
        let pid = self
            .child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(Child::id);
        if let Some(pid) = pid {
            let _ = Command::new("/bin/kill")
                .args(["-TERM", &pid.to_string()])
                .status();
        }
    }

    fn shutdown_wait(&self, timeout: Duration) {
        self.request_stop();
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let still_running = self
                .child
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some();
            if !still_running {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for DispatchProcess {
    fn drop(&mut self) {
        self.shutdown_wait(Duration::from_secs(4));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_loopback_urls_strictly() {
        assert_eq!(
            normalize_loopback_url("http://127.0.0.1:8732/"),
            Ok("http://127.0.0.1:8732".into())
        );
        assert_eq!(
            normalize_loopback_url("localhost:8731"),
            Ok("http://127.0.0.1:8731".into())
        );
        for bad in [
            "",
            "https://127.0.0.1:8732",
            "http://example.com:8732",
            "http://127.0.0.1@evil.com:8732",
            "http://127.0.0.1:8732/admin",
            "http://127.0.0.1:8732?token=abc",
            "http://127.0.0.1:0",
            "http://127.0.0.1",
        ] {
            assert!(normalize_loopback_url(bad).is_err(), "should reject {bad}");
        }
    }

    #[test]
    fn maps_http_errors_and_unauthorized_cleanly() {
        assert!(map_http_error("overview", 401).is_unauthorized());
        assert!(map_http_error("accounts", 409).message().contains("已存在"));
        assert!(map_http_error("accounts", 412).message().contains("已变化"));
        assert!(map_http_error("accounts", 423).message().contains("订单"));
        assert!(map_http_error("issue", 404).message().contains("FGO_ADMIN_TOKEN"));
        assert!(map_http_error("accounts", 404).message().contains("较旧"));
    }

    #[test]
    fn handles_legacy_overview_without_management_field() {
        let json = r#"{
            "info":{"live":false,"admin":true,"pool":false,"quest":"模拟周回"},
            "accounts":null,
            "management":null,
            "counts":{"unused":1,"queued":0,"running":0,"review":0,"completed":2,"closed":0},
            "orders":[],
            "more":false,
            "max_batch":100
        }"#;
        let parsed: Overview = serde_json::from_str(json).unwrap();
        assert!(parsed.management.is_none());
        assert_eq!(parsed.counts.unused, 1);
        assert_eq!(parsed.max_batch, 100);
    }

    #[test]
    fn poll_gate_and_mode_change_reset() {
        assert!(needs_dispatch_poll(true, true, true));
        assert!(!needs_dispatch_poll(false, true, true));
        assert!(!needs_dispatch_poll(true, false, true));
        assert!(!needs_dispatch_poll(true, true, false));

        let demo = PublicInfo {
            live: false,
            admin: true,
            pool: true,
            quest: "模拟周回".into(),
        };
        let live = PublicInfo {
            live: true,
            ..demo.clone()
        };
        let prev = ("http://127.0.0.1:8731".to_string(), false, true);
        assert!(!should_reset_on_mode_change(Some(&prev), "http://127.0.0.1:8731", &demo));
        assert!(should_reset_on_mode_change(Some(&prev), "http://127.0.0.1:8732", &demo));
        assert!(should_reset_on_mode_change(Some(&prev), "http://127.0.0.1:8731", &live));
        assert!(!should_reset_on_mode_change(None, "http://127.0.0.1:8731", &live));
    }

    #[test]
    fn launcher_sanitizer_redacts_secrets_and_captures_demo_key() {
        let tok = "12345678-1234-1234-1234-1234567890ab";
        let (safe, captured) = sanitize_launcher_line(&format!("管理密钥  {tok}"));
        assert!(!safe.contains(tok));
        assert_eq!(captured.as_deref(), Some(tok));

        let (safe_code, cap_code) = sanitize_launcher_line("演示兑换码  player_a  secret-uuid");
        assert!(!safe_code.contains("secret-uuid"));
        assert!(cap_code.is_none());
    }

    #[test]
    fn validates_alias_and_formats_cst_time() {
        assert!(validate_alias("player_a"));
        assert!(!validate_alias(""));
        assert!(!validate_alias("player-a"));
        assert!(!validate_alias("玩家"));
        assert_eq!(format_order_time(None), "—");
        // 2026-12-23T03:00:00Z == 2026-12-23 11:00:00 CST
        assert_eq!(format_order_time(Some(1_797_994_800)), "2026-12-23 11:00:00");
    }

    #[test]
    fn client_roundtrip_sends_bearer_refuses_redirects_and_maps_errors() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            for idx in 0..6 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let lower = req.to_ascii_lowercase();
                assert!(lower.contains("authorization: bearer test-secret-token-1234567890"));
                let (status, body, extra) = match idx {
                    0 => {
                        assert!(req.starts_with("GET /api/admin/overview?page=0&state=queued "));
                        (
                            "200 OK",
                            r#"{"info":{"live":false,"admin":true,"pool":true,"quest":"模拟周回"},"accounts":["player_a"],"management":{"bindings":[{"alias":"player_a","instances":["Tiramisu64"],"busy":false}],"instances":[{"name":"Tiramisu64","online":true,"seconds":2,"state":null,"account":null}]},"counts":{"unused":0,"queued":1,"running":0,"review":1,"completed":0,"closed":0},"orders":[{"id":"569d3052-ec3a-4996-90d7-b1e5591870c3","account":"player_a","state":"review","instance":"Tiramisu64","done":0,"runs":1,"time":1797994800,"reason":"login_verify_failed","phase":"login","ap_committed":false}],"more":false,"max_batch":100}"#,
                            "",
                        )
                    }
                    1 => {
                        assert!(req.starts_with("POST /api/admin/issue "));
                        assert!(req.contains("\"count\":2"));
                        (
                            "200 OK",
                            r#"{"account":"player_a","codes":["c1","c2"]}"#,
                            "",
                        )
                    }
                    2 => {
                        assert!(req.starts_with("POST /api/admin/accounts "));
                        ("423 Locked", "", "")
                    }
                    3 => {
                        assert!(req.starts_with("POST /api/admin/release "));
                        assert!(req.contains("569d3052-ec3a-4996-90d7-b1e5591870c3"));
                        (
                            "200 OK",
                            r#"{"id":"569d3052-ec3a-4996-90d7-b1e5591870c3"}"#,
                            "",
                        )
                    }
                    4 => {
                        assert!(req.starts_with("POST /api/admin/retry "));
                        assert!(req.contains("\"force_ap_risk\":false"));
                        (
                            "200 OK",
                            r#"{"id":"569d3052-ec3a-4996-90d7-b1e5591870c3"}"#,
                            "",
                        )
                    }
                    _ => (
                        "302 Found",
                        "",
                        "Location: http://example.com/steal\r\n",
                    ),
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(resp.as_bytes()).unwrap();
            }
        });

        let client = DispatchClient::new(&format!("http://{addr}")).unwrap();
        let token = "test-secret-token-1234567890";
        let ov = client.fetch_overview(token, Some("queued"), 0).unwrap();
        assert_eq!(ov.counts.queued, 1);
        assert_eq!(ov.orders[0].reason.as_deref(), Some("login_verify_failed"));
        assert_eq!(ov.orders[0].phase.as_deref(), Some("login"));
        assert!(!ov.orders[0].ap_committed);
        assert_eq!(ov.management.unwrap().bindings[0].alias, "player_a");

        let batch = client.issue_codes(token, Some("player_a"), 2).unwrap();
        assert_eq!(batch.codes, vec!["c1", "c2"]);

        let locked = client
            .save_account(
                token,
                &AccountChange::Bind {
                    alias: "player_a".into(),
                    previous: vec!["Tiramisu64".into()],
                    instances: vec!["Tiramisu64_1".into()],
                },
            )
            .unwrap_err();
        assert!(matches!(locked, DispatchError::Http { status: 423, .. }));

        let released = client
            .release_order(token, "569d3052-ec3a-4996-90d7-b1e5591870c3")
            .unwrap();
        assert_eq!(released, "569d3052-ec3a-4996-90d7-b1e5591870c3");

        let retried = client
            .retry_order(token, "569d3052-ec3a-4996-90d7-b1e5591870c3", false)
            .unwrap();
        assert_eq!(retried, "569d3052-ec3a-4996-90d7-b1e5591870c3");

        // Redirects must not be followed off-loopback.
        let redir = client.fetch_overview(token, None, 0).unwrap_err();
        assert!(matches!(redir, DispatchError::Http { status: 302, .. }));
        server.join().unwrap();
    }
}
