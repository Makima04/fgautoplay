use super::{MYSTIC_CODES, MysticCodeDef};

fn norm_mc_name(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '·' | '・' | '.' | '-' | '_' | '：' | ':'))
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn strip_mc_prefix(norm: &str) -> &str {
    if let Some(rest) = norm.strip_prefix("魔术礼装") {
        return rest;
    }
    if let Some(idx) = norm.find("礼装") {
        if idx <= 9 {
            return &norm[idx + "礼装".len()..];
        }
    }
    norm
}

pub fn find_mystic_code_by_name(ocr_text: &str) -> Option<&'static MysticCodeDef> {
    let norm = norm_mc_name(ocr_text);
    if norm.chars().count() < 2 {
        return None;
    }
    let stripped = strip_mc_prefix(&norm);
    // 1. Exact normalized match against official name or alias.
    for mc in MYSTIC_CODES {
        for &alias in mc.aliases {
            let a_norm = norm_mc_name(alias);
            let a_stripped = strip_mc_prefix(&a_norm);
            if norm == a_norm || stripped == a_stripped {
                return Some(mc);
            }
        }
    }
    // 2. Longest containment match (handles OCR prefixes/suffixes or truncated prefix).
    let mut best: Option<(&'static MysticCodeDef, usize)> = None;
    for mc in MYSTIC_CODES {
        for &alias in mc.aliases {
            let a_norm = norm_mc_name(alias);
            let a_stripped = strip_mc_prefix(&a_norm);
            if a_stripped.chars().count() < 2 {
                continue;
            }
            if stripped.contains(a_stripped) || a_stripped.contains(stripped) {
                let score = a_stripped.chars().count();
                if best.is_none_or(|(_, bs)| score > bs) {
                    best = Some((mc, score));
                }
            }
        }
    }
    if best.is_some() {
        return best.map(|(mc, _)| mc);
    }
    // 3. Fuzzy character-overlap fallback for minor single-character OCR typos (e.g. "术" -> "木").
    let s_chars: Vec<char> = stripped.chars().collect();
    if s_chars.len() >= 3 {
        let mut best_fuzzy: Option<(&'static MysticCodeDef, usize, usize)> = None;
        for mc in MYSTIC_CODES {
            for &alias in mc.aliases {
                let a_norm = norm_mc_name(alias);
                let a_stripped = strip_mc_prefix(&a_norm);
                let a_chars: Vec<char> = a_stripped.chars().collect();
                if a_chars.len() < 3 {
                    continue;
                }
                let shared = a_chars.iter().filter(|c| s_chars.contains(c)).count();
                let max_len = a_chars.len().max(s_chars.len());
                if shared * 10 >= max_len * 6 && shared >= 3 {
                    if best_fuzzy.is_none_or(|(_, bs, bl)| (shared, std::cmp::Reverse(max_len)) > (bs, std::cmp::Reverse(bl))) {
                        best_fuzzy = Some((mc, shared, max_len));
                    }
                }
            }
        }
        return best_fuzzy.map(|(mc, _, _)| mc);
    }
    None
}

pub fn find_mystic_code_by_skills(skill_names: &[String; 3]) -> Option<&'static MysticCodeDef> {
    let norms: Vec<String> = skill_names.iter().map(|s| norm_mc_name(s)).collect();
    if norms.iter().all(|s| s.is_empty()) {
        return None;
    }
    let mut best: Option<(&'static MysticCodeDef, usize)> = None;
    for mc in MYSTIC_CODES {
        let mut hits = 0usize;
        for i in 0..3 {
            let sn = norm_mc_name(mc.skills[i].name);
            if !norms[i].is_empty() && !sn.is_empty() && (norms[i].contains(&sn) || sn.contains(&norms[i])) {
                hits += 1;
            }
        }
        if hits >= 2 && best.is_none_or(|(_, bh)| hits > bh) {
            best = Some((mc, hits));
        }
    }
    best.map(|(mc, _)| mc)
}

#[test]
fn lookup_tolerates_ocr_typos_in_prefix_and_name() {
    assert_eq!(find_mystic_code_by_name("魔木礼装·魔术协会制服").unwrap().id, 30);
    assert_eq!(find_mystic_code_by_name("金色庆曲").unwrap().id, 50);
}
