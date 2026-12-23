//! Full CLI + HTTP + database test. Only touches a private Unix socket and fresh PGDATA.
use reqwest::blocking::Client;
use serde_json::{json, Value};
use std::{
    net::TcpListener,
    process::{Child, Command, Stdio},
    thread,
    time::Duration,
};
use uuid::Uuid;

struct Database(tempfile::TempDir);

impl Database {
    fn start() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("fgo-")
            .tempdir_in("/tmp")
            .unwrap();
        let data = dir.path().join("db");
        assert!(Command::new("initdb")
            .args(["--no-locale", "-E", "UTF8", "-A", "trust", "-D"])
            .arg(&data)
            .stdout(Stdio::null())
            .status()
            .unwrap()
            .success());
        assert!(Command::new("pg_ctl")
            .arg("-D")
            .arg(&data)
            .arg("-l")
            .arg(dir.path().join("log"))
            .arg("-o")
            .arg(format!(
                "-k {} -c listen_addresses=''",
                dir.path().display()
            ))
            .args(["-w", "start"])
            .status()
            .unwrap()
            .success());
        Self(dir)
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        let _ = Command::new("pg_ctl")
            .arg("-D")
            .arg(self.0.path().join("db"))
            .args(["-m", "fast", "-w", "stop"])
            .status();
    }
}

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "requires local initdb, pg_ctl and psql"]
fn dispatch_end_to_end() {
    let db = Database::start();
    let dsn = format!("host={} dbname=postgres", db.0.path().display());
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let base = format!("http://127.0.0.1:{port}/api");
    let key = Uuid::new_v4().to_string();
    let cli = |cmd: &str| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_fgo-dispatch"));
        c.env("FGO_DATABASE_URL", &dsn)
            .env("FGO_MODE", "demo")
            .env_remove("FGO_ADMIN_TOKEN")
            .env_remove("FGO_POOL")
            .env("FGO_PORT", port.to_string())
            .env("FGO_WORKER_TOKEN", &key)
            .arg(cmd);
        c
    };
    let issue = || {
        let result = cli("issue").output().unwrap();
        assert!(result.status.success());
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    };
    let code = issue();
    let spare = issue();
    let http = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let server = || {
        let p = Process(cli("serve").spawn().unwrap());
        for _ in 0..100 {
            if http.get(format!("{base}/info")).send().is_ok() {
                return p;
            }
            thread::sleep(Duration::from_millis(100));
        }
        panic!("server did not start");
    };
    let first = server();
    let order = |data: Value| {
        http.post(format!("{base}/order"))
            .json(&data)
            .send()
            .unwrap()
    };
    let read = |code: &str| order(json!({"code":code})).json::<Value>().unwrap();
    let submit = |code: &str, n: u32| {
        order(json!({"code":code,"runs":n}))
            .json::<Value>()
            .unwrap()
    };
    let post = |path: &str| {
        http.post(format!("{base}/{path}"))
            .bearer_auth(&key)
            .header("x-fgo-profile", "demo")
    };
    let claim = || post("claim").send().unwrap().json::<Value>().unwrap();
    assert_eq!(order(json!({"code":code})).status(), 404);
    assert_eq!(order(json!({"code":code,"runs":4})).status(), 400);
    assert_eq!(
        order(json!({"code":code,"runs":1,"password":"junk"})).status(),
        422
    );
    assert_eq!(
        http.post(format!("{base}/claim")).send().unwrap().status(),
        401
    );
    assert_eq!(submit(&code, 3), submit(&code, 1));
    assert_eq!(read(&code)["runs"], 3);
    submit(&spare, 2);
    let mut claimed = thread::scope(|s| {
        let a = s.spawn(claim);
        let b = s.spawn(claim);
        [a.join().unwrap(), b.join().unwrap()]
            .into_iter()
            .filter(|v| !v.is_null())
            .collect::<Vec<_>>()
    });
    assert_eq!(claimed.len(), 1);
    let job = claimed.pop().unwrap();
    assert_eq!(job["id"], read(&code)["id"]);
    let report = |done: u32, state: &str, lease: &Value| {
        post("report")
            .json(&json!({
                "id":job["id"], "lease":lease,"done":done,"state":state
            }))
            .send()
            .unwrap()
            .status()
    };
    let lease = &job["lease"];
    assert_eq!(report(1, "running", &json!(Uuid::new_v4())), 409);
    assert_eq!(report(2, "running", lease), 409);
    assert_eq!(report(1, "running", lease), 204);
    assert_eq!(report(0, "running", lease), 409);
    assert_eq!(report(1, "completed", lease), 409);
    drop(first);
    let _restarted = server();
    assert_eq!(read(&code)["done"], 1);
    assert!(claim().is_null());
    assert!(Command::new("psql")
        .arg(&dsn)
        .args([
            "-X",
            "-v",
            "ON_ERROR_STOP=1",
            "-c",
            "UPDATE fgo_orders SET expires_at=now() WHERE state='running'"
        ])
        .status()
        .unwrap()
        .success());
    assert_eq!(report(2, "running", lease), 409);
    wait_until(|| read(&code)["state"] == "review");
    assert!(claim().is_null());
    assert!(cli("release")
        .arg(job["id"].as_str().unwrap())
        .status()
        .unwrap()
        .success());
    assert_eq!(read(&code)["state"], "closed");
    let third = issue();
    submit(&third, 1);
    let _worker = Process(cli("worker").spawn().unwrap());
    wait_until(|| read(&spare)["done"] == 1);
    assert_eq!(read(&third)["state"], "queued");
    wait_until(|| read(&third)["state"] == "completed");
    assert_eq!(read(&spare)["state"], "completed");
    assert_eq!(read(&spare)["done"], 2);
    assert_eq!(read(&third)["done"], 1);
}

fn wait_until(f: impl Fn() -> bool) {
    for _ in 0..120 {
        if f() {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
    panic!("order did not reach expected state");
}

#[test]
#[ignore = "requires local initdb, pg_ctl and psql"]
fn dual_pool_isolates_accounts_and_devices() {
    const A: &str = "Tiramisu64";
    const B: &str = "Tiramisu64_1";
    let db = Database::start();
    let dsn = format!("host={} dbname=postgres", db.0.path().display());
    let config = db.0.path().join("pool.json");
    let sample = include_str!("../pool.example.json");
    std::fs::write(&config, sample).unwrap();
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let base = format!("http://127.0.0.1:{port}/api");
    let token = Uuid::new_v4().to_string();
    let cli = |cmd: &str| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_fgo-dispatch"));
        c.env("FGO_DATABASE_URL", &dsn)
            .env("FGO_MODE", "demo")
            .env_remove("FGO_ADMIN_TOKEN")
            .env("FGO_POOL", &config)
            .env("FGO_PORT", port.to_string())
            .env("FGO_WORKER_TOKEN", &token)
            .arg(cmd);
        c
    };
    let sql = |query: &str| {
        let out = Command::new("psql")
            .arg(&dsn)
            .args(["-XAt", "-v", "ON_ERROR_STOP=1", "-c", query])
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out.stderr);
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let issue = |alias: &str| {
        let out = cli("issue").arg(alias).output().unwrap();
        assert!(out.status.success(), "{:?}", out.stderr);
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    assert!(!cli("issue").output().unwrap().status.success());
    assert!(!cli("issue")
        .arg("unknown")
        .output()
        .unwrap()
        .status
        .success());
    let c1 = issue("player_c");
    let c2 = issue("player_c");
    let a = issue("player_a");
    let b = issue("player_b");
    let profile = sql("SELECT DISTINCT profile FROM fgo_orders");
    let http = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let serve = || {
        let server = Process(cli("serve").spawn().unwrap());
        wait_until(|| http.get(format!("{base}/info")).send().is_ok());
        server
    };
    let post = |path: &str, slot: &str| {
        http.post(format!("{base}/{path}"))
            .bearer_auth(&token)
            .header("x-fgo-profile", &profile)
            .header("x-fgo-instance", slot)
    };
    let claim = |slot: &str| {
        post("claim", slot)
            .send()
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .unwrap()
    };
    let order = |value: Value| {
        http.post(format!("{base}/order"))
            .json(&value)
            .send()
            .unwrap()
    };
    let read = |code: &str| order(json!({"code":code})).json::<Value>().unwrap();
    let queue = |code: &str| {
        order(json!({"code":code,"runs":1}))
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .unwrap()
    };
    let report = |slot: &str, job: &Value| {
        post("report", slot)
            .json(&json!({
                "id":job["id"],"lease":job["lease"],"state":"completed","done":1
            }))
            .send()
            .unwrap()
            .status()
    };
    let first = serve();
    let info = http
        .get(format!("{base}/info"))
        .send()
        .unwrap()
        .text()
        .unwrap();
    assert!(!info.contains("player_") && !info.contains("示例"));
    assert_eq!(read(&c1), json!({"account":"player_c","state":"unused"}));
    assert!(claim(A).is_null());
    assert_eq!(
        order(json!({"code":c1,"account":"player_a","runs":1})).status(),
        422
    );
    assert_eq!(post("claim", "other").send().unwrap().status(), 403);
    assert_eq!(queue(&c1)["account"], "player_c");
    queue(&c2);
    let (x, y) = thread::scope(|s| {
        let x = s.spawn(|| claim(A));
        let y = s.spawn(|| claim(B));
        (x.join().unwrap(), y.join().unwrap())
    });
    assert_ne!(x.is_null(), y.is_null());
    let (busy, free, job) = if x.is_null() { (B, A, y) } else { (A, B, x) };
    assert_eq!(job["id"], read(&c1)["id"]);
    assert_eq!(job["assignment"]["instance"], busy);
    assert_eq!(read(&c2)["state"], "queued");
    assert_eq!(report(free, &job), 409);
    drop(first);
    let second = serve();
    assert!(claim(A).is_null() && claim(B).is_null());
    sql("UPDATE fgo_orders SET expires_at=now() WHERE state='running'");
    wait_until(|| read(&c1)["state"] == "review");
    assert_eq!(report(busy, &job), 409);
    let (blocked, other) = if busy == A { (&a, &b) } else { (&b, &a) };
    queue(blocked);
    queue(other);
    assert!(claim(busy).is_null());
    let spare = claim(free);
    assert_eq!(spare["id"], read(other)["id"]);
    assert_eq!(report(free, &spare), 204);
    assert!(claim(free).is_null());
    assert_eq!(read(blocked)["state"], "queued");
    assert!(cli("release")
        .arg(job["id"].as_str().unwrap())
        .status()
        .unwrap()
        .success());
    assert_eq!(read(&c1)["state"], "closed");
    let recovered = claim(free);
    assert_eq!(recovered["id"], read(&c2)["id"]);
    assert_eq!(report(free, &recovered), 204);
    assert!(claim(free).is_null());
    let held = claim(busy);
    assert_eq!(held["id"], read(blocked)["id"]);
    assert_eq!(report(busy, &held), 204);

    // One actual Worker process must run the two demo jobs concurrently.
    let pa = issue("player_a");
    let pb = issue("player_b");
    let again = issue("player_a");
    queue(&pa);
    queue(&again);
    queue(&pb);
    let worker = Process(
        cli("worker")
            .env_remove("FGO_DATABASE_URL")
            .spawn()
            .unwrap(),
    );
    wait_until(|| read(&pa)["state"] == "running" && read(&pb)["state"] == "running");
    assert_eq!(read(&again)["state"], "queued");
    assert_eq!(
        sql("SELECT count(DISTINCT instance) FROM fgo_orders WHERE state='running'"),
        "2"
    );
    wait_until(|| read(&again)["state"] == "completed" && read(&pb)["state"] == "completed");
    assert_eq!(read(&pa)["done"], 1);
    drop(worker);
    drop(second);

    // Reusing an alias for another nickname must not transfer existing orders.
    let unused = issue("player_a");
    let pending = issue("player_a");
    let before = serve();
    queue(&pending);
    drop(before);
    std::fs::write(&config, sample.replace("示例甲", "其他昵称")).unwrap();
    let _after = serve();
    assert_eq!(order(json!({"code":unused,"runs":1})).status(), 409);
    assert!(claim(A).is_null());
    assert_eq!(read(&pending)["state"], "queued");
}

#[test]
#[ignore = "requires local initdb and pg_ctl"]
fn admin_bulk_issuance() {
    let db = Database::start();
    let dsn = format!("host={} dbname=postgres", db.0.path().display());
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let base = format!("http://127.0.0.1:{port}");
    let worker = Uuid::new_v4().to_string();
    let admin = Uuid::new_v4().to_string();
    let cli = |cmd: &str| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_fgo-dispatch"));
        c.env("FGO_DATABASE_URL", &dsn)
            .env("FGO_MODE", "demo")
            .env_remove("FGO_POOL")
            .env_remove("FGO_ADMIN_TOKEN")
            .env("FGO_PORT", port.to_string())
            .env("FGO_WORKER_TOKEN", &worker)
            .arg(cmd);
        c
    };
    let http = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let start = |cmd: &mut Command| {
        let p = Process(cmd.spawn().unwrap());
        wait_until(|| http.get(format!("{base}/api/info")).send().is_ok());
        p
    };
    let dashboard = |query: &str| http.get(format!("{base}/api/admin/overview{query}"));
    let overview = |query: &str| {
        let response = dashboard(query)
            .bearer_auth(&admin)
            .send()
            .unwrap()
            .error_for_status()
            .unwrap();
        assert_eq!(response.headers()["cache-control"], "no-store");
        response.json::<Value>().unwrap()
    };
    let issue = |data: Value| http.post(format!("{base}/api/admin/issue")).json(&data);
    let create = |data: Value| issue(data).bearer_auth(&admin).send().unwrap();
    let disabled = start(&mut cli("serve"));
    assert_eq!(
        http.get(format!("{base}/admin")).send().unwrap().status(),
        404
    );
    assert_eq!(dashboard("").send().unwrap().status(), 404);
    assert_eq!(create(json!({"count":1})).status(), 404);
    drop(disabled);
    for bad in [&worker[..], "short"] {
        assert!(!cli("serve")
            .env("FGO_ADMIN_TOKEN", bad)
            .output()
            .unwrap()
            .status
            .success());
    }
    let single = start(cli("serve").env("FGO_ADMIN_TOKEN", &admin));
    assert_eq!(dashboard("").send().unwrap().status(), 401);
    assert_eq!(
        dashboard("").bearer_auth(&worker).send().unwrap().status(),
        401
    );
    assert_eq!(issue(json!({"count":1})).send().unwrap().status(), 401);
    assert_eq!(
        issue(json!({"count":1}))
            .bearer_auth(&worker)
            .send()
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        http.post(format!("{base}/api/claim"))
            .bearer_auth(&admin)
            .header("x-fgo-profile", "demo")
            .send()
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        create(json!({"account":"player_a","count":1})).status(),
        400
    );
    let one = create(json!({"count":1})).json::<Value>().unwrap();
    assert_eq!(one["codes"].as_array().unwrap().len(), 1);
    assert_eq!(overview("")["counts"]["unused"], 1);
    drop(single);

    let pool = concat!(env!("CARGO_MANIFEST_DIR"), "/pool.example.json");
    let _server = start(
        cli("serve")
            .env("FGO_ADMIN_TOKEN", &admin)
            .env("FGO_POOL", pool),
    );
    assert_eq!(overview("")["counts"]["unused"], 0);
    for data in [
        json!({"count":1}),
        json!({"account":"other","count":1}),
        json!({"account":"player_b","count":0}),
        json!({"account":"player_b","count":101}),
    ] {
        assert_eq!(create(data).status(), 400);
    }
    assert_eq!(
        create(json!({"account":"player_b","count":2,"runs":1})).status(),
        422
    );
    let batch = create(json!({"account":"player_b","count":100}))
        .json::<Value>()
        .unwrap();
    let codes = batch["codes"].as_array().unwrap();
    assert_eq!(codes.len(), 100);
    assert_eq!(
        codes
            .iter()
            .map(|v| Uuid::parse_str(v.as_str().unwrap()).unwrap())
            .collect::<std::collections::HashSet<_>>()
            .len(),
        100
    );
    let data = overview("");
    assert_eq!(data["counts"]["unused"], 100);
    assert_eq!(data["counts"]["queued"], 0);
    assert_eq!(data["accounts"].as_array().unwrap().len(), 3);
    assert_eq!(data["orders"].as_array().unwrap().len(), 25);
    assert_eq!(data["more"], true);
    assert_eq!(overview("?state=unused&page=3")["more"], false);
    assert_eq!(
        dashboard("?state=bogus")
            .bearer_auth(&admin)
            .send()
            .unwrap()
            .status(),
        400
    );
    let raw = data.to_string();
    for forbidden in ["示例", "code_hash", "account_key", "lease", &admin, &worker] {
        assert!(!raw.contains(forbidden));
    }
    assert!(data["orders"]
        .as_array()
        .unwrap()
        .iter()
        .all(|o| codes.contains(&o["id"])));
    let order = |data: Value| {
        http.post(format!("{base}/api/order"))
            .json(&data)
            .send()
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .unwrap()
    };
    assert_eq!(
        order(json!({"code":codes[0]})),
        json!({"account":"player_b","state":"unused"})
    );
    let queued = order(json!({"code":codes[0],"runs":1}));
    assert_eq!(queued["id"], codes[0]);
    assert_eq!(overview("?state=queued")["orders"][0]["id"], queued["id"]);
    let _worker = Process(
        cli("worker")
            .env_remove("FGO_DATABASE_URL")
            .env("FGO_POOL", pool)
            .spawn()
            .unwrap(),
    );
    wait_until(|| overview("")["counts"]["completed"] == 1);
    let result = overview("?state=completed");
    assert_eq!(result["counts"]["unused"], 99);
    assert_eq!(result["orders"][0]["instance"], "Tiramisu64_1");
    assert_eq!(result["orders"][0]["done"], 1);
}

#[test]
#[ignore = "requires local initdb and pg_ctl"]
fn admin_account_changes_reach_an_already_running_worker() {
    const A: &str = "Tiramisu64";
    const B: &str = "Tiramisu64_1";
    let db = Database::start();
    let dsn = format!("host={} dbname=postgres", db.0.path().display());
    let path = db.0.path().join("pool.json");
    let original = include_str!("../pool.example.json");
    std::fs::write(&path, original).unwrap();
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let base = format!("http://127.0.0.1:{port}/api");
    let worker = Uuid::new_v4().to_string();
    let key = Uuid::new_v4().to_string();
    let http = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(4))
        .build()
        .unwrap();
    let start = |cmd: &str| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_fgo-dispatch"));
        c.env("FGO_POOL", &path)
            .env("FGO_MODE", "demo")
            .env("FGO_WORKER_TOKEN", &worker)
            .env("FGO_PORT", port.to_string())
            .env_remove("FGO_DATABASE_URL")
            .env_remove("FGO_ADMIN_TOKEN");
        if cmd == "serve" {
            c.env("FGO_ADMIN_TOKEN", &key).env("FGO_DATABASE_URL", &dsn);
        }
        let p = Process(c.arg(cmd).spawn().unwrap());
        wait_until(|| http.get(format!("{base}/info")).send().is_ok());
        p
    };
    let dashboard = || {
        http.get(format!("{base}/admin/overview"))
            .bearer_auth(&key)
            .send()
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .unwrap()
    };
    let post = |route: &str, data: Value| http.post(format!("{base}/{route}")).json(&data);
    let change = |data| {
        post("admin/accounts", data)
            .bearer_auth(&key)
            .send()
            .unwrap()
            .status()
    };
    let issue = || {
        post("admin/issue", json!({"account":"extra","count":1}))
            .bearer_auth(&key)
            .send()
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .unwrap()["codes"][0]
            .clone()
    };
    let queue = |code: Value| {
        post("order", json!({"code":code,"runs":1}))
            .send()
            .unwrap()
            .error_for_status()
            .unwrap()
    };
    let add = json!({"action":"add","alias":"extra","nickname":"本机新昵称","instances":[B]});
    let bind = json!({"action":"bind","alias":"extra","previous":[B],"instances":[A]});
    let first = start("serve");
    assert_eq!(dashboard()["management"]["instances"][0]["online"], false);
    for token in ["", &worker] {
        assert_eq!(
            post("admin/accounts", add.clone())
                .bearer_auth(token)
                .send()
                .unwrap()
                .status(),
            401
        );
    }
    for slots in [json!([]), json!([A, A]), json!(["other"])] {
        let mut bad = add.clone();
        bad["instances"] = slots;
        assert_eq!(change(bad), 400);
    }
    let mut bad = add.clone();
    bad["nickname"] = json!("示例甲");
    assert_eq!(change(bad), 409);
    let mut bad = add.clone();
    bad["password"] = json!("unused");
    assert_eq!(change(bad), 422);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    let client = start("worker");
    wait_until(|| {
        dashboard()["management"]["instances"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["online"] == true)
    });
    assert_eq!(change(add.clone()), 200);
    assert_eq!(change(add), 409);
    let overview = dashboard();
    assert!(!overview.to_string().contains("本机新昵称"));
    assert_eq!(
        overview["management"]["bindings"][3]["instances"],
        json!([B])
    );
    let first_code = issue();
    let old_code = issue();
    queue(first_code);
    assert_eq!(change(bind.clone()), 423);
    wait_until(|| dashboard()["counts"]["running"] == 1);
    assert_eq!(change(bind.clone()), 423);
    let active = dashboard();
    assert_eq!(active["management"]["instances"][1]["account"], "extra");
    assert_eq!(active["management"]["instances"][1]["state"], "running");
    wait_until(|| dashboard()["counts"]["completed"] == 1);
    assert_eq!(change(bind.clone()), 200);
    assert_eq!(change(bind), 412);
    queue(old_code);
    wait_until(|| dashboard()["counts"]["completed"] == 2);
    let completed = dashboard();
    assert_eq!(completed["orders"][0]["instance"], A);
    assert_eq!(completed["orders"][1]["instance"], B);
    drop(client);
    drop(first);
    let _restarted = start("serve");
    assert_eq!(
        dashboard()["management"]["bindings"][3]["instances"],
        json!([A])
    );
    let external = std::fs::read_to_string(&path)
        .unwrap()
        .replace("本机新昵称", "外部变更");
    std::fs::write(&path, &external).unwrap();
    assert_eq!(
        change(json!({"action":"bind","alias":"extra","previous":[A],"instances":[A,B]})),
        412
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), external);
}

#[test]
#[ignore = "requires local initdb and pg_ctl"]
fn admin_release_persists_reason_checks_auth_and_blocks_replay() {
    let db = Database::start();
    let dsn = format!("host={} dbname=postgres", db.0.path().display());
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let base = format!("http://127.0.0.1:{port}/api");
    let worker = Uuid::new_v4().to_string();
    let key = Uuid::new_v4().to_string();
    let http = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(4))
        .build()
        .unwrap();
    let _server = Process(
        Command::new(env!("CARGO_BIN_EXE_fgo-dispatch"))
            .env("FGO_MODE", "demo")
            .env("FGO_DATABASE_URL", &dsn)
            .env("FGO_WORKER_TOKEN", &worker)
            .env("FGO_ADMIN_TOKEN", &key)
            .env("FGO_PORT", port.to_string())
            .arg("serve")
            .spawn()
            .unwrap(),
    );
    wait_until(|| http.get(format!("{base}/info")).send().is_ok());

    let code = http
        .post(format!("{base}/admin/issue"))
        .bearer_auth(&key)
        .json(&json!({"account":null,"count":1}))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .unwrap()["codes"][0]
        .clone();
    http.post(format!("{base}/order"))
        .json(&json!({"code":code,"runs":1}))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap();
    let job = http
        .post(format!("{base}/claim"))
        .bearer_auth(&worker)
        .header("x-fgo-profile", "demo")
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .unwrap();
    let id = job["id"].as_str().unwrap();
    let lease = job["lease"].as_str().unwrap();
    assert_eq!(
        http.post(format!("{base}/report"))
            .bearer_auth(&worker)
            .header("x-fgo-profile", "demo")
            .json(&json!({"id":id,"lease":lease,"done":0,"state":"review","reason":"login_verify_failed:\nblocked"}))
            .send()
            .unwrap()
            .status(),
        204
    );
    let ov = http
        .get(format!("{base}/admin/overview?page=0"))
        .bearer_auth(&key)
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .unwrap();
    assert_eq!(ov["orders"][0]["state"], "review");
    assert_eq!(ov["orders"][0]["reason"], "login_verify_failed: blocked");
    assert_eq!(
        http.post(format!("{base}/admin/release"))
            .bearer_auth(&worker)
            .json(&json!({"id":id}))
            .send()
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        http.post(format!("{base}/admin/release"))
            .bearer_auth(&key)
            .json(&json!({"id":id}))
            .send()
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        http.post(format!("{base}/admin/release"))
            .bearer_auth(&key)
            .json(&json!({"id":id}))
            .send()
            .unwrap()
            .status(),
        409
    );
    assert!(http
        .post(format!("{base}/claim"))
        .bearer_auth(&worker)
        .header("x-fgo-profile", "demo")
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .unwrap()
        .is_null());
}

#[test]
#[ignore = "requires local initdb and pg_ctl"]
fn checkpoints_fence_ap_risk_and_retry_only_remaining_runs() {
    let db = Database::start();
    let dsn = format!("host={} dbname=postgres", db.0.path().display());
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let base = format!("http://127.0.0.1:{port}/api");
    let worker = Uuid::new_v4().to_string();
    let key = Uuid::new_v4().to_string();
    let http = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(4))
        .build()
        .unwrap();
    let _server = Process(
        Command::new(env!("CARGO_BIN_EXE_fgo-dispatch"))
            .env("FGO_MODE", "demo")
            .env("FGO_DATABASE_URL", &dsn)
            .env("FGO_WORKER_TOKEN", &worker)
            .env("FGO_ADMIN_TOKEN", &key)
            .env("FGO_PORT", port.to_string())
            .arg("serve")
            .spawn()
            .unwrap(),
    );
    wait_until(|| http.get(format!("{base}/info")).send().is_ok());

    let code = http
        .post(format!("{base}/admin/issue"))
        .bearer_auth(&key)
        .json(&json!({"account":null,"count":1}))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .unwrap()["codes"][0]
        .clone();
    http.post(format!("{base}/order"))
        .json(&json!({"code":code,"runs":2}))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap();
    let claim = || {
        http.post(format!("{base}/claim"))
            .bearer_auth(&worker)
            .header("x-fgo-profile", "demo")
            .send()
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .unwrap()
    };
    let report = |body: Value| {
        http.post(format!("{base}/report"))
            .bearer_auth(&worker)
            .header("x-fgo-profile", "demo")
            .json(&body)
            .send()
            .unwrap()
            .status()
    };
    let overview = || {
        http.get(format!("{base}/admin/overview?page=0"))
            .bearer_auth(&key)
            .send()
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .unwrap()
    };
    let retry = |id: &str, force: bool| {
        http.post(format!("{base}/admin/retry"))
            .bearer_auth(&key)
            .json(&json!({"id":id,"force_ap_risk":force}))
            .send()
            .unwrap()
            .status()
    };

    // 1. Fail during login (ap_committed=false) -> safe retry allowed.
    let job = claim();
    let id = job["id"].as_str().unwrap().to_string();
    let lease = job["lease"].as_str().unwrap().to_string();
    assert_eq!(
        report(json!({"id":id,"lease":lease,"done":0,"state":"running","phase":"login"})),
        204
    );
    assert_eq!(
        report(json!({"id":id,"lease":lease,"done":0,"state":"review","reason":"login_timeout"})),
        204
    );
    let row = overview()["orders"][0].clone();
    assert_eq!(row["phase"], "login");
    assert_eq!(row["ap_committed"], false);
    assert_eq!(retry(&id, false), 200);

    // 2. Commit sortie -> cannot downgrade ap_committed, cannot safe-retry without force.
    let job = claim();
    let lease = job["lease"].as_str().unwrap().to_string();
    assert_eq!(
        report(json!({"id":id,"lease":lease,"done":0,"state":"running","phase":"sortie","ap_committed":true})),
        204
    );
    assert_eq!(
        report(json!({"id":id,"lease":lease,"done":0,"state":"running","phase":"navigate","ap_committed":false})),
        204
    );
    assert_eq!(
        report(json!({"id":id,"lease":lease,"done":0,"state":"review","reason":"battle_lost"})),
        204
    );
    let row = overview()["orders"][0].clone();
    assert_eq!(row["phase"], "sortie");
    assert_eq!(row["ap_committed"], true);
    assert_eq!(retry(&id, false), 409);
    assert_eq!(retry(&id, true), 200);

    // 3. After run 1 settles (done=1), ap_committed resets so run 2 navigation error retries safely with done=1.
    let job = claim();
    let lease = job["lease"].as_str().unwrap().to_string();
    assert_eq!(
        report(json!({"id":id,"lease":lease,"done":0,"state":"running","phase":"sortie","ap_committed":true})),
        204
    );
    assert_eq!(
        report(json!({"id":id,"lease":lease,"done":1,"state":"running"})),
        204
    );
    assert_eq!(
        report(json!({"id":id,"lease":lease,"done":1,"state":"review","reason":"support_timeout"})),
        204
    );
    let row = overview()["orders"][0].clone();
    assert_eq!(row["phase"], "navigate");
    assert_eq!(row["ap_committed"], false);
    assert_eq!(row["done"], 1);
    assert_eq!(retry(&id, false), 200);

    // 4. Demo worker resumes from job.done == 1 and completes at 2/2.
    let job_preview = claim();
    assert_eq!(job_preview["done"], 1);
    assert_eq!(job_preview["runs"], 2);
    assert_eq!(
        report(json!({"id":id,"lease":job_preview["lease"],"done":1,"state":"review","reason":"resume_check"})),
        204
    );
    assert_eq!(retry(&id, false), 200);
    let _worker = Process(
        Command::new(env!("CARGO_BIN_EXE_fgo-dispatch"))
            .env("FGO_MODE", "demo")
            .env("FGO_WORKER_TOKEN", &worker)
            .env("FGO_PORT", port.to_string())
            .arg("worker")
            .spawn()
            .unwrap(),
    );
    wait_until(|| overview()["counts"]["completed"] == 1);
    let done_row = overview()["orders"][0].clone();
    assert_eq!(done_row["done"], 2);
    assert_eq!(done_row["runs"], 2);
    assert_eq!(done_row["phase"], "completed");
    assert_eq!(done_row["ap_committed"], false);
}
