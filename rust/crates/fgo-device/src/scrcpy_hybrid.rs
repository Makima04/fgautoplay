//! Wire protocol, freshness validation, and lease state machine for the hybrid
//! on-demand / continuous `scrcpy-server` backend (`tools/scrcpy_hybrid/`).

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const HYBRID_PROTOCOL_MAGIC: &[u8; 4] = b"FGOD";
pub const HYBRID_PROTOCOL_VERSION: u32 = 1;
pub const HYBRID_SERVER_VERSION: &str = "5.0.1";
pub const REMOTE_HYBRID_SERVER_PATH: &str = "/data/local/tmp/fgo-scrcpy-hybrid.jar";

pub const TAG_PAUSED: u64 = 0;
pub const TAG_CONTINUOUS: u64 = 1u64 << 32;
pub const TAG_SESSION_META: u64 = u64::MAX;

pub const MAX_HYBRID_PACKET_SIZE: usize = 16 * 1024 * 1024;
pub const MAX_ENCODER_AGE_US: u64 = 500_000;
pub const DEFAULT_DEMAND_TIMEOUT: Duration = Duration::from_millis(450);
pub const TOUCH_BURST_DURATION: Duration = Duration::from_millis(650);

const OP_PAUSE: u8 = 0;
const OP_ONE_SHOT: u8 = 1;
const OP_CONTINUOUS: u8 = 2;

/// Policy controlling whether `ScrcpyDevice` attempts the hybrid demand server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HybridPolicy {
    /// Enable automatically on local BlueStacks (`127.0.0.1:*` / `localhost:*` with `ro.bst.ime_listener_port`).
    #[default]
    AutoLocalBlueStacks,
    /// Always use stock continuous `scrcpy-server`.
    Disabled,
}

/// Fixed 5-byte reverse control command sent over the hybrid video socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HybridCommand {
    Pause,
    OneShot(u32),
    Continuous,
}

impl HybridCommand {
    pub fn encode(self) -> [u8; 5] {
        let mut out = [0u8; 5];
        match self {
            Self::Pause => {
                out[0] = OP_PAUSE;
            }
            Self::OneShot(req_id) => {
                out[0] = OP_ONE_SHOT;
                out[1..5].copy_from_slice(&req_id.to_be_bytes());
            }
            Self::Continuous => {
                out[0] = OP_CONTINUOUS;
            }
        }
        out
    }
}

/// Decoded header for one media packet on the hybrid video stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HybridFrameHeader {
    pub tag: u64,
    pub request_us: u64,
    pub produced_us: u64,
    pub pts_us: u64,
    pub config: bool,
    pub key_frame: bool,
    pub size: usize,
}

/// Tagged message read from the hybrid video stream after the handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HybridMessage {
    SessionMeta {
        version: u64,
        produced_us: u64,
        flags: u32,
        width: u32,
        height: u32,
    },
    Packet(HybridFrameHeader),
}

pub fn is_loopback_serial(serial: &str) -> bool {
    let host = serial.split(':').next().unwrap_or("");
    matches!(host, "127.0.0.1" | "localhost")
}

pub fn is_bluestacks_prop(output: &str) -> bool {
    !output.trim().is_empty()
}

pub fn resolve_scrcpy_hybrid_server(project_root: Option<&Path>) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(root) = project_root {
        candidates.push(root.join("tools").join("scrcpy_hybrid").join("scrcpy-server"));
    }
    candidates.push(PathBuf::from("tools/scrcpy_hybrid/scrcpy-server"));
    candidates.into_iter().find(|p| p.is_file())
}

pub fn validate_handshake(bytes: &[u8; 8]) -> Result<(), String> {
    if &bytes[..4] != HYBRID_PROTOCOL_MAGIC {
        return Err(format!("hybrid magic mismatch: {:02x?}", &bytes[..4]));
    }
    let version = u32::from_be_bytes(bytes[4..8].try_into().unwrap());
    if version != HYBRID_PROTOCOL_VERSION {
        return Err(format!(
            "hybrid protocol version mismatch: expected {HYBRID_PROTOCOL_VERSION}, got {version}"
        ));
    }
    Ok(())
}

pub fn read_hybrid_message(input: &mut impl Read) -> io::Result<HybridMessage> {
    let mut prefix = [0u8; 24];
    input.read_exact(&mut prefix)?;
    let word = |off: usize| u64::from_be_bytes(prefix[off..off + 8].try_into().unwrap());
    let tag = word(0);
    let a = word(8);
    let b = word(16);

    if tag == TAG_SESSION_META {
        if a != HYBRID_PROTOCOL_VERSION as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unexpected hybrid session meta version: {a}"),
            ));
        }
        let mut meta = [0u8; 12];
        input.read_exact(&mut meta)?;
        let flags = u32::from_be_bytes(meta[0..4].try_into().unwrap());
        let width = u32::from_be_bytes(meta[4..8].try_into().unwrap());
        let height = u32::from_be_bytes(meta[8..12].try_into().unwrap());
        if (flags >> 31) != 1 || !(1..=4096).contains(&width) || !(1..=4096).contains(&height) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid hybrid session meta: flags={flags:#x} {width}x{height}"),
            ));
        }
        return Ok(HybridMessage::SessionMeta {
            version: a,
            produced_us: b,
            flags,
            width,
            height,
        });
    }

    let valid_tag =
        tag == TAG_PAUSED || (1..=u32::MAX as u64).contains(&tag) || tag == TAG_CONTINUOUS;
    if !valid_tag {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid hybrid packet tag: {tag:#x}"),
        ));
    }

    let mut frame_meta = [0u8; 12];
    input.read_exact(&mut frame_meta)?;
    let pts_flags = u64::from_be_bytes(frame_meta[0..8].try_into().unwrap());
    let size = u32::from_be_bytes(frame_meta[8..12].try_into().unwrap()) as usize;
    if (pts_flags >> 63) != 0 || !(1..=MAX_HYBRID_PACKET_SIZE).contains(&size) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid scrcpy frame meta: flags={pts_flags:#x} size={size}"),
        ));
    }

    Ok(HybridMessage::Packet(HybridFrameHeader {
        tag,
        request_us: a,
        produced_us: b,
        pts_us: pts_flags & ((1u64 << 61) - 1),
        config: (pts_flags & (1u64 << 62)) != 0,
        key_frame: (pts_flags & (1u64 << 61)) != 0,
        size,
    }))
}

pub fn is_valid_clock_sample(pts_us: u64, produced_us: u64) -> bool {
    produced_us >= pts_us && produced_us - pts_us <= MAX_ENCODER_AGE_US
}

pub fn is_fresh_one_shot(
    header: &HybridFrameHeader,
    expected_req_id: u32,
    last_pts_us: u64,
    ready_at: Instant,
    start: Instant,
    deadline: Instant,
) -> bool {
    !header.config
        && expected_req_id >= 1
        && header.tag == expected_req_id as u64
        && ready_at >= start
        && ready_at <= deadline
        && header.pts_us > last_pts_us
        && header.request_us > 0
        && header.request_us <= header.pts_us
        && header.pts_us <= header.produced_us
        && header.produced_us - header.pts_us <= MAX_ENCODER_AGE_US
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HybridPhase {
    Starting,
    Suspended,
    OneShot {
        req_id: u32,
        start: Instant,
        deadline: Instant,
    },
    Continuous {
        until: Instant,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseAction {
    Idle,
    Wait(Duration),
    Pause,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PacketOutcome {
    /// First startup frame verified; optionally send `Pause` to enter idle demand mode.
    StartupFrame { send_cmd: Option<HybridCommand> },
    /// Frame matched the active one-shot request and encoder transitioned to suspended.
    SatisfiedOneShot(u32),
    /// Frame arrived during a continuous touch burst and may be published directly.
    ContinuousFrame,
    /// Stale or in-flight frame decoded solely to preserve H.264 reference continuity.
    DrainedInFlight,
    /// Clock domain / ordering violation requiring fallback to stock Scrcpy.
    ProtocolError(String),
}

/// Pure, deterministic hybrid mode state machine shared between reader, caller, and lease timer.
#[derive(Debug)]
pub struct HybridState {
    pub phase: HybridPhase,
    next_req_id: u32,
    pub last_pts_us: u64,
    pub rejected_count: u64,
    pub clock_verified: bool,
}

impl Default for HybridState {
    fn default() -> Self {
        Self::new()
    }
}

impl HybridState {
    pub fn new() -> Self {
        Self {
            phase: HybridPhase::Starting,
            next_req_id: 1,
            last_pts_us: 0,
            rejected_count: 0,
            clock_verified: false,
        }
    }

    pub fn is_continuous(&self) -> bool {
        matches!(self.phase, HybridPhase::Continuous { .. })
    }

    pub fn mode_label(&self) -> &'static str {
        if self.is_continuous() {
            "SCRCPY · 连续15 1080p"
        } else {
            "SCRCPY · 按需 1080p"
        }
    }

    fn alloc_req_id(&mut self) -> u32 {
        let id = self.next_req_id;
        self.next_req_id = self.next_req_id.wrapping_add(1);
        if self.next_req_id == 0 {
            self.next_req_id = 1;
        }
        id
    }

    /// Begin a new one-shot demand request. Returns `(req_id, command)`.
    pub fn begin_one_shot(&mut self, now: Instant, timeout: Duration) -> (u32, HybridCommand) {
        let req_id = self.alloc_req_id();
        self.phase = HybridPhase::OneShot {
            req_id,
            start: now,
            deadline: now + timeout,
        };
        (req_id, HybridCommand::OneShot(req_id))
    }

    /// Extend or enter the short continuous 15 FPS burst after a touch action.
    /// Returns `Some(Continuous)` only when transitioning into continuous mode.
    pub fn on_touch(&mut self, now: Instant, hold: Duration) -> Option<HybridCommand> {
        let already = self.is_continuous();
        self.phase = HybridPhase::Continuous { until: now + hold };
        if already {
            None
        } else {
            Some(HybridCommand::Continuous)
        }
    }

    /// Check whether the touch burst lease has expired and should auto-return to suspended demand.
    pub fn poll_lease(&mut self, now: Instant) -> LeaseAction {
        match self.phase {
            HybridPhase::Continuous { until } => {
                if now >= until {
                    self.phase = HybridPhase::Suspended;
                    LeaseAction::Pause
                } else {
                    LeaseAction::Wait(until.saturating_duration_since(now))
                }
            }
            _ => LeaseAction::Idle,
        }
    }

    /// Cancel an active timed-out one-shot request without returning any stale frame.
    pub fn cancel_one_shot(&mut self) -> HybridCommand {
        if matches!(self.phase, HybridPhase::OneShot { .. }) {
            self.phase = HybridPhase::Suspended;
        }
        HybridCommand::Pause
    }

    /// Process a decoded non-config frame header and classify whether it may satisfy a caller.
    pub fn on_decoded_frame(&mut self, header: &HybridFrameHeader, ready_at: Instant) -> PacketOutcome {
        if header.config {
            return PacketOutcome::DrainedInFlight;
        }
        if !is_valid_clock_sample(header.pts_us, header.produced_us) {
            return PacketOutcome::ProtocolError(format!(
                "timestamp clock mismatch: pts={} produced={}",
                header.pts_us, header.produced_us
            ));
        }

        if !self.clock_verified {
            self.clock_verified = true;
            self.last_pts_us = header.pts_us;
            let send_cmd = match self.phase {
                HybridPhase::Starting => {
                    self.phase = HybridPhase::Suspended;
                    Some(HybridCommand::Pause)
                }
                HybridPhase::Continuous { .. } | HybridPhase::OneShot { .. } | HybridPhase::Suspended => None,
            };
            return PacketOutcome::StartupFrame { send_cmd };
        }

        match self.phase {
            HybridPhase::OneShot {
                req_id,
                start,
                deadline,
            } => {
                let fresh = is_fresh_one_shot(
                    header,
                    req_id,
                    self.last_pts_us,
                    ready_at,
                    start,
                    deadline,
                );
                self.last_pts_us = self.last_pts_us.max(header.pts_us);
                if fresh {
                    self.phase = HybridPhase::Suspended;
                    PacketOutcome::SatisfiedOneShot(req_id)
                } else {
                    self.rejected_count += 1;
                    PacketOutcome::DrainedInFlight
                }
            }
            HybridPhase::Continuous { .. } => {
                self.last_pts_us = self.last_pts_us.max(header.pts_us);
                PacketOutcome::ContinuousFrame
            }
            HybridPhase::Suspended | HybridPhase::Starting => {
                self.last_pts_us = self.last_pts_us.max(header.pts_us);
                self.rejected_count += 1;
                PacketOutcome::DrainedInFlight
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_header(tag: u64, req: u64, pts: u64, produced: u64, config: bool) -> HybridFrameHeader {
        HybridFrameHeader {
            tag,
            request_us: req,
            produced_us: produced,
            pts_us: pts,
            config,
            key_frame: false,
            size: 100,
        }
    }

    #[test]
    fn encodes_5_byte_commands() {
        assert_eq!(HybridCommand::Pause.encode(), [0, 0, 0, 0, 0]);
        assert_eq!(HybridCommand::OneShot(0x0102_0304).encode(), [1, 1, 2, 3, 4]);
        assert_eq!(HybridCommand::Continuous.encode(), [2, 0, 0, 0, 0]);
    }

    #[test]
    fn validates_handshake_magic_and_version() {
        assert!(validate_handshake(b"FGOD\x00\x00\x00\x01").is_ok());
        assert!(validate_handshake(b"BAD!\x00\x00\x00\x01").is_err());
        assert!(validate_handshake(b"FGOD\x00\x00\x00\x02").is_err());
    }

    #[test]
    fn parses_packet_and_session_meta_and_rejects_corrupt_frames() {
        let mut pkt = Vec::new();
        for w in [7_u64, 500, 550, (1u64 << 61) | 530] {
            pkt.extend_from_slice(&w.to_be_bytes());
        }
        pkt.extend_from_slice(&123_u32.to_be_bytes());
        let HybridMessage::Packet(h) = read_hybrid_message(&mut pkt.as_slice()).unwrap() else {
            panic!("expected packet");
        };
        assert_eq!(h.tag, 7);
        assert_eq!(h.request_us, 500);
        assert_eq!(h.pts_us, 530);
        assert_eq!(h.produced_us, 550);
        assert!(!h.config);
        assert!(h.key_frame);
        assert_eq!(h.size, 123);

        // Session meta tag
        let mut sm = Vec::new();
        for w in [TAG_SESSION_META, HYBRID_PROTOCOL_VERSION as u64, 999] {
            sm.extend_from_slice(&w.to_be_bytes());
        }
        sm.extend_from_slice(&0x8000_0001_u32.to_be_bytes());
        sm.extend_from_slice(&1920_u32.to_be_bytes());
        sm.extend_from_slice(&1080_u32.to_be_bytes());
        let HybridMessage::SessionMeta { width, height, flags, .. } =
            read_hybrid_message(&mut sm.as_slice()).unwrap()
        else {
            panic!("expected session meta");
        };
        assert_eq!((flags, width, height), (0x8000_0001, 1920, 1080));

        // Truncated packet
        assert!(read_hybrid_message(&mut &pkt[..35]).is_err());

        // Invalid tag (beyond u32::MAX and not TAG_CONTINUOUS/TAG_SESSION_META)
        let mut bad_tag = pkt.clone();
        bad_tag[0..8].copy_from_slice(&((1u64 << 32) + 1).to_be_bytes());
        assert!(read_hybrid_message(&mut bad_tag.as_slice()).is_err());

        // Oversized packet
        let mut bad_size = pkt;
        bad_size[32..36].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(read_hybrid_message(&mut bad_size.as_slice()).is_err());
    }

    #[test]
    fn rejects_stale_in_flight_mismatched_and_future_frames() {
        let start = Instant::now();
        let deadline = start + Duration::from_millis(450);
        let ready = start + Duration::from_millis(60);

        let good = make_header(8, 100, 125, 180, false);
        assert!(is_fresh_one_shot(&good, 8, 90, ready, start, deadline));
        // Wrong request id
        assert!(!is_fresh_one_shot(&make_header(7, 100, 125, 180, false), 8, 90, ready, start, deadline));
        // PTS older than request_us (in-flight)
        assert!(!is_fresh_one_shot(&make_header(8, 100, 99, 180, false), 8, 90, ready, start, deadline));
        // PTS newer than produced_us (clock skew)
        assert!(!is_fresh_one_shot(&make_header(8, 100, 181, 180, false), 8, 90, ready, start, deadline));
        // Encoder age > 500ms
        assert!(!is_fresh_one_shot(&make_header(8, 100, 125, 625_001, false), 8, 90, ready, start, deadline));
        // Duplicate / non-monotonic PTS
        assert!(!is_fresh_one_shot(&good, 8, 125, ready, start, deadline));
        // Config packet
        assert!(!is_fresh_one_shot(&make_header(8, 100, 125, 180, true), 8, 90, ready, start, deadline));
        // Arrived past deadline
        assert!(!is_fresh_one_shot(&good, 8, 90, deadline + Duration::from_millis(1), start, deadline));
        // Zero request_us
        assert!(!is_fresh_one_shot(&make_header(8, 0, 125, 180, false), 8, 90, ready, start, deadline));
    }

    #[test]
    fn state_machine_transitions_startup_oneshot_touch_burst_and_timeout() {
        let mut st = HybridState::new();
        let t0 = Instant::now();

        // First startup frame verifies clock and pauses into demand mode.
        assert_eq!(
            st.on_decoded_frame(&make_header(TAG_CONTINUOUS, 100, 1000, 1030, false), t0),
            PacketOutcome::StartupFrame {
                send_cmd: Some(HybridCommand::Pause)
            }
        );
        assert_eq!(st.phase, HybridPhase::Suspended);
        assert_eq!(st.last_pts_us, 1000);

        // One-shot drains stale in-flight frame then accepts matching fresh frame.
        let (req1, cmd1) = st.begin_one_shot(t0, DEFAULT_DEMAND_TIMEOUT);
        assert_eq!(req1, 1);
        assert_eq!(cmd1, HybridCommand::OneShot(1));
        assert_eq!(
            st.on_decoded_frame(
                &make_header(TAG_PAUSED, 100, 1050, 1080, false),
                t0 + Duration::from_millis(15)
            ),
            PacketOutcome::DrainedInFlight
        );
        assert_eq!(st.rejected_count, 1);
        assert_eq!(
            st.on_decoded_frame(
                &make_header(1, 1100, 1120, 1150, false),
                t0 + Duration::from_millis(55)
            ),
            PacketOutcome::SatisfiedOneShot(1)
        );
        assert_eq!(st.phase, HybridPhase::Suspended);
        assert_eq!(st.last_pts_us, 1120);

        // Timeout cancels one-shot and sends Pause without returning a stale frame.
        let (req2, _) = st.begin_one_shot(t0, DEFAULT_DEMAND_TIMEOUT);
        assert_eq!(req2, 2);
        assert_eq!(st.cancel_one_shot(), HybridCommand::Pause);
        assert_eq!(st.phase, HybridPhase::Suspended);

        // Touch enters 15 FPS continuous burst, extends without redundant command, and auto-pauses at 650ms.
        assert_eq!(
            st.on_touch(t0, TOUCH_BURST_DURATION),
            Some(HybridCommand::Continuous)
        );
        assert_eq!(st.mode_label(), "SCRCPY · 连续15 1080p");
        let t1 = t0 + Duration::from_millis(300);
        assert_eq!(st.on_touch(t1, TOUCH_BURST_DURATION), None);
        assert_eq!(
            st.poll_lease(t0 + Duration::from_millis(700)),
            LeaseAction::Wait(Duration::from_millis(250))
        );
        assert_eq!(
            st.on_decoded_frame(
                &make_header(TAG_CONTINUOUS, 1200, 1300, 1320, false),
                t0 + Duration::from_millis(710)
            ),
            PacketOutcome::ContinuousFrame
        );
        assert_eq!(
            st.poll_lease(t1 + TOUCH_BURST_DURATION),
            LeaseAction::Pause
        );
        assert_eq!(st.phase, HybridPhase::Suspended);
        assert_eq!(st.mode_label(), "SCRCPY · 按需 1080p");
        assert_eq!(st.poll_lease(t1 + Duration::from_secs(2)), LeaseAction::Idle);
    }

    #[test]
    fn clock_mismatch_reports_protocol_error_without_poisoning_last_pts() {
        let mut st = HybridState::new();
        let t0 = Instant::now();
        let outcome = st.on_decoded_frame(&make_header(TAG_CONTINUOUS, 0, 999_999, 100, false), t0);
        assert!(matches!(outcome, PacketOutcome::ProtocolError(_)));
        assert!(!st.clock_verified);
        assert_eq!(st.last_pts_us, 0);
    }

    #[test]
    fn identifies_local_bluestacks_serial_and_prop() {
        assert!(is_loopback_serial("127.0.0.1:5555"));
        assert!(is_loopback_serial("localhost:5555"));
        assert!(!is_loopback_serial("192.168.1.20:5555"));
        assert!(!is_loopback_serial("emulator-5554"));
        assert!(is_bluestacks_prop("9990\n"));
        assert!(!is_bluestacks_prop("  \n"));
    }
}
