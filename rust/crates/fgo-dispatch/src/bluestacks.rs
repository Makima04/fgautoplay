//! Launch only the named BlueStacks Air instance on receipt of an order.
use super::{worker::Progress, Result};
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const CONFIG: &str = "/Users/Shared/Library/Application Support/BlueStacks/bluestacks.conf";
const PLAYER: &str = "/Applications/BlueStacks.app/Contents/MacOS/BlueStacks";
const TIMEOUT: Duration = Duration::from_secs(150);

pub fn check_binding(id: &str, serial: &str) -> Result<()> {
    binding(&fs::read_to_string(CONFIG)?, id, serial).map(|_| ())
}

fn binding(conf: &str, id: &str, serial: &str) -> Result<u16> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err("Invalid BlueStacks instance".into());
    }
    let get = |key: &str| {
        conf.lines()
            .filter_map(|line| line.split_once('='))
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.trim().trim_matches('"'))
    };
    if get("bst.enable_adb_access") != Some("1") {
        return Err("Enable ADB in BlueStacks Air".into());
    }
    let port: u16 = get(&format!("bst.instance.{id}.adb_port"))
        .ok_or("Unknown instance")?
        .parse()?;
    if port == 0 || serial != format!("127.0.0.1:{port}") {
        return Err("Instance and FGO_SERIAL disagree".into());
    }
    for line in conf.lines() {
        if let Some((key, value)) = line.split_once('=') {
            if let Some(other) = key
                .strip_prefix("bst.instance.")
                .and_then(|k| k.strip_suffix(".adb_port"))
            {
                let other = other.trim_end_matches(".status");
                if other != id && value.trim_matches('"').parse() == Ok(port) {
                    return Err("Ambiguous BlueStacks port".into());
                }
            }
        }
    }
    Ok(port)
}

fn running(cmd: &str, id: &str) -> bool {
    let Some(args) = cmd.trim().strip_prefix(PLAYER) else {
        return false;
    };
    if !args.is_empty() && !args.starts_with(' ') {
        return false;
    }
    let mut args = args.split_whitespace();
    while let Some(arg) = args.next() {
        if arg == "--instance" {
            return args.next() == Some(id);
        }
    }
    id == "Tiramisu64"
}

fn output(cmd: &mut Command) -> Result<String> {
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let started = Instant::now();
    while child.try_wait()?.is_none() {
        if started.elapsed() > Duration::from_secs(5) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Boot probe timed out".into());
        }
        thread::sleep(Duration::from_millis(50));
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return Err("Boot probe failed".into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn player_pid(id: &str) -> Result<Option<String>> {
    // Restrict process enumeration to player PIDs. Never read other apps' arguments.
    let list = Command::new("/usr/bin/pgrep")
        .args(["-x", "BlueStacks"])
        .output()?;
    if list.status.code() == Some(1) {
        return Ok(None);
    }
    if !list.status.success() {
        return Err("Cannot inspect player".into());
    }
    for pid in String::from_utf8_lossy(&list.stdout).split_whitespace() {
        let cmd = output(Command::new("/bin/ps").args(["-ww", "-p", pid, "-o", "command="]))?;
        if running(&cmd, id) {
            return Ok(Some(pid.to_string()));
        }
    }
    Ok(None)
}

// A matching process and a live port are insufficient if another instance
// owns that port. Check the listening socket before talking to Android.
fn owns_listener(pid: &str, port: u16) -> bool {
    output(Command::new("/usr/sbin/lsof").args([
        "-nP",
        "-a",
        "-p",
        pid,
        &format!("-iTCP:{port}"),
        "-sTCP:LISTEN",
        "-t",
    ]))
    .is_ok_and(|owner| owner == pid)
}

fn ready(adb: &Path, serial: &str) -> Result<bool> {
    output(Command::new(adb).args(["connect", serial]))?;
    let property =
        output(Command::new(adb).args(["-s", serial, "shell", "getprop", "sys.boot_completed"]))?;
    if property != "1" {
        return Ok(false);
    }
    let package = output(Command::new(adb).args([
        "-s",
        serial,
        "shell",
        "pm",
        "path",
        "com.bilibili.fatego",
    ]))?;
    Ok(package.starts_with("package:"))
}

pub fn ensure(id: &str, serial: &str, adb: &Path, progress: &mut Progress<'_>) -> Result<()> {
    let port = binding(&fs::read_to_string(CONFIG)?, id, serial)?;
    let started = Instant::now();
    if player_pid(id)?.is_none() {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return Err("ADB port occupied without matching BlueStacks instance".into());
        }
        println!("Starting BlueStacks Air {id}");
        output(Command::new("/usr/bin/open").args([
            "-n",
            "/Applications/BlueStacks.app",
            "--args",
            "--instance",
            id,
        ]))?;
    }
    poll_ready(
        || {
            progress.heartbeat()?;
            Ok(started.elapsed() < TIMEOUT)
        },
        || {
            let Some(pid) = player_pid(id)? else {
                return Ok(false);
            };
            if !owns_listener(&pid, port) || !ready(adb, serial).unwrap_or(false) {
                return Ok(false);
            }
            let conf = fs::read_to_string(CONFIG)?;
            binding(&conf, id, serial)?;
            if !conf
                .lines()
                .any(|l| l == format!("bst.instance.{id}.status.adb_port=\"{port}\""))
            {
                return Err("BlueStacks active ADB port differs from binding".into());
            }
            println!("Android ready, FGO installed on {id}");
            Ok(true)
        },
        || thread::sleep(Duration::from_secs(2)),
    )
}

fn poll_ready(
    mut renew: impl FnMut() -> Result<bool>,
    mut probe: impl FnMut() -> Result<bool>,
    mut wait: impl FnMut(),
) -> Result<()> {
    while renew()? {
        if probe()? {
            return Ok(());
        }
        wait();
    }
    Err("BlueStacks, ADB or FGO package not ready within 150 seconds".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    const CONF:&str="bst.enable_adb_access=\"1\"\nbst.instance.Tiramisu64.adb_port=\"5555\"\nbst.instance.Tiramisu64_1.adb_port=\"5565\"";
    #[test]
    fn renews_while_booting_and_aborts_on_expiry() {
        let mut attempts = 0;
        let mut waits = 0;
        poll_ready(
            || Ok(true),
            || {
                attempts += 1;
                Ok(attempts == 3)
            },
            || waits += 1,
        )
        .unwrap();
        assert_eq!(waits, 2);
        assert!(poll_ready(|| Ok(false), || panic!(), || panic!()).is_err());
        assert!(poll_ready(|| Err("lease lost".into()), || panic!(), || panic!()).is_err());
    }
    #[test]
    fn exact_binding_and_conflicts() {
        assert_eq!(binding(CONF, "Tiramisu64", "127.0.0.1:5555").unwrap(), 5555);
        assert_eq!(
            binding(CONF, "Tiramisu64_1", "127.0.0.1:5565").unwrap(),
            5565
        );
        assert!(binding(CONF, "Tiramisu64", "127.0.0.1:5565").is_err());
        assert!(binding(
            &CONF.replace("5565", "5555"),
            "Tiramisu64",
            "127.0.0.1:5555"
        )
        .is_err());
        assert!(binding(CONF, "--instance", "127.0.0.1:5555").is_err());
    }
    #[test]
    fn match_exact_running_instance_including_default() {
        assert!(running(PLAYER, "Tiramisu64"));
        assert!(!running(PLAYER, "Tiramisu64_1"));
        let cmd = format!("{PLAYER} --instance Tiramisu64_1 --restarted");
        assert!(running(&cmd, "Tiramisu64_1"));
        assert!(!running(&cmd, "Tiramisu64"));
        assert!(!running(&cmd, "Tiramisu64_10"));
    }
}
