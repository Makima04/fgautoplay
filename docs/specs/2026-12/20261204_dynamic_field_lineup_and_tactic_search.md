# Spec: 特定关卡严格寻人、战斗动态阵容同步、战败识别与高难策略根治

- **关联 Linear 父任务**: `problem:root-fix`（`rc:battle-vision` 3× 升级 + `rc:ocr-gap` 4×）
- **日期**: 2026-12-04

## 1. Goal（目标）
1. **特定关卡严格寻找目标助战**：当 `QuestTactic::SoloAnchor` 配置了 `prefer_servants`（如 `["赫拉克勒斯"]`）时，在翻页与刷新配额未耗尽前，**只允许选中命中目标从者的助战行**，禁止非目标从者触发 `is_instant_pick_carry` 秒选。
2. **战斗场上阵容动态刷新与空位/替补同步（根治 `rc:battle-vision`）**：
   - 每回合开始时检测 3 个前排槽位的真实存活状态与当前从者 ID（不再因 Turn 1 非零就永久跳过）。
   - 检测空槽位（阵亡且无替补，底栏无名/无 HP/无 NP/无图标）并清零 `field_servants[pos] = 0`，避免 `fallback_np` 伪造空位 NP 或技能。
   - 检测到槽位换人（前排阵亡 → 后排助战/替补入场）时，自动重置该槽位 `skill_cd`、`skill_ready_patches`、`last_known_np` 与旧 `frontline_stats`，若新入场 ID 匹配 `picked_support_id`，立即绑定助战真实属性（Lv/NP/技能等级/形态）并避免用旧槽位职阶污染新从者 OCR。
3. **国服战败 `续关` 弹窗识别**：补齐 `match_defeat` 对 `续关` + `使用灵脉石`/`使用令咒`/`使用圣晶石`/`撤退`/`无法获得战利品` 的识别。
4. **高难 Boss 物理优先策略修复（无硬编码从者规则）**：
   - 修复 `LookaheadPolicy` 在 `win_rate == 0` 死区下因固定 `skill_opportunity_cost` 压过真实伤害增量与生存回合推进而退回 `SaveAll` 的问题：在未通关分支中以**真实伤害推进 + 生存延长（多活回合带来额外出卡/NP 收益）**主导评分，仅在输出与进度相近时用极小 tie-breaker 省技能。
   - 补齐 `BattleSimEnv` 单骑/高难物理机制（如战续多回合触发、回避/无敌保命后多出 1 回合的真实伤害收益），确保雪城 B 叔等单挑从者在 150w 盖提亚实战中主动开加攻、回避、战续与宝具红链。

## 2. Scope & Non-Goals
- **Scope**:
  - `rust/crates/fgo-scene/src/loop_runner/map_nav.rs`
  - `rust/crates/fgo-scene/src/loop_runner/battle_exec.rs`、`battle_vision.rs`、`mod.rs`
  - `rust/crates/fgo-scene/src/ocr_screen.rs`
  - `rust/crates/fgo-battle/src/lookahead.rs`、`sim_env.rs`
- **Non-Goals**:
  - 严禁编写 `if servant_id == 47` 之类的从者硬编码规则；所有决策均由物理机制与前瞻模拟涌现。

## 3. Acceptance Criteria（验收标准）
1. 单元测试验证：`SoloAnchor` 下第 1 屏出现 Lv.120 5宝水伊吹时不会秒选，继续翻页直到找到赫拉克勒斯。
2. 单元测试验证：前排 `[53, 50, 260]` 阵亡后槽位 0 换为后排助战、槽位 1/2 变空时，正确刷新为 `[47, 0, 0]`、重置 CD 并绑定 `picked_support_stats`。
3. 单元测试验证：`match_defeat` 准确识别国服 `续关` 弹窗文本。
4. 单元测试验证：单挑 Lv.120 赫拉克勒斯面对 150w 血 `Beast I` 盖提亚时，`LookaheadPolicy` 主动释放加攻/回避/战续及御主技能而非退回 `SaveAll`。
5. 真机实操验证：从 `续关` 撤退重启，验证全流程自动选雪城 B 叔、切二队、进战动态刷新并实机调试单挑盖提亚。
