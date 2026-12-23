//! Local operator interface. Only issue responses contain redeemable codes.
mod accounts;
use super::*;
use axum::{
    extract::{Query, Request},
    middleware::{self, Next},
    response::Response,
};
use subtle::ConstantTimeEq;

const MAX_BATCH: u32 = 100;
const PAGE_SIZE: i64 = 25;

pub(super) fn configured_auth(worker: &str) -> Result<Option<String>> {
    if env::var_os("FGO_ADMIN_TOKEN").is_none() {
        return Ok(None);
    }
    let value = required("FGO_ADMIN_TOKEN")?;
    if value.len() < 32 || !value.bytes().all(|b| b.is_ascii_graphic()) || value == worker {
        return Err("FGO_ADMIN_TOKEN must be independent of the Worker key and contain at least 32 printable ASCII characters".into());
    }
    Ok(Some(format!("Bearer {value}")))
}

pub(super) fn routes(app: &Shared) -> Router<Shared> {
    if app.admin_auth.is_none() {
        return Router::new();
    }
    Router::new()
        .route("/api/admin/overview", get(overview))
        .route("/api/admin/issue", post(create))
        .route("/api/admin/accounts", post(accounts::save))
        .route("/api/admin/release", post(release))
        .route("/api/admin/retry", post(retry))
        .route_layer(middleware::from_fn_with_state(app.clone(), authorize_admin))
        .route("/admin", get(page))
}

async fn page() -> impl axum::response::IntoResponse {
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

async fn authorize_admin(State(app): State<Shared>, request: Request, next: Next) -> Api<Response> {
    let expected = app.admin_auth.as_deref().ok_or(StatusCode::NOT_FOUND)?;
    let supplied = request
        .headers()
        .get("authorization")
        .ok_or(StatusCode::UNAUTHORIZED)?;
    if !bool::from(expected.as_bytes().ct_eq(supplied.as_bytes())) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let mut res = next.run(request).await;
    res.headers_mut().insert(
        "cache-control",
        axum::http::HeaderValue::from_static("no-store"),
    );
    Ok(res)
}

pub(super) fn binding<'a>(
    profile: &'a Profile,
    alias: Option<&str>,
) -> Result<Option<&'a pool::Account>> {
    match (&profile.pool, alias) {
        (Some(pool), Some(name)) => Ok(Some(pool.account(name)?)),
        (None, None) => Ok(None),
        (Some(_), None) => Err("Pool codes require issue ACCOUNT".into()),
        _ => Err("Account aliases require FGO_POOL".into()),
    }
}

// One statement inserts the entire batch or none of it. The CLI uses the same path.
pub(super) async fn issue(
    db: &Client,
    profile: &Profile,
    account: Option<&pool::Account>,
    count: u32,
) -> std::result::Result<Vec<Uuid>, tokio_postgres::Error> {
    let codes: Vec<_> = (0..count).map(|_| Uuid::new_v4()).collect();
    let hashes: Vec<_> = codes.iter().copied().map(code_hash).collect();
    // Local operator mode intentionally uses the redemption code as the order ID
    // for direct lookup/copying; `code_hash` stays populated for legacy compatibility.
    let ids: Vec<_> = codes.iter().map(Uuid::to_string).collect();
    db.execute(
        "INSERT INTO fgo_orders(id,code_hash,profile,account_alias,account_key)
         SELECT ticket.id,ticket.digest,$3,$4,$5
         FROM unnest($1::text[], $2::bytea[]) AS ticket(id,digest)",
        &[
            &ids,
            &hashes,
            &profile.key,
            &account.map(|a| a.alias.as_str()),
            &account.map(|a| a.key()),
        ],
    )
    .await?;
    Ok(codes)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    account: Option<String>,
    count: u32,
}

async fn create(State(app): State<Shared>, Json(batch): Json<Batch>) -> Api<Json<Value>> {
    if !(1..=MAX_BATCH).contains(&batch.count) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let profile = app.profile.read().await;
    let account =
        binding(&profile, batch.account.as_deref()).map_err(|_| StatusCode::BAD_REQUEST)?;
    let codes = issue(&app.db, &profile, account, batch.count)
        .await
        .map_err(db_error)?;
    Ok(Json(json!({"account":batch.account,"codes":codes})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReleaseReq {
    id: Uuid,
}

async fn release(State(app): State<Shared>, Json(req): Json<ReleaseReq>) -> Api<Json<Value>> {
    let profile = app.profile.read().await;
    if !release_order(&app.db, &profile.key, req.id)
        .await
        .map_err(db_error)?
    {
        return Err(StatusCode::CONFLICT);
    }
    Ok(Json(json!({"id":req.id})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RetryReq {
    id: Uuid,
    #[serde(default)]
    force_ap_risk: bool,
}

async fn retry(State(app): State<Shared>, Json(req): Json<RetryReq>) -> Api<Json<Value>> {
    let profile = app.profile.read().await;
    if !retry_order(&app.db, &profile.key, req.id, req.force_ap_risk)
        .await
        .map_err(db_error)?
    {
        return Err(StatusCode::CONFLICT);
    }
    Ok(Json(json!({"id":req.id})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Filter {
    state: Option<String>,
    page: Option<u32>,
}

async fn overview(State(app): State<Shared>, Query(filter): Query<Filter>) -> Api<Json<Value>> {
    let profile = app.profile.read().await;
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
            "SELECT state,count(*) FROM fgo_orders WHERE profile=$1 GROUP BY state",
            &[&profile.key],
        )
        .await
        .map_err(db_error)?
    {
        counts[row.get::<_, &str>(0)] = json!(row.get::<_, i64>(1));
    }
    let offset = i64::from(filter.page.unwrap_or_default()) * PAGE_SIZE;
    let rows = app
        .db
        .query(
            "SELECT id,account_alias,state,instance,done,runs,
            EXTRACT(EPOCH FROM COALESCE(queued_at,issued_at))::bigint,
            review_reason,phase,ap_committed
          FROM fgo_orders WHERE profile=$1 AND ($2::text IS NULL OR state=$2)
          ORDER BY COALESCE(queued_at,issued_at) DESC NULLS LAST,id
          LIMIT $3 OFFSET $4",
            &[&profile.key, &filter.state, &(PAGE_SIZE + 1), &offset],
        )
        .await
        .map_err(db_error)?;
    let orders: Vec<_> = rows
        .iter()
        .take(PAGE_SIZE as usize)
        .map(|r| {
            json!({
                "id":r.get::<_,&str>(0),"account":r.get::<_,Option<&str>>(1),
                "state":r.get::<_,&str>(2),"instance":r.get::<_,Option<&str>>(3),
                "done":r.get::<_,i32>(4),"runs":r.get::<_,Option<i32>>(5),
                "time":r.get::<_,Option<i64>>(6),"reason":r.get::<_,Option<&str>>(7),
                "phase":r.get::<_,&str>(8),"ap_committed":r.get::<_,bool>(9)
            })
        })
        .collect();
    let aliases = profile
        .pool
        .as_ref()
        .map(|pool| pool.aliases().collect::<Vec<_>>());
    let info = public_info(&profile, true);
    let management = accounts::status(&app, &profile).await?;
    Ok(Json(
        json!({"info":info,"accounts":aliases,"management":management,"counts":counts,"orders":orders,
        "more":rows.len()>PAGE_SIZE as usize,"max_batch":MAX_BATCH}),
    ))
}
