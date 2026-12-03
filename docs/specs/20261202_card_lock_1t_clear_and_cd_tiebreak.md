# Spec: 修复锁卡 1T 清面被 Phase 2 打断、敌方索引错位与减 CD 技能顺序平局打偏

> 遵循 `docs/design/self-learning-battle-policy.md`（纯通用物理原语与终局词典序，严禁从者 ID 特判硬规则）与 `AGENTS.md`。

## 1. 目标与问题 (Goal)
1. **修复残血/可 1T 清面时锁卡连招被 Phase 2 推翻**：如 [latest.log L63735–L63746](file:///Users/makima/program/fgo_autoplay/logs/latest.log#L63735-L63746) 中希耶尔（`418`）`S1-3` 锁卡且满 NP 可 1T 清掉双小怪（`615`），却在 `LookaheadPolicy::select_cards` Phase 2 被 `kills=0` 的 C 呆宝具组合（`731`）用「猜测后续波次血量」推翻。
2. **修复 `BattleSimEnv::from_vision` 敌方槽位索引错位**：如 [latest.log L64247–L64253](file:///Users/makima/program/fgo_autoplay/logs/latest.log#L64247-L64253) 中前排 0 号位死亡后，`from_vision` 压缩了活体敌人数组导致 `self.turn.target = 1` 错指向 `1,645` 血小怪而非 `27,204` 血小怪，误判所长 `S3-1` 锁卡无法 0 宝具清面并夹带希耶尔宝具（`165`）。
3. **修复减 CD 技能同回合顺序在短线平局时的反向偏好**：如 [latest.log L61756–L61762](file:///Users/makima/program/fgo_autoplay/logs/latest.log#L61756-L61762) 与 [L62783](file:///Users/makima/program/fgo_autoplay/logs/latest.log#L62783) 中，短线战斗若先放 `cd_reduce`（如 `#444` S1）再放其他技能（如 `#444` S2/S3）与反序在回合数上打平，搜索缺乏末位剩余 CD 消歧。
4. **同步 `replan_skills` 时的已激活锁卡物理状态**：避免重规划时脱离当前已锁卡状态决策；同时**不强制禁止**合法的二次锁卡组合（如先充能开宝具再二次锁卡出星收尾的物理上更优解）。

## 2. 开源方案调研 (Prior Art)
- **FGA (`Fate-Grand-Automata/FGA`)**：区分「直接可清面出卡 / Brave Chain 保留」与跨波次充能，避免在可清面回合把高优先级输出拆散；同时严格绑定敌方屏幕槽位与 `target` 索引。
- **FGO-py (`hgjazhgj/FGO-py`)**：`selectCard` 在选卡阶段保持敌方槽位与从者归属分组的物理一致，不因空槽位压缩产生目标漂移。
- **采用思路**：不采用 FGA 的脚本硬优先级，而是修正 `BattleSimEnv::from_vision` 的物理槽位保真度、在 `LookaheadPolicy::select_cards` 禁止用非清面手牌推翻确定的 `<= 1` 宝具 1T 清面手牌，并在 `evaluate_atomic_sequence` 末位增加微弱剩余 CD 消歧。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  1. `rust/crates/fgo-battle/src/sim_env.rs`：`BattleSimEnv::from_vision` 保留到最后一个活体敌人的原始槽位布局（已死亡槽位填 `hp = 0` 占位，保证 `Turn.target` 索引 100% 对齐，同时兼容增援波次空位补充）。
  2. `rust/crates/fgo-battle/src/policy.rs` & `turn/mod.rs` & `lookahead.rs`：
     - `TurnPlanSummary` 新增 `#[serde(default)] pub wave_cleared: bool`。
     - `LookaheadPolicy::select_cards` Phase 2：若 Phase 1 候选已存在 `wave_cleared == true` 且 `np_count <= 1`（或最终波次任意 `wave_cleared == true`）的确定 1T 清面手牌，则 Phase 2 仅在 `wave_cleared == true` 候选中择优，禁止用基于猜测后续波次的非清面手牌推翻当面 1T 清面。
     - `LookaheadPolicy` 记录本回合已选技能带来的 `card_lock_slot` 并同步进 `BattleSimEnv::from_vision`（供 `replan_skills` 感知已生效锁卡）。
  3. `rust/crates/fgo-battle/src/lookahead.rs`：`evaluate_atomic_sequence` 在 `win_rate`、`avg_turns` 与技能数完全相同时，末位追加 `-0.05 * avg_remaining_cd_t0` 消歧，使先消耗冷却再减 CD 的序列严格胜出。
- **不改（Non-Goals）**：
  - 不添加针对 `418` / `444` / `284` 的任何从者 ID 硬规则或强制锁卡开关。
  - 不强行禁止同一回合施放第二个 `card_lock` 技能（留给模拟器与真实物理目标自然裁决）。

## 4. 接口与状态契约 (Design Contract)
- `TurnPlanSummary.wave_cleared` 带 `#[serde(default)]`，保持历史序列化兼容。
- `BattleSimEnv::from_vision` 保持 `current_enemies()[pos]` 与 `vision.get_enemy_hp(pos)` 的槽位索引一一对应；`lookahead.rs` 的快照摘要过滤 `hp > 0` 打印，不改变日志可读性。
- 末位 CD 消歧系数 `0.05` 远小于技能次数惩罚 `5.0` 与回合权重 `1000.0`，不改变任何主目标排序。

## 5. 验收标准 (Definition of Done)
- [ ] 新增离线 `BattleSimEnv` / `LookaheadPolicy` 回归单元测试：
  - `from_vision_preserves_enemy_slot_indices_after_slot0_dies`（复现 `L64247–L64253`：0 号位已死剩 `[27204, 1645]`，`target=1` 仍精准指向 `27204`，所长 `S3-1` 0 宝具清面不被希耶尔宝具打断）
  - `select_cards_never_overrides_1t_wave_clear_with_zero_kill_support_np`（复现 `L63735–L63746`：希耶尔 `S1-3` 满 NP 可 1T 清双小怪时不被 `731` 推翻）
  - `beam_search_casts_cd_skills_before_cd_reduce_on_short_quest_tie`（短线 1–3T 平局时优先 `S3-2 -> S3-1` / `S3-3 -> S3-1`，绝不先开 `S3-1` 浪费减 CD）
  - 验证希耶尔无宝具纯三红 vs 所长有 `extra_aoe` 50 星三红在 ~1.5 万血 3 小怪面的物理清面差异
- [ ] `cargo test --workspace` 全部通过且无新增编译警告。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
