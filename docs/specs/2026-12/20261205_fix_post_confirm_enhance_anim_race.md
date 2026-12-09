# Bugfix Spec: 修复强化确认后过渡帧过早清零动画状态导致升级动画期间误停

> Date: 2026-12-05 | Status: Done | Linear: `SAK-17` (`rc:transition-race`, 2/3)

## 1. 目标与问题 (Goal)
根据真机实跑卡斯特（`#284`）3 技能 `Lv.3 -> 4` 强化日志 [latest.log](file:///Users/makima/program/fgo_autoplay/logs/latest.log)（`[AR053]..[AR067]`，第 `98184–98198` 行）及当前设备画面：
- **现象**：点击技能强化确认弹窗「决定」（`[AR053]`）后，游戏正在播放升级动画（最后停在 `技能 等级提升 / 选定之剑 EX [等级3] -> [等级4] / 请点击游戏界面`），脚本却报 **`连续重试超限已停机: goto_SKILL_ENHANCE_unknown_screen`** 自动停止。
- **根因（`rc:transition-race`）**：
  1. `[AR053]` 点击 `决定` 后置 `awaiting_anim_ticks = 16` 并清空 `selected_skill_slot = None`。
  2. 仅过 1 tick 冷却（`[AR054]`），弹窗刚关但游戏仍在 `Connecting...` / 切场前，底层 `技能强化` 画面短暂残留 1 帧（`[AR055]`）。
  3. 此时 `classify_nav_screen(boxes) == Some(NavScreen::SkillEnhance)`，跳过快进分支并直接执行了 `self.awaiting_anim_ticks = 0;`（`auto_raise.rs:1726`），在**动画根本还没开始前**就把动画倒计时清零，还顺手误点了 `select_skill_slot`。
  4. 紧接着升级动画正式播放（无文字过场帧约 5–6 秒），因 `awaiting_anim_ticks` 已为 `0`，既不再点击 `(640, 360)` 加速动画，又直接落入 `ensure_screen(SkillEnhance)` 被 `GotoScreenOp` 10 tick（约 4.5s）`unknown_screen` 判超时停机。
  5. **同类隐患**：`step_level_up`（`1479` 行）与 `step_ascend`（`1612` 行）存在完全相同的过渡竞态——其中 `step_ascend` 甚至会把刚置位的 `post_ascend_return = true` 提前消费，在再临动画还没开播时就误切回 `LevelUp` 阶段导致停机。

## 2. 开源方案调研 (Prior Art)
- **已调研项目**：`Fate-Grand-Automata (FGA)`（通过独立点击后等待/状态机轮询隔离网络延迟与动画切场）、`hgjazhgj/FGO-py`（围绕战斗/礼装强化等状态机轮询，不依赖单帧切场假设）。
- **采用的核心思路（显式两阶段动画状态机 `EnhanceAnimState`）**：
  - 将易竞态的扁平计数器 `awaiting_anim_ticks: u8` 替换为显式状态机：`Idle -> PendingStart -> Playing -> Idle`。
  - **禁止在 `PendingStart` 阶段因仍看到原强化页而提前清零或抢点**：只有观测到**真正离开原强化页进入动画（`Playing`）后再返回原页**，或观测到**页面客观进度已推进**（如目标技能等级提升、从者等级提升、`前往灵基再临`/`前往从者强化`/`圣杯转临` 或 `请选择想在强化时使用的卡牌` 出现），才视为本次强化完成并回到 `Idle`。
  - **防死锁兜底**：`PendingStart` 带有限等待预算（12 tick ≈ 5.5s，若检测到 `Connecting`/`通信中` 延长单次等待至 600ms）；若超时仍停在原页且毫无进度变化（例如点击 `决定` 偶发漏触），安全退回 `Idle`（并撤回未发生的 `post_ascend_return`）重新评估当前页，绝不卡死。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - [auto_raise.rs](file:///Users/makima/program/fgo_autoplay/rust/crates/fgo-scene/src/auto_raise.rs)：
    1. 新增 `EnhanceAnimState { Idle, PendingStart { ... }, Playing { ticks_left } }`，替换扁平 `awaiting_anim_ticks: u8`。
    2. 抽取统一辅助方法 `step_enhance_anim(...)` 与 `mark_anim_observed()`，覆盖 `step_level_up`、`step_ascend`、`step_upgrade_skills` 三个强化阶段：
       - `confirm_*` 统一进入 `PendingStart`（`pending_ticks = 12`；`play_ticks` 分别为升级/技能 `28`、灵基再临 `45`，覆盖长语音/慢帧率过场）。
       - `PendingStart` 期间：看到原强化页且无进度推进时**被动等待不点击**；离开原页即切入 `Playing` 并点击 `(640, 360)` 加速动画；若直接看到结果横幅或居中 `关闭` 弹窗则同步切入 `Playing` 并保底 `ticks_left >= 10` 以吸收淡出帧。
       - `Playing` 期间：持续快进动画与关闭弹窗/横幅，直到真正回到对应强化页才清空回 `Idle`（`Ascend` 仅在真正完成后才消费 `post_ascend_return`）。
    3. 新增单元测试完整复现 `[AR053]..[AR067]` 过渡竞态（含 `UpgradeSkills`、`LevelUp`、`Ascend` 三阶段 `PendingStart -> Playing -> Banner -> Return` 链路，以及 `PendingStart` 漏触超时恢复、秒跳过进度直返分支）。
  - 归档本次实拍结果页 `artifacts/raw/auto_raise/34_skill_level_up_castoria_s3.png` 纳入真机样本回归。
- **不改（Non-Goals）**：
  - 不修改 `GotoScreenOp` 全局 `max_unknown_ticks`、不修改 OCR 识别器、不修改 GUI 或任何素材/选人逻辑，不引入任何从者硬编码规则。

## 4. 验收标准 (Definition of Done)
- [x] 新增单元测试覆盖：
  1. `upgrade_skills_post_confirm_connecting_race_survives_and_skips_anim`：完整复现点击 `决定` → 残留 2 帧 `SkillEnhance`（不误点 `select_skill_slot`、不提前清零）→ 12 帧无字动画（持续快进不触发 `goto_SKILL_ENHANCE_unknown_screen`）→ `技能 等级提升 / 请点击游戏界面` 关闭 → 回到 `SkillEnhance (9-9-4)` 继续升级，以及秒跳过进度直返分支。
  2. `level_up_and_ascend_post_confirm_connecting_race_guard`：验证 `LevelUp` 残留帧不抢点 `推荐选择`、`Ascend` 残留帧不提前切回 `LevelUp`，且超时漏触时能安全撤回 `post_ascend_return` 重试。
  3. 实拍样本 `34_skill_level_up_castoria_s3.png` 回归校验正确识别并点击关闭。
- [x] `cargo test -p fgo-scene auto_raise`（14 passed, 0 failed, 1 ignored）与 `cargo build --release -p fgo-gui` 全部通过且 `fgo-scene`/`fgo-gui` 零警告。
- [x] 更新并关闭对应 Linear issue（`SAK-17`, `rc:transition-race`）。

## 5. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
