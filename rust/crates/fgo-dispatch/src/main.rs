//! One local Worker with one or two pre-authorized emulators. No user-supplied device commands.
mod bluestacks;
mod live;
mod pool;
mod server;
mod worker;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    env,
    net::{Ipv4Addr, SocketAddrV4},
};
use uuid::Uuid;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

struct Live {
    serial: String,
    instance: Option<String>,
    manual_login: bool,
    account: String,
    quest: String,
    max_ap: Option<u32>,
    route: Vec<String>,
}

struct Profile {
    pool: Option<pool::Pool>,
    live: Option<Live>,
    key: String,
}

impl Profile {
    fn is_live(&self) -> bool {
        self.live.is_some() || self.pool.as_ref().is_some_and(|pool| pool.live)
    }

    fn load() -> Result<Self> {
        if env::var_os("FGO_POOL").is_some() {
            let live = match env::var("FGO_MODE").as_deref() {
                Err(env::VarError::NotPresent) | Ok("demo") => false,
                Ok("live") => true,
                _ => return Err("FGO_MODE must be demo or live".into()),
            };
            if live && env::var_os("FGO_LOGIN").is_some() && required("FGO_LOGIN")? != "cached" {
                return Err("Pool mode requires cached login".into());
            }
            let pool = pool::Pool::parse(&std::fs::read(required("FGO_POOL")?)?, live)?;
            return Ok(Self {
                key: pool.profile_key()?,
                pool: Some(pool),
                live: None,
            });
        }
        let live = match env::var("FGO_MODE").as_deref() {
            Err(env::VarError::NotPresent) | Ok("demo") => None,
            Ok("live") => Some(Live {
                serial: required("FGO_SERIAL")?,
                instance: env::var_os("FGO_INSTANCE")
                    .map(|_| required("FGO_INSTANCE"))
                    .transpose()?,
                manual_login: match env::var("FGO_LOGIN").as_deref() {
                    Err(env::VarError::NotPresent) | Ok("cached") => false,
                    Ok("manual") => true,
                    _ => return Err("FGO_LOGIN must be cached or manual".into()),
                },
                account: required("FGO_ACCOUNT")?,
                quest: required("FGO_QUEST")?,
                max_ap: env::var_os("FGO_MAX_AP")
                    .map(|_| -> Result<u32> { Ok(required("FGO_MAX_AP")?.parse()?) })
                    .transpose()?,
                route: required("FGO_ROUTE")?
                    .split('/')
                    .map(|s| s.trim().to_owned())
                    .collect(),
            }),
            _ => return Err("FGO_MODE must be demo or live".into()),
        };
        let key = match &live {
            None => "demo".into(),
            Some(c) if c.route.iter().any(String::is_empty) => {
                return Err("FGO_ROUTE contains an empty menu label".into());
            }
            Some(c) => format!(
                "{:x}",
                Sha256::digest({
                    let mut key = format!(
                        "live\0{}\0{}\0{}\0{}",
                        c.serial,
                        c.account,
                        c.quest,
                        c.route.join("/")
                    );
                    if let Some(id) = &c.instance {
                        key.push_str(&format!("\0instance={id}"));
                    }
                    if let Some(limit) = c.max_ap {
                        key.push_str(&format!("\0ap={limit}"));
                    }
                    if c.manual_login {
                        key.push_str("\0manual");
                    }
                    key
                })
            ),
        };
        Ok(Self {
            live,
            key,
            pool: None,
        })
    }
}

fn required(key: &str) -> Result<String> {
    let s = env::var(key).unwrap_or_default();
    if s.trim().is_empty() {
        return Err(format!("Missing {key}").into());
    }
    Ok(s.trim().to_owned())
}

fn token() -> Result<String> {
    let value = required("FGO_WORKER_TOKEN")?;
    if value.len() < 32 || !value.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("FGO_WORKER_TOKEN needs at least 32 printable ASCII characters".into());
    }
    Ok(value)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Assignment {
    instance: String,
    alias: String,
    account_key: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Job {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    assignment: Option<Assignment>,
    id: Uuid,
    lease: Uuid,
    runs: u32,
    #[serde(default)]
    done: u32,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Update {
    Running,
    Completed,
    Review,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    id: Uuid,
    lease: Uuid,
    done: u32,
    state: Update,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    phase: Option<String>,
    #[serde(default)]
    ap_committed: Option<bool>,
}

fn sanitize_phase(raw: Option<&str>) -> Option<&'static str> {
    match raw? {
        "queued" => Some("queued"),
        "boot" => Some("boot"),
        "login" => Some("login"),
        "navigate" => Some("navigate"),
        "sortie" => Some("sortie"),
        "completed" => Some("completed"),
        _ => None,
    }
}

fn sanitize_review_reason(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return "unknown_error".into();
    }
    trimmed.chars().take(120).collect()
}

fn main() -> Result<()> {
    let profile = Profile::load()?;
    let port = env::var("FGO_PORT")
        .unwrap_or_else(|_| "8731".into())
        .parse()?;
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
    let args: Vec<_> = env::args().skip(1).collect();
    let (cmd, arg) = match args.as_slice() {
        [cmd] if cmd == "worker" => return worker::run(addr, profile),
        [cmd] if cmd == "accounts" => return profile.pool.as_ref().ok_or("Set FGO_POOL")?.list(),
        [cmd] if matches!(cmd.as_str(), "serve" | "issue" | "orders") => (cmd, None),
        [cmd, arg] if matches!(cmd.as_str(), "issue" | "release") => (cmd, Some(arg.as_str())),
        [cmd, id] if cmd == "accept-terms" || cmd == "open-login" => {
            let config = profile.live.as_ref().filter(|c| c.manual_login)
                .ok_or("Requires live manual login")?;
            tokio::runtime::Runtime::new()?.block_on(server::verify_login_order(&profile.key, id.parse()?))?;
            return if cmd=="open-login" { live::open_login(config) } else { live::accept_current_terms(config) };
        }
        _ => return Err("Usage: fgo-dispatch serve | accounts | orders | issue [ACCOUNT] | worker | release ORDER_UUID | open-login ORDER_UUID | accept-terms ORDER_UUID".into()),
    };
    tokio::runtime::Runtime::new()?.block_on(server::run(addr, profile, cmd, arg))
}
