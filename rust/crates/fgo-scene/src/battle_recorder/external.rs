//! Bridge between `fgo_battle::external::ExternalBattleScript` (Chaldea / FGA) and
//! `battle_recorder::RecordedBattleSession` (`artifacts/recordings/<id>_external/`).

use std::fs;
use std::path::{Path, PathBuf};

use fgo_battle::external::{
    AtlasIdMap, CardPickKind, ExternalAction, ExternalBattleScript, ExternalQuestBank,
    ExternalQuestWaves, ExternalTurn, ReplayOptions, ReplayOutcome, ScriptSource, parse_chaldea_share,
    parse_fga, replay_script, to_fga_string,
};
use fgo_battle::skill_effects::find_exact_profile;

use super::analyze::render_markdown_report;
use super::types::{
    RECORDING_FORMAT_VERSION, RawRecordingManifest, RecordedBattleSession, RecordedEnemyState,
    RecordedHand, RecordedServantState, RecordedTurn, RecordedTurnOutcome, RecordedTurnState,
    SemanticAction, SessionSource, format_cst_compact, now_unix_secs, recordings_root,
    save_recorded_session,
};

/// Convert a recorded battle session (local or external) into `ExternalBattleScript` IR.
pub fn session_to_external_script(session: &RecordedBattleSession) -> ExternalBattleScript {
    let mut script = ExternalBattleScript::empty(ScriptSource::Local {
        session_id: session.manifest.session_id.clone(),
    });
    if let (Some(id), Some(lv)) = (
        session.manifest.mystic_code_id,
        session.manifest.mystic_code_lv,
    ) {
        script.mystic_code = Some((id, lv));
    }

    for turn in &session.turns {
        let mut ext = ExternalTurn {
            wave: Some(turn.wave.saturating_sub(1).max(0) as u8),
            ..Default::default()
        };
        for act in &turn.actions {
            match act {
                SemanticAction::ServantSkill {
                    servant,
                    skill,
                    target,
                    cancelled,
                    ..
                } if !cancelled => {
                    let targets = target
                        .map(|t| vec![t.saturating_sub(1).min(2) as u8])
                        .unwrap_or_default();
                    ext.actions.push(ExternalAction::ServantSkill {
                        slot: (*servant).min(2) as u8,
                        skill: (*skill).min(2) as u8,
                        targets,
                    });
                }
                SemanticAction::MasterSkill {
                    skill,
                    target,
                    order_change,
                    cancelled,
                } if !cancelled => {
                    if let Some((front, back)) = order_change {
                        ext.actions.push(ExternalAction::OrderChange {
                            skill: (*skill).min(2) as u8,
                            front: (*front).min(2) as u8,
                            back: (*back).min(2) as u8,
                        });
                    } else {
                        ext.actions.push(ExternalAction::MasterSkill {
                            skill: (*skill).min(2) as u8,
                            target: target.map(|t| t.saturating_sub(1).min(2) as u8),
                        });
                    }
                }
                SemanticAction::SelectEnemyTarget { enemy } => {
                    let e = (*enemy).min(2) as u8;
                    ext.enemy_target = Some(e);
                    ext.actions.push(ExternalAction::TargetEnemy { enemy: e });
                }
                SemanticAction::SelectCards { cards } => {
                    let mut nps = Vec::new();
                    let mut before_np = 0u8;
                    let mut seen_np = false;
                    for &c in cards {
                        match c {
                            '6'..='8' => {
                                seen_np = true;
                                nps.push(c as u8 - b'6');
                            }
                            '1'..='5' if !seen_np => {
                                before_np = before_np.saturating_add(1);
                            }
                            _ => {}
                        }
                    }
                    ext.np_order = nps;
                    ext.cards_before_np = if ext.np_order.is_empty() { 0 } else { before_np };
                }
                _ => {}
            }
        }
        script.turns.push(ext);
    }
    script
}

/// Export any `RecordedBattleSession` into a standard FGA AutoSkill command string.
pub fn export_session_to_fga(session: &RecordedBattleSession) -> String {
    let script = session_to_external_script(session);
    to_fga_string(&script, None)
}

fn looks_like_chaldea(input: &str) -> bool {
    let s = input.trim();
    s.contains("chaldea.center")
        || s.contains("data=")
        || s.starts_with('{')
        || s.starts_with("H4s")
        || (s.starts_with('G') && s.len() > 32)
}

/// Convert an `ExternalBattleScript` (with optional quest & replay trace) into a
/// `RecordedBattleSession` ready for `session.json` + `report.md` + GUI replay tab.
pub fn script_to_recorded_session(
    script: &ExternalBattleScript,
    quest: Option<&ExternalQuestWaves>,
    replay: Option<&ReplayOutcome>,
    session_id: String,
    quest_hint: String,
) -> RecordedBattleSession {
    let now = now_unix_secs();
    let source = match &script.source {
        ScriptSource::Chaldea { team_id, .. } => SessionSource::Chaldea {
            team_id: *team_id,
            quest_id: script.quest.as_ref().map(|q| q.id),
            phase: script.quest.as_ref().map(|q| q.phase),
        },
        ScriptSource::Fga { raw } => SessionSource::Fga { raw: raw.clone() },
        ScriptSource::Video { path } => SessionSource::Video { path: path.clone() },
        ScriptSource::Local { .. } => SessionSource::Local,
    };

    let default_hint = if !quest_hint.trim().is_empty() {
        quest_hint
    } else if let Some(q) = quest {
        if !q.name.is_empty() {
            format!("{} ({}/{})", q.name, q.quest_id, q.phase)
        } else {
            format!("Quest {}/{}", q.quest_id, q.phase)
        }
    } else if let Some(qref) = &script.quest {
        format!("Quest {}/{}", qref.id, qref.phase)
    } else {
        match &source {
            SessionSource::Fga { .. } => "FGA 外部剧本".to_string(),
            SessionSource::Chaldea { .. } => "Chaldea 外部队伍".to_string(),
            _ => "外部方案".to_string(),
        }
    };

    let manifest = RawRecordingManifest {
        version: RECORDING_FORMAT_VERSION,
        session_id,
        started_unix: now,
        finished_unix: Some(now),
        account: source
            .badge_label()
            .unwrap_or("local")
            .to_string(),
        quest_hint: default_hint,
        mystic_code_id: script.mystic_code.map(|(id, _)| id),
        mystic_code_lv: script.mystic_code.map(|(_, lv)| lv),
        ..Default::default()
    };

    let front = script.frontline();
    let base_servants: [RecordedServantState; 3] = std::array::from_fn(|slot| {
        let mut st = RecordedServantState {
            slot,
            ..Default::default()
        };
        if let Some(es) = front[slot] {
            st.servant_id = es.collection_no;
            st.name = find_exact_profile(es.collection_no)
                .map(|p| p.name.to_string())
                .unwrap_or_else(|| format!("#{}", es.collection_no));
            st.skill_ready = [true; 3];
        }
        st
    });

    let wave_total = quest
        .map(|q| q.waves.len() as i32)
        .or_else(|| script.wave_count_hint().map(|n| n as i32))
        .unwrap_or(1)
        .max(1);

    let mut turns = Vec::with_capacity(script.turns.len());
    for (idx, t) in script.turns.iter().enumerate() {
        let trace = replay.and_then(|r| r.traces.get(idx));
        let wave_zero = trace
            .map(|tr| tr.wave)
            .or(t.wave)
            .unwrap_or(0);
        let wave = wave_zero as i32 + 1;

        let mut servants = base_servants.clone();
        if let Some(tr) = trace {
            for i in 0..3 {
                servants[i].np = tr.np_before_cards[i];
                servants[i].np_ready = tr.np_before_cards[i] >= 100;
            }
        }

        let mut enemies: [RecordedEnemyState; 3] = std::array::from_fn(|slot| RecordedEnemyState {
            slot,
            ..Default::default()
        });
        if let Some(w) = quest.and_then(|q| q.waves.get(wave_zero as usize)) {
            for (slot, e) in w.enemies.iter().take(3).enumerate() {
                enemies[slot].hp = e.bar_hps.first().copied().unwrap_or(0);
                enemies[slot].np_max = e.charge_turn.max(3);
                enemies[slot].class_id = Some(e.class_id);
                enemies[slot].attribute = e.attribute;
                enemies[slot].traits = e.traits;
                if e.bar_hps.len() > 1 {
                    enemies[slot].break_bars = (e.bar_hps.len() - 1) as u8;
                    enemies[slot].bar_hps = e.bar_hps[1..].to_vec();
                }
            }
        }

        let mut actions = Vec::new();
        for a in &t.actions {
            match a {
                ExternalAction::ServantSkill {
                    slot,
                    skill,
                    targets,
                } => {
                    let target = targets
                        .first()
                        .copied()
                        .filter(|&x| x < 3)
                        .map(|x| x as usize + 1);
                    actions.push(SemanticAction::ServantSkill {
                        servant: *slot as usize,
                        skill: *skill as usize,
                        target,
                        cooldown_ocr: None,
                        cancelled: false,
                    });
                }
                ExternalAction::MasterSkill { skill, target } => {
                    actions.push(SemanticAction::MasterSkill {
                        skill: *skill as usize,
                        target: target.filter(|&x| x < 3).map(|x| x as usize + 1),
                        order_change: None,
                        cancelled: false,
                    });
                }
                ExternalAction::OrderChange { skill, front, back } => {
                    actions.push(SemanticAction::MasterSkill {
                        skill: *skill as usize,
                        target: None,
                        order_change: Some((*front as usize, *back as usize)),
                        cancelled: false,
                    });
                }
                ExternalAction::TargetEnemy { enemy } => {
                    actions.push(SemanticAction::SelectEnemyTarget {
                        enemy: *enemy as usize,
                    });
                }
                ExternalAction::CommandSpellNp { .. } => {}
            }
        }

        let mut hand = RecordedHand::default();
        let mut selected_keys = Vec::new();
        if let Some(picks) = &t.cards {
            let mut face_pos = 0usize;
            for p in picks {
                match p.kind {
                    CardPickKind::Np => {
                        let slot = p.slot.min(2) as usize;
                        hand.np_ready[slot] = true;
                        selected_keys.push((b'6' + slot as u8) as char);
                    }
                    CardPickKind::Face { color, .. } if face_pos < 5 => {
                        hand.groups[face_pos] = p.slot.min(2) as usize;
                        hand.colors[face_pos] = color.min(2) as i32;
                        hand.crits[face_pos] = if p.critical { 10 } else { 0 };
                        selected_keys.push((b'1' + face_pos as u8) as char);
                        face_pos += 1;
                    }
                    CardPickKind::Face { .. } => {}
                }
            }
        } else if !t.np_order.is_empty() {
            for &slot in &t.np_order {
                let s = slot.min(2) as usize;
                hand.np_ready[s] = true;
                selected_keys.push((b'6' + s as u8) as char);
            }
        }

        actions.push(SemanticAction::Attack);
        if !selected_keys.is_empty() {
            actions.push(SemanticAction::SelectCards {
                cards: selected_keys,
            });
        }

        let outcome = trace.map(|tr| RecordedTurnOutcome {
            next_wave: replay
                .and_then(|r| r.traces.get(idx + 1))
                .map(|nxt| nxt.wave as i32 + 1),
            wave_cleared: tr.enemy_hp_after == 0,
            total_observed_damage: Some((tr.enemy_hp_before - tr.enemy_hp_after).max(0) as i32),
            servant_np_after: [Some(tr.np_after[0]), Some(tr.np_after[1]), Some(tr.np_after[2])],
            ..Default::default()
        });

        turns.push(RecordedTurn {
            turn_index: idx as u32 + 1,
            game_turn: Some(idx as u32 + 1),
            wave,
            state_before: RecordedTurnState {
                wave,
                wave_total,
                servants,
                enemies,
                hand: Some(hand),
                ..Default::default()
            },
            actions,
            raw_tap_seqs: Vec::new(),
            outcome,
            shadow_ai: None,
        });
    }

    RecordedBattleSession {
        source,
        manifest,
        total_turns: turns.len() as u32,
        turns,
        cleared: replay.map(|r| r.cleared),
        generated_at_unix: now,
    }
}

/// Auto-detect Chaldea share URL/payload or FGA AutoSkill string, convert into a
/// `RecordedBattleSession`, optionally replay in `BattleSimEnv`, and persist
/// `session.json` + `report.md` under `artifacts/recordings/<id>_external/`.
pub fn import_external_strategy(
    project_root: &Path,
    input: &str,
    quest_hint: Option<&str>,
) -> Result<(PathBuf, RecordedBattleSession, String), String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("请输入 Chaldea 分享链接 / data 串或 FGA 剧本字符串".to_string());
    }

    let (script, quest_owned, replay, tag) = if looks_like_chaldea(trimmed) {
        let map = AtlasIdMap::load_from_project(project_root)
            .map_err(|e| format!("加载 Atlas ID 映射失败: {e}"))?;
        let script = parse_chaldea_share(
            trimmed,
            &map,
            ScriptSource::Chaldea {
                team_id: 0,
                up: 0,
                down: 0,
            },
        )
        .map_err(|e| format!("Chaldea 解析失败: {e}"))?;
        let quest_owned = script.quest.as_ref().and_then(|qref| {
            ExternalQuestBank::load_from_project(project_root)
                .ok()
                .and_then(|bank| bank.get(qref).cloned())
        });
        let replay = quest_owned
            .as_ref()
            .map(|q| replay_script(&script, Some(q), ReplayOptions::default()));
        (script, quest_owned, replay, "chaldea")
    } else {
        let script = parse_fga(trimmed).map_err(|e| format!("FGA 解析失败: {e}"))?;
        (script, None, None, "fga")
    };

    let stamp = format_cst_compact(now_unix_secs());
    let base_dir = recordings_root(project_root);
    let mut session_id = format!("{stamp}_external_{tag}");
    let mut dir = base_dir.join(&session_id);
    let mut suffix = 2u32;
    while dir.exists() {
        session_id = format!("{stamp}_external_{tag}_{suffix}");
        dir = base_dir.join(&session_id);
        suffix += 1;
    }

    let session = script_to_recorded_session(
        &script,
        quest_owned.as_ref(),
        replay.as_ref(),
        session_id,
        quest_hint.unwrap_or("").to_string(),
    );

    let mut report = render_markdown_report(&session);
    if let Some(r) = &replay {
        report.push_str("\n## 外部方案模拟器回放摘要\n\n");
        report.push_str(&format!(
            "- 模拟结果：**{}**（{} 回合，原剧本 {} 回合）\n",
            if r.cleared { "通关" } else { "未通关" },
            r.turns,
            r.script_turns
        ));
        if let Some(primary) = &r.primary {
            report.push_str(&format!("- 首个分歧：`{}` ({:?})\n", primary.bucket(), primary));
        }
        let fga = to_fga_string(&script, Some(&r.wave_of_turn));
        if !fga.is_empty() {
            report.push_str(&format!("- 等价 FGA 剧本：`{fga}`\n"));
        }
    } else {
        let fga = export_session_to_fga(&session);
        if !fga.is_empty() {
            report.push_str(&format!("\n## FGA 剧本串\n\n`{fga}`\n"));
        }
    }

    save_recorded_session(&dir, &session).map_err(|e| format!("保存 session.json 失败: {e}"))?;
    fs::write(dir.join("report.md"), &report).map_err(|e| format!("保存 report.md 失败: {e}"))?;
    Ok((dir, session, report))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle_recorder::load_recorded_session;

    fn project_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
            .expect("workspace root")
            .to_path_buf()
    }

    #[test]
    fn fga_roundtrip_via_recorded_session() {
        let script = parse_fga("a1d24,#,x115,#,j16").expect("parse FGA");
        let session = script_to_recorded_session(
            &script,
            None,
            None,
            "test_fga".into(),
            "Test FGA".into(),
        );
        assert_eq!(session.source.badge_label(), Some("外部 · FGA"));
        assert_eq!(session.turns.len(), 3);
        let exported = export_session_to_fga(&session);
        let reparsed = parse_fga(&exported).expect("reparse exported FGA");
        assert_eq!(reparsed.turns.len(), 3);
        assert_eq!(reparsed.turns[0].np_order, vec![0]);
        assert_eq!(reparsed.turns[1].np_order, vec![1]);
        assert_eq!(reparsed.turns[2].np_order, vec![2]);
    }

    #[test]
    fn export_real_lb1_recording_to_valid_fga() {
        let dir = project_root().join("artifacts/recordings/20261206_161817_manual");
        if !dir.join("session.json").exists() {
            return;
        }
        let session = load_recorded_session(&dir).expect("load real LB1 session");
        assert_eq!(session.source, SessionSource::Local);
        let fga = export_session_to_fga(&session);
        assert!(!fga.is_empty(), "exported FGA should not be empty");
        let reparsed = parse_fga(&fga)
            .unwrap_or_else(|e| panic!("exported FGA `{fga}` failed to parse: {e}"));
        assert_eq!(reparsed.turns.len(), session.turns.len());
    }
}
