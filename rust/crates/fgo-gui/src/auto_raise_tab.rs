//! Atlas Institute Alchemical Grimoire ("典籍象牙白 · 阿特拉斯院炼金手札") Auto-Raise workbench:
//! - Three-tier Servant Dex filter (5-tier Rarity + 9 SVG Class Icons + Search) & visual medallion grid
//! - Horizontal Tarot Nameplate raise queue with double hairline frame, index stamp, reorder & remove
//! - Three vintage brass skill calibration dials (`9 - 9 - 9`) & ultra-thin antique bronze sliders
//! - High-padding (`p-6+`) Alchemical Recipe Ledger with hairline dividers & mineral pigment semantics.

use std::collections::{HashMap, HashSet};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Frame, Margin, Rect, RichText, Sense, Shape,
    Stroke, TextureId, Vec2, pos2,
};
use fgo_scene::{AutoRaiseConfig, AutoRaiseStage, AutoRaiseTarget, MaterialPreviewRow, ServantEnhanceRecord};

use crate::FgoApp;
use crate::class_icons::{ClassFilter, RarityFilter, paint_class_medallion, paint_class_svg};
use crate::icon_store::IconStore;
use crate::theme::{
    ACCENT_AMBER, AHOGE_GOLD, BG_CANVAS, BG_ELEVATED, BG_GILT_TINT, BG_HOVER, BG_VIEWPORT,
    BORDER_DIVIDER, BORDER_SUBTLE, BRONZE_CORE, BRONZE_TEXT, CINNABAR_BG, CINNABAR_FG,
    INK_OUTLINE, MALACHITE_BG, MALACHITE_FG, TEXT_MUTED, TEXT_ON_ACCENT, TEXT_PRIMARY,
    TEXT_SECONDARY, alpha, bronze_alpha, numeric_family, numeric_text, serif_family, serif_heading,
    serif_job, serif_text,
};
use crate::widgets::{
    brass_skill_dial, bronze_hairline_slider_u32, editorial_card, flourish_divider,
    hairline_divider, outline_bronze_button, pill_badge,
};

/// Live progress snapshot streamed from the Auto-Raise / Dex-Scan background worker to the GUI.
#[derive(Debug, Clone)]
pub(crate) struct AutoRaiseLiveState {
    pub stage: AutoRaiseStage,
    pub active_servant_label: String,
    pub current_level: u8,
    pub level_observed: bool,
    pub current_skills: [u8; 3],
    pub pure_prisms_spent: u32,
    pub reports: Vec<String>,
    pub last_detail: String,
    pub stop_summary: Option<String>,
    pub completed: bool,
}

impl Default for AutoRaiseLiveState {
    fn default() -> Self {
        Self {
            stage: AutoRaiseStage::SelectServant,
            active_servant_label: "待命".to_string(),
            current_level: 1,
            level_observed: false,
            current_skills: [1, 1, 1],
            pure_prisms_spent: 0,
            reports: Vec::new(),
            last_detail: String::new(),
            stop_summary: None,
            completed: false,
        }
    }
}

/// Format integer with thin-friendly thousands commas (e.g. `168,400,000`).
pub(crate) fn format_with_commas(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (idx, ch) in s.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

/// Format QP concisely for editorial summary headers (`1.68 亿` / `5,440 万` / `0`).
pub(crate) fn format_qp_cn(qp: u64) -> String {
    if qp == 0 {
        "0".to_string()
    } else if qp >= 100_000_000 {
        format!("{:.2} 亿", qp as f64 / 100_000_000.0)
    } else if qp >= 10_000 {
        let wan = qp / 10_000;
        let rem = (qp % 10_000) / 1_000;
        if rem == 0 {
            format!("{} 万", format_with_commas(wan))
        } else {
            format!("{}.{} 万", format_with_commas(wan), rem)
        }
    } else {
        format_with_commas(qp)
    }
}

/// Pure servant filter predicate shared by UI rendering & unit tests.
pub(crate) fn matches_servant_filters(
    rec: &ServantEnhanceRecord,
    only_dex: bool,
    has_dex: bool,
    dex_set: &HashSet<i32>,
    rarity_filter: RarityFilter,
    class_filter: ClassFilter,
    needle_lower: &str,
) -> bool {
    if only_dex && has_dex && !dex_set.contains(&rec.id) {
        return false;
    }
    if !rarity_filter.matches(rec.rarity) {
        return false;
    }
    if !class_filter.matches(&rec.class_name) {
        return false;
    }
    if !needle_lower.is_empty() {
        let id_str = rec.id.to_string();
        let matched = rec.name.to_lowercase().contains(needle_lower)
            || id_str.contains(needle_lower)
            || rec.class_cn.to_lowercase().contains(needle_lower)
            || rec.class_name.to_lowercase().contains(needle_lower);
        if !matched {
            return false;
        }
    }
    true
}

fn rarity_stars_string(rarity: u8) -> &'static str {
    match rarity {
        5 => "★★★★★",
        4 => "★★★★",
        3 => "★★★",
        2 => "★★",
        _ => "★",
    }
}

fn rarity_star_color(rarity: u8) -> Color32 {
    match rarity {
        5 => ACCENT_AMBER,
        4 => Color32::from_rgb(82, 102, 134),
        _ => TEXT_MUTED,
    }
}

fn rarity_rim_color(rarity: u8, selected: bool) -> Color32 {
    if selected {
        return BRONZE_CORE;
    }
    match rarity {
        5 => ACCENT_AMBER,
        4 => Color32::from_rgb(92, 112, 144),
        3 => Color32::from_rgb(122, 108, 96),
        _ => Color32::from_rgb(148, 98, 60),
    }
}

/// Paint an official FGO 128×128 servant face portrait framed in an antique-bronze bezel,
/// with the official FGO gold class crest tucked cleanly at bottom-right.
/// Falls back seamlessly to our minted vector medallion if the PNG is not yet available.
fn paint_servant_portrait_avatar(
    painter: &egui::Painter,
    rect: Rect,
    face_tex: Option<TextureId>,
    class_tex: Option<TextureId>,
    class_name: &str,
    rarity: u8,
    selected: bool,
) {
    if let Some(tex_id) = face_tex {
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        let rim = rarity_rim_color(rarity, selected);
        // Subtle warm parchment backing + crisp game portrait cropped gently inside rounded corners
        painter.rect_filled(rect, CornerRadius::same(4), BG_CANVAS);
        let inner = rect.shrink(1.0);
        painter.image(tex_id, inner, uv, Color32::WHITE);
        painter.rect_stroke(
            rect,
            CornerRadius::same(3),
            Stroke::new(if selected { 1.4_f32 } else { 1.1_f32 }, rim),
            egui::StrokeKind::Inside,
        );
        // Official miniature FGO class badge nested cleanly at bottom-right corner
        if let Some(cls_id) = class_tex {
            let badge_sz = (rect.width() * 0.44).clamp(13.0, 17.0);
            let badge_rect = Rect::from_min_max(
                pos2(rect.right() - badge_sz + 2.0, rect.bottom() - badge_sz + 2.0),
                pos2(rect.right() + 2.0, rect.bottom() + 2.0),
            );
            painter.image(cls_id, badge_rect, uv, Color32::WHITE);
        }
    } else {
        paint_class_medallion(painter, rect, class_name, rarity, selected);
    }
}

/// Compact visual servant grid card: Official Game Face Portrait + Class Emblem + Serif Name + Tabular ID & Stars.
/// Selected cards illuminate an antique bronze frame & folded corner seal stamp.
fn servant_grid_card(
    ui: &mut egui::Ui,
    rec: &ServantEnhanceRecord,
    icons: &mut IconStore,
    width: f32,
    queue_order: Option<usize>,
    enabled: bool,
) -> bool {
    let selected = queue_order.is_some();
    let height = 52.0;
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), sense);
    let hovered = enabled && resp.hovered();
    let p = ui.painter();

    let bg = if selected {
        BG_GILT_TINT
    } else if hovered {
        BG_HOVER
    } else {
        BG_CANVAS
    };
    let border = if selected {
        Stroke::new(1.4_f32, BRONZE_CORE)
    } else if hovered {
        Stroke::new(1.0_f32, bronze_alpha(0.55))
    } else {
        Stroke::new(1.0_f32, BORDER_SUBTLE)
    };
    p.rect(rect, CornerRadius::same(5), bg, border, egui::StrokeKind::Inside);

    // Selected corner badge
    if let Some(ord) = queue_order {
        let sz = 17.0;
        let corner = vec![
            pos2(rect.right() - sz, rect.top() + 0.5),
            pos2(rect.right() - 0.5, rect.top() + 0.5),
            pos2(rect.right() - 0.5, rect.top() + sz),
        ];
        p.add(Shape::convex_polygon(corner, BRONZE_CORE, Stroke::NONE));
        let mark = if ord < 9 {
            format!("{}", ord + 1)
        } else {
            "★".to_string()
        };
        p.text(
            pos2(rect.right() - 4.8, rect.top() + 5.4),
            Align2::CENTER_CENTER,
            mark,
            FontId::new(8.5, numeric_family()),
            TEXT_ON_ACCENT,
        );
    }

    // Left: Official FGO servant portrait + miniature class emblem
    let face_tex = icons.servant_face_icon(rec.id);
    let class_tex = icons.servant_class_icon(&rec.class_name);
    let avatar_rect = Rect::from_center_size(pos2(rect.left() + 24.0, rect.center().y), Vec2::splat(36.0));
    paint_servant_portrait_avatar(
        p,
        avatar_rect,
        face_tex,
        class_tex,
        &rec.class_name,
        rec.rarity,
        selected,
    );

    // Right: Serif servant name + tabular ID & stars
    let text_x = rect.left() + 48.0;
    let max_text_w = (rect.right() - text_x - if selected { 16.0 } else { 8.0 }).max(32.0);
    let mut name_job = serif_job(&rec.name, 12.0, 0.3, TEXT_PRIMARY, selected);
    name_job.wrap = egui::text::TextWrapping {
        max_width: max_text_w,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let name_galley = ui.fonts(|f| f.layout_job(name_job));
    p.galley(pos2(text_x, rect.top() + 8.5), name_galley, TEXT_PRIMARY);

    // Second row: `#284` tabular ID + stars
    let id_text = format!("#{:03}", rec.id);
    p.text(
        pos2(text_x, rect.bottom() - 13.5),
        Align2::LEFT_CENTER,
        &id_text,
        FontId::new(10.0, numeric_family()),
        if selected { BRONZE_TEXT } else { TEXT_MUTED },
    );
    p.text(
        pos2(text_x + 32.0, rect.bottom() - 13.5),
        Align2::LEFT_CENTER,
        rarity_stars_string(rec.rarity),
        FontId::new(9.5, FontId::proportional(9.5).family),
        rarity_star_color(rec.rarity),
    );

    let cls = if rec.class_cn.is_empty() {
        rec.class_name.as_str()
    } else {
        rec.class_cn.as_str()
    };
    resp.on_hover_text(format!(
        "#{} {} ({}★ {} · 自然上限 Lv.{})\n{}",
        rec.id,
        rec.name,
        rec.rarity,
        cls,
        rec.natural_max_level,
        if selected {
            "点击移出养成队列"
        } else {
            "点击加入养成队列"
        }
    ))
    .clicked()
        && enabled
}

enum QueueAction {
    None,
    MoveUp,
    MoveDown,
    Remove,
}

/// Horizontal Tarot Nameplate ("塔罗牌铭牌") for an active servant in the raise queue.
/// Double thin bronze frame, engraved index seal stamp, class medallion, serif title, and reorder/remove actions.
fn tarot_nameplate_row(
    ui: &mut egui::Ui,
    idx: usize,
    total: usize,
    servant_id: i32,
    rec: Option<&ServantEnhanceRecord>,
    icons: &mut IconStore,
    raise_level: bool,
    raise_skills: bool,
    eff_lv: u8,
    eff_sk: [u8; 3],
    enabled: bool,
) -> QueueAction {
    let mut action = QueueAction::None;
    let width = ui.available_width().max(240.0);
    let height = 50.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let p = ui.painter();

    // Clean flat dark queue row (zero double-frame ornament)
    p.rect(
        rect,
        CornerRadius::same(6),
        BG_CANVAS,
        Stroke::new(1.0_f32, BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );

    // Left: Index badge (`01`, `02`, ...)
    let stamp_rect = Rect::from_center_size(pos2(rect.left() + 24.0, rect.center().y), Vec2::new(28.0, 30.0));
    p.rect(
        stamp_rect,
        CornerRadius::same(4),
        BG_GILT_TINT,
        Stroke::new(1.0_f32, bronze_alpha(0.45)),
        egui::StrokeKind::Inside,
    );
    p.text(
        stamp_rect.center(),
        Align2::CENTER_CENTER,
        format!("{:02}", idx + 1),
        FontId::new(11.5, numeric_family()),
        BRONZE_TEXT,
    );

    // Official FGO servant portrait + miniature class emblem
    let med_rect = Rect::from_center_size(pos2(rect.left() + 63.0, rect.center().y), Vec2::splat(34.0));
    let (name, cls_name, cls_cn, rarity) = match rec {
        Some(r) => (
            r.name.as_str(),
            r.class_name.as_str(),
            if r.class_cn.is_empty() {
                r.class_name.as_str()
            } else {
                r.class_cn.as_str()
            },
            r.rarity,
        ),
        None => ("未知从者", "", "", 5),
    };
    let face_tex = icons.servant_face_icon(servant_id);
    let class_tex = icons.servant_class_icon(cls_name);
    paint_servant_portrait_avatar(p, med_rect, face_tex, class_tex, cls_name, rarity, true);

    // Center engraving: Serif name + tabular ID + target spec
    let text_x = rect.left() + 90.0;
    let controls_w = 88.0;
    let text_max_w = (rect.right() - text_x - controls_w).max(60.0);

    let mut name_job = serif_job(name, 13.4, 0.55, TEXT_PRIMARY, true);
    name_job.wrap = egui::text::TextWrapping {
        max_width: text_max_w,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = ui.fonts(|f| f.layout_job(name_job));
    p.galley(pos2(text_x, rect.top() + 10.5), galley, TEXT_PRIMARY);

    let scope_spec = match (raise_level, raise_skills) {
        (true, false) => format!("仅升等级 Lv.{eff_lv}"),
        (false, true) => format!("仅升技能 {}-{}-{}", eff_sk[0], eff_sk[1], eff_sk[2]),
        _ => format!("Lv.{eff_lv}  /  {}-{}-{}", eff_sk[0], eff_sk[1], eff_sk[2]),
    };
    let sub_line = format!(
        "#{:03}  {}  {}  ·  {scope_spec}",
        servant_id,
        rarity_stars_string(rarity),
        cls_cn,
    );
    p.text(
        pos2(text_x, rect.bottom() - 15.0),
        Align2::LEFT_CENTER,
        sub_line,
        FontId::new(10.5, numeric_family()),
        TEXT_SECONDARY,
    );

    // Right tactile micro-buttons (↑, ↓, ×)
    let btn_y = rect.center().y;
    let btn_specs = [
        (rect.right() - 74.0, "↑", enabled && idx > 0, false, QueueAction::MoveUp),
        (
            rect.right() - 48.0,
            "↓",
            enabled && idx + 1 < total,
            false,
            QueueAction::MoveDown,
        ),
        (rect.right() - 22.0, "×", enabled, true, QueueAction::Remove),
    ];

    for (cx, sym, can_act, is_danger, act_kind) in btn_specs {
        let b_rect = Rect::from_center_size(pos2(cx, btn_y), Vec2::splat(22.0));
        let id = ui.make_persistent_id(("tarot_btn", idx, servant_id, sym));
        let resp = ui.interact(b_rect, id, if can_act { Sense::click() } else { Sense::hover() });
        let hov = can_act && resp.hovered();
        let (fill, stroke_col, fg) = if !can_act {
            (Color32::TRANSPARENT, BORDER_DIVIDER, alpha(TEXT_MUTED, 110))
        } else if hov && is_danger {
            (CINNABAR_BG, alpha(CINNABAR_FG, 120), CINNABAR_FG)
        } else if hov {
            (BG_HOVER, BRONZE_CORE, BRONZE_TEXT)
        } else {
            (Color32::TRANSPARENT, BORDER_SUBTLE, TEXT_SECONDARY)
        };
        p.rect(b_rect, CornerRadius::same(2), fill, Stroke::new(0.8_f32, stroke_col), egui::StrokeKind::Inside);
        p.text(b_rect.center(), Align2::CENTER_CENTER, sym, FontId::new(11.5, numeric_family()), fg);
        if can_act && resp.clicked() {
            action = act_kind;
        }
    }

    action
}

/// Render a single clean hairline-separated row in the Alchemical Recipe Ledger
/// featuring the official transparent FGO material specimen icon on the left.
fn recipe_material_row(ui: &mut egui::Ui, row: &MaterialPreviewRow, icons: &mut IconStore) {
    let desired = Vec2::new(ui.available_width().max(260.0), 38.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::hover());
    let p = ui.painter();

    if resp.hovered() {
        p.rect_filled(rect, CornerRadius::same(2), bronze_alpha(0.05));
    }

    let cy = rect.center().y;
    let accent_col = if row.pure_prism_buyable {
        MALACHITE_FG
    } else {
        CINNABAR_FG
    };

    // Official transparent FGO material icon mounted in a high-contrast dark comic specimen badge
    let icon_well = Rect::from_center_size(pos2(rect.left() + 15.0, cy), Vec2::splat(28.0));
    if let Some(tex_id) = icons.material_icon(row.id) {
        p.rect(
            icon_well,
            CornerRadius::same(6),
            BG_VIEWPORT,
            Stroke::new(1.3_f32, INK_OUTLINE),
            egui::StrokeKind::Inside,
        );
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        p.image(tex_id, icon_well.shrink(2.0), uv, Color32::WHITE);
    } else {
        p.circle_filled(pos2(rect.left() + 12.0, cy), 3.0, accent_col);
    }

    // Material name in crisp Serif ink
    let name_galley = ui.fonts(|f| f.layout_job(serif_text(&row.name, 13.0, TEXT_PRIMARY)));
    p.galley(
        pos2(rect.left() + 38.0, cy - name_galley.size().y * 0.5),
        name_galley,
        TEXT_PRIMARY,
    );

    // Right-aligned tabular columns: [需求量 66pt] [单价 62pt] [小计 / 状态 92pt]
    let col_sub_right = rect.right() - 2.0;
    let col_unit_right = col_sub_right - 98.0;
    let col_amt_right = col_unit_right - 66.0;

    if row.pure_prism_buyable {
        let subtotal = row.total_amount.saturating_mul(row.unit_pure_prisms);
        p.text(
            pos2(col_amt_right, cy),
            Align2::RIGHT_CENTER,
            format!("× {}", row.total_amount),
            FontId::new(12.2, numeric_family()),
            TEXT_PRIMARY,
        );
        p.text(
            pos2(col_unit_right, cy),
            Align2::RIGHT_CENTER,
            format!("{} 枚", row.unit_pure_prisms),
            FontId::new(11.8, numeric_family()),
            TEXT_SECONDARY,
        );
        // Malachite mineral pigment subtotal badge (#236B58 on #EBF3F0)
        let sub_str = format!("{} 枚", format_with_commas(subtotal as u64));
        let pill_w = 82.0;
        let pill_rect = Rect::from_min_max(
            pos2(col_sub_right - pill_w, cy - 10.5),
            pos2(col_sub_right, cy + 10.5),
        );
        p.rect(
            pill_rect,
            CornerRadius::same(2),
            MALACHITE_BG,
            Stroke::new(0.8_f32, alpha(MALACHITE_FG, 54)),
            egui::StrokeKind::Inside,
        );
        p.text(
            pos2(pill_rect.right() - 7.0, cy),
            Align2::RIGHT_CENTER,
            sub_str,
            FontId::new(11.6, numeric_family()),
            MALACHITE_FG,
        );
    } else {
        p.text(
            pos2(col_amt_right, cy),
            Align2::RIGHT_CENTER,
            format!("× {}", row.total_amount),
            FontId::new(12.2, numeric_family()),
            TEXT_PRIMARY,
        );
        // Cinnabar mineral pigment non-buyable pill (#A63A3A on #F9EFEF)
        let pill_w = 82.0;
        let pill_rect = Rect::from_min_max(
            pos2(col_sub_right - pill_w, cy - 10.5),
            pos2(col_sub_right, cy + 10.5),
        );
        p.rect(
            pill_rect,
            CornerRadius::same(2),
            CINNABAR_BG,
            Stroke::new(0.8_f32, alpha(CINNABAR_FG, 54)),
            egui::StrokeKind::Inside,
        );
        p.text(
            pill_rect.center(),
            Align2::CENTER_CENTER,
            "不可购买",
            FontId::new(11.0, FontId::proportional(11.0).family),
            CINNABAR_FG,
        );
    }

    // Ultra-thin horizontal hairline divider at bottom of row
    p.line_segment(
        [pos2(rect.left(), rect.bottom()), pos2(rect.right(), rect.bottom())],
        Stroke::new(1.0_f32, BORDER_DIVIDER),
    );
}

impl FgoApp {
    pub(crate) fn persist_auto_raise_config(&mut self) {
        self.auto_raise_cfg.sanitize();
        let path = self.project_root.join("config").join("auto_raise.json");
        if let Err(e) = self.auto_raise_cfg.save(&path) {
            self.push_log(format!("[ERROR] 保存自动养成配置失败: {e}"));
        }
    }

    pub(crate) fn ui_auto_raise_tab(&mut self, ui: &mut egui::Ui, is_running: bool) {
        let mut cfg_changed = false;
        let mut scan_dex_clicked = false;
        let mut reset_clicked = false;

        let busy = is_running || self.mc_ui.is_scanning() || self.roster_ui.is_scanning();
        let acct = if self.account_name.trim().is_empty() {
            "default"
        } else {
            self.account_name.trim()
        };
        let dex_ids: Vec<i32> = self.roster_ui.dex_servants(acct).to_vec();
        let dex_set: HashSet<i32> = dex_ids.iter().copied().collect();
        let has_dex = !dex_set.is_empty();

        let total_w = ui.available_width();
        let gutter = 18.0;
        let left_w = ((total_w - gutter) * 0.53).clamp(480.0, 660.0);
        let right_w = (total_w - left_w - gutter).max(380.0);
        let full_h = ui.available_height();

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;

            // ===============================================================
            // LEFT MANUSCRIPT COLUMN: Strictly bounded to `left_w`
            // ===============================================================
            ui.allocate_ui_with_layout(
                Vec2::new(left_w, full_h),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_min_width(left_w);
                    ui.set_max_width(left_w);
                    egui::ScrollArea::vertical()
                        .id_salt("auto_raise_left_scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.set_max_width(left_w);
                            // ---------------------------------------------------
                            // 1. 从者图鉴区（三段式筛选 + 视觉网格）
                            // ---------------------------------------------------
                            editorial_card(ui, Margin::symmetric(14, 10), |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(serif_heading("从者图鉴", 15.5, TEXT_PRIMARY));
                                    ui.add_space(6.0);
                                    let badge_text = if has_dex {
                                        format!("图鉴 {} 位", dex_ids.len())
                                    } else {
                                        "未扫描图鉴".to_string()
                                    };
                                    pill_badge(
                                        ui,
                                        &badge_text,
                                        if has_dex { MALACHITE_BG } else { BG_ELEVATED },
                                        if has_dex { MALACHITE_FG } else { TEXT_SECONDARY },
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if outline_bronze_button(
                                                ui,
                                                "扫描账号图鉴",
                                                Vec2::new(108.0, 25.0),
                                                !busy,
                                            ) {
                                                scan_dex_clicked = true;
                                            }
                                        },
                                    );
                                });

                                ui.add_space(6.0);

                                // Tier 1: Rarity click tabs (全部 / ★5 / ★4 / ★3 / ★1-2)
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    for rf in RarityFilter::ALL {
                                        let active = self.auto_raise_rarity_filter == rf;
                                        let (rect, resp) = ui.allocate_exact_size(
                                            Vec2::new(48.0, 22.0),
                                            Sense::click(),
                                        );
                                        let hov = resp.hovered();
                                        let fill = if active {
                                            AHOGE_GOLD
                                        } else if hov {
                                            BG_HOVER
                                        } else {
                                            BG_ELEVATED
                                        };
                                        let stroke = if active {
                                            Stroke::new(1.4_f32, INK_OUTLINE)
                                        } else {
                                            Stroke::new(1.0_f32, BORDER_SUBTLE)
                                        };
                                        ui.painter().rect(
                                            rect,
                                            CornerRadius::same(5),
                                            fill,
                                            stroke,
                                            egui::StrokeKind::Inside,
                                        );
                                        ui.painter().text(
                                            rect.center(),
                                            Align2::CENTER_CENTER,
                                            rf.label(),
                                            FontId::new(
                                                11.2,
                                                if rf == RarityFilter::All {
                                                    serif_family()
                                                } else {
                                                    FontId::proportional(11.2).family
                                                },
                                            ),
                                            if active || hov {
                                                TEXT_PRIMARY
                                            } else {
                                                TEXT_SECONDARY
                                            },
                                        );
                                        if resp.clicked() {
                                            self.auto_raise_rarity_filter = rf;
                                        }
                                    }

                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.add_enabled(
                                                !is_running,
                                                egui::Checkbox::new(
                                                    &mut self.auto_raise_only_dex,
                                                    RichText::new("仅账号图鉴")
                                                        .size(11.5)
                                                        .color(TEXT_SECONDARY),
                                                ),
                                            );
                                        },
                                    );
                                });

                                ui.add_space(5.0);

                                // Tier 2: 9 independent SVG class icon rail
                                ui.horizontal(|ui| {
                                    let gap = 5.0;
                                    let cell_w = ((ui.available_width() - gap * 8.0) / 9.0).max(38.0);
                                    ui.spacing_mut().item_spacing.x = gap;
                                    for cls in ClassFilter::ALL {
                                        let active = self.auto_raise_class_filter == cls;
                                        let (rect, resp) = ui.allocate_exact_size(
                                            Vec2::new(cell_w, 39.0),
                                            Sense::click(),
                                        );
                                        let hov = resp.hovered();
                                        let bg = if active {
                                            AHOGE_GOLD
                                        } else if hov {
                                            BG_HOVER
                                        } else {
                                            BG_ELEVATED
                                        };
                                        let stroke = if active {
                                            Stroke::new(1.5_f32, INK_OUTLINE)
                                        } else if hov {
                                            Stroke::new(1.2_f32, INK_OUTLINE)
                                        } else {
                                            Stroke::new(1.0_f32, BORDER_SUBTLE)
                                        };
                                        ui.painter().rect(
                                            rect,
                                            CornerRadius::same(6),
                                            bg,
                                            stroke,
                                            egui::StrokeKind::Inside,
                                        );
                                        let icon_col = if active || hov {
                                            TEXT_PRIMARY
                                        } else {
                                            TEXT_SECONDARY
                                        };
                                        let icon_rect = Rect::from_center_size(
                                            pos2(rect.center().x, rect.top() + 14.5),
                                            Vec2::splat(20.0),
                                        );
                                        if let Some(tex_id) = self.icon_store.class_filter_icon(cls) {
                                            // Crisp espresso-slate comic medallion backing so gold FGO class icons pop on light paper
                                            ui.painter().circle(
                                                icon_rect.center(),
                                                10.8,
                                                if active {
                                                    BG_VIEWPORT
                                                } else {
                                                    Color32::from_rgb(76, 62, 55)
                                                },
                                                Stroke::new(1.0_f32, INK_OUTLINE),
                                            );
                                            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                                            let tint = if active || hov {
                                                Color32::WHITE
                                            } else {
                                                Color32::from_rgba_unmultiplied(245, 240, 230, 225)
                                            };
                                            ui.painter().image(tex_id, icon_rect.shrink(1.0), uv, tint);
                                        } else {
                                            paint_class_svg(ui.painter(), icon_rect.shrink(2.0), cls, icon_col);
                                        }
                                        ui.painter().text(
                                            pos2(rect.center().x, rect.bottom() - 7.5),
                                            Align2::CENTER_CENTER,
                                            cls.short_cn(),
                                            FontId::new(9.8, serif_family()),
                                            icon_col,
                                        );
                                        if resp.on_hover_text(format!("{} · {}", cls.short_cn(), cls.title_en())).clicked() {
                                            self.auto_raise_class_filter = cls;
                                        }
                                    }
                                });

                                ui.add_space(5.0);

                                // Tier 3: Search input + matched counter
                                let needle = self.auto_raise_search.trim().to_lowercase();
                                let matched_servants: Vec<&ServantEnhanceRecord> = self
                                    .enhance_db
                                    .all()
                                    .iter()
                                    .filter(|rec| {
                                        matches_servant_filters(
                                            rec,
                                            self.auto_raise_only_dex,
                                            has_dex,
                                            &dex_set,
                                            self.auto_raise_rarity_filter,
                                            self.auto_raise_class_filter,
                                            &needle,
                                        )
                                    })
                                    .collect();

                                ui.horizontal(|ui| {
                                    let input_w = (ui.available_width() - 64.0).max(160.0);
                                    Frame::new()
                                        .fill(BG_CANVAS)
                                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                        .corner_radius(CornerRadius::same(5))
                                        .inner_margin(Margin::symmetric(8, 4))
                                        .show(ui, |ui| {
                                            ui.add_enabled(
                                                !is_running,
                                                egui::TextEdit::singleline(&mut self.auto_raise_search)
                                                    .frame(false)
                                                    .hint_text("检索从者名 / 编号 / 职阶（如 卡斯特 / 284）…")
                                                    .desired_width((input_w - 18.0).max(120.0)),
                                            );
                                        });
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(numeric_text(
                                                format!("{} 位", matched_servants.len()),
                                                11.0,
                                                TEXT_MUTED,
                                            ));
                                        },
                                    );
                                });

                                if self.auto_raise_only_dex && !has_dex {
                                    ui.add_space(4.0);
                                    ui.label(
                                        RichText::new("尚未扫描账号图鉴，当前展示全图鉴从者；可点击右上角「扫描账号图鉴」同步。")
                                            .size(11.0)
                                            .color(BRONZE_TEXT),
                                    );
                                }

                                ui.add_space(5.0);
                                hairline_divider(ui);
                                ui.add_space(6.0);

                                // Visual Servant Medallion Grid (replaces plain checkbox list)
                                let queue_order_map: HashMap<i32, usize> = self
                                    .auto_raise_cfg
                                    .queue
                                    .iter()
                                    .enumerate()
                                    .map(|(i, t)| (t.servant_id, i))
                                    .collect();

                                let mut toggle_add: Option<i32> = None;
                                let mut toggle_remove: Option<i32> = None;

                                egui::ScrollArea::vertical()
                                    .id_salt("auto_raise_dex_visual_grid")
                                    .max_height(112.0)
                                    .scroll_bar_visibility(
                                        egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                                    )
                                    .show(ui, |ui| {
                                        if matched_servants.is_empty() {
                                            ui.add_space(20.0);
                                            ui.vertical_centered(|ui| {
                                                ui.label(serif_text(
                                                    "未检得符合条件的从者记录",
                                                    12.5,
                                                    TEXT_MUTED,
                                                ));
                                            });
                                            ui.add_space(20.0);
                                            return;
                                        }

                                        let gap = 7.0;
                                        let avail_w = (ui.available_width() - 6.0).max(200.0);
                                        let cols = ((avail_w + gap) / 172.0).floor().clamp(2.0, 4.0) as usize;
                                        let card_w = (avail_w - gap * (cols - 1) as f32) / cols as f32;

                                        let capped = matched_servants.len().min(150);
                                        for chunk in matched_servants[..capped].chunks(cols) {
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = gap;
                                                for rec in chunk {
                                                    let ord = queue_order_map.get(&rec.id).copied();
                                                    if servant_grid_card(
                                                        ui,
                                                        rec,
                                                        &mut self.icon_store,
                                                        card_w,
                                                        ord,
                                                        !is_running,
                                                    ) {
                                                        if ord.is_some() {
                                                            toggle_remove = Some(rec.id);
                                                        } else {
                                                            toggle_add = Some(rec.id);
                                                        }
                                                    }
                                                }
                                            });
                                            ui.add_space(gap);
                                        }

                                        if matched_servants.len() > capped {
                                            ui.add_space(2.0);
                                            ui.label(
                                                RichText::new(format!(
                                                    "已展示前 {capped} / {} 位，可通过星级、职阶或关键词进一步筛选",
                                                    matched_servants.len()
                                                ))
                                                .size(11.0)
                                                .color(TEXT_MUTED),
                                            );
                                        }
                                    });

                                if let Some(id) = toggle_add {
                                    self.auto_raise_cfg.queue.push(AutoRaiseTarget::new(id));
                                    self.auto_raise_cfg.servant_id = Some(id);
                                    cfg_changed = true;
                                }
                                if let Some(id) = toggle_remove {
                                    self.auto_raise_cfg.queue.retain(|t| t.servant_id != id);
                                    self.auto_raise_cfg.servant_id =
                                        self.auto_raise_cfg.queue.first().map(|t| t.servant_id);
                                    cfg_changed = true;
                                }
                            });

                            ui.add_space(6.0);

                            // ---------------------------------------------------
                            // 2. 已选养成队列（横向塔罗牌铭牌）
                            // ---------------------------------------------------
                            editorial_card(ui, Margin::symmetric(14, 7), |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(serif_heading("已选养成队列", 14.8, TEXT_PRIMARY));
                                    ui.add_space(6.0);
                                    pill_badge(
                                        ui,
                                        &format!("{} 位", self.auto_raise_cfg.queue.len()),
                                        BG_GILT_TINT,
                                        BRONZE_TEXT,
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if !self.auto_raise_cfg.queue.is_empty()
                                                && outline_bronze_button(
                                                    ui,
                                                    "清空队列",
                                                    Vec2::new(72.0, 22.0),
                                                    !is_running,
                                                )
                                            {
                                                self.auto_raise_cfg.queue.clear();
                                                self.auto_raise_cfg.servant_id = None;
                                                cfg_changed = true;
                                            }
                                        },
                                    );
                                });
                                ui.add_space(6.0);

                                if self.auto_raise_cfg.queue.is_empty() {
                                    Frame::new()
                                        .fill(BG_CANVAS)
                                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                        .corner_radius(CornerRadius::same(5))
                                        .inner_margin(Margin::symmetric(12, 10))
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.label(
                                                RichText::new("队列为空：点击上方从者卡片加入养成队列；留空则直接强化游戏当前已选中从者。")
                                                    .size(12.0)
                                                    .color(TEXT_SECONDARY),
                                            );
                                        });
                                } else {
                                    let mut move_up: Option<usize> = None;
                                    let mut move_down: Option<usize> = None;
                                    let mut remove_idx: Option<usize> = None;
                                    let qlen = self.auto_raise_cfg.queue.len();

                                    egui::ScrollArea::vertical()
                                        .id_salt("auto_raise_tarot_queue")
                                        .max_height(92.0)
                                        .show(ui, |ui| {
                                            for (idx, item) in self.auto_raise_cfg.queue.iter().enumerate() {
                                                let rec = self.enhance_db.get(item.servant_id);
                                                let eff_lv = self
                                                    .auto_raise_cfg
                                                    .effective_target_level_for(Some(item), rec);
                                                let eff_sk = self
                                                    .auto_raise_cfg
                                                    .effective_target_skills_for(Some(item));
                                                match tarot_nameplate_row(
                                                    ui,
                                                    idx,
                                                    qlen,
                                                    item.servant_id,
                                                    rec,
                                                    &mut self.icon_store,
                                                    self.auto_raise_cfg.raise_level,
                                                    self.auto_raise_cfg.raise_skills,
                                                    eff_lv,
                                                    eff_sk,
                                                    !is_running,
                                                ) {
                                                    QueueAction::MoveUp => move_up = Some(idx),
                                                    QueueAction::MoveDown => move_down = Some(idx),
                                                    QueueAction::Remove => remove_idx = Some(idx),
                                                    QueueAction::None => {}
                                                }
                                                if idx + 1 < qlen {
                                                    ui.add_space(5.0);
                                                }
                                            }
                                        });

                                    if let Some(i) = move_up {
                                        self.auto_raise_cfg.queue.swap(i - 1, i);
                                        cfg_changed = true;
                                    }
                                    if let Some(i) = move_down {
                                        self.auto_raise_cfg.queue.swap(i, i + 1);
                                        cfg_changed = true;
                                    }
                                    if let Some(i) = remove_idx {
                                        self.auto_raise_cfg.queue.remove(i);
                                        self.auto_raise_cfg.servant_id =
                                            self.auto_raise_cfg.queue.first().map(|t| t.servant_id);
                                        cfg_changed = true;
                                    }
                                }
                            });

                            ui.add_space(6.0);

                            // ---------------------------------------------------
                            // 3. 强化目标与白方块护栏（复古黄铜刻度盘 + 极细游标滑块）
                            // ---------------------------------------------------
                            editorial_card(ui, Margin::symmetric(16, 8), |ui| {
                                let inner_w = (left_w - 34.0).max(300.0);
                                ui.set_width(inner_w);
                                ui.horizontal(|ui| {
                                    ui.label(serif_heading("强化目标与白方块护栏", 14.8, TEXT_PRIMARY));
                                    ui.add_space(6.0);
                                    ui.label(
                                        RichText::new("绝不喂圣杯 · 技能 ≤ 9")
                                            .size(11.0)
                                            .color(TEXT_MUTED),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.spacing_mut().item_spacing.x = 5.0;
                                            if outline_bronze_button(
                                                ui,
                                                "恢复默认",
                                                Vec2::new(66.0, 21.0),
                                                !is_running,
                                            ) {
                                                reset_clicked = true;
                                            }
                                            ui.add_space(4.0);
                                            let skills_on = self.auto_raise_cfg.raise_skills;
                                            for (lbl, preset) in [
                                                ("1-1-1", [1u8, 1, 1]),
                                                ("6-6-6", [6, 6, 6]),
                                                ("9-9-9", [9, 9, 9]),
                                            ] {
                                                let can_click = !is_running && skills_on;
                                                let is_cur = skills_on
                                                    && self.auto_raise_cfg.target_skills == preset;
                                                let (r, resp) = ui.allocate_exact_size(
                                                    Vec2::new(44.0, 20.0),
                                                    if can_click { Sense::click() } else { Sense::hover() },
                                                );
                                                let hov = can_click && resp.hovered();
                                                ui.painter().rect(
                                                    r,
                                                    CornerRadius::same(2),
                                                    if is_cur {
                                                        BG_GILT_TINT
                                                    } else if hov {
                                                        BG_HOVER
                                                    } else {
                                                        Color32::TRANSPARENT
                                                    },
                                                    Stroke::new(
                                                        1.0_f32,
                                                        if is_cur { BRONZE_CORE } else { BORDER_DIVIDER },
                                                    ),
                                                    egui::StrokeKind::Inside,
                                                );
                                                ui.painter().text(
                                                    r.center(),
                                                    Align2::CENTER_CENTER,
                                                    lbl,
                                                    FontId::new(10.5, numeric_family()),
                                                    if !skills_on {
                                                        alpha(TEXT_MUTED, 125)
                                                    } else if is_cur {
                                                        BRONZE_TEXT
                                                    } else {
                                                        TEXT_SECONDARY
                                                    },
                                                );
                                                if can_click && resp.clicked() {
                                                    self.auto_raise_cfg.target_skills = preset;
                                                    cfg_changed = true;
                                                }
                                            }
                                        },
                                    );
                                });

                                ui.add_space(6.0);

                                // Decoupled raise-stage mode selector: 完整养成 / 仅升等级 / 仅升技能
                                ui.horizontal(|ui| {
                                    let gap = 6.0;
                                    ui.spacing_mut().item_spacing.x = gap;
                                    let seg_w = ((inner_w - gap * 2.0) / 3.0).max(80.0);
                                    for (title, hint, rl, rs) in [
                                        ("完整养成", "升级 + 再临 + 技能", true, true),
                                        ("仅升等级", "仅升级与灵基再临", true, false),
                                        ("仅升技能", "直达技能强化，跳过升级", false, true),
                                    ] {
                                        let active = self.auto_raise_cfg.raise_level == rl
                                            && self.auto_raise_cfg.raise_skills == rs;
                                        let (rect, resp) = ui.allocate_exact_size(
                                            Vec2::new(seg_w, 26.0),
                                            if !is_running { Sense::click() } else { Sense::hover() },
                                        );
                                        let hov = !is_running && resp.hovered();
                                        ui.painter().rect(
                                            rect,
                                            CornerRadius::same(6),
                                            if active {
                                                AHOGE_GOLD
                                            } else if hov {
                                                BG_HOVER
                                            } else {
                                                BG_ELEVATED
                                            },
                                            Stroke::new(
                                                if active { 1.5_f32 } else { 1.1_f32 },
                                                if active { INK_OUTLINE } else { BORDER_SUBTLE },
                                            ),
                                            egui::StrokeKind::Inside,
                                        );
                                        ui.painter().text(
                                            rect.center(),
                                            Align2::CENTER_CENTER,
                                            title,
                                            FontId::new(11.6, serif_family()),
                                            if active || hov {
                                                TEXT_PRIMARY
                                            } else {
                                                TEXT_SECONDARY
                                            },
                                        );
                                        if !is_running && resp.on_hover_text(hint).clicked() && !active {
                                            self.auto_raise_cfg.raise_level = rl;
                                            self.auto_raise_cfg.raise_skills = rs;
                                            cfg_changed = true;
                                        }
                                    }
                                });

                                ui.add_space(6.0);

                                // Three side-by-side vintage brass calibration dials linked by bronze dashes
                                let dials_total_w = 64.0 * 3.0 + 34.0 * 2.0;
                                let lead_space = ((inner_w - dials_total_w) * 0.5).max(0.0);
                                let skills_enabled = !is_running && self.auto_raise_cfg.raise_skills;
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    if lead_space > 0.0 {
                                        ui.add_space(lead_space);
                                    }
                                    for i in 0..3 {
                                        let mut sk = self.auto_raise_cfg.target_skills[i].clamp(1, 9);
                                        if brass_skill_dial(ui, i, &mut sk, skills_enabled) {
                                            self.auto_raise_cfg.target_skills[i] = sk;
                                            cfg_changed = true;
                                        }
                                        if i < 2 {
                                            let (conn_rect, _) = ui.allocate_exact_size(
                                                Vec2::new(34.0, 68.0),
                                                Sense::hover(),
                                            );
                                            let cy = conn_rect.top() + 41.0;
                                            ui.painter().line_segment(
                                                [pos2(conn_rect.left() + 7.0, cy), pos2(conn_rect.right() - 7.0, cy)],
                                                Stroke::new(
                                                    1.0_f32,
                                                    bronze_alpha(if self.auto_raise_cfg.raise_skills { 0.45 } else { 0.18 }),
                                                ),
                                            );
                                            let c = pos2(conn_rect.center().x, cy);
                                            let d = 2.2;
                                            ui.painter().add(Shape::convex_polygon(
                                                vec![
                                                    pos2(c.x, c.y - d),
                                                    pos2(c.x + d, c.y),
                                                    pos2(c.x, c.y + d),
                                                    pos2(c.x - d, c.y),
                                                ],
                                                if self.auto_raise_cfg.raise_skills {
                                                    BRONZE_CORE
                                                } else {
                                                    BORDER_SUBTLE
                                                },
                                                Stroke::NONE,
                                            ));
                                        }
                                    }
                                });

                                ui.add_space(4.0);
                                hairline_divider(ui);
                                ui.add_space(4.0);

                                // Two ultra-thin antique bronze sliders strictly bounded within `inner_w`!
                                let col_gap = 18.0;
                                let half_w = ((inner_w - col_gap) * 0.5).max(140.0);
                                ui.horizontal_top(|ui| {
                                    ui.spacing_mut().item_spacing.x = col_gap;

                                    // Left slider: Target Level
                                    ui.vertical(|ui| {
                                        ui.set_width(half_w);
                                        ui.set_max_width(half_w);
                                        let lv_enabled = !is_running && self.auto_raise_cfg.raise_level;
                                        let mut lv_u32 = self.auto_raise_cfg.target_level.clamp(1, 90) as u32;
                                        ui.horizontal(|ui| {
                                            ui.label(serif_text(
                                                "目标等级",
                                                12.0,
                                                if self.auto_raise_cfg.raise_level {
                                                    TEXT_PRIMARY
                                                } else {
                                                    TEXT_MUTED
                                                },
                                            ));
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if self.auto_raise_cfg.raise_level {
                                                        if outline_bronze_button(
                                                            ui,
                                                            "满级",
                                                            Vec2::new(40.0, 19.0),
                                                            lv_enabled && lv_u32 != 90,
                                                        ) {
                                                            self.auto_raise_cfg.target_level = 90;
                                                            lv_u32 = 90;
                                                            cfg_changed = true;
                                                        }
                                                        ui.add_space(4.0);
                                                    }
                                                    ui.label(numeric_text(
                                                        if self.auto_raise_cfg.raise_level {
                                                            format!("Lv.{lv_u32}")
                                                        } else {
                                                            "已跳过".to_string()
                                                        },
                                                        12.5,
                                                        if self.auto_raise_cfg.raise_level {
                                                            BRONZE_TEXT
                                                        } else {
                                                            TEXT_MUTED
                                                        },
                                                    ));
                                                },
                                            );
                                        });
                                        if bronze_hairline_slider_u32(ui, &mut lv_u32, 1..=90, lv_enabled) {
                                            self.auto_raise_cfg.target_level = lv_u32 as u8;
                                            cfg_changed = true;
                                        }
                                    });

                                    // Right slider: Pure Prism Budget
                                    ui.vertical(|ui| {
                                        ui.set_width(half_w);
                                        ui.set_max_width(half_w);
                                        let prism_enabled =
                                            !is_running && self.auto_raise_cfg.auto_buy_pure_prism;
                                        ui.horizontal(|ui| {
                                            ui.label(serif_text("白方块预算", 12.0, TEXT_PRIMARY));
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.label(numeric_text(
                                                        format!("{} 枚", self.auto_raise_cfg.max_pure_prisms),
                                                        12.5,
                                                        if prism_enabled { BRONZE_TEXT } else { TEXT_MUTED },
                                                    ));
                                                },
                                            );
                                        });
                                        if bronze_hairline_slider_u32(
                                            ui,
                                            &mut self.auto_raise_cfg.max_pure_prisms,
                                            0..=1000,
                                            prism_enabled,
                                        ) {
                                            cfg_changed = true;
                                        }
                                    });
                                });

                                ui.add_space(4.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 14.0;
                                    cfg_changed |= ui
                                        .add_enabled(
                                            !is_running,
                                            egui::Checkbox::new(
                                                &mut self.auto_raise_cfg.auto_buy_pure_prism,
                                                RichText::new("缺可买素材自动白方块补货")
                                                    .size(11.4)
                                                    .color(TEXT_SECONDARY),
                                            ),
                                        )
                                        .changed();
                                    cfg_changed |= ui
                                        .add_enabled(
                                            !is_running,
                                            egui::Checkbox::new(
                                                &mut self.auto_raise_cfg.continue_on_servant_blocked,
                                                RichText::new("缺不可买素材或未持有时跳过下一位")
                                                    .size(11.4)
                                                    .color(TEXT_SECONDARY),
                                            ),
                                        )
                                        .changed();
                                });
                            });
                        });
                },
            );

            // Apply reset immediately before painting the right column so the Recipe Ledger updates in 0 frames!
            if reset_clicked {
                self.auto_raise_cfg = AutoRaiseConfig::default();
                cfg_changed = true;
                self.push_log("[AUTO_RAISE] 已恢复默认自动养成配置");
            }

            ui.add_space(gutter);

            // ===============================================================
            // RIGHT MANUSCRIPT COLUMN: Strictly bounded to `right_w`
            // ===============================================================
            ui.allocate_ui_with_layout(
                Vec2::new(right_w, full_h),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_min_width(right_w);
                    ui.set_max_width(right_w);
                // 1. Compact Alchemical Execution Telemetry Card
                editorial_card(ui, Margin::symmetric(24, 14), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(serif_heading("养成执行状态", 14.5, TEXT_PRIMARY));
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(&self.auto_raise_live.active_servant_label)
                                .size(12.0)
                                .color(TEXT_SECONDARY),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let (bg, fg, badge_lbl) = if self.auto_raise_live.completed {
                                (MALACHITE_BG, MALACHITE_FG, "已完成")
                            } else if self.auto_raise_live.stop_summary.is_some() {
                                (CINNABAR_BG, CINNABAR_FG, "已停机")
                            } else if is_running {
                                (BG_GILT_TINT, BRONZE_TEXT, self.auto_raise_live.stage.label())
                            } else {
                                (BG_ELEVATED, TEXT_SECONDARY, "待命")
                            };
                            pill_badge(ui, badge_lbl, bg, fg);
                        });
                    });

                    ui.add_space(7.0);

                    // Clean horizontal stage progression with hairline connectors (scoped to active mode)
                    let halted = !self.auto_raise_live.completed
                        && self.auto_raise_live.stop_summary.is_some();
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let mut stages = vec![AutoRaiseStage::SelectServant];
                        if self.auto_raise_cfg.raise_level {
                            stages.push(AutoRaiseStage::LevelUp);
                            stages.push(AutoRaiseStage::Ascend);
                        }
                        if self.auto_raise_cfg.raise_skills {
                            stages.push(AutoRaiseStage::UpgradeSkills);
                        }
                        if self.auto_raise_cfg.auto_buy_pure_prism {
                            stages.push(AutoRaiseStage::BuyPurePrism);
                        }
                        for (idx, st) in stages.iter().enumerate() {
                            let active = (is_running || halted) && self.auto_raise_live.stage == *st;
                            let (dot_col, txt_col) = if active && halted {
                                (CINNABAR_FG, CINNABAR_FG)
                            } else if active {
                                (BRONZE_CORE, BRONZE_TEXT)
                            } else {
                                (BRONZE_CORE, TEXT_MUTED)
                            };
                            if active {
                                let (dot_r, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                                ui.painter().circle_filled(dot_r.center(), 3.2, dot_col);
                            }
                            ui.label(
                                RichText::new(st.label())
                                    .font(FontId::new(11.5, serif_family()))
                                    .color(txt_col),
                            );
                            if idx + 1 < stages.len() {
                                ui.label(RichText::new("—").size(10.5).color(BORDER_SUBTLE));
                            }
                        }
                    });

                    ui.add_space(7.0);
                    hairline_divider(ui);
                    ui.add_space(6.0);

                    // Inline tabular status trio (zero bulky nested cards)
                    let sk = self.auto_raise_live.current_skills;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 20.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(RichText::new("当前等级").size(11.2).color(TEXT_MUTED));
                            let (lv_str, lv_col) = if !self.auto_raise_cfg.raise_level {
                                ("已跳过".to_string(), TEXT_MUTED)
                            } else if !self.auto_raise_live.level_observed {
                                ("—".to_string(), TEXT_MUTED)
                            } else {
                                (format!("Lv.{}", self.auto_raise_live.current_level), TEXT_PRIMARY)
                            };
                            ui.label(numeric_text(lv_str, 12.8, lv_col));
                        });
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(RichText::new("当前技能").size(11.2).color(TEXT_MUTED));
                            let (sk_str, sk_col) = if !self.auto_raise_cfg.raise_skills {
                                ("已跳过".to_string(), TEXT_MUTED)
                            } else {
                                (format!("{}-{}-{}", sk[0], sk[1], sk[2]), TEXT_PRIMARY)
                            };
                            ui.label(numeric_text(sk_str, 12.8, sk_col));
                        });
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(RichText::new("已耗白方块").size(11.2).color(TEXT_MUTED));
                            ui.label(numeric_text(
                                format!(
                                    "{} / {}",
                                    self.auto_raise_live.pure_prisms_spent,
                                    self.auto_raise_cfg.max_pure_prisms
                                ),
                                12.8,
                                BRONZE_TEXT,
                            ));
                        });
                    });

                    let detail_trimmed = self.auto_raise_live.last_detail.trim();
                    let dup_summary = self
                        .auto_raise_live
                        .stop_summary
                        .as_deref()
                        .is_some_and(|s| s.trim() == detail_trimmed);
                    if !detail_trimmed.is_empty() && !dup_summary {
                        ui.add_space(5.0);
                        ui.label(
                            RichText::new(detail_trimmed)
                                .size(11.2)
                                .color(TEXT_SECONDARY),
                        );
                    }

                    if !self.auto_raise_live.reports.is_empty() {
                        ui.add_space(6.0);
                        for line in &self.auto_raise_live.reports {
                            ui.label(
                                RichText::new(format!("· {line}"))
                                    .size(11.2)
                                    .color(TEXT_SECONDARY),
                            );
                        }
                    }

                    if let Some(summary) = &self.auto_raise_live.stop_summary {
                        ui.add_space(8.0);
                        let (fill, fg) = if self.auto_raise_live.completed {
                            (MALACHITE_BG, MALACHITE_FG)
                        } else {
                            (CINNABAR_BG, CINNABAR_FG)
                        };
                        Frame::new()
                            .fill(fill)
                            .stroke(Stroke::new(1.0_f32, alpha(fg, 82)))
                            .corner_radius(CornerRadius::same(3))
                            .inner_margin(Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(RichText::new(summary).size(12.0).color(fg));
                            });
                    }
                });

                ui.add_space(10.0);

                // 2. 炼金配方表（右侧素材汇总 — p-6+ 26pt 内边距 + 水平分割线排布）
                editorial_card(ui, Margin::same(26), |ui| {
                    ui.set_min_size(ui.available_size());

                    let q_specs: Vec<(i32, u8, [u8; 3])> = self
                        .auto_raise_cfg
                        .effective_queue()
                        .iter()
                        .map(|t| {
                            let rec = self.enhance_db.get(t.servant_id);
                            (
                                t.servant_id,
                                self.auto_raise_cfg.effective_target_level_for(Some(t), rec),
                                self.auto_raise_cfg.effective_target_skills_for(Some(t)),
                            )
                        })
                        .collect();

                    let (total_qp, rows) = if q_specs.is_empty() {
                        (0u64, Vec::new())
                    } else {
                        self.enhance_db.preview_queue_requirements_scoped(
                            &q_specs,
                            self.auto_raise_cfg.raise_level,
                            self.auto_raise_cfg.raise_skills,
                        )
                    };
                    let buyable: Vec<&MaterialPreviewRow> =
                        rows.iter().filter(|r| r.pure_prism_buyable).collect();
                    let non_buyable: Vec<&MaterialPreviewRow> =
                        rows.iter().filter(|r| !r.pure_prism_buyable).collect();
                    let max_prisms: u32 = buyable
                        .iter()
                        .map(|r| r.total_amount.saturating_mul(r.unit_pure_prisms))
                        .sum();

                    // Ledger Header
                    ui.horizontal(|ui| {
                        ui.label(serif_heading("素材消耗清单", 15.5, TEXT_PRIMARY));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(numeric_text(
                                format!("共 {} 种素材", rows.len()),
                                11.5,
                                TEXT_MUTED,
                            ));
                        });
                    });
                    ui.add_space(2.0);
                    let recipe_subtitle = match (
                        self.auto_raise_cfg.raise_level,
                        self.auto_raise_cfg.raise_skills,
                    ) {
                        (true, false) => "按「仅升等级」满额演算（Lv.1 至目标上限；实际运行仅补缺口）",
                        (false, true) => "按「仅升技能」满额演算（1-1-1 至目标上限；实际运行仅补缺口）",
                        _ => "依当前队列与强化目标满额演算（初始至目标上限；实际运行仅补缺口）",
                    };
                    ui.label(
                        RichText::new(recipe_subtitle)
                            .size(11.5)
                            .color(TEXT_SECONDARY),
                    );
                    ui.add_space(10.0);
                    flourish_divider(ui);
                    ui.add_space(10.0);

                    // Top 3-Metric Summary: 队列人数 / 总量子（QP） / 预计消耗白方块上限
                    // Painted in one exact horizontal strip so all 3 baselines lock perfectly level.
                    let over_budget = self.auto_raise_cfg.auto_buy_pure_prism
                        && max_prisms > self.auto_raise_cfg.max_pure_prisms;
                    let prism_col = if q_specs.is_empty() {
                        TEXT_MUTED
                    } else if over_budget {
                        CINNABAR_FG
                    } else {
                        MALACHITE_FG
                    };

                    let strip_w = ui.available_width().max(300.0);
                    let (strip_rect, strip_resp) =
                        ui.allocate_exact_size(Vec2::new(strip_w, 50.0), Sense::hover());
                    let sp = ui.painter();
                    let cw = strip_rect.width() / 3.0;
                    let lbl_y = strip_rect.top() + 10.0;
                    let val_y = strip_rect.top() + 34.0;

                    // Vertical bronze hairline separators between the 3 summary columns
                    for div_i in 1..=2 {
                        let x = strip_rect.left() + cw * div_i as f32;
                        sp.line_segment(
                            [pos2(x, strip_rect.top() + 6.0), pos2(x, strip_rect.bottom() - 4.0)],
                            Stroke::new(1.0_f32, BORDER_DIVIDER),
                        );
                    }

                    // Col 1: 队列人数
                    let x0 = strip_rect.left();
                    sp.text(
                        pos2(x0, lbl_y),
                        Align2::LEFT_CENTER,
                        "队列人数",
                        FontId::proportional(11.2),
                        TEXT_SECONDARY,
                    );
                    sp.text(
                        pos2(x0, val_y),
                        Align2::LEFT_CENTER,
                        format!("{} 名", q_specs.len()),
                        FontId::new(19.5, numeric_family()),
                        TEXT_PRIMARY,
                    );

                    // Col 2: 总量子 (QP)
                    let x1 = strip_rect.left() + cw + 18.0;
                    sp.text(
                        pos2(x1, lbl_y),
                        Align2::LEFT_CENTER,
                        "总量子 (QP)",
                        FontId::proportional(11.2),
                        TEXT_SECONDARY,
                    );
                    sp.text(
                        pos2(x1, val_y),
                        Align2::LEFT_CENTER,
                        format_qp_cn(total_qp),
                        FontId::new(19.5, numeric_family()),
                        BRONZE_TEXT,
                    );

                    // Col 3: 预计消耗白方块上限
                    let x2 = strip_rect.left() + cw * 2.0 + 18.0;
                    sp.text(
                        pos2(x2, lbl_y),
                        Align2::LEFT_CENTER,
                        "白方块上限",
                        FontId::proportional(11.2),
                        TEXT_SECONDARY,
                    );
                    if over_budget {
                        let badge_rect = Rect::from_min_max(
                            pos2(x2 + 64.0, lbl_y - 8.0),
                            pos2(x2 + 106.0, lbl_y + 8.0),
                        );
                        sp.rect(
                            badge_rect,
                            CornerRadius::same(2),
                            CINNABAR_BG,
                            Stroke::new(0.8_f32, alpha(CINNABAR_FG, 60)),
                            egui::StrokeKind::Inside,
                        );
                        sp.text(
                            badge_rect.center(),
                            Align2::CENTER_CENTER,
                            "超预算",
                            FontId::proportional(9.8),
                            CINNABAR_FG,
                        );
                    }
                    sp.text(
                        pos2(x2, val_y),
                        Align2::LEFT_CENTER,
                        format!("{} 枚", format_with_commas(max_prisms as u64)),
                        FontId::new(19.5, numeric_family()),
                        prism_col,
                    );
                    strip_resp.on_hover_text(format!("精确总量子: {} QP", format_with_commas(total_qp)));

                    ui.add_space(12.0);
                    hairline_divider(ui);
                    ui.add_space(12.0);

                    if q_specs.is_empty() {
                        ui.add_space(48.0);
                        ui.vertical_centered(|ui| {
                            ui.label(serif_text("素材清单待生成", 14.5, TEXT_PRIMARY));
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new("请在左侧从者图鉴点选 1 名或多名从者加入养成队列，\n此处将实时汇总总量子、白方块可购清单与不可购素材明细。")
                                    .size(12.0)
                                    .color(TEXT_SECONDARY),
                            );
                        });
                    } else {
                        egui::ScrollArea::vertical()
                            .id_salt("auto_raise_alchemical_recipe_scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                // Section A: 白方块可买素材 (Malachite #236B58 / #EBF3F0)
                                if !buyable.is_empty() {
                                    let (hdr_rect, _) = ui.allocate_exact_size(
                                        Vec2::new(ui.available_width(), 26.0),
                                        Sense::hover(),
                                    );
                                    let p = ui.painter();
                                    let cy = hdr_rect.center().y;

                                    // Left section tag
                                    let tag_rect = Rect::from_min_max(
                                        pos2(hdr_rect.left(), cy - 10.5),
                                        pos2(hdr_rect.left() + 86.0, cy + 10.5),
                                    );
                                    p.rect(
                                        tag_rect,
                                        CornerRadius::same(2),
                                        MALACHITE_BG,
                                        Stroke::new(0.8_f32, alpha(MALACHITE_FG, 65)),
                                        egui::StrokeKind::Inside,
                                    );
                                    p.text(
                                        tag_rect.center(),
                                        Align2::CENTER_CENTER,
                                        "白方块可买",
                                        FontId::new(11.0, serif_family()),
                                        MALACHITE_FG,
                                    );
                                    p.text(
                                        pos2(tag_rect.right() + 10.0, cy),
                                        Align2::LEFT_CENTER,
                                        format!("{} 种", buyable.len()),
                                        FontId::new(11.0, numeric_family()),
                                        TEXT_MUTED,
                                    );

                                    // Right-aligned column headers matching recipe_material_row
                                    let col_sub_right = hdr_rect.right() - 2.0;
                                    let col_unit_right = col_sub_right - 98.0;
                                    let col_amt_right = col_unit_right - 66.0;
                                    p.text(
                                        pos2(col_amt_right, cy),
                                        Align2::RIGHT_CENTER,
                                        "需求量",
                                        FontId::new(10.8, FontId::proportional(10.8).family),
                                        TEXT_MUTED,
                                    );
                                    p.text(
                                        pos2(col_unit_right, cy),
                                        Align2::RIGHT_CENTER,
                                        "单价",
                                        FontId::new(10.8, FontId::proportional(10.8).family),
                                        TEXT_MUTED,
                                    );
                                    p.text(
                                        pos2(col_sub_right - 6.0, cy),
                                        Align2::RIGHT_CENTER,
                                        "小计",
                                        FontId::new(10.8, FontId::proportional(10.8).family),
                                        TEXT_MUTED,
                                    );

                                    ui.add_space(4.0);
                                    hairline_divider(ui);
                                    for row in &buyable {
                                        recipe_material_row(ui, row, &mut self.icon_store);
                                    }
                                }

                                // Section B: 不可白方块购买素材 (Cinnabar #A63A3A / #F9EFEF)
                                if !non_buyable.is_empty() {
                                    if !buyable.is_empty() {
                                        ui.add_space(22.0);
                                    }
                                    let (hdr_rect, _) = ui.allocate_exact_size(
                                        Vec2::new(ui.available_width(), 26.0),
                                        Sense::hover(),
                                    );
                                    let p = ui.painter();
                                    let cy = hdr_rect.center().y;

                                    let tag_rect = Rect::from_min_max(
                                        pos2(hdr_rect.left(), cy - 10.5),
                                        pos2(hdr_rect.left() + 86.0, cy + 10.5),
                                    );
                                    p.rect(
                                        tag_rect,
                                        CornerRadius::same(2),
                                        CINNABAR_BG,
                                        Stroke::new(0.8_f32, alpha(CINNABAR_FG, 65)),
                                        egui::StrokeKind::Inside,
                                    );
                                    p.text(
                                        tag_rect.center(),
                                        Align2::CENTER_CENTER,
                                        "不可购买",
                                        FontId::new(11.0, serif_family()),
                                        CINNABAR_FG,
                                    );
                                    p.text(
                                        pos2(tag_rect.right() + 10.0, cy),
                                        Align2::LEFT_CENTER,
                                        format!("{} 种", non_buyable.len()),
                                        FontId::new(11.0, numeric_family()),
                                        TEXT_MUTED,
                                    );

                                    let col_sub_right = hdr_rect.right() - 2.0;
                                    let col_amt_right = col_sub_right - 98.0 - 66.0;
                                    p.text(
                                        pos2(col_amt_right, cy),
                                        Align2::RIGHT_CENTER,
                                        "需求量",
                                        FontId::new(10.8, FontId::proportional(10.8).family),
                                        TEXT_MUTED,
                                    );
                                    p.text(
                                        pos2(col_sub_right - 6.0, cy),
                                        Align2::RIGHT_CENTER,
                                        "渠道状态",
                                        FontId::new(10.8, FontId::proportional(10.8).family),
                                        TEXT_MUTED,
                                    );

                                    ui.add_space(4.0);
                                    hairline_divider(ui);
                                    for row in &non_buyable {
                                        recipe_material_row(ui, row, &mut self.icon_store);
                                    }
                                }
                            });
                    }
                });
                },
            );
        });

        if cfg_changed {
            self.persist_auto_raise_config();
        }
        if scan_dex_clicked {
            self.start_dex_scan_worker();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_servant(id: i32, name: &str, class_name: &str, class_cn: &str, rarity: u8) -> ServantEnhanceRecord {
        ServantEnhanceRecord {
            id,
            name: name.to_string(),
            class_name: class_name.to_string(),
            class_cn: class_cn.to_string(),
            rarity,
            natural_max_level: match rarity {
                5 => 90,
                4 => 80,
                3 => 70,
                2 => 65,
                _ => 60,
            },
            ascensions: Vec::new(),
            skills: Vec::new(),
        }
    }

    #[test]
    fn qp_formatting_is_clean_and_readable() {
        assert_eq!(format_qp_cn(0), "0");
        assert_eq!(format_qp_cn(8_500), "8,500");
        assert_eq!(format_qp_cn(54_400_000), "5,440 万");
        assert_eq!(format_qp_cn(54_405_000), "5,440.5 万");
        assert_eq!(format_qp_cn(168_400_000), "1.68 亿");
        assert_eq!(format_with_commas(168_400_000), "168,400,000");
    }

    #[test]
    fn three_tier_servant_filters_combine_rarity_class_dex_and_search() {
        let castoria = sample_servant(284, "阿尔托莉雅·卡斯特", "caster", "魔术师", 5);
        let arash = sample_servant(16, "阿拉什", "archer", "弓兵", 1);
        let oberon = sample_servant(316, "奥伯龙", "pretender", "身披角色者", 5);
        let dex: HashSet<i32> = [284, 16].into_iter().collect();

        // Rarity ★5 + Caster + Dex only -> matches Castoria only
        assert!(matches_servant_filters(
            &castoria,
            true,
            true,
            &dex,
            RarityFilter::Star5,
            ClassFilter::Caster,
            ""
        ));
        assert!(!matches_servant_filters(
            &oberon,
            true,
            true,
            &dex,
            RarityFilter::Star5,
            ClassFilter::Extra,
            ""
        ));

        // All Dex disabled -> Oberon matches Extra + ★5
        assert!(matches_servant_filters(
            &oberon,
            false,
            true,
            &dex,
            RarityFilter::Star5,
            ClassFilter::Extra,
            "奥伯"
        ));

        // ★1-2 + Archer -> matches Arash
        assert!(matches_servant_filters(
            &arash,
            true,
            true,
            &dex,
            RarityFilter::Star1To2,
            ClassFilter::Archer,
            "16"
        ));
        assert!(!matches_servant_filters(
            &arash,
            true,
            true,
            &dex,
            RarityFilter::Star3,
            ClassFilter::Archer,
            ""
        ));
    }
}
