//! Chaldea Laplace `BattleShareData` decoder.
//!
//! Format (from `chaldea-center/chaldea` `lib/models/userdata/battle.dart`):
//! - payload = `'G' + base64url(gzip(json))` (legacy: bare gzip base64 starting with `H4s`);
//! - share URL = `https://chaldea.center/laplace/share?data=<payload>&questId=..&phase=..`;
//! - `team.onFieldSvts/backupSvts[] {svtId, limitCount, skillLvs, appendLvs, tdLv, lv, atkFou,
//!   fixedAtk, ceId, ceLimitBreak, ceLv, supportType}` (older: `formation.svts[6]`);
//! - `actions[]`: `{type: "skill", svt: 0..2 | null (= Mystic Code), skill, options{playerTarget,
//!   enemyTarget}}` and `{type: "attack", attacks[{svt, card, isTD, critical, cardType}]}`;
//! - `delegate.replaceMemberIndexes[[onField, backup]]` consumed by order-change skills.

use std::fmt;
use std::io::Read;

use base64::Engine;
use serde_json::Value;

use super::{
    AtlasIdMap, CardPick, CardPickKind, ExternalAction, ExternalBattleScript, ExternalServant,
    ExternalTurn, QuestRef, ScriptFlags, ScriptSource,
};
use crate::ce_data::CE_PROFILES;
use crate::mystic_codes::{find_mystic_code, master_skill_effect};
use crate::skill_effects::find_exact_profile;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChaldeaParseError {
    Empty,
    Base64(String),
    Gzip(String),
    Json(String),
    Schema(&'static str),
}

impl fmt::Display for ChaldeaParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "空的 Chaldea 分享数据"),
            Self::Base64(e) => write!(f, "base64 解码失败: {e}"),
            Self::Gzip(e) => write!(f, "gzip 解压失败: {e}"),
            Self::Json(e) => write!(f, "JSON 解析失败: {e}"),
            Self::Schema(e) => write!(f, "数据结构不符: {e}"),
        }
    }
}

impl std::error::Error for ChaldeaParseError {}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Extract the raw payload from a share URL / `data=` query / bare payload / raw JSON text.
fn extract_payload(input: &str) -> &str {
    let s = input.trim();
    if let Some(pos) = s.find("data=") {
        let rest = &s[pos + 5..];
        let end = rest.find('&').unwrap_or(rest.len());
        return &rest[..end];
    }
    s
}

/// Decode a `G…` / `H4s…` payload (or raw JSON text) into the `BattleShareData` JSON value.
pub fn decode_chaldea_payload(input: &str) -> Result<Value, ChaldeaParseError> {
    let payload = percent_decode(extract_payload(input));
    let payload = payload.trim();
    if payload.is_empty() {
        return Err(ChaldeaParseError::Empty);
    }
    if payload.starts_with('{') {
        return serde_json::from_str(payload).map_err(|e| ChaldeaParseError::Json(e.to_string()));
    }
    let b64 = if let Some(rest) = payload.strip_prefix('G') {
        rest
    } else {
        payload
    };
    let cleaned: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
    let trimmed = cleaned.trim_end_matches('=');
    let engines = [
        base64::engine::general_purpose::URL_SAFE_NO_PAD,
        base64::engine::general_purpose::STANDARD_NO_PAD,
    ];
    let mut last_err = String::new();
    let mut bytes = None;
    for eng in engines {
        match eng.decode(trimmed) {
            Ok(b) => {
                bytes = Some(b);
                break;
            }
            Err(e) => last_err = e.to_string(),
        }
    }
    let bytes = bytes.ok_or(ChaldeaParseError::Base64(last_err))?;
    let mut gz = flate2::read::GzDecoder::new(bytes.as_slice());
    let mut text = String::new();
    gz.read_to_string(&mut text)
        .map_err(|e| ChaldeaParseError::Gzip(e.to_string()))?;
    serde_json::from_str(&text).map_err(|e| ChaldeaParseError::Json(e.to_string()))
}

fn as_i64(v: Option<&Value>) -> Option<i64> {
    v.and_then(Value::as_i64)
}

fn card_color(card_type: &Value) -> Option<u8> {
    match card_type {
        Value::String(s) => match s.to_ascii_lowercase().as_str() {
            "arts" => Some(0),
            "quick" => Some(1),
            "buster" => Some(2),
            _ => None,
        },
        // Atlas CardType ints: 1 = arts, 2 = buster, 3 = quick, 4 = extra.
        Value::Number(n) => match n.as_i64() {
            Some(1) => Some(0),
            Some(3) => Some(1),
            Some(2) => Some(2),
            _ => None,
        },
        _ => None,
    }
}

fn parse_servant(v: &Value, map: &AtlasIdMap, flags: &mut ScriptFlags) -> Option<ExternalServant> {
    let svt_id = as_i64(v.get("svtId"))?;
    if svt_id <= 0 {
        return None;
    }
    let entry = map.servant(svt_id);
    if entry.is_none() {
        flags.unmapped_servants.push(svt_id);
    }
    let lv = as_i64(v.get("lv")).unwrap_or(90).max(1) as u32;
    let skill_lvs = v
        .get("skillLvs")
        .and_then(Value::as_array)
        .map(|a| {
            let mut out = [10u32; 3];
            for (i, x) in a.iter().take(3).enumerate() {
                out[i] = x.as_u64().unwrap_or(10) as u32;
            }
            out
        })
        .unwrap_or([10; 3]);
    let append_np_lv = v
        .get("appendLvs")
        .and_then(Value::as_array)
        .and_then(|a| a.get(1))
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    let append5_lv = v
        .get("appendLvs")
        .and_then(Value::as_array)
        .and_then(|a| a.get(4))
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    let td_id = as_i64(v.get("tdId")).filter(|&id| id > 0).map(|id| id as u32);
    // Costume IDs in Chaldea are large numbers (e.g. 304830); do not clamp them to 255 (>= 3).
    let raw_lc = as_i64(v.get("limitCount")).unwrap_or(4).max(0);
    let limit_count = if raw_lc >= 10 { 0 } else { raw_lc as u8 };

    let ce_id = as_i64(v.get("ceId")).filter(|&id| id > 0);
    let ce_entry = ce_id.and_then(|id| map.ce(id));
    if let (Some(id), None) = (ce_id, ce_entry) {
        flags.unmapped_ces.push(id);
    }
    let ce_lv = as_i64(v.get("ceLv")).unwrap_or(0).max(0) as u32;
    let ce_atk = ce_entry
        .filter(|_| ce_lv > 0)
        .and_then(|e| e.atk_at(ce_lv))
        .unwrap_or(0);
    let atk_fou = as_i64(v.get("atkFou")).unwrap_or(1000) as i32;
    let real_atk = as_i64(v.get("fixedAtk"))
        .map(|a| a as i32)
        .or_else(|| entry.and_then(|e| e.atk_at(lv)).map(|base| base + atk_fou + ce_atk));

    Some(ExternalServant {
        atlas_id: Some(svt_id),
        collection_no: entry.map_or(0, |e| e.no as i32),
        lv,
        limit_count,
        skill_lvs,
        append_np_lv,
        append5_lv,
        td_id,
        td_lv: as_i64(v.get("tdLv")).unwrap_or(1).clamp(1, 5) as u32,
        real_atk,
        ce_collection_no: ce_entry.map(|e| e.no),
        ce_mlb: v.get("ceLimitBreak").and_then(Value::as_bool).unwrap_or(false),
        is_support: v
            .get("supportType")
            .and_then(Value::as_str)
            .is_some_and(|s| s != "none"),
    })
}

/// Parse a decoded `BattleShareData` JSON value into the source-agnostic IR.
pub fn parse_chaldea_value(
    data: &Value,
    map: &AtlasIdMap,
    source: ScriptSource,
) -> Result<ExternalBattleScript, ChaldeaParseError> {
    let mut script = ExternalBattleScript::empty(source);
    let mut flags = ScriptFlags::default();

    if let Some(q) = data.get("quest").filter(|q| q.is_object()) {
        script.quest = Some(QuestRef {
            id: as_i64(q.get("id")).unwrap_or(0) as u32,
            phase: as_i64(q.get("phase")).unwrap_or(1) as u32,
            enemy_hash: q.get("enemyHash").and_then(Value::as_str).unwrap_or("").to_string(),
        });
    }

    let team = data
        .get("team")
        .or_else(|| data.get("formation"))
        .ok_or(ChaldeaParseError::Schema("缺少 team/formation"))?;
    let mut slots: Vec<Option<&Value>> = Vec::with_capacity(6);
    if let Some(svts) = team.get("svts").and_then(Value::as_array) {
        slots.extend(svts.iter().take(6).map(|v| Some(v).filter(|v| v.is_object())));
    } else {
        for key in ["onFieldSvts", "backupSvts"] {
            let arr = team.get(key).and_then(Value::as_array);
            for i in 0..3 {
                slots.push(arr.and_then(|a| a.get(i)).filter(|v| v.is_object()));
            }
        }
    }
    script.party = slots
        .into_iter()
        .map(|v| v.and_then(|v| parse_servant(v, map, &mut flags)))
        .collect();

    if let Some(mc) = team.get("mysticCode").filter(|m| m.is_object()) {
        let id = as_i64(mc.get("mysticCodeId")).unwrap_or(0) as u32;
        let lv = as_i64(mc.get("level")).unwrap_or(10).clamp(1, 10) as u8;
        if id > 0 {
            script.mystic_code = Some((id, lv));
            if find_mystic_code(id).is_none() {
                flags.unknown_mystic_code = Some(id);
            }
        }
    }

    let disable_event = data
        .get("disableEvent")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let has_event_dmg_ce = !disable_event
        && script.party.iter().flatten().any(|es| {
            es.ce_collection_no.is_some_and(|no| {
                CE_PROFILES
                    .iter()
                    .find(|p| p.collection_no == no)
                    .is_some_and(|p| p.base.event_bonus || p.mlb.event_bonus)
            })
        });
    let options = data.get("options");
    flags.event_bonus = has_event_dmg_ce
        || options
            .and_then(|o| o.get("pointBuffs"))
            .is_some_and(|p| match p {
                Value::Object(m) => !m.is_empty(),
                Value::Array(a) => !a.is_empty(),
                Value::Null => false,
                _ => true,
            });
    flags.crit_team = data.get("isCritTeam").and_then(Value::as_bool).unwrap_or(false);

    let mut replace_queue: Vec<(u8, u8)> = data
        .get("delegate")
        .and_then(|d| d.get("replaceMemberIndexes"))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|p| {
                    let p = p.as_array()?;
                    let f = p.first()?.as_u64()? as u8;
                    let b = p.get(1)?.as_u64()? as u8;
                    Some((f.min(2), if b >= 3 { b - 3 } else { b }))
                })
                .collect()
        })
        .unwrap_or_default();
    replace_queue.reverse();

    let actions = data
        .get("actions")
        .and_then(Value::as_array)
        .ok_or(ChaldeaParseError::Schema("缺少 actions"))?;
    let mut cur = ExternalTurn::default();
    for a in actions {
        let kind = a.get("type").and_then(Value::as_str).unwrap_or("base");
        let opts = a.get("options");
        let player_target = opts
            .and_then(|o| o.get("playerTarget"))
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(2) as u8;
        let enemy_target = opts
            .and_then(|o| o.get("enemyTarget"))
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(2) as u8;
        match kind {
            "skill" => {
                let skill = as_i64(a.get("skill")).unwrap_or(0).clamp(0, 2) as u8;
                match a.get("svt").and_then(Value::as_u64) {
                    Some(slot) => {
                        let act = ExternalAction::ServantSkill {
                            slot: slot.min(2) as u8,
                            skill,
                            targets: vec![player_target],
                        };
                        // Chaldea recorder occasionally logs a back-to-back duplicate click of the
                        // exact same servant skill in the same turn (no-op in Laplace).
                        if cur.actions.last() != Some(&act) {
                            cur.actions.push(act);
                        }
                    }
                    None => {
                        let is_oc = script
                            .mystic_code
                            .and_then(|(id, lv)| master_skill_effect(id, lv, skill as usize))
                            .is_some_and(|e| e.is_order_change);
                        if is_oc {
                            if let Some((front, back)) = replace_queue.pop() {
                                cur.actions.push(ExternalAction::OrderChange { skill, front, back });
                                continue;
                            }
                        }
                        cur.actions.push(ExternalAction::MasterSkill {
                            skill,
                            target: Some(player_target),
                        });
                    }
                }
            }
            "attack" => {
                let picks: Vec<CardPick> = a
                    .get("attacks")
                    .and_then(Value::as_array)
                    .map(|atks| {
                        atks.iter()
                            .filter_map(|c| {
                                let slot = c.get("svt")?.as_u64()?.min(2) as u8;
                                let is_td = c.get("isTD").and_then(Value::as_bool).unwrap_or(false);
                                let critical =
                                    c.get("critical").and_then(Value::as_bool).unwrap_or(false);
                                let kind = if is_td {
                                    CardPickKind::Np
                                } else {
                                    // Extra attacks are implied by Brave Chains in the simulator.
                                    let deck_idx = c
                                        .get("card")
                                        .and_then(Value::as_i64)
                                        .filter(|&i| (0..5).contains(&i))
                                        .map(|i| i as u8);
                                    let color = match c.get("cardType").and_then(card_color) {
                                        Some(col) => col,
                                        None => {
                                            // Legacy/placeholder `"none"` card in Laplace: infer from servant deck.
                                            let is_none = c
                                                .get("cardType")
                                                .and_then(Value::as_str)
                                                .is_some_and(|s| s.eq_ignore_ascii_case("none"));
                                            if !is_none {
                                                return None;
                                            }
                                            script
                                                .party
                                                .get(slot as usize)
                                                .and_then(Option::as_ref)
                                                .and_then(|es| find_exact_profile(es.collection_no))
                                                .map(|p| p.deck_cards[deck_idx.unwrap_or(0) as usize])
                                                .unwrap_or(0)
                                        }
                                    };
                                    CardPickKind::Face { deck_idx, color }
                                };
                                Some(CardPick { slot, kind, critical })
                            })
                            .take(3)
                            .collect()
                    })
                    .unwrap_or_default();
                if picks.iter().any(|c| c.critical) {
                    flags.crit_team = true;
                }
                cur.enemy_target = Some(enemy_target);
                cur.cards = Some(picks);
                script.turns.push(std::mem::take(&mut cur));
            }
            _ => {}
        }
    }
    flags.unmapped_servants.sort_unstable();
    flags.unmapped_servants.dedup();
    flags.unmapped_ces.sort_unstable();
    flags.unmapped_ces.dedup();
    script.flags = flags;
    Ok(script)
}

/// One-shot: share URL / payload / raw JSON → IR.
pub fn parse_chaldea_share(
    input: &str,
    map: &AtlasIdMap,
    source: ScriptSource,
) -> Result<ExternalBattleScript, ChaldeaParseError> {
    let v = decode_chaldea_payload(input)?;
    parse_chaldea_value(&v, map, source)
}
