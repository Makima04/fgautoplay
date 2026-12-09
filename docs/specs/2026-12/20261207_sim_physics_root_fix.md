# [Root-Fix] 战斗模拟器 FGO 客观物理补齐（Chaldea 55,935 队基准驱动）

## 1. 目标与问题 (Goal)
- 在全量 Chaldea Laplace 公开库（55,935 份国服全映射、无活动加成通关队伍）上，`BattleSimEnv` 当前基线通关率仅为 **10.27%**（5,745 / 55,935），失败集中于 4 个客观物理缺口（见 [chaldea_replay_report.md](file:///Users/makima/program/fgo_autoplay/artifacts/reports/chaldea_replay_report.md)）：
  - `damage_shortfall`：24,310（48.4%，剩余血量中位数 68.9%）
  - `np_not_ready`：10,301（20.5%）
  - `skill_on_cooldown`：8,538（17.0%）
  - `skill_no_effect_data`：5,638（11.2%）+ `master_skill_rejected`：868（1.7%）
- 目标：**零从者特判**，全部从 `tools/.cache/nice_servant_cn.json`（Atlas Academy 静态数据）与 FGO 客观战斗公式驱动补齐上述核心物理机制，显著抬升 55,935 队基准通关率，同时保证现有 `fgo-battle` 94 项单测与 20 份 `chaldea_replay_golden_subset` 回归全绿。

## 2. 开源方案调研 (Prior Art)
- **Atlas Academy (`fgo-docs` / `api.atlasacademy.io`) 与 Chaldea / Laplace (`chaldea-center/chaldea`)**：
  - **伤害乘区**：`0.23 * ATK * np_mul * card_mod * class_atk * class_aff * attr_aff * roll * (1 + atk_up - enemy_def_up + enemy_def_down) * (1 + card_up + enemy_card_res_down) * (1 + powermod + np_dmg_up * (1 + np_dmg_boost)) * np_se_mul + flat_dmg`。其中 `buffRate(upNpdamage)`（如奥伯龙 S3）只放大 `np_dmg_up`，不放大 `upDamage`（特攻威力 Powermod）。
  - **NP 回收公式**：按宝具 `npDistribution` 逐 Hit 计算伤害并判定过量击杀（HP 归零后的每一 Hit 乘以 `1.5×` Overkill），`np_per_hit = floor(floor(base_np_rate * card_np_mod * (1 + card_up) * (1 + np_gain_up) * enemy_class_td_mod * crit_mod) * overkill_mod)`，敌方职阶补正（Caster 1.2× / Rider 1.1× / Assassin 0.9× / Berserker 0.8× / 其余 1.0×）。
  - **被动 5（Append 5「技能再装填」）**：Lv.1–5 全场可触发 1 次，Lv.6–9 触发 2 次，Lv.10 触发 3 次；每个主动技能至多触发 1 次，释放瞬间令该技能冷却 `-1`。
  - **稀疏后排与换人**：Chaldea `backupSvts[0..3]` 允许前槽为 `None`，换人 `replaceMemberIndexes` 按原始槽位索引定位，不可用 `filter_map` 压缩。
- **数据加权审计结果**（61,303 队实际出场频次）：
  - 奥伯龙（`buffRate`）出场 32,096 队（52%）；C呆（精确蓝卡回收 + `upDamage`）23,367 队（38%）；光狐（`upDamage` + 红卡追充）13,619 队（22%）；带 Append 5 的队伍 12,819 队（20.9%）；稀疏后排换人错位 1,020 次；技能/宝具 `upDamage` 权重 110,413 次、`downDefence`/`downDefencecommandall` 权重 89,440 次。

## 3. 范围与非目标 (Scope & Non-Goals)
### 要改（In Scope）
1. **统一并扩展 `tools/gen_servant_db.py` → `rust/crates/fgo-battle/src/skill_effects.rs`**（单一真值源，保留并重新生成全部 447 名国服从者）：
   - 精确 Lv.1..5 宝具倍率 `np_muls: [u16; 5]`、特攻宝具 OC1..5 倍率 `np_trait_muls: [u16; 5]`、宝具/普卡基础 NP 率 `np_gain_atk`、宝具 Hit 分布 `np_hits: &'static [u8]`、普卡 Hit 数 `card_hits: [u8; 4]`。
   - 技能/宝具新客观原语：
     - `np_dmg_boost`（`buffRate` 宝威翻倍，如奥伯龙 S3）
     - `powermod_val` + `powermod_trait`（`upDamage` 特攻威力，支持最多 2 组 `(trait_mask, pct)`，覆盖光狐 S2 / 太公望 S2 / C呆 S3 等）
     - `enemy_def_down` 与 `enemy_card_res_down: [i32; 3]`（`downDefence` / `downDefencecommandall`）
     - `oc_up`（`upChagetd` 宝具蓄力阶段 +1/+2）
     - `on_card_np_charge`（`commandattackAfterFunctionMainOnly`，按色卡攻击后自充，如光狐 S2 红卡 +10%）
     - `delayed_np` / `delayed_atk`（`delayFunction` 1 回合延迟生效，如术狗 S3 +80% NP、伊什塔尔 S3 +50% ATK）
     - `self_sacrifice` / `ally_sacrifice` / `retreat_to_back`（`forceInstantDeath` / `moveToLastMember`，如阿拉什、哈贝特洛特、陈宫、鹤小姐）
     - `transforms_form`（`transformServant` + 正确区分初始 1/2 破与 3 破的 `alt_skills` & `alt_np`，如梅柳齐娜、托勒密、U-奥尔加）
     - `np_effect.cd_reduce`（宝具减 CD，如玉藻前、青子）
   - 修复聚合逻辑：同一技能内多个同类增伤函数改为**累加**而非 `max()`；拆出独立的 `party_*` 子字段，防止 `SingleAlly + Party` 混合技能丢失全体 Buff；移除 `cooldown >= 3` 人为下限（支持 0–2T 冷却）。
2. **`rust/crates/fgo-battle/src/sim_env/`（`types.rs` / `mod.rs`）**：
   - 接入上述全部伤害乘区、敌方 debuff、逐 Hit 过量击杀精确 NP 回收、敌方职阶 TD 补正、OC 阶段加成、延迟触发、变身切换、自爆/献祭自动拉后排、Append 5 冷却减免、技能等级冷却曲线。
   - 稀疏后排槽位保持原始下标 `[Option<SimServant>; 3]`（兼容 `with_backline(Vec<SimServant>)` 现有调用方）。
3. **`rust/crates/fgo-battle/src/external/`（`chaldea.rs` / `mod.rs` / `replay.rs`）**：
   - 解析 `appendLvs[4]` 传入 `SimServant`；修复 `limitCount >= 100` 灵衣 ID 误判为三破形态的问题；保留稀疏 `backupSvts` 槽位索引。

### 不改（Non-Goals）
- 不写任何 `if id == xxx` 从者特判或硬编码连招。
- 不修改活动点数/倍卡加成（`event_bonus` 队伍继续单列）。
- 暂不建模场地特性切换（`addFieldChangeToField`）、概率 Buff/即死、敌方复杂 AI 技能剧本（留作后续迭代）。
- 不修改 Lookahead/MCTS 搜索框架与打分函数（只受益于更准确的 `BattleSimEnv` 物理）。

## 4. 接口与状态契约 (Design Contract)
- 涉及文件：
  - `tools/gen_servant_db.py`
  - `rust/crates/fgo-battle/src/skill_effects.rs`（由脚本全量重新生成）
  - `rust/crates/fgo-battle/src/policy.rs`（`ServantRuntimeStats` 新增 `append5_lv: u8`，默认 `0`）
  - `rust/crates/fgo-battle/src/sim_env/types.rs` & `mod.rs`
  - `rust/crates/fgo-battle/src/turn/card_eval.rs`（适配精确 `np_muls` 与新字段，保持向后兼容）
  - `rust/crates/fgo-battle/src/external/{mod.rs,chaldea.rs,replay.rs,tests.rs}`
- 安全默认值：
  - 所有新增 `SkillEffect` / `NpEffect` / `TimedBuff` / `ServantRuntimeStats` 字段默认 `0` / `false`，不影响 `BattleSimEnv::from_vision` 与实时战斗路径。
  - `with_backline(Vec<SimServant>)` 保持既有签名，内部映射到 `[Option<SimServant>; 3]`；新增 `with_backline_slots([Option<SimServant>; 3])` 供稀疏后排回放使用。

## 5. 验收标准 (Definition of Done)
- [ ] 新增客观物理单元测试（全部写入 `sim_env/tests.rs` 或 `external/tests.rs`）：
  - `oberon_np_dmg_boost_doubles_np_dmg_but_not_powermod`（验证 `buffRate` 与 `upDamage` 乘区隔离）
  - `arts_np_per_hit_overkill_and_enemy_class_td_mod`（验证逐 Hit 过量击杀 1.5× 与 Caster 1.2× / Berserker 0.8×）
  - `append5_reduces_each_skill_cd_once_by_level`（验证 Lv.1/6/10 次数上限与单技能仅触发一次）
  - `sacrifice_np_and_skill_auto_sub_in_backline`（验证阿拉什/哈贝特洛特/陈宫退场后排自动顶上）
  - `delayed_skill_and_transform_servant_mechanics`（验证延迟自充/加攻与 1/2 破变身光炮）
  - `sparse_backline_order_change_preserves_slot_index`（验证 `[None, Some(B), None]` 换人索引正确）
- [ ] 重跑 `cargo run --release -p fgo-battle --example chaldea_benchmark` 更新 [chaldea_replay_report.md](file:///Users/makima/program/fgo_autoplay/artifacts/reports/chaldea_replay_report.md)：
  - 55,935 队基准通关率从 **10.27%** 显著提升（目标 **≥ 45%**），`skill_on_cooldown`、`master_skill_rejected`、`skill_no_effect_data` 大幅下降。
- [ ] `chaldea_replay_golden_subset`（20 份）与 `cargo test -p fgo-battle` 全部通过，`cargo build --release -p fgo-gui` 无新增警告。

## 6. 止损规则
- 同一物理模块或测试连续 3 次修复未通过 → 停止并回滚到上一个可用状态，重新核对 Atlas Academy JSON 原始字段。
