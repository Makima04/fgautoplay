//! Persistent UI settings (`config/ui_settings.json`) so Scrcpy, serial, and run tuning
//! survive app restarts.

use std::fs;
use std::path::Path;

use fgo_scene::{DEFAULT_INTERVAL_MS, DEFAULT_MAX_TURNS, DEFAULT_UNKNOWN_LIMIT, SceneConfig};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiSettings {
    pub serial: String,
    pub use_scrcpy: bool,
    pub dry_run: bool,
    pub auto_master_skill: bool,
    pub auto_switch_mystic_code: bool,
    pub interval_ms: u64,
    pub max_turns: u32,
    pub unknown_limit: u32,
    pub show_log_drawer: bool,
    pub tap_passthrough: bool,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            serial: "127.0.0.1:5555".to_string(),
            use_scrcpy: true,
            dry_run: false,
            auto_master_skill: false,
            auto_switch_mystic_code: true,
            interval_ms: DEFAULT_INTERVAL_MS,
            max_turns: DEFAULT_MAX_TURNS,
            unknown_limit: DEFAULT_UNKNOWN_LIMIT,
            show_log_drawer: true,
            tap_passthrough: false,
        }
    }
}

impl UiSettings {
    pub fn load(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let body = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
        fs::write(path, body)
    }

    pub fn apply_to_scene(&self, cfg: &mut SceneConfig) {
        cfg.dry_run = self.dry_run;
        cfg.auto_master_skill = self.auto_master_skill;
        cfg.auto_switch_mystic_code = self.auto_switch_mystic_code;
        cfg.interval_ms = self.interval_ms;
        cfg.max_turns = self.max_turns;
        cfg.unknown_limit = self.unknown_limit;
    }

    pub fn sync_from_scene(&mut self, cfg: &SceneConfig) {
        self.dry_run = cfg.dry_run;
        self.auto_master_skill = cfg.auto_master_skill;
        self.auto_switch_mystic_code = cfg.auto_switch_mystic_code;
        self.interval_ms = cfg.interval_ms;
        self.max_turns = cfg.max_turns;
        self.unknown_limit = cfg.unknown_limit;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_settings_round_trips_and_falls_back_on_missing_file() {
        let missing = std::env::temp_dir().join("fgo_autoplay_nonexistent_ui_settings.json");
        let _ = fs::remove_file(&missing);
        let def = UiSettings::load(&missing);
        assert!(def.use_scrcpy);
        assert_eq!(def.serial, "127.0.0.1:5555");

        let custom = UiSettings {
            serial: "127.0.0.1:5565".to_string(),
            use_scrcpy: false,
            dry_run: true,
            auto_master_skill: true,
            auto_switch_mystic_code: false,
            interval_ms: 300,
            max_turns: 15,
            unknown_limit: 40,
            show_log_drawer: false,
            tap_passthrough: true,
        };
        let tmp = std::env::temp_dir().join("fgo_autoplay_test_ui_settings.json");
        custom.save(&tmp).expect("save settings");
        let loaded = UiSettings::load(&tmp);
        assert_eq!(loaded, custom);

        let mut scene = SceneConfig::default();
        loaded.apply_to_scene(&mut scene);
        assert!(scene.dry_run);
        assert!(scene.auto_master_skill);
        assert!(!scene.auto_switch_mystic_code);
        assert_eq!(scene.interval_ms, 300);
        assert_eq!(scene.max_turns, 15);
        assert_eq!(scene.unknown_limit, 40);

        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn ui_settings_falls_back_on_corrupt_json() {
        let tmp = std::env::temp_dir().join("fgo_autoplay_corrupt_ui_settings.json");
        fs::write(&tmp, "{not valid json").unwrap();
        let loaded = UiSettings::load(&tmp);
        assert_eq!(loaded, UiSettings::default());
        let _ = fs::remove_file(&tmp);
    }
}
