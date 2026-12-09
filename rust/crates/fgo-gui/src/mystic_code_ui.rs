//! Dedicated GUI card & background worker for manual Master Mystic Code (`御主装备`) scanning
//! and per-account inventory display (`config/roster.json`).

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;

use eframe::egui::{self, CornerRadius, RichText, Stroke};
use fgo_device::AdbDevice;
use fgo_scene::{RosterCache, scan_owned_mystic_codes};

use crate::theme::{
    ACCENT_AMBER, ACCENT_CYAN, ACCENT_GREEN, ACCENT_RED, AMBER_BG, BG_ELEVATED, BG_SURFACE,
    BLUE_BG, BORDER_SUBTLE, INK_OUTLINE, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};
use crate::widgets::{card_frame, pill_badge};

enum McScanEvent {
    Log(String),
    Done(Result<usize, String>),
}

pub struct MysticCodeUiState {
    roster: RosterCache,
    scanning: bool,
    rx: Option<mpsc::Receiver<McScanEvent>>,
    toast: Option<(String, bool)>,
}

impl MysticCodeUiState {
    pub fn new(project_root: &Path) -> Self {
        let roster = RosterCache::load(&project_root.join("config").join("roster.json"));
        Self {
            roster,
            scanning: false,
            rx: None,
            toast: None,
        }
    }

    pub fn reload(&mut self, project_root: &Path) {
        self.roster = RosterCache::load(&project_root.join("config").join("roster.json"));
    }

    pub fn is_scanning(&self) -> bool {
        self.scanning
    }

    pub fn start_scan(&mut self, project_root: &Path, serial: &str, account: &str) {
        if self.scanning {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.scanning = true;
        self.toast = Some(("正在扫描御主礼装…".to_string(), true));

        let serial = serial.trim().to_string();
        let account = account.trim().to_string();
        let root: PathBuf = project_root.to_path_buf();
        let roster_path = root.join("config").join("roster.json");

        thread::spawn(move || {
            let _ = tx.send(McScanEvent::Log(format!(
                "[MC_SCAN] 连接设备 {serial}，准备扫描账号 '{}' 的御主礼装…",
                if account.is_empty() { "default" } else { &account }
            )));
            let mut adb = AdbDevice::new(&serial, Some(&root));
            if let Err(e) = adb.connect() {
                let msg = format!("ADB 连接失败 ({serial}): {e}");
                let _ = tx.send(McScanEvent::Log(format!("[ERROR] {msg}")));
                let _ = tx.send(McScanEvent::Done(Err(msg)));
                return;
            }
            let res = scan_owned_mystic_codes(&mut adb, &account, &roster_path, |line| {
                let _ = tx.send(McScanEvent::Log(line.to_string()));
            });
            match res {
                Ok(r) => {
                    let _ = tx.send(McScanEvent::Done(Ok(r.owned.len())));
                }
                Err(e) => {
                    let _ = tx.send(McScanEvent::Log(format!("[ERROR] [MC_SCAN] {e}")));
                    let _ = tx.send(McScanEvent::Done(Err(e)));
                }
            }
        });
    }

    pub fn poll<F: FnMut(String)>(&mut self, project_root: &Path, mut push_log: F) {
        let mut drained = Vec::new();
        if let Some(rx) = &self.rx {
            while let Ok(ev) = rx.try_recv() {
                drained.push(ev);
            }
        }
        for ev in drained {
            match ev {
                McScanEvent::Log(line) => push_log(line),
                McScanEvent::Done(Ok(count)) => {
                    self.scanning = false;
                    self.rx = None;
                    self.reload(project_root);
                    self.toast = Some((format!("已录入 {count} 套礼装"), true));
                }
                McScanEvent::Done(Err(err)) => {
                    self.scanning = false;
                    self.rx = None;
                    self.toast = Some((err, false));
                }
            }
        }
    }

    /// Render the Mystic Code inventory & manual scan card.
    /// Returns `(settings_changed, scan_requested)`.
    pub fn ui_card(
        &mut self,
        ui: &mut egui::Ui,
        busy: bool,
        account: &str,
        auto_switch_mc: &mut bool,
        auto_master_skill: &mut bool,
    ) -> (bool, bool) {
        let mut settings_changed = false;
        let mut scan_clicked = false;
        let owned = self.roster.owned_mystic_codes(account);
        let equipped_id = self.roster.equipped_mystic_code(account).map(|(id, _)| id);

        let card_inner_w = (ui.available_width() - 24.0).max(180.0);
        card_frame().show(ui, |ui| {
            ui.set_width(card_inner_w);
            ui.set_max_width(card_inner_w);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("御主魔术礼装")
                        .size(13.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                let count_label = if owned.is_empty() {
                    "未扫描".to_string()
                } else {
                    format!("{} 套", owned.len())
                };
                pill_badge(
                    ui,
                    &count_label,
                    if owned.is_empty() {
                        BG_ELEVATED
                    } else {
                        BLUE_BG
                    },
                    if owned.is_empty() {
                        TEXT_MUTED
                    } else {
                        ACCENT_CYAN
                    },
                );

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let btn_label = if self.scanning { "扫描中…" } else { "扫描礼装" };
                    let btn = egui::Button::new(
                        RichText::new(btn_label)
                            .size(11.5)
                            .strong()
                            .color(if busy { TEXT_MUTED } else { ACCENT_CYAN }),
                    )
                    .fill(BG_SURFACE)
                    .stroke(Stroke::new(
                        1.4_f32,
                        if busy { BORDER_SUBTLE } else { INK_OUTLINE },
                    ))
                    .corner_radius(CornerRadius::same(6));
                    if ui.add_enabled(!busy, btn).clicked() {
                        scan_clicked = true;
                    }
                });
            });

            ui.add_space(6.0);
            if owned.is_empty() {
                ui.label(
                    RichText::new("停留在「队伍确认」或「御主装备」界面点「扫描礼装」录入一次即可，后续仅需升级/新拿礼装时手动更新。")
                        .size(11.2)
                        .color(TEXT_MUTED),
                );
            } else {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(5.0, 4.0);
                    for mc in owned {
                        let short = mc
                            .name
                            .strip_prefix("魔术礼装·")
                            .or_else(|| mc.name.strip_prefix("魔术礼装"))
                            .unwrap_or(&mc.name);
                        let is_eq = equipped_id == Some(mc.id);
                        let lbl = if is_eq {
                            format!("★ {short} Lv.{}", mc.level)
                        } else {
                            format!("{short} Lv.{}", mc.level)
                        };
                        let (bg, fg) = if is_eq {
                            (AMBER_BG, ACCENT_AMBER)
                        } else {
                            (BG_ELEVATED, TEXT_SECONDARY)
                        };
                        pill_badge(ui, &lbl, bg, fg);
                    }
                });
            }

            if let Some((msg, ok)) = &self.toast {
                ui.add_space(5.0);
                ui.label(
                    RichText::new(msg)
                        .size(11.0)
                        .color(if *ok { ACCENT_GREEN } else { ACCENT_RED }),
                );
            }

            ui.add_space(6.0);
            settings_changed |= ui
                .add_enabled(
                    !busy,
                    egui::Checkbox::new(auto_switch_mc, "战前自动切换最优御主礼装"),
                )
                .changed();
            settings_changed |= ui
                .add_enabled(
                    !busy,
                    egui::Checkbox::new(auto_master_skill, "战斗自动放御主技能"),
                )
                .changed();
        });

        (settings_changed, scan_clicked)
    }
}
