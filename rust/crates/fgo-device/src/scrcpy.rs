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
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use image::{RgbImage, RgbaImage};
use tracing::{info, warn};

use crate::adb::{DeviceError, DeviceIo, resolve_adb_binary};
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

pub struct ScrcpyDevice {
    adb_bin: PathBuf,
    idle_preview: bool,
    serial: String,
    project_root: Option<PathBuf>,
    port: u16,
    viewport: Option<Viewport>,
    stream_w: u32,
    stream_h: u32,
    decoder_kind: ScrcpyDecoderKind,
    latest_frame: FrameSlot,
    frame_seq: Arc<AtomicU64>,
    on_frame: FrameWakeSlot,
    rx_diag: Arc<Mutex<(usize, Vec<u8>)>>,
    ffmpeg_err: Arc<Mutex<String>>,
    running: Arc<AtomicBool>,
    control: Option<TcpStream>,
    server_child: Option<Child>,
    ffmpeg_child: Option<Child>,
}

impl ScrcpyDevice {
    pub fn new(serial: impl Into<String>, project_root: Option<&Path>) -> Self {
        let adb_bin = resolve_adb_binary(project_root);
        Self {
            adb_bin,
            idle_preview: false,
            serial: serial.into(),
            project_root: project_root.map(Path::to_path_buf),
            port: SCRCPY_LOCAL_PORT,
            viewport: None,
            stream_w: 1280,
            stream_h: 720,
            decoder_kind: ScrcpyDecoderKind::Ffmpeg,
            latest_frame: Arc::new(Mutex::new(None)),
            frame_seq: Arc::new(AtomicU64::new(0)),
            on_frame: Arc::new(Mutex::new(None)),
            rx_diag: Arc::new(Mutex::new((0, Vec::new()))),
            ffmpeg_err: Arc::new(Mutex::new(String::new())),
            running: Arc::new(AtomicBool::new(false)),
            control: None,
            server_child: None,
            ffmpeg_child: None,
        }
    }

    /// Idle preview owns its connection. Automation and recording use a fresh
    /// device with the original source cadence.
    pub fn for_idle_preview(serial: impl Into<String>, project_root: Option<&Path>) -> Self {
        let mut device = Self::new(serial, project_root);
        device.idle_preview = true;
        device
    }

    fn video_settings(use_vt: bool, idle_preview: bool) -> (u32, u32, u32) {
        if use_vt {
            (1920, 16_000_000, if idle_preview { 30 } else { 60 })
        } else {
            (1280, 8_000_000, 30)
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

    /// Human-readable transport badge for GUI display (e.g. `"SCRCPY · VT 1080p"`).
    pub fn transport_label(&self) -> String {
        match self.decoder_kind {
            ScrcpyDecoderKind::VideoToolbox => format!("SCRCPY · VT {}p", self.stream_h),
            ScrcpyDecoderKind::Ffmpeg => format!("SCRCPY · FFmpeg {}p", self.stream_h),
        }
    }

    pub fn connect(&mut self) -> Result<(), DeviceError> {
        self.stop_streams();

        let server_path = resolve_scrcpy_server(self.project_root.as_deref()).ok_or_else(|| {
            DeviceError::Connection(
                "未找到 scrcpy-server（请执行 `brew install scrcpy`）".into(),
            )
        })?;
        let version = resolve_scrcpy_version(&server_path);

        // Prefer in-process VideoToolbox hardware decoding on macOS (1920x1080); fall back to ffmpeg.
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

        if self.serial.contains(':') && !self.serial.starts_with("emulator-") {
            let _ = Command::new(&self.adb_bin)
                .args(["connect", &self.serial])
                .output();
        }

        // 1. Push scrcpy-server jar to device.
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

        // 3. Launch scrcpy-server on device (raw Annex-B H.264, control enabled).
        let (max_size, bit_rate, max_fps) = Self::video_settings(use_vt, self.idle_preview);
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
            let flag = Arc::clone(&running);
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
                flag.store(false, Ordering::SeqCst);
            });

            info!(
                serial = %self.serial,
                version = %version,
                stream = format!("{sw}x{sh}"),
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
        let feed_flag = Arc::clone(&running);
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
            feed_flag.store(false, Ordering::SeqCst);
        });

        // Background reader thread: ffmpeg stdout -> latest normalized Arc<RgbImage> (zero extra clone).
        let latest = Arc::clone(&self.latest_frame);
        let seq = Arc::clone(&self.frame_seq);
        let on_frame = Arc::clone(&self.on_frame);
        let read_flag = Arc::clone(&running);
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
            read_flag.store(false, Ordering::SeqCst);
        });

        info!(
            serial = %self.serial,
            version = %version,
            stream = format!("{sw}x{sh}"),
            decoder = "ffmpeg",
            "scrcpy-server connected"
        );
        Ok(())
    }

    fn stop_streams(&mut self) {
        self.running.store(false, Ordering::SeqCst);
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

    fn wait_latest_pair(&self) -> Result<(Arc<RgbImage>, Arc<RgbImage>), DeviceError> {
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
        let steps = 10u32;
        let step_ms = (duration_ms / steps).max(12);
        self.send_touch(AMOTION_EVENT_ACTION_DOWN, x1, y1)?;
        for i in 1..steps {
            let t = i as f64 / steps as f64;
            let cx = (x1 as f64 + (x2 - x1) as f64 * t).round() as i32;
            let cy = (y1 as f64 + (y2 - y1) as f64 * t).round() as i32;
            thread::sleep(Duration::from_millis(step_ms as u64));
            self.send_touch(AMOTION_EVENT_ACTION_MOVE, cx, cy)?;
        }
        thread::sleep(Duration::from_millis(step_ms as u64));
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
    fn idle_preview_caps_only_its_own_video_source() {
        assert_eq!(ScrcpyDevice::video_settings(true, true), (1920, 16_000_000, 30));
        assert_eq!(ScrcpyDevice::video_settings(true, false), (1920, 16_000_000, 60));
        for idle in [true, false] {
            assert_eq!(ScrcpyDevice::video_settings(false, idle), (1280, 8_000_000, 30));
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
