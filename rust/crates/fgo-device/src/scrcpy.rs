//! High-speed `scrcpy-server` streaming & control backend implementing `DeviceIo`.
//!
//! Architecture:
//! - Pushes local `scrcpy-server` to `/data/local/tmp/scrcpy-server.jar` via ADB once.
//! - On macOS, decodes raw Annex-B H.264 in-process using Apple VideoToolbox hardware
//!   acceleration (`1920×1080` native HD frame + hardware-downscaled `1280×720` logical frame).
//! - On non-macOS (or if VideoToolbox initialization fails), seamlessly falls back to `ffmpeg`
//!   (`-f h264 -> rgb24`) at `1280×720`.
//! - Sends native 32-byte `INJECT_TOUCH_EVENT` packets over the scrcpy control socket for 3-8ms taps/swipes.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use image::{RgbImage, RgbaImage};
use tracing::{info, warn};

use crate::adb::{DeviceError, DeviceIo, resolve_adb_binary};
#[cfg(target_os = "macos")]
use crate::scrcpy_hybrid::{
    HybridMessage, HybridPhase, PacketOutcome, read_hybrid_message, validate_handshake,
};
use crate::scrcpy_hybrid::{
    DEFAULT_DEMAND_TIMEOUT, HYBRID_SERVER_VERSION, HybridCommand, HybridPolicy, HybridState,
    LeaseAction, REMOTE_HYBRID_SERVER_PATH, TOUCH_BURST_DURATION, is_bluestacks_prop,
    is_loopback_serial, resolve_scrcpy_hybrid_server,
};
use crate::viewport::Viewport;
#[cfg(target_os = "macos")]
use crate::vt::{SharedPixelBuffer, VtH264Decoder, pixel_buffer_to_rgb_pair};

const SCRCPY_LOCAL_PORT: u16 = 27183;
const REMOTE_SERVER_PATH: &str = "/data/local/tmp/scrcpy-server.jar";

const SC_CONTROL_MSG_TYPE_INJECT_TOUCH_EVENT: u8 = 2;
const AMOTION_EVENT_ACTION_DOWN: u8 = 0;
const AMOTION_EVENT_ACTION_UP: u8 = 1;
const AMOTION_EVENT_ACTION_MOVE: u8 = 2;

/// Active H.264 decoder backend used by `ScrcpyDevice`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrcpyDecoderKind {
    VideoToolbox,
    Ffmpeg,
}

/// Decoded frame stored in the shared live slot.
/// On macOS VideoToolbox, stores a zero-copy IOSurface-backed `SharedPixelBuffer` (`420f`);
/// CPU RGBA / `1280×720` logical RGB readback happens lazily only when requested.
#[derive(Clone)]
enum StoredFrame {
    #[cfg(target_os = "macos")]
    PixelBuffer(SharedPixelBuffer),
    LogicalRgb(Arc<RgbImage>),
}

fn rgb_to_rgba_owned(rgb: &RgbImage) -> RgbaImage {
    let (w, h) = rgb.dimensions();
    let src = rgb.as_raw();
    let mut rgba = Vec::with_capacity((w as usize) * (h as usize) * 4);
    for px in src.chunks_exact(3) {
        rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
    }
    RgbaImage::from_raw(w, h, rgba).expect("rgb_to_rgba_owned buffer length")
}

impl StoredFrame {
    fn to_rgba(&self) -> Option<Arc<RgbaImage>> {
        match self {
            #[cfg(target_os = "macos")]
            StoredFrame::PixelBuffer(pb) => pb.to_rgba().map(Arc::new),
            StoredFrame::LogicalRgb(rgb) => Some(Arc::new(rgb_to_rgba_owned(rgb))),
        }
    }

    fn to_hd_rgb(&self) -> Option<Arc<RgbImage>> {
        match self {
            #[cfg(target_os = "macos")]
            StoredFrame::PixelBuffer(pb) => pb.to_rgb().map(Arc::new),
            StoredFrame::LogicalRgb(rgb) => Some(Arc::clone(rgb)),
        }
    }

    fn to_logical_rgb(&self) -> Option<Arc<RgbImage>> {
        match self {
            #[cfg(target_os = "macos")]
            StoredFrame::PixelBuffer(pb) => pb.to_logical_rgb().map(Arc::new),
            StoredFrame::LogicalRgb(rgb) => Some(Arc::clone(rgb)),
        }
    }

    fn to_pair(&self) -> Option<(Arc<RgbImage>, Arc<RgbImage>)> {
        match self {
            #[cfg(target_os = "macos")]
            StoredFrame::PixelBuffer(pb) => pixel_buffer_to_rgb_pair(pb),
            StoredFrame::LogicalRgb(rgb) => Some((Arc::clone(rgb), Arc::clone(rgb))),
        }
    }
}

type FrameSlot = Arc<Mutex<Option<StoredFrame>>>;

/// Build a standard 32-byte scrcpy v2+/v3+ `INJECT_TOUCH_EVENT` binary packet.
pub fn encode_touch_event(
    action: u8,
    x: i32,
    y: i32,
    screen_w: u16,
    screen_h: u16,
) -> [u8; 32] {
    let mut buf = [0u8; 32];
    buf[0] = SC_CONTROL_MSG_TYPE_INJECT_TOUCH_EVENT;
    buf[1] = action;
    // pointer_id = -1 (generic virtual finger)
    buf[2..10].copy_from_slice(&(-1i64).to_be_bytes());
    buf[10..14].copy_from_slice(&x.to_be_bytes());
    buf[14..18].copy_from_slice(&y.to_be_bytes());
    buf[18..20].copy_from_slice(&screen_w.to_be_bytes());
    buf[20..22].copy_from_slice(&screen_h.to_be_bytes());
    let pressure: u16 = if action == AMOTION_EVENT_ACTION_UP {
        0
    } else {
        0xFFFF
    };
    buf[22..24].copy_from_slice(&pressure.to_be_bytes());
    // Generic virtual finger touch events use action_button = 0, buttons = 0.
    buf[24..28].copy_from_slice(&0u32.to_be_bytes());
    buf[28..32].copy_from_slice(&0u32.to_be_bytes());
    buf
}

/// Parse `scrcpy 3.1 <...>` version header into `"3.1"`.
pub fn parse_scrcpy_version(output: &str) -> Option<String> {
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("scrcpy ") {
            let ver = rest.split_whitespace().next()?;
            if ver.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                return Some(ver.to_string());
            }
        }
    }
    None
}

pub fn resolve_scrcpy_server(project_root: Option<&Path>) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(root) = project_root {
        candidates.push(root.join("tools").join("scrcpy-server"));
    }
    candidates.push(PathBuf::from("/opt/homebrew/share/scrcpy/scrcpy-server"));
    candidates.push(PathBuf::from("/usr/local/share/scrcpy/scrcpy-server"));
    candidates.into_iter().find(|p| p.is_file())
}

pub fn resolve_ffmpeg_binary() -> Option<PathBuf> {
    for p in ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"] {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    Command::new("ffmpeg")
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()
        .filter(|s| s.success())
        .map(|_| PathBuf::from("ffmpeg"))
}

pub fn resolve_scrcpy_version(server_path: &Path) -> String {
    for bin in ["/opt/homebrew/bin/scrcpy", "/usr/local/bin/scrcpy", "scrcpy"] {
        if let Ok(out) = Command::new(bin).arg("--version").output() {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                if let Some(ver) = parse_scrcpy_version(&text) {
                    return ver;
                }
            }
        }
    }
    if let Some(fname) = server_path.file_name().and_then(|s| s.to_str()) {
        if let Some(v) = fname.strip_prefix("scrcpy-server-v") {
            return v.to_string();
        }
    }
    "3.1".to_string()
}

pub fn ffmpeg_decoder_args() -> &'static [&'static str] {
    // `-probesize 32 -analyzeduration 0` prevents ffmpeg from buffering 5MB before emitting frame 1.
    // Do NOT pass `-fflags nobuffer` with `-f h264 -i pipe:0`: on FFmpeg 9+ it discards packets
    // consumed during `avformat_find_stream_info` (the initial SPS/PPS/IDR keyframe) on an
    // unseekable pipe, leaving the H.264 decoder unable to decode any P-frames until the next IDR.
    &[
        "-hide_banner",
        "-loglevel",
        "error",
        "-probesize",
        "32",
        "-analyzeduration",
        "0",
        "-flags",
        "low_delay",
        "-threads",
        "1",
        "-f",
        "h264",
        "-i",
        "pipe:0",
        "-flush_packets",
        "1",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgb24",
        "pipe:1",
    ]
}

fn spawn_stderr_drain(stderr: std::process::ChildStderr, buf: Arc<Mutex<String>>) {
    thread::spawn(move || {
        let mut stderr = stderr;
        let mut tmp = [0u8; 512];
        while let Ok(n) = stderr.read(&mut tmp) {
            if n == 0 {
                break;
            }
            if let Ok(mut s) = buf.lock() {
                if s.len() < 2048 {
                    s.push_str(&String::from_utf8_lossy(&tmp[..n]));
                }
            }
        }
    });
}

/// Callback invoked by the decoder thread whenever a new frame is published.
type FrameWakeSlot = Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>;
/// Callback invoked when the active capture mode changes (e.g. demand <-> continuous 15fps or fallback).
type TransportCb = Arc<dyn Fn(String) + Send + Sync>;

struct HybridShared {
    state: HybridState,
    desired_cmd: HybridCommand,
    desired_gen: u64,
    sent_gen: u64,
    stopped: bool,
    failed: Option<String>,
    last_frame: Option<StoredFrame>,
    satisfied_req_id: Option<u32>,
}

impl HybridShared {
    fn queue_command(&mut self, cmd: HybridCommand) {
        self.desired_cmd = cmd;
        self.desired_gen += 1;
    }
}

struct HybridRuntime {
    shared: Arc<(Mutex<HybridShared>, Condvar)>,
    writer: Arc<Mutex<TcpStream>>,
    shutdown: TcpStream,
    reader_join: Option<JoinHandle<()>>,
    lease_join: Option<JoinHandle<()>>,
}

/// Flush the latest queued command in strict generation order while holding `writer`,
/// preventing out-of-order Pause/Continuous races between caller and lease threads.
fn flush_latest_hybrid_cmd(
    shared: &Arc<(Mutex<HybridShared>, Condvar)>,
    writer: &Arc<Mutex<TcpStream>>,
) -> Result<(), std::io::Error> {
    let mut sock = writer
        .lock()
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::Other, "hybrid writer poisoned"))?;
    let cmd_opt = {
        let mut guard = shared.0.lock().map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::Other, "hybrid state poisoned")
        })?;
        if guard.stopped || guard.desired_gen == guard.sent_gen {
            None
        } else {
            guard.sent_gen = guard.desired_gen;
            Some(guard.desired_cmd)
        }
    };
    if let Some(cmd) = cmd_opt {
        sock.write_all(&cmd.encode())?;
        sock.flush()?;
    }
    Ok(())
}

impl HybridRuntime {
    fn shutdown_and_join(&mut self) {
        {
            if let Ok(mut g) = self.shared.0.lock() {
                g.stopped = true;
            }
            self.shared.1.notify_all();
        }
        let _ = self.shutdown.shutdown(Shutdown::Both);
        if let Some(j) = self.lease_join.take() {
            let _ = j.join();
        }
        if let Some(j) = self.reader_join.take() {
            let _ = j.join();
        }
    }
}

fn notify_frame_wake(slot: &FrameWakeSlot) {
    let cb = slot.lock().ok().and_then(|g| g.as_ref().map(Arc::clone));
    if let Some(cb) = cb {
        cb();
    }
}

/// Read-only shared handle to the live decoded Scrcpy frame buffer.
/// Allows the GUI to render at full stream FPS independently of the AI tick loop.
#[derive(Clone)]
pub struct ScrcpyFrameStream {
    latest_frame: FrameSlot,
    frame_seq: Arc<AtomicU64>,
    running: Arc<AtomicBool>,
    on_frame: FrameWakeSlot,
}

impl ScrcpyFrameStream {
    /// Monotonically increasing sequence number incremented on every decoded frame.
    pub fn seq(&self) -> u64 {
        self.frame_seq.load(Ordering::Acquire)
    }

    /// Zero-copy IOSurface-backed `SharedPixelBuffer` (`420f`) for GPUI Metal `surface()` rendering.
    #[cfg(target_os = "macos")]
    pub fn latest_pixel_buffer(&self) -> Option<(u64, SharedPixelBuffer)> {
        let seq = self.frame_seq.load(Ordering::Acquire);
        let stored = self.latest_frame.lock().ok()?.clone()?;
        match stored {
            StoredFrame::PixelBuffer(pb) => Some((seq, pb)),
            StoredFrame::LogicalRgb(_) => None,
        }
    }

    /// Latest native HD RGBA frame (lazily read back from IOSurface on macOS VideoToolbox).
    pub fn latest_rgba(&self) -> Option<(u64, Arc<RgbaImage>)> {
        let seq = self.frame_seq.load(Ordering::Acquire);
        let stored = self.latest_frame.lock().ok()?.clone()?;
        Some((seq, stored.to_rgba()?))
    }

    /// Latest decoded `1280×720` logical RGB frame (lazily derived on VideoToolbox).
    pub fn latest(&self) -> Option<(u64, Arc<RgbImage>)> {
        let seq = self.frame_seq.load(Ordering::Acquire);
        let stored = self.latest_frame.lock().ok()?.clone()?;
        Some((seq, stored.to_logical_rgb()?))
    }

    /// Latest native HD RGB frame (lazily derived on VideoToolbox).
    pub fn latest_hd(&self) -> Option<(u64, Arc<RgbImage>)> {
        let seq = self.frame_seq.load(Ordering::Acquire);
        let stored = self.latest_frame.lock().ok()?.clone()?;
        Some((seq, stored.to_hd_rgb()?))
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    /// Register a lightweight wakeup callback invoked whenever a new decoded frame arrives.
    pub fn set_on_frame<F>(&self, cb: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        if let Ok(mut guard) = self.on_frame.lock() {
            *guard = Some(Arc::new(cb));
        }
    }

    /// Remove any previously registered frame wakeup callback.
    pub fn clear_on_frame(&self) {
        if let Ok(mut guard) = self.on_frame.lock() {
            *guard = None;
        }
    }
}

/// Select the source budget before launching scrcpy-server. Changing profiles
/// requires a fresh connection, so recording never inherits an idle limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoProfile {
    Idle,
    Battle,
    Utility,
    Recording,
}

impl VideoProfile {
    fn supports_hybrid(self) -> bool {
        matches!(self, Self::Battle | Self::Utility)
    }

    fn hybrid_video_settings(self) -> (u32, u32, u32) {
        (1920, 16_000_000, 15)
    }

    fn video_settings(self, use_vt: bool) -> (u32, u32, u32) {
        let fps = match self {
            Self::Idle => 5,
            Self::Battle => 15,
            Self::Utility => 10,
            Self::Recording => 60,
        };
        if use_vt && self != Self::Idle {
            (1920, 16_000_000, fps)
        } else {
            (1280, 8_000_000, fps.min(30))
        }
    }
}

pub struct ScrcpyDevice {
    adb_bin: PathBuf,
    profile: VideoProfile,
    hybrid_policy: HybridPolicy,
    hybrid_disabled_for_session: bool,
    hybrid_fallback_reason: Option<String>,
    demand_timeout: Duration,
    serial: String,
    project_root: Option<PathBuf>,
    port: u16,
    viewport: Option<Viewport>,
    stream_w: u32,
    stream_h: u32,
    max_fps: u32,
    decoder_kind: ScrcpyDecoderKind,
    latest_frame: FrameSlot,
    frame_seq: Arc<AtomicU64>,
    on_frame: FrameWakeSlot,
    on_transport: Option<TransportCb>,
    rx_diag: Arc<Mutex<(usize, Vec<u8>)>>,
    ffmpeg_err: Arc<Mutex<String>>,
    running: Arc<AtomicBool>,
    session_running: Arc<AtomicBool>,
    hybrid: Option<HybridRuntime>,
    control: Option<TcpStream>,
    server_child: Option<Child>,
    ffmpeg_child: Option<Child>,
}

impl ScrcpyDevice {
    pub fn new(serial: impl Into<String>, project_root: Option<&Path>) -> Self {
        let adb_bin = resolve_adb_binary(project_root);
        Self {
            adb_bin,
            profile: VideoProfile::Recording,
            hybrid_policy: HybridPolicy::AutoLocalBlueStacks,
            hybrid_disabled_for_session: false,
            hybrid_fallback_reason: None,
            demand_timeout: DEFAULT_DEMAND_TIMEOUT,
            serial: serial.into(),
            project_root: project_root.map(Path::to_path_buf),
            port: SCRCPY_LOCAL_PORT,
            viewport: None,
            stream_w: 1280,
            stream_h: 720,
            max_fps: 60,
            decoder_kind: ScrcpyDecoderKind::Ffmpeg,
            latest_frame: Arc::new(Mutex::new(None)),
            frame_seq: Arc::new(AtomicU64::new(0)),
            on_frame: Arc::new(Mutex::new(None)),
            on_transport: None,
            rx_diag: Arc::new(Mutex::new((0, Vec::new()))),
            ffmpeg_err: Arc::new(Mutex::new(String::new())),
            running: Arc::new(AtomicBool::new(false)),
            session_running: Arc::new(AtomicBool::new(false)),
            hybrid: None,
            control: None,
            server_child: None,
            ffmpeg_child: None,
        }
    }

    pub fn for_profile(
        serial: impl Into<String>,
        root: Option<&Path>,
        profile: VideoProfile,
    ) -> Self {
        let mut device = Self::new(serial, root);
        device.profile = profile;
        device
    }

    pub fn for_idle_preview(serial: impl Into<String>, root: Option<&Path>) -> Self {
        Self::for_profile(serial, root, VideoProfile::Idle)
    }

    pub fn set_hybrid_policy(&mut self, policy: HybridPolicy) {
        self.hybrid_policy = policy;
    }

    pub fn set_demand_timeout(&mut self, timeout: Duration) {
        self.demand_timeout = timeout;
    }

    pub fn set_on_transport<F>(&mut self, cb: F)
    where
        F: Fn(String) + Send + Sync + 'static,
    {
        self.on_transport = Some(Arc::new(cb));
    }

    pub fn is_hybrid_active(&self) -> bool {
        self.hybrid.is_some()
    }

    pub fn hybrid_fallback_reason(&self) -> Option<&str> {
        self.hybrid_fallback_reason.as_deref()
    }

    fn emit_transport(&self, label: String) {
        if let Some(cb) = &self.on_transport {
            cb(label);
        }
    }

    /// Returns a clonable handle to the live decoded frame buffer for high-FPS GUI preview.
    pub fn frame_stream(&self) -> ScrcpyFrameStream {
        ScrcpyFrameStream {
            latest_frame: Arc::clone(&self.latest_frame),
            frame_seq: Arc::clone(&self.frame_seq),
            running: Arc::clone(&self.running),
            on_frame: Arc::clone(&self.on_frame),
        }
    }

    pub fn decoder_kind(&self) -> ScrcpyDecoderKind {
        self.decoder_kind
    }

    /// Human-readable transport badge for GUI display (e.g. `"SCRCPY · 按需 1080p"`).
    pub fn transport_label(&self) -> String {
        if let Some(hy) = &self.hybrid {
            if let Ok(g) = hy.shared.0.lock() {
                return g.state.mode_label().to_string();
            }
            return "SCRCPY · 按需 1080p".to_string();
        }
        let dec = match self.decoder_kind {
            ScrcpyDecoderKind::VideoToolbox => "VT",
            ScrcpyDecoderKind::Ffmpeg => "FFmpeg",
        };
        if self.hybrid_fallback_reason.is_some() {
            return format!("SCRCPY · {dec} {}p (回退连续)", self.stream_h);
        }
        match self.profile {
            VideoProfile::Idle | VideoProfile::Recording => {
                format!("SCRCPY · {dec} {}p {}fps", self.stream_h, self.max_fps)
            }
            VideoProfile::Battle | VideoProfile::Utility => {
                format!("SCRCPY · {dec} {}p", self.stream_h)
            }
        }
    }

    fn is_local_bluestacks(&self) -> bool {
        if !is_loopback_serial(&self.serial) {
            return false;
        }
        let out = Command::new(&self.adb_bin)
            .args([
                "-s",
                &self.serial,
                "shell",
                "getprop",
                "ro.bst.ime_listener_port",
            ])
            .output();
        match out {
            Ok(res) if res.status.success() => {
                is_bluestacks_prop(&String::from_utf8_lossy(&res.stdout))
            }
            _ => false,
        }
    }

    pub fn connect(&mut self) -> Result<(), DeviceError> {
        self.stop_streams();

        if self.serial.contains(':') && !self.serial.starts_with("emulator-") {
            let _ = Command::new(&self.adb_bin)
                .args(["connect", &self.serial])
                .output();
        }

        let try_hybrid = cfg!(target_os = "macos")
            && self.profile.supports_hybrid()
            && self.hybrid_policy == HybridPolicy::AutoLocalBlueStacks
            && !self.hybrid_disabled_for_session
            && resolve_scrcpy_hybrid_server(self.project_root.as_deref()).is_some()
            && self.is_local_bluestacks();

        if try_hybrid {
            #[cfg(target_os = "macos")]
            match self.connect_hybrid() {
                Ok(()) => return Ok(()),
                Err(err) => {
                    let reason = format!("hybrid startup failed: {err}");
                    warn!(serial = %self.serial, reason = %reason, "falling back to stock scrcpy");
                    self.hybrid_fallback_reason = Some(reason);
                    self.hybrid_disabled_for_session = true;
                    self.stop_session_only();
                }
            }
        }

        let res = self.connect_stock();
        if res.is_err() {
            self.running.store(false, Ordering::SeqCst);
        }
        res
    }

    fn connect_stock(&mut self) -> Result<(), DeviceError> {
        let server_path = resolve_scrcpy_server(self.project_root.as_deref()).ok_or_else(|| {
            DeviceError::Connection(
                "未找到 scrcpy-server（请执行 `brew install scrcpy`）".into(),
            )
        })?;
        let version = resolve_scrcpy_version(&server_path);

        // Prefer in-process VideoToolbox hardware decoding on macOS; fall back to ffmpeg.
        #[cfg(target_os = "macos")]
        let vt_decoder = match VtH264Decoder::new() {
            Ok(dec) => Some(dec),
            Err(e) => {
                warn!(error = %e, "VideoToolbox init failed, falling back to ffmpeg");
                None
            }
        };
        #[cfg(not(target_os = "macos"))]
        let vt_decoder: Option<()> = None;

        let use_vt = vt_decoder.is_some();
        let ffmpeg_bin = if !use_vt {
            Some(resolve_ffmpeg_binary().ok_or_else(|| {
                DeviceError::Connection(
                    "未找到 ffmpeg（请执行 `brew install scrcpy ffmpeg`）".into(),
                )
            })?)
        } else {
            None
        };

        // 1. Push stock scrcpy-server jar to device.
        let push = Command::new(&self.adb_bin)
            .args([
                "-s",
                &self.serial,
                "push",
                &server_path.display().to_string(),
                REMOTE_SERVER_PATH,
            ])
            .output()?;
        if !push.status.success() {
            return Err(DeviceError::Connection(format!(
                "adb push scrcpy-server 失败: {}",
                String::from_utf8_lossy(&push.stderr).trim()
            )));
        }

        // 2. Forward local TCP port to scrcpy abstract socket.
        let fwd_spec = format!("tcp:{}", self.port);
        let fwd = Command::new(&self.adb_bin)
            .args(["-s", &self.serial, "forward", &fwd_spec, "localabstract:scrcpy"])
            .output()?;
        if !fwd.status.success() {
            return Err(DeviceError::Connection(format!(
                "adb forward 失败: {}",
                String::from_utf8_lossy(&fwd.stderr).trim()
            )));
        }

        // 2.5. Best-effort cleanup of any leftover scrcpy-server process on device.
        let _ = Command::new(&self.adb_bin)
            .args([
                "-s",
                &self.serial,
                "shell",
                "pkill -f com.genymobile.scrcpy.Server 2>/dev/null || true",
            ])
            .output();

        // 3. Launch stock scrcpy-server on device (raw Annex-B H.264, control enabled).
        let (max_size, bit_rate, max_fps) = self.profile.video_settings(use_vt);
        self.max_fps = max_fps;
        let server_cmd = format!(
            "CLASSPATH={REMOTE_SERVER_PATH} app_process / com.genymobile.scrcpy.Server {version} \
             tunnel_forward=true audio=false control=true video_codec=h264 max_size={max_size} \
             video_bit_rate={bit_rate} max_fps={max_fps} send_device_meta=false \
             send_frame_meta=false video_codec_options=repeat-previous-frame-after:long=100000"
        );
        let mut server_child = Command::new(&self.adb_bin)
            .args(["-s", &self.serial, "shell", &server_cmd])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;

        let server_err_buf = Arc::new(Mutex::new(String::new()));
        if let Some(stderr) = server_child.stderr.take() {
            spawn_stderr_drain(stderr, Arc::clone(&server_err_buf));
        }
        self.server_child = Some(server_child);

        // 4. Connect video & control sockets (with short retry while server binds).
        let addr = format!("127.0.0.1:{}", self.port);
        let mut video_stream = None;
        for _ in 0..30 {
            if let Some(child) = self.server_child.as_mut() {
                if let Ok(Some(status)) = child.try_wait() {
                    thread::sleep(Duration::from_millis(50));
                    let err_detail = server_err_buf
                        .lock()
                        .map(|s| s.trim().to_string())
                        .unwrap_or_default();
                    let suffix = if err_detail.is_empty() {
                        format!("exit={status}")
                    } else {
                        format!("exit={status}, stderr={err_detail}")
                    };
                    return Err(DeviceError::Connection(format!(
                        "scrcpy-server (v{version}) 启动后异常退出 ({suffix})"
                    )));
                }
            }
            if let Ok(mut s) = TcpStream::connect(&addr) {
                let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
                let mut dummy = [0u8; 1];
                if s.read_exact(&mut dummy).is_ok() {
                    video_stream = Some(s);
                    break;
                }
            }
            thread::sleep(Duration::from_millis(100));
        }
        let mut video_stream = video_stream.ok_or_else(|| {
            let err_detail = server_err_buf
                .lock()
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            if err_detail.is_empty() {
                DeviceError::Connection(format!("连接 scrcpy-server (v{version}) 视频通道超时"))
            } else {
                DeviceError::Connection(format!(
                    "连接 scrcpy-server (v{version}) 视频通道超时 (stderr={err_detail})"
                ))
            }
        })?;

        let control_stream = TcpStream::connect(&addr).map_err(|e| {
            DeviceError::Connection(format!("连接 scrcpy 控制通道失败: {e}"))
        })?;
        let _ = control_stream.set_nodelay(true);
        self.control = Some(control_stream);

        // 5. Read codec meta:
        //    - scrcpy v2/v3 (12 bytes): [4B codec_id, 4B width, 4B height]
        //    - scrcpy v5+   (16 bytes): [4B codec_id, 4B flags (e.g. 0x80000000), 4B width, 4B height]
        let mut meta = [0u8; 12];
        video_stream.read_exact(&mut meta).map_err(|e| {
            DeviceError::Connection(format!("读取 scrcpy codec meta 失败: {e}"))
        })?;
        let mut sw = u32::from_be_bytes(meta[4..8].try_into().unwrap());
        let mut sh = u32::from_be_bytes(meta[8..12].try_into().unwrap());
        if (sw == 0 || sw > 4096) && (1..=4096).contains(&sh) {
            let mut extra = [0u8; 4];
            video_stream.read_exact(&mut extra).map_err(|e| {
                DeviceError::Connection(format!("读取 scrcpy 扩展分辨率失败: {e}"))
            })?;
            sw = sh;
            sh = u32::from_be_bytes(extra);
        }
        if sw == 0 || sh == 0 || sw > 4096 || sh > 4096 {
            return Err(DeviceError::Connection(format!(
                "scrcpy 返回异常分辨率: {sw}x{sh} (raw={meta:02x?})"
            )));
        }
        self.stream_w = sw;
        self.stream_h = sh;
        self.viewport = Some(Viewport::from_frame(sw, sh));
        let _ = video_stream.set_read_timeout(None);

        if let Ok(mut g) = self.latest_frame.lock() {
            *g = None;
        }
        if let Ok(mut d) = self.rx_diag.lock() {
            *d = (0, Vec::new());
        }
        if let Ok(mut e) = self.ffmpeg_err.lock() {
            e.clear();
        }

        let session_running = Arc::new(AtomicBool::new(true));
        self.session_running = Arc::clone(&session_running);
        let running = Arc::clone(&self.running);
        running.store(true, Ordering::SeqCst);

        // 6. Start active decoder pipeline (VideoToolbox in-process or FFmpeg fallback).
        #[cfg(target_os = "macos")]
        if let Some(mut vt) = vt_decoder {
            self.decoder_kind = ScrcpyDecoderKind::VideoToolbox;
            let latest = Arc::clone(&self.latest_frame);
            let seq = Arc::clone(&self.frame_seq);
            let on_frame = Arc::clone(&self.on_frame);
            let diag = Arc::clone(&self.rx_diag);
            let flag = Arc::clone(&session_running);
            let stream_flag = Arc::clone(&running);
            thread::spawn(move || {
                let mut chunk = [0u8; 32 * 1024];
                while flag.load(Ordering::Relaxed) {
                    match video_stream.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if let Ok(mut d) = diag.lock() {
                                d.0 += n;
                                if d.1.len() < 16 {
                                    let need = 16 - d.1.len();
                                    d.1.extend_from_slice(&chunk[..n.min(need)]);
                                }
                            }
                            let decoded = vt.push_annexb(&chunk[..n]);
                            if let Some(last) = decoded.into_iter().last() {
                                if let Ok(mut guard) = latest.lock() {
                                    *guard = Some(StoredFrame::PixelBuffer(last.pixel_buffer));
                                }
                                seq.fetch_add(1, Ordering::Release);
                                notify_frame_wake(&on_frame);
                            }
                        }
                    }
                }
                if flag.swap(false, Ordering::SeqCst) {
                    stream_flag.store(false, Ordering::SeqCst);
                }
            });

            info!(
                serial = %self.serial,
                version = %version,
                stream = format!("{sw}x{sh}"),
                max_fps,
                decoder = "videotoolbox",
                "scrcpy-server connected"
            );
            return Ok(());
        }

        // FFmpeg fallback path (non-macOS or VideoToolbox unavailable).
        self.decoder_kind = ScrcpyDecoderKind::Ffmpeg;
        let ffmpeg_bin = ffmpeg_bin.expect("ffmpeg_bin checked above");
        let mut ffmpeg = Command::new(&ffmpeg_bin)
            .args(ffmpeg_decoder_args())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;

        let mut ff_in = ffmpeg.stdin.take().ok_or_else(|| {
            DeviceError::Connection("ffmpeg stdin pipe unavailable".into())
        })?;
        let mut ff_out = ffmpeg.stdout.take().ok_or_else(|| {
            DeviceError::Connection("ffmpeg stdout pipe unavailable".into())
        })?;
        if let Some(ff_stderr) = ffmpeg.stderr.take() {
            spawn_stderr_drain(ff_stderr, Arc::clone(&self.ffmpeg_err));
        }
        self.ffmpeg_child = Some(ffmpeg);

        // Background feeder thread: scrcpy video socket -> ffmpeg stdin.
        let feed_flag = Arc::clone(&session_running);
        let feed_stream_flag = Arc::clone(&running);
        let diag = Arc::clone(&self.rx_diag);
        thread::spawn(move || {
            let mut chunk = [0u8; 16 * 1024];
            while feed_flag.load(Ordering::Relaxed) {
                match video_stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if let Ok(mut d) = diag.lock() {
                            d.0 += n;
                            if d.1.len() < 16 {
                                let need = 16 - d.1.len();
                                d.1.extend_from_slice(&chunk[..n.min(need)]);
                            }
                        }
                        if ff_in.write_all(&chunk[..n]).is_err() || ff_in.flush().is_err() {
                            break;
                        }
                    }
                }
            }
            if feed_flag.swap(false, Ordering::SeqCst) {
                feed_stream_flag.store(false, Ordering::SeqCst);
            }
        });

        // Background reader thread: ffmpeg stdout -> latest normalized Arc<RgbImage> (zero extra clone).
        let latest = Arc::clone(&self.latest_frame);
        let seq = Arc::clone(&self.frame_seq);
        let on_frame = Arc::clone(&self.on_frame);
        let read_flag = Arc::clone(&session_running);
        let read_stream_flag = Arc::clone(&running);
        let frame_bytes = (sw as usize) * (sh as usize) * 3;
        thread::spawn(move || {
            let vp = Viewport::from_frame(sw, sh);
            let mut buf = vec![0u8; frame_bytes];
            while read_flag.load(Ordering::Relaxed) {
                if ff_out.read_exact(&mut buf).is_err() {
                    break;
                }
                let owned = std::mem::replace(&mut buf, vec![0u8; frame_bytes]);
                if let Some(raw_img) = RgbImage::from_raw(sw, sh, owned) {
                    let norm = Arc::new(vp.normalize_owned(raw_img));
                    if let Ok(mut guard) = latest.lock() {
                        *guard = Some(StoredFrame::LogicalRgb(norm));
                    }
                    seq.fetch_add(1, Ordering::Release);
                    notify_frame_wake(&on_frame);
                }
            }
            if read_flag.swap(false, Ordering::SeqCst) {
                read_stream_flag.store(false, Ordering::SeqCst);
            }
        });

        info!(
            serial = %self.serial,
            version = %version,
            stream = format!("{sw}x{sh}"),
            max_fps,
            decoder = "ffmpeg",
            "scrcpy-server connected"
        );
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn connect_hybrid(&mut self) -> Result<(), DeviceError> {
        let server_path =
            resolve_scrcpy_hybrid_server(self.project_root.as_deref()).ok_or_else(|| {
                DeviceError::Connection("未找到混合采集 scrcpy-server".into())
            })?;
        let mut vt = VtH264Decoder::new().map_err(|e| {
            DeviceError::Connection(format!("VideoToolbox 初始化失败: {e}"))
        })?;

        let push = Command::new(&self.adb_bin)
            .args([
                "-s",
                &self.serial,
                "push",
                &server_path.display().to_string(),
                REMOTE_HYBRID_SERVER_PATH,
            ])
            .output()?;
        if !push.status.success() {
            return Err(DeviceError::Connection(format!(
                "adb push hybrid scrcpy-server 失败: {}",
                String::from_utf8_lossy(&push.stderr).trim()
            )));
        }

        let fwd_spec = format!("tcp:{}", self.port);
        let fwd = Command::new(&self.adb_bin)
            .args(["-s", &self.serial, "forward", &fwd_spec, "localabstract:scrcpy"])
            .output()?;
        if !fwd.status.success() {
            return Err(DeviceError::Connection(format!(
                "adb forward 失败: {}",
                String::from_utf8_lossy(&fwd.stderr).trim()
            )));
        }

        let _ = Command::new(&self.adb_bin)
            .args([
                "-s",
                &self.serial,
                "shell",
                "pkill -f com.genymobile.scrcpy.Server 2>/dev/null || true",
            ])
            .output();

        let (max_size, bit_rate, max_fps) = self.profile.hybrid_video_settings();
        self.max_fps = max_fps;
        let server_cmd = format!(
            "CLASSPATH={REMOTE_HYBRID_SERVER_PATH} app_process / com.genymobile.scrcpy.Server {HYBRID_SERVER_VERSION} \
             tunnel_forward=true audio=false control=true video_codec=h264 max_size={max_size} \
             video_bit_rate={bit_rate} max_fps={max_fps} send_device_meta=false \
             send_frame_meta=true video_encoder=c2.android.avc.encoder"
        );
        let mut server_child = Command::new(&self.adb_bin)
            .args(["-s", &self.serial, "shell", &server_cmd])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;

        let server_err_buf = Arc::new(Mutex::new(String::new()));
        if let Some(stderr) = server_child.stderr.take() {
            spawn_stderr_drain(stderr, Arc::clone(&server_err_buf));
        }
        self.server_child = Some(server_child);

        let addr = format!("127.0.0.1:{}", self.port);
        let mut video_stream = None;
        for _ in 0..30 {
            if let Some(child) = self.server_child.as_mut() {
                if let Ok(Some(status)) = child.try_wait() {
                    thread::sleep(Duration::from_millis(50));
                    let err_detail = server_err_buf
                        .lock()
                        .map(|s| s.trim().to_string())
                        .unwrap_or_default();
                    return Err(DeviceError::Connection(format!(
                        "hybrid scrcpy-server 异常退出 (exit={status}, stderr={err_detail})"
                    )));
                }
            }
            if let Ok(mut s) = TcpStream::connect(&addr) {
                let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
                let mut dummy = [1u8; 1];
                if s.read_exact(&mut dummy).is_ok() && dummy == [0] {
                    video_stream = Some(s);
                    break;
                }
            }
            thread::sleep(Duration::from_millis(100));
        }
        let mut video_stream = video_stream.ok_or_else(|| {
            let err_detail = server_err_buf
                .lock()
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            DeviceError::Connection(format!(
                "连接 hybrid scrcpy-server 视频通道超时 (stderr={err_detail})"
            ))
        })?;
        let _ = video_stream.set_nodelay(true);

        let control_stream = TcpStream::connect(&addr).map_err(|e| {
            DeviceError::Connection(format!("连接 hybrid scrcpy 控制通道失败: {e}"))
        })?;
        let _ = control_stream.set_nodelay(true);
        self.control = Some(control_stream);

        let mut codec_id = [0u8; 4];
        video_stream.read_exact(&mut codec_id).map_err(|e| {
            DeviceError::Connection(format!("读取 hybrid codec id 失败: {e}"))
        })?;
        if &codec_id != b"h264" {
            return Err(DeviceError::Connection(format!(
                "hybrid codec 不匹配: {codec_id:02x?}"
            )));
        }

        let mut handshake = [0u8; 8];
        video_stream.read_exact(&mut handshake).map_err(|e| {
            DeviceError::Connection(format!("读取 hybrid 协议握手失败: {e}"))
        })?;
        validate_handshake(&handshake).map_err(DeviceError::Connection)?;

        let HybridMessage::SessionMeta { width: sw, height: sh, .. } =
            read_hybrid_message(&mut video_stream).map_err(|e| {
                DeviceError::Connection(format!("读取 hybrid 会话元数据失败: {e}"))
            })?
        else {
            return Err(DeviceError::Connection(
                "hybrid 首条消息不是 session meta".into(),
            ));
        };
        let _ = video_stream.set_read_timeout(None);

        let cmd_stream = video_stream.try_clone()?;
        let shutdown_stream = video_stream.try_clone()?;

        self.stream_w = sw;
        self.stream_h = sh;
        self.viewport = Some(Viewport::from_frame(sw, sh));
        self.decoder_kind = ScrcpyDecoderKind::VideoToolbox;

        if let Ok(mut g) = self.latest_frame.lock() {
            *g = None;
        }
        if let Ok(mut d) = self.rx_diag.lock() {
            *d = (0, Vec::new());
        }
        if let Ok(mut e) = self.ffmpeg_err.lock() {
            e.clear();
        }

        let session_running = Arc::new(AtomicBool::new(true));
        self.session_running = Arc::clone(&session_running);
        self.running.store(true, Ordering::SeqCst);

        let shared = Arc::new((
            Mutex::new(HybridShared {
                state: HybridState::new(),
                desired_cmd: HybridCommand::Continuous,
                desired_gen: 0,
                sent_gen: 0,
                stopped: false,
                failed: None,
                last_frame: None,
                satisfied_req_id: None,
            }),
            Condvar::new(),
        ));
        let writer = Arc::new(Mutex::new(cmd_stream));

        // Reader thread: decodes every access unit to keep H.264 refs intact,
        // while strictly gating which frames may satisfy requests or update preview.
        let r_shared = Arc::clone(&shared);
        let r_writer = Arc::clone(&writer);
        let r_latest = Arc::clone(&self.latest_frame);
        let r_seq = Arc::clone(&self.frame_seq);
        let r_on_frame = Arc::clone(&self.on_frame);
        let r_diag = Arc::clone(&self.rx_diag);
        let r_flag = Arc::clone(&session_running);
        let reader_join = thread::spawn(move || {
            let mut payload = Vec::new();
            let mut fail_reason: Option<String> = None;
            while r_flag.load(Ordering::Relaxed) {
                let msg = match read_hybrid_message(&mut video_stream) {
                    Ok(m) => m,
                    Err(e) => {
                        if r_flag.load(Ordering::Relaxed) {
                            fail_reason = Some(format!("hybrid stream read error: {e}"));
                        }
                        break;
                    }
                };
                match msg {
                    HybridMessage::SessionMeta { width, height, .. } => {
                        if (width, height) != (sw, sh) {
                            fail_reason = Some(format!(
                                "hybrid resolution changed: {sw}x{sh} -> {width}x{height}"
                            ));
                            break;
                        }
                    }
                    HybridMessage::Packet(h) => {
                        payload.resize(h.size, 0);
                        if let Err(e) = video_stream.read_exact(&mut payload) {
                            if r_flag.load(Ordering::Relaxed) {
                                fail_reason = Some(format!("hybrid payload read error: {e}"));
                            }
                            break;
                        }
                        if let Ok(mut d) = r_diag.lock() {
                            d.0 += h.size;
                            if d.1.len() < 16 {
                                let need = 16 - d.1.len();
                                d.1.extend_from_slice(&payload[..h.size.min(need)]);
                            }
                        }
                        let mut frames = vt.push_annexb(&payload);
                        frames.extend(vt.flush());
                        if h.config {
                            if !frames.is_empty() {
                                fail_reason = Some(
                                    "hybrid config packet unexpectedly yielded decoded frame".into(),
                                );
                                break;
                            }
                            continue;
                        }
                        if frames.len() != 1 {
                            fail_reason = Some(format!(
                                "hybrid ambiguous decoded frame count: {}",
                                frames.len()
                            ));
                            break;
                        }
                        let pb = frames.pop().unwrap().pixel_buffer;
                        if (pb.width(), pb.height()) != (sw, sh) {
                            fail_reason = Some(format!(
                                "hybrid decoded dimensions mismatch: {}x{} != {sw}x{sh}",
                                pb.width(),
                                pb.height()
                            ));
                            break;
                        }
                        let ready_at = Instant::now();
                        let stored = StoredFrame::PixelBuffer(pb);
                        let mut publish = false;
                        let mut flush_cmd = false;
                        let outcome = {
                            let Ok(mut g) = r_shared.0.lock() else {
                                break;
                            };
                            let out = g.state.on_decoded_frame(&h, ready_at);
                            match &out {
                                PacketOutcome::StartupFrame { send_cmd } => {
                                    g.last_frame = Some(stored.clone());
                                    publish = true;
                                    if let Some(cmd) = send_cmd {
                                        g.queue_command(*cmd);
                                        flush_cmd = true;
                                    }
                                }
                                PacketOutcome::SatisfiedOneShot(req_id) => {
                                    g.last_frame = Some(stored.clone());
                                    g.satisfied_req_id = Some(*req_id);
                                    publish = true;
                                }
                                PacketOutcome::ContinuousFrame => {
                                    g.last_frame = Some(stored.clone());
                                    publish = true;
                                }
                                PacketOutcome::DrainedInFlight => {}
                                PacketOutcome::ProtocolError(msg) => {
                                    g.failed = Some(msg.clone());
                                }
                            }
                            out
                        };
                        if let PacketOutcome::ProtocolError(msg) = outcome {
                            fail_reason = Some(msg);
                            r_shared.1.notify_all();
                            break;
                        }
                        if publish {
                            if let Ok(mut slot) = r_latest.lock() {
                                *slot = Some(stored);
                            }
                            r_seq.fetch_add(1, Ordering::Release);
                            notify_frame_wake(&r_on_frame);
                            r_shared.1.notify_all();
                        }
                        if flush_cmd {
                            if let Err(e) = flush_latest_hybrid_cmd(&r_shared, &r_writer) {
                                fail_reason = Some(format!("hybrid initial pause failed: {e}"));
                                break;
                            }
                        }
                    }
                }
            }
            if let Ok(mut g) = r_shared.0.lock() {
                if g.failed.is_none() && !g.stopped {
                    g.failed = fail_reason.or_else(|| Some("hybrid stream disconnected".into()));
                }
            }
            r_shared.1.notify_all();
            r_flag.store(false, Ordering::SeqCst);
        });

        // Lease thread: parks with 0% CPU until a touch burst expires, then sends Pause.
        let l_shared = Arc::clone(&shared);
        let l_writer = Arc::clone(&writer);
        let l_cb = self.on_transport.clone();
        let lease_join = thread::spawn(move || {
            let mut guard = match l_shared.0.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            loop {
                if guard.stopped || guard.failed.is_some() {
                    break;
                }
                match guard.state.poll_lease(Instant::now()) {
                    LeaseAction::Idle => {
                        guard = match l_shared.1.wait(guard) {
                            Ok(g) => g,
                            Err(_) => break,
                        };
                    }
                    LeaseAction::Wait(dur) => {
                        let (g, _) = match l_shared.1.wait_timeout(guard, dur) {
                            Ok(res) => res,
                            Err(_) => break,
                        };
                        guard = g;
                    }
                    LeaseAction::Pause => {
                        guard.queue_command(HybridCommand::Pause);
                        drop(guard);
                        if let Err(e) = flush_latest_hybrid_cmd(&l_shared, &l_writer) {
                            if let Ok(mut g) = l_shared.0.lock() {
                                if g.failed.is_none() && !g.stopped {
                                    g.failed = Some(format!("hybrid lease pause error: {e}"));
                                }
                            }
                            l_shared.1.notify_all();
                            break;
                        }
                        if let Some(cb) = &l_cb {
                            cb("SCRCPY · 按需 1080p".to_string());
                        }
                        guard = match l_shared.0.lock() {
                            Ok(g) => g,
                            Err(_) => break,
                        };
                    }
                }
            }
        });

        self.hybrid = Some(HybridRuntime {
            shared,
            writer,
            shutdown: shutdown_stream,
            reader_join: Some(reader_join),
            lease_join: Some(lease_join),
        });

        // Wait up to 3s for the verified startup frame so clock domain sanity is proven before use.
        let startup_res = {
            let hy = self.hybrid.as_ref().unwrap();
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut guard = hy
                .shared
                .0
                .lock()
                .map_err(|_| DeviceError::Connection("hybrid state poisoned".into()))?;
            loop {
                if let Some(reason) = guard.failed.clone() {
                    break Err(DeviceError::Connection(reason));
                }
                if guard.state.clock_verified {
                    break Ok(());
                }
                let rem = deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    break Err(DeviceError::Connection(
                        "等待 hybrid scrcpy 首帧超时".into(),
                    ));
                }
                let (g, _) = hy
                    .shared
                    .1
                    .wait_timeout(guard, rem)
                    .map_err(|_| DeviceError::Connection("hybrid condvar poisoned".into()))?;
                guard = g;
            }
        };
        startup_res?;

        info!(
            serial = %self.serial,
            version = HYBRID_SERVER_VERSION,
            stream = format!("{sw}x{sh}"),
            max_fps,
            decoder = "videotoolbox-hybrid",
            "hybrid scrcpy-server connected"
        );
        Ok(())
    }

    fn fallback_to_stock(&mut self, reason: &str) -> Result<(), DeviceError> {
        warn!(
            serial = %self.serial,
            reason = %reason,
            "falling back from hybrid scrcpy to stock continuous stream"
        );
        self.hybrid_fallback_reason = Some(reason.to_string());
        self.hybrid_disabled_for_session = true;
        self.stop_session_only();
        let res = self.connect_stock();
        if res.is_ok() {
            self.emit_transport(self.transport_label());
        } else {
            self.running.store(false, Ordering::SeqCst);
        }
        res
    }

    /// Activate or extend the short 15 FPS continuous burst (650 ms after the last touch).
    /// Safe to invoke without injecting any touch event for read-only verification.
    pub fn notify_touch_activity(&mut self) -> Result<(), DeviceError> {
        let Some(hy) = self.hybrid.as_ref() else {
            return Ok(());
        };
        let (fail_reason, send_continuous) = {
            let mut guard = hy
                .shared
                .0
                .lock()
                .map_err(|_| DeviceError::Connection("hybrid state poisoned".into()))?;
            if let Some(reason) = guard.failed.clone() {
                (Some(reason), false)
            } else {
                let cmd = guard.state.on_touch(Instant::now(), TOUCH_BURST_DURATION);
                let transition = cmd.is_some();
                if let Some(c) = cmd {
                    guard.queue_command(c);
                }
                (None, transition)
            }
        };
        if let Some(reason) = fail_reason {
            return self.fallback_to_stock(&reason);
        }
        if let Some(hy) = self.hybrid.as_ref() {
            hy.shared.1.notify_all();
            if send_continuous {
                if let Err(e) = flush_latest_hybrid_cmd(&hy.shared, &hy.writer) {
                    return self.fallback_to_stock(&format!("hybrid touch burst write failed: {e}"));
                }
                self.emit_transport("SCRCPY · 连续15 1080p".to_string());
            }
        }
        Ok(())
    }

    fn extend_touch_lease_best_effort(&self) {
        let Some(hy) = self.hybrid.as_ref() else {
            return;
        };
        if let Ok(mut guard) = hy.shared.0.lock() {
            if guard.failed.is_none() && guard.state.is_continuous() {
                let _ = guard.state.on_touch(Instant::now(), TOUCH_BURST_DURATION);
            }
        }
        hy.shared.1.notify_all();
    }

    fn stop_session_only(&mut self) {
        self.session_running.store(false, Ordering::SeqCst);
        if let Some(mut hy) = self.hybrid.take() {
            hy.shutdown_and_join();
        }
        self.control = None;
        if let Some(mut c) = self.ffmpeg_child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        if let Some(mut c) = self.server_child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        let fwd_spec = format!("tcp:{}", self.port);
        let _ = Command::new(&self.adb_bin)
            .args(["-s", &self.serial, "forward", "--remove", &fwd_spec])
            .output();
    }

    fn stop_streams(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        self.stop_session_only();
    }

    fn send_touch(&mut self, action: u8, lx: i32, ly: i32) -> Result<(), DeviceError> {
        let vp = self
            .viewport
            .unwrap_or_else(|| Viewport::from_frame(self.stream_w, self.stream_h));
        let (dx, dy) = vp.to_device(lx as f64, ly as f64);
        let pkt = encode_touch_event(action, dx, dy, self.stream_w as u16, self.stream_h as u16);
        let ctrl = self
            .control
            .as_mut()
            .ok_or_else(|| DeviceError::Connection("scrcpy control socket not connected".into()))?;
        ctrl.write_all(&pkt)?;
        Ok(())
    }

    fn wait_latest_pair(&mut self) -> Result<(Arc<RgbImage>, Arc<RgbImage>), DeviceError> {
        if self.hybrid.is_some() {
            return self.wait_hybrid_pair();
        }
        self.wait_latest_pair_stock()
    }

    fn wait_hybrid_pair(&mut self) -> Result<(Arc<RgbImage>, Arc<RgbImage>), DeviceError> {
        let outcome = {
            let hy = self.hybrid.as_ref().unwrap();
            let mut guard = hy
                .shared
                .0
                .lock()
                .map_err(|_| DeviceError::Screenshot("hybrid state poisoned".into()))?;
            if let Some(reason) = guard.failed.clone() {
                Err(reason)
            } else if guard.state.is_continuous() {
                if let Some(frame) = guard.last_frame.clone() {
                    Ok(Some(frame))
                } else {
                    Err("hybrid continuous stream has no decoded frame".into())
                }
            } else {
                let (req_id, cmd) = guard.state.begin_one_shot(Instant::now(), self.demand_timeout);
                guard.satisfied_req_id = None;
                guard.queue_command(cmd);
                let deadline = match guard.state.phase {
                    HybridPhase::OneShot { deadline, .. } => deadline,
                    _ => Instant::now() + self.demand_timeout,
                };
                drop(guard);

                if let Err(e) = flush_latest_hybrid_cmd(&hy.shared, &hy.writer) {
                    Err(format!("hybrid demand command write failed: {e}"))
                } else {
                    let mut guard = hy
                        .shared
                        .0
                        .lock()
                        .map_err(|_| DeviceError::Screenshot("hybrid state poisoned".into()))?;
                    loop {
                        if let Some(reason) = guard.failed.clone() {
                            break Err(reason);
                        }
                        if guard.satisfied_req_id == Some(req_id) {
                            let frame = guard.last_frame.clone();
                            guard.satisfied_req_id = None;
                            break Ok(frame);
                        }
                        let rem = deadline.saturating_duration_since(Instant::now());
                        if rem.is_zero() {
                            let pause = guard.state.cancel_one_shot();
                            guard.queue_command(pause);
                            drop(guard);
                            let _ = flush_latest_hybrid_cmd(&hy.shared, &hy.writer);
                            break Err(format!(
                                "hybrid demand frame timed out after {}ms",
                                self.demand_timeout.as_millis()
                            ));
                        }
                        let (g, _) = hy
                            .shared
                            .1
                            .wait_timeout(guard, rem)
                            .map_err(|_| DeviceError::Screenshot("hybrid condvar poisoned".into()))?;
                        guard = g;
                    }
                }
            }
        };

        match outcome {
            Ok(Some(frame)) => frame
                .to_pair()
                .ok_or_else(|| DeviceError::Screenshot("hybrid frame readback failed".into())),
            Ok(None) => {
                self.fallback_to_stock("hybrid request returned empty frame")?;
                self.wait_latest_pair_stock()
            }
            Err(reason) => {
                self.fallback_to_stock(&reason)?;
                self.wait_latest_pair_stock()
            }
        }
    }

    fn wait_latest_pair_stock(&self) -> Result<(Arc<RgbImage>, Arc<RgbImage>), DeviceError> {
        // Wait up to 3s for the first decoded frame right after startup; subsequent reads are < 1ms.
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let stored = self.latest_frame.lock().ok().and_then(|g| g.clone());
            if let Some(frame) = stored {
                if let Some(pair) = frame.to_pair() {
                    return Ok(pair);
                }
            }
            if !self.running.load(Ordering::Relaxed) {
                let err_detail = self
                    .ffmpeg_err
                    .lock()
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                let msg = if err_detail.is_empty() {
                    "scrcpy 视频流已断开".to_string()
                } else {
                    format!("scrcpy 视频流已断开 (decoder={err_detail})")
                };
                return Err(DeviceError::Screenshot(msg));
            }
            if Instant::now() >= deadline {
                let (rx_bytes, head) = self
                    .rx_diag
                    .lock()
                    .map(|d| (d.0, d.1.clone()))
                    .unwrap_or_default();
                let err_detail = self
                    .ffmpeg_err
                    .lock()
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                let suffix = if err_detail.is_empty() {
                    String::new()
                } else {
                    format!(" decoder={err_detail}")
                };
                return Err(DeviceError::Screenshot(format!(
                    "等待 scrcpy 首帧超时 (stream={}x{} decoder={:?} rx={}B head={head:02x?}{suffix})",
                    self.stream_w, self.stream_h, self.decoder_kind, rx_bytes
                )));
            }
            thread::sleep(Duration::from_millis(15));
        }
    }
}

impl Drop for ScrcpyDevice {
    fn drop(&mut self) {
        self.stop_streams();
    }
}

impl DeviceIo for ScrcpyDevice {
    fn screenshot(&mut self) -> Result<RgbImage, DeviceError> {
        let (logical, _) = self.wait_latest_pair()?;
        Ok(Arc::unwrap_or_clone(logical))
    }

    fn screenshot_pair(&mut self) -> Result<(RgbImage, Option<RgbImage>), DeviceError> {
        let (logical, hd) = self.wait_latest_pair()?;
        let hd_opt = if hd.dimensions() != logical.dimensions() {
            Some(Arc::unwrap_or_clone(hd))
        } else {
            None
        };
        Ok((Arc::unwrap_or_clone(logical), hd_opt))
    }

    fn tap(&mut self, lx: i32, ly: i32) -> Result<(), DeviceError> {
        self.notify_touch_activity()?;
        self.send_touch(AMOTION_EVENT_ACTION_DOWN, lx, ly)?;
        thread::sleep(Duration::from_millis(25));
        self.send_touch(AMOTION_EVENT_ACTION_UP, lx, ly)?;
        Ok(())
    }

    fn swipe(
        &mut self,
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        duration_ms: u32,
    ) -> Result<(), DeviceError> {
        self.notify_touch_activity()?;
        let steps = 10u32;
        let step_ms = (duration_ms / steps).max(12);
        self.send_touch(AMOTION_EVENT_ACTION_DOWN, x1, y1)?;
        for i in 1..steps {
            let t = i as f64 / steps as f64;
            let cx = (x1 as f64 + (x2 - x1) as f64 * t).round() as i32;
            let cy = (y1 as f64 + (y2 - y1) as f64 * t).round() as i32;
            thread::sleep(Duration::from_millis(step_ms as u64));
            self.extend_touch_lease_best_effort();
            self.send_touch(AMOTION_EVENT_ACTION_MOVE, cx, cy)?;
        }
        thread::sleep(Duration::from_millis(step_ms as u64));
        self.extend_touch_lease_best_effort();
        self.send_touch(AMOTION_EVENT_ACTION_UP, x2, y2)?;
        Ok(())
    }

    fn reconnect(&mut self) -> Result<(), DeviceError> {
        warn!(serial = %self.serial, "reconnecting scrcpy-server");
        self.connect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_video_at_source_by_workload() {
        use VideoProfile::*;
        assert_eq!(Idle.video_settings(true), (1280, 8_000_000, 5));
        assert_eq!(Battle.video_settings(true), (1920, 16_000_000, 15));
        assert_eq!(Utility.video_settings(true), (1920, 16_000_000, 10));
        assert_eq!(Recording.video_settings(true), (1920, 16_000_000, 60));
        assert_eq!(Recording.video_settings(false), (1280, 8_000_000, 30));
        assert_eq!(Utility.video_settings(false), (1280, 8_000_000, 10));
        assert!(!Idle.supports_hybrid());
        assert!(Battle.supports_hybrid());
        assert!(Utility.supports_hybrid());
        assert!(!Recording.supports_hybrid());
        assert_eq!(Battle.hybrid_video_settings(), (1920, 16_000_000, 15));
        assert_eq!(Utility.hybrid_video_settings(), (1920, 16_000_000, 15));
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires exclusive use of a live 1080p BlueStacks device"]
    fn live_hybrid_modes_and_fallback_read_only() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let labels = Arc::new(Mutex::new(Vec::<String>::new()));

        // 1. Idle preview: 720p / 5 FPS
        let mut idle = ScrcpyDevice::for_profile("127.0.0.1:5555", Some(&root), VideoProfile::Idle);
        idle.connect().expect("idle connect");
        assert!(!idle.is_hybrid_active());
        assert!(idle.transport_label().contains("720p 5fps"));
        let (img, hd) = idle.screenshot_pair().expect("idle frame");
        assert_eq!(img.dimensions(), (1280, 720));
        assert!(hd.is_none());
        let idle_stream = idle.frame_stream();
        let s0 = idle_stream.seq();
        thread::sleep(Duration::from_secs(3));
        let idle_frames = idle_stream.seq() - s0;
        println!("IDLE {} frames/3s={idle_frames}", idle.transport_label());
        assert!(idle_frames > 0 && idle_frames <= 20);
        drop(idle);

        // 2. Battle hybrid: on-demand 1080p -> simulated 15 FPS touch burst -> auto-return to demand -> timeout fallback
        let mut battle =
            ScrcpyDevice::for_profile("127.0.0.1:5555", Some(&root), VideoProfile::Battle);
        let labels_cb = Arc::clone(&labels);
        battle.set_on_transport(move |l| {
            if let Ok(mut g) = labels_cb.lock() {
                g.push(l);
            }
        });
        battle.connect().expect("battle hybrid connect");
        assert!(battle.is_hybrid_active(), "expected hybrid active on local BlueStacks");
        assert_eq!(battle.transport_label(), "SCRCPY · 按需 1080p");

        let mut latencies = Vec::new();
        for _ in 0..10 {
            let t = Instant::now();
            let (logical, hd) = battle.screenshot_pair().expect("demand frame");
            latencies.push(t.elapsed().as_millis());
            assert_eq!(logical.dimensions(), (1280, 720));
            assert_eq!(hd.as_ref().map(|h| h.dimensions()), Some((1920, 1080)));
            assert!(logical.as_raw().iter().any(|&v| v > 0));
            thread::sleep(Duration::from_millis(200));
        }
        println!("DEMAND latencies_ms={latencies:?}");
        assert!(battle.is_hybrid_active());

        // Ensure encoder stays quiet in suspended demand mode.
        let b_stream = battle.frame_stream();
        let q0 = b_stream.seq();
        thread::sleep(Duration::from_secs(2));
        let q_frames = b_stream.seq() - q0;
        println!("DEMAND idle frames/2s={q_frames}");
        assert!(q_frames <= 1);

        // Simulate touch burst WITHOUT injecting any touch into BlueStacks.
        let b0 = b_stream.seq();
        battle.notify_touch_activity().expect("simulate touch burst");
        assert_eq!(battle.transport_label(), "SCRCPY · 连续15 1080p");
        thread::sleep(Duration::from_millis(450));
        let burst_frames = b_stream.seq() - b0;
        let (logical_b, hd_b) = battle.screenshot_pair().expect("burst frame");
        assert_eq!(logical_b.dimensions(), (1280, 720));
        assert_eq!(hd_b.as_ref().map(|h| h.dimensions()), Some((1920, 1080)));
        // Wait past 650ms lease expiry and verify automatic return to demand mode.
        thread::sleep(Duration::from_millis(900));
        println!("BURST frames_in_450ms={burst_frames} label_after_expiry={}", battle.transport_label());
        assert!(burst_frames >= 2, "expected multiple frames during 15fps burst, got {burst_frames}");
        assert_eq!(battle.transport_label(), "SCRCPY · 按需 1080p");
        let after0 = b_stream.seq();
        thread::sleep(Duration::from_secs(1));
        let after_frames = b_stream.seq() - after0;
        println!("POST-BURST quiet frames/1s={after_frames}");
        assert!(after_frames <= 1);

        // Trigger real timeout fallback to stock continuous Scrcpy (1ms demand timeout).
        battle.set_demand_timeout(Duration::from_millis(1));
        let (fb_logical, fb_hd) = battle.screenshot_pair().expect("fallback frame");
        assert_eq!(fb_logical.dimensions(), (1280, 720));
        assert_eq!(fb_hd.as_ref().map(|h| h.dimensions()), Some((1920, 1080)));
        assert!(!battle.is_hybrid_active());
        assert!(battle.hybrid_fallback_reason().is_some());
        println!(
            "FALLBACK label={} reason={:?} events={:?}",
            battle.transport_label(),
            battle.hybrid_fallback_reason(),
            labels.lock().unwrap().as_slice()
        );
        assert!(battle.transport_label().contains("回退连续"));
        drop(battle);
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires exclusive use of a live 1080p Android device"]
    fn live_video_profiles_read_only() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        for profile in [VideoProfile::Idle, VideoProfile::Battle, VideoProfile::Utility] {
            let mut dev = ScrcpyDevice::for_profile("127.0.0.1:5555", Some(&root), profile);
            dev.connect().unwrap();
            let (logical, hd) = dev.screenshot_pair().unwrap();
            assert_eq!(logical.dimensions(), (1280, 720));
            assert!(logical.as_raw().iter().any(|&v| v > 0));
            let expected = (profile != VideoProfile::Idle).then_some((1920, 1080));
            assert_eq!(hd.as_ref().map(|img| img.dimensions()), expected);
            let stream = dev.frame_stream();
            let start = stream.seq();
            thread::sleep(Duration::from_secs(3));
            let frames = stream.seq() - start;
            println!("{profile:?} {} frames/3s={frames}", dev.transport_label());
            assert!(frames > 0);
        }
    }

    #[test]
    fn encodes_32_byte_scrcpy_touch_packet() {
        let down = encode_touch_event(AMOTION_EVENT_ACTION_DOWN, 640, 360, 1280, 720);
        assert_eq!(down.len(), 32);
        assert_eq!(down[0], 2);
        assert_eq!(down[1], 0);
        assert_eq!(i32::from_be_bytes(down[10..14].try_into().unwrap()), 640);
        assert_eq!(i32::from_be_bytes(down[14..18].try_into().unwrap()), 360);
        assert_eq!(u16::from_be_bytes(down[18..20].try_into().unwrap()), 1280);
        assert_eq!(u16::from_be_bytes(down[20..22].try_into().unwrap()), 720);
        assert_eq!(u16::from_be_bytes(down[22..24].try_into().unwrap()), 0xFFFF);
        assert_eq!(u32::from_be_bytes(down[24..28].try_into().unwrap()), 0);
        assert_eq!(u32::from_be_bytes(down[28..32].try_into().unwrap()), 0);

        let up = encode_touch_event(AMOTION_EVENT_ACTION_UP, 640, 360, 1280, 720);
        assert_eq!(up[1], 1);
        assert_eq!(u16::from_be_bytes(up[22..24].try_into().unwrap()), 0);
    }

    #[test]
    fn parses_scrcpy_version_output() {
        assert_eq!(
            parse_scrcpy_version("scrcpy 3.1 <https://github.com/Genymobile/scrcpy>\n"),
            Some("3.1".to_string())
        );
        assert_eq!(parse_scrcpy_version("scrcpy 2.7\n"), Some("2.7".to_string()));
    }

    #[test]
    fn ffmpeg_args_omit_nobuffer_and_decodes_live_h264_pipe() {
        let args = ffmpeg_decoder_args();
        assert!(
            !args.windows(2).any(|w| w == ["-fflags", "nobuffer"]),
            "ffmpeg -fflags nobuffer drops initial SPS/PPS/IDR on pipe:0"
        );

        let Some(ffmpeg_bin) = resolve_ffmpeg_binary() else {
            return;
        };

        // Generate a 1-GOP (10-frame) 320x180 H.264 Annex-B stream in memory.
        let enc = Command::new(&ffmpeg_bin)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=320x180:rate=30",
                "-frames:v",
                "10",
                "-pix_fmt",
                "yuv420p",
                "-c:v",
                "libx264",
                "-profile:v",
                "baseline",
                "-f",
                "h264",
                "pipe:1",
            ])
            .output()
            .expect("spawn ffmpeg encoder");
        assert!(
            enc.status.success(),
            "ffmpeg encoder failed: {}",
            String::from_utf8_lossy(&enc.stderr)
        );
        assert!(
            enc.stdout.starts_with(&[0x00, 0x00, 0x00, 0x01, 0x67]),
            "expected Annex-B SPS header"
        );

        let mut dec = Command::new(&ffmpeg_bin)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn ffmpeg decoder");

        let mut dec_in = dec.stdin.take().unwrap();
        let mut dec_out = dec.stdout.take().unwrap();

        dec_in.write_all(&enc.stdout).unwrap();
        dec_in.flush().unwrap();

        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let mut frame = vec![0u8; 320 * 180 * 3];
            let res = dec_out.read_exact(&mut frame);
            let _ = tx.send(res.map(|_| frame.len()));
        });

        let decoded = rx.recv_timeout(Duration::from_secs(3));
        drop(dec_in);
        let _ = dec.kill();
        let _ = dec.wait();

        assert_eq!(
            decoded.expect("timed out waiting for first decoded RGB24 frame").unwrap(),
            320 * 180 * 3
        );
    }

    #[test]
    #[ignore = "requires live ADB device (run with --ignored --nocapture)"]
    fn live_scrcpy_connect_and_screenshot() {
        let serial = std::env::var("FGO_ADB_SERIAL").unwrap_or_else(|_| "127.0.0.1:5555".into());
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let mut dev = ScrcpyDevice::new(&serial, Some(&root));

        let t0 = Instant::now();
        dev.connect().expect("scrcpy connect failed");
        let conn_ms = t0.elapsed().as_millis();

        for i in 1..=3 {
            let ts = Instant::now();
            let (img, hd) = dev.screenshot_pair().expect("scrcpy screenshot_pair failed");
            let ms = ts.elapsed().as_millis();
            assert_eq!((img.width(), img.height()), (1280, 720));
            let non_zero = img.as_raw().iter().any(|&b| b != 0);
            assert!(non_zero, "decoded frame #{i} is all black");
            println!(
                "shot #{i}: logical={}x{} hd={:?} in {ms}ms (decoder={:?}, connect={conn_ms}ms)",
                img.width(),
                img.height(),
                hd.as_ref().map(|h| h.dimensions()),
                dev.decoder_kind()
            );
            thread::sleep(Duration::from_millis(50));
        }

        dev.reconnect().expect("scrcpy reconnect failed");
        let ts = Instant::now();
        let img = dev
            .screenshot()
            .expect("scrcpy screenshot after reconnect failed");
        assert_eq!((img.width(), img.height()), (1280, 720));
        assert!(img.as_raw().iter().any(|&b| b != 0));
        println!("after reconnect: 1280x720 in {}ms", ts.elapsed().as_millis());
    }
}
