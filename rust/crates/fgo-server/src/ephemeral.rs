//! Loopback-only order login. Only short-lived challenges are stored in memory.
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use zeroize::{Zeroize, Zeroizing};

use axum::http::StatusCode;
use serde::{Deserialize, Serialize};

const SUBMIT_TTL: Duration = Duration::from_secs(180);
const ACTIVE_TTL: Duration = Duration::from_secs(300);

/// Enable only when `FGO_ALLOW_EPHEMERAL_LOGIN` is truthy AND the server binds to loopback.
pub fn allow_from_env(bind: SocketAddr) -> Result<bool, String> {
    let raw = std::env::var("FGO_ALLOW_EPHEMERAL_LOGIN").unwrap_or_default();
    let enabled = matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes"
    );
    if enabled && !bind.ip().is_loopback() {
        return Err(
            "FGO_ALLOW_EPHEMERAL_LOGIN=1 is restricted to loopback binds (127.0.0.1 / ::1).".into(),
        );
    }
    Ok(enabled)
}

fn is_printable_ascii(s: &str, max_len: usize) -> bool {
    !s.is_empty() && s.len() <= max_len && s.bytes().all(|b| (0x20..=0x7e).contains(&b))
}

fn is_valid_phone(s: &str) -> bool {
    (6..=20).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-'))
}

fn is_valid_sms_code(s: &str) -> bool {
    (4..=8).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum SubmitLoginInput {
    Password { account: String, password: String },
    Sms { phone: String },
}

impl SubmitLoginInput {
    pub fn mode(&self) -> Result<&'static str, StatusCode> {
        match self {
            Self::Password { account, password }
                if !account.trim().is_empty()
                    && is_printable_ascii(account, 128)
                    && is_printable_ascii(password, 128)
                    && !account.contains("%s")
                    && !password.contains("%s") =>
            {
                Ok("password")
            }
            Self::Sms { phone } if is_valid_phone(phone) => Ok("sms"),
            _ => Err(StatusCode::BAD_REQUEST),
        }
    }
}

impl Drop for SubmitLoginInput {
    fn drop(&mut self) {
        match self {
            Self::Password { account, password } => {
                account.zeroize();
                password.zeroize();
            }
            Self::Sms { phone } => phone.zeroize(),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MemberLoginEvent {
    WaitingSms,
    WaitingCaptcha,
    PollSms,
    Succeeded,
    Failed,
}

struct Challenge {
    lease: String,
    phase: &'static str,
    sms_code: Option<Zeroizing<String>>,
    expires_at: Instant,
}

pub struct EphemeralStore {
    enabled: bool,
    entries: Mutex<HashMap<String, Challenge>>,
}

impl EphemeralStore {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            entries: Mutex::default(),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    fn active(&self) -> std::sync::MutexGuard<'_, HashMap<String, Challenge>> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        entries.retain(|_, e| e.expires_at > now);
        entries
    }

    pub fn prune(&self) {
        drop(self.active());
    }

    pub fn remove(&self, id: &str) {
        self.active().remove(id);
    }

    pub fn public_state(&self, id: &str, lease: &str) -> Option<&'static str> {
        self.active()
            .get(id)
            .filter(|e| e.lease == lease)
            .map(|e| e.phase)
    }

    pub fn submit_sms_code(&self, id: &str, lease: &str, code: &str) -> Result<(), StatusCode> {
        if !is_valid_sms_code(code) {
            return Err(StatusCode::BAD_REQUEST);
        }
        let mut map = self.active();
        let entry = map
            .get_mut(id)
            .filter(|e| e.lease == lease && e.phase == "waiting_sms")
            .ok_or(StatusCode::CONFLICT)?;
        entry.sms_code = Some(Zeroizing::new(code.to_owned()));
        entry.phase = "sms_ready";
        entry.expires_at = Instant::now() + SUBMIT_TTL;
        Ok(())
    }

    pub fn event(
        &self,
        id: &str,
        lease: &str,
        event: MemberLoginEvent,
    ) -> Option<Zeroizing<String>> {
        let mut map = self.active();
        match event {
            MemberLoginEvent::Succeeded | MemberLoginEvent::Failed => {
                if map.get(id).is_some_and(|e| e.lease == lease) {
                    map.remove(id);
                }
            }
            MemberLoginEvent::WaitingSms | MemberLoginEvent::WaitingCaptcha => {
                let phase = if event == MemberLoginEvent::WaitingSms {
                    "waiting_sms"
                } else {
                    "waiting_captcha"
                };
                map.insert(
                    id.to_owned(),
                    Challenge {
                        lease: lease.to_owned(),
                        phase,
                        sms_code: None,
                        expires_at: Instant::now() + ACTIVE_TTL,
                    },
                );
            }
            MemberLoginEvent::PollSms => {
                let e = map.get_mut(id).filter(|e| e.lease == lease)?;
                let code = e.sms_code.take()?;
                map.remove(id);
                return Some(code);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sms_is_one_shot_and_lease_scoped() {
        use MemberLoginEvent::*;
        let store = EphemeralStore::new(true);
        store.event("o1", "a", WaitingSms);
        assert!(store.submit_sms_code("o1", "b", "123456").is_err());
        store.submit_sms_code("o1", "a", "123456").unwrap();
        assert!(store.event("o1", "b", PollSms).is_none());
        assert_eq!(store.event("o1", "a", PollSms).unwrap().as_str(), "123456");
        assert!(store.event("o1", "a", PollSms).is_none());
        store.event("o1", "b", WaitingSms);
        store.event("o1", "b", Failed);
        assert!(store.submit_sms_code("o1", "b", "123456").is_err());
    }

    #[test]
    fn rejects_untypable_input() {
        assert!(SubmitLoginInput::Sms {
            phone: "123".into()
        }
        .mode()
        .is_err());
        assert!(SubmitLoginInput::Password {
            account: "ok".into(),
            password: "bad%s".into()
        }
        .mode()
        .is_err());
    }
}
