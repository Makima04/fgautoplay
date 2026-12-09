# Spec: 战斗 Lookahead 搜索计时解耦与旧版宏策略/裁剪器彻底清理

## 1. 目标与问题 (Goal)
解决真机日志 `logs/latest.log`（330 个非平凡原子搜索回合）中技能释放系统性偏保守的两个最直接根因：
1. **搜索计时错位（63.3% 回合卡死在 Depth ≤ 1）**：`LookaheadPolicy::skill_actions` 在 `BattleSimEnv::from_vision()`（触发 9 次同步 Vision OCR，中位数 `170.3ms`）之前就启动 `t0 = Instant::now()`，并直接拿 `t0.elapsed()` 与 `SEARCH_BUDGET_MS = 180.0` 比较，导致进入 Beam Search 前预算几乎已耗尽，Depth 2 立即 `break`。
2. **旧版宏策略裁剪器反剪（17.3% 回合、最近 60 回合达 26.7% 被删技能，8.2% 直接剪回 `SaveAll`）**：`search_atomic_skill_plan` 已经通过 Best-First Branch-and-Bound（6 种子）自底向上搜出最优技能序列，但后置仍调用旧版 `MacroPlan::BurstAll` 时代遗留的 `prune_redundant_actions`，其内部使用不一致的贪心 `evaluate_candidate`（4 种子 + 允许 `+0.25T` 劣化），反复将如 `L104302`（2.5T→3.7T SaveAll）、`L99020`（所长 1.0T 斩杀被砍 S3）等提速技能错误裁剪。

## 2. 开源方案调研 (Prior Art)
- **标准实时树搜索 / 游戏 AI（Stockfish / AlphaZero / MCTS / MPC）**：搜索时间预算必须严格只计量纯计算阶段（解耦感知 I/O 延迟），避免 I/O 抖动导致搜索深度坍缩。
- **自底向上迭代加深 / Beam Search**：由于空序列（`SaveAll`）已在 Depth 0 与 Finalists 中参与同一目标函数评估，并自带 `-5.0 * actions.len()` 的同分省技能消歧，不需要额外的异构后置裁剪器。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  1. 将 `LookaheadPolicy::skill_actions` 的搜索计时器 `search_t0 = Instant::now()` 移到 `BattleSimEnv::from_vision()` 之后，使 `SEARCH_BUDGET_MS` 100% 用于纯 Rust 搜索；日志 `eval_report()` 独立显示纯搜索耗时（并在 OCR 显著耗时时附加 `ocr=...ms` 便于诊断）。
  2. 彻底删除 `lookahead.rs` 中第一代宏策略遗留代码：`MacroPlan`、`can_slot_fire_np_this_turn`、`candidate_plans`、`build_macro_actions`、`evaluate_candidate`、`skill_opportunity_cost`、`prune_priority`、`prune_redundant_actions`、`select_min_overflow_chargers`，以及 `fgo-battle/src/lib.rs` 中对 `MacroPlan` 的导出。
  3. 清理仅测试已删 `build_macro_actions` / `candidate_plans` 的 4 个旧单测，保留并适配所有端到端策略行为测试，并新增 2 个针对计时解耦与禁止反剪的回归测试。
- **不改（Non-Goals）**：
  - 本单暂不改 `vision_ocr.rs` 拼图 OCR、暂不改 Beam 去噪/跳板势能替换、暂不改 `get_enemy_break_bars`（均留作后续独立小步变更）。

## 4. 接口与状态契约 (Design Contract)
- 涉及文件：`rust/crates/fgo-battle/src/lookahead.rs`、`rust/crates/fgo-battle/src/lib.rs`。
- `LookaheadPolicy` 移除 `chosen_plan: MacroPlan` 与 `chosen_hint: CardPlanHint`，`plan_summary()` 中前缀直接使用 `self.chosen_label`（如 `[S3-1+S1-2]` / `[SaveAll]`），不再错误输出恒定的 `[BurstAll]`。
- `MacroEval` 移除 `plan: MacroPlan` 字段，保留 `actions_label`, `win_rate`, `avg_turns`, `avg_hp_ratio`, `score`。
- `eval_report()` 格式保持兼容：`lookahead={search_ms:.1}ms`（若 `vision_ms >= 5.0` 附带 `ocr={vision_ms:.1}ms`）`snap=({...}) best={...} [{...}]`。

## 5. 验收标准 (Definition of Done)
- [ ] 新增单测 `search_budget_excludes_slow_vision_ocr_latency`：模拟 `BattleVision` 读取耗时 200ms（超过 180ms 预算），策略机仍能完整展开多层并搜出多技能连招（Depth ≥ 2）。
- [ ] 新增单测 `atomic_search_winner_is_never_pruned_back_to_slower_save_all`：复现 `L99020` / `L104302` 场景，确认策略机直接输出搜索冠军，不会被反剪回更慢的序列或 `SaveAll`。
- [ ] `cargo test --workspace` 全绿，`cargo check -p fgo-gui` 零警告。

## 6. 止损规则
- 若编译或测试连续 3 次未通过，立即回滚并重新定位根因。
