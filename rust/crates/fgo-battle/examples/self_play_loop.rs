//! Reproducible offline self-play training & independent evaluation CLI.
//!
//! Run: `cargo run --release -p fgo-battle --example self_play_loop`
//! Writes artifacts to `artifacts/self_play/` and never modifies the online `LookaheadPolicy`.

use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use fgo_battle::self_play::{DEFAULT_MAX_TURNS, FEATURE_NAMES, run_self_play_loop};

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
    let report = run_self_play_loop(DEFAULT_MAX_TURNS);
    let elapsed_s = t0.elapsed().as_secs_f64();

    let out_dir = project_root().join("artifacts/self_play");
    fs::create_dir_all(&out_dir)?;
    fs::write(
        out_dir.join("iteration_log.json"),
        serde_json::to_string_pretty(&report)? + "\n",
    )?;
    fs::write(
        out_dir.join("best_weights.json"),
        serde_json::to_string_pretty(&report.best_weights)? + "\n",
    )?;

    let mut md = String::new();
    md.push_str("# 离线自对战训练与独立评估报告\n\n");
    md.push_str(&format!(
        "- 耗时：{:.2}s，最大回合：{}，`online_policy_modified = {}`\n",
        elapsed_s, report.max_turns, report.online_policy_modified
    ));
    md.push_str(&format!(
        "- 训练种子：`{:?}`，独立评估种子：`{:?}`（严格不相交，场景名亦无重叠）\n",
        report.train_seeds, report.eval_seeds
    ));
    md.push_str("- 评估目标：严格词典序 `wins >> -avg_turns >> -avg_skills`（无我方剩余 HP 加分项，无从者 ID 规则）\n\n");
    md.push_str("## 参考策略（独立评估集，只读）\n\n");
    md.push_str("| 策略 | 胜场/总局 | 胜率 | 平均回合 | 平均技能 |\n|---|---:|---:|---:|---:|\n");
    md.push_str(&format!(
        "| HeuristicPolicy (启发式基线) | {}/{} | {:.1}% | {:.2} | {:.2} |\n",
        report.heuristic_baseline.wins,
        report.heuristic_baseline.episodes,
        report.heuristic_baseline.win_rate * 100.0,
        report.heuristic_baseline.avg_turns,
        report.heuristic_baseline.avg_skills
    ));
    md.push_str(&format!(
        "| LookaheadPolicy (Beam 教师参考) | {}/{} | {:.1}% | {:.2} | {:.2} |\n\n",
        report.lookahead_reference.wins,
        report.lookahead_reference.episodes,
        report.lookahead_reference.win_rate * 100.0,
        report.lookahead_reference.avg_turns,
        report.lookahead_reference.avg_skills
    ));
    md.push_str("## 自对战迭代记录\n\n");
    md.push_str("| 轮次 | 策略标签 | L2 | 训练样本 | 独立胜场 | 独立胜率 | 平均回合 | 平均技能 | 判定 |\n|---:|---|---:|---:|---:|---:|---:|---:|---|\n");
    for r in &report.rounds {
        md.push_str(&format!(
            "| R{} | `{}` | {:.2} | {} | {}/{} | {:.1}% | {:.2} | {:.2} | {} |\n",
            r.round,
            r.label,
            r.l2_lambda,
            r.train_samples,
            r.held_out_eval.wins,
            r.held_out_eval.episodes,
            r.held_out_eval.win_rate * 100.0,
            r.held_out_eval.avg_turns,
            r.held_out_eval.avg_skills,
            r.decision
        ));
    }
    md.push_str(&format!("\n最终保留权重：Round **R{}**（未修改线上 `LookaheadPolicy`）。\n\n", report.best_round));
    md.push_str("## 最终权重特征向量\n\n| 特征 | 权重 |\n|---|---:|\n");
    for (name, w) in FEATURE_NAMES.iter().zip(report.best_weights.weights.iter()) {
        md.push_str(&format!("| `{name}` | {w:.4} |\n"));
    }

    fs::write(out_dir.join("report.md"), &md)?;
    println!("{md}");
    println!("Saved to {}", out_dir.display());
    Ok(())
}
