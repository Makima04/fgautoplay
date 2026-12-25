//! Persistent UI settings (`config/ui_settings.json`) for `fgo-gpui`.

use std::fs;
use std::path::Path;

use fgo_scene::{
    ApplePolicy, ChaldeaGateScope, DEFAULT_INTERVAL_MS, DEFAULT_MAX_TURNS, DEFAULT_UNKNOWN_LIMIT,
    QuestNavMode, SceneConfig,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiSettings {
    pub serial: String,
    pub use_scrcpy: bool,
    pub use_hybrid_scrcpy: bool,
    pub dry_run: bool,
    pub auto_master_skill: bool,
    pub auto_switch_mystic_code: bool,
    pub preferred_mystic_code_id: Option<u32>,
    pub interval_ms: u64,
    pub max_turns: u32,
    pub unknown_limit: u32,
    pub show_log_drawer: bool,
    pub tap_passthrough: bool,
    pub nav_mode: QuestNavMode,
    pub chaldea_gate_scope: ChaldeaGateScope,
    pub apple_policy: ApplePolicy,
    pub refill_limit: u32,
    pub allow_axis_fallback: bool,
    pub farm_quest_keyword: String,
    pub farm_support_servant: String,
    pub farm_max_runs: u32,
    pub battle_script: String,
    pub srv_url: String,
    pub srv_role_member: bool,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            serial: "127.0.0.1:5555".to_string(),
            use_scrcpy: true,
            use_hybrid_scrcpy: true,
            dry_run: false,
            auto_master_skill: false,
            auto_switch_mystic_code: true,
            preferred_mystic_code_id: None,
            interval_ms: DEFAULT_INTERVAL_MS,
            max_turns: DEFAULT_MAX_TURNS,
            unknown_limit: DEFAULT_UNKNOWN_LIMIT,
            show_log_drawer: true,
            tap_passthrough: false,
            nav_mode: QuestNavMode::MainStory,
            chaldea_gate_scope: ChaldeaGateScope::Both,
            apple_policy: ApplePolicy::Stop,
            refill_limit: 0,
            allow_axis_fallback: false,
            farm_quest_keyword: String::new(),
            farm_support_servant: String::new(),
            farm_max_runs: 1,
            battle_script: String::new(),
            srv_url: "http://127.0.0.1:8732".to_string(),
            srv_role_member: false,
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
        cfg.preferred_mystic_code_id = self.preferred_mystic_code_id;
        cfg.interval_ms = self.interval_ms;
        cfg.max_turns = self.max_turns;
        cfg.unknown_limit = self.unknown_limit;
        cfg.nav_mode = self.nav_mode;
        cfg.chaldea_gate_scope = self.chaldea_gate_scope;
        cfg.apple_policy = self.apple_policy;
        cfg.refill_limit = Some(self.refill_limit);
        cfg.allow_axis_fallback = self.allow_axis_fallback;
        cfg.farm_quest_keyword = self.farm_quest_keyword.clone();
        cfg.farm_support_servant = self.farm_support_servant.clone();
        cfg.farm_max_runs = self.farm_max_runs;
        cfg.battle_script = self.battle_script.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hybrid_scrcpy_defaults_true_for_legacy_json_and_round_trips_false() {
        let legacy: UiSettings = serde_json::from_str(r#"{"use_scrcpy": true}"#).unwrap();
        assert!(legacy.use_scrcpy);
        assert!(legacy.use_hybrid_scrcpy);

        let mut custom = legacy;
        custom.use_hybrid_scrcpy = false;
        let json = serde_json::to_string(&custom).unwrap();
        let decoded: UiSettings = serde_json::from_str(&json).unwrap();
        assert!(!decoded.use_hybrid_scrcpy);
    }

    #[test]
    fn srv_runner_settings_round_trip_without_member_token() {
        let mut s = UiSettings::default();
        s.srv_url = "https://fgo.example.com".into();
        s.srv_role_member = true;
        let json = serde_json::to_string(&s).unwrap();
        assert!(!json.contains("member_token"));
        let decoded: UiSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.srv_url, "https://fgo.example.com");
        assert!(decoded.srv_role_member);
    }
}
