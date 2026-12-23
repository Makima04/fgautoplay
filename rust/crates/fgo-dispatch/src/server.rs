mod admin;
use super::*;
use axum::{
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    response::Html,
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::RwLock;
use tokio_postgres::{error::SqlState, Client, NoTls};

struct App {
    db: Client,
    profile: RwLock<Profile>,
    contacts: Mutex<HashMap<String, Instant>>,
    auth: String,
    admin_auth: Option<String>,
}

type Shared = Arc<App>;
type Api<T> = std::result::Result<T, StatusCode>;

fn db_error(err: tokio_postgres::Error) -> StatusCode {
    eprintln!("Dispatch database error: {:?}", err.code());
    StatusCode::SERVICE_UNAVAILABLE
}

pub async fn run(addr: SocketAddrV4, profile: Profile, cmd: &str, arg: Option<&str>) -> Result<()> {
    let (db, connection) = tokio_postgres::connect(&required("FGO_DATABASE_URL")?, NoTls).await?;
    tokio::spawn(async move {
        if connection.await.is_err() {
            eprintln!("PostgreSQL disconnected. Restart dispatch service.");
        }
    });
    db.batch_execute(include_str!("schema.sql")).await?;
    if cmd == "issue" {
        let account = admin::binding(&profile, arg)?;
        let codes = admin::issue(&db, &profile, account, 1).await?;
        println!("{}", codes[0]);
        return Ok(());
    }
    if cmd == "orders" {
        for row in db
            .query(
                "SELECT id, state, COALESCE(account_alias,'-'), COALESCE(instance,'-'), done, runs
            FROM fgo_orders WHERE profile=$1 AND state <> 'unused' ORDER BY queued_at,id",
                &[&profile.key],
            )
            .await?
        {
            println!(
                "{}  {}  {}  {}  {}/{}",
                row.get::<_, String>(0),
                row.get::<_, String>(1),
                row.get::<_, String>(2),
                row.get::<_, String>(3),
                row.get::<_, i32>(4),
                row.get::<_, i32>(5)
            );
        }
        return Ok(());
    }
    if cmd == "release" {
        let id: Uuid = arg.ok_or("Missing order ID")?.parse()?;
        if !release_order(&db, &profile.key, id).await? {
            return Err("No order under review in this profile".into());
        }
        println!("Closed {id} without replay");
        return Ok(());
    }
    let worker_token = token()?;
    let admin_auth = admin::configured_auth(&worker_token)?;
    let app = Arc::new(App {
        db,
        profile: RwLock::new(profile),
        contacts: Mutex::default(),
        auth: format!("Bearer {worker_token}"),
        admin_auth,
    });
    let listener = tokio::net::TcpListener::bind(addr).await?;
    expire(&app.db).await?;
    let watchdog = app.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            if let Err(err) = expire(&watchdog.db).await {
                db_error(err);
            }
        }
    });
    println!(
        "http://{addr} ({})",
        if app.profile.read().await.is_live() {
            "live"
        } else {
            "demo"
        }
    );
    if app.admin_auth.is_some() {
        println!("管理员页面 http://{addr}/admin");
    }
    axum::serve(listener, router(app)).await?;
    Ok(())
}

fn router(app: Shared) -> Router {
    admin::routes(&app)
        .route(
            "/",
            get(|| async {
                (
                    [("cache-control", "no-store"), ("x-frame-options", "DENY")],
                    Html(include_str!("index.html")),
                )
            }),
        )
        .route("/api/info", get(info))
        .route("/api/order", post(order))
        .route("/api/claim", post(claim))
        .route("/api/report", post(report))
        .layer(DefaultBodyLimit::max(1024))
        .with_state(app)
}

async fn retry_order(
    db: &Client,
    profile_key: &str,
    id: Uuid,
    force_ap_risk: bool,
) -> std::result::Result<bool, tokio_postgres::Error> {
    let n = db
        .execute(
            "UPDATE fgo_orders
        SET state='queued',lease=NULL,expires_at=NULL,instance=NULL,
            review_reason=NULL,phase='queued',ap_committed=false,
            queued_at=clock_timestamp()
        WHERE id=$1 AND profile=$2 AND state='review' AND done < runs
            AND (NOT ap_committed OR $3)",
            &[&id.to_string(), &profile_key, &force_ap_risk],
        )
        .await?;
    Ok(n == 1)
}

async fn release_order(
    db: &Client,
    profile_key: &str,
    id: Uuid,
) -> std::result::Result<bool, tokio_postgres::Error> {
    let n = db
        .execute(
            "UPDATE fgo_orders SET state='closed'
        WHERE id=$1 AND profile=$2 AND state='review'",
            &[&id.to_string(), &profile_key],
        )
        .await?;
    Ok(n == 1)
}

async fn expire(db: &Client) -> std::result::Result<(), tokio_postgres::Error> {
    for row in db
        .query(
            "UPDATE fgo_orders SET state='review',lease=NULL,expires_at=NULL,
            review_reason=COALESCE(review_reason,'lease_expired')
        WHERE state='running' AND expires_at <= clock_timestamp() RETURNING id",
            &[],
        )
        .await?
    {
        eprintln!("Lease expired. Review order {}", row.get::<_, String>(0));
    }
    Ok(())
}

async fn info(State(app): State<Shared>) -> Json<Value> {
    let profile = app.profile.read().await;
    Json(public_info(&profile, app.admin_auth.is_some()))
}

fn public_info(profile: &Profile, admin: bool) -> Value {
    json!({"live":profile.is_live(),"admin":admin,
        "pool":profile.pool.is_some(),
        "quest":profile.pool.as_ref().map(|p| p.quest.as_str())
            .or_else(|| profile.live.as_ref().map(|c| c.quest.as_str())).unwrap_or("模拟周回")})
}

fn code_hash(code: Uuid) -> Vec<u8> {
    Sha256::digest(code.as_bytes()).to_vec()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ticket {
    code: Uuid,
    // Omitting runs is a read-only lookup, even for a freshly issued code.
    runs: Option<u32>,
}

async fn order(State(app): State<Shared>, Json(ticket): Json<Ticket>) -> Api<Json<Value>> {
    let profile = app.profile.read().await;
    let hash = code_hash(ticket.code);
    if let Some(pool) = &profile.pool {
        // A read-only preview allows the customer to check the alias before
        // spending a code. The browser cannot set or change the target.
        let row = app
            .db
            .query_opt(
                "SELECT account_alias,account_key,state FROM fgo_orders
            WHERE code_hash=$1 AND profile=$2",
                &[&hash, &profile.key],
            )
            .await
            .map_err(db_error)?
            .ok_or(StatusCode::NOT_FOUND)?;
        if row.get::<_, &str>(2) == "unused" {
            let alias = row.get::<_, &str>(0);
            let account = pool.account(alias).map_err(|_| StatusCode::CONFLICT)?;
            if account.key() != row.get::<_, &str>(1) {
                return Err(StatusCode::CONFLICT);
            }
            if ticket.runs.is_none() {
                return Ok(Json(json!({"state":"unused","account":alias})));
            }
        }
    }
    if let Some(runs) = ticket.runs {
        if !(1..=3).contains(&runs) {
            return Err(StatusCode::BAD_REQUEST);
        }
        app.db
            .execute(
                "UPDATE fgo_orders SET state='queued',runs=$3,queued_at=clock_timestamp()
            WHERE code_hash=$1 AND profile=$2 AND state='unused'",
                &[&hash, &profile.key, &(runs as i32)],
            )
            .await
            .map_err(db_error)?;
    }
    let row = app
        .db
        .query_opt(
            "SELECT id,state,runs,done,account_alias FROM fgo_orders
        WHERE code_hash=$1 AND profile=$2 AND state <> 'unused'",
            &[&hash, &profile.key],
        )
        .await
        .map_err(db_error)?
        .ok_or(StatusCode::NOT_FOUND)?;
    Ok(Json(json!({
        "id":row.get::<_,String>(0),"state":row.get::<_,String>(1),
        "runs":row.get::<_,i32>(2),"done":row.get::<_,i32>(3),"account":row.get::<_,Option<String>>(4)
    })))
}

fn authorize<'a>(app: &App, profile: &Profile, headers: &'a HeaderMap) -> Api<Option<&'a str>> {
    if headers.get("authorization").map(|h| h.as_bytes()) != Some(app.auth.as_bytes())
        || headers.get("x-fgo-profile").map(|h| h.as_bytes()) != Some(profile.key.as_bytes())
    {
        return Err(StatusCode::UNAUTHORIZED);
    }
    match (&profile.pool, headers.get("x-fgo-instance")) {
        (None, None) => Ok(None),
        (Some(pool), Some(value)) => {
            let name = value.to_str().map_err(|_| StatusCode::BAD_REQUEST)?;
            if pool.has_instance(name) {
                Ok(Some(name))
            } else {
                Err(StatusCode::FORBIDDEN)
            }
        }
        _ => Err(StatusCode::BAD_REQUEST),
    }
}

fn record_contact(app: &App, instance: Option<&str>) {
    if let Some(name) = instance {
        app.contacts
            .lock()
            .unwrap()
            .insert(name.to_owned(), Instant::now());
    }
}

async fn claim(State(app): State<Shared>, headers: HeaderMap) -> Api<Json<Option<Job>>> {
    let profile = app.profile.read().await;
    let instance = authorize(&app, &profile, &headers)?;
    record_contact(&app, instance);
    let lease = Uuid::new_v4();
    let allowed = profile
        .pool
        .as_ref()
        .map(|p| p.bindings(instance))
        .unwrap_or_default();
    let row = app
        .db
        .query_opt(
            "WITH next AS (
            SELECT q.id FROM fgo_orders q
            WHERE q.profile=$1 AND q.state='queued'
              AND ($3::text IS NULL OR (q.account_alias || ':' || q.account_key) = ANY($4::text[]))
              AND NOT EXISTS (
                SELECT FROM fgo_orders busy
                WHERE (busy.profile LIKE 'demo%')=($1 LIKE 'demo%')
                  AND busy.state IN ('running','review')
                  AND ($3 IS NULL OR busy.instance IS NULL
                       OR busy.instance=$3 OR busy.account_key=q.account_key)
              )
              AND NOT EXISTS (
                SELECT FROM fgo_orders earlier
                WHERE earlier.profile=q.profile AND earlier.state='queued'
                  AND earlier.account_key=q.account_key
                  AND (earlier.queued_at,earlier.id)<(q.queued_at,q.id)
              )
            ORDER BY q.queued_at,q.id LIMIT 1 FOR UPDATE OF q SKIP LOCKED
        )
        UPDATE fgo_orders o SET state='running',lease=$2,instance=$3,
            phase='boot',
            expires_at=clock_timestamp()+interval '90 seconds'
        FROM next WHERE o.id=next.id
        RETURNING o.id,o.runs,o.account_alias,o.account_key,o.done",
            &[&profile.key, &lease.to_string(), &instance, &allowed],
        )
        .await;
    match row {
        Ok(Some(row)) => Ok(Json(Some(Job {
            assignment: instance.map(|name| Assignment {
                instance: name.to_owned(),
                alias: row.get(2),
                account_key: row.get(3),
            }),
            id: row
                .get::<_, String>(0)
                .parse()
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?,
            lease,
            runs: row.get::<_, i32>(1) as u32,
            done: row.get::<_, i32>(4) as u32,
        }))),
        Ok(None) => Ok(Json(None)),
        // Two server processes can race for different rows. The slot index arbitrates.
        Err(e) if e.code() == Some(&SqlState::UNIQUE_VIOLATION) => Ok(Json(None)),
        Err(e) => Err(db_error(e)),
    }
}

async fn report(
    State(app): State<Shared>,
    headers: HeaderMap,
    Json(r): Json<Report>,
) -> Api<StatusCode> {
    let profile = app.profile.read().await;
    let instance = authorize(&app, &profile, &headers)?;
    let state = match r.state {
        Update::Running => "running",
        Update::Completed => "completed",
        Update::Review => "review",
    };
    if r.done > 3 {
        return Err(StatusCode::BAD_REQUEST);
    }
    let review_reason = if state == "review" {
        Some(sanitize_review_reason(
            r.reason.as_deref().unwrap_or("worker_review"),
        ))
    } else {
        None
    };
    let phase = sanitize_phase(r.phase.as_deref());
    let n = app
        .db
        .execute(
            "UPDATE fgo_orders SET state=$4,done=$5,
            lease=CASE WHEN $4='running' THEN lease END,
            expires_at=CASE WHEN $4='running' THEN clock_timestamp()+interval '90 seconds' END,
            review_reason=CASE WHEN $4='review' THEN $7 ELSE NULL END,
            ap_committed=CASE
                WHEN $4='completed' THEN false
                WHEN $5 > done THEN false
                ELSE ap_committed OR COALESCE($9,false)
            END,
            phase=CASE
                WHEN $4='completed' THEN 'completed'
                WHEN $5 > done THEN 'navigate'
                WHEN ap_committed AND NOT ($5 > done) THEN phase
                ELSE COALESCE($8,phase)
            END
        WHERE id=$1 AND profile=$2 AND lease=$3 AND state='running'
            AND expires_at > clock_timestamp() AND $5 BETWEEN done AND LEAST(done+1,runs)
            AND instance IS NOT DISTINCT FROM $6::text
            AND ($4 <> 'completed' OR $5=runs)",
            &[
                &r.id.to_string(),
                &profile.key,
                &r.lease.to_string(),
                &state,
                &(r.done as i32),
                &instance,
                &review_reason,
                &phase,
                &r.ap_committed,
            ],
        )
        .await
        .map_err(db_error)?;
    if n == 1 {
        record_contact(&app, instance);
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(StatusCode::CONFLICT)
    }
}

// Local operator command only. No HTTP route accepts agreements.
pub async fn verify_login_order(profile: &str, id: Uuid) -> Result<()> {
    let (db, connection) = tokio_postgres::connect(&required("FGO_DATABASE_URL")?, NoTls).await?;
    tokio::spawn(connection);
    db.query_one(
        "SELECT 1 FROM fgo_orders WHERE id=$1 AND profile=$2 AND state='running'
        AND done=0 AND expires_at > clock_timestamp()",
        &[&id.to_string(), &profile],
    )
    .await?;
    Ok(())
}
