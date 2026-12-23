//! Account edits share the same write boundary with order submission and claims.
use super::*;
use std::{fs, io::Write, path::Path};
use tempfile::NamedTempFile;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Change {
    Add {
        alias: String,
        nickname: String,
        instances: Vec<String>,
    },
    Bind {
        alias: String,
        previous: Vec<String>,
        instances: Vec<String>,
    },
}

const BUSY: StatusCode = StatusCode::LOCKED;
const STALE: StatusCode = StatusCode::PRECONDITION_FAILED;

pub(super) async fn save(
    State(app): State<Shared>,
    Json(change): Json<Change>,
) -> Api<Json<Value>> {
    // Keep the write lock from the busy check through publishing the new pool.
    // A simultaneous order or claim sees only the old or the new bindings.
    let mut profile = app.profile.write().await;
    let pool = profile.pool.as_ref().ok_or(StatusCode::BAD_REQUEST)?;
    let mut next = pool.clone();
    let alias = match change {
        Change::Add {
            alias,
            nickname,
            instances,
        } => {
            if pool
                .accounts
                .iter()
                .any(|a| a.alias == alias || a.nickname == nickname)
            {
                return Err(StatusCode::CONFLICT);
            }
            next.accounts.push(pool::Account {
                alias: alias.clone(),
                nickname,
                instances,
            });
            alias
        }
        Change::Bind {
            alias,
            previous,
            instances,
        } => {
            let account = next
                .accounts
                .iter_mut()
                .find(|a| a.alias == alias)
                .ok_or(STALE)?;
            if account.instances != previous {
                return Err(STALE);
            }
            let busy = app
                .db
                .query_opt(
                    "SELECT 1 FROM fgo_orders WHERE profile=$1 AND account_alias=$2
                 AND state IN ('queued','running','review') LIMIT 1",
                    &[&profile.key, &alias],
                )
                .await
                .map_err(db_error)?;
            if busy.is_some() {
                return Err(BUSY);
            }
            account.instances = instances;
            alias
        }
    };
    next.validate().map_err(|_| StatusCode::BAD_REQUEST)?;
    let path = required("FGO_POOL").map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    persist(Path::new(&path), pool, &next)?;
    profile.pool = Some(next);
    Ok(Json(json!({"alias":alias})))
}

fn persist(path: &Path, current: &pool::Pool, next: &pool::Pool) -> Api<()> {
    let unavailable = |_| StatusCode::SERVICE_UNAVAILABLE;
    if path.file_name().is_some_and(|f| f == "pool.example.json")
        || !fs::symlink_metadata(path).map_err(unavailable)?.is_file()
    {
        return Err(StatusCode::FORBIDDEN);
    }
    // Lock the old inode, then re-read by path to catch external edits or
    // another process that already replaced it. Never truncate the live file.
    let file = fs::File::open(path).map_err(unavailable)?;
    file.try_lock().map_err(|_| STALE)?;
    let disk = pool::Pool::parse(&fs::read(path).map_err(unavailable)?, current.live)
        .map_err(|_| STALE)?;
    if disk != *current {
        return Err(STALE);
    }
    let mut tmp = NamedTempFile::new_in(path.parent().ok_or(STALE)?).map_err(unavailable)?;
    serde_json::to_writer_pretty(&mut tmp, next).map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    tmp.write_all(b"\n").map_err(unavailable)?;
    tmp.as_file().sync_all().map_err(unavailable)?;
    tmp.persist(path)
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok(())
}

fn contact(age: Option<Duration>) -> (bool, Option<u64>) {
    (
        age.is_some_and(|d| d < Duration::from_secs(30)),
        age.map(|d| d.as_secs()),
    )
}

pub(super) async fn status(app: &App, profile: &Profile) -> Api<Value> {
    let Some(pool) = &profile.pool else {
        return Ok(Value::Null);
    };
    let active = app
        .db
        .query(
            "SELECT DISTINCT account_alias, instance, state FROM fgo_orders
         WHERE profile=$1 AND state IN ('queued','running','review')",
            &[&profile.key],
        )
        .await
        .map_err(db_error)?;
    let bindings: Vec<_> = pool
        .accounts
        .iter()
        .map(|a| {
            let busy = active.iter().any(|r| r.get::<_, &str>(0) == a.alias);
            json!({"alias":a.alias,"instances":a.instances,"busy":busy})
        })
        .collect();
    let seen = app.contacts.lock().unwrap();
    let instances: Vec<_> = pool
        .instances
        .iter()
        .map(|slot| {
            let (online, seconds) = contact(seen.get(&slot.name).map(Instant::elapsed));
            let order = active
                .iter()
                .find(|r| r.get::<_, Option<&str>>(1) == Some(&slot.name));
            json!({"name":slot.name,"online":online,"seconds":seconds,
            "state":order.map(|r|r.get::<_,&str>(2)),
            "account":order.map(|r|r.get::<_,&str>(0))})
        })
        .collect();
    Ok(json!({"bindings":bindings,"instances":instances}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn polls_and_heartbeats_expire_independently_of_orders() {
        assert_eq!(contact(None), (false, None));
        assert_eq!(contact(Some(Duration::from_secs(10))), (true, Some(10)));
        assert_eq!(contact(Some(Duration::from_secs(30))), (false, Some(30)));
    }
}
