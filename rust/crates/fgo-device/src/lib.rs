pub mod adb;
pub mod app_lifecycle;
pub mod h264_annexb;
pub mod keymap;
pub mod scrcpy;
pub mod scrcpy_hybrid;
pub mod touch_monitor;
pub mod viewport;
#[cfg(target_os = "macos")]
pub mod vt;

pub use adb::{
    AdbDevice, DeviceError, DeviceIo, encode_android_input_text, list_online_adb_serials,
    parse_adb_devices, parse_raw_screencap, pick_best_adb_serial, resolve_adb_binary,
};
pub use app_lifecycle::{
    FGO_CN_PACKAGE, force_stop_package, is_package_focused, launch_package, restart_package,
    validate_android_package,
};
pub use keymap::{ALLY_KEYS, ENEMY_KEYS, LOGIC_HEIGHT, LOGIC_WIDTH, SKILL_KEYS, key_pos};
pub use scrcpy::{
    ScrcpyDecoderKind, ScrcpyDevice, ScrcpyFrameStream, VideoProfile, resolve_ffmpeg_binary,
    resolve_scrcpy_server,
};
pub use scrcpy_hybrid::{HybridPolicy, resolve_scrcpy_hybrid_server};
pub use touch_monitor::{
    AdbTouchMonitor, GeteventParser, SWIPE_THRESHOLD_PX, TouchCompleteEvent, TouchDeviceInfo,
    TouchDownEvent, TouchMonitorEvent, parse_display_size_and_rotation, parse_getevent_lp,
    probe_touch_device,
};
pub use viewport::Viewport;
#[cfg(target_os = "macos")]
pub use vt::SharedPixelBuffer;
