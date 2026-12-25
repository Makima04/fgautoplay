//! Pure headless multi-member dispatch server (zero device/vision/GUI dependencies).

mod admin;
mod auth;
mod crypto;
mod ephemeral;
mod member;
mod public;
mod service;

use std::{
    env,
    io::{self, Read},
    net::SocketAddr,
    sync::Arc,
    time::Duration,
};

use axum::{
    extract::DefaultBodyLimit,
    http::StatusCode,
    middleware,
    routing::{get, post},
    Router,
};
use tokio_postgres::{Client, NoTls};
use uuid::Uuid;

use crate::{auth::LoginThrottle, crypto::CodeCipher, ephemeral::EphemeralStore};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
type Api<T> = std::result::Result<T, StatusCode>;
type Shared = Arc<App>;

struct App {
    db: Client,
    cipher: CodeCipher,
    throttle: LoginThrottle,
    ephemeral: EphemeralStore,
}

fn required(key: &str) -> Result<String> {
    let s = env::var(key).unwrap_or_default();
    if s.trim().is_empty() {
        return Err(format!("Missing {key}").into());
    }
    Ok(s)
}

fn db_error(err: tokio_postgres::Error) -> StatusCode {
    eprintln!("Database error: {err}");
    StatusCode::SERVICE_UNAVAILABLE
}

pub fn sanitize_text(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .chars()
        .take(max_chars)
        .collect()
}

pub fn sanitize_phase(raw: Option<&str>) -> Option<&'static str> {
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

async fn connect_and_migrate() -> Result<Client> {
    let dsn = required("FGO_DATABASE_URL")?;
    let (db, connection) = tokio_postgres::connect(&dsn, NoTls).await?;
    tokio::spawn(async move {
        if let Err(err) = connection.await {
            eprintln!("Database connection stopped: {err}");
        }
    });
    db.batch_execute(include_str!("schema.sql")).await?;
    Ok(db)
}

pub fn parse_json_or_empty(raw: &str) -> serde_json::Value {
    serde_json::from_str(raw).unwrap_or_else(|_| serde_json::json!({}))
}

/// Enqueues today's daily run for a specific active `monthly_loop` order (idempotent per server day).
pub async fn enqueue_monthly_run_for_order(
    db: &Client,
    order_id: &str,
) -> std::result::Result<(), tokio_postgres::Error> {
    let row = db
        .query_opt(
            "SELECT
                o.service_config::text,
                LEAST(23, GREATEST(0, COALESCE((o.service_config->>'reset_hour')::int, 4))) AS reset_hour,
                (clock_timestamp() AT TIME ZONE 'Asia/Shanghai'
                    - make_interval(hours => LEAST(23, GREATEST(0, COALESCE((o.service_config->>'reset_hour')::int, 4))))
                )::date::text AS run_date
             FROM fgo_srv_orders o
             WHERE o.id = $1
               AND o.service_type = 'monthly_loop'
               AND o.state = 'queued'
               AND o.paused = false
               AND o.done < o.runs
               AND NOT EXISTS (
                   SELECT 1 FROM fgo_monthly_runs r
                   WHERE r.order_id = o.id
                     AND r.state IN ('queued', 'running', 'review')
               )",
            &[&order_id],
        )
        .await?;
    let Some(row) = row else {
        return Ok(());
    };
    let cfg_text: String = row.get(0);
    let reset_hour: i32 = row.get(1);
    let run_date: String = row.get(2);
    let run_id = Uuid::new_v4().to_string();
    db.execute(
        "INSERT INTO fgo_monthly_runs(id, order_id, run_date, state, snapshot_config, phase)
         VALUES ($1, $2, $3::text::date, 'queued', $4::text::jsonb, 'queued')
         ON CONFLICT (order_id, run_date) DO NOTHING",
        &[&run_id, &order_id, &run_date, &cfg_text],
    )
    .await?;
    db.execute(
        "UPDATE fgo_srv_orders
         SET next_run_at = (($2::text::date + 1)::timestamp + make_interval(hours => $3)) AT TIME ZONE 'Asia/Shanghai'
         WHERE id = $1",
        &[&order_id, &run_date, &reset_hour],
    )
    .await?;
    Ok(())
}

/// Scans all due non-paused `monthly_loop` orders and spawns at most one run per Asia/Shanghai reset day.
pub async fn ensure_due_monthly_runs(
    db: &Client,
) -> std::result::Result<(), tokio_postgres::Error> {
    let rows = db
        .query(
            "SELECT
                o.id,
                o.service_config::text,
                LEAST(23, GREATEST(0, COALESCE((o.service_config->>'reset_hour')::int, 4))) AS reset_hour,
                (clock_timestamp() AT TIME ZONE 'Asia/Shanghai'
                    - make_interval(hours => LEAST(23, GREATEST(0, COALESCE((o.service_config->>'reset_hour')::int, 4))))
                )::date::text AS run_date
             FROM fgo_srv_orders o
             WHERE o.service_type = 'monthly_loop'
               AND o.state = 'queued'
               AND o.paused = false
               AND o.done < o.runs
               AND (o.next_run_at IS NULL OR o.next_run_at <= clock_timestamp())
               AND NOT EXISTS (
                   SELECT 1 FROM fgo_monthly_runs r
                   WHERE r.order_id = o.id
                     AND r.state IN ('queued', 'running', 'review')
               )",
            &[],
        )
        .await?;
    for row in rows {
        let order_id: String = row.get(0);
        let cfg_text: String = row.get(1);
        let reset_hour: i32 = row.get(2);
        let run_date: String = row.get(3);
        let run_id = Uuid::new_v4().to_string();
        db.execute(
            "INSERT INTO fgo_monthly_runs(id, order_id, run_date, state, snapshot_config, phase)
             VALUES ($1, $2, $3::text::date, 'queued', $4::text::jsonb, 'queued')
             ON CONFLICT (order_id, run_date) DO NOTHING",
            &[&run_id, &order_id, &run_date, &cfg_text],
        )
        .await?;
        db.execute(
            "UPDATE fgo_srv_orders
             SET next_run_at = (($2::text::date + 1)::timestamp + make_interval(hours => $3)) AT TIME ZONE 'Asia/Shanghai'
             WHERE id = $1",
            &[&order_id, &run_date, &reset_hour],
        )
        .await?;
    }
    Ok(())
}

pub async fn reap_expired_leases(
    db: &Client,
    login_enabled: bool,
) -> std::result::Result<usize, tokio_postgres::Error> {
    // Auto-resume: expired unfinished leases with valid login binding return to the queue
    // automatically up to 3 consecutive times without advancing `done`.
    db.execute(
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
         WHERE r.order_id = o.id
           AND r.state = 'running'
           AND r.expires_at <= clock_timestamp()
           AND o.auto_requeue_count < 3
           AND o.done < o.runs
           AND (o.login_enc IS NOT NULL) = $1",
        &[&login_enabled],
    )
    .await?;
    let requeued = db
        .query(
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
             WHERE state = 'running'
               AND expires_at <= clock_timestamp()
               AND auto_requeue_count < 3
               AND done < runs
               AND (login_enc IS NOT NULL) = $1
             RETURNING id",
            &[&login_enabled],
        )
        .await?;
    for row in &requeued {
        eprintln!(
            "Lease expired for unfinished order; auto-requeued {}",
            row.get::<_, String>(0)
        );
    }
    // Potentially AP-committed or credential-missing expired leases stay in manual review.
    for row in db
        .query(
            "UPDATE fgo_srv_orders
             SET state = 'review', lease = NULL, expires_at = NULL,
                 review_reason = COALESCE(review_reason, 'lease_expired')
             WHERE state = 'running' AND expires_at <= clock_timestamp()
             RETURNING id",
            &[],
        )
        .await?
    {
        eprintln!("Lease expired. Review order {}", row.get::<_, String>(0));
    }
    db.execute(
        "UPDATE fgo_monthly_runs
         SET state = 'review', lease = NULL, expires_at = NULL,
             review_reason = COALESCE(review_reason, 'lease_expired')
         WHERE state = 'running' AND expires_at <= clock_timestamp()",
        &[],
    )
    .await?;
    Ok(requeued.len())
}

async fn expire_and_prune(
    db: &Client,
    login_enabled: bool,
) -> std::result::Result<(), tokio_postgres::Error> {
    db.execute(
        "UPDATE fgo_srv_orders SET login_enc = NULL, login_mode = NULL, login_pending_until = NULL
                WHERE state = 'unused' AND login_pending_until <= clock_timestamp()",
        &[],
    )
    .await?;
    reap_expired_leases(db, login_enabled).await?;
    ensure_due_monthly_runs(db).await?;
    db.execute(
        "DELETE FROM fgo_admin_sessions WHERE expires_at <= clock_timestamp()",
        &[],
    )
    .await?;
    Ok(())
}

async fn init_admin(username: &str) -> Result<()> {
    let clean = username.trim();
    if clean.is_empty() || clean.len() > 64 || clean.chars().any(char::is_control) {
        return Err("Invalid admin username".into());
    }
    let password = match env::var("FGO_ADMIN_PASSWORD") {
        Ok(pw) if !pw.is_empty() => pw,
        _ => {
            let mut buf = String::new();
            io::stdin().read_to_string(&mut buf)?;
            buf.trim_end_matches(['\r', '\n']).to_string()
        }
    };
    let hash = crypto::hash_password(&password)?;
    let db = connect_and_migrate().await?;
    db.execute(
        "INSERT INTO fgo_admins(id, username, password_hash, must_change_password)
         VALUES ($1, $2, $3, false)
         ON CONFLICT (username) DO UPDATE
         SET password_hash = EXCLUDED.password_hash,
             must_change_password = false",
        &[&Uuid::new_v4().to_string(), &clean, &hash],
    )
    .await?;
    println!("Admin account '{clean}' initialized.");
    Ok(())
}

async fn ensure_default_local_admin(db: &Client, bind: SocketAddr) -> Result<()> {
    let count: i64 = db
        .query_one("SELECT count(*) FROM fgo_admins", &[])
        .await?
        .get(0);
    if count > 0 {
        return Ok(());
    }
    if !bind.ip().is_loopback() {
        return Err(
            "No admin account found. Refusing to seed default credentials on non-loopback bind; run 'fgo-server init-admin <username>' first."
                .into(),
        );
    }
    let hash = crypto::hash_bootstrap_password("admin")?;
    db.execute(
        "INSERT INTO fgo_admins(id, username, password_hash, must_change_password)
         VALUES ($1, 'admin', $2, true)
         ON CONFLICT (username) DO NOTHING",
        &[&Uuid::new_v4().to_string(), &hash],
    )
    .await?;
    eprintln!(
        "Seeded default local admin account 'admin' / 'admin'. Log in and change username & password right away."
    );
    Ok(())
}

/// Returns unfinished `review` orders (except hard credential/verification/AP-empty/unsupported
/// errors) back to `queued` with a fresh retry counter so server or member restarts resume cleanly
/// without manual clicks. Pass `member_id = None` on server startup or `Some(id)` when a member
/// client reconnects after a fix/restart.
pub async fn requeue_recoverable_review_orders(
    db: &Client,
    login_enabled: bool,
    member_id: Option<&str>,
) -> std::result::Result<Vec<String>, tokio_postgres::Error> {
    db.execute(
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
         WHERE r.order_id = o.id
           AND r.state = 'review'
           AND o.done < o.runs
           AND (o.login_enc IS NOT NULL) = $1
           AND ($2::text IS NULL OR r.assigned_member_id = $2 OR o.assigned_member_id = $2)
           AND LOWER(COALESCE(r.review_reason, '')) NOT LIKE '%bilibili_login_rejected%'
           AND LOWER(COALESCE(r.review_reason, '')) NOT LIKE '%ap_empty%'
           AND LOWER(COALESCE(r.review_reason, '')) NOT LIKE '%captcha%'
           AND LOWER(COALESCE(r.review_reason, '')) NOT LIKE '%sms_code_wait_timeout%'
           AND LOWER(COALESCE(r.review_reason, '')) NOT LIKE '%login verification needed%'
           AND LOWER(COALESCE(r.review_reason, '')) NOT LIKE '%phase2_pending%'
           AND LOWER(COALESCE(r.review_reason, '')) NOT LIKE '%unsupported service_type%'
           AND LOWER(COALESCE(r.review_reason, '')) NOT LIKE '%grand_duel_vii_cleared_before_target_runs%'
           AND COALESCE(r.review_reason, '') NOT LIKE '%安全验证%'
           AND COALESCE(r.review_reason, '') NOT LIKE '%缺少订单登录凭据%'",
        &[&login_enabled, &member_id],
    )
    .await?;
    let rows = db
        .query(
            "UPDATE fgo_srv_orders
             SET state = 'queued',
                 assigned_member_id = NULL,
                 instance = NULL,
                 lease = NULL,
                 expires_at = NULL,
                 phase = 'queued',
                 review_reason = NULL,
                 ap_committed = false,
                 done = CASE WHEN service_type = 'main_story' THEN 0 ELSE done END,
                 auto_requeue_count = 0,
                 queued_at = clock_timestamp()
             WHERE state = 'review'
               AND (done < runs OR service_type = 'main_story')
               AND (login_enc IS NOT NULL) = $1
               AND ($2::text IS NULL OR assigned_member_id = $2)
               AND LOWER(COALESCE(review_reason, '')) NOT LIKE '%bilibili_login_rejected%'
               AND LOWER(COALESCE(review_reason, '')) NOT LIKE '%ap_empty%'
               AND LOWER(COALESCE(review_reason, '')) NOT LIKE '%captcha%'
               AND LOWER(COALESCE(review_reason, '')) NOT LIKE '%sms_code_wait_timeout%'
               AND LOWER(COALESCE(review_reason, '')) NOT LIKE '%login verification needed%'
               AND LOWER(COALESCE(review_reason, '')) NOT LIKE '%phase2_pending%'
               AND LOWER(COALESCE(review_reason, '')) NOT LIKE '%unsupported service_type%'
               AND LOWER(COALESCE(review_reason, '')) NOT LIKE '%grand_duel_vii_cleared_before_target_runs%'
               AND COALESCE(review_reason, '') NOT LIKE '%安全验证%'
               AND COALESCE(review_reason, '') NOT LIKE '%缺少订单登录凭据%'
             RETURNING id",
            &[&login_enabled, &member_id],
        )
        .await?;
    let ids: Vec<String> = rows.into_iter().map(|r| r.get::<_, String>(0)).collect();
    let scope = match member_id {
        Some(m) => format!("Member {m} reconnect"),
        None => "Startup".to_string(),
    };
    for id in &ids {
        eprintln!("{scope} auto-requeued unfinished review order {id}");
    }
    Ok(ids)
}

async fn serve() -> Result<()> {
    let cipher = CodeCipher::from_b64(&zeroize::Zeroizing::new(required("FGO_CODE_KEY")?))?;
    let bind: SocketAddr = env::var("FGO_BIND")
        .unwrap_or_else(|_| "127.0.0.1:8732".into())
        .parse()?;
    let allow_ephemeral = ephemeral::allow_from_env(bind)?;
    let db = connect_and_migrate().await?;
    ensure_default_local_admin(&db, bind).await?;
    expire_and_prune(&db, allow_ephemeral).await?;
    requeue_recoverable_review_orders(&db, allow_ephemeral, None).await?;

    let app = Arc::new(App {
        db,
        cipher,
        throttle: LoginThrottle::default(),
        ephemeral: EphemeralStore::new(allow_ephemeral),
    });
    let reaper_app = Arc::clone(&app);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(15));
        loop {
            tick.tick().await;
            let _ = expire_and_prune(&reaper_app.db, reaper_app.ephemeral.is_enabled()).await;
            reaper_app.ephemeral.prune();
        }
    });

    let admin_protected = Router::new()
        .route("/api/admin/logout", post(admin::logout))
        .route("/api/admin/account", post(admin::update_account))
        .route("/api/admin/overview", get(admin::overview))
        .route("/api/admin/issue", post(admin::issue))
        .route("/api/admin/order-config", post(admin::update_order_config))
        .route("/api/admin/members", post(admin::manage_member))
        .route("/api/admin/release", post(admin::release))
        .route("/api/admin/delete", post(admin::delete_order))
        .route_layer(middleware::from_fn_with_state(
            Arc::clone(&app),
            auth::require_admin,
        ));

    let member_protected = Router::new()
        .route("/api/member/me", get(member::me))
        .route("/api/member/heartbeat", post(member::heartbeat))
        .route("/api/member/claim", post(member::claim))
        .route("/api/member/report", post(member::report))
        .route("/api/member/login-input", post(member::login_input))
        .route("/api/member/login-event", post(member::login_event))
        .route_layer(middleware::from_fn_with_state(
            Arc::clone(&app),
            auth::require_member,
        ));

    let router = Router::new()
        .route("/", get(public::page))
        .route("/admin", get(admin::page))
        .route("/member", get(member::page))
        .route("/api/info", get(public::info))
        .route("/api/order", post(public::order))
        .route("/api/order/login", post(public::submit_login))
        .route("/api/order/sms-code", post(public::submit_sms_code))
        .route("/api/admin/login", post(admin::login))
        .route("/api/member/session", post(member::create_session))
        .route("/api/member/logout", post(member::clear_session))
        .merge(admin_protected)
        .merge(member_protected)
        .layer(DefaultBodyLimit::max(16384))
        .with_state(app);

    let listener = tokio::net::TcpListener::bind(bind).await?;
    println!("fgo-server listening on http://{bind}");
    if allow_ephemeral {
        println!("  ephemeral-login: ENABLED (loopback, encrypted order credentials)");
    }
    println!("  redeem: http://{bind}/");
    println!("  admin:  http://{bind}/admin");
    println!("  member: http://{bind}/member");
    axum::serve(listener, router).await?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["gen-key"] => {
            println!("{}", crypto::generate_code_key_b64()?);
            Ok(())
        }
        ["init-admin", username] => init_admin(username).await,
        ["serve"] => serve().await,
        _ => Err("Usage: fgo-server gen-key | init-admin <username> | serve".into()),
    }
}
