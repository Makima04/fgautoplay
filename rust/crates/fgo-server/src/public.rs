//! Unauthenticated redemption & progress lookup routes (no login required).

use axum::{
    extract::State,
    http::StatusCode,
    response::{Html, IntoResponse},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    crypto, db_error, enqueue_monthly_run_for_order,
    ephemeral::SubmitLoginInput,
    parse_json_or_empty,
    service::{format_summary, ServiceType},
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
        Html(include_str!("index.html")),
    )
}

pub async fn info(State(app): State<Shared>) -> Api<Json<Value>> {
    let row = app
        .db
        .query_one(
            "SELECT
                count(*) FILTER (WHERE m.status = 'enabled' AND m.last_heartbeat > clock_timestamp() - interval '30 seconds')::bigint,
                count(*) FILTER (
                    WHERE m.status = 'enabled'
                      AND m.last_heartbeat > clock_timestamp() - interval '30 seconds'
                      AND m.idle_slots > 0
                      AND m.active_count < m.max_concurrency
                      AND (
                        SELECT count(*) FROM fgo_srv_orders active
                        WHERE active.assigned_member_id = m.id
                          AND active.state IN ('running', 'review')
                      ) < m.max_concurrency
                )::bigint
             FROM fgo_members m",
            &[],
        )
        .await
        .map_err(db_error)?;
    Ok(Json(json!({
        "service": "fgo-server",
        "mode": "multi-member",
        "online_members": row.get::<_, i64>(0),
        "idle_members": row.get::<_, i64>(1),
        "ephemeral_login": app.ephemeral.is_enabled(),
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ticket {
    code: Uuid,
    /// Deprecated client-side run selection; rejected so service terms remain bound to the voucher.
    #[serde(default)]
    runs: Option<u32>,
    /// Set `confirm: true` to redeem an unused code with its admin-bound service package.
    #[serde(default)]
    confirm: Option<bool>,
}

pub async fn order(State(app): State<Shared>, Json(ticket): Json<Ticket>) -> Api<Json<Value>> {
    if ticket.runs.is_some() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let digest = crypto::sha256_bytes(ticket.code.as_bytes());
    if ticket.confirm == Some(true) {
        // Idempotent redemption: only transitions `unused -> queued` once; retries return current row.
        let redeemed = app
            .db
            .query_opt(
                "UPDATE fgo_srv_orders
                 SET state = 'queued', phase = 'queued', queued_at = clock_timestamp()
                 WHERE code_hash = $1 AND state = 'unused'
                   AND ((NOT $2 AND login_enc IS NULL) OR ($2 AND login_enc IS NOT NULL AND login_pending_until > clock_timestamp()))
                 RETURNING id, service_type",
                &[&digest, &app.ephemeral.is_enabled()],
            )
            .await
            .map_err(db_error)?;
        if let Some(r) = redeemed {
            if r.get::<_, &str>(1) == "monthly_loop" {
                let id: String = r.get(0);
                enqueue_monthly_run_for_order(&app.db, &id)
                    .await
                    .map_err(db_error)?;
            }
        }
    }
    let row = app
        .db
        .query_opt(
            "SELECT
                o.id, o.state, o.runs, o.done, o.note, o.quest,
                o.service_type, o.service_config::text, o.paused,
                EXTRACT(EPOCH FROM o.next_run_at)::bigint,
                lr.run_date::text, lr.state, lr.phase, o.login_enc IS NOT NULL, o.lease,
                o.ap_committed, o.review_reason
             FROM fgo_srv_orders o
             LEFT JOIN LATERAL (
                 SELECT r.run_date, r.state, r.phase
                 FROM fgo_monthly_runs r
                 WHERE r.order_id = o.id
                 ORDER BY r.run_date DESC
                 LIMIT 1
             ) lr ON o.service_type = 'monthly_loop'
             WHERE o.code_hash = $1",
            &[&digest],
        )
        .await
        .map_err(db_error)?
        .ok_or(StatusCode::NOT_FOUND)?;
    let id: &str = row.get(0);
    let state: &str = row.get(1);
    let runs: i32 = row.get(2);
    let done: i32 = row.get(3);
    let st_raw: &str = row.get(6);
    let svc_type = ServiceType::parse(st_raw).unwrap_or(ServiceType::FreeQuest);
    let svc_cfg = parse_json_or_empty(row.get::<_, &str>(7));
    if ticket.confirm == Some(true) && state == "unused" {
        return Err(StatusCode::BAD_REQUEST);
    }
    let bound = row.get::<_, bool>(13);
    let login_state = match state {
        "running" => row
            .get::<_, Option<&str>>(14)
            .and_then(|lease| app.ephemeral.public_state(id, lease)),
        "review" | "queued" if !bound => Some("missing"),
        "review" => Some("review_bound"),
        "queued" => Some("pending"),
        _ => None,
    };
    let latest_run = row.get::<_, Option<&str>>(10).map(|run_date| {
        json!({
            "run_date": run_date,
            "state": row.get::<_, Option<&str>>(11),
            "phase": row.get::<_, Option<&str>>(12),
        })
    });
    Ok(Json(json!({
        "id": id,
        "state": state,
        "service_type": svc_type.as_str(),
        "service_label": svc_type.label(),
        "service_summary": format_summary(svc_type, &svc_cfg, runs),
        "service_config": svc_cfg,
        "paused": row.get::<_, bool>(8),
        "next_run_at": row.get::<_, Option<i64>>(9),
        "latest_run": latest_run,
        "runs": runs,
        "done": done,
        "note": row.get::<_, Option<&str>>(4),
        "quest": row.get::<_, Option<&str>>(5),
        "login_state": login_state,
        "ap_committed": row.get::<_, bool>(15),
        "review_reason": row.get::<_, Option<&str>>(16),
    })))
}

#[derive(Deserialize)]
pub struct LoginSubmitReq {
    code: Uuid,
    #[serde(default)]
    confirm: bool,
    #[serde(flatten)]
    input: SubmitLoginInput,
}

pub async fn submit_login(
    State(app): State<Shared>,
    Json(req): Json<LoginSubmitReq>,
) -> Api<Json<Value>> {
    if !app.ephemeral.is_enabled() {
        return Err(StatusCode::NOT_FOUND);
    }
    let digest = crypto::sha256_bytes(req.code.as_bytes());
    let row = app
        .db
        .query_opt(
            "SELECT id FROM fgo_srv_orders WHERE code_hash = $1",
            &[&digest],
        )
        .await
        .map_err(db_error)?
        .ok_or(StatusCode::NOT_FOUND)?;
    let order_id: String = row.get(0);
    let mode = req.input.mode()?;
    let encrypted = app
        .cipher
        .seal_login(&order_id, mode, &req.input)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let confirm = req.confirm;
    drop(req);
    // New clients bind and redeem in one write, avoiding a swap between submit and confirm.
    if confirm {
        let row = app
            .db
            .query_opt(
                "UPDATE fgo_srv_orders SET login_enc = $2, login_mode = $3, state = 'queued',
                phase = 'queued', queued_at = clock_timestamp()
             WHERE id = $1 AND state = 'unused' RETURNING service_type",
                &[&order_id, &encrypted, &mode],
            )
            .await
            .map_err(db_error)?
            .ok_or(StatusCode::CONFLICT)?;
        if row.get::<_, &str>(0) == "monthly_loop" {
            enqueue_monthly_run_for_order(&app.db, &order_id)
                .await
                .map_err(db_error)?;
        }
        return Ok(Json(json!({"ok": true, "login_state": "pending"})));
    }
    // Existing orders only accept a missing binding. Never change the account on retry.
    let changed = app.db.execute(
        "UPDATE fgo_srv_orders SET login_enc = $2, login_mode = $3,
            login_pending_until = CASE WHEN state = 'unused' THEN clock_timestamp() + interval '3 minutes' END
         WHERE id = $1 AND ((state = 'unused' AND (login_enc IS NULL OR login_pending_until <= clock_timestamp()))
                OR (state IN ('queued','review') AND login_enc IS NULL))",
        &[&order_id, &encrypted, &mode]).await.map_err(db_error)?;
    if changed != 1 {
        return Err(StatusCode::CONFLICT);
    }
    Ok(Json(json!({ "ok": true, "login_state": "pending" })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmsCodeReq {
    code: Uuid,
    sms_code: String,
}

pub async fn submit_sms_code(
    State(app): State<Shared>,
    Json(req): Json<SmsCodeReq>,
) -> Api<Json<Value>> {
    let code = zeroize::Zeroizing::new(req.sms_code);
    if !app.ephemeral.is_enabled() {
        return Err(StatusCode::NOT_FOUND);
    }
    let digest = crypto::sha256_bytes(req.code.as_bytes());
    let row = app
        .db
        .query_opt(
            "SELECT id, lease FROM fgo_srv_orders WHERE code_hash = $1 AND state = 'running'
              AND phase = 'login' AND login_taken AND login_mode = 'sms' AND expires_at > clock_timestamp()",
            &[&digest],
        )
        .await
        .map_err(db_error)?
        .ok_or(StatusCode::NOT_FOUND)?;
    let order_id: String = row.get(0);
    app.ephemeral
        .submit_sms_code(&order_id, row.get(1), code.trim())?;
    Ok(Json(json!({ "ok": true, "login_state": "sms_ready" })))
}
