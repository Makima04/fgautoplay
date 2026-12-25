//! HTTP/HTTPS client for the decoupled multi-member `fgo-server` (admin login & member key modes).

use std::time::Duration;

use reqwest::blocking::Client;
use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Allow `http://` only for loopback (`127.0.0.1` / `localhost`); require `https://` for remote hosts.
pub fn normalize_server_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("请填写服务端地址（如 http://127.0.0.1:8732 或 https://...）。".into());
    }
    if let Some(rest) = trimmed.strip_prefix("https://") {
        if rest.is_empty() || rest.contains(['@', '?', '#', ' ']) {
            return Err("HTTPS 服务端地址格式无效。".into());
        }
        return Ok(format!("https://{rest}"));
    }
    if let Some(rest) = trimmed.strip_prefix("http://") {
        if rest.contains(['@', '?', '#', ' ']) {
            return Err("HTTP 服务端地址格式无效。".into());
        }
        let host_port = rest.split('/').next().unwrap_or("");
        let host = host_port.split(':').next().unwrap_or("");
        if host != "127.0.0.1" && host != "localhost" {
            return Err("远程服务端必须使用 https://（明文 http:// 仅限本机回环）。".into());
        }
        return Ok(format!("http://{rest}"));
    }
    Err("服务端地址必须以 https:// 开头（本机回环可用 http://127.0.0.1:<端口>）。".into())
}

#[derive(Debug, Clone, Deserialize)]
pub struct AdminLoginResp {
    pub token: String,
    pub username: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SrvCounts {
    pub unused: u64,
    pub queued: u64,
    pub running: u64,
    pub review: u64,
    pub completed: u64,
    pub closed: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SrvMember {
    pub id: String,
    pub name: String,
    pub status: String,
    pub max_concurrency: i32,
    pub idle_slots: i32,
    pub seconds: Option<i64>,
    pub online: bool,
    pub idle: bool,
    pub running_orders: i64,
    pub review_orders: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceType {
    MainStory,
    FreeQuest,
    MainAndFree,
    GrandDuel,
    MonthlyLoop,
}

impl ServiceType {
    pub const ALL: [Self; 5] = [
        Self::MainStory,
        Self::FreeQuest,
        Self::MainAndFree,
        Self::GrandDuel,
        Self::MonthlyLoop,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::MainStory => "main_story",
            Self::FreeQuest => "free_quest",
            Self::MainAndFree => "main_and_free",
            Self::GrandDuel => "grand_duel",
            Self::MonthlyLoop => "monthly_loop",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::MainStory => "主线通关",
            Self::FreeQuest => "自由本",
            Self::MainAndFree => "主线通关+自由",
            Self::GrandDuel => "戴冠战次数",
            Self::MonthlyLoop => "每月周回",
        }
    }

    pub fn unit(self) -> &'static str {
        match self {
            Self::MainStory | Self::MainAndFree => "阶段",
            Self::FreeQuest => "场",
            Self::GrandDuel => "次",
            Self::MonthlyLoop => "天",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "main_story" => Some(Self::MainStory),
            "free_quest" => Some(Self::FreeQuest),
            "main_and_free" => Some(Self::MainAndFree),
            "grand_duel" => Some(Self::GrandDuel),
            "monthly_loop" => Some(Self::MonthlyLoop),
            _ => None,
        }
    }
}

/// Parses compact text like `打开宝物库之门 极级*3; 种火集*2` into daily quest JSON entries.
pub fn parse_daily_quests_spec(raw: &str) -> Result<Vec<serde_json::Value>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for part in trimmed.split([';', '；', '\n']) {
        let entry = part.trim();
        if entry.is_empty() {
            continue;
        }
        let (quest, runs) = match entry.rsplit_once('*').or_else(|| entry.rsplit_once('×')) {
            Some((q, r)) => {
                let n = r
                    .trim()
                    .parse::<u32>()
                    .map_err(|_| format!("每日刷本次数无效：{entry}"))?;
                if !(1..=99).contains(&n) {
                    return Err(format!("每日刷本次数需在 1–99：{entry}"));
                }
                (q.trim(), n)
            }
            None => (entry, 1),
        };
        if quest.is_empty() {
            return Err(format!("每日刷本名称不能为空：{entry}"));
        }
        out.push(serde_json::json!({ "quest": quest, "runs": runs }));
    }
    if out.len() > 10 {
        return Err("每日刷本最多 10 项。".into());
    }
    Ok(out)
}

pub fn format_daily_quests_spec(cfg: &serde_json::Value) -> String {
    cfg.get("daily_quests")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let q = item.get("quest")?.as_str()?;
                    let r = item.get("runs").and_then(|v| v.as_u64()).unwrap_or(1);
                    Some(format!("{q}*{r}"))
                })
                .collect::<Vec<_>>()
                .join("; ")
        })
        .unwrap_or_default()
}

#[derive(Debug, Clone, Deserialize)]
pub struct SrvLatestRun {
    pub run_date: String,
    #[serde(default)]
    pub state: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SrvOrder {
    #[serde(default)]
    pub login_missing: bool,
    pub id: String,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub quest: Option<String>,
    #[serde(default)]
    pub service_type: Option<String>,
    #[serde(default)]
    pub service_label: Option<String>,
    #[serde(default)]
    pub service_summary: Option<String>,
    #[serde(default)]
    pub service_config: serde_json::Value,
    #[serde(default)]
    pub account_alias: Option<String>,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub latest_run: Option<SrvLatestRun>,
    #[serde(default)]
    pub run_date: Option<String>,
    pub state: String,
    pub runs: Option<i32>,
    pub done: i32,
    #[serde(default)]
    pub member: Option<String>,
    #[serde(default)]
    pub instance: Option<String>,
    #[serde(default)]
    pub phase: Option<String>,
    #[serde(default)]
    pub ap_committed: bool,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub time: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SrvAdminOverview {
    pub admin: String,
    pub counts: SrvCounts,
    pub members: Vec<SrvMember>,
    pub orders: Vec<SrvOrder>,
    pub more: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IssuedPair {
    pub code: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IssuedResp {
    pub codes: Vec<IssuedPair>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MemberKeyResp {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    pub key: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MemberMeResp {
    pub name: String,
    pub max_concurrency: i32,
    #[serde(default)]
    pub active_running: i64,
    #[serde(default)]
    pub blocking_review: i64,
    pub orders: Vec<SrvOrder>,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberLoginEvent {
    WaitingSms,
    WaitingCaptcha,
    PollSms,
    Succeeded,
    Failed,
}

#[derive(Deserialize)]
struct LoginEventResp {
    #[serde(default)]
    sms_code: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct MemberJob {
    pub id: String,
    pub lease: Uuid,
    pub runs: u32,
    #[serde(default)]
    pub done: u32,
    #[serde(default)]
    pub quest: Option<String>,
    #[serde(default)]
    pub service_type: Option<String>,
    #[serde(default)]
    pub service_label: Option<String>,
    #[serde(default)]
    pub service_config: serde_json::Value,
    #[serde(default)]
    pub run_date: Option<String>,
    #[serde(default)]
    pub login_mode: Option<fgo_scene::ephemeral_login::LoginMode>,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateState {
    Running,
    Completed,
    Review,
    Requeue,
}

pub fn sanitize_reason(raw: &str, secret_account: Option<&str>) -> String {
    let scrubbed = if let Some(acct) = secret_account.filter(|s| !s.is_empty()) {
        raw.replace(acct, "<account>")
    } else {
        raw.to_string()
    };
    let clean: String = scrubbed
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let t = clean.trim();
    if t.is_empty() {
        "unknown_error".into()
    } else {
        t.chars().take(120).collect()
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum SrvMemberAction {
    Add { name: String, max_concurrency: i32 },
    ResetKey { id: String },
    SetStatus { id: String, status: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerErr {
    Unauthorized,
    Transient(String),
    Message(String),
}

impl ServerErr {
    pub fn msg(&self) -> String {
        match self {
            Self::Unauthorized => "身份已失效，请重新登录或核对密钥。".into(),
            Self::Transient(s) | Self::Message(s) => s.clone(),
        }
    }
    pub fn is_unauth(&self) -> bool {
        matches!(self, Self::Unauthorized)
    }
    pub fn is_transient(&self) -> bool {
        matches!(self, Self::Transient(_))
    }
}

fn map_status(status: u16, fallback: &str) -> ServerErr {
    match status {
        401 => ServerErr::Unauthorized,
        409 => ServerErr::Message("操作冲突：可能重名、可能已扣 AP 或订单状态已变化。".into()),
        412 => ServerErr::Message("请启用服务端加密登录并同步更新成员端。".into()),
        429 => ServerErr::Message("登录失败次数过多，请稍后再试。".into()),
        500..=599 => ServerErr::Transient(format!("{fallback} (HTTP {status})")),
        _ => ServerErr::Message(format!("{fallback} (HTTP {status})")),
    }
}

#[derive(Clone)]
pub struct ServerClient {
    base: String,
    http: Client,
}

impl ServerClient {
    pub fn new(raw_url: &str) -> Result<Self, ServerErr> {
        let base = normalize_server_url(raw_url).map_err(ServerErr::Message)?;
        let http = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(8))
            .build()
            .map_err(|_| ServerErr::Message("无法初始化 HTTP 客户端。".into()))?;
        Ok(Self { base, http })
    }

    pub fn admin_login(&self, username: &str, password: &str) -> Result<AdminLoginResp, ServerErr> {
        let res = self
            .http
            .post(format!("{}/api/admin/login", self.base))
            .json(&serde_json::json!({ "username": username.trim(), "password": password }))
            .send()
            .map_err(|_| ServerErr::Message("无法连接 fgo-server，请确认地址与网络。".into()))?;
        let st = res.status().as_u16();
        if !res.status().is_success() {
            return Err(map_status(st, "管理员登录失败"));
        }
        res.json::<AdminLoginResp>()
            .map_err(|_| ServerErr::Message("登录响应格式不兼容。".into()))
    }

    pub fn admin_logout(&self, token: &str) {
        let _ = self
            .http
            .post(format!("{}/api/admin/logout", self.base))
            .bearer_auth(token)
            .json(&serde_json::json!({}))
            .send();
    }

    pub fn admin_overview(
        &self,
        token: &str,
        state: Option<&str>,
        page: u32,
    ) -> Result<SrvAdminOverview, ServerErr> {
        let mut req = self
            .http
            .get(format!("{}/api/admin/overview", self.base))
            .bearer_auth(token)
            .query(&[("page", page.to_string())]);
        if let Some(s) = state.filter(|s| !s.is_empty()) {
            req = req.query(&[("state", s)]);
        }
        let res = req
            .send()
            .map_err(|_| ServerErr::Message("无法刷新服务端总览。".into()))?;
        let st = res.status().as_u16();
        if !res.status().is_success() {
            return Err(map_status(st, "获取总览失败"));
        }
        res.json::<SrvAdminOverview>()
            .map_err(|_| ServerErr::Message("总览响应格式不兼容。".into()))
    }

    pub fn admin_issue(
        &self,
        token: &str,
        count: u32,
        service_type: ServiceType,
        service_config: serde_json::Value,
        note: Option<&str>,
        account_alias: Option<&str>,
    ) -> Result<IssuedResp, ServerErr> {
        let res = self
            .http
            .post(format!("{}/api/admin/issue", self.base))
            .bearer_auth(token)
            .json(&serde_json::json!({
                "count": count,
                "service_type": service_type.as_str(),
                "service_config": service_config,
                "note": note.filter(|s| !s.trim().is_empty()),
                "account_alias": account_alias.filter(|s| !s.trim().is_empty()),
            }))
            .send()
            .map_err(|_| ServerErr::Message("发码请求未完成，请先刷新核对。".into()))?;
        let st = res.status().as_u16();
        if !res.status().is_success() {
            return Err(map_status(st, "批量发码失败"));
        }
        res.json::<IssuedResp>()
            .map_err(|_| ServerErr::Message("发码响应格式不兼容。".into()))
    }

    pub fn admin_update_order_config(
        &self,
        token: &str,
        id: &str,
        service_config: serde_json::Value,
        paused: bool,
        account_alias: &str,
    ) -> Result<String, ServerErr> {
        let res = self
            .http
            .post(format!("{}/api/admin/order-config", self.base))
            .bearer_auth(token)
            .json(&serde_json::json!({
                "id": id,
                "service_config": service_config,
                "paused": paused,
                "account_alias": account_alias.trim(),
            }))
            .send()
            .map_err(|_| ServerErr::Message("更新配置失败，请刷新核对。".into()))?;
        let st = res.status().as_u16();
        if !res.status().is_success() {
            return Err(map_status(st, "更新配置失败"));
        }
        Ok(id.to_string())
    }

    pub fn admin_member_action(
        &self,
        token: &str,
        action: &SrvMemberAction,
    ) -> Result<Option<MemberKeyResp>, ServerErr> {
        let res = self
            .http
            .post(format!("{}/api/admin/members", self.base))
            .bearer_auth(token)
            .json(action)
            .send()
            .map_err(|_| ServerErr::Message("成员操作失败，请刷新核对。".into()))?;
        let st = res.status().as_u16();
        if !res.status().is_success() {
            return Err(map_status(st, "成员操作失败"));
        }
        match action {
            SrvMemberAction::Add { .. } | SrvMemberAction::ResetKey { .. } => res
                .json::<MemberKeyResp>()
                .map(Some)
                .map_err(|_| ServerErr::Message("成员密钥响应格式不兼容。".into())),
            SrvMemberAction::SetStatus { .. } => Ok(None),
        }
    }


    pub fn admin_release(&self, token: &str, id: &str) -> Result<String, ServerErr> {
        let res = self
            .http
            .post(format!("{}/api/admin/release", self.base))
            .bearer_auth(token)
            .json(&serde_json::json!({ "id": id }))
            .send()
            .map_err(|_| ServerErr::Message("关闭核查失败，请刷新核对。".into()))?;
        let st = res.status().as_u16();
        if !res.status().is_success() {
            return Err(map_status(st, "关闭核查失败"));
        }
        Ok(id.to_string())
    }

    pub fn admin_delete(&self, token: &str, id: &str) -> Result<String, ServerErr> {
        let res = self
            .http
            .post(format!("{}/api/admin/delete", self.base))
            .bearer_auth(token)
            .json(&serde_json::json!({ "id": id }))
            .send()
            .map_err(|_| ServerErr::Message("删除订单失败，请刷新核对。".into()))?;
        let st = res.status().as_u16();
        if !res.status().is_success() {
            return Err(map_status(st, "删除订单失败"));
        }
        Ok(id.to_string())
    }

    pub fn member_me(&self, member_token: &str) -> Result<MemberMeResp, ServerErr> {
        let res = self
            .http
            .get(format!("{}/api/member/me", self.base))
            .bearer_auth(member_token)
            .send()
            .map_err(|_| ServerErr::Transient("无法连接 fgo-server。".into()))?;
        let st = res.status().as_u16();
        if !res.status().is_success() {
            return Err(map_status(st, "成员密钥校验失败"));
        }
        res.json::<MemberMeResp>()
            .map_err(|_| ServerErr::Message("成员信息格式不兼容。".into()))
    }

    pub fn member_heartbeat(
        &self,
        member_token: &str,
        idle_slots: u32,
        busy_slots: u32,
        recover_review: bool,
    ) -> Result<usize, ServerErr> {
        let mut body = serde_json::json!({
            "idle_slots": idle_slots,
            "busy_slots": busy_slots,
        });
        if recover_review {
            body["recover_review"] = serde_json::json!(true);
        }
        let res = self
            .http
            .post(format!("{}/api/member/heartbeat", self.base))
            .bearer_auth(member_token)
            .json(&body)
            .send()
            .map_err(|_| ServerErr::Transient("心跳连接失败。".into()))?;
        let st = res.status().as_u16();
        if !res.status().is_success() {
            return Err(map_status(st, "心跳失败"));
        }
        let parsed = res.json::<serde_json::Value>().ok();
        let recovered = parsed
            .and_then(|v| v.get("recovered_review").and_then(|n| n.as_u64()))
            .unwrap_or(0) as usize;
        Ok(recovered)
    }

    pub fn member_claim(
        &self,
        member_token: &str,
        instance: Option<&str>,
        idle_slots: u32,
        busy_slots: u32,
    ) -> Result<Option<MemberJob>, ServerErr> {
        let res = self
            .http
            .post(format!("{}/api/member/claim", self.base))
            .bearer_auth(member_token)
            .json(&serde_json::json!({
                "deferred_login": true,
                "instance": instance,
                "idle_slots": idle_slots,
                "busy_slots": busy_slots,
            }))
            .send()
            .map_err(|_| ServerErr::Transient("无法连接服务端领单。".into()))?;
        let st = res.status().as_u16();
        if !res.status().is_success() {
            return Err(map_status(st, "领单失败"));
        }
        res.json::<Option<MemberJob>>()
            .map_err(|_| ServerErr::Message("领单响应格式不兼容。".into()))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn member_report(
        &self,
        member_token: &str,
        id: &str,
        lease: Uuid,
        done: u32,
        state: UpdateState,
        reason: Option<&str>,
        phase: Option<&str>,
        ap_committed: Option<bool>,
        run_date: Option<&str>,
    ) -> Result<(), ServerErr> {
        let mut body = serde_json::json!({
            "id": id,
            "lease": lease,
            "done": done,
            "state": state,
        });
        if let Some(r) = reason {
            body["reason"] = serde_json::json!(r);
        }
        if let Some(p) = phase {
            body["phase"] = serde_json::json!(p);
        }
        if let Some(c) = ap_committed {
            body["ap_committed"] = serde_json::json!(c);
        }
        if let Some(d) = run_date.filter(|s| !s.trim().is_empty()) {
            body["run_date"] = serde_json::json!(d);
        }
        let res = self
            .http
            .post(format!("{}/api/member/report", self.base))
            .bearer_auth(member_token)
            .json(&body)
            .send()
            .map_err(|_| ServerErr::Transient("上报状态失败。".into()))?;
        let st = res.status().as_u16();
        if !res.status().is_success() {
            return Err(map_status(st, "上报状态失败"));
        }
        Ok(())
    }

    pub fn member_login_input(
        &self,
        token: &str,
        id: &str,
        lease: Uuid,
    ) -> Result<fgo_scene::ephemeral_login::EphemeralLoginInput, ServerErr> {
        let res = self
            .http
            .post(format!("{}/api/member/login-input", self.base))
            .bearer_auth(token)
            .json(&serde_json::json!({"id":id, "lease":lease}))
            .send()
            .map_err(|_| ServerErr::Transient("登录凭据请求失败，请重新核查订单。".into()))?;
        let st = res.status().as_u16();
        if !res.status().is_success() {
            if st == 401 || (500..=599).contains(&st) {
                return Err(map_status(st, "获取订单登录凭据失败"));
            }
            return Err(ServerErr::Message(
                "无法获取订单登录凭据，请检查租约、订单绑定及服务端密钥。".into(),
            ));
        }
        read_private_json(res)
    }

    pub fn member_login_event(
        &self,
        member_token: &str,
        id: &str,
        lease: Uuid,
        event: MemberLoginEvent,
    ) -> Result<Option<String>, ServerErr> {
        let res = self
            .http
            .post(format!("{}/api/member/login-event", self.base))
            .bearer_auth(member_token)
            .json(&serde_json::json!({
                "id": id,
                "lease": lease,
                "event": event,
            }))
            .send()
            .map_err(|_| ServerErr::Transient("登录状态同步失败。".into()))?;
        let st = res.status().as_u16();
        if !res.status().is_success() {
            return Err(map_status(st, "登录状态同步失败"));
        }
        if matches!(event, MemberLoginEvent::PollSms) {
            let parsed: LoginEventResp = read_private_json(res)?;
            return Ok(parsed.sms_code);
        }
        Ok(None)
    }
}

fn read_private_json<T: serde::de::DeserializeOwned>(
    res: reqwest::blocking::Response,
) -> Result<T, ServerErr> {
    use std::io::Read;
    let mut buf = zeroize::Zeroizing::new([0u8; 2049]);
    let mut res = res;
    let invalid = || ServerErr::Message("登录响应格式不兼容。".into());
    let mut len = 0;
    loop {
        let n = res.read(&mut buf[len..]).map_err(|_| invalid())?;
        if n == 0 {
            break;
        }
        len += n;
        if len == buf.len() {
            return Err(invalid());
        }
    }
    serde_json::from_slice(&buf[..len]).map_err(|_| invalid())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn member_job_only_deserializes_login_mode() {
        let job: MemberJob = serde_json::from_value(serde_json::json!({
            "id":"order","runs":1,"lease":Uuid::nil(),"login_mode":"password",
            "login":{"account":"not-on-job","password":"not-on-job"}
        }))
        .unwrap();
        assert!(matches!(
            job.login_mode,
            Some(fgo_scene::ephemeral_login::LoginMode::Password)
        ));
        assert!(!format!("{job:?}").contains("not-on-job"));
    }

    #[test]
    fn validates_remote_https_and_loopback_http() {
        assert_eq!(
            normalize_server_url("http://127.0.0.1:8732/").unwrap(),
            "http://127.0.0.1:8732"
        );
        assert_eq!(
            normalize_server_url("https://fgo.example.com/").unwrap(),
            "https://fgo.example.com"
        );
        assert!(normalize_server_url("http://fgo.example.com").is_err());
    }

    #[test]
    fn sanitize_reason_scrubs_account_and_controls() {
        let out = sanitize_reason("login failed for PlayerX\nbad state", Some("PlayerX"));
        assert!(!out.contains("PlayerX"));
        assert!(out.contains("<account>"));
        assert!(!out.contains('\n'));
    }

    #[test]
    fn daily_quests_spec_roundtrips_and_validates() {
        let parsed = parse_daily_quests_spec("打开宝物库之门 极级*3; 种火集*2；活动本").unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0]["quest"], "打开宝物库之门 极级");
        assert_eq!(parsed[0]["runs"], 3);
        assert_eq!(parsed[2]["runs"], 1);
        let back = format_daily_quests_spec(&serde_json::json!({ "daily_quests": parsed }));
        assert_eq!(back, "打开宝物库之门 极级*3; 种火集*2; 活动本*1");
        assert!(parse_daily_quests_spec("种火集*0").is_err());
        assert!(parse_daily_quests_spec("种火集*100").is_err());
    }
}
