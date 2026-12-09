//! External emulator / Android touch listener powered by `adb exec-out getevent -lt`.
//!
//! Automatically probes `/dev/input/event*` via `getevent -lp`, detects screen size and
//! display rotation (`0°/90°/180°/270°`), parses Linux evdev Type-B (slot/tracking-id) and
//! Type-A (`BTN_TOUCH`) multi-touch streams, and maps raw driver coordinates into FGO's
//! `1280×720` logical coordinate space.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

use tracing::{info, warn};

use crate::adb::{DeviceError, resolve_adb_binary};
use crate::viewport::Viewport;

/// Movement threshold in `1280×720` logical pixels above which a gesture is flagged as a swipe.
pub const SWIPE_THRESHOLD_PX: f64 = 40.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TouchDeviceInfo {
    pub event_path: String,
    pub name: String,
    pub raw_x_min: i32,
    pub raw_x_max: i32,
    pub raw_y_min: i32,
    pub raw_y_max: i32,
    pub screen_w: u32,
    pub screen_h: u32,
    pub rotation_deg: u16,
}

impl TouchDeviceInfo {
    /// Active display dimensions after applying `rotation_deg` when physical dimensions are portrait.
    pub fn display_dimensions(&self) -> (u32, u32) {
        if matches!(self.rotation_deg, 90 | 270) && self.screen_w < self.screen_h {
            (self.screen_h, self.screen_w)
        } else {
            (self.screen_w.max(1), self.screen_h.max(1))
        }
    }

    pub fn viewport(&self) -> Viewport {
        let (w, h) = self.display_dimensions();
        Viewport::from_frame(w, h)
    }

    /// Map raw evdev touch coordinates `(raw_x, raw_y)` into physical display pixels `(dx, dy)`.
    pub fn raw_to_device(&self, raw_x: i32, raw_y: i32) -> (f64, f64) {
        let span_x = (self.raw_x_max - self.raw_x_min).max(1) as f64;
        let span_y = (self.raw_y_max - self.raw_y_min).max(1) as f64;
        let nx = ((raw_x - self.raw_x_min) as f64 / span_x).clamp(0.0, 1.0);
        let ny = ((raw_y - self.raw_y_min) as f64 / span_y).clamp(0.0, 1.0);
        let (w, h) = self.display_dimensions();
        let (wf, hf) = (w as f64, h as f64);
        match self.rotation_deg {
            90 => (ny * wf, (1.0 - nx) * hf),
            180 => ((1.0 - nx) * wf, (1.0 - ny) * hf),
            270 => ((1.0 - ny) * wf, nx * hf),
            _ => (nx * wf, ny * hf),
        }
    }

    /// Map raw evdev touch coordinates `(raw_x, raw_y)` into FGO's `1280×720` logical canvas.
    pub fn raw_to_logic(&self, raw_x: i32, raw_y: i32) -> (i32, i32) {
        let (dx, dy) = self.raw_to_device(raw_x, raw_y);
        self.viewport().to_logic(dx, dy)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TouchDownEvent {
    pub ts_ms: u64,
    pub raw_x: i32,
    pub raw_y: i32,
    pub lx: i32,
    pub ly: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TouchCompleteEvent {
    pub ts_ms: u64,
    pub raw_x: i32,
    pub raw_y: i32,
    pub lx: i32,
    pub ly: i32,
    pub end_lx: i32,
    pub end_ly: i32,
    pub duration_ms: u64,
    pub is_swipe: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TouchMonitorEvent {
    /// Emitted immediately on finger-DOWN `SYN_REPORT` so callers can snapshot the pre-tap frame.
    Down(TouchDownEvent),
    /// Emitted on finger-UP `SYN_REPORT` with final coordinates, duration, and swipe classification.
    Up(TouchCompleteEvent),
    /// Emitted if the underlying `adb getevent` stream exits unexpectedly or errors out.
    Disconnected(String),
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn parse_min_max(line: &str) -> Option<(i32, i32)> {
    let min = line
        .split("min ")
        .nth(1)?
        .split(|c: char| !c.is_ascii_digit() && c != '-')
        .next()?
        .parse::<i32>()
        .ok()?;
    let max = line
        .split("max ")
        .nth(1)?
        .split(|c: char| !c.is_ascii_digit() && c != '-')
        .next()?
        .parse::<i32>()
        .ok()?;
    if max > min { Some((min, max)) } else { None }
}

/// Parse `adb shell getevent -lp` output and return the best touchscreen input device.
/// Prefers multi-touch (`ABS_MT_POSITION_X` + `ABS_MT_POSITION_Y`), falling back to
/// single-touch (`ABS_X` + `ABS_Y` + `BTN_TOUCH`).
pub fn parse_getevent_lp(output: &str) -> Option<TouchDeviceInfo> {
    #[derive(Default)]
    struct Candidate {
        path: String,
        name: String,
        mt_x: Option<(i32, i32)>,
        mt_y: Option<(i32, i32)>,
        abs_x: Option<(i32, i32)>,
        abs_y: Option<(i32, i32)>,
        has_btn_touch: bool,
    }

    let mut devices: Vec<Candidate> = Vec::new();
    let mut cur: Option<Candidate> = None;

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if let Some(rest) = line.strip_prefix("add device ") {
            if let Some(prev) = cur.take() {
                devices.push(prev);
            }
            if let Some((_, path)) = rest.split_once(':') {
                cur = Some(Candidate {
                    path: path.trim().to_string(),
                    ..Default::default()
                });
            }
            continue;
        }
        let Some(dev) = cur.as_mut() else {
            continue;
        };
        if let Some(rest) = line.strip_prefix("name:") {
            dev.name = rest.trim().trim_matches('"').to_string();
        } else if line.contains("BTN_TOUCH") {
            dev.has_btn_touch = true;
        }
        if line.contains("ABS_MT_POSITION_X") {
            dev.mt_x = parse_min_max(line);
        } else if line.contains("ABS_MT_POSITION_Y") {
            dev.mt_y = parse_min_max(line);
        } else if line.contains("ABS_X") && !line.contains("ABS_MT_") {
            dev.abs_x = parse_min_max(line);
        } else if line.contains("ABS_Y") && !line.contains("ABS_MT_") {
            dev.abs_y = parse_min_max(line);
        }
    }
    if let Some(prev) = cur.take() {
        devices.push(prev);
    }

    let chosen = devices
        .iter()
        .find(|d| d.mt_x.is_some() && d.mt_y.is_some())
        .or_else(|| {
            devices
                .iter()
                .find(|d| d.has_btn_touch && d.abs_x.is_some() && d.abs_y.is_some())
        })?;

    let (x_min, x_max) = chosen.mt_x.or(chosen.abs_x)?;
    let (y_min, y_max) = chosen.mt_y.or(chosen.abs_y)?;
    Some(TouchDeviceInfo {
        event_path: chosen.path.clone(),
        name: chosen.name.clone(),
        raw_x_min: x_min,
        raw_x_max: x_max,
        raw_y_min: y_min,
        raw_y_max: y_max,
        screen_w: 1920,
        screen_h: 1080,
        rotation_deg: 0,
    })
}

/// Parse display size from `wm size` and orientation from `dumpsys display` / `dumpsys input`.
pub fn parse_display_size_and_rotation(wm_size: &str, dumpsys: &str) -> (u32, u32, u16) {
    let parse_wxh = |s: &str| -> Option<(u32, u32)> {
        let tail = s.split(':').nth(1)?.trim();
        let (ws, hs) = tail.split_once('x')?;
        let w = ws.trim().parse::<u32>().ok()?;
        let h = hs
            .trim()
            .split_whitespace()
            .next()?
            .parse::<u32>()
            .ok()?;
        (w > 0 && h > 0).then_some((w, h))
    };

    let mut physical = None;
    let mut override_sz = None;
    for line in wm_size.lines() {
        let t = line.trim();
        if t.starts_with("Override size:") {
            override_sz = parse_wxh(t);
        } else if t.starts_with("Physical size:") {
            physical = parse_wxh(t);
        }
    }
    let (w, h) = override_sz.or(physical).unwrap_or((1920, 1080));

    let mut rot = 0u16;
    for line in dumpsys.lines() {
        let t = line.trim();
        if t.contains("ORIENTATION_90") {
            rot = 90;
            break;
        }
        if t.contains("ORIENTATION_180") {
            rot = 180;
            break;
        }
        if t.contains("ORIENTATION_270") {
            rot = 270;
            break;
        }
        if t.contains("ORIENTATION_0") {
            rot = 0;
            break;
        }
        if let Some(rest) = t.split("mCurrentOrientation=").nth(1) {
            if let Some(digit) = rest.chars().next().and_then(|c| c.to_digit(10)) {
                rot = ((digit % 4) * 90) as u16;
                break;
            }
        }
    }
    (w, h, rot)
}

/// Stateful line-by-line parser for `adb exec-out getevent -lt <event_path>`.
pub struct GeteventParser {
    info: TouchDeviceInfo,
    current_slot: i32,
    /// Persistent per-slot last known raw X/Y (required by evdev Type-B protocol where
    /// unchanged axes are omitted on subsequent touches).
    last_raw_x: Option<i32>,
    last_raw_y: Option<i32>,
    /// Whether slot 0 is currently pressed.
    is_down: bool,
    /// Pending transition within the current `SYN_REPORT` frame.
    pending_down: bool,
    pending_up: bool,
    /// Active touch start telemetry.
    down_ts_ms: u64,
    start_raw_x: i32,
    start_raw_y: i32,
    start_lx: i32,
    start_ly: i32,
    max_dist_px: f64,
}

impl GeteventParser {
    pub fn new(info: TouchDeviceInfo) -> Self {
        Self {
            info,
            current_slot: 0,
            last_raw_x: None,
            last_raw_y: None,
            is_down: false,
            pending_down: false,
            pending_up: false,
            down_ts_ms: 0,
            start_raw_x: 0,
            start_raw_y: 0,
            start_lx: 0,
            start_ly: 0,
            max_dist_px: 0.0,
        }
    }

    pub fn device_info(&self) -> &TouchDeviceInfo {
        &self.info
    }

    /// Parse one line of `getevent -lt` output with caller-supplied wall-clock `wall_ts_ms`.
    pub fn feed_line(&mut self, line: &str, wall_ts_ms: u64) -> Option<TouchMonitorEvent> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return None;
        }
        // Strip optional leading `[   12345.678901]` timestamp bracket.
        let rest = if trimmed.starts_with('[') {
            trimmed.split_once(']')?.1.trim()
        } else {
            trimmed
        };
        // Strip optional `/dev/input/eventX:` prefix if monitoring all devices.
        let rest = if rest.starts_with("/dev/input/") {
            rest.split_once(':')?.1.trim()
        } else {
            rest
        };
        let mut parts = rest.split_whitespace();
        let ev_type = parts.next()?;
        let ev_code = parts.next()?;
        let ev_val = parts.next()?;

        let parse_hex_i32 = |s: &str| -> Option<i32> {
            u32::from_str_radix(s.trim_start_matches("0x"), 16)
                .ok()
                .map(|v| v as i32)
        };

        match ev_type {
            "EV_ABS" | "0003" => match ev_code {
                "ABS_MT_SLOT" | "002f" => {
                    if let Some(slot) = parse_hex_i32(ev_val) {
                        self.current_slot = slot;
                    }
                }
                "ABS_MT_TRACKING_ID" | "0039" if self.current_slot == 0 => {
                    if let Some(tid) = parse_hex_i32(ev_val) {
                        if tid < 0 {
                            self.pending_up = true;
                        } else if !self.is_down {
                            self.pending_down = true;
                        }
                    }
                }
                "ABS_MT_POSITION_X" | "0035" | "ABS_X" | "0000" if self.current_slot == 0 => {
                    if let Some(x) = parse_hex_i32(ev_val) {
                        self.last_raw_x = Some(x);
                    }
                }
                "ABS_MT_POSITION_Y" | "0036" | "ABS_Y" | "0001" if self.current_slot == 0 => {
                    if let Some(y) = parse_hex_i32(ev_val) {
                        self.last_raw_y = Some(y);
                    }
                }
                _ => {}
            },
            "EV_KEY" | "0001" => {
                if matches!(ev_code, "BTN_TOUCH" | "014a") {
                    match ev_val {
                        "DOWN" | "00000001" => {
                            if !self.is_down {
                                self.pending_down = true;
                            }
                        }
                        "UP" | "00000000" => {
                            self.pending_up = true;
                        }
                        _ => {}
                    }
                }
            }
            "EV_SYN" | "0000" if matches!(ev_code, "SYN_REPORT" | "0000") => {
                return self.flush_syn_report(wall_ts_ms);
            }
            _ => {}
        }
        None
    }

    fn flush_syn_report(&mut self, wall_ts_ms: u64) -> Option<TouchMonitorEvent> {
        // Fast tap where both DOWN and UP land inside one SYN_REPORT: emit Down then complete on next,
        // or if already down, finish cleanly.
        if self.pending_down && !self.is_down {
            self.pending_down = false;
            if let (Some(rx), Some(ry)) = (self.last_raw_x, self.last_raw_y) {
                let (lx, ly) = self.info.raw_to_logic(rx, ry);
                self.is_down = true;
                self.down_ts_ms = wall_ts_ms;
                self.start_raw_x = rx;
                self.start_raw_y = ry;
                self.start_lx = lx;
                self.start_ly = ly;
                self.max_dist_px = 0.0;
                if self.pending_up {
                    // Single-frame tap: keep `pending_up` cleared and emit `Down` now; next SYN
                    // won't arrive, so callers relying on `Up` also get handled cleanly below.
                    self.pending_up = false;
                    self.is_down = false;
                    return Some(TouchMonitorEvent::Up(TouchCompleteEvent {
                        ts_ms: wall_ts_ms,
                        raw_x: rx,
                        raw_y: ry,
                        lx,
                        ly,
                        end_lx: lx,
                        end_ly: ly,
                        duration_ms: 0,
                        is_swipe: false,
                    }));
                }
                return Some(TouchMonitorEvent::Down(TouchDownEvent {
                    ts_ms: wall_ts_ms,
                    raw_x: rx,
                    raw_y: ry,
                    lx,
                    ly,
                }));
            }
        }

        if self.is_down {
            if let (Some(rx), Some(ry)) = (self.last_raw_x, self.last_raw_y) {
                let (lx, ly) = self.info.raw_to_logic(rx, ry);
                let dist = (((lx - self.start_lx) as f64).powi(2)
                    + ((ly - self.start_ly) as f64).powi(2))
                .sqrt();
                if dist > self.max_dist_px {
                    self.max_dist_px = dist;
                }
            }
        }

        if self.pending_up {
            self.pending_up = false;
            if self.is_down {
                self.is_down = false;
                let end_raw_x = self.last_raw_x.unwrap_or(self.start_raw_x);
                let end_raw_y = self.last_raw_y.unwrap_or(self.start_raw_y);
                let (end_lx, end_ly) = self.info.raw_to_logic(end_raw_x, end_raw_y);
                let end_dist = (((end_lx - self.start_lx) as f64).powi(2)
                    + ((end_ly - self.start_ly) as f64).powi(2))
                .sqrt();
                let is_swipe = self.max_dist_px.max(end_dist) > SWIPE_THRESHOLD_PX;
                return Some(TouchMonitorEvent::Up(TouchCompleteEvent {
                    ts_ms: wall_ts_ms,
                    raw_x: self.start_raw_x,
                    raw_y: self.start_raw_y,
                    lx: self.start_lx,
                    ly: self.start_ly,
                    end_lx,
                    end_ly,
                    duration_ms: wall_ts_ms.saturating_sub(self.down_ts_ms),
                    is_swipe,
                }));
            }
        }
        None
    }
}

/// Probe the connected Android device/emulator to discover its touchscreen `/dev/input/event*`
/// node, raw axis bounds, display resolution, and active screen orientation.
pub fn probe_touch_device(
    serial: &str,
    project_root: Option<&Path>,
) -> Result<TouchDeviceInfo, DeviceError> {
    let adb_bin = resolve_adb_binary(project_root);
    let lp_out = Command::new(&adb_bin)
        .args(["-s", serial, "shell", "getevent", "-lp"])
        .output()?;
    if !lp_out.status.success() {
        return Err(DeviceError::Command(format!(
            "getevent -lp failed: {}",
            String::from_utf8_lossy(&lp_out.stderr).trim()
        )));
    }
    let lp_text = String::from_utf8_lossy(&lp_out.stdout);
    let mut info = parse_getevent_lp(&lp_text).ok_or_else(|| {
        DeviceError::Connection("未在设备上找到支持 ABS_MT_POSITION_X/Y 的触控输入节点".into())
    })?;

    let wm_out = Command::new(&adb_bin)
        .args(["-s", serial, "shell", "wm", "size"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let dump_out = Command::new(&adb_bin)
        .args([
            "-s",
            serial,
            "shell",
            "dumpsys input | grep -E 'Orientation:|mCurrentOrientation=' | head -n 12",
        ])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let (w, h, rot) = parse_display_size_and_rotation(&wm_out, &dump_out);
    info.screen_w = w;
    info.screen_h = h;
    info.rotation_deg = rot;
    Ok(info)
}

/// Background `adb exec-out getevent -lt` touch event monitor.
pub struct AdbTouchMonitor {
    info: TouchDeviceInfo,
    running: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    join: Option<JoinHandle<()>>,
}

impl AdbTouchMonitor {
    /// Probe the device and spawn the background `getevent -lt` reader thread.
    pub fn start(
        serial: &str,
        project_root: Option<&Path>,
    ) -> Result<(Self, mpsc::Receiver<TouchMonitorEvent>), DeviceError> {
        let info = probe_touch_device(serial, project_root)?;
        let adb_bin = resolve_adb_binary(project_root);
        let mut child = Command::new(&adb_bin)
            .args(["-s", serial, "exec-out", "getevent", "-lt", &info.event_path])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;

        let stdout = child.stdout.take().ok_or_else(|| {
            DeviceError::Command("failed to capture getevent stdout pipe".into())
        })?;
        let running = Arc::new(AtomicBool::new(true));
        let running_bg = Arc::clone(&running);
        let child_slot = Arc::new(Mutex::new(Some(child)));
        let (tx, rx) = mpsc::channel();
        let parser_info = info.clone();

        info!(
            serial = %serial,
            node = %info.event_path,
            name = %info.name,
            raw_x = %format!("{}..{}", info.raw_x_min, info.raw_x_max),
            raw_y = %format!("{}..{}", info.raw_y_min, info.raw_y_max),
            screen = %format!("{}x{}@{}deg", info.screen_w, info.screen_h, info.rotation_deg),
            "adb_touch_monitor_started"
        );

        let join = thread::spawn(move || {
            let mut parser = GeteventParser::new(parser_info);
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            while running_bg.load(Ordering::Acquire) {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) => {
                        if running_bg.load(Ordering::Acquire) {
                            let _ = tx.send(TouchMonitorEvent::Disconnected(
                                "getevent 输出流已结束（设备断开或 ADB 重启）".into(),
                            ));
                        }
                        break;
                    }
                    Ok(_) => {
                        let ts = now_unix_ms();
                        if let Some(ev) = parser.feed_line(&line, ts) {
                            if tx.send(ev).is_err() {
                                break;
                            }
                        }
                    }
                    Err(err) => {
                        if running_bg.load(Ordering::Acquire) {
                            warn!(error = %err, "getevent read failed");
                            let _ = tx.send(TouchMonitorEvent::Disconnected(format!(
                                "读取 getevent 失败: {err}"
                            )));
                        }
                        break;
                    }
                }
            }
        });

        Ok((
            Self {
                info,
                running,
                child: child_slot,
                join: Some(join),
            },
            rx,
        ))
    }

    pub fn device_info(&self) -> &TouchDeviceInfo {
        &self.info
    }

    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Release);
        if let Ok(mut guard) = self.child.lock() {
            if let Some(mut child) = guard.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for AdbTouchMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLUESTACKS_GETEVENT_LP: &str = r#"
add device 1: /dev/input/event2
  name:     "BlueStacks Virtual Touch"
  events:
    KEY (0001): BTN_MOUSE             BTN_RIGHT             BTN_MIDDLE            BTN_TOUCH
    ABS (0003): ABS_MT_SLOT           : value 0, min 0, max 15, fuzz 0, flat 0, resolution 0
                ABS_MT_POSITION_X     : value 0, min 0, max 32767, fuzz 0, flat 0, resolution 0
                ABS_MT_POSITION_Y     : value 0, min 0, max 32767, fuzz 0, flat 0, resolution 0
                ABS_MT_TRACKING_ID    : value 0, min 0, max 65535, fuzz 0, flat 0, resolution 0
add device 2: /dev/input/event1
  name:     "AT Translated Set 2 keyboard"
  events:
    KEY (0001): KEY_ESC
"#;

    #[test]
    fn parses_bluestacks_getevent_lp_and_maps_four_orientations() {
        let mut info = parse_getevent_lp(BLUESTACKS_GETEVENT_LP).expect("parse touch node");
        assert_eq!(info.event_path, "/dev/input/event2");
        assert_eq!(info.name, "BlueStacks Virtual Touch");
        assert_eq!((info.raw_x_min, info.raw_x_max), (0, 32767));
        assert_eq!((info.raw_y_min, info.raw_y_max), (0, 32767));

        let (w, h, rot) = parse_display_size_and_rotation(
            "Physical size: 1920x1080\n",
            "        Orientation: ORIENTATION_0\n",
        );
        info.screen_w = w;
        info.screen_h = h;
        info.rotation_deg = rot;

        // Center of 0..32767 maps cleanly to (640, 360) in logical 1280x720.
        let (cx, cy) = info.raw_to_logic(16384, 16384);
        assert!((cx - 640).abs() <= 1 && (cy - 360).abs() <= 1, "center=({cx},{cy})");

        // ATTACK button at logical (1130, 600) -> raw (~28927, ~27306)
        let (ax, ay) = info.raw_to_logic(28927, 27306);
        assert!((ax - 1130).abs() <= 2 && (ay - 600).abs() <= 2, "attack=({ax},{ay})");

        // Portrait physical screen (1080x1920) rotated 90deg -> landscape 1920x1080.
        // Touching raw (0, 32767) under 90deg CCW lands at bottom-right (1279, 719).
        info.screen_w = 1080;
        info.screen_h = 1920;
        info.rotation_deg = 90;
        assert_eq!(info.display_dimensions(), (1920, 1080));
        assert_eq!(info.raw_to_logic(0, 32767), (1279, 719));

        // Under 270deg CW, raw (0, 32767) lands at top-left (0, 0).
        info.rotation_deg = 270;
        assert_eq!(info.raw_to_logic(0, 32767), (0, 0));

        // Under 180deg, raw (0, 0) lands at (1279, 719).
        info.screen_w = 1920;
        info.screen_h = 1080;
        info.rotation_deg = 180;
        assert_eq!(info.raw_to_logic(0, 0), (1279, 719));
    }

    #[test]
    fn parses_mt_type_b_tap_and_swipe_events() {
        let info = TouchDeviceInfo {
            event_path: "/dev/input/event2".into(),
            name: "BlueStacks Virtual Touch".into(),
            raw_x_min: 0,
            raw_x_max: 32767,
            raw_y_min: 0,
            raw_y_max: 32767,
            screen_w: 1920,
            screen_h: 1080,
            rotation_deg: 0,
        };
        let mut parser = GeteventParser::new(info);

        // 1. Tap near center (0x4000 = 16384 -> ~640, 360)
        assert!(parser
            .feed_line("[  100.000000] EV_ABS       ABS_MT_TRACKING_ID   00000001", 1000)
            .is_none());
        assert!(parser
            .feed_line("[  100.000000] EV_ABS       ABS_MT_POSITION_X    00004000", 1000)
            .is_none());
        assert!(parser
            .feed_line("[  100.000000] EV_ABS       ABS_MT_POSITION_Y    00004000", 1000)
            .is_none());
        assert!(parser
            .feed_line("[  100.000000] EV_KEY       BTN_TOUCH            DOWN", 1000)
            .is_none());
        let down = parser
            .feed_line("[  100.000000] EV_SYN       SYN_REPORT           00000000", 1000)
            .expect("Down event");
        match down {
            TouchMonitorEvent::Down(d) => {
                assert!((d.lx - 640).abs() <= 1 && (d.ly - 360).abs() <= 1);
            }
            other => panic!("expected Down, got {other:?}"),
        }

        assert!(parser
            .feed_line("[  100.080000] EV_ABS       ABS_MT_TRACKING_ID   ffffffff", 1080)
            .is_none());
        assert!(parser
            .feed_line("[  100.080000] EV_KEY       BTN_TOUCH            UP", 1080)
            .is_none());
        let up = parser
            .feed_line("[  100.080000] EV_SYN       SYN_REPORT           00000000", 1080)
            .expect("Up event");
        match up {
            TouchMonitorEvent::Up(u) => {
                assert!(!u.is_swipe);
                assert_eq!(u.duration_ms, 80);
                assert!((u.lx - 640).abs() <= 1 && (u.ly - 360).abs() <= 1);
            }
            other => panic!("expected Up, got {other:?}"),
        }

        // 2. Second tap at same X (evdev omits unchanged ABS_MT_POSITION_X) dragged downward -> swipe
        parser.feed_line("[  101.000000] EV_ABS ABS_MT_TRACKING_ID 00000002", 2000);
        parser.feed_line("[  101.000000] EV_ABS ABS_MT_POSITION_Y  00002000", 2000);
        let down2 = parser
            .feed_line("[  101.000000] EV_SYN SYN_REPORT 00000000", 2000)
            .expect("second Down retains cached X");
        if let TouchMonitorEvent::Down(d) = down2 {
            assert!((d.lx - 640).abs() <= 1);
            assert!(d.ly < 200);
        } else {
            panic!("expected Down");
        }
        parser.feed_line("[  101.150000] EV_ABS ABS_MT_POSITION_Y  00006000", 2150);
        parser.feed_line("[  101.150000] EV_SYN SYN_REPORT 00000000", 2150);
        parser.feed_line("[  101.200000] EV_ABS ABS_MT_TRACKING_ID ffffffff", 2200);
        let up2 = parser
            .feed_line("[  101.200000] EV_SYN SYN_REPORT 00000000", 2200)
            .expect("swipe Up");
        match up2 {
            TouchMonitorEvent::Up(u) => {
                assert!(u.is_swipe, "vertical drag > 40px must be flagged as swipe");
                assert!(u.end_ly > u.ly + 200);
            }
            other => panic!("expected Up, got {other:?}"),
        }
    }

    #[test]
    #[ignore = "requires live ADB device at 127.0.0.1:5555 (run with --ignored --nocapture)"]
    fn live_probe_touch_device_reads_connected_emulator() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let info = probe_touch_device("127.0.0.1:5555", Some(&root)).expect("probe live emulator");
        assert!(info.event_path.starts_with("/dev/input/event"));
        assert!(info.raw_x_max > info.raw_x_min);
        assert!(info.raw_y_max > info.raw_y_min);
        assert!(info.screen_w >= 1280 && info.screen_h >= 720);
        println!("Live probed touch device: {info:?}");
    }
}
