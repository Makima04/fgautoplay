//! Admin session auth (username + password -> opaque hashed session) and per-member bearer auth.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::{
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::Response,
};

use crate::{crypto, Shared};

pub const ADMIN_COOKIE_NAME: &str = "fgo_admin_session";
pub const MEMBER_COOKIE_NAME: &str = "fgo_member_session";
pub const ADMIN_SESSION_TTL_SECS: u64 = 43_200;
pub const MEMBER_COOKIE_TTL_SECS: u64 = 604_800;

const MAX_LOGIN_FAILURES: u32 = 8;
const LOCKOUT_WINDOW: Duration = Duration::from_secs(300);

#[derive(Default)]
pub struct LoginThrottle {
    entries: Mutex<HashMap<String, (u32, Instant)>>,
}

impl LoginThrottle {
    pub fn check(&self, key: &str) -> Result<(), StatusCode> {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((count, since)) = map.get(key) {
            if since.elapsed() < LOCKOUT_WINDOW {
                if *count >= MAX_LOGIN_FAILURES {
                    return Err(StatusCode::TOO_MANY_REQUESTS);
                }
            } else {
                map.remove(key);
            }
        }
        Ok(())
    }

    pub fn record_failure(&self, key: &str) {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() > 1024 {
            map.retain(|_, (_, since)| since.elapsed() < LOCKOUT_WINDOW);
        }
        let entry = map.entry(key.to_owned()).or_insert((0, Instant::now()));
        if entry.1.elapsed() >= LOCKOUT_WINDOW {
            *entry = (1, Instant::now());
        } else {
            entry.0 = entry.0.saturating_add(1);
        }
    }

    pub fn clear(&self, key: &str) {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(key);
    }
}

#[derive(Clone, Debug)]
pub struct AdminPrincipal {
    pub id: String,
    pub username: String,
    pub must_change_password: bool,
    pub token_hash: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct MemberPrincipal {
    pub id: String,
    pub name: String,
    pub max_concurrency: i32,
}

pub fn extract_bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .filter(|tok| is_valid_token_chars(tok))
}

fn is_valid_token_chars(tok: &str) -> bool {
    tok.len() >= 32
        && tok.len() <= 256
        && tok
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b';' | b',' | b'"' | b'\\'))
}

pub fn extract_cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    for raw in headers.get_all("cookie") {
        let Ok(s) = raw.to_str() else {
            continue;
        };
        for part in s.split(';') {
            let trimmed = part.trim();
            if let Some((k, v)) = trimmed.split_once('=') {
                if k.trim() == name && is_valid_token_chars(v.trim()) {
                    return Some(v.trim());
                }
            }
        }
    }
    None
}

pub fn is_https(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',')
                .next()
                .is_some_and(|proto| proto.trim().eq_ignore_ascii_case("https"))
        })
}

pub fn has_csrf_header(headers: &HeaderMap, expected: &str) -> bool {
    headers
        .get("x-requested-with")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == expected)
}

pub fn build_session_cookie(
    name: &str,
    value: &str,
    max_age_secs: u64,
    secure: bool,
) -> Option<HeaderValue> {
    let mut s = format!("{name}={value}; HttpOnly; SameSite=Strict; Path=/; Max-Age={max_age_secs}");
    if secure {
        s.push_str("; Secure");
    }
    HeaderValue::from_str(&s).ok()
}

pub async fn require_admin(
    State(app): State<Shared>,
    mut request: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let (token, used_cookie) = if let Some(tok) = extract_bearer(request.headers()) {
        (tok, false)
    } else if let Some(tok) = extract_cookie(request.headers(), ADMIN_COOKIE_NAME) {
        (tok, true)
    } else {
        return Err(StatusCode::UNAUTHORIZED);
    };
    if used_cookie && !matches!(*request.method(), Method::GET | Method::HEAD) {
        if !has_csrf_header(request.headers(), "fgo-admin") {
            return Err(StatusCode::FORBIDDEN);
        }
    }
    let hash = crypto::sha256_bytes(token.as_bytes());
    let row = app
        .db
        .query_opt(
            "SELECT a.id, a.username, a.must_change_password
             FROM fgo_admin_sessions s
             JOIN fgo_admins a ON a.id = s.admin_id
             WHERE s.token_hash = $1 AND s.expires_at > clock_timestamp()",
            &[&hash],
        )
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .ok_or(StatusCode::UNAUTHORIZED)?;
    request.extensions_mut().insert(AdminPrincipal {
        id: row.get(0),
        username: row.get(1),
        must_change_password: row.get(2),
        token_hash: hash,
    });
    let mut res = next.run(request).await;
    res.headers_mut().insert(
        "cache-control",
        axum::http::HeaderValue::from_static("no-store"),
    );
    Ok(res)
}

pub async fn require_member(
    State(app): State<Shared>,
    mut request: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let token = if let Some(tok) = extract_bearer(request.headers()) {
        tok
    } else if *request.method() == Method::GET && request.uri().path() == "/api/member/me" {
        extract_cookie(request.headers(), MEMBER_COOKIE_NAME).ok_or(StatusCode::UNAUTHORIZED)?
    } else {
        return Err(StatusCode::UNAUTHORIZED);
    };
    let hash = crypto::sha256_bytes(token.as_bytes());
    let row = app
        .db
        .query_opt(
            "SELECT id, name, max_concurrency
             FROM fgo_members
             WHERE token_hash = $1 AND status = 'enabled'",
            &[&hash],
        )
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .ok_or(StatusCode::UNAUTHORIZED)?;
    request.extensions_mut().insert(MemberPrincipal {
        id: row.get(0),
        name: row.get(1),
        max_concurrency: row.get(2),
    });
    let mut res = next.run(request).await;
    res.headers_mut().insert(
        "cache-control",
        axum::http::HeaderValue::from_static("no-store"),
    );
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_helpers_parse_strictly_and_toggle_secure_flag() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "cookie",
            HeaderValue::from_static("foo=bar; fgo_admin_session=abcdefghijklmnopqrstuvwxyz012345; other=1"),
        );
        assert_eq!(
            extract_cookie(&headers, ADMIN_COOKIE_NAME),
            Some("abcdefghijklmnopqrstuvwxyz012345")
        );
        assert_eq!(extract_cookie(&headers, MEMBER_COOKIE_NAME), None);
        assert!(!is_https(&headers));

        headers.insert("x-forwarded-proto", HeaderValue::from_static("https, http"));
        assert!(is_https(&headers));

        let http_cookie = build_session_cookie(ADMIN_COOKIE_NAME, "tok", 43_200, false)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert_eq!(
            http_cookie,
            "fgo_admin_session=tok; HttpOnly; SameSite=Strict; Path=/; Max-Age=43200"
        );
        let https_cookie = build_session_cookie(ADMIN_COOKIE_NAME, "", 0, true)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert_eq!(
            https_cookie,
            "fgo_admin_session=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0; Secure"
        );
    }
}
