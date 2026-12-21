//! Declarative FGO CN screen topology graph and BFS shortest-path navigator (`goto_screen`).
//!
//! Inspired by `ZenlessZoneZero-OneDragon`'s `screen_info` + `screen_loader` BFS router,
//! adapted for Pure Rust + macOS Vision OCR-First (`OcrBox` predicates and button resolution).

use std::collections::{HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};

use crate::ocr_screen::{
    is_fullscreen_servant_card_preview, is_master_mission_menu, is_present_box_screen,
};
use crate::vision_ocr::OcrBox;

/// High-level non-combat navigation screens modeled in the topology graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NavScreen {
    Home,
    StoryMap,
    QuestDetail,
    EmptySpot,
    Support,
    Formation,
    MasterEquip,
    MasterMission,
    PresentBox,
    MenuOverlay,
    ServantCardPreview,
    EnhanceMenu,
    ServantEnhance,
    ServantEnhancePicker,
    Ascension,
    AscensionPicker,
    SkillEnhance,
    SkillEnhancePicker,
    CeEnhance,
    CeEnhancePicker,
    CeEnhanceMaterialPicker,
    ShopMenu,
    PurePrismShop,
    MyRoom,
    DexMenu,
    DexSpiritOrigin,
}

impl NavScreen {
    pub fn as_str(self) -> &'static str {
        match self {
            NavScreen::Home => "HOME",
            NavScreen::StoryMap => "STORY_MAP",
            NavScreen::QuestDetail => "QUEST_DETAIL",
            NavScreen::EmptySpot => "EMPTY_SPOT",
            NavScreen::Support => "SUPPORT",
            NavScreen::Formation => "FORMATION",
            NavScreen::MasterEquip => "MASTER_EQUIP",
            NavScreen::MasterMission => "MASTER_MISSION",
            NavScreen::PresentBox => "PRESENT_BOX",
            NavScreen::MenuOverlay => "MENU_OVERLAY",
            NavScreen::ServantCardPreview => "SERVANT_CARD_PREVIEW",
            NavScreen::EnhanceMenu => "ENHANCE_MENU",
            NavScreen::ServantEnhance => "SERVANT_ENHANCE",
            NavScreen::ServantEnhancePicker => "SERVANT_ENHANCE_PICKER",
            NavScreen::Ascension => "ASCENSION",
            NavScreen::AscensionPicker => "ASCENSION_PICKER",
            NavScreen::SkillEnhance => "SKILL_ENHANCE",
            NavScreen::SkillEnhancePicker => "SKILL_ENHANCE_PICKER",
            NavScreen::CeEnhance => "CE_ENHANCE",
            NavScreen::CeEnhancePicker => "CE_ENHANCE_PICKER",
            NavScreen::CeEnhanceMaterialPicker => "CE_ENHANCE_MATERIAL_PICKER",
            NavScreen::ShopMenu => "SHOP_MENU",
            NavScreen::PurePrismShop => "PURE_PRISM_SHOP",
            NavScreen::MyRoom => "MY_ROOM",
            NavScreen::DexMenu => "DEX_MENU",
            NavScreen::DexSpiritOrigin => "DEX_SPIRIT_ORIGIN",
        }
    }

    /// True for side/modal full-screen menus that `SceneRunner` should automatically exit
    /// during normal story push or farming if entered accidentally.
    pub fn is_offtrack_submenu(self) -> bool {
        matches!(
            self,
            NavScreen::MasterMission
                | NavScreen::PresentBox
                | NavScreen::MasterEquip
                | NavScreen::MenuOverlay
                | NavScreen::ServantCardPreview
        )
    }
}

/// How an edge transitions from one `NavScreen` to another (logical 1280×720).
#[derive(Debug, Clone, Copy)]
pub enum NavAction {
    /// OCR-first button lookup inside `[x0, y0, x1, y1]`, falling back to `fallback` tap.
    OcrButton {
        roi: [f64; 4],
        labels: &'static [&'static str],
        fallback: (i32, i32),
    },
    /// Fixed logical tap for pure-graphic HUD elements without reliable text.
    FixedTap((i32, i32)),
}

impl NavAction {
    /// Resolve the best logical 1280×720 tap coordinate using live `OcrBox`es.
    pub fn resolve_tap(self, boxes: &[OcrBox]) -> (i32, i32) {
        match self {
            NavAction::FixedTap(pt) => pt,
            NavAction::OcrButton {
                roi: [x0, y0, x1, y1],
                labels,
                fallback,
            } => {
                // Prefer exact button text match inside ROI.
                if let Some(b) = boxes.iter().find(|b| {
                    let cx = 0.5 * (b.x0 + b.x1);
                    let cy = 0.5 * (b.y0 + b.y1);
                    if cx < x0 || cx > x1 || cy < y0 || cy > y1 {
                        return false;
                    }
                    let t = b.text.trim();
                    labels.iter().any(|&lbl| t == lbl)
                }) {
                    return (
                        (0.5 * (b.x0 + b.x1)).round() as i32,
                        (0.5 * (b.y0 + b.y1)).round() as i32,
                    );
                }
                // Fallback to substring match inside ROI.
                if let Some(b) = boxes.iter().find(|b| {
                    let cx = 0.5 * (b.x0 + b.x1);
                    let cy = 0.5 * (b.y0 + b.y1);
                    if cx < x0 || cx > x1 || cy < y0 || cy > y1 {
                        return false;
                    }
                    let t = b.text.trim();
                    labels.iter().any(|&lbl| t.contains(lbl))
                }) {
                    return (
                        (0.5 * (b.x0 + b.x1)).round() as i32,
                        (0.5 * (b.y0 + b.y1)).round() as i32,
                    );
                }
                fallback
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct NavEdge {
    pub from: NavScreen,
    pub to: NavScreen,
    pub action: NavAction,
    pub reason: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NavStep {
    pub from: NavScreen,
    pub next: NavScreen,
    pub tap: (i32, i32),
    pub reason: &'static str,
    pub remaining_hops: usize,
}

/// Directed navigation graph over FGO CN non-combat screens.
#[derive(Debug, Clone)]
pub struct ScreenGraph {
    edges: Vec<NavEdge>,
}

impl ScreenGraph {
    pub fn new(edges: Vec<NavEdge>) -> Self {
        Self { edges }
    }

    /// Canonical FGO CN screen navigation graph (1280×720 logical coordinates).
    pub fn default_cn() -> Self {
        const TOP_LEFT_ROI: [f64; 4] = [0.0, 0.0, 220.0, 100.0];
        const BOTTOM_HUD_ROI: [f64; 4] = [280.0, 560.0, 1280.0, 720.0];
        const MENU_BTN_ROI: [f64; 4] = [1100.0, 610.0, 1270.0, 710.0];
        const CLOSE_BACK: &[&str] = &["关闭", "返回"];
        const BACK_HOME: &[&str] = &["返回强化", "返回", "主页", "关闭"];

        Self::new(vec![
            // Submenu exits back to Home / parent
            NavEdge {
                from: NavScreen::MasterMission,
                to: NavScreen::Home,
                action: NavAction::OcrButton {
                    roi: TOP_LEFT_ROI,
                    labels: CLOSE_BACK,
                    fallback: (100, 45),
                },
                reason: "nav_exit_master_mission",
            },
            NavEdge {
                from: NavScreen::PresentBox,
                to: NavScreen::Home,
                action: NavAction::OcrButton {
                    roi: TOP_LEFT_ROI,
                    labels: CLOSE_BACK,
                    fallback: (100, 45),
                },
                reason: "nav_exit_present_box",
            },
            NavEdge {
                from: NavScreen::MasterEquip,
                to: NavScreen::Formation,
                action: NavAction::OcrButton {
                    roi: TOP_LEFT_ROI,
                    labels: CLOSE_BACK,
                    fallback: (85, 45),
                },
                reason: "nav_exit_master_equip",
            },
            NavEdge {
                from: NavScreen::MenuOverlay,
                to: NavScreen::Home,
                action: NavAction::OcrButton {
                    roi: [1080.0, 420.0, 1265.0, 530.0],
                    labels: &["关闭", "返回"],
                    fallback: (1187, 473),
                },
                reason: "nav_exit_menu_overlay",
            },
            NavEdge {
                from: NavScreen::ServantCardPreview,
                to: NavScreen::Home,
                action: NavAction::FixedTap((640, 360)),
                reason: "nav_exit_servant_card_preview",
            },
            // Quest preparation chain unwinding back to StoryMap -> Home
            NavEdge {
                from: NavScreen::Formation,
                to: NavScreen::Support,
                action: NavAction::OcrButton {
                    roi: TOP_LEFT_ROI,
                    labels: &["返回"],
                    fallback: (90, 42),
                },
                reason: "nav_formation_to_support",
            },
            NavEdge {
                from: NavScreen::Support,
                to: NavScreen::QuestDetail,
                action: NavAction::OcrButton {
                    roi: TOP_LEFT_ROI,
                    labels: &["返回"],
                    fallback: (90, 42),
                },
                reason: "nav_support_to_quest",
            },
            NavEdge {
                from: NavScreen::QuestDetail,
                to: NavScreen::StoryMap,
                action: NavAction::OcrButton {
                    roi: TOP_LEFT_ROI,
                    labels: BACK_HOME,
                    fallback: (115, 42),
                },
                reason: "nav_quest_to_map",
            },
            NavEdge {
                from: NavScreen::EmptySpot,
                to: NavScreen::StoryMap,
                action: NavAction::OcrButton {
                    roi: TOP_LEFT_ROI,
                    labels: CLOSE_BACK,
                    fallback: (115, 42),
                },
                reason: "nav_empty_spot_to_map",
            },
            NavEdge {
                from: NavScreen::StoryMap,
                to: NavScreen::Home,
                action: NavAction::OcrButton {
                    roi: TOP_LEFT_ROI,
                    labels: BACK_HOME,
                    fallback: (115, 42),
                },
                reason: "nav_map_to_home",
            },
            // Forward entries from Home / StoryMap bottom HUD into daily submenus
            NavEdge {
                from: NavScreen::Home,
                to: NavScreen::PresentBox,
                action: NavAction::OcrButton {
                    roi: BOTTOM_HUD_ROI,
                    labels: &["礼物箱", "礼物盒", "礼物"],
                    fallback: (420, 665),
                },
                reason: "nav_home_to_present_box",
            },
            NavEdge {
                from: NavScreen::Home,
                to: NavScreen::MasterMission,
                action: NavAction::OcrButton {
                    roi: BOTTOM_HUD_ROI,
                    labels: &["御主任务", "任务"],
                    fallback: (545, 665),
                },
                reason: "nav_home_to_master_mission",
            },
            NavEdge {
                from: NavScreen::StoryMap,
                to: NavScreen::PresentBox,
                action: NavAction::OcrButton {
                    roi: BOTTOM_HUD_ROI,
                    labels: &["礼物箱", "礼物盒", "礼物"],
                    fallback: (420, 665),
                },
                reason: "nav_map_to_present_box",
            },
            NavEdge {
                from: NavScreen::StoryMap,
                to: NavScreen::MasterMission,
                action: NavAction::OcrButton {
                    roi: BOTTOM_HUD_ROI,
                    labels: &["御主任务", "任务"],
                    fallback: (545, 665),
                },
                reason: "nav_map_to_master_mission",
            },
            // Bottom-right main menu drawer entries (Home / Enhance / Shop / MyRoom)
            NavEdge {
                from: NavScreen::Home,
                to: NavScreen::MenuOverlay,
                action: NavAction::OcrButton {
                    roi: MENU_BTN_ROI,
                    labels: &["菜单"],
                    fallback: (1188, 655),
                },
                reason: "nav_home_to_menu",
            },
            NavEdge {
                from: NavScreen::StoryMap,
                to: NavScreen::MenuOverlay,
                action: NavAction::OcrButton {
                    roi: MENU_BTN_ROI,
                    labels: &["菜单"],
                    fallback: (1188, 655),
                },
                reason: "nav_map_to_menu",
            },
            NavEdge {
                from: NavScreen::MenuOverlay,
                to: NavScreen::EnhanceMenu,
                action: NavAction::OcrButton {
                    roi: [410.0, 560.0, 550.0, 690.0],
                    labels: &["强化"],
                    fallback: (473, 600),
                },
                reason: "nav_menu_to_enhance",
            },
            NavEdge {
                from: NavScreen::MenuOverlay,
                to: NavScreen::ShopMenu,
                action: NavAction::OcrButton {
                    roi: [740.0, 560.0, 880.0, 690.0],
                    labels: &["商店"],
                    fallback: (807, 600),
                },
                reason: "nav_menu_to_shop",
            },
            NavEdge {
                from: NavScreen::MenuOverlay,
                to: NavScreen::MyRoom,
                action: NavAction::OcrButton {
                    roi: [1085.0, 560.0, 1240.0, 690.0],
                    labels: &["个人空间"],
                    fallback: (1140, 600),
                },
                reason: "nav_menu_to_my_room",
            },
            // Enhancement menu <-> ServantEnhance / Ascension / SkillEnhance + Pickers
            NavEdge {
                from: NavScreen::EnhanceMenu,
                to: NavScreen::Home,
                action: NavAction::OcrButton {
                    roi: TOP_LEFT_ROI,
                    labels: BACK_HOME,
                    fallback: (100, 45),
                },
                reason: "nav_enhance_to_home",
            },
            NavEdge {
                from: NavScreen::EnhanceMenu,
                to: NavScreen::MenuOverlay,
                action: NavAction::OcrButton {
                    roi: MENU_BTN_ROI,
                    labels: &["菜单"],
                    fallback: (1188, 655),
                },
                reason: "nav_enhance_to_menu",
            },
            NavEdge {
                from: NavScreen::EnhanceMenu,
                to: NavScreen::ServantEnhance,
                action: NavAction::OcrButton {
                    roi: [650.0, 95.0, 1220.0, 225.0],
                    labels: &["从者强化"],
                    fallback: (960, 155),
                },
                reason: "nav_enhance_to_servant",
            },
            NavEdge {
                from: NavScreen::EnhanceMenu,
                to: NavScreen::SkillEnhance,
                action: NavAction::OcrButton {
                    roi: [650.0, 240.0, 1220.0, 380.0],
                    labels: &["从者技能强化", "技能强化"],
                    fallback: (960, 305),
                },
                reason: "nav_enhance_to_skill",
            },
            NavEdge {
                from: NavScreen::EnhanceMenu,
                to: NavScreen::CeEnhance,
                action: NavAction::OcrButton {
                    roi: [650.0, 380.0, 1220.0, 530.0],
                    labels: &["概念礼装强化", "礼装强化"],
                    fallback: (960, 455),
                },
                reason: "nav_enhance_to_ce",
            },
            NavEdge {
                from: NavScreen::EnhanceMenu,
                to: NavScreen::Ascension,
                action: NavAction::OcrButton {
                    roi: [650.0, 540.0, 1140.0, 660.0],
                    labels: &["灵基再临"],
                    fallback: (940, 605),
                },
                reason: "nav_enhance_to_ascension",
            },
            NavEdge {
                from: NavScreen::ServantEnhance,
                to: NavScreen::EnhanceMenu,
                action: NavAction::OcrButton {
                    roi: TOP_LEFT_ROI,
                    labels: BACK_HOME,
                    fallback: (100, 45),
                },
                reason: "nav_servant_enhance_back",
            },
            NavEdge {
                from: NavScreen::ServantEnhancePicker,
                to: NavScreen::ServantEnhance,
                action: NavAction::OcrButton {
                    roi: TOP_LEFT_ROI,
                    labels: CLOSE_BACK,
                    fallback: (100, 45),
                },
                reason: "nav_servant_picker_close",
            },
            NavEdge {
                from: NavScreen::Ascension,
                to: NavScreen::EnhanceMenu,
                action: NavAction::OcrButton {
                    roi: TOP_LEFT_ROI,
                    labels: BACK_HOME,
                    fallback: (100, 45),
                },
                reason: "nav_ascension_back",
            },
            NavEdge {
                from: NavScreen::AscensionPicker,
                to: NavScreen::Ascension,
                action: NavAction::OcrButton {
                    roi: TOP_LEFT_ROI,
                    labels: CLOSE_BACK,
                    fallback: (100, 45),
                },
                reason: "nav_ascension_picker_close",
            },
            NavEdge {
                from: NavScreen::SkillEnhance,
                to: NavScreen::EnhanceMenu,
                action: NavAction::OcrButton {
                    roi: TOP_LEFT_ROI,
                    labels: BACK_HOME,
                    fallback: (100, 45),
                },
                reason: "nav_skill_enhance_back",
            },
            NavEdge {
                from: NavScreen::SkillEnhancePicker,
                to: NavScreen::SkillEnhance,
                action: NavAction::OcrButton {
                    roi: TOP_LEFT_ROI,
                    labels: CLOSE_BACK,
                    fallback: (100, 45),
                },
                reason: "nav_skill_picker_close",
            },
            NavEdge {
                from: NavScreen::CeEnhance,
                to: NavScreen::EnhanceMenu,
                action: NavAction::OcrButton {
                    roi: TOP_LEFT_ROI,
                    labels: BACK_HOME,
                    fallback: (100, 45),
                },
                reason: "nav_ce_enhance_back",
            },
            NavEdge {
                from: NavScreen::CeEnhancePicker,
                to: NavScreen::CeEnhance,
                action: NavAction::OcrButton {
                    roi: TOP_LEFT_ROI,
                    labels: CLOSE_BACK,
                    fallback: (100, 45),
                },
                reason: "nav_ce_picker_close",
            },
            NavEdge {
                from: NavScreen::CeEnhanceMaterialPicker,
                to: NavScreen::CeEnhance,
                action: NavAction::OcrButton {
                    roi: TOP_LEFT_ROI,
                    labels: CLOSE_BACK,
                    fallback: (100, 45),
                },
                reason: "nav_ce_material_picker_close",
            },
            // Da Vinci Workshop (ShopMenu) <-> PurePrismShop
            NavEdge {
                from: NavScreen::ShopMenu,
                to: NavScreen::Home,
                action: NavAction::OcrButton {
                    roi: TOP_LEFT_ROI,
                    labels: BACK_HOME,
                    fallback: (100, 45),
                },
                reason: "nav_shop_to_home",
            },
            NavEdge {
                from: NavScreen::ShopMenu,
                to: NavScreen::MenuOverlay,
                action: NavAction::OcrButton {
                    roi: MENU_BTN_ROI,
                    labels: &["菜单"],
                    fallback: (1188, 655),
                },
                reason: "nav_shop_to_menu",
            },
            NavEdge {
                from: NavScreen::ShopMenu,
                to: NavScreen::PurePrismShop,
                action: NavAction::OcrButton {
                    roi: [650.0, 560.0, 1140.0, 700.0],
                    labels: &["纯净棱镜兑换", "纯净棱镜兑", "纯净棱镜交换", "纯净棱镜"],
                    fallback: (940, 640),
                },
                reason: "nav_shop_to_pure_prism",
            },
            NavEdge {
                from: NavScreen::PurePrismShop,
                to: NavScreen::ShopMenu,
                action: NavAction::OcrButton {
                    roi: TOP_LEFT_ROI,
                    labels: BACK_HOME,
                    fallback: (100, 45),
                },
                reason: "nav_pure_prism_back",
            },
            NavEdge {
                from: NavScreen::PurePrismShop,
                to: NavScreen::MenuOverlay,
                action: NavAction::OcrButton {
                    roi: MENU_BTN_ROI,
                    labels: &["菜单"],
                    fallback: (1188, 655),
                },
                reason: "nav_pure_prism_to_menu",
            },
            // My Room -> Servant Dex -> Spirit Origin List (图鉴 -> 灵基一览)
            NavEdge {
                from: NavScreen::MyRoom,
                to: NavScreen::Home,
                action: NavAction::OcrButton {
                    roi: TOP_LEFT_ROI,
                    labels: CLOSE_BACK,
                    fallback: (100, 45),
                },
                reason: "nav_my_room_to_home",
            },
            NavEdge {
                from: NavScreen::MyRoom,
                to: NavScreen::MenuOverlay,
                action: NavAction::OcrButton {
                    roi: MENU_BTN_ROI,
                    labels: &["菜单"],
                    fallback: (1188, 655),
                },
                reason: "nav_my_room_to_menu",
            },
            NavEdge {
                from: NavScreen::MyRoom,
                to: NavScreen::DexMenu,
                action: NavAction::OcrButton {
                    roi: [620.0, 240.0, 1220.0, 410.0],
                    labels: &["图鉴（从者）", "图鉴(从者)", "图鉴（从者", "从者"],
                    fallback: (945, 320),
                },
                reason: "nav_my_room_to_dex",
            },
            NavEdge {
                from: NavScreen::DexMenu,
                to: NavScreen::MyRoom,
                action: NavAction::OcrButton {
                    roi: TOP_LEFT_ROI,
                    labels: CLOSE_BACK,
                    fallback: (100, 45),
                },
                reason: "nav_dex_to_my_room",
            },
            NavEdge {
                from: NavScreen::DexMenu,
                to: NavScreen::MenuOverlay,
                action: NavAction::OcrButton {
                    roi: MENU_BTN_ROI,
                    labels: &["菜单"],
                    fallback: (1188, 655),
                },
                reason: "nav_dex_to_menu",
            },
            NavEdge {
                from: NavScreen::DexMenu,
                to: NavScreen::DexSpiritOrigin,
                action: NavAction::OcrButton {
                    roi: [620.0, 100.0, 1220.0, 260.0],
                    labels: &["灵基一览"],
                    fallback: (945, 175),
                },
                reason: "nav_dex_to_spirit_origin",
            },
            NavEdge {
                from: NavScreen::DexSpiritOrigin,
                to: NavScreen::DexMenu,
                action: NavAction::OcrButton {
                    roi: TOP_LEFT_ROI,
                    labels: CLOSE_BACK,
                    fallback: (100, 45),
                },
                reason: "nav_spirit_origin_back",
            },
        ])
    }

    /// Breadth-First Search shortest edge sequence from `from` to `to`.
    /// Returns `Some(vec![])` if `from == to`, or `None` if no path exists.
    pub fn shortest_path(&self, from: NavScreen, to: NavScreen) -> Option<Vec<NavEdge>> {
        if from == to {
            return Some(Vec::new());
        }
        let mut queue = VecDeque::new();
        let mut visited = HashSet::new();
        let mut parent: HashMap<NavScreen, (NavScreen, NavEdge)> = HashMap::new();

        visited.insert(from);
        queue.push_back(from);

        while let Some(curr) = queue.pop_front() {
            for &edge in self.edges.iter().filter(|e| e.from == curr) {
                if !visited.insert(edge.to) {
                    continue;
                }
                parent.insert(edge.to, (curr, edge));
                if edge.to == to {
                    let mut path = Vec::new();
                    let mut node = to;
                    while let Some(&(prev, e)) = parent.get(&node) {
                        path.push(e);
                        node = prev;
                        if node == from {
                            break;
                        }
                    }
                    path.reverse();
                    return Some(path);
                }
                queue.push_back(edge.to);
            }
        }
        None
    }

    /// Compute the next concrete tap along the shortest path from `from` to `to`.
    pub fn next_step(&self, from: NavScreen, to: NavScreen, boxes: &[OcrBox]) -> Option<NavStep> {
        let path = self.shortest_path(from, to)?;
        let first = *path.first()?;
        Some(NavStep {
            from,
            next: first.to,
            tap: first.action.resolve_tap(boxes),
            reason: first.reason,
            remaining_hops: path.len(),
        })
    }

    /// Generic off-track submenu recovery: if `boxes` indicate an off-track full-screen
    /// submenu (`MasterMission`, `PresentBox`, `MasterEquip`, `MenuOverlay`), return the
    /// exit tap resolved via the graph.
    pub fn recovery_exit_tap(&self, boxes: &[OcrBox]) -> Option<(NavScreen, (i32, i32), &'static str)> {
        let current = classify_nav_screen(boxes)?;
        if !current.is_offtrack_submenu() {
            return None;
        }
        let target = if current == NavScreen::MasterEquip {
            NavScreen::Formation
        } else {
            NavScreen::Home
        };
        let step = self.next_step(current, target, boxes)?;
        Some((current, step.tap, step.reason))
    }
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

fn has_header_title(boxes: &[OcrBox], keywords: &[&str]) -> bool {
    boxes.iter().any(|b| {
        b.cy() <= 95.0 && keywords.iter().any(|k| b.text.trim().contains(k))
    })
}

/// OCR-first classifier mapping raw `OcrBox`es to a high-level `NavScreen`.
pub fn classify_nav_screen(boxes: &[OcrBox]) -> Option<NavScreen> {
    if boxes.is_empty() {
        return None;
    }
    let full_text: String = boxes
        .iter()
        .map(|b| b.text.trim())
        .collect::<Vec<_>>()
        .join(" ");

    if (full_text.contains("御主装备") || full_text.contains("滑动可更换魔术礼装"))
        && full_text.contains("魔术礼装")
    {
        return Some(NavScreen::MasterEquip);
    }
    if is_present_box_screen(boxes, &full_text) {
        return Some(NavScreen::PresentBox);
    }
    if is_master_mission_menu(boxes, &full_text) {
        return Some(NavScreen::MasterMission);
    }
    // Bottom-right expanded main menu drawer (编队 / 强化 / 召唤 / 商店 / 个人空间 / 好友 + right 关闭).
    let menu_hits = ["编队", "强化", "召唤", "商店", "个人空间", "好友"]
        .iter()
        .filter(|&&kw| {
            boxes.iter().any(|b| b.cy() >= 560.0 && b.text.contains(kw))
        })
        .count();
    let has_drawer_close = boxes.iter().any(|b| {
        let cx = 0.5 * (b.x0 + b.x1);
        let cy = b.cy();
        cx >= 1060.0 && cy >= 410.0 && cy <= 710.0 && b.text.trim().contains("关闭")
    });
    if menu_hits >= 3 && has_drawer_close {
        return Some(NavScreen::MenuOverlay);
    }
    if is_fullscreen_servant_card_preview(boxes) {
        return Some(NavScreen::ServantCardPreview);
    }

    // My Room -> Dex -> Spirit Origin List (灵基一览)
    if has_header_title(boxes, &["灵基一览"])
        && contains_any(&full_text, &["编号顺序", "概念礼装", "指令纹章", "编号", "升序", "降序"])
    {
        return Some(NavScreen::DexSpiritOrigin);
    }
    if has_header_title(boxes, &["图鉴"])
        && contains_any(&full_text, &["灵基一览", "灵衣一览", "与从者的记录", "持有从者币"])
    {
        return Some(NavScreen::DexMenu);
    }
    if has_header_title(boxes, &["个人空间"])
        && contains_any(&full_text, &["图鉴", "道具一览", "再临阶段", "显示切换"])
    {
        return Some(NavScreen::MyRoom);
    }

    // Enhancement sub-screens & their servant pickers (checked BEFORE Shop/PurePrism because
    // Ascension displays `获得纯净棱镜×1` and `升级剩余`!).
    let is_picker_overlay = contains_any(
        &full_text,
        &[
            "持有从者",
            "选择对象",
            "统一锁定",
            "请选择想要强化",
            "筛选设定",
            "回到初始设定",
            "仅在列表中显示",
        ],
    ) || (full_text.contains("筛选") && contains_any(&full_text, &["等级顺序", "降序", "升序"]));

    if has_header_title(boxes, &["从者强化"]) {
        if is_picker_overlay {
            return Some(NavScreen::ServantEnhancePicker);
        }
        if contains_any(
            &full_text,
            &[
                "推荐选择",
                "推荐素材选择",
                "自动选择",
                "强化用素材",
                "强化结果",
                "强化所需量子",
                "持有量子",
                "想要强化的从者",
                "强化",
            ],
        ) {
            return Some(NavScreen::ServantEnhance);
        }
    }
    if has_header_title(boxes, &["灵基再临"]) {
        if is_picker_overlay {
            return Some(NavScreen::AscensionPicker);
        }
        if contains_any(
            &full_text,
            &[
                "灵基再临结果",
                "灵基再临必要道具",
                "所需素材",
                "强化所需量子",
                "持有量子",
                "消耗QP",
                "主要获取来源",
                "主要狭取来源",
                "混沌",
                "再临",
                "进化",
            ],
        ) {
            return Some(NavScreen::Ascension);
        }
    }
    if has_header_title(boxes, &["技能强化", "从者技能强化"]) {
        if is_picker_overlay {
            return Some(NavScreen::SkillEnhancePicker);
        }
        if contains_any(
            &full_text,
            &[
                "持有技能",
                "技能强化必要道具",
                "强化所需量子",
                "持有量子",
                "消耗QP",
                "充能时间",
                "等级",
                "Lv",
                "未开放",
            ],
        ) {
            return Some(NavScreen::SkillEnhance);
        }
    }
    if has_header_title(boxes, &["概念礼装强化", "礼装强化"]) {
        if contains_any(
            &full_text,
            &[
                "请选择作为强化素材",
                "作为强化素材的概念礼装",
                "已选中",
                "清除全部选择",
                "强化用素材选择",
            ],
        ) {
            return Some(NavScreen::CeEnhanceMaterialPicker);
        }
        // Note: on `CE_ENHANCE`, the right blue banner still reads `请选择想要强化的概念礼装`
        // even after a base CE is loaded, so never treat `请选择想要强化` alone as a CE picker.
        let is_ce_base_picker = contains_any(
            &full_text,
            &[
                "持有概念礼装",
                "所持概念礼装",
                "选择概念礼装",
                "选择对象",
                "统一锁定",
                "统一标记",
                "筛选设定",
                "回到初始设定",
                "仅在列表中显示",
            ],
        ) || (full_text.contains("筛选")
            && contains_any(&full_text, &["稀有度顺序", "等级顺序", "降序", "升序"]));
        if is_ce_base_picker {
            return Some(NavScreen::CeEnhancePicker);
        }
        if contains_any(
            &full_text,
            &[
                "推荐选择",
                "推荐素材选择",
                "自动选择",
                "强化用素材",
                "强化结果",
                "强化所需量子",
                "持有量子",
                "想要强化的概念礼装",
                "强化",
            ],
        ) {
            return Some(NavScreen::CeEnhance);
        }
    }
    // Picker filter/sort modal may occlude the word `从者` in `从者强化` leaving `强化` in header.
    if is_picker_overlay && has_header_title(boxes, &["强化"]) {
        if full_text.contains("芙芙") || full_text.contains("经验值") {
            return Some(NavScreen::ServantEnhancePicker);
        }
        return Some(NavScreen::ServantEnhancePicker);
    }

    // Pure Prism Exchange shop vs Da Vinci Workshop main menu.
    // Note: In FGO CN, the Pure Prism shop header still says `达•芬奇工房` (with U+2022 bullet
    // or Vision OCR `达。芬奇工房` U+3002) and never contains `纯净棱镜` unless the exchange modal is open!
    let is_davinci_header = has_header_title(
        boxes,
        &[
            "达·芬奇工房",
            "达•芬奇工房",
            "达。芬奇工房",
            "达芬奇工房",
            "芬奇工房",
        ],
    );
    let is_pure_prism_content = contains_any(
        &full_text,
        &[
            "所持数",
            "技能强化&灵基再临素材",
            "灵基再临素材",
            "技能强化素材",
            "再临素材",
            "交换时间还剩",
            "安换时间还剩",
            "安換时间还剩",
            "时间还剩",
            "需要 纯净棱镜",
            "兑换后追加至所持道具",
            "兄换后追加至所持道具",
        ],
    );
    if has_header_title(boxes, &["纯净棱镜"])
        || (is_davinci_header && is_pure_prism_content)
        || (full_text.contains("所持数") && contains_any(&full_text, &["剩余", "1年以上", "100次"]))
    {
        return Some(NavScreen::PurePrismShop);
    }
    if is_davinci_header
        || (contains_any(&full_text, &["魔力棱镜", "稀有魔力棱镜", "灵基变还", "活动道具交换", "纯净棱镜兑", "巡灵之叶"])
            && contains_any(&full_text, &["交换", "兑换", "商店", "达·芬奇", "达•芬奇", "达芬奇", "活动道具"]))
    {
        return Some(NavScreen::ShopMenu);
    }

    // Enhancement hub menu (shows multiple enhancement entries simultaneously).
    let enhance_hits = ["从者强化", "技能强化", "灵基再临", "宝具强化", "概念礼装强化"]
        .iter()
        .filter(|&&kw| full_text.contains(kw))
        .count();
    if enhance_hits >= 3 {
        return Some(NavScreen::EnhanceMenu);
    }
    if contains_any(&full_text, &["开始任务", "队伍编成", "魔术礼装"]) {
        return Some(NavScreen::Formation);
    }
    if contains_any(&full_text, &["助战选择", "列表更新", "选择助战"]) {
        return Some(NavScreen::Support);
    }
    if contains_any(&full_text, &["无任何关卡", "没有关卡"]) {
        return Some(NavScreen::EmptySpot);
    }
    if full_text.contains("消耗AP") || full_text.contains("推荐等级") {
        return Some(NavScreen::QuestDetail);
    }
    if contains_any(
        &full_text,
        &[
            "迦勒底之门",
            "特异点",
            "亚种特异点",
            "异闻带",
            "终局特异点",
            "奏章",
        ],
    ) && contains_any(
        &full_text,
        &[
            "最新记录",
            "目录",
            "幕间物语",
            "自由关卡",
            "第1部",
            "第2部",
            "菜单",
            "公告",
            "礼物箱",
        ],
    ) {
        return Some(NavScreen::Home);
    }
    let has_bottom_right_menu = boxes.iter().any(|b| {
        let cx = 0.5 * (b.x0 + b.x1);
        let cy = b.cy();
        cx >= 1080.0 && cy >= 590.0 && b.text.trim().contains("菜单")
    });
    let is_blocking_modal = contains_any(
        &full_text,
        &[
            "主要获取来源",
            "点击获取来源",
            "移动至对应界面",
            "是否进行",
            "推荐素材选择",
            "筛选设定",
            "兑换后追加至所持道具",
            "需要 纯净棱镜",
        ],
    );
    let is_enhance_or_result_overlay = contains_any(
        &full_text,
        &[
            "技能强化",
            "从者强化",
            "灵基再临",
            "概念礼装强化",
            "技能 等级提升",
            "技能等级提升",
            "SKILL LEVEL UP",
            "LEVEL UP",
            "请点击游戏界面",
            "点击游戏界面",
            "追加报酬",
            "圣肖像进化",
            "大成功",
            "极大成功",
            "持有技能",
            "充能时间",
            "强化所需量子",
            "重新选择",
        ],
    );
    let has_top_left_close = boxes.iter().any(|b| {
        let cx = 0.5 * (b.x0 + b.x1);
        let cy = b.cy();
        cx <= 220.0 && cy <= 95.0 && contains_any(b.text.trim(), &["关闭", "天闭"])
    });
    if !is_blocking_modal && !is_enhance_or_result_overlay && !has_top_left_close {
        if full_text.contains("地图") || (full_text.contains("返回") && has_bottom_right_menu) {
            return Some(NavScreen::StoryMap);
        }
        // Any non-modal hub/event/terminal screen with the standard bottom-right `菜单` button
        // (e.g., Terminal scrolled to limited-time events or Chaldea Gate with no `返回` button)
        // can open `MenuOverlay` directly via `Home` / `StoryMap`.
        if has_bottom_right_menu {
            return Some(NavScreen::Home);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ob(text: &str, x0: f64, y0: f64, x1: f64, y1: f64) -> OcrBox {
        OcrBox {
            text: text.to_string(),
            score: 0.99,
            x0,
            y0,
            x1,
            y1,
        }
    }

    #[test]
    fn bfs_shortest_path_routes_multi_hop_and_handles_unreachable() {
        let g = ScreenGraph::default_cn();

        // Formation -> Support -> QuestDetail -> StoryMap -> Home (4 hops)
        let path = g
            .shortest_path(NavScreen::Formation, NavScreen::Home)
            .expect("Formation -> Home should be reachable");
        let seq: Vec<NavScreen> = path.iter().map(|e| e.to).collect();
        assert_eq!(
            seq,
            vec![
                NavScreen::Support,
                NavScreen::QuestDetail,
                NavScreen::StoryMap,
                NavScreen::Home
            ]
        );

        // Same screen -> 0 hops
        assert!(g.shortest_path(NavScreen::Home, NavScreen::Home).unwrap().is_empty());

        // Home -> MasterMission (1 hop)
        let to_mm = g
            .shortest_path(NavScreen::Home, NavScreen::MasterMission)
            .unwrap();
        assert_eq!(to_mm.len(), 1);
        assert_eq!(to_mm[0].reason, "nav_home_to_master_mission");

        // PresentBox -> MasterMission goes PresentBox -> Home -> MasterMission (2 hops)
        let pb_to_mm = g
            .shortest_path(NavScreen::PresentBox, NavScreen::MasterMission)
            .unwrap();
        assert_eq!(pb_to_mm.len(), 2);
        assert_eq!(pb_to_mm[0].to, NavScreen::Home);
        assert_eq!(pb_to_mm[1].to, NavScreen::MasterMission);

        // Home -> Formation has no direct edge in static graph -> None
        assert!(g.shortest_path(NavScreen::Home, NavScreen::Formation).is_none());
    }

    #[test]
    fn bfs_routes_between_enhance_screens_and_pure_prism_shop() {
        let g = ScreenGraph::default_cn();

        let to_shop = g
            .shortest_path(NavScreen::SkillEnhance, NavScreen::PurePrismShop)
            .expect("SkillEnhance -> PurePrismShop should be reachable");
        let seq: Vec<NavScreen> = to_shop.iter().map(|e| e.to).collect();
        assert_eq!(
            seq,
            vec![
                NavScreen::EnhanceMenu,
                NavScreen::MenuOverlay,
                NavScreen::ShopMenu,
                NavScreen::PurePrismShop,
            ]
        );

        let back_to_asc = g
            .shortest_path(NavScreen::PurePrismShop, NavScreen::Ascension)
            .expect("PurePrismShop -> Ascension should be reachable");
        let back_seq: Vec<NavScreen> = back_to_asc.iter().map(|e| e.to).collect();
        assert_eq!(
            back_seq,
            vec![
                NavScreen::MenuOverlay,
                NavScreen::EnhanceMenu,
                NavScreen::Ascension,
            ]
        );

        let to_dex = g
            .shortest_path(NavScreen::EnhanceMenu, NavScreen::DexSpiritOrigin)
            .expect("EnhanceMenu -> DexSpiritOrigin should be reachable");
        let dex_seq: Vec<NavScreen> = to_dex.iter().map(|e| e.to).collect();
        assert_eq!(
            dex_seq,
            vec![
                NavScreen::MenuOverlay,
                NavScreen::MyRoom,
                NavScreen::DexMenu,
                NavScreen::DexSpiritOrigin,
            ]
        );
    }

    #[test]
    fn classifies_enhance_and_pure_prism_screens() {
        let servant_enhance = vec![
            ob("返回", 40.0, 20.0, 120.0, 60.0),
            ob("从者强化", 180.0, 20.0, 340.0, 60.0),
            ob("自动选择", 980.0, 115.0, 1120.0, 155.0),
            ob("强化", 1040.0, 635.0, 1190.0, 685.0),
        ];
        assert_eq!(classify_nav_screen(&servant_enhance), Some(NavScreen::ServantEnhance));

        let skill_enhance = vec![
            ob("返回", 40.0, 20.0, 120.0, 60.0),
            ob("从者技能强化", 180.0, 20.0, 380.0, 60.0),
            ob("Lv.4", 600.0, 220.0, 680.0, 250.0),
            ob("消耗QP", 820.0, 560.0, 940.0, 590.0),
        ];
        assert_eq!(classify_nav_screen(&skill_enhance), Some(NavScreen::SkillEnhance));

        let pure_prism = vec![
            ob("返回", 40.0, 20.0, 120.0, 60.0),
            ob("纯净棱镜交换", 180.0, 20.0, 380.0, 60.0),
            ob("英雄之证", 420.0, 210.0, 560.0, 245.0),
            ob("剩余 100", 860.0, 210.0, 960.0, 245.0),
        ];
        assert_eq!(classify_nav_screen(&pure_prism), Some(NavScreen::PurePrismShop));

        let ce_enhance = vec![
            ob("返回", 40.0, 20.0, 120.0, 60.0),
            ob("概念礼装强化", 180.0, 20.0, 380.0, 60.0),
            ob("请选择想要强化的概念礼装", 420.0, 105.0, 740.0, 138.0),
            ob("推荐选择", 980.0, 145.0, 1120.0, 185.0),
            ob("强化", 1040.0, 635.0, 1190.0, 685.0),
        ];
        assert_eq!(classify_nav_screen(&ce_enhance), Some(NavScreen::CeEnhance));

        let ce_picker = vec![
            ob("关闭", 40.0, 20.0, 120.0, 60.0),
            ob("概念礼装强化", 180.0, 20.0, 380.0, 60.0),
            ob("持有概念礼装", 420.0, 120.0, 620.0, 155.0),
        ];
        assert_eq!(classify_nav_screen(&ce_picker), Some(NavScreen::CeEnhancePicker));

        let ce_material_picker = vec![
            ob("关闭", 40.0, 20.0, 120.0, 60.0),
            ob("请选择作为强化素材的概念礼装。", 180.0, 12.0, 480.0, 35.0),
            ob("概念礼装强化&进化", 780.0, 20.0, 1220.0, 65.0),
            ob("持有概念礼装: 921/1000", 80.0, 110.0, 340.0, 145.0),
            ob("已选中: 16/20", 420.0, 110.0, 620.0, 145.0),
            ob("决定", 1080.0, 635.0, 1210.0, 685.0),
        ];
        assert_eq!(
            classify_nav_screen(&ce_material_picker),
            Some(NavScreen::CeEnhanceMaterialPicker)
        );

        let g = ScreenGraph::default_cn();
        let to_ce = g
            .shortest_path(NavScreen::Home, NavScreen::CeEnhance)
            .expect("Home -> CeEnhance should be reachable");
        let ce_seq: Vec<NavScreen> = to_ce.iter().map(|e| e.to).collect();
        assert_eq!(
            ce_seq,
            vec![
                NavScreen::MenuOverlay,
                NavScreen::EnhanceMenu,
                NavScreen::CeEnhance,
            ]
        );
    }

    #[test]
    fn recovery_exit_tap_handles_present_box_master_mission_and_menu_overlay() {
        let g = ScreenGraph::default_cn();

        let present_box = vec![
            ob("关闭", 52.0, 22.0, 148.0, 62.0),
            ob("礼物箱", 210.0, 24.0, 340.0, 64.0),
            ob("全部领取", 980.0, 635.0, 1180.0, 685.0),
        ];
        let (scr, tap, reason) = g
            .recovery_exit_tap(&present_box)
            .expect("present box should trigger generic recovery");
        assert_eq!(scr, NavScreen::PresentBox);
        assert_eq!(tap, (100, 42));
        assert_eq!(reason, "nav_exit_present_box");

        let menu_overlay = vec![
            ob("编队", 300.0, 620.0, 380.0, 660.0),
            ob("强化", 460.0, 620.0, 540.0, 660.0),
            ob("召唤", 620.0, 620.0, 700.0, 660.0),
            ob("商店", 780.0, 620.0, 860.0, 660.0),
            ob("关闭", 1150.0, 456.0, 1222.0, 490.0),
        ];
        let (scr, tap, reason) = g
            .recovery_exit_tap(&menu_overlay)
            .expect("menu overlay should trigger generic recovery");
        assert_eq!(scr, NavScreen::MenuOverlay);
        assert_eq!(tap, (1186, 473));
        assert_eq!(reason, "nav_exit_menu_overlay");

        let card_preview = vec![
            ob("UnBeast", 1011.76, 211.81, 1099.13, 504.43),
            ob("U-奥尔加玛丽", 1090.0, 252.0, 1128.0, 466.0),
            ob("16896", 1182.0, 438.0, 1240.0, 626.0),
            ob("生虾值", 1126.31, 14.31, 1185.97, 157.53),
            ob("22893", 1182.0, 96.0, 1240.0, 286.0),
        ];
        let (scr, tap, reason) = g
            .recovery_exit_tap(&card_preview)
            .expect("servant card preview should trigger generic recovery");
        assert_eq!(scr, NavScreen::ServantCardPreview);
        assert_eq!(tap, (640, 360));
        assert_eq!(reason, "nav_exit_servant_card_preview");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn classifies_all_real_auto_raise_and_dex_screens() {
        use std::path::Path;
        use crate::vision_ocr::ocr_image;

        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/auto_raise");
        if !dir.is_dir() {
            return;
        }
        let cases: &[(&str, Option<NavScreen>)] = &[
            ("00_enhance_menu.png", Some(NavScreen::EnhanceMenu)),
            ("01_servant_enhance_empty.png", Some(NavScreen::ServantEnhance)),
            ("02_enhance_servant_picker.png", Some(NavScreen::ServantEnhancePicker)),
            ("03_servant_enhance_selected_lv1.png", Some(NavScreen::ServantEnhance)),
            ("04_recommend_select_modal.png", Some(NavScreen::ServantEnhance)),
            ("05_embers_populated.png", Some(NavScreen::ServantEnhance)),
            ("06_enhance_confirm_modal.png", Some(NavScreen::ServantEnhance)),
            ("07_servant_enhance_at_cap.png", Some(NavScreen::ServantEnhance)),
            ("08_ascension_screen.png", Some(NavScreen::Ascension)),
            ("09_material_detail_modal.png", Some(NavScreen::Ascension)),
            // Full-screen `主要获取来源` modal covers header; must NOT misclassify as Shop/PurePrism.
            ("10_material_sources_modal.png", None),
            ("11_skill_enhance_empty.png", Some(NavScreen::SkillEnhance)),
            ("12_skill_picker.png", Some(NavScreen::SkillEnhancePicker)),
            ("13_skill_enhance_selected.png", Some(NavScreen::SkillEnhance)),
            ("14_skill_enhance_ciel_lv10.png", Some(NavScreen::SkillEnhance)),
            ("15_skill_missing_materials.png", Some(NavScreen::SkillEnhance)),
            ("16_menu_overlay.png", Some(NavScreen::MenuOverlay)),
            ("17_shop_menu.png", Some(NavScreen::ShopMenu)),
            ("18_pure_prism_shop.png", Some(NavScreen::PurePrismShop)),
            ("19_pure_prism_modal.png", Some(NavScreen::PurePrismShop)),
            ("20_my_room.png", Some(NavScreen::MyRoom)),
            ("21_dex_menu.png", Some(NavScreen::DexMenu)),
            ("22_dex_spirit_origin.png", Some(NavScreen::DexSpiritOrigin)),
            ("24_picker_sort_modal.png", Some(NavScreen::ServantEnhancePicker)),
            ("25_picker_filter_modal.png", Some(NavScreen::ServantEnhancePicker)),
            ("26_servant_enhance_grail_max.png", Some(NavScreen::ServantEnhance)),
        ];
        let mut failures = Vec::new();
        for &(file, expected) in cases {
            let path = dir.join(file);
            assert!(path.is_file(), "missing regression screenshot {}", path.display());
            let img = image::open(&path).expect("open screenshot").to_rgb8();
            let boxes = ocr_image(&img);
            let got = classify_nav_screen(&boxes);
            if got != expected {
                failures.push(format!(
                    "{file}: got {got:?}, expected {expected:?}, ocr={:?}",
                    boxes.iter().map(|b| b.text.as_str()).collect::<Vec<_>>()
                ));
            }
        }
        assert!(
            failures.is_empty(),
            "screen classification mismatches ({}):\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    #[test]
    fn bottom_right_menu_hub_classifies_as_home_while_blocking_modal_stays_none() {
        let g = ScreenGraph::default_cn();

        // Event / Terminal hub with bottom-right `菜单` but no `返回` or `最新记录`:
        // MUST classify as `Home` and route straight to `MenuOverlay` -> `EnhanceMenu` -> `SkillEnhance`!
        let event_terminal = vec![
            ob("公告", 420.0, 650.0, 480.0, 680.0),
            ob("限时活动", 860.0, 220.0, 1020.0, 260.0),
            ob("菜单", 1150.0, 640.0, 1225.0, 675.0),
        ];
        assert_eq!(classify_nav_screen(&event_terminal), Some(NavScreen::Home));
        let step = g
            .next_step(NavScreen::Home, NavScreen::SkillEnhance, &event_terminal)
            .expect("Home -> SkillEnhance should route via MenuOverlay");
        assert_eq!(step.next, NavScreen::MenuOverlay);
        assert_eq!(step.reason, "nav_home_to_menu");

        // Blocking `主要获取来源` modal even if `菜单` leaks at bottom-right MUST stay `None`!
        let sources_modal = vec![
            ob("主要获取来源", 540.0, 35.0, 740.0, 75.0),
            ob("关闭", 610.0, 620.0, 670.0, 655.0),
            ob("菜单", 1150.0, 640.0, 1225.0, 675.0),
        ];
        assert_eq!(classify_nav_screen(&sources_modal), None);

        // Mid-transition submenu with top-left `关闭` + bottom-right `菜单` (e.g. fading-in ShopMenu
        // in `AR484`) MUST stay `None` instead of misclassifying as `Home`!
        let fading_submenu = vec![
            ob("关闭", 74.0, 28.0, 136.0, 60.0),
            ob("菜单", 1150.0, 636.0, 1222.0, 670.0),
        ];
        assert_eq!(classify_nav_screen(&fading_submenu), None);

        // Vision OCR `达。芬奇工房` (U+3002) + `安換时间还剩` (`44_pure_prism_shop_other_pieces.png`)
        // MUST classify cleanly as `PurePrismShop` / `ShopMenu`!
        let shop_menu_period = vec![
            ob("关闭", 74.0, 28.0, 136.0, 60.0),
            ob("达。芬奇工房", 945.0, 4.0, 1272.0, 66.0),
            ob("菜单", 1150.0, 636.0, 1222.0, 670.0),
        ];
        assert_eq!(classify_nav_screen(&shop_menu_period), Some(NavScreen::ShopMenu));
        let pure_prism_period = vec![
            ob("关闭", 74.0, 28.0, 136.0, 60.0),
            ob("达。芬奇工房", 945.0, 4.0, 1272.0, 66.0),
            ob("安換时间还剩", 738.0, 153.0, 876.0, 180.0),
        ];
        assert_eq!(
            classify_nav_screen(&pure_prism_period),
            Some(NavScreen::PurePrismShop)
        );
        // Transient `御主任务` progress toast over `PurePrismShop` with `达。芬奇工房` + top-left `返回`
        // MUST stay `PurePrismShop` (never misclassify as `MasterMission` and tap `返回` to exit!).
        let pure_prism_with_toast = vec![
            ob("返回", 50.0, 20.0, 120.0, 56.0),
            ob("御主任务", 420.0, 18.0, 560.0, 48.0),
            ob("达。芬奇工房", 945.0, 4.0, 1272.0, 66.0),
            ob("所持数 12", 520.0, 260.0, 660.0, 290.0),
            ob("交换时间还剩 1年以上", 738.0, 153.0, 960.0, 180.0),
        ];
        assert_eq!(
            classify_nav_screen(&pure_prism_with_toast),
            Some(NavScreen::PurePrismShop)
        );
    }
}
