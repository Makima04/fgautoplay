//! Validated Android application lifecycle helpers (focus check, force-stop, launch, restart).
//!
//! Keeps `adb shell am ...` / `dumpsys window` transport details inside the device layer so
//! scene state machines and service runners never assemble raw shell commands.

use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;

use crate::adb::DeviceError;

pub const FGO_CN_PACKAGE: &str = "com.bilibili.fatego";
const RESTART_SETTLE_DELAY: Duration = Duration::from_millis(800);
const LAUNCH_FOCUS_POLLS: usize = 15;
const LAUNCH_FOCUS_INTERVAL: Duration = Duration::from_secs(1);

/// Strictly validate an Android application package name (`com.example.app`) so shell
/// invocations can never receive unexpected characters or flags.
pub fn validate_android_package(package: &str) -> Result<(), DeviceError> {
    let valid = !package.is_empty()
        && package.contains('.')
        && package.split('.').all(|seg| {
            !seg.is_empty()
                && seg
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        });
    if valid {
        Ok(())
    } else {
        Err(DeviceError::Command("invalid Android package name".into()))
    }
}

/// True when `dumpsys window displays` shows a single `mCurrentFocus=` belonging to `package`.
pub fn is_package_focused(windows_dump: &str, package: &str) -> bool {
    let needle = format!(" {package}/");
    let mut focused = windows_dump
        .lines()
        .filter(|line| line.contains("mCurrentFocus="));
    focused
        .next()
        .is_some_and(|line| line.contains(&needle))
        && focused.next().is_none()
}

fn run_adb_shell(adb: &Path, serial: &str, args: &[&str]) -> Result<String, DeviceError> {
    let out = Command::new(adb)
        .args(["-s", serial, "shell"])
        .args(args)
        .output()?;
    if !out.status.success()
        || [&out.stdout, &out.stderr]
            .iter()
            .any(|s| String::from_utf8_lossy(s).contains("Error:"))
    {
        return Err(DeviceError::Command(format!(
            "adb shell {:?} failed",
            args.first().copied().unwrap_or_default()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Terminate `package` via `am force-stop <package>`.
pub fn force_stop_package(adb: &Path, serial: &str, package: &str) -> Result<(), DeviceError> {
    validate_android_package(package)?;
    run_adb_shell(adb, serial, &["am", "force-stop", package])?;
    Ok(())
}

/// Resolve the launcher activity for `package`, start it, and wait until it owns window focus.
pub fn launch_package(adb: &Path, serial: &str, package: &str) -> Result<(), DeviceError> {
    validate_android_package(package)?;
    let intent = [
        "-a",
        "android.intent.action.MAIN",
        "-c",
        "android.intent.category.LAUNCHER",
    ];
    let resolved = run_adb_shell(
        adb,
        serial,
        &[
            &["cmd", "package", "resolve-activity", "--brief"][..],
            &intent,
            &["-p", package],
        ]
        .concat(),
    )?;
    let mut found = resolved.lines().map(str::trim).filter(|l| {
        l.split_once('/').is_some_and(|(pkg, activity)| {
            pkg == package
                && !activity.is_empty()
                && activity
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_'))
        })
    });
    let component = found
        .next()
        .ok_or_else(|| DeviceError::Command("launcher activity unavailable".into()))?;
    if found.next().is_some() {
        return Err(DeviceError::Command(
            "multiple launcher activities resolved".into(),
        ));
    }
    let result = run_adb_shell(
        adb,
        serial,
        &[
            &["am", "start", "-W", "-n", component][..],
            &intent,
            &["-f", "0x10200000"],
        ]
        .concat(),
    )?;
    if !result.lines().any(|s| s.trim() == "Status: ok") {
        return Err(DeviceError::Command("Android did not confirm launch".into()));
    }
    for _ in 0..LAUNCH_FOCUS_POLLS {
        let windows = run_adb_shell(adb, serial, &["dumpsys", "window", "displays"])?;
        if is_package_focused(&windows, package) {
            return Ok(());
        }
        thread::sleep(LAUNCH_FOCUS_INTERVAL);
    }
    Err(DeviceError::Command(
        "app did not enter foreground".into(),
    ))
}

/// Cold-restart `package` (`am force-stop` -> short settle -> `launch_package`).
pub fn restart_package(adb: &Path, serial: &str, package: &str) -> Result<(), DeviceError> {
    force_stop_package(adb, serial, package)?;
    thread::sleep(RESTART_SETTLE_DELAY);
    launch_package(adb, serial, package)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_android_package_names() {
        assert!(validate_android_package(FGO_CN_PACKAGE).is_ok());
        assert!(validate_android_package("com.example.game_2").is_ok());
        assert!(validate_android_package("").is_err());
        assert!(validate_android_package("nodot").is_err());
        assert!(validate_android_package("com.bilibili.fatego;id").is_err());
        assert!(validate_android_package("com..bad").is_err());
    }

    #[test]
    fn detects_single_focused_package_window() {
        let fgo = "mCurrentFocus=Window{123 u0 com.bilibili.fatego/com.gsc.Login}";
        assert!(is_package_focused(fgo, FGO_CN_PACKAGE));
        let launcher = "mCurrentFocus=Window{123 u0 com.android.launcher3/.Launcher}";
        assert!(!is_package_focused(launcher, FGO_CN_PACKAGE));
        let spoof = "mCurrentFocus=Window{123 u0 evil.com.bilibili.fatego/Main}";
        assert!(!is_package_focused(spoof, FGO_CN_PACKAGE));
        let dup = format!("{fgo}\n{launcher}");
        assert!(!is_package_focused(&dup, FGO_CN_PACKAGE));
    }
}
