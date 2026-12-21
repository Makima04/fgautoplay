//! Read-only raw replay. Run with cargo run -p fgo-scene --example replay_batch.
use fgo_detect::Detect;
use fgo_scene::formation::{CeTemplateBank, FormationSlotStats};
use fgo_scene::{battle_recorder::*, ocr_rois::OcrRoiConfig};
use serde::Serialize;
use std::{fs, io, path::Path};

#[derive(Serialize)]
struct Difference {
    turn: usize,
    field: String,
    expected: String,
    observed: String,
}

#[derive(Serialize)]
struct Row {
    turn: u32,
    cards: String,
    owners: String,
    ids: [i32; 3],
    predicted: Option<i32>,
    observed: Option<i32>,
    kind: &'static str,
    delta: Option<i32>,
    predicted_np: Option<[i32; 3]>,
    next_np: Option<[Option<i32>; 3]>,
    state: RecordedTurnState,
    actions: Vec<SemanticAction>,
    warnings: Vec<String>,
}

fn classify(t: &RecordedTurn, next: Option<&RecordedTurn>) -> &'static str {
    let Some(out) = &t.outcome else {
        return "未知";
    };
    if out.wave_cleared {
        return if next.is_some() {
            "跨波下界"
        } else {
            "终局下界"
        };
    }
    let Some(next) = next else { return "未知" };
    let mut killed = false;
    for (a, b) in t
        .state_before
        .enemies
        .iter()
        .zip(&next.state_before.enemies)
    {
        if a.hp <= 0 {
            continue;
        }
        if b.break_bars < a.break_bars {
            return "Break 下界";
        }
        if b.hp < 0 {
            return "未知";
        }
        if b.hp > a.hp {
            return "回血或替换";
        }
        killed |= b.hp == 0;
    }
    if killed { "击杀下界" } else { "净掉血" }
}

fn rows(session: &RecordedBattleSession) -> Vec<Row> {
    session
        .turns
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let state = &t.state_before;
            let ai = t.shadow_ai.as_ref().unwrap();
            let cards = t
                .actions
                .iter()
                .rev()
                .find_map(|a| match a {
                    SemanticAction::SelectCards { cards } => Some(cards.iter().collect::<String>()),
                    _ => None,
                })
                .unwrap_or_default();
            let owners = state
                .hand
                .as_ref()
                .map(|h| h.groups.iter().map(|s| (s + 1).to_string()).collect())
                .unwrap_or_default();
            let kind = classify(t, session.turns.get(i + 1));
            let observed = match kind {
                "未知" | "回血或替换" => None,
                _ => ai.actual_damage,
            };
            let predicted = ai.human_sim_pred_damage;
            let delta = if kind == "净掉血"
                && cards.len() == 3
                && state
                    .hand
                    .as_ref()
                    .is_some_and(|h| !h.uncertain.contains(&true) && !h.colors.contains(&-1))
            {
                predicted.zip(observed).map(|(p, o)| p - o)
            } else {
                None
            };
            let mut warnings = ai.notes.clone();
            if state.servants.iter().any(|s| s.servant_id <= 0) {
                warnings.push("前排身份不完整".into());
            }
            Row {
                warnings,
                turn: t.turn_index,
                cards,
                owners,
                ids: state.servants.each_ref().map(|s| s.servant_id),
                predicted,
                observed,
                kind,
                delta,
                predicted_np: ai.human_sim_pred_np_after,
                next_np: ai.actual_np_after,
                state: state.clone(),
                actions: t.actions.clone(),
            }
        })
        .collect()
}

#[derive(serde::Deserialize, Serialize)]
struct FieldLabel {
    quest: String,
    field_ai: u32,
    skill_id: u32,
    name: String,
    bonus: fgo_battle::policy::FieldDamageBonus,
}

#[derive(Serialize)]
struct Report {
    field: Option<FieldLabel>,
    session: String,
    formation: Vec<FormationSlotStats>,
    cleared: Option<bool>,
    rows: Vec<Row>,
    differences: Vec<Difference>,
}

// Manually labelled evidence from 20261212_archer_vii_offline_replay.md.
// Kept separate from both reconstruction and simulation.
fn check_archer(hands: &[(String, [i32; 3])], cleared: Option<bool>) -> Vec<Difference> {
    let mut diffs = vec![];
    let mut check = |turn, field: String, expected: String, observed: String| {
        if expected != observed {
            diffs.push(Difference {
                turn,
                field,
                expected,
                observed,
            })
        }
    };
    let labels = [
        "22113", "32231", "33121", "33121", "13213", "22231", "22313",
    ];
    check(
        0,
        "回合数".into(),
        labels.len().to_string(),
        hands.len().to_string(),
    );
    for (i, (expected, (owners, ids))) in labels.iter().zip(hands).enumerate() {
        for (j, c) in expected.chars().enumerate() {
            check(
                i + 1,
                format!("卡主{}", j + 1),
                c.to_string(),
                owners.chars().nth(j).unwrap_or('?').to_string(),
            );
        }
        for (j, id) in [450, 142, 450].iter().enumerate() {
            check(
                i + 1,
                format!("身份{}", j + 1),
                id.to_string(),
                ids[j].to_string(),
            );
        }
    }
    check(
        labels.len(),
        "终局".into(),
        "胜利".into(),
        result(cleared).into(),
    );
    diffs
}

// Frozen transcription of the original report, independent of mutable session.json files.
fn historical_differences() -> Vec<Difference> {
    let hands = [
        ("11111", 450, 376),
        ("33333", 450, 376),
        ("33333", 376, 450),
        ("33333", 376, 376),
        ("33333", 450, 450),
        ("33333", 376, 376),
        ("33333", 450, 450),
    ]
    .map(|(owners, left, right)| (owners.to_string(), [left, 142, right]));
    check_archer(&hands, None)
}

const ARCHER: &str = "20261212_110042_manual";

fn result(c: Option<bool>) -> &'static str {
    match c {
        Some(true) => "胜利",
        Some(false) => "战败",
        None => "未知",
    }
}

fn validate_frames(dir: &Path, m: &RawRecordingManifest) -> io::Result<()> {
    for path in m
        .keyframes
        .iter()
        .map(|k| Some(&k.frame_file))
        .chain(m.raw_events.iter().map(|e| e.pre_frame_file.as_ref()))
    {
        let path = path.ok_or_else(|| io::Error::other("缺少点击前帧路径"))?;
        if !dir.join(path).is_file() {
            return Err(io::Error::other(format!("缺帧 {path}")));
        }
    }
    Ok(())
}

fn replay(dir: &Path, detect: &Detect, bank: &CeTemplateBank) -> io::Result<Report> {
    let m = load_raw_manifest(dir)?;
    validate_frames(dir, &m)?;
    let mut s = reconstruct_session(
        dir,
        detect,
        &OcrRoiConfig::default(),
        (!bank.is_empty()).then_some(bank),
        None,
    )?;
    if s.turns.is_empty() {
        return Err(io::Error::other("未还原任何回合"));
    }
    // Bind only manually identified, single-wave recordings. HP alone is ambiguous.
    let mut fields: std::collections::HashMap<String, FieldLabel> =
        serde_json::from_str(include_str!("../../../../data/atlas/replay_fields_cn.json"))?;
    let field = fields.remove(&m.session_id);
    if let Some(label) = &field {
        for turn in &mut s.turns {
            if turn.state_before.wave != 1 || turn.state_before.wave_total != 1 {
                return Err(io::Error::other("场地标注与单波录像不符"));
            }
            turn.state_before.field_damage_bonus = Some(label.bonus);
        }
    }
    analyze::replay_recorded_actions(&mut s, None);
    let rows = rows(&s);
    let differences = if m.session_id == ARCHER {
        check_archer(
            &rows
                .iter()
                .map(|r| (r.owners.clone(), r.ids))
                .collect::<Vec<_>>(),
            s.cleared,
        )
    } else {
        vec![]
    };
    Ok(Report {
        field,
        session: m.session_id,
        formation: s.manifest.formation_frontline,
        cleared: s.cleared,
        rows,
        differences,
    })
}

fn number(v: Option<i32>) -> String {
    v.map_or("—".into(), |n| n.to_string())
}

fn main() -> io::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let detect = Detect::from_dir(&root.join("assets/cn"));
    let bank = CeTemplateBank::load(&root.join("assets/cn/ce"));
    let mut dirs = fs::read_dir(root.join("artifacts/recordings"))?
        .map(|e| e.map(|e| e.path()))
        .collect::<io::Result<Vec<_>>>()?;
    dirs.sort();
    let mut reports = vec![];
    let mut errors = vec![];
    let mut md = String::from(
        "# 离线录像回归\n\n按实录动作模拟，种子 42，期望伤害。差值为预测减净掉血，击杀仅看下界。问号表示卡主不确定。NP 为回合末预测与下回合观测，包含被击和被动。未加载当前账号缓存。出现动作差异时，伤害差值包含执行偏差，不能直接用于校准倍率。\n",
    );
    let history = historical_differences();
    let count = |field: &str| {
        history
            .iter()
            .filter(|d| d.field.starts_with(field))
            .count()
    };
    md += &format!(
        "\n弓冠 VII 旧报告与人工标注相比，卡主错误 {} 张，身份错误 {} 处，终局错误 {} 处。\n",
        count("卡主"),
        count("身份"),
        count("终局")
    );
    for dir in dirs
        .into_iter()
        .filter(|d| d.join("raw_manifest.json").is_file())
    {
        eprintln!("重建 {}", dir.display());
        let report = match replay(&dir, &detect, &bank) {
            Ok(r) => r,
            Err(e) => {
                let msg = format!("{} · {e}", dir.file_name().unwrap().to_string_lossy());
                md += &format!("\n## 读取失败 {msg}\n");
                errors.push(msg);
                continue;
            }
        };
        md += &format!("\n## {} · {}\n\n", report.session, result(report.cleared));
        if report.session == ARCHER && report.differences.is_empty() {
            md += "七回合的卡主、前排身份与终局均符合人工标注。\n\n";
        }
        if let Some(d) = report.differences.first() {
            md += &format!(
                "共 {} 项标注差异，首项 T{} {}，期望 {}，实际 {}。\n\n",
                report.differences.len(),
                d.turn,
                d.field,
                d.expected,
                d.observed
            );
        }
        if let Some(label) = &report.field {
            md += &format!(
                "人工核定关卡 {}，场地技能 [{}](https://api.atlasacademy.io/nice/CN/ai/field/{})，职阶 {} 特殊威力 +{}‰。\n\n",
                label.quest, label.name, label.field_ai, label.bonus.class_id, label.bonus.per_mille
            );
        }
        for (i, f) in report.formation.iter().enumerate() {
            md += &format!(
                "- 前排 {}，ATK {}，宝具等级 {}，技能 {}，礼装 {}\n",
                i + 1,
                number(f.atk),
                f.np_level.map_or("未知".into(), |v| v.to_string()),
                f.skills.map_or("未知".into(), |v| format!("{v:?}")),
                f.ce_name.as_deref().unwrap_or("未知")
            );
        }
        md += "\n";
        md += "|回合|前排|卡主|出卡|预测|观测|类型|差值|NP 预测 / 观测|选卡帧|\n|---|---|---|---|---:|---:|---|---:|---|---|\n";
        for r in &report.rows {
            let uncertain = if r
                .state
                .hand
                .as_ref()
                .is_some_and(|h| h.uncertain.contains(&true))
            {
                "?"
            } else {
                ""
            };
            let np = r.predicted_np.map_or("—".into(), |v| format!("{v:?}"));
            let actual = r.next_np.unwrap_or_default().map(number).join(",");
            md += &format!(
                "|T{}|{:?}|{}{uncertain}|{}|{}|{}|{}|{}|{np} / {actual}|{}|\n",
                r.turn,
                r.ids,
                r.owners,
                r.cards,
                number(r.predicted),
                number(r.observed),
                r.kind,
                number(r.delta),
                r.state.frame_command.as_deref().unwrap_or("—")
            );
        }
        for row in &report.rows {
            if !row.warnings.is_empty() {
                md += &format!("\nT{} 需核对，{}。\n", row.turn, row.warnings.join("，"));
            }
        }
        reports.push(report);
    }
    if !reports.iter().any(|r| r.session == ARCHER) {
        errors.push(format!("缺少有效标注样本 {ARCHER}"));
        md += "\n弓冠 VII 标注样本未成功重建，无法验收。\n";
    }
    let out = root.join("artifacts/replay_batch");
    fs::create_dir_all(&out)?;
    fs::write(out.join("report.md"), md)?;
    fs::write(
        out.join("report.json"),
        serde_json::to_vec_pretty(
            &serde_json::json!({"sessions":reports,"errors":errors,"archer_historical_differences":history}),
        )?,
    )?;
    if reports.is_empty() || !errors.is_empty() || reports.iter().any(|r| !r.differences.is_empty())
    {
        return Err(io::Error::other(
            "录像缺失、读取失败或标注回归，请检查 artifacts/replay_batch/report.md",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_rejected_recorded_actions() {
        let mut t = RecordedTurn::default();
        let s = &mut t.state_before.servants[0];
        s.servant_id = 150;
        s.hp = 10000;
        s.skill_cd = [3, 0, 0];
        t.state_before.enemies[0].hp = 100000;
        t.actions = vec![
            SemanticAction::ServantSkill {
                servant: 0,
                skill: 0,
                target: None,
                cancelled: false,
                cooldown_ocr: None,
            },
            SemanticAction::SelectCards {
                cards: vec!['6', '1', '2'],
            },
        ];
        let mut session = RecordedBattleSession {
            turns: vec![t],
            ..Default::default()
        };
        analyze::replay_recorded_actions(&mut session, None);
        let notes = &session.turns[0].shadow_ai.as_ref().unwrap().notes;
        assert!(notes.iter().any(|n| n.contains("CD=3")), "{notes:?}");
        assert!(
            notes.iter().any(|n| n.contains("模拟释放 0 次")),
            "{notes:?}"
        );
    }

    #[test]
    fn missing_result_frame_fails_validation() {
        let mut m = RawRecordingManifest::default();
        m.keyframes.push(TurnKeyframeMeta {
            seq: 1,
            ts_ms: 1,
            kind: KeyframeKind::BattleResult,
            frame_file: "missing-result.png".into(),
        });
        assert!(validate_frames(Path::new("nonexistent-session"), &m).is_err());
    }

    #[test]
    fn baseline_locates_individual_errors() {
        let diffs = historical_differences();
        assert_eq!(diffs.len(), 30);
        assert_eq!(
            diffs.iter().filter(|d| d.field.starts_with("卡主")).count(),
            22
        );
        assert_eq!(
            diffs.iter().filter(|d| d.field.starts_with("身份")).count(),
            7
        );
        assert_eq!(diffs.last().unwrap().field, "终局");
        assert_eq!(diffs[0].turn, 1);
        assert_eq!(diffs[0].field, "卡主1");
    }

    #[test]
    fn separate_censored_and_unknown_damage() {
        let mut t = RecordedTurn::default();
        t.outcome = Some(Default::default());
        t.state_before.enemies[0].hp = 100;
        let mut next = t.clone();
        assert_eq!(classify(&t, None), "未知");
        for (hp, label) in [
            (-1, "未知"),
            (110, "回血或替换"),
            (0, "击杀下界"),
            (60, "净掉血"),
        ] {
            next.state_before.enemies[0].hp = hp;
            assert_eq!(classify(&t, Some(&next)), label);
        }
        t.state_before.enemies[0].break_bars = 1;
        assert_eq!(classify(&t, Some(&next)), "Break 下界");
        t.outcome.as_mut().unwrap().wave_cleared = true;
        assert_eq!(classify(&t, Some(&next)), "跨波下界");
        assert_eq!(classify(&t, None), "终局下界");
    }
}
