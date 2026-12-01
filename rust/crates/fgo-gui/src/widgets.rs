//! Reusable dark-mode workbench widgets and battle vision HUD.

use eframe::egui::{self, Color32, CornerRadius, Frame, Margin, RichText, Stroke, Vec2};
use fgo_detect::BattleHudSnapshot;
use fgo_scene::TurnPlanSummary;

use crate::theme::{
    ACCENT_CYAN, ACCENT_GOLD, ACCENT_GREEN, ACCENT_RED, BG_ELEVATED, BG_SURFACE, BORDER_SUBTLE,
    CARD_ARTS, CARD_BUSTER, CARD_QUICK, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY, alpha,
};

pub fn card_frame() -> Frame {
    Frame::new()
        .fill(BG_SURFACE)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(12))
}

pub fn pill_badge(ui: &mut egui::Ui, text: &str, fill: Color32, fg: Color32) {
    Frame::new()
        .fill(fill)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(text).size(11.0).strong().color(fg)).extend());
        });
}

pub fn status_dot_badge(ui: &mut egui::Ui, text: &str, dot: Color32, fill: Color32, fg: Color32) {
    Frame::new()
        .fill(fill)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(7.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 3.2, dot);
                ui.add(egui::Label::new(RichText::new(text).size(11.0).strong().color(fg)).extend());
            });
        });
}

pub fn brand_diamond(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), egui::Sense::hover());
    let c = rect.center();
    let r = 6.0;
    let pts = vec![
        egui::pos2(c.x, c.y - r),
        egui::pos2(c.x + r, c.y),
        egui::pos2(c.x, c.y + r),
        egui::pos2(c.x - r, c.y),
    ];
    ui.painter().add(egui::Shape::convex_polygon(
        pts,
        alpha(ACCENT_CYAN, 220),
        Stroke::new(1.0_f32, ACCENT_CYAN),
    ));
}

pub fn telemetry_cell(ui: &mut egui::Ui, label: &str, value: &str, accent: Color32) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        ui.label(RichText::new(label).size(11.0).color(TEXT_MUTED));
        ui.label(RichText::new(value).size(12.0).strong().color(accent));
    });
}

pub fn ui_battle_hud(ui: &mut egui::Ui, hud: &BattleHudSnapshot, plan: Option<&TurnPlanSummary>) {
    // Wave & enemy HP/NP row
    ui.horizontal_wrapped(|ui| {
        pill_badge(
            ui,
            &format!("Wave {}/{}", hud.stage, hud.stage_total),
            alpha(ACCENT_CYAN, 28),
            ACCENT_CYAN,
        );
        for (i, &hp) in hud.enemy_hp.iter().enumerate() {
            if hp >= 0 {
                let (filled, total) = hud.enemy_np[i];
                let label = if total > 0 {
                    format!("E{} {} · {}/{}", i + 1, hp, filled, total)
                } else {
                    format!("E{} {}", i + 1, hp)
                };
                pill_badge(ui, &label, BG_ELEVATED, TEXT_PRIMARY);
            }
        }
    });

    ui.add_space(8.0);
    ui.label(RichText::new("我方 NP 与宝具就绪").size(11.0).color(TEXT_MUTED));
    ui.add_space(4.0);
    ui.columns(3, |cols| {
        for i in 0..3 {
            let ready = hud.hougu_ready[i];
            let np = hud.servant_np[i];
            let frac = if np >= 0 {
                (np as f32 / 100.0).clamp(0.0, 1.0)
            } else if ready {
                1.0
            } else {
                0.0
            };
            let label = if np >= 0 {
                format!("S{} {}%", i + 1, np)
            } else if ready {
                format!("S{} 100%", i + 1)
            } else {
                format!("S{} --", i + 1)
            };
            let fill = if ready { ACCENT_GOLD } else { ACCENT_CYAN };
            cols[i].add(
                egui::ProgressBar::new(frac)
                    .desired_height(18.0)
                    .fill(fill)
                    .text(
                        RichText::new(label)
                            .size(11.0)
                            .strong()
                            .color(if ready { Color32::from_rgb(10, 14, 20) } else { TEXT_PRIMARY }),
                    ),
            );
        }
    });

    ui.add_space(8.0);
    ui.label(RichText::new("技能冷却 (CD)").size(11.0).color(TEXT_MUTED));
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        let mut any_cd = false;
        for s in 0..3 {
            for j in 0..3 {
                let cd = hud.skill_cooldowns[s][j];
                if cd > 0 {
                    any_cd = true;
                    pill_badge(
                        ui,
                        &format!("S{}-{} CD{}", s + 1, j + 1, cd),
                        alpha(ACCENT_RED, 30),
                        ACCENT_RED,
                    );
                }
            }
        }
        if !any_cd {
            pill_badge(ui, "全技能就绪", alpha(ACCENT_GREEN, 26), ACCENT_GREEN);
        }
    });

    ui.add_space(8.0);
    ui.label(RichText::new("指令卡色与归属 (1-5)").size(11.0).color(TEXT_MUTED));
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        for (i, &c) in hud.card_colors.iter().enumerate() {
            let grp = hud.card_groups[i] + 1;
            let (label, bg) = match c {
                0 => (format!("{} 蓝·S{}", i + 1, grp), CARD_ARTS),
                1 => (format!("{} 绿·S{}", i + 1, grp), CARD_QUICK),
                2 => (format!("{} 红·S{}", i + 1, grp), CARD_BUSTER),
                _ => (format!("{} ?·S{}", i + 1, grp), BG_ELEVATED),
            };
            pill_badge(ui, &label, bg, Color32::WHITE);
        }
    });

    if let Some(p) = plan {
        ui.add_space(8.0);
        ui.label(RichText::new("本回合求解方案").size(11.0).color(TEXT_MUTED));
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            pill_badge(ui, &format!("出卡 {}", p.cards), alpha(ACCENT_CYAN, 34), ACCENT_CYAN);
            if !p.chain_label.is_empty() {
                pill_badge(ui, &p.chain_label, BG_ELEVATED, ACCENT_GOLD);
            }
            pill_badge(
                ui,
                &format!("预计击杀 {}", p.expected_kills),
                BG_ELEVATED,
                TEXT_SECONDARY,
            );
            if p.avoided_corpse_lock {
                pill_badge(ui, "避开锁尸体", alpha(ACCENT_GREEN, 32), ACCENT_GREEN);
            }
        });
    }
}
