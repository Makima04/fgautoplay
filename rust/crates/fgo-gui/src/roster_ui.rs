//! Dedicated GUI card & background worker for manual Account Servant Roster scanning
//! (`灵基一览` / `选择从者` / `队伍确认`) and per-account capability display (`config/roster.json`).

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;

use eframe::egui::{self, CornerRadius, RichText, Stroke};
use fgo_device::AdbDevice;
use fgo_scene::{
    MIN_READY_SERVANT_LEVEL, RosterCache, find_exact_profile, grants_solemn_defense_np,
    scan_account_servants,
};

use crate::theme::{
    ACCENT_AMBER, ACCENT_CYAN, ACCENT_GREEN, ACCENT_RED, AMBER_BG, BG_ELEVATED, BG_SURFACE,
    BLUE_BG, BORDER_SUBTLE, INK_OUTLINE, TEXT_MUTED, TEXT_PRIMARY,
};
use crate::widgets::{card_frame, pill_badge};

enum RosterScanEvent {
    Log(String),
    Done(Result<(usize, usize), String>),
}

pub struct RosterUiState {
    roster: RosterCache,
    scanning: bool,
    rx: Option<mpsc::Receiver<RosterScanEvent>>,
    toast: Option<(String, bool)>,
}

impl RosterUiState {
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

    pub fn dex_servants(&self, account: &str) -> &[i32] {
        self.roster.dex_servants(account)
    }

    pub fn start_scan(&mut self, project_root: &Path, serial: &str, account: &str) {
        if self.scanning {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.scanning = true;
        self.toast = Some(("正在扫描账号主力从者…".to_string(), true));

        let serial = serial.trim().to_string();
        let account = account.trim().to_string();
        let root: PathBuf = project_root.to_path_buf();
        let roster_path = root.join("config").join("roster.json");

        thread::spawn(move || {
            let acct_label = if account.is_empty() {
                "default"
            } else {
                account.as_str()
            };
            let _ = tx.send(RosterScanEvent::Log(format!(
                "[ROSTER_SCAN] 连接设备 {serial}，准备扫描账号 '{acct_label}' 的主力从者 (Lv>={MIN_READY_SERVANT_LEVEL})…"
            )));
            let mut adb = AdbDevice::new(&serial, Some(&root));
            if let Err(e) = adb.connect() {
                let msg = format!("ADB 连接失败 ({serial}): {e}");
                let _ = tx.send(RosterScanEvent::Log(format!("[ERROR] {msg}")));
                let _ = tx.send(RosterScanEvent::Done(Err(msg)));
                return;
            }
            let mut cache = RosterCache::load(&roster_path);
            match scan_account_servants(
                &mut adb,
                &mut cache,
                acct_label,
                6,
                MIN_READY_SERVANT_LEVEL,
                450,
            ) {
                Ok(res) => {
                    if let Err(e) = cache.save(&roster_path) {
                        let msg = format!("保存 config/roster.json 失败: {e}");
                        let _ = tx.send(RosterScanEvent::Log(format!("[ERROR] {msg}")));
                        let _ = tx.send(RosterScanEvent::Done(Err(msg)));
                        return;
                    }
                    let total = cache.account_servants(acct_label).len();
                    let _ = tx.send(RosterScanEvent::Log(format!(
                        "[ROSTER_SCAN] 扫描完成 ({}，{} 页)：发现 {} 名，新增/更新 {} 名，当前共 {} 名主力",
                        res.screen_kind,
                        res.pages_scanned,
                        res.discovered.len(),
                        res.updated_count,
                        total
                    )));
                    let _ = tx.send(RosterScanEvent::Done(Ok((res.updated_count, total))));
                }
                Err(e) => {
                    let _ = tx.send(RosterScanEvent::Log(format!("[ERROR] [ROSTER_SCAN] {e}")));
                    let _ = tx.send(RosterScanEvent::Done(Err(e)));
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
                RosterScanEvent::Log(line) => push_log(line),
                RosterScanEvent::Done(Ok((updated, total))) => {
                    self.scanning = false;
                    self.rx = None;
                    self.reload(project_root);
                    self.toast = Some((format!("共 {total} 名主力 (本次更新 {updated})"), true));
                }
                RosterScanEvent::Done(Err(err)) => {
                    self.scanning = false;
                    self.rx = None;
                    self.toast = Some((err, false));
                }
            }
        }
    }

    /// Render the Account Servant Roster card & manual scanner button.
    /// Returns `true` when "扫描从者" was clicked.
    pub fn ui_card(&mut self, ui: &mut egui::Ui, busy: bool, account: &str) -> bool {
        let mut scan_clicked = false;
        let servants = self.roster.account_servants(account);

        let card_inner_w = (ui.available_width() - 24.0).max(180.0);
        card_frame().show(ui, |ui| {
            ui.set_width(card_inner_w);
            ui.set_max_width(card_inner_w);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("账号主力配置")
                        .size(13.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                let count_label = if servants.is_empty() {
                    "未扫描".to_string()
                } else {
                    format!("{} 名", servants.len())
                };
                pill_badge(
                    ui,
                    &count_label,
                    if servants.is_empty() {
                        BG_ELEVATED
                    } else {
                        BLUE_BG
                    },
                    if servants.is_empty() {
                        TEXT_MUTED
                    } else {
                        ACCENT_CYAN
                    },
                );

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let btn_label = if self.scanning { "扫描中…" } else { "扫描从者" };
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
            if servants.is_empty() {
                ui.label(
                    RichText::new("停留在「灵基一览」或「选择从者」点「扫描从者」录入主力，战前可自动按账号box选择最优解法。")
                        .size(11.2)
                        .color(TEXT_MUTED),
                );
            } else {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                    for s in servants.iter() {
                        let name = find_exact_profile(s.servant_id)
                            .map(|p| p.name)
                            .unwrap_or("未知从者");
                        let lv_str = s
                            .level
                            .map(|v| format!("Lv.{v}"))
                            .unwrap_or_else(|| format!("#{}", s.servant_id));
                        let is_solemn = grants_solemn_defense_np(s.servant_id)
                            && s.level.unwrap_or(0) >= MIN_READY_SERVANT_LEVEL;
                        let lbl = if is_solemn {
                            format!("★ {name} {lv_str}·对肃正")
                        } else {
                            format!("{name} {lv_str}")
                        };
                        let (bg, fg) = if is_solemn {
                            (AMBER_BG, ACCENT_AMBER)
                        } else {
                            (BG_ELEVATED, TEXT_PRIMARY)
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
        });

        scan_clicked
    }
}
