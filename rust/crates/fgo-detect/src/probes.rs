//! CN 1280×720 screen probes and locator ROIs.

use crate::screens::Screen;
use crate::template::{DEFAULT_THRESHOLD, Rect};

#[derive(Debug, Clone, Copy)]
pub struct Probe {
    pub name: &'static str,
    pub template: &'static str,
    pub rect: Rect,
    pub screen: Option<Screen>,
    pub threshold: f64,
    /// Only validated probes run in the hot `inspect(full=false)` loop.
    pub validated: bool,
}

impl Probe {
    const fn screen_probe(
        name: &'static str,
        rect: Rect,
        screen: Screen,
        threshold: f64,
        validated: bool,
    ) -> Self {
        Self {
            name,
            template: name,
            rect,
            screen: Some(screen),
            threshold,
            validated,
        }
    }

    const fn locator(name: &'static str, rect: Rect, threshold: f64) -> Self {
        Self {
            name,
            template: name,
            rect,
            screen: None,
            threshold,
            validated: true,
        }
    }
}

pub const PROBES: &[Probe] = &[
    Probe::screen_probe("network", Rect::new(600, 480, 1100, 660), Screen::Network, DEFAULT_THRESHOLD, false),
    Probe::screen_probe("apple", Rect::new(450, 0, 850, 120), Screen::ApEmpty, DEFAULT_THRESHOLD, true),
    Probe::screen_probe("confirm_yes", Rect::new(400, 400, 1100, 700), Screen::Dialog, DEFAULT_THRESHOLD, true),
    Probe::screen_probe("confirm_exit", Rect::new(400, 400, 1100, 700), Screen::Dialog, DEFAULT_THRESHOLD, false),
    Probe::screen_probe("confirm_close", Rect::new(150, 400, 1100, 720), Screen::Dialog, DEFAULT_THRESHOLD, false),
    Probe::screen_probe("skip", Rect::new(1080, 0, 1280, 90), Screen::Story, DEFAULT_THRESHOLD, true),
    Probe::screen_probe("attack", Rect::new(1000, 520, 1280, 720), Screen::BattleSkill, DEFAULT_THRESHOLD, true),
    Probe::screen_probe("arts", Rect::new(80, 537, 131 + 257 * 4, 581), Screen::BattleCommand, 0.2, false),
    Probe::screen_probe("quick", Rect::new(80, 537, 131 + 257 * 4, 581), Screen::BattleCommand, 0.2, false),
    Probe::screen_probe("buster", Rect::new(80, 537, 131 + 257 * 4, 581), Screen::BattleCommand, 0.2, false),
    Probe::screen_probe("defeated", Rect::new(603, 100, 690, 176), Screen::Defeat, DEFAULT_THRESHOLD, false),
    Probe::screen_probe("result", Rect::new(400, 0, 900, 140), Screen::Result, DEFAULT_THRESHOLD, true),
    Probe::screen_probe("result_drop", Rect::new(80, 0, 500, 120), Screen::Result, DEFAULT_THRESHOLD, true),
    Probe::screen_probe("support", Rect::new(900, 0, 1280, 100), Screen::Support, DEFAULT_THRESHOLD, true),
    Probe::screen_probe("formation", Rect::new(1000, 600, 1280, 720), Screen::Formation, DEFAULT_THRESHOLD, true),
    Probe::screen_probe("quest", Rect::new(500, 80, 1280, 400), Screen::QuestDetail, DEFAULT_THRESHOLD, true),
    Probe::screen_probe("map", Rect::new(30, 0, 220, 90), Screen::StoryMap, DEFAULT_THRESHOLD, true),
    Probe::screen_probe("home", Rect::new(40, 0, 220, 90), Screen::Home, DEFAULT_THRESHOLD, true),
    Probe::locator("chapter_next", Rect::new(480, 80, 1280, 720), 0.19),
    Probe::locator("next_node", Rect::new(40, 70, 1260, 520), 0.26),
];

pub const CLOSE_PROBES: &[&str] = &["confirm_close", "confirm_exit"];

pub fn probe_by_name(name: &str) -> Option<&'static Probe> {
    PROBES.iter().find(|p| p.name == name)
}
