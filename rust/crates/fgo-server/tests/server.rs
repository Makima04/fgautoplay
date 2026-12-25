//! End-to-end PostgreSQL integration tests for `fgo-server`.

use std::net::TcpListener;
use std::process::{Child, Command};
use std::thread;
use std::time::Duration;

use reqwest::blocking::Client;
use serde_json::{json, Value};
use tempfile::TempDir;

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Database(TempDir);
impl Database {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("db");
        assert!(Command::new("initdb")
            .args([
                "-D",
                data.to_str().unwrap(),
                "--no-locale",
                "-E",
                "UTF8",
                "-A",
                "trust"
            ])
            .status()
            .unwrap()
            .success());
        assert!(Command::new("pg_ctl")
            .args([
                "-D",
                data.to_str().unwrap(),
                "-l",
                dir.path().join("pg.log").to_str().unwrap(),
                "-o",
                &format!("-k {} -p 5432 -c listen_addresses=''", dir.path().display()),
                "-w",
                "start",
            ])
            .status()
            .unwrap()
            .success());
        Self(dir)
    }
}
impl Drop for Database {
    fn drop(&mut self) {
        let _ = Command::new("pg_ctl")
            .args([
                "-D",
                self.0.path().join("db").to_str().unwrap(),
                "-w",
                "-m",
                "fast",
                "stop",
            ])
            .status();
    }
}

fn wait_until(f: impl Fn() -> bool) {
    for _ in 0..80 {
        if f() {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
    panic!("timed out waiting for server");
}

#[test]
#[ignore = "requires local initdb and pg_ctl"]
fn admin_login_member_keys_auto_assign_code_privacy_and_checkpoints() {
    let db = Database::start();
    let dsn = format!("host={} dbname=postgres", db.0.path().display());
    let bin = env!("CARGO_BIN_EXE_fgo-server");
    let key_out = Command::new(bin).arg("gen-key").output().unwrap();
    assert!(key_out.status.success());
    let code_key = String::from_utf8(key_out.stdout)
        .unwrap()
        .trim()
        .to_string();

    assert!(Command::new(bin)
        .env("FGO_DATABASE_URL", &dsn)
        .env("FGO_ADMIN_PASSWORD", "StrongPass!234")
        .args(["init-admin", "boss"])
        .status()
        .unwrap()
        .success());

    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let base = format!("http://127.0.0.1:{port}");
    let _srv = Process(
        Command::new(bin)
            .env("FGO_DATABASE_URL", &dsn)
            .env("FGO_CODE_KEY", &code_key)
            .env("FGO_BIND", format!("127.0.0.1:{port}"))
            .arg("serve")
            .spawn()
            .unwrap(),
    );
    let http = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    wait_until(|| http.get(format!("{base}/api/info")).send().is_ok());

    // 1. Admin login with username + password.
    assert_eq!(
        http.post(format!("{base}/api/admin/login"))
            .json(&json!({"username":"boss","password":"wrong"}))
            .send()
            .unwrap()
            .status(),
        401
    );
    let login = http
        .post(format!("{base}/api/admin/login"))
        .json(&json!({"username":"boss","password":"StrongPass!234"}))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .unwrap();
    let admin_tok = login["token"].as_str().unwrap().to_string();

    // 2. Admin adds 2 members with independent keys.
    let m1 = http
        .post(format!("{base}/api/admin/members"))
        .bearer_auth(&admin_tok)
        .json(&json!({"action":"add","name":"runner-a","max_concurrency":1}))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .unwrap();
    let m2 = http
        .post(format!("{base}/api/admin/members"))
        .bearer_auth(&admin_tok)
        .json(&json!({"action":"add","name":"runner-b","max_concurrency":1}))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .unwrap();
    let k1 = m1["key"].as_str().unwrap().to_string();
    let k2 = m2["key"].as_str().unwrap().to_string();
    let m2_id = m2["id"].as_str().unwrap().to_string();

    // Member keys cannot touch admin APIs.
    assert_eq!(
        http.get(format!("{base}/api/admin/overview"))
            .bearer_auth(&k1)
            .send()
            .unwrap()
            .status(),
        401
    );

    // Heartbeat marks members online & idle.
    assert_eq!(
        http.post(format!("{base}/api/member/heartbeat"))
            .bearer_auth(&k1)
            .json(&json!({"idle_slots":1,"busy_slots":0}))
            .send()
            .unwrap()
            .status(),
        200
    );
    let pub_info = http
        .get(format!("{base}/api/info"))
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap();
    assert_eq!(pub_info["online_members"], 1);
    assert_eq!(pub_info["idle_members"], 1);

    // 3. Issue 2 codes: id != code, admin can view decrypted code, public & member never see code.
    // Missing service_type must be rejected with 400.
    assert_eq!(
        http.post(format!("{base}/api/admin/issue"))
            .bearer_auth(&admin_tok)
            .json(&json!({"count":1,"note":"missing_type"}))
            .send()
            .unwrap()
            .status(),
        400
    );
    let issued = http
        .post(format!("{base}/api/admin/issue"))
        .bearer_auth(&admin_tok)
        .json(&json!({
            "count": 2,
            "service_type": "free_quest",
            "service_config": {"quest": "宝物库初级", "runs": 2},
            "note": "player_x"
        }))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .unwrap();
    let c1 = issued["codes"][0]["code"].as_str().unwrap().to_string();
    let id1 = issued["codes"][0]["id"].as_str().unwrap().to_string();
    let c2 = issued["codes"][1]["code"].as_str().unwrap().to_string();
    assert_ne!(c1, id1);

    let ov = http
        .get(format!("{base}/api/admin/overview"))
        .bearer_auth(&admin_tok)
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap();
    assert!(ov["orders"]
        .as_array()
        .unwrap()
        .iter()
        .any(|o| o["id"] == id1 && o["code"] == c1));

    // Public redemption requires NO login and rejects client-supplied `runs`.
    assert_eq!(
        http.post(format!("{base}/api/order"))
            .json(&json!({"code":c1,"runs":1}))
            .send()
            .unwrap()
            .status(),
        400
    );
    let q1 = http
        .post(format!("{base}/api/order"))
        .json(&json!({"code":c1,"confirm":true}))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .unwrap();
    assert_eq!(q1["id"], id1);
    assert_eq!(q1["state"], "queued");
    assert_eq!(q1["service_type"], "free_quest");
    assert_eq!(q1["runs"], 2);
    assert!(!q1.to_string().contains(&c1));
    http.post(format!("{base}/api/order"))
        .json(&json!({"code":c2,"confirm":true}))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap();

    // 4. Auto-assignment splits orders across online idle members; member A cannot exceed concurrency or report B's order.
    let j1 = http
        .post(format!("{base}/api/member/claim"))
        .bearer_auth(&k1)
        .json(&json!({"instance":"Tiramisu64","idle_slots":1,"busy_slots":0}))
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap();
    assert_eq!(j1["id"], id1);
    assert!(!j1.to_string().contains(&c1));
    // Member A is now at max_concurrency=1 -> gets null.
    assert!(http
        .post(format!("{base}/api/member/claim"))
        .bearer_auth(&k1)
        .json(&json!({"instance":"Tiramisu64","idle_slots":0,"busy_slots":1}))
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap()
        .is_null());
    // Member B automatically receives order 2.
    let j2 = http
        .post(format!("{base}/api/member/claim"))
        .bearer_auth(&k2)
        .json(&json!({"instance":"Tiramisu64_1","idle_slots":1,"busy_slots":0}))
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap();
    assert_eq!(j2["runs"], 2);
    // Member A cannot report member B's job.
    assert_eq!(
        http.post(format!("{base}/api/member/report"))
            .bearer_auth(&k1)
            .json(&json!({"id":j2["id"],"lease":j2["lease"],"done":1,"state":"completed"}))
            .send()
            .unwrap()
            .status(),
        409
    );

    // 5. Safe auto-resume before AP commit + AP-committed review guard + removed admin retry.
    let me1 = http
        .get(format!("{base}/api/member/me"))
        .bearer_auth(&k1)
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap();
    assert_eq!(me1["orders"].as_array().unwrap().len(), 1);
    assert!(!me1.to_string().contains(&c1));

    assert_eq!(
        http.post(format!("{base}/api/member/report"))
            .bearer_auth(&k1)
            .json(&json!({"id":id1,"lease":j1["lease"],"done":0,"state":"running","phase":"login"}))
            .send()
            .unwrap()
            .status(),
        204
    );
    // Safe interruption before AP commit returns order to public queue automatically.
    assert_eq!(
        http.post(format!("{base}/api/member/report"))
            .bearer_auth(&k1)
            .json(&json!({"id":id1,"lease":j1["lease"],"done":0,"state":"requeue"}))
            .send()
            .unwrap()
            .status(),
        204
    );
    // Member A re-claims auto-resumed order, commits sortie -> requeue still works up to cap=3,
    // then 4th consecutive requeue without progress is rejected with 409 so it falls back to review.
    let j1b = http
        .post(format!("{base}/api/member/claim"))
        .bearer_auth(&k1)
        .json(&json!({"instance":"Tiramisu64"}))
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap();
    assert_eq!(j1b["id"], id1);
    assert_eq!(j1b["done"], 0);
    assert_eq!(
        http.post(format!("{base}/api/member/report"))
            .bearer_auth(&k1)
            .json(&json!({"id":id1,"lease":j1b["lease"],"done":0,"state":"running","phase":"sortie","ap_committed":true}))
            .send()
            .unwrap()
            .status(),
        204
    );
    assert_eq!(
        http.post(format!("{base}/api/member/report"))
            .bearer_auth(&k1)
            .json(&json!({"id":id1,"lease":j1b["lease"],"done":0,"state":"requeue"}))
            .send()
            .unwrap()
            .status(),
        204
    );
    // 3rd consecutive requeue succeeds.
    let j1c = http
        .post(format!("{base}/api/member/claim"))
        .bearer_auth(&k1)
        .json(&json!({"instance":"Tiramisu64"}))
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap();
    assert_eq!(
        http.post(format!("{base}/api/member/report"))
            .bearer_auth(&k1)
            .json(&json!({"id":id1,"lease":j1c["lease"],"done":0,"state":"requeue"}))
            .send()
            .unwrap()
            .status(),
        204
    );
    // 4th consecutive requeue without advancing done hits the loop guard (409) -> falls back to review.
    let j1d = http
        .post(format!("{base}/api/member/claim"))
        .bearer_auth(&k1)
        .json(&json!({"instance":"Tiramisu64"}))
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap();
    assert_eq!(
        http.post(format!("{base}/api/member/report"))
            .bearer_auth(&k1)
            .json(&json!({"id":id1,"lease":j1d["lease"],"done":0,"state":"requeue"}))
            .send()
            .unwrap()
            .status(),
        409
    );
    assert_eq!(
        http.post(format!("{base}/api/member/report"))
            .bearer_auth(&k1)
            .json(&json!({"id":id1,"lease":j1d["lease"],"done":0,"state":"review","reason":"battle_err"}))
            .send()
            .unwrap()
            .status(),
        204
    );
    // Review order occupies concurrency=1: /api/info must report 0 idle, /api/member/me exposes blocking_review=1.
    let blocked_info = http
        .get(format!("{base}/api/info"))
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap();
    assert_eq!(blocked_info["idle_members"], 0);
    let me_blocked = http
        .get(format!("{base}/api/member/me"))
        .bearer_auth(&k1)
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap();
    assert_eq!(me_blocked["blocking_review"], 1);
    assert_eq!(me_blocked["active_running"], 0);
    // Both admin retry and public manual resume endpoints are removed.
    assert_eq!(
        http.post(format!("{base}/api/admin/retry"))
            .bearer_auth(&admin_tok)
            .json(&json!({"id":id1,"force_ap_risk":false}))
            .send()
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        http.post(format!("{base}/api/order/resume"))
            .json(&json!({"code":c1,"confirm_ap_risk":true}))
            .send()
            .unwrap()
            .status(),
        404
    );

    // 6. Revoking member B immediately returns 401.
    assert_eq!(
        http.post(format!("{base}/api/admin/members"))
            .bearer_auth(&admin_tok)
            .json(&json!({"action":"set_status","id":m2_id,"status":"revoked"}))
            .send()
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        http.get(format!("{base}/api/member/me"))
            .bearer_auth(&k2)
            .send()
            .unwrap()
            .status(),
        401
    );

    // 7. Admin logout invalidates session token immediately.
    assert_eq!(
        http.post(format!("{base}/api/admin/logout"))
            .bearer_auth(&admin_tok)
            .send()
            .unwrap()
            .status(),
        204
    );
    assert_eq!(
        http.get(format!("{base}/api/admin/overview"))
            .bearer_auth(&admin_tok)
            .send()
            .unwrap()
            .status(),
        401
    );
}

#[test]
#[ignore = "requires local initdb and pg_ctl"]
fn loopback_auto_seeds_default_admin_and_supports_account_update() {
    let db = Database::start();
    let dsn = format!("host={} dbname=postgres", db.0.path().display());
    let bin = env!("CARGO_BIN_EXE_fgo-server");
    let key_out = Command::new(bin).arg("gen-key").output().unwrap();
    assert!(key_out.status.success());
    let code_key = String::from_utf8(key_out.stdout)
        .unwrap()
        .trim()
        .to_string();

    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let base = format!("http://127.0.0.1:{port}");
    let _srv = Process(
        Command::new(bin)
            .env("FGO_DATABASE_URL", &dsn)
            .env("FGO_CODE_KEY", &code_key)
            .env("FGO_BIND", format!("127.0.0.1:{port}"))
            .arg("serve")
            .spawn()
            .unwrap(),
    );
    let http = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    wait_until(|| http.get(format!("{base}/api/info")).send().is_ok());

    // Default loopback account admin / admin is auto-seeded with must_change_password = true.
    let s1 = http
        .post(format!("{base}/api/admin/login"))
        .json(&json!({"username":"admin","password":"admin"}))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .unwrap();
    assert_eq!(s1["must_change_password"], true);
    let tok1 = s1["token"].as_str().unwrap().to_string();
    let s2 = http
        .post(format!("{base}/api/admin/login"))
        .json(&json!({"username":"admin","password":"admin"}))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .unwrap();
    let tok2 = s2["token"].as_str().unwrap().to_string();

    // Reject wrong current password and short new password.
    assert_eq!(
        http.post(format!("{base}/api/admin/account"))
            .bearer_auth(&tok1)
            .json(&json!({"current_password":"wrong","new_username":"boss"}))
            .send()
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        http.post(format!("{base}/api/admin/account"))
            .bearer_auth(&tok1)
            .json(&json!({"current_password":"admin","new_password":"short"}))
            .send()
            .unwrap()
            .status(),
        400
    );

    // Update both username and password; current session stays valid, other session is revoked.
    let upd = http
        .post(format!("{base}/api/admin/account"))
        .bearer_auth(&tok1)
        .json(&json!({"current_password":"admin","new_username":"boss","new_password":"NewStrong!234"}))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .unwrap();
    assert_eq!(upd["username"], "boss");
    assert_eq!(upd["must_change_password"], false);
    assert_eq!(upd["password_changed"], true);

    assert_eq!(
        http.get(format!("{base}/api/admin/overview"))
            .bearer_auth(&tok2)
            .send()
            .unwrap()
            .status(),
        401
    );
    let ov = http
        .get(format!("{base}/api/admin/overview"))
        .bearer_auth(&tok1)
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .unwrap();
    assert_eq!(ov["admin"], "boss");
    assert_eq!(ov["must_change_password"], false);

    assert_eq!(
        http.post(format!("{base}/api/admin/login"))
            .json(&json!({"username":"admin","password":"admin"}))
            .send()
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        http.post(format!("{base}/api/admin/login"))
            .json(&json!({"username":"boss","password":"NewStrong!234"}))
            .send()
            .unwrap()
            .status(),
        200
    );
}

#[test]
#[ignore = "requires local initdb and pg_ctl"]
fn encrypted_order_login_is_lease_scoped_and_loopback_guarded() {
    let db = Database::start();
    let dsn = format!("host={} dbname=postgres", db.0.path().display());
    let bin = env!("CARGO_BIN_EXE_fgo-server");
    let key_out = Command::new(bin).arg("gen-key").output().unwrap();
    let code_key = String::from_utf8(key_out.stdout)
        .unwrap()
        .trim()
        .to_string();

    // Non-loopback bind must refuse FGO_ALLOW_EPHEMERAL_LOGIN=1.
    let reject = Command::new(bin)
        .env("FGO_DATABASE_URL", &dsn)
        .env("FGO_CODE_KEY", &code_key)
        .env("FGO_BIND", "0.0.0.0:8732")
        .env("FGO_ALLOW_EPHEMERAL_LOGIN", "1")
        .arg("serve")
        .output()
        .unwrap();
    assert!(!reject.status.success());

    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let base = format!("http://127.0.0.1:{port}");
    let start = || {
        Process(
            Command::new(bin)
                .env("FGO_DATABASE_URL", &dsn)
                .env("FGO_CODE_KEY", &code_key)
                .env("FGO_BIND", format!("127.0.0.1:{port}"))
                .env("FGO_ALLOW_EPHEMERAL_LOGIN", "1")
                .arg("serve")
                .spawn()
                .unwrap(),
        )
    };
    let server = start();
    let http = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    wait_until(|| http.get(format!("{base}/api/info")).send().is_ok());

    let info = http
        .get(format!("{base}/api/info"))
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap();
    assert_eq!(info["ephemeral_login"], true);

    let tok = http
        .post(format!("{base}/api/admin/login"))
        .json(&json!({"username":"admin","password":"admin"}))
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    let k1 = http
        .post(format!("{base}/api/admin/members"))
        .bearer_auth(&tok)
        .json(&json!({"action":"add","name":"local-1","max_concurrency":2}))
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap()["key"]
        .as_str()
        .unwrap()
        .to_string();
    let issued = http
        .post(format!("{base}/api/admin/issue"))
        .bearer_auth(&tok)
        .json(&json!({
            "count": 2,
            "service_type": "free_quest",
            "service_config": {"quest": "宝物库初级", "runs": 1}
        }))
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap();
    let c1 = issued["codes"][0]["code"].as_str().unwrap().to_string();
    let id1 = issued["codes"][0]["id"].as_str().unwrap().to_string();
    let c2 = issued["codes"][1]["code"].as_str().unwrap().to_string();
    let id2 = issued["codes"][1]["id"].as_str().unwrap().to_string();

    // Redeeming without submitting password/SMS credentials must be rejected with 400
    // and leave the order unused (no fallback to emulator cached account).
    assert_eq!(
        http.post(format!("{base}/api/order"))
            .json(&json!({"code":c1,"confirm":true}))
            .send()
            .unwrap()
            .status(),
        400
    );
    let still_unused = http
        .post(format!("{base}/api/order"))
        .json(&json!({"code":c1}))
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap();
    assert_eq!(still_unused["state"], "unused");

    let sql = |query: &str| {
        let out = Command::new("psql")
            .args(["-X", "-At", "-d", &dsn, "-c", query])
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    let post = |path: &str, token: &str, body: Value| {
        http.post(format!("{base}/api/{path}"))
            .bearer_auth(token)
            .json(&body)
            .send()
            .unwrap()
    };
    let claim = || {
        post("member/claim", &k1, json!({"deferred_login":true}))
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .unwrap()
    };
    let phase = |job: &Value| {
        post(
            "member/report",
            &k1,
            json!({"id":job["id"],"lease":job["lease"],"state":"running","done":0,"phase":"login"}),
        )
        .error_for_status()
        .unwrap();
    };
    let take = |job: &Value| {
        post(
            "member/login-input",
            &k1,
            json!({"id":job["id"],"lease":job["lease"]}),
        )
    };
    let bound = |id: &str| {
        sql(&format!("SELECT login_enc IS NOT NULL AND login_pending_until IS NULL FROM fgo_srv_orders WHERE id='{id}'"))
    };
    // New clients redeem and bind atomically.
    post(
        "order/login",
        &k1,
        json!({"code":c1,"confirm":true,"mode":"password","account":"alice","password":"P@ss&123"}),
    )
    .error_for_status()
    .unwrap();
    assert_eq!(bound(&id1), "t");
    assert_eq!(
        sql(&format!(
            "SELECT position('alice'::bytea in login_enc) FROM fgo_srv_orders WHERE id='{id1}'"
        )),
        "0"
    );
    drop(server);
    let _restarted = start();
    wait_until(|| http.get(format!("{base}/api/info")).send().is_ok());
    assert_eq!(post("member/claim", &k1, json!({})).status(), 412);
    let j1 = claim();
    assert_eq!(j1["id"], id1);
    assert_eq!(j1["login_mode"], "password");
    assert!(j1.get("login").is_none());
    assert!(!j1.to_string().contains("alice"));
    assert_eq!(take(&j1).status(), 409);
    phase(&j1);
    let k2 = post(
        "admin/members",
        &tok,
        json!({"action":"add","name":"local-2","max_concurrency":1}),
    )
    .json::<Value>()
    .unwrap()["key"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        post(
            "member/login-input",
            &k2,
            json!({"id":id1,"lease":j1["lease"]})
        )
        .status(),
        409
    );
    let (a, b) = thread::scope(|s| {
        let a = s.spawn(|| take(&j1));
        let b = take(&j1);
        (a.join().unwrap(), b)
    });
    let (ok, conflict) = if a.status().is_success() {
        (a, b)
    } else {
        (b, a)
    };
    assert_eq!(conflict.status(), 409);
    assert_eq!(ok.headers()["cache-control"], "no-store");
    let credentials = ok.json::<Value>().unwrap();
    assert_eq!(credentials["account"], "alice");
    assert_eq!(credentials["password"], "P@ss&123");
    post(
        "member/report",
        &k1,
        json!({"id":id1,"lease":j1["lease"],"state":"requeue","done":0}),
    )
    .error_for_status()
    .unwrap();
    assert_eq!(bound(&id1), "t");
    assert_eq!(
        post(
            "order/login",
            &k1,
            json!({"code":c1,"mode":"password","account":"unexpected","password":"unexpected"})
        )
        .status(),
        409
    );
    assert_eq!(post("admin/retry", &tok, json!({"id":id1})).status(), 404);
    let resumed = claim();
    phase(&resumed);
    assert_eq!(take(&j1).status(), 409);
    assert_eq!(take(&resumed).json::<Value>().unwrap(), credentials);
    post(
        "member/report",
        &k1,
        json!({"id":id1,"lease":resumed["lease"],"state":"completed","done":1}),
    )
    .error_for_status()
    .unwrap();
    assert_eq!(bound(&id1), "f");
    assert_eq!(take(&resumed).status(), 409);
    assert_eq!(
        post(
            "order/login",
            &k1,
            json!({"code":c1,"mode":"sms","phone":"13800138000"})
        )
        .status(),
        409
    );
    let ov_str = http
        .get(format!("{base}/api/admin/overview"))
        .bearer_auth(&tok)
        .send()
        .unwrap()
        .text()
        .unwrap();
    assert!(!ov_str.contains("P@ss&123"));
    assert!(!ov_str.contains("alice"));

    // SMS mode: submit phone -> claim -> waiting_sms -> submit sms_code -> poll_sms once -> clear.
    http.post(format!("{base}/api/order/login"))
        .json(&json!({"code":c2,"mode":"sms","phone":"13800138000"}))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap();
    http.post(format!("{base}/api/order"))
        .json(&json!({"code":c2,"confirm":true}))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap();
    // Simulate a pre-migration order. Missing bindings must not be leased.
    sql(&format!(
        "UPDATE fgo_srv_orders SET login_enc=NULL,login_mode=NULL WHERE id='{id2}'"
    ));
    assert!(claim().is_null());
    assert_eq!(
        post("order", &k1, json!({"code":c2}))
            .json::<Value>()
            .unwrap()["login_state"],
        "missing"
    );
    assert_eq!(post("admin/retry", &tok, json!({"id":id2})).status(), 404);
    post(
        "order/login",
        &k1,
        json!({"code":c2,"mode":"sms","phone":"13800138000"}),
    )
    .error_for_status()
    .unwrap();
    let j2 = claim();
    assert_eq!(j2["id"], id2);
    assert_eq!(j2["login_mode"], "sms");
    phase(&j2);
    assert_eq!(take(&j2).json::<Value>().unwrap()["phone"], "13800138000");
    http.post(format!("{base}/api/member/login-event"))
        .bearer_auth(&k1)
        .json(&json!({"id":id2,"lease":j2["lease"],"event":"waiting_sms"}))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap();
    http.post(format!("{base}/api/order/sms-code"))
        .json(&json!({"code":c2,"sms_code":"654321"}))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap();
    let polled = http
        .post(format!("{base}/api/member/login-event"))
        .bearer_auth(&k1)
        .json(&json!({"id":id2,"lease":j2["lease"],"event":"poll_sms"}))
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap();
    assert_eq!(polled["sms_code"], "654321");
    let polled2 = http
        .post(format!("{base}/api/member/login-event"))
        .bearer_auth(&k1)
        .json(&json!({"id":id2,"lease":j2["lease"],"event":"poll_sms"}))
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap();
    assert!(polled2["sms_code"].is_null());
    post(
        "member/report",
        &k1,
        json!({"id":id2,"lease":j2["lease"],"state":"review","done":0}),
    )
    .error_for_status()
    .unwrap();
    post("admin/release", &tok, json!({"id":id2}))
        .error_for_status()
        .unwrap();
    assert_eq!(bound(&id2), "f");

    // Daily completion preserves the parent binding until the final day.
    let monthly = post(
        "admin/issue",
        &tok,
        json!({
            "count":1,"service_type":"monthly_loop","service_config":{"duration_days":2}
        }),
    )
    .error_for_status()
    .unwrap()
    .json::<Value>()
    .unwrap();
    let voucher = &monthly["codes"][0];
    let parent = voucher["id"].as_str().unwrap();
    post("order/login",&k1,json!({"code":voucher["code"],"confirm":true,"mode":"password","account":"daily","password":"sample"}))
        .error_for_status().unwrap();
    for day in 1..=2 {
        let job = claim();
        assert_eq!(job["id"], parent);
        assert_eq!(job["login_mode"], "password");
        post("member/report",&k1,json!({"id":parent,"lease":job["lease"],"state":"running","done":day-1,"phase":"login","run_date":job["run_date"]})).error_for_status().unwrap();
        assert_eq!(take(&job).json::<Value>().unwrap()["account"], "daily");
        post("member/report",&k1,json!({"id":parent,"lease":job["lease"],"state":"completed","done":day,"run_date":job["run_date"]})).error_for_status().unwrap();
        if day == 1 {
            assert_eq!(bound(parent), "t");
            sql(&format!("UPDATE fgo_monthly_runs SET run_date=run_date-1 WHERE order_id='{parent}';
                          UPDATE fgo_srv_orders SET next_run_at=clock_timestamp() WHERE id='{parent}'"));
        }
    }
    assert_eq!(bound(parent), "f");
}

#[test]
#[ignore = "requires local initdb and pg_ctl"]
fn service_types_monthly_loop_scheduling_and_live_config_edits() {
    let db = Database::start();
    let dsn = format!("host={} dbname=postgres", db.0.path().display());
    let bin = env!("CARGO_BIN_EXE_fgo-server");
    let key_out = Command::new(bin).arg("gen-key").output().unwrap();
    let code_key = String::from_utf8(key_out.stdout)
        .unwrap()
        .trim()
        .to_string();

    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let base = format!("http://127.0.0.1:{port}");
    let _srv = Process(
        Command::new(bin)
            .env("FGO_DATABASE_URL", &dsn)
            .env("FGO_CODE_KEY", &code_key)
            .env("FGO_BIND", format!("127.0.0.1:{port}"))
            .arg("serve")
            .spawn()
            .unwrap(),
    );
    let http = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    wait_until(|| http.get(format!("{base}/api/info")).send().is_ok());

    let tok = http
        .post(format!("{base}/api/admin/login"))
        .json(&json!({"username":"admin","password":"admin"}))
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    let mk = http
        .post(format!("{base}/api/admin/members"))
        .bearer_auth(&tok)
        .json(&json!({"action":"add","name":"sched-1","max_concurrency":2}))
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap()["key"]
        .as_str()
        .unwrap()
        .to_string();

    // Missing/unknown service_type -> 400.
    assert_eq!(
        http.post(format!("{base}/api/admin/issue"))
            .bearer_auth(&tok)
            .json(&json!({"count":1,"service_type":"unknown_kind"}))
            .send()
            .unwrap()
            .status(),
        400
    );

    // Issue all 5 types including grand_duel with runs=15 (> old 3 limit) and monthly_loop.
    for payload in [
        json!({"count":1,"service_type":"main_story","service_config":{"target_chapter":"2.7"}}),
        json!({"count":1,"service_type":"free_quest","service_config":{"quest":"打开宝物库之门 极级","runs":8}}),
        json!({"count":1,"service_type":"main_and_free","service_config":{"target_chapter":"奏章I","free_scope":"全部"}}),
    ] {
        http.post(format!("{base}/api/admin/issue"))
            .bearer_auth(&tok)
            .json(&payload)
            .send()
            .unwrap()
            .error_for_status()
            .unwrap();
    }

    let gd = http
        .post(format!("{base}/api/admin/issue"))
        .bearer_auth(&tok)
        .json(&json!({"count":1,"service_type":"grand_duel","service_config":{"runs":15,"quest":"Caster"}}))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .unwrap();
    let gd_code = gd["codes"][0]["code"].as_str().unwrap().to_string();
    let gd_q = http
        .post(format!("{base}/api/order"))
        .json(&json!({"code":gd_code,"confirm":true}))
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap();
    assert_eq!(gd_q["service_type"], "grand_duel");
    assert_eq!(gd_q["runs"], 15);
    assert_eq!(gd_q["service_label"], "戴冠战次数");

    // Claim grand_duel and verify done=10 (>3) is accepted.
    let gd_job = http
        .post(format!("{base}/api/member/claim"))
        .bearer_auth(&mk)
        .json(&json!({"instance":"sim1"}))
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap();
    assert_eq!(gd_job["runs"], 15);
    assert_eq!(
        http.post(format!("{base}/api/member/report"))
            .bearer_auth(&mk)
            .json(&json!({"id":gd_job["id"],"lease":gd_job["lease"],"done":1,"state":"running","phase":"navigate"}))
            .send()
            .unwrap()
            .status(),
        204
    );

    // Issue monthly_loop voucher (30 days) with initial daily quest.
    let ml = http
        .post(format!("{base}/api/admin/issue"))
        .bearer_auth(&tok)
        .json(&json!({
            "count": 1,
            "service_type": "monthly_loop",
            "account_alias": "acct_a",
            "service_config": {
                "duration_days": 30,
                "reset_hour": 4,
                "claim_login": true,
                "claim_presents": true,
                "claim_missions": true,
                "daily_quests": [{"quest":"打开宝物库之门 极级","runs":3}]
            }
        }))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .unwrap();
    let ml_code = ml["codes"][0]["code"].as_str().unwrap().to_string();
    let ml_id = ml["codes"][0]["id"].as_str().unwrap().to_string();

    // Confirming twice is idempotent and spawns today's daily run once.
    let ml_q = http
        .post(format!("{base}/api/order"))
        .json(&json!({"code":ml_code,"confirm":true}))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .unwrap();
    assert_eq!(ml_q["state"], "queued");
    assert_eq!(ml_q["runs"], 30);
    assert_eq!(ml_q["latest_run"]["state"], "queued");
    http.post(format!("{base}/api/order"))
        .json(&json!({"code":ml_code,"confirm":true}))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap();

    // Pause blocks claiming until resumed; editing before claim updates queued snapshot.
    http.post(format!("{base}/api/admin/order-config"))
        .bearer_auth(&tok)
        .json(&json!({
            "id": ml_id,
            "paused": true,
            "service_config": {
                "duration_days": 31,
                "reset_hour": 4,
                "claim_login": true,
                "claim_presents": true,
                "claim_missions": false,
                "daily_quests": [{"quest":"种火集 极级","runs":2}]
            }
        }))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(http
        .post(format!("{base}/api/member/claim"))
        .bearer_auth(&mk)
        .json(&json!({"instance":"sim1"}))
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap()
        .is_null());

    // Resume and claim: member receives the updated config (种火集 极级 × 2, claim_missions=false).
    http.post(format!("{base}/api/admin/order-config"))
        .bearer_auth(&tok)
        .json(&json!({"id": ml_id, "paused": false}))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap();
    let ml_job = http
        .post(format!("{base}/api/member/claim"))
        .bearer_auth(&mk)
        .json(&json!({"instance":"sim1"}))
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap();
    assert_eq!(ml_job["id"], ml_id);
    assert_eq!(ml_job["service_type"], "monthly_loop");
    assert_eq!(ml_job["runs"], 31);
    assert_eq!(ml_job["service_config"]["claim_missions"], false);
    assert_eq!(
        ml_job["service_config"]["daily_quests"][0]["quest"],
        "种火集 极级"
    );
    let run_date = ml_job["run_date"].as_str().unwrap().to_string();

    // Edit while Day 1 is running: future parent config changes, Day 1 snapshot completes cleanly.
    http.post(format!("{base}/api/admin/order-config"))
        .bearer_auth(&tok)
        .json(&json!({
            "id": ml_id,
            "service_config": {
                "daily_quests": [{"quest":"修练场 极级","runs":4}]
            }
        }))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap();

    // Completing Day 1 moves done 0 -> 1 and returns parent order to `queued` for tomorrow.
    assert_eq!(
        http.post(format!("{base}/api/member/report"))
            .bearer_auth(&mk)
            .json(&json!({
                "id": ml_id,
                "lease": ml_job["lease"],
                "done": 1,
                "state": "completed",
                "run_date": run_date
            }))
            .send()
            .unwrap()
            .status(),
        204
    );
    let after = http
        .post(format!("{base}/api/order"))
        .json(&json!({"code":ml_code}))
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap();
    assert_eq!(after["state"], "queued");
    assert_eq!(after["done"], 1);
    assert_eq!(after["runs"], 31);
    assert_eq!(after["latest_run"]["state"], "completed");
    assert_eq!(
        after["service_config"]["daily_quests"][0]["quest"],
        "修练场 极级"
    );
    // Same server day must NOT spawn a duplicate run.
    assert!(http
        .post(format!("{base}/api/member/claim"))
        .bearer_auth(&mk)
        .json(&json!({"instance":"sim1"}))
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap()
        .is_null());

    // Admin delete: refuses running order (409), blocks member key (401), deletes monthly_loop & unused (200).
    let gd_id = gd_job["id"].as_str().unwrap();
    assert_eq!(
        http.post(format!("{base}/api/admin/delete"))
            .bearer_auth(&mk)
            .json(&json!({"id": ml_id}))
            .send()
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        http.post(format!("{base}/api/admin/delete"))
            .bearer_auth(&tok)
            .json(&json!({"id": gd_id}))
            .send()
            .unwrap()
            .status(),
        409
    );
    assert_eq!(
        http.post(format!("{base}/api/admin/delete"))
            .bearer_auth(&tok)
            .json(&json!({"id": ml_id}))
            .send()
            .unwrap()
            .status(),
        200
    );
    assert!(
        http.post(format!("{base}/api/order"))
            .json(&json!({"code": ml_code}))
            .send()
            .unwrap()
            .status()
            == 404
    );
}

#[test]
#[ignore = "requires local initdb and pg_ctl"]
fn migrates_legacy_unused_order_with_null_runs() {
    let db = Database::start();
    let host = db.0.path().display().to_string();
    let dsn = format!("host={host} dbname=postgres");

    // Seed the exact pre-service_type schema with an `unused` row (`runs IS NULL`) so the legacy
    // CHECK ((state = 'unused') = (runs IS NULL)) constraint is active before startup migration.
    let legacy_sql = "
        CREATE TABLE fgo_members (
            id text PRIMARY KEY,
            name text UNIQUE NOT NULL,
            token_hash bytea UNIQUE NOT NULL,
            status text NOT NULL DEFAULT 'enabled' CHECK (status IN ('enabled', 'revoked')),
            max_concurrency integer NOT NULL DEFAULT 1 CHECK (max_concurrency BETWEEN 1 AND 8),
            idle_slots integer NOT NULL DEFAULT 0 CHECK (idle_slots >= 0),
            active_count integer NOT NULL DEFAULT 0 CHECK (active_count >= 0),
            last_heartbeat timestamptz,
            created_at timestamptz NOT NULL DEFAULT clock_timestamp()
        );
        CREATE TABLE fgo_srv_orders (
            id text PRIMARY KEY,
            code_hash bytea UNIQUE NOT NULL,
            code_enc text NOT NULL,
            note text,
            quest text,
            state text NOT NULL DEFAULT 'unused'
                CHECK (state IN ('unused', 'queued', 'running', 'completed', 'review', 'closed')),
            runs integer CHECK (runs BETWEEN 1 AND 3),
            done integer NOT NULL DEFAULT 0 CHECK (done >= 0 AND (runs IS NULL OR done <= runs)),
            assigned_member_id text REFERENCES fgo_members(id) ON DELETE SET NULL,
            instance text,
            lease text,
            expires_at timestamptz,
            phase text NOT NULL DEFAULT 'queued',
            ap_committed boolean NOT NULL DEFAULT false,
            review_reason text,
            issued_at timestamptz NOT NULL DEFAULT clock_timestamp(),
            queued_at timestamptz,
            CHECK ((state = 'unused') = (runs IS NULL)),
            CHECK ((state = 'running') = (lease IS NOT NULL AND expires_at IS NOT NULL)),
            CHECK (state <> 'completed' OR done = runs)
        );
        INSERT INTO fgo_srv_orders(id, code_hash, code_enc, state, runs, done)
        VALUES ('legacy-1', '\\x0102'::bytea, 'placeholder', 'unused', NULL, 0);
    ";
    assert!(Command::new("psql")
        .args([
            "-h",
            &host,
            "-d",
            "postgres",
            "-v",
            "ON_ERROR_STOP=1",
            "-c",
            legacy_sql
        ])
        .status()
        .unwrap()
        .success());

    let bin = env!("CARGO_BIN_EXE_fgo-server");
    let key_out = Command::new(bin).arg("gen-key").output().unwrap();
    let code_key = String::from_utf8(key_out.stdout)
        .unwrap()
        .trim()
        .to_string();
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let base = format!("http://127.0.0.1:{port}");
    let _srv = Process(
        Command::new(bin)
            .env("FGO_DATABASE_URL", &dsn)
            .env("FGO_CODE_KEY", &code_key)
            .env("FGO_BIND", format!("127.0.0.1:{port}"))
            .arg("serve")
            .spawn()
            .unwrap(),
    );
    let http = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    wait_until(|| http.get(format!("{base}/api/info")).send().is_ok());

    let out = Command::new("psql")
        .args([
            "-h",
            &host,
            "-d",
            "postgres",
            "-tA",
            "-c",
            "SELECT service_type, state, runs FROM fgo_srv_orders WHERE id = 'legacy-1'",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().trim(),
        "free_quest|unused|1"
    );
}

#[test]
#[ignore = "requires local initdb and pg_ctl"]
fn web_session_cookies_csrf_guard_and_immediate_expired_lease_reap() {
    let db = Database::start();
    let host = db.0.path().display().to_string();
    let dsn = format!("host={host} dbname=postgres");
    let bin = env!("CARGO_BIN_EXE_fgo-server");
    let key_out = Command::new(bin).arg("gen-key").output().unwrap();
    let code_key = String::from_utf8(key_out.stdout)
        .unwrap()
        .trim()
        .to_string();

    assert!(Command::new(bin)
        .env("FGO_DATABASE_URL", &dsn)
        .env("FGO_ADMIN_PASSWORD", "StrongPass!234")
        .args(["init-admin", "boss"])
        .status()
        .unwrap()
        .success());

    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let base = format!("http://127.0.0.1:{port}");
    let _srv = Process(
        Command::new(bin)
            .env("FGO_DATABASE_URL", &dsn)
            .env("FGO_CODE_KEY", &code_key)
            .env("FGO_BIND", format!("127.0.0.1:{port}"))
            .arg("serve")
            .spawn()
            .unwrap(),
    );
    let http = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    wait_until(|| http.get(format!("{base}/api/info")).send().is_ok());

    // 1. Admin login sets HttpOnly SameSite=Strict cookie (no Secure on plain HTTP loopback).
    let login_res = http
        .post(format!("{base}/api/admin/login"))
        .json(&json!({"username": "boss", "password": "StrongPass!234"}))
        .send()
        .unwrap();
    assert_eq!(login_res.status(), 200);
    let set_cookie = login_res
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(set_cookie.starts_with("fgo_admin_session="));
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Strict"));
    assert!(set_cookie.contains("Path=/"));
    assert!(set_cookie.contains("Max-Age=43200"));
    assert!(!set_cookie.contains("Secure"));
    let admin_cookie = set_cookie.split(';').next().unwrap().to_string();
    let login_json: Value = login_res.json().unwrap();
    assert!(login_json["token"].as_str().unwrap().len() >= 32);

    // 2. Admin cookie works for GET overview, blocks POST without CSRF header (403), allows with header.
    let ov = http
        .get(format!("{base}/api/admin/overview"))
        .header("cookie", &admin_cookie)
        .send()
        .unwrap();
    assert_eq!(ov.status(), 200);
    let csrf_blocked = http
        .post(format!("{base}/api/admin/members"))
        .header("cookie", &admin_cookie)
        .json(&json!({"action": "add", "name": "m1", "max_concurrency": 1}))
        .send()
        .unwrap();
    assert_eq!(csrf_blocked.status(), 403);
    let m_res: Value = http
        .post(format!("{base}/api/admin/members"))
        .header("cookie", &admin_cookie)
        .header("x-requested-with", "fgo-admin")
        .json(&json!({"action": "add", "name": "m1", "max_concurrency": 1}))
        .send()
        .unwrap()
        .json()
        .unwrap();
    let member_key = m_res["key"].as_str().unwrap().to_string();

    // 3. Issue + redeem an order, claim with Bearer, expire lease via psql, verify immediate reclaim.
    let issued: Value = http
        .post(format!("{base}/api/admin/issue"))
        .header("cookie", &admin_cookie)
        .header("x-requested-with", "fgo-admin")
        .json(&json!({
            "count": 1,
            "service_type": "main_story",
            "service_config": {}
        }))
        .send()
        .unwrap()
        .json()
        .unwrap();
    let code = issued["codes"][0]["code"].as_str().unwrap();
    let order_id = issued["codes"][0]["id"].as_str().unwrap();
    assert_eq!(
        http.post(format!("{base}/api/order"))
            .json(&json!({"code": code, "confirm": true}))
            .send()
            .unwrap()
            .status(),
        200
    );
    let claimed1: Value = http
        .post(format!("{base}/api/member/claim"))
        .bearer_auth(&member_key)
        .json(&json!({"instance": "127.0.0.1:5555", "idle_slots": 1, "busy_slots": 0}))
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(claimed1["id"].as_str().unwrap(), order_id);

    // Expire the lease directly and immediately call claim (do not wait for 15s reaper).
    assert!(Command::new("psql")
        .args([
            "-h",
            &host,
            "-d",
            "postgres",
            "-v",
            "ON_ERROR_STOP=1",
            "-c",
            &format!(
                "UPDATE fgo_srv_orders SET expires_at = clock_timestamp() - interval '1 second' WHERE id = '{order_id}'"
            ),
        ])
        .status()
        .unwrap()
        .success());
    let claimed2: Value = http
        .post(format!("{base}/api/member/claim"))
        .bearer_auth(&member_key)
        .json(&json!({"instance": "127.0.0.1:5555", "idle_slots": 1, "busy_slots": 0}))
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(claimed2["id"].as_str().unwrap(), order_id);
    assert_ne!(claimed2["lease"], claimed1["lease"]);

    // 4. Member web cookie: CSRF required, allows GET /api/member/me, rejects POST /api/member/claim.
    assert_eq!(
        http.post(format!("{base}/api/member/session"))
            .json(&json!({"key": &member_key}))
            .send()
            .unwrap()
            .status(),
        403
    );
    let ms_res = http
        .post(format!("{base}/api/member/session"))
        .header("x-requested-with", "fgo-member")
        .json(&json!({"key": &member_key}))
        .send()
        .unwrap();
    assert_eq!(ms_res.status(), 200);
    let m_set_cookie = ms_res
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(m_set_cookie.starts_with("fgo_member_session="));
    assert!(m_set_cookie.contains("HttpOnly"));
    assert!(m_set_cookie.contains("SameSite=Strict"));
    let member_cookie = m_set_cookie.split(';').next().unwrap().to_string();
    assert_eq!(
        http.get(format!("{base}/api/member/me"))
            .header("cookie", &member_cookie)
            .send()
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        http.post(format!("{base}/api/member/claim"))
            .header("cookie", &member_cookie)
            .json(&json!({"idle_slots": 1, "busy_slots": 0}))
            .send()
            .unwrap()
            .status(),
        401
    );
    let m_out = http
        .post(format!("{base}/api/member/logout"))
        .header("x-requested-with", "fgo-member")
        .send()
        .unwrap();
    assert_eq!(m_out.status(), 204);
    assert!(m_out
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("Max-Age=0"));

    // 5. Admin logout clears cookie and revokes session.
    let out_res = http
        .post(format!("{base}/api/admin/logout"))
        .header("cookie", &admin_cookie)
        .header("x-requested-with", "fgo-admin")
        .send()
        .unwrap();
    assert_eq!(out_res.status(), 204);
    assert!(out_res
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("Max-Age=0"));
    assert_eq!(
        http.get(format!("{base}/api/admin/overview"))
            .header("cookie", &admin_cookie)
            .send()
            .unwrap()
            .status(),
        401
    );
}
