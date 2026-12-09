//! Support servant configuration tab and persistence helpers.

use eframe::egui::{self, CornerRadius, RichText, Stroke, Vec2};

use crate::FgoApp;
use crate::theme::{
    ACCENT_GREEN, AHOGE_GOLD, BG_ELEVATED, BORDER_SUBTLE, INK_OUTLINE, TEXT_MUTED, TEXT_PRIMARY,
    serif_heading,
};
use crate::widgets::{bronze_gradient_button, card_frame};

const CLASS_OPTIONS: &[(&str, &str)] = &[
    ("berserker", "狂 Berserker"),
    ("caster", "术 Caster"),
    ("all", "全 All"),
    ("saber", "剑 Saber"),
    ("archer", "弓 Archer"),
    ("lancer", "枪 Lancer"),
    ("rider", "骑 Rider"),
    ("assassin", "杀 Assassin"),
    ("extra", "特 Extra"),
    ("mix", "混 Mix"),
];

impl FgoApp {
    pub(super) fn sync_support_names(&mut self) {
        let names: Vec<String> = self
            .servant_names_text
            .split([',', '，'])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if let Some(first) = names.first() {
            self.support_cfg.servant_name = first.clone();
        }
        self.support_cfg.servant_names = names;
    }

    pub(super) fn save_support_config(&mut self) {
        self.sync_support_names();
        let path = self.project_root.join("config").join("support.json");
        match self.support_cfg.save(&path) {
            Ok(()) => {
                let msg = format!("已保存到 {}", path.display());
                self.push_log(format!("[CONFIG] {msg}"));
                self.save_toast = Some(msg);
            }
            Err(e) => {
                let msg = format!("保存失败: {e}");
                self.push_log(format!("[ERROR] {msg}"));
                self.save_toast = Some(msg);
            }
        }
    }

    pub(super) fn ui_support_tab(&mut self, ui: &mut egui::Ui) {
        ui.columns(2, |cols| {
            card_frame().show(&mut cols[0], |ui| {
                ui.label(serif_heading("目标职阶与从者名称", 13.5, TEXT_PRIMARY));
                ui.add_space(4.0);
                ui.label(
                    RichText::new("通过 macOS Vision OCR 直接识别助战从者名、等级与宝具。")
                        .size(12.0)
                        .color(TEXT_MUTED),
                );
                ui.add_space(10.0);

                ui.label(RichText::new("筛选职阶").size(12.0).color(TEXT_MUTED));
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    for &(cls_id, label) in CLASS_OPTIONS {
                        let selected = self.support_cfg.class_filter == cls_id;
                        let btn = egui::Button::new(
                            RichText::new(label)
                                .size(12.0)
                                .strong()
                                .color(TEXT_PRIMARY),
                        )
                        .fill(if selected { AHOGE_GOLD } else { BG_ELEVATED })
                        .stroke(Stroke::new(
                            if selected { 1.5_f32 } else { 1.0_f32 },
                            if selected { INK_OUTLINE } else { BORDER_SUBTLE },
                        ))
                        .corner_radius(CornerRadius::same(6));
                        if ui.add(btn).clicked() {
                            self.support_cfg.class_filter = cls_id.to_string();
                        }
                    }
                });

                ui.add_space(12.0);
                ui.label(
                    RichText::new("目标从者名称（逗号分隔，按优先级匹配）")
                        .size(12.0)
                        .color(TEXT_MUTED),
                );
                ui.add_space(4.0);
                ui.add(
                    egui::TextEdit::singleline(&mut self.servant_names_text)
                        .desired_width(f32::INFINITY)
                        .hint_text("例如: 伊吹童子, 阿尔托莉雅·卡斯特, 奥伯龙"),
                );
            });

            card_frame().show(&mut cols[1], |ui| {
                ui.label(serif_heading("数值门槛与兜底策略", 13.5, TEXT_PRIMARY));
                ui.add_space(10.0);

                ui.add(
                    egui::Slider::new(&mut self.support_cfg.min_level, 0..=120)
                        .text("最低从者等级 (0=不限)"),
                );
                ui.add_space(6.0);
                ui.add(
                    egui::Slider::new(&mut self.support_cfg.min_np_level, 0..=5)
                        .text("最低宝具等级 (0=不限)"),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label("三技能最低等级:");
                    for i in 0..3 {
                        ui.add(
                            egui::DragValue::new(&mut self.support_cfg.skill_min[i])
                                .range(0..=10)
                                .prefix(format!("S{}: ", i + 1)),
                        );
                    }
                });
                ui.add_space(8.0);
                ui.checkbox(
                    &mut self.support_cfg.require_stats,
                    "严格模式 (等级/宝具/技能未读到时跳过该行)",
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label("刷完找不到时:");
                    ui.radio_value(
                        &mut self.support_cfg.fallback,
                        "first".to_string(),
                        "点列表第一行继续",
                    );
                    ui.radio_value(
                        &mut self.support_cfg.fallback,
                        "stop".to_string(),
                        "停机并提示",
                    );
                });

                ui.add_space(16.0);
                if bronze_gradient_button(
                    ui,
                    "保存助战配置",
                    Vec2::new(140.0, 32.0),
                    true,
                ) {
                    self.save_support_config();
                }
                if let Some(toast) = &self.save_toast {
                    ui.add_space(6.0);
                    ui.label(RichText::new(toast).small().color(ACCENT_GREEN));
                }
            });
        });
    }
}
