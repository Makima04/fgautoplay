//! Member (script runner client) routes: heartbeat, auto-assigned claim, checkpoint report, status.

use axum::{
    extract::State,
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse},
    Extension, Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    auth::{
        build_session_cookie, has_csrf_header, is_https, MemberPrincipal, MEMBER_COOKIE_NAME,
        MEMBER_COOKIE_TTL_SECS,
    },
    crypto, db_error, ensure_due_monthly_runs,
    ephemeral::MemberLoginEvent,
    parse_json_or_empty, reap_expired_leases, requeue_recoverable_review_orders, sanitize_phase,
    sanitize_text,
    service::{format_summary, ServiceType, MAX_SINGLE_RUNS},
    Api, Shared,
};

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
        Html(include_str!("member.html")),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemberSessionReq {
    key: String,
}

/// Validates a member key and stores it inside an `HttpOnly; SameSite=Strict` cookie scoped
/// strictly to `GET /api/member/me` so refreshing `/member` stays signed in without exposing the
/// bearer key to JS storage or allowing browser sessions to execute member mutations.
pub async fn create_session(
    State(app): State<Shared>,
    req_headers: HeaderMap,
    Json(req): Json<MemberSessionReq>,
) -> Api<(HeaderMap, Json<Value>)> {
    if !has_csrf_header(&req_headers, "fgo-member") {
        return Err(StatusCode::FORBIDDEN);
    }
    let key = req.key.trim();
    if key.is_empty() || key.len() > 256 {
        return Err(StatusCode::BAD_REQUEST);
    }
    let throttle_key = "member-web";
    app.throttle.check(throttle_key)?;
    if key.len() < 32
        || !key
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b';' | b',' | b'"' | b'\\'))
    {
        app.throttle.record_failure(throttle_key);
        return Err(StatusCode::UNAUTHORIZED);
    }
    let hash = crypto::sha256_bytes(key.as_bytes());
    let row = app
        .db
        .query_opt(
            "SELECT name FROM fgo_members WHERE token_hash = $1 AND status = 'enabled'",
            &[&hash],
        )
        .await
        .map_err(db_error)?;
    let Some(row) = row else {
        app.throttle.record_failure(throttle_key);
        return Err(StatusCode::UNAUTHORIZED);
    };
    app.throttle.clear(throttle_key);
    let mut headers = HeaderMap::new();
    headers.insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    if let Some(cookie) = build_session_cookie(
        MEMBER_COOKIE_NAME,
        key,
        MEMBER_COOKIE_TTL_SECS,
        is_https(&req_headers),
    ) {
        headers.insert(header::SET_COOKIE, cookie);
    }
    Ok((
        headers,
        Json(json!({
            "ok": true,
            "name": row.get::<_, &str>(0),
        })),
    ))
}

pub async fn clear_session(req_headers: HeaderMap) -> Api<(HeaderMap, StatusCode)> {
    if !has_csrf_header(&req_headers, "fgo-member") {
        return Err(StatusCode::FORBIDDEN);
    }
    let mut headers = HeaderMap::new();
    if let Some(cookie) = build_session_cookie(MEMBER_COOKIE_NAME, "", 0, is_https(&req_headers)) {
        headers.insert(header::SET_COOKIE, cookie);
    }
    Ok((headers, StatusCode::NO_CONTENT))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeartbeatReq {
    idle_slots: u32,
    busy_slots: u32,
    #[serde(default)]
    recover_review: bool,
}

pub async fn heartbeat(
    State(app): State<Shared>,
    Extension(member): Extension<MemberPrincipal>,
    Json(req): Json<HeartbeatReq>,
) -> Api<Json<Value>> {
    app.db
        .execute(
            "UPDATE fgo_members
             SET last_heartbeat = clock_timestamp(),
                 idle_slots = $2,
                 active_count = $3
             WHERE id = $1",
            &[
                &member.id,
                &(req.idle_slots.min(16) as i32),
                &(req.busy_slots.min(16) as i32),
            ],
        )
        .await
        .map_err(db_error)?;
    let recovered = if req.recover_review {
        let expired = reap_expired_leases(&app.db, app.ephemeral.is_enabled())
            .await
            .map_err(db_error)?;
        let reviewed =
            requeue_recoverable_review_orders(&app.db, app.ephemeral.is_enabled(), Some(&member.id))
                .await
                .map_err(db_error)?
                .len();
        expired + reviewed
    } else {
        0
    };
    Ok(Json(json!({
        "ok": true,
        "member": member.name,
        "recovered_review": recovered,
    })))
}

pub async fn me(
    State(app): State<Shared>,
    Extension(member): Extension<MemberPrincipal>,
) -> Api<Json<Value>> {
    let counts = app
        .db
        .query_one(
            "SELECT
                count(*) FILTER (WHERE state = 'running')::bigint,
                count(*) FILTER (WHERE state = 'review')::bigint
             FROM fgo_srv_orders
             WHERE assigned_member_id = $1",
            &[&member.id],
        )
        .await
        .map_err(db_error)?;
    let active_running: i64 = counts.get(0);
    let blocking_review: i64 = counts.get(1);
    let rows = app
        .db
        .query(
            "SELECT
                o.id, o.state, o.runs, o.done, o.instance, o.phase, o.ap_committed, o.review_reason,
                o.note, o.quest,
                EXTRACT(EPOCH FROM COALESCE(o.queued_at, o.issued_at))::bigint,
                o.service_type, o.service_config::text, o.account_alias, o.paused,
                lr.run_date::text, o.login_enc IS NULL
             FROM fgo_srv_orders o
             LEFT JOIN LATERAL (
                 SELECT r.run_date
                 FROM fgo_monthly_runs r
                 WHERE r.order_id = o.id
                 ORDER BY r.run_date DESC
                 LIMIT 1
             ) lr ON o.service_type = 'monthly_loop'
             WHERE o.assigned_member_id = $1
             ORDER BY COALESCE(o.queued_at, o.issued_at) DESC, o.id
             LIMIT 30",
            &[&member.id],
        )
        .await
        .map_err(db_error)?;
    // Zero redemption codes or hashes are ever returned to member clients.
    let orders: Vec<Value> = rows
        .iter()
        .map(|r| {
            let runs: i32 = r.get(2);
            let st_raw: &str = r.get(11);
            let svc_type = ServiceType::parse(st_raw).unwrap_or(ServiceType::FreeQuest);
            let svc_cfg = parse_json_or_empty(r.get::<_, &str>(12));
            json!({
                "id": r.get::<_, &str>(0),
                "state": r.get::<_, &str>(1),
                "runs": runs,
                "done": r.get::<_, i32>(3),
                "instance": r.get::<_, Option<&str>>(4),
                "phase": r.get::<_, &str>(5),
                "ap_committed": r.get::<_, bool>(6),
                "reason": r.get::<_, Option<&str>>(7),
                "note": r.get::<_, Option<&str>>(8),
                "quest": r.get::<_, Option<&str>>(9),
                "time": r.get::<_, Option<i64>>(10),
                "service_type": svc_type.as_str(),
                "service_label": svc_type.label(),
                "service_summary": format_summary(svc_type, &svc_cfg, runs),
                "account_alias": r.get::<_, Option<&str>>(13),
                "paused": r.get::<_, bool>(14),
                "run_date": r.get::<_, Option<&str>>(15),
                "login_missing": app.ephemeral.is_enabled() && r.get::<_, &str>(1) == "review" && r.get::<_, bool>(16),
            })
        })
        .collect();
    Ok(Json(json!({
        "id": member.id,
        "name": member.name,
        "max_concurrency": member.max_concurrency,
        "active_running": active_running,
        "blocking_review": blocking_review,
        "orders": orders,
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimReq {
    #[serde(default)]
    deferred_login: bool,
    instance: Option<String>,
    idle_slots: Option<u32>,
    busy_slots: Option<u32>,
}

pub async fn claim(
    State(app): State<Shared>,
    Extension(member): Extension<MemberPrincipal>,
    Json(req): Json<ClaimReq>,
) -> Api<Json<Option<Value>>> {
    let login_enabled = app.ephemeral.is_enabled();
    // Older clients interpret an absent inline password as permission to use the emulator session.
    if login_enabled != req.deferred_login {
        return Err(StatusCode::PRECONDITION_FAILED);
    }
    let instance = req
        .instance
        .as_deref()
        .map(|s| sanitize_text(s, 64))
        .filter(|s| !s.is_empty());
    app.db
        .execute(
            "UPDATE fgo_members
             SET last_heartbeat = clock_timestamp(),
                 idle_slots = COALESCE($2, idle_slots),
                 active_count = COALESCE($3, active_count)
             WHERE id = $1",
            &[
                &member.id,
                &req.idle_slots.map(|v| v.min(16) as i32),
                &req.busy_slots.map(|v| v.min(16) as i32),
            ],
        )
        .await
        .map_err(db_error)?;

    // Reap already-expired leases immediately so restarted clients do not wait for the 15s ticker.
    let _ = reap_expired_leases(&app.db, login_enabled).await;

    // Ensure due daily runs for active non-paused monthly_loop subscriptions are queued immediately.
    let _ = ensure_due_monthly_runs(&app.db).await;

    let lease = Uuid::new_v4();
    let lease_str = lease.to_string();

    // 1. Try claiming a queued single-shot order (`service_type <> 'monthly_loop'`).
    let single_row = app
        .db
        .query_opt(
            "WITH next AS (
                SELECT q.id FROM fgo_srv_orders q
                WHERE q.state = 'queued'
                  AND q.service_type <> 'monthly_loop'
                  AND q.paused = false
                  AND (q.login_enc IS NOT NULL) = $5
                  AND q.assigned_member_id IS NULL
                  AND (
                    SELECT count(*) FROM fgo_srv_orders active
                    WHERE active.assigned_member_id = $1 AND active.state IN ('running', 'review')
                  ) < $2
                ORDER BY q.queued_at, q.id
                LIMIT 1
                FOR UPDATE OF q SKIP LOCKED
            )
            UPDATE fgo_srv_orders o
            SET state = 'running',
                assigned_member_id = $1,
                instance = $3,
                lease = $4,
                phase = 'boot',
                expires_at = clock_timestamp() + interval '90 seconds'
            FROM next WHERE o.id = next.id
            RETURNING o.id, o.runs, o.done, o.note, o.quest, o.service_type, o.service_config::text, o.account_alias, o.login_mode",
            &[
                &member.id,
                &i64::from(member.max_concurrency),
                &instance,
                &lease_str,
                &login_enabled,
            ],
        )
        .await
        .map_err(db_error)?;

    if let Some(row) = single_row {
        let order_id: &str = row.get(0);
        let st_raw: &str = row.get(5);
        let svc_type = ServiceType::parse(st_raw).unwrap_or(ServiceType::FreeQuest);
        let svc_cfg = parse_json_or_empty(row.get::<_, &str>(6));
        let payload = json!({
            "login_mode": row.get::<_, Option<&str>>(8),
            "id": order_id,
            "lease": lease,
            "runs": row.get::<_, i32>(1),
            "done": row.get::<_, i32>(2),
            "note": row.get::<_, Option<&str>>(3),
            "quest": row.get::<_, Option<&str>>(4),
            "service_type": svc_type.as_str(),
            "service_label": svc_type.label(),
            "service_config": svc_cfg,
            "account_alias": row.get::<_, Option<&str>>(7),
        });
        return Ok(Json(Some(payload)));
    }

    // 2. Otherwise try claiming a queued daily run for a non-paused `monthly_loop` parent order.
    let monthly_row = app
        .db
        .query_opt(
            "WITH next_run AS (
                SELECT r.id AS run_id, r.order_id
                FROM fgo_monthly_runs r
                JOIN fgo_srv_orders o ON o.id = r.order_id
                WHERE r.state = 'queued'
                  AND o.service_type = 'monthly_loop'
                  AND o.state = 'queued'
                  AND o.paused = false
                  AND (o.login_enc IS NOT NULL) = $5
                  AND o.done < o.runs
                  AND o.assigned_member_id IS NULL
                  AND (
                    SELECT count(*) FROM fgo_srv_orders active
                    WHERE active.assigned_member_id = $1 AND active.state IN ('running', 'review')
                  ) < $2
                ORDER BY r.queued_at, r.id
                LIMIT 1
                FOR UPDATE OF r, o SKIP LOCKED
            ),
            upd_order AS (
                UPDATE fgo_srv_orders o
                SET state = 'running',
                    assigned_member_id = $1,
                    instance = $3,
                    lease = $4,
                    phase = 'boot',
                    ap_committed = false,
                    expires_at = clock_timestamp() + interval '90 seconds'
                FROM next_run n
                WHERE o.id = n.order_id
                RETURNING o.id, o.runs, o.done, o.note, o.quest, o.service_type, o.service_config, o.account_alias, o.login_mode
            )
            UPDATE fgo_monthly_runs r
            SET state = 'running',
                snapshot_config = u.service_config,
                assigned_member_id = $1,
                instance = $3,
                lease = $4,
                phase = 'boot',
                ap_committed = false,
                review_reason = NULL,
                expires_at = clock_timestamp() + interval '90 seconds'
            FROM next_run n
            JOIN upd_order u ON u.id = n.order_id
            WHERE r.id = n.run_id
            RETURNING u.id, u.runs, u.done, u.note, u.quest, u.service_type, r.snapshot_config::text, u.account_alias, r.id, r.run_date::text, u.login_mode",
            &[
                &member.id,
                &i64::from(member.max_concurrency),
                &instance,
                &lease_str,
                &login_enabled,
            ],
        )
        .await
        .map_err(db_error)?;

    let Some(row) = monthly_row else {
        return Ok(Json(None));
    };
    let order_id: &str = row.get(0);
    let svc_cfg = parse_json_or_empty(row.get::<_, &str>(6));
    let payload = json!({
        "login_mode": row.get::<_, Option<&str>>(10),
        "id": order_id,
        "lease": lease,
        "runs": row.get::<_, i32>(1),
        "done": row.get::<_, i32>(2),
        "note": row.get::<_, Option<&str>>(3),
        "quest": row.get::<_, Option<&str>>(4),
        "service_type": ServiceType::MonthlyLoop.as_str(),
        "service_label": ServiceType::MonthlyLoop.label(),
        "service_config": svc_cfg,
        "account_alias": row.get::<_, Option<&str>>(7),
        "run_id": row.get::<_, &str>(8),
        "run_date": row.get::<_, &str>(9),
    });
    Ok(Json(Some(payload)))
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UpdateState {
    Running,
    Completed,
    Review,
    Requeue,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportReq {
    id: String,
    lease: Uuid,
    done: u32,
    state: UpdateState,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    phase: Option<String>,
    #[serde(default)]
    ap_committed: Option<bool>,
    #[serde(default)]
    run_date: Option<String>,
}

pub async fn report(
    State(app): State<Shared>,
    Extension(member): Extension<MemberPrincipal>,
    Json(r): Json<ReportReq>,
) -> Api<StatusCode> {
    if r.done > MAX_SINGLE_RUNS {
        return Err(StatusCode::BAD_REQUEST);
    }
    let state = match r.state {
        UpdateState::Running => "running",
        UpdateState::Completed => "completed",
        UpdateState::Review => "review",
        UpdateState::Requeue => "queued",
    };
    let login_enabled = app.ephemeral.is_enabled();
    let reason = (state == "review").then(|| {
        let cleaned = sanitize_text(r.reason.as_deref().unwrap_or("member_review"), 120);
        if cleaned.is_empty() {
            "unknown_error".to_string()
        } else {
            cleaned
        }
    });
    let phase = sanitize_phase(r.phase.as_deref());
    let lease_str = r.lease.to_string();

    // Inspect active owned order type so monthly_loop daily runs transition atomically with their parent.
    let active = app
        .db
        .query_opt(
            "SELECT service_type, runs, done
             FROM fgo_srv_orders
             WHERE id = $1
               AND assigned_member_id = $2
               AND lease = $3
               AND state = 'running'
               AND expires_at > clock_timestamp()",
            &[&r.id, &member.id, &lease_str],
        )
        .await
        .map_err(db_error)?
        .ok_or(StatusCode::CONFLICT)?;
    let is_monthly = active.get::<_, &str>(0) == "monthly_loop";

    if is_monthly {
        let runs: i32 = active.get(1);
        let cur_done: i32 = active.get(2);
        let next_done = r.done as i32;
        let run_date_filter = r
            .run_date
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match r.state {
            UpdateState::Running => {
                if next_done != cur_done {
                    return Err(StatusCode::CONFLICT);
                }
                let n = app
                    .db
                    .execute(
                        "UPDATE fgo_srv_orders
                         SET expires_at = clock_timestamp() + interval '90 seconds',
                             ap_committed = ap_committed OR COALESCE($4, false),
                             phase = CASE
                                 WHEN ap_committed THEN phase
                                 ELSE COALESCE($5, phase)
                             END
                         WHERE id = $1 AND assigned_member_id = $2 AND lease = $3 AND state = 'running'",
                        &[&r.id, &member.id, &lease_str, &r.ap_committed, &phase],
                    )
                    .await
                    .map_err(db_error)?;
                if n != 1 {
                    return Err(StatusCode::CONFLICT);
                }
                app.db
                    .execute(
                        "UPDATE fgo_monthly_runs
                         SET expires_at = clock_timestamp() + interval '90 seconds',
                             ap_committed = ap_committed OR COALESCE($4, false),
                             phase = CASE
                                 WHEN ap_committed THEN phase
                                 ELSE COALESCE($5, phase)
                             END
                         WHERE order_id = $1 AND assigned_member_id = $2 AND lease = $3 AND state = 'running'
                           AND ($6::text IS NULL OR run_date::text = $6)",
                        &[&r.id, &member.id, &lease_str, &r.ap_committed, &phase, &run_date_filter],
                    )
                    .await
                    .map_err(db_error)?;
            }
            UpdateState::Review => {
                if next_done != cur_done {
                    return Err(StatusCode::CONFLICT);
                }
                let n = app
                    .db
                    .execute(
                        "UPDATE fgo_srv_orders
                         SET state = 'review',
                             lease = NULL,
                             expires_at = NULL,
                             review_reason = $4,
                             phase = COALESCE($5, phase),
                             ap_committed = ap_committed OR COALESCE($6, false)
                         WHERE id = $1 AND assigned_member_id = $2 AND lease = $3 AND state = 'running'",
                        &[&r.id, &member.id, &lease_str, &reason, &phase, &r.ap_committed],
                    )
                    .await
                    .map_err(db_error)?;
                if n != 1 {
                    return Err(StatusCode::CONFLICT);
                }
                app.db
                    .execute(
                        "UPDATE fgo_monthly_runs
                         SET state = 'review',
                             lease = NULL,
                             expires_at = NULL,
                             review_reason = $4,
                             phase = COALESCE($5, phase),
                             ap_committed = ap_committed OR COALESCE($6, false)
                         WHERE order_id = $1 AND assigned_member_id = $2 AND lease = $3 AND state = 'running'
                           AND ($7::text IS NULL OR run_date::text = $7)",
                        &[&r.id, &member.id, &lease_str, &reason, &phase, &r.ap_committed, &run_date_filter],
                    )
                    .await
                    .map_err(db_error)?;
            }
            UpdateState::Completed => {
                if next_done != cur_done + 1 || next_done > runs {
                    return Err(StatusCode::CONFLICT);
                }
                let run_n = app
                    .db
                    .execute(
                        "UPDATE fgo_monthly_runs
                         SET state = 'completed',
                             lease = NULL,
                             expires_at = NULL,
                             phase = 'completed',
                             ap_committed = false,
                             review_reason = NULL,
                             completed_at = clock_timestamp()
                         WHERE order_id = $1 AND assigned_member_id = $2 AND lease = $3 AND state = 'running'
                           AND ($4::text IS NULL OR run_date::text = $4)",
                        &[&r.id, &member.id, &lease_str, &run_date_filter],
                    )
                    .await
                    .map_err(db_error)?;
                if run_n != 1 {
                    return Err(StatusCode::CONFLICT);
                }
                let finished = next_done >= runs;
                let parent_state = if finished { "completed" } else { "queued" };
                let parent_phase = if finished { "completed" } else { "queued" };
                let n = app
                    .db
                    .execute(
                        "UPDATE fgo_srv_orders
                         SET state = $4,
                             done = $5,
                             assigned_member_id = NULL,
                             instance = NULL,
                             lease = NULL,
                             expires_at = NULL,
                             review_reason = NULL,
                             ap_committed = false,
                             auto_requeue_count = 0,
                             phase = $6
                         WHERE id = $1 AND assigned_member_id = $2 AND lease = $3 AND state = 'running'",
                        &[&r.id, &member.id, &lease_str, &parent_state, &next_done, &parent_phase],
                    )
                    .await
                    .map_err(db_error)?;
                if n != 1 {
                    return Err(StatusCode::CONFLICT);
                }
            }
            UpdateState::Requeue => {
                if next_done != cur_done || cur_done >= runs {
                    return Err(StatusCode::CONFLICT);
                }
                let run_n = app
                    .db
                    .execute(
                        "UPDATE fgo_monthly_runs r
                         SET state = 'queued',
                             assigned_member_id = NULL,
                             instance = NULL,
                             lease = NULL,
                             expires_at = NULL,
                             phase = 'queued',
                             review_reason = NULL,
                             ap_committed = false,
                             queued_at = clock_timestamp()
                         FROM fgo_srv_orders o
                         WHERE r.order_id = $1
                           AND o.id = r.order_id
                           AND r.assigned_member_id = $2
                           AND r.lease = $3
                           AND r.state = 'running'
                           AND o.auto_requeue_count < 3
                           AND o.done < o.runs
                           AND (o.login_enc IS NOT NULL) = $4
                           AND ($5::text IS NULL OR r.run_date::text = $5)",
                        &[&r.id, &member.id, &lease_str, &login_enabled, &run_date_filter],
                    )
                    .await
                    .map_err(db_error)?;
                if run_n != 1 {
                    return Err(StatusCode::CONFLICT);
                }
                let n = app
                    .db
                    .execute(
                        "UPDATE fgo_srv_orders
                         SET state = 'queued',
                             assigned_member_id = NULL,
                             instance = NULL,
                             lease = NULL,
                             expires_at = NULL,
                             phase = 'queued',
                             review_reason = NULL,
                             ap_committed = false,
                             auto_requeue_count = auto_requeue_count + 1,
                             queued_at = clock_timestamp()
                         WHERE id = $1
                           AND assigned_member_id = $2
                           AND lease = $3
                           AND state = 'running'
                           AND auto_requeue_count < 3
                           AND done < runs
                           AND (login_enc IS NOT NULL) = $4",
                        &[&r.id, &member.id, &lease_str, &login_enabled],
                    )
                    .await
                    .map_err(db_error)?;
                if n != 1 {
                    return Err(StatusCode::CONFLICT);
                }
            }
        }
    } else if r.state == UpdateState::Requeue {
        let n = app
            .db
            .execute(
                "UPDATE fgo_srv_orders
                 SET state = 'queued',
                     assigned_member_id = NULL,
                     instance = NULL,
                     lease = NULL,
                     expires_at = NULL,
                     phase = 'queued',
                     review_reason = NULL,
                     ap_committed = false,
                     auto_requeue_count = auto_requeue_count + 1,
                     queued_at = clock_timestamp()
                 WHERE id = $1
                   AND assigned_member_id = $2
                   AND lease = $3
                   AND state = 'running'
                   AND expires_at > clock_timestamp()
                   AND auto_requeue_count < 3
                   AND done < runs
                   AND $4 = done
                   AND (login_enc IS NOT NULL) = $5",
                &[&r.id, &member.id, &lease_str, &(r.done as i32), &login_enabled],
            )
            .await
            .map_err(db_error)?;
        if n != 1 {
            return Err(StatusCode::CONFLICT);
        }
    } else {
        // Strictly scoped to `assigned_member_id = member.id` and active lease.
        let n = app
            .db
            .execute(
                "UPDATE fgo_srv_orders
                 SET state = $4,
                     done = $5,
                     lease = CASE WHEN $4 = 'running' THEN lease END,
                     expires_at = CASE WHEN $4 = 'running' THEN clock_timestamp() + interval '90 seconds' END,
                     review_reason = CASE WHEN $4 = 'review' THEN $6 ELSE NULL END,
                     ap_committed = CASE
                         WHEN $4 = 'completed' THEN false
                         WHEN $5 > done THEN false
                         ELSE ap_committed OR COALESCE($8, false)
                     END,
                     auto_requeue_count = CASE
                         WHEN $4 = 'completed' OR $5 > done THEN 0
                         ELSE auto_requeue_count
                     END,
                     phase = CASE
                         WHEN $4 = 'completed' THEN 'completed'
                         WHEN $5 > done THEN 'navigate'
                         WHEN ap_committed AND NOT ($5 > done) THEN phase
                         ELSE COALESCE($7, phase)
                     END
                 WHERE id = $1
                   AND assigned_member_id = $2
                   AND lease = $3
                   AND state = 'running'
                   AND expires_at > clock_timestamp()
                   AND $5 BETWEEN done AND LEAST(done + 1, runs)
                   AND ($4 <> 'completed' OR $5 = runs)",
                &[
                    &r.id,
                    &member.id,
                    &lease_str,
                    &state,
                    &(r.done as i32),
                    &reason,
                    &phase,
                    &r.ap_committed,
                ],
            )
            .await
            .map_err(db_error)?;
        if n != 1 {
            return Err(StatusCode::CONFLICT);
        }
    }

    if r.state != UpdateState::Running {
        app.ephemeral
            .event(&r.id, &lease_str, MemberLoginEvent::Failed);
    }
    app.db
        .execute(
            "UPDATE fgo_members SET last_heartbeat = clock_timestamp() WHERE id = $1",
            &[&member.id],
        )
        .await
        .map_err(db_error)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoginInputReq {
    id: String,
    lease: Uuid,
}

fn private_json(buf: zeroize::Zeroizing<Vec<u8>>) -> axum::response::Response {
    (
        [
            ("cache-control", "no-store"),
            ("content-type", "application/json"),
        ],
        axum::body::Bytes::from_owner(buf),
    )
        .into_response()
}

pub async fn login_input(
    State(app): State<Shared>,
    Extension(member): Extension<MemberPrincipal>,
    Json(req): Json<LoginInputReq>,
) -> Api<axum::response::Response> {
    if !app.ephemeral.is_enabled() {
        return Err(StatusCode::NOT_FOUND);
    }
    // Atomically spend this lease before decryption. A lost reply requires a new lease.
    let row = app
        .db
        .query_opt(
            "UPDATE fgo_srv_orders SET login_taken = true
         WHERE id = $1 AND assigned_member_id = $2 AND lease = $3
           AND state = 'running' AND phase = 'login' AND expires_at > clock_timestamp()
           AND NOT login_taken AND login_enc IS NOT NULL AND login_mode IS NOT NULL
         RETURNING login_mode, login_enc",
            &[&req.id, &member.id, &req.lease.to_string()],
        )
        .await
        .map_err(db_error)?
        .ok_or(StatusCode::CONFLICT)?;
    let plain = app
        .cipher
        .open_login(&req.id, row.get(0), row.get(1))
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(private_json(plain))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoginEventReq {
    id: String,
    lease: Uuid,
    event: MemberLoginEvent,
}

pub async fn login_event(
    State(app): State<Shared>,
    Extension(member): Extension<MemberPrincipal>,
    Json(req): Json<LoginEventReq>,
) -> Api<axum::response::Response> {
    if !app.ephemeral.is_enabled() {
        return Err(StatusCode::NOT_FOUND);
    }
    let active = app
        .db
        .query_opt(
            "SELECT login_mode, login_taken FROM fgo_srv_orders
             WHERE id = $1
               AND assigned_member_id = $2
               AND lease = $3
               AND state = 'running' AND phase = 'login' AND login_enc IS NOT NULL
               AND expires_at > clock_timestamp()",
            &[&req.id, &member.id, &req.lease.to_string()],
        )
        .await
        .map_err(db_error)?;
    let row = active.ok_or(StatusCode::CONFLICT)?;
    if matches!(
        req.event,
        MemberLoginEvent::PollSms | MemberLoginEvent::WaitingSms
    ) && (row.get::<_, &str>(0) != "sms" || !row.get::<_, bool>(1))
    {
        return Err(StatusCode::CONFLICT);
    }
    let code = app
        .ephemeral
        .event(&req.id, &req.lease.to_string(), req.event);
    if req.event == MemberLoginEvent::PollSms {
        #[derive(serde::Serialize)]
        struct Reply<'a> {
            sms_code: Option<&'a str>,
        }
        let reply = Reply {
            sms_code: code.as_ref().map(|s| s.as_str()),
        };
        let body = serde_json::to_vec(&reply).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        return Ok(private_json(zeroize::Zeroizing::new(body)));
    }
    Ok(Json(json!({ "ok": true })).into_response())
}
