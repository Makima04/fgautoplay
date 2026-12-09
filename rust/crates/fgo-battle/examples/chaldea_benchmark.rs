//! Full Chaldea Laplace replay benchmark (`cargo run --release -p fgo-battle --example chaldea_benchmark`).
//!
//! Streams `tools/.cache/chaldea_teams/teams.jsonl`, replays every CN-mapped non-event-bonus
//! team inside `BattleSimEnv`, writes `artifacts/reports/chaldea_replay_report.md`, and
//! exports 20 diverse cleared teams to `data/quests/external/chaldea_golden_20.json` for
//! the `chaldea_replay_golden_subset` regression gate.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::time::Instant;

use fgo_battle::external::{
    AtlasIdMap, ExternalQuestBank, FailureKind, ReplayOptions, ScriptSource, parse_chaldea_share,
    replay_script,
};
use fgo_battle::skill_effects::find_exact_profile;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Serialize, Deserialize)]
struct GoldenEntry {
    team_id: u64,
    quest_id: u32,
    phase: u32,
    turns: u32,
    payload: String,
}

fn project_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let t0 = Instant::now();
    let root = project_root();
    let map = AtlasIdMap::load_from_project(&root)?;
    let quests = ExternalQuestBank::load_from_project(&root)?;
    let teams_path = root.join("tools/.cache/chaldea_teams/teams.jsonl");
    let file = File::open(&teams_path)?;
    let reader = BufReader::new(file);

    let mut total_lines = 0usize;
    let mut parse_errors = 0usize;
    let mut unmapped_servants = 0usize;
    let mut unmapped_ces = 0usize;
    let mut event_bonus_total = 0usize;
    let mut event_bonus_cleared = 0usize;
    let mut missing_quest = 0usize;

    let mut eligible = 0usize;
    let mut cleared = 0usize;
    let mut free_eligible = 0usize;
    let mut free_cleared = 0usize;
    let mut event_q_eligible = 0usize;
    let mut event_q_cleared = 0usize;
    let mut cleared_crit = 0usize;
    let mut eligible_crit = 0usize;
    let mut dmg_shortfall_servants: HashMap<i32, usize> = HashMap::new();
    let mut bucket_counts: HashMap<&'static str, usize> = HashMap::new();
    let mut no_effect_skills: HashMap<(i32, u8), usize> = HashMap::new();
    let mut np_not_ready_servants: HashMap<i32, usize> = HashMap::new();
    let mut shortfall_ratios: Vec<f64> = Vec::new();
    let mut unmapped_svt_freq: HashMap<i64, usize> = HashMap::new();

    let mut golden: Vec<GoldenEntry> = Vec::new();
    let mut golden_quests: HashSet<(u32, u32)> = HashSet::new();

    let debug_mode = std::env::args().any(|a| a == "--debug");
    let debug_svt: Option<i32> = std::env::args()
        .skip_while(|a| a != "--debug-svt")
        .nth(1)
        .and_then(|s| s.parse().ok());
    let mut dbg_dmg = 0usize;
    let mut dbg_np = 0usize;
    let mut dbg_cd = 0usize;
    let mut dbg_svt_cnt = 0usize;

    let opts = ReplayOptions::default();

    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        total_lines += 1;
        let row: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => {
                parse_errors += 1;
                continue;
            }
        };
        let team_id = row.get("id").and_then(Value::as_u64).unwrap_or(0);
        let up = row.get("up").and_then(Value::as_i64).unwrap_or(0) as i32;
        let down = row.get("down").and_then(Value::as_i64).unwrap_or(0) as i32;
        let Some(payload) = row.get("data").and_then(Value::as_str) else {
            parse_errors += 1;
            continue;
        };

        let script = match parse_chaldea_share(
            payload,
            &map,
            ScriptSource::Chaldea { team_id, up, down },
        ) {
            Ok(s) => s,
            Err(_) => {
                parse_errors += 1;
                continue;
            }
        };

        if !script.flags.unmapped_servants.is_empty() {
            unmapped_servants += 1;
            for &id in &script.flags.unmapped_servants {
                *unmapped_svt_freq.entry(id).or_default() += 1;
            }
            continue;
        }
        if !script.flags.unmapped_ces.is_empty() {
            unmapped_ces += 1;
            continue;
        }

        let Some(qref) = script.quest.as_ref() else {
            missing_quest += 1;
            continue;
        };
        let Some(quest) = quests.get(qref) else {
            missing_quest += 1;
            continue;
        };
        if quest.waves.is_empty() {
            missing_quest += 1;
            continue;
        }

        let outcome = replay_script(&script, Some(quest), opts);

        if script.flags.event_bonus {
            event_bonus_total += 1;
            if outcome.cleared {
                event_bonus_cleared += 1;
            }
            continue;
        }

        eligible += 1;
        let is_free_quest = qref.id < 94_000_000;
        if is_free_quest {
            free_eligible += 1;
        } else {
            event_q_eligible += 1;
        }
        if script.flags.crit_team {
            eligible_crit += 1;
        }
        if outcome.cleared {
            cleared += 1;
            if is_free_quest {
                free_cleared += 1;
            } else {
                event_q_cleared += 1;
            }
            if script.flags.crit_team {
                cleared_crit += 1;
            }
            // Pick 20 diverse cleared teams (distinct quests, 2..=6 turns preferred, no issues).
            if golden.len() < 20
                && outcome.issues.is_empty()
                && outcome.turns >= 2
                && golden_quests.insert((qref.id, qref.phase))
            {
                golden.push(GoldenEntry {
                    team_id,
                    quest_id: qref.id,
                    phase: qref.phase,
                    turns: outcome.turns,
                    payload: payload.to_string(),
                });
            }
        } else if let Some(primary) = &outcome.primary {
            *bucket_counts.entry(primary.bucket()).or_default() += 1;
            if debug_mode || debug_svt.is_some() {
                let show = if let Some(target_svt) = debug_svt {
                    matches!(primary, FailureKind::NpNotReady { servant, .. } if *servant == target_svt)
                        && dbg_svt_cnt < 4
                        && {
                            dbg_svt_cnt += 1;
                            true
                        }
                } else {
                    match primary {
                        FailureKind::DamageShortfall { .. } if dbg_dmg < 6 => {
                            dbg_dmg += 1;
                            true
                        }
                        FailureKind::NpNotReady { .. } if dbg_np < 6 => {
                            dbg_np += 1;
                            true
                        }
                        FailureKind::SkillOnCooldown { .. } if dbg_cd < 4 => {
                            dbg_cd += 1;
                            true
                        }
                        _ => false,
                    }
                };
                if show || (debug_mode && team_id == 11203) {
                    let party_ids: Vec<i32> = script
                        .party
                        .iter()
                        .map(|o| o.as_ref().map_or(0, |s| s.collection_no))
                        .collect();
                    println!(
                        "[DBG] team={} quest={}/{} ({}) party={:?} mc={:?} primary={:?}",
                        team_id, qref.id, qref.phase, quest.name, party_ids, script.mystic_code, primary
                    );
                    for tr in &outcome.traces {
                        println!(
                            "   T{} W{}: hp {}->{} nps={:?} np_before={:?} np_after={:?}",
                            tr.turn, tr.wave, tr.enemy_hp_before, tr.enemy_hp_after, tr.nps_requested, tr.np_before_cards, tr.np_after
                        );
                    }
                }
            }
            match primary {
                FailureKind::SkillNoEffectData { servant, skill, .. } => {
                    *no_effect_skills.entry((*servant, *skill)).or_default() += 1;
                }
                FailureKind::NpNotReady { servant, .. } => {
                    *np_not_ready_servants.entry(*servant).or_default() += 1;
                }
                FailureKind::DamageShortfall { remaining_hp_ratio, .. } => {
                    shortfall_ratios.push(*remaining_hp_ratio);
                    if is_free_quest {
                        for slot in 0..3 {
                            if let Some(es) = script.party.get(slot).and_then(Option::as_ref) {
                                *dmg_shortfall_servants.entry(es.collection_no).or_default() += 1;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let elapsed = t0.elapsed().as_secs_f64();
    let clear_rate = if eligible > 0 {
        100.0 * cleared as f64 / eligible as f64
    } else {
        0.0
    };
    let eb_rate = if event_bonus_total > 0 {
        100.0 * event_bonus_cleared as f64 / event_bonus_total as f64
    } else {
        0.0
    };
    let non_crit_eligible = eligible.saturating_sub(eligible_crit);
    let non_crit_cleared = cleared.saturating_sub(cleared_crit);
    let non_crit_rate = if non_crit_eligible > 0 {
        100.0 * non_crit_cleared as f64 / non_crit_eligible as f64
    } else {
        0.0
    };
    let crit_rate = if eligible_crit > 0 {
        100.0 * cleared_crit as f64 / eligible_crit as f64
    } else {
        0.0
    };

    let mut buckets: Vec<(&'static str, usize)> = bucket_counts.into_iter().collect();
    buckets.sort_by(|a, b| b.1.cmp(&a.1));

    let mut top_np_gaps: Vec<(i32, usize)> = np_not_ready_servants.into_iter().collect();
    top_np_gaps.sort_by(|a, b| b.1.cmp(&a.1));

    let mut top_no_eff: Vec<((i32, u8), usize)> = no_effect_skills.into_iter().collect();
    top_no_eff.sort_by(|a, b| b.1.cmp(&a.1));

    shortfall_ratios.sort_by(|a, b| a.total_cmp(b));
    let median_shortfall = shortfall_ratios
        .get(shortfall_ratios.len() / 2)
        .copied()
        .unwrap_or(0.0);
    let p90_shortfall = shortfall_ratios
        .get(shortfall_ratios.len() * 9 / 10)
        .copied()
        .unwrap_or(0.0);

    let mut md = String::new();
    md.push_str("# Chaldea Laplace 模拟器回放基准报告\n\n");
    md.push_str(&format!(
        "- 数据源：`tools/.cache/chaldea_teams/teams.jsonl`（共 **{}** 份队伍）\n",
        total_lines
    ));
    md.push_str(&format!("- 敌人库：`data/quests/external/chaldea_quests.json`（{} 份关卡）\n", quests.len()));
    md.push_str(&format!("- 回放模式：`DamageRollMode::MinRoll`（固定 0.9 乱数），耗时 **{:.2}s**\n\n", elapsed));

    md.push_str("## 1. 总体统计\n\n");
    md.push_str("| 类别 | 数量 | 说明 |\n| --- | ---: | --- |\n");
    md.push_str(&format!("| 总记录 | {} | Chaldea 公开库全量 |\n", total_lines));
    md.push_str(&format!("| 解析失败 | {} | payload 损坏或缺少字段 |\n", parse_errors));
    md.push_str(&format!("| 含未映射从者 | {} | 国服库尚未实装（多为 JP 新从者） |\n", unmapped_servants));
    md.push_str(&format!("| 含未映射礼装 | {} | 国服礼装表未覆盖 |\n", unmapped_ces));
    md.push_str(&format!("| 缺少敌人数据 | {} | Atlas 未查到对应 quest/phase |\n", missing_quest));
    md.push_str(&format!(
        "| 活动加成队伍（单列） | {} | 通关 {} ({:.1}%) — 未建模活动点数/倍卡加成 |\n",
        event_bonus_total, event_bonus_cleared, eb_rate
    ));
    let free_rate = if free_eligible > 0 {
        100.0 * free_cleared as f64 / free_eligible as f64
    } else {
        0.0
    };
    let event_q_rate = if event_q_eligible > 0 {
        100.0 * event_q_cleared as f64 / event_q_eligible as f64
    } else {
        0.0
    };
    md.push_str(&format!(
        "| **可回放基准集（无活动礼装加成）** | **{}** | **通关 {}（基线通关率 {:.2}%）** |\n",
        eligible, cleared, clear_rate
    ));
    md.push_str(&format!(
        "| ├─ 纯宝具/非暴击队 | {} | 通关 {} ({:.2}%) |\n",
        non_crit_eligible, non_crit_cleared, non_crit_rate
    ));
    md.push_str(&format!(
        "| ├─ 含暴击出卡队 | {} | 通关 {} ({:.2}%) |\n",
        eligible_crit, cleared_crit, crit_rate
    ));
    md.push_str(&format!(
        "| ├─ Free Quest（`< 94M`，零活动倍卡从者） | {} | 通关 {} ({:.2}%) |\n",
        free_eligible, free_cleared, free_rate
    ));
    md.push_str(&format!(
        "| └─ 活动关卡（`>= 94M`，含部分未建模活动倍卡从者） | {} | 通关 {} ({:.2}%) |\n\n",
        event_q_eligible, event_q_cleared, event_q_rate
    ));

    md.push_str("## 2. 失败原因分布（Primary Failure Bucket）\n\n");
    md.push_str("| 失败类型 | 数量 | 占失败比 |\n| --- | ---: | ---: |\n");
    let total_failed = eligible.saturating_sub(cleared).max(1);
    for (bucket, cnt) in &buckets {
        md.push_str(&format!(
            "| `{}` | {} | {:.1}% |\n",
            bucket,
            cnt,
            100.0 * *cnt as f64 / total_failed as f64
        ));
    }
    if !shortfall_ratios.is_empty() {
        md.push_str(&format!(
            "\n- `damage_shortfall` 剩余血量占比：中位数 **{:.1}%**，P90 **{:.1}%**（共 {} 份）\n",
            median_shortfall * 100.0,
            p90_shortfall * 100.0,
            shortfall_ratios.len()
        ));
    }

    md.push_str("\n## 3. Top-15 `np_not_ready` 从者（NP 经济缺口）\n\n");
    md.push_str("| CollectionNo | 从者 | 次数 |\n| ---: | --- | ---: |\n");
    for &(sid, cnt) in top_np_gaps.iter().take(15) {
        let name = find_exact_profile(sid).map(|p| p.name).unwrap_or("Unknown");
        md.push_str(&format!("| {} | {} | {} |\n", sid, name, cnt));
    }

    md.push_str("\n## 4. Top-15 `skill_no_effect_data` 技能\n\n");
    md.push_str("| CollectionNo | 从者 | 技能位 | 次数 |\n| ---: | --- | ---: | ---: |\n");
    for &((sid, sk), cnt) in top_no_eff.iter().take(15) {
        let name = find_exact_profile(sid).map(|p| p.name).unwrap_or("Unknown");
        md.push_str(&format!("| {} | {} | S{} | {} |\n", sid, name, sk + 1, cnt));
    }

    md.push_str("\n## 5. Golden 回归子集\n\n");
    md.push_str(&format!(
        "已从首次零告警通关的队伍中选取 **{}** 份跨关卡样本写入 `data/quests/external/chaldea_golden_20.json`，供 `chaldea_replay_golden_subset` 回归门禁持续校验。\n",
        golden.len()
    ));

    let report_path = root.join("artifacts/reports/chaldea_replay_report.md");
    if let Some(p) = report_path.parent() {
        fs::create_dir_all(p)?;
    }
    fs::write(&report_path, &md)?;

    let golden_path = root.join("data/quests/external/chaldea_golden_20.json");
    fs::write(&golden_path, serde_json::to_string_pretty(&golden)?)?;

    println!("Wrote {} and {} ({} golden teams)", report_path.display(), golden_path.display(), golden.len());
    println!(
        "Eligible: {}, Cleared: {} ({:.2}%) in {:.2}s | FreeQuests(<94M): {}/{} ({:.2}%) | EventQuests(>=94M): {}/{} ({:.2}%)",
        eligible,
        cleared,
        clear_rate,
        elapsed,
        free_cleared,
        free_eligible,
        100.0 * free_cleared as f64 / free_eligible.max(1) as f64,
        event_q_cleared,
        event_q_eligible,
        100.0 * event_q_cleared as f64 / event_q_eligible.max(1) as f64,
    );
    let mut top_free_dmg: Vec<(i32, usize)> = dmg_shortfall_servants.into_iter().collect();
    top_free_dmg.sort_by(|a, b| b.1.cmp(&a.1));
    println!("Top free-quest damage_shortfall servants:");
    for (sid, cnt) in top_free_dmg.iter().take(12) {
        let name = find_exact_profile(*sid).map(|p| p.name).unwrap_or("?");
        println!("  #{:3} {:20} {:5}", sid, name, cnt);
    }
    for (b, c) in &buckets {
        println!("  {:26} {:6}", b, c);
    }
    Ok(())
}
