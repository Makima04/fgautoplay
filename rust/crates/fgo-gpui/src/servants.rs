//! Shared servant catalog filters, official icon path resolvers, and formatting helpers
//! used by both Auto-Raise (自动养成) and Support Strategy (助战策略).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use fgo_scene::ServantEnhanceRecord;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RarityFilter {
    All,
    Star5,
    Star4,
    Star3,
    Star2,
    Star1,
}

impl RarityFilter {
    pub const ALL: &'static [RarityFilter] = &[
        RarityFilter::All,
        RarityFilter::Star5,
        RarityFilter::Star4,
        RarityFilter::Star3,
        RarityFilter::Star2,
        RarityFilter::Star1,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "全星级",
            Self::Star5 => "5★",
            Self::Star4 => "4★",
            Self::Star3 => "3★",
            Self::Star2 => "2★",
            Self::Star1 => "1★",
        }
    }

    pub fn matches(self, rarity: u8) -> bool {
        match self {
            Self::All => true,
            Self::Star5 => rarity == 5,
            Self::Star4 => rarity == 4,
            Self::Star3 => rarity == 3,
            Self::Star2 => rarity == 2,
            Self::Star1 => rarity <= 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassFilter {
    All,
    Saber,
    Archer,
    Lancer,
    Rider,
    Caster,
    Assassin,
    Berserker,
    Extra,
}

impl ClassFilter {
    pub const ALL: &'static [ClassFilter] = &[
        ClassFilter::All,
        ClassFilter::Saber,
        ClassFilter::Archer,
        ClassFilter::Lancer,
        ClassFilter::Rider,
        ClassFilter::Caster,
        ClassFilter::Assassin,
        ClassFilter::Berserker,
        ClassFilter::Extra,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Saber => "剑",
            Self::Archer => "弓",
            Self::Lancer => "枪",
            Self::Rider => "骑",
            Self::Caster => "术",
            Self::Assassin => "杀",
            Self::Berserker => "狂",
            Self::Extra => "EX",
        }
    }

    pub fn icon_stem(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Saber => "saber",
            Self::Archer => "archer",
            Self::Lancer => "lancer",
            Self::Rider => "rider",
            Self::Caster => "caster",
            Self::Assassin => "assassin",
            Self::Berserker => "berserker",
            Self::Extra => "extra",
        }
    }

    pub fn from_class_name(class_name: &str) -> Self {
        match class_name.trim().to_ascii_lowercase().as_str() {
            "saber" => Self::Saber,
            "archer" => Self::Archer,
            "lancer" => Self::Lancer,
            "rider" => Self::Rider,
            "caster" => Self::Caster,
            "assassin" => Self::Assassin,
            "berserker" => Self::Berserker,
            "" => Self::All,
            _ => Self::Extra,
        }
    }

    pub fn matches(self, class_name: &str) -> bool {
        match self {
            Self::All => true,
            other => Self::from_class_name(class_name) == other,
        }
    }
}

pub fn matches_servant_filters(
    rec: &ServantEnhanceRecord,
    only_dex: bool,
    has_dex: bool,
    dex_set: &HashSet<i32>,
    rarity_filter: RarityFilter,
    class_filter: ClassFilter,
    query: &str,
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
    let needle = query.trim().to_lowercase();
    if !needle.is_empty() {
        let id_str = rec.id.to_string();
        let matched = rec.name.to_lowercase().contains(&needle)
            || id_str.contains(&needle)
            || rec.class_cn.to_lowercase().contains(&needle)
            || rec.class_name.to_lowercase().contains(&needle);
        if !matched {
            return false;
        }
    }
    true
}

pub fn servant_icon_path(root: &Path, servant_id: i32) -> Option<PathBuf> {
    if servant_id <= 0 {
        return None;
    }
    let p = root
        .join("data")
        .join("ui_icons")
        .join("servants")
        .join(format!("{servant_id}.png"));
    if p.is_file() {
        return Some(p);
    }
    None
}

pub fn material_icon_path(root: &Path, item_id: i32) -> Option<PathBuf> {
    if item_id <= 0 {
        return None;
    }
    let p = root
        .join("data")
        .join("ui_icons")
        .join("materials")
        .join(format!("{item_id}.png"));
    if p.is_file() {
        return Some(p);
    }
    None
}

pub fn class_icon_path(root: &Path, stem: &str) -> Option<PathBuf> {
    let p = root
        .join("data")
        .join("ui_icons")
        .join("classes")
        .join(format!("{stem}.png"));
    if p.is_file() {
        return Some(p);
    }
    None
}

pub fn rarity_stars(rarity: u8) -> &'static str {
    match rarity {
        5 => "★★★★★",
        4 => "★★★★",
        3 => "★★★",
        2 => "★★",
        _ => "★",
    }
}

pub fn format_with_commas(n: u64) -> String {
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

pub fn format_qp_cn(qp: u64) -> String {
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
