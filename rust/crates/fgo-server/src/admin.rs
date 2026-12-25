//! Admin username/password login, member/key management, encrypted code viewing, and order ops.

use axum::{
    extract::{Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse},
    Extension, Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio_postgres::error::SqlState;
use uuid::Uuid;

use crate::{
    auth::{
        build_session_cookie, is_https, AdminPrincipal, ADMIN_COOKIE_NAME, ADMIN_SESSION_TTL_SECS,
    },
    crypto, db_error, ensure_due_monthly_runs, parse_json_or_empty, sanitize_text,
    service::{format_summary, validate_issue, validate_update, ServiceConfigInput, ServiceType},
    Api, Shared,
};

const MAX_BATCH: u32 = 100;
const PAGE_SIZE: i64 = 25;

pub async fn page() -> impl IntoResponse {
    const POLICY: &str = "default-src 'none'; style-src 'unsafe-inline'; \
        script-src 'unsafe-inline'; connect-src 'self'; frame-ancestors 'none'; \
        base-uri 'none'; form-action 'none'";
    (
        [
            ("cache-control", "no-store"),
            ("x-frame-options", "DENY"),
            ("referrer-policy", "no-referrer"),
            ("content-security-policy", POLICY),
        ],
        Html(include_str!("admin.html")),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoginReq {
    username: String,
    password: String,
}

pub async fn login(
    State(app): State<Shared>,
    req_headers: HeaderMap,
    Json(req): Json<LoginReq>,
) -> Api<(HeaderMap, Json<Value>)> {
    let username = req.username.trim();
    if username.is_empty() || username.len() > 64 || req.password.len() > 256 {
        return Err(StatusCode::BAD_REQUEST);
    }
    let throttle_key = format!("admin:{username}");
    app.throttle.check(&throttle_key)?;

    let row = app
        .db
        .query_opt(
            "SELECT id, password_hash, must_change_password FROM fgo_admins WHERE username = $1",
            &[&username],
        )
        .await
        .map_err(db_error)?;
    let Some(row) = row else {
        app.throttle.record_failure(&throttle_key);
        return Err(StatusCode::UNAUTHORIZED);
    };
    let stored_hash: String = row.get(1);
    let must_change_password: bool = row.get(2);
    let pw = req.password;
    let ok = tokio::task::spawn_blocking(move || crypto::verify_password(&pw, &stored_hash))
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if !ok {
        app.throttle.record_failure(&throttle_key);
        return Err(StatusCode::UNAUTHORIZED);
    }
    app.throttle.clear(&throttle_key);
    let admin_id: String = row.get(0);
    let token = crypto::random_token().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let hash = crypto::sha256_bytes(token.as_bytes());
    app.db
        .execute(
            "INSERT INTO fgo_admin_sessions(token_hash, admin_id, expires_at)
             VALUES ($1, $2, clock_timestamp() + interval '12 hours')",
            &[&hash, &admin_id],
        )
        .await
        .map_err(db_error)?;
    let mut headers = HeaderMap::new();
    headers.insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    if let Some(cookie) = build_session_cookie(
        ADMIN_COOKIE_NAME,
        &token,
        ADMIN_SESSION_TTL_SECS,
        is_https(&req_headers),
    ) {
        headers.insert(header::SET_COOKIE, cookie);
    }
    Ok((
        headers,
        Json(json!({
            "token": token,
            "username": username,
            "must_change_password": must_change_password,
            "expires_in_seconds": ADMIN_SESSION_TTL_SECS,
        })),
    ))
}

pub async fn logout(
    State(app): State<Shared>,
    req_headers: HeaderMap,
    Extension(admin): Extension<AdminPrincipal>,
) -> Api<(HeaderMap, StatusCode)> {
    app.db
        .execute(
            "DELETE FROM fgo_admin_sessions WHERE token_hash = $1",
            &[&admin.token_hash],
        )
        .await
        .map_err(db_error)?;
    let mut headers = HeaderMap::new();
    if let Some(cookie) = build_session_cookie(ADMIN_COOKIE_NAME, "", 0, is_https(&req_headers)) {
        headers.insert(header::SET_COOKIE, cookie);
    }
    Ok((headers, StatusCode::NO_CONTENT))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateAccountReq {
    current_password: String,
    new_username: Option<String>,
    new_password: Option<String>,
}

pub async fn update_account(
    State(app): State<Shared>,
    Extension(admin): Extension<AdminPrincipal>,
    Json(req): Json<UpdateAccountReq>,
) -> Api<Json<Value>> {
    if req.current_password.is_empty() || req.current_password.len() > 256 {
        return Err(StatusCode::BAD_REQUEST);
    }
    let next_user = match req.new_username.as_deref().map(str::trim) {
        Some("") | None => None,
        Some(u) if u.len() <= 64 && !u.chars().any(char::is_control) => Some(u.to_string()),
        Some(_) => return Err(StatusCode::BAD_REQUEST),
    };
    let next_pw = match req.new_password.as_deref() {
        Some("") | None => None,
        Some(p) if (8..=256).contains(&p.len()) => Some(p.to_string()),
        Some(_) => return Err(StatusCode::BAD_REQUEST),
    };
    let changing_user = next_user.as_deref().is_some_and(|u| u != admin.username);
    let changing_pw = next_pw.is_some();
    if !changing_user && !changing_pw {
        return Err(StatusCode::BAD_REQUEST);
    }

    let throttle_key = format!("admin-acct:{}", admin.id);
    app.throttle.check(&throttle_key)?;

    let row = app
        .db
        .query_opt(
            "SELECT password_hash, must_change_password FROM fgo_admins WHERE id = $1",
            &[&admin.id],
        )
        .await
        .map_err(db_error)?
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let stored_hash: String = row.get(0);
    let current_must_change: bool = row.get(1);
    let current_pw = req.current_password;
    let ok =
        tokio::task::spawn_blocking(move || crypto::verify_password(&current_pw, &stored_hash))
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if !ok {
        app.throttle.record_failure(&throttle_key);
        return Err(StatusCode::UNAUTHORIZED);
    }
    app.throttle.clear(&throttle_key);

    let final_user = next_user.unwrap_or_else(|| admin.username.clone());
    let final_must_change = if changing_pw {
        false
    } else {
        current_must_change
    };
    let res = if let Some(pw) = next_pw {
        let new_hash = tokio::task::spawn_blocking(move || crypto::hash_password(&pw))
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
            .map_err(|_| StatusCode::BAD_REQUEST)?;
        app.db
            .execute(
                "UPDATE fgo_admins
                 SET username = $2, password_hash = $3, must_change_password = false
                 WHERE id = $1",
                &[&admin.id, &final_user, &new_hash],
            )
            .await
    } else {
        app.db
            .execute(
                "UPDATE fgo_admins SET username = $2 WHERE id = $1",
                &[&admin.id, &final_user],
            )
            .await
    };
    match res {
        Ok(1) => {}
        Ok(_) => return Err(StatusCode::UNAUTHORIZED),
        Err(e) if e.code() == Some(&SqlState::UNIQUE_VIOLATION) => {
            return Err(StatusCode::CONFLICT);
        }
        Err(e) => return Err(db_error(e)),
    }

    if changing_pw {
        app.db
            .execute(
                "DELETE FROM fgo_admin_sessions WHERE admin_id = $1 AND token_hash <> $2",
                &[&admin.id, &admin.token_hash],
            )
            .await
            .map_err(db_error)?;
    }

    Ok(Json(json!({
        "username": final_user,
        "must_change_password": final_must_change,
        "password_changed": changing_pw,
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Filter {
    state: Option<String>,
    page: Option<u32>,
}

pub async fn overview(
    State(app): State<Shared>,
    Extension(admin): Extension<AdminPrincipal>,
    Query(filter): Query<Filter>,
) -> Api<Json<Value>> {
    let mut counts = json!({"unused":0,"queued":0,"running":0,"review":0,"completed":0,"closed":0});
    if filter
        .state
        .as_ref()
        .is_some_and(|s| counts.get(s).is_none())
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    for row in app
        .db
        .query(
            "SELECT state, count(*) FROM fgo_srv_orders GROUP BY state",
            &[],
        )
        .await
        .map_err(db_error)?
    {
        counts[row.get::<_, &str>(0)] = json!(row.get::<_, i64>(1));
    }

    let member_rows = app
        .db
        .query(
            "SELECT
                m.id, m.name, m.status, m.max_concurrency, m.idle_slots, m.active_count,
                CASE WHEN m.last_heartbeat IS NULL THEN NULL
                     ELSE GREATEST(0, EXTRACT(EPOCH FROM (clock_timestamp() - m.last_heartbeat))::bigint)
                END AS age_secs,
                COALESCE(m.status = 'enabled' AND m.last_heartbeat > clock_timestamp() - interval '30 seconds', false) AS online,
                count(o.id) FILTER (WHERE o.state = 'running')::bigint AS running_orders,
                count(o.id) FILTER (WHERE o.state = 'review')::bigint AS review_orders
             FROM fgo_members m
             LEFT JOIN fgo_srv_orders o ON o.assigned_member_id = m.id AND o.state IN ('running', 'review')
             GROUP BY m.id
             ORDER BY m.created_at ASC, m.name ASC",
            &[],
        )
        .await
        .map_err(db_error)?;
    let members: Vec<Value> = member_rows
        .iter()
        .map(|r| {
            let max_c: i32 = r.get(3);
            let idle_slots: i32 = r.get(4);
            let online: bool = r.get(7);
            let running_orders: i64 = r.get(8);
            let review_orders: i64 = r.get(9);
            let busy_orders = running_orders + review_orders;
            let idle = online && idle_slots > 0 && busy_orders < i64::from(max_c);
            json!({
                "id": r.get::<_, &str>(0),
                "name": r.get::<_, &str>(1),
                "status": r.get::<_, &str>(2),
                "max_concurrency": max_c,
                "idle_slots": idle_slots,
                "active_count": r.get::<_, i32>(5),
                "seconds": r.get::<_, Option<i64>>(6),
                "online": online,
                "idle": idle,
                "running_orders": running_orders,
                "review_orders": review_orders,
            })
        })
        .collect();

    let offset = i64::from(filter.page.unwrap_or_default()) * PAGE_SIZE;
    let rows = app
        .db
        .query(
            "SELECT
                o.id, o.code_enc, o.note, o.quest, o.state, o.runs, o.done,
                m.name, o.instance, o.phase, o.ap_committed, o.review_reason,
                EXTRACT(EPOCH FROM COALESCE(o.queued_at, o.issued_at))::bigint,
                o.service_type, o.service_config::text, o.account_alias, o.paused,
                EXTRACT(EPOCH FROM o.next_run_at)::bigint,
                lr.run_date::text, lr.state, lr.phase, lr.ap_committed, lr.review_reason, o.login_enc IS NULL
             FROM fgo_srv_orders o
             LEFT JOIN fgo_members m ON m.id = o.assigned_member_id
             LEFT JOIN LATERAL (
                 SELECT r.run_date, r.state, r.phase, r.ap_committed, r.review_reason
                 FROM fgo_monthly_runs r
                 WHERE r.order_id = o.id
                 ORDER BY r.run_date DESC
                 LIMIT 1
             ) lr ON o.service_type = 'monthly_loop'
             WHERE ($1::text IS NULL OR o.state = $1)
             ORDER BY COALESCE(o.queued_at, o.issued_at) DESC, o.id
             LIMIT $2 OFFSET $3",
            &[&filter.state, &(PAGE_SIZE + 1), &offset],
        )
        .await
        .map_err(db_error)?;
    let orders: Vec<Value> = rows
        .iter()
        .take(PAGE_SIZE as usize)
        .map(|r| {
            let id: &str = r.get(0);
            let code_enc: &str = r.get(1);
            let runs: i32 = r.get(5);
            let st_raw: &str = r.get(13);
            let svc_type = ServiceType::parse(st_raw).unwrap_or(ServiceType::FreeQuest);
            let svc_cfg = parse_json_or_empty(r.get::<_, &str>(14));
            // Decrypt exclusively for authenticated admins; never sent to public or member routes.
            let code = app.cipher.decrypt(id, code_enc).ok();
            let latest_run = r.get::<_, Option<&str>>(18).map(|run_date| {
                json!({
                    "run_date": run_date,
                    "state": r.get::<_, Option<&str>>(19),
                    "phase": r.get::<_, Option<&str>>(20),
                    "ap_committed": r.get::<_, Option<bool>>(21).unwrap_or(false),
                    "reason": r.get::<_, Option<&str>>(22),
                })
            });
            json!({
                "id": id,
                "code": code,
                "login_missing": app.ephemeral.is_enabled() && matches!(r.get::<_, &str>(4), "queued" | "review") && r.get::<_, bool>(23),
                "note": r.get::<_, Option<&str>>(2),
                "quest": r.get::<_, Option<&str>>(3),
                "service_type": svc_type.as_str(),
                "service_label": svc_type.label(),
                "service_summary": format_summary(svc_type, &svc_cfg, runs),
                "service_config": svc_cfg,
                "account_alias": r.get::<_, Option<&str>>(15),
                "paused": r.get::<_, bool>(16),
                "next_run_at": r.get::<_, Option<i64>>(17),
                "latest_run": latest_run,
                "state": r.get::<_, &str>(4),
                "runs": runs,
                "done": r.get::<_, i32>(6),
                "member": r.get::<_, Option<&str>>(7),
                "instance": r.get::<_, Option<&str>>(8),
                "phase": r.get::<_, &str>(9),
                "ap_committed": r.get::<_, bool>(10),
                "reason": r.get::<_, Option<&str>>(11),
                "time": r.get::<_, Option<i64>>(12),
            })
        })
        .collect();

    Ok(Json(json!({
        "admin": admin.username,
        "must_change_password": admin.must_change_password,
        "counts": counts,
        "members": members,
        "orders": orders,
        "more": rows.len() > PAGE_SIZE as usize,
        "max_batch": MAX_BATCH,
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssueReq {
    count: u32,
    service_type: Option<String>,
    #[serde(default)]
    service_config: Option<ServiceConfigInput>,
    note: Option<String>,
    quest: Option<String>,
    account_alias: Option<String>,
}

pub async fn issue(State(app): State<Shared>, Json(req): Json<IssueReq>) -> Api<Json<Value>> {
    if !(1..=MAX_BATCH).contains(&req.count) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let service_type = req
        .service_type
        .as_deref()
        .and_then(ServiceType::parse)
        .ok_or(StatusCode::BAD_REQUEST)?;
    let validated = validate_issue(service_type, req.service_config, req.quest.as_deref())?;
    let note = req
        .note
        .as_deref()
        .map(|s| sanitize_text(s, 64))
        .filter(|s| !s.is_empty());
    let account_alias = req
        .account_alias
        .as_deref()
        .map(|s| sanitize_text(s, 64))
        .filter(|s| !s.is_empty());

    let mut ids = Vec::with_capacity(req.count as usize);
    let mut hashes = Vec::with_capacity(req.count as usize);
    let mut encs = Vec::with_capacity(req.count as usize);
    let mut items = Vec::with_capacity(req.count as usize);

    for _ in 0..req.count {
        // Distinct order ID vs redemption code; admin can still inspect decrypted codes.
        let id = Uuid::new_v4().to_string();
        let code = Uuid::new_v4();
        let hash = crypto::sha256_bytes(code.as_bytes());
        let enc = app
            .cipher
            .encrypt(&id, &code.to_string())
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        items.push(json!({"id": id, "code": code.to_string()}));
        ids.push(id);
        hashes.push(hash);
        encs.push(enc);
    }

    let cfg_text =
        serde_json::to_string(&validated.config).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    app.db
        .execute(
            "INSERT INTO fgo_srv_orders(id, code_hash, code_enc, note, quest, service_type, service_config, runs, account_alias)
             SELECT t.id, t.digest, t.enc, $4, $5, $6, $7::text::jsonb, $8, $9
             FROM unnest($1::text[], $2::bytea[], $3::text[]) AS t(id, digest, enc)",
            &[
                &ids,
                &hashes,
                &encs,
                &note,
                &validated.display_quest,
                &validated.service_type.as_str(),
                &cfg_text,
                &validated.order_runs,
                &account_alias,
            ],
        )
        .await
        .map_err(db_error)?;

    Ok(Json(json!({
        "service_type": validated.service_type.as_str(),
        "service_label": validated.service_type.label(),
        "service_summary": format_summary(validated.service_type, &validated.config, validated.order_runs),
        "codes": items,
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderConfigReq {
    id: String,
    #[serde(default)]
    service_config: Option<ServiceConfigInput>,
    #[serde(default)]
    paused: Option<bool>,
    #[serde(default)]
    account_alias: Option<String>,
}

pub async fn update_order_config(
    State(app): State<Shared>,
    Json(req): Json<OrderConfigReq>,
) -> Api<Json<Value>> {
    let row = app
        .db
        .query_opt(
            "SELECT service_type, service_config::text, state, runs, done, paused, account_alias
             FROM fgo_srv_orders
             WHERE id = $1",
            &[&req.id],
        )
        .await
        .map_err(db_error)?
        .ok_or(StatusCode::NOT_FOUND)?;
    let st_raw: &str = row.get(0);
    let service_type = ServiceType::parse(st_raw).ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
    let existing_cfg = parse_json_or_empty(row.get::<_, &str>(1));
    let state: &str = row.get(2);
    let current_runs: i32 = row.get(3);
    let done: i32 = row.get(4);
    let cur_paused: bool = row.get(5);
    let cur_alias: Option<String> = row.get(6);

    let editable = match service_type {
        ServiceType::MonthlyLoop => !matches!(state, "completed" | "closed"),
        _ => matches!(state, "unused" | "queued"),
    };
    if !editable {
        return Err(StatusCode::CONFLICT);
    }

    let next_paused = req.paused.unwrap_or(cur_paused);
    let next_alias = match req.account_alias.as_deref() {
        Some(raw) => {
            let clean = sanitize_text(raw, 64);
            (!clean.is_empty()).then_some(clean)
        }
        None => cur_alias,
    };

    let (next_cfg, next_runs, next_quest) = if let Some(patch) = req.service_config {
        let v = validate_update(service_type, &existing_cfg, patch, done, current_runs)?;
        (v.config, v.order_runs, v.display_quest)
    } else {
        (
            existing_cfg.clone(),
            current_runs,
            Some(format_summary(service_type, &existing_cfg, current_runs)),
        )
    };

    let next_cfg_text =
        serde_json::to_string(&next_cfg).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let n = app
        .db
        .execute(
            "UPDATE fgo_srv_orders
             SET service_config = $2::text::jsonb,
                 runs = $3,
                 quest = $4,
                 paused = $5,
                 account_alias = $6
             WHERE id = $1
               AND state = $7",
            &[
                &req.id,
                &next_cfg_text,
                &next_runs,
                &next_quest,
                &next_paused,
                &next_alias,
                &state,
            ],
        )
        .await
        .map_err(db_error)?;
    if n != 1 {
        return Err(StatusCode::CONFLICT);
    }

    // Refresh unclaimed queued daily snapshots immediately; in-flight running runs keep their frozen snapshot.
    if service_type == ServiceType::MonthlyLoop {
        app.db
            .execute(
                "UPDATE fgo_monthly_runs
                 SET snapshot_config = $2::text::jsonb
                 WHERE order_id = $1 AND state = 'queued'",
                &[&req.id, &next_cfg_text],
            )
            .await
            .map_err(db_error)?;
        if !next_paused && state == "queued" {
            let _ = ensure_due_monthly_runs(&app.db).await;
        }
    }

    Ok(Json(json!({
        "id": req.id,
        "service_type": service_type.as_str(),
        "service_label": service_type.label(),
        "service_summary": format_summary(service_type, &next_cfg, next_runs),
        "service_config": next_cfg,
        "runs": next_runs,
        "paused": next_paused,
        "account_alias": next_alias,
    })))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum MemberAction {
    Add {
        name: String,
        max_concurrency: Option<i32>,
    },
    ResetKey {
        id: String,
    },
    SetStatus {
        id: String,
        status: String,
    },
    SetConcurrency {
        id: String,
        max_concurrency: i32,
    },
}

fn valid_member_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && !name.chars().any(char::is_control)
}

pub async fn manage_member(
    State(app): State<Shared>,
    Json(action): Json<MemberAction>,
) -> Api<Json<Value>> {
    match action {
        MemberAction::Add {
            name,
            max_concurrency,
        } => {
            let clean = name.trim();
            let conc = max_concurrency.unwrap_or(1);
            if !valid_member_name(clean) || !(1..=8).contains(&conc) {
                return Err(StatusCode::BAD_REQUEST);
            }
            let id = Uuid::new_v4().to_string();
            let key = crypto::random_token().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
            let hash = crypto::sha256_bytes(key.as_bytes());
            let res = app
                .db
                .execute(
                    "INSERT INTO fgo_members(id, name, token_hash, max_concurrency)
                     VALUES ($1, $2, $3, $4)",
                    &[&id, &clean, &hash, &conc],
                )
                .await;
            match res {
                Ok(_) => Ok(Json(json!({
                    "id": id,
                    "name": clean,
                    "max_concurrency": conc,
                    "key": key,
                }))),
                Err(e) if e.code() == Some(&SqlState::UNIQUE_VIOLATION) => {
                    Err(StatusCode::CONFLICT)
                }
                Err(e) => Err(db_error(e)),
            }
        }
        MemberAction::ResetKey { id } => {
            let key = crypto::random_token().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
            let hash = crypto::sha256_bytes(key.as_bytes());
            let n = app
                .db
                .execute(
                    "UPDATE fgo_members SET token_hash = $2 WHERE id = $1",
                    &[&id, &hash],
                )
                .await
                .map_err(db_error)?;
            if n != 1 {
                return Err(StatusCode::NOT_FOUND);
            }
            Ok(Json(json!({ "id": id, "key": key })))
        }
        MemberAction::SetStatus { id, status } => {
            if !matches!(status.as_str(), "enabled" | "revoked") {
                return Err(StatusCode::BAD_REQUEST);
            }
            let n = app
                .db
                .execute(
                    "UPDATE fgo_members SET status = $2 WHERE id = $1",
                    &[&id, &status],
                )
                .await
                .map_err(db_error)?;
            if n != 1 {
                return Err(StatusCode::NOT_FOUND);
            }
            Ok(Json(json!({ "id": id, "status": status })))
        }
        MemberAction::SetConcurrency {
            id,
            max_concurrency,
        } => {
            if !(1..=8).contains(&max_concurrency) {
                return Err(StatusCode::BAD_REQUEST);
            }
            let n = app
                .db
                .execute(
                    "UPDATE fgo_members SET max_concurrency = $2 WHERE id = $1",
                    &[&id, &max_concurrency],
                )
                .await
                .map_err(db_error)?;
            if n != 1 {
                return Err(StatusCode::NOT_FOUND);
            }
            Ok(Json(
                json!({ "id": id, "max_concurrency": max_concurrency }),
            ))
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderIdReq {
    id: String,
}



pub async fn release(State(app): State<Shared>, Json(req): Json<OrderIdReq>) -> Api<Json<Value>> {
    let row = app
        .db
        .query_opt(
            "UPDATE fgo_srv_orders
             SET state = 'closed',
                 assigned_member_id = NULL,
                 instance = NULL,
                 lease = NULL,
                 expires_at = NULL
             WHERE id = $1 AND state = 'review'
             RETURNING service_type",
            &[&req.id],
        )
        .await
        .map_err(db_error)?;
    let Some(row) = row else {
        return Err(StatusCode::CONFLICT);
    };
    app.ephemeral.remove(&req.id);
    if row.get::<_, &str>(0) == "monthly_loop" {
        app.db
            .execute(
                "UPDATE fgo_monthly_runs
                 SET state = 'skipped',
                     lease = NULL,
                     expires_at = NULL
                 WHERE order_id = $1 AND state IN ('review', 'queued')",
                &[&req.id],
            )
            .await
            .map_err(db_error)?;
    }
    Ok(Json(json!({ "id": req.id })))
}

pub async fn delete_order(
    State(app): State<Shared>,
    Json(req): Json<OrderIdReq>,
) -> Api<Json<Value>> {
    // Refuse deleting an active `running` order with a live lease.
    let n = app
        .db
        .execute(
            "DELETE FROM fgo_srv_orders
             WHERE id = $1 AND state <> 'running'",
            &[&req.id],
        )
        .await
        .map_err(db_error)?;
    if n != 1 {
        return Err(StatusCode::CONFLICT);
    }
    app.ephemeral.remove(&req.id);
    Ok(Json(json!({ "id": req.id })))
}


