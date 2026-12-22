# Spec: 通用暗遮罩新手教程聚光灯识别与点击 (Tutorial Spotlight)

> 2026-12-22 · 状态：已实现并打包（待实机重启复测）· Linear：`SAK-83` · 根因标签：`rc:ocr-gap` + `rc:battle-vision`

## 1. 目标与问题 (Goal)
- 新建小号在特异点 F 序章（`Battle:Anim` / 回合 2）卡在「从者拥有各种「技能」 / 不同的技能有不同的效果 / 请点击图标发动技能」暗遮罩引导界面，连续等待 198 帧后触发 `unknown_limit` 停机（见 [meta.json](file:///Users/makima/program/fgo_autoplay/artifacts/regression/1797921688_unknown/meta.json)、[frame.png](file:///Users/makima/program/fgo_autoplay/artifacts/regression/1797921688_unknown/frame.png)）。
- 上一次提交 `c91e099` 已修复地图引导（[22_tutorial_spotlight_map.png](file:///Users/makima/program/fgo_autoplay/artifacts/raw/22_tutorial_spotlight_map.png)），实机 `[T001]` 已成功通过；但该实现存在 3 个结构性缺口：
  1. **FSM 白名单缺口**：`FlowState::InBattle(_)` 禁止 `Screen::Banner`（[fsm.rs](file:///Users/makima/program/fgo_autoplay/rust/crates/fgo-scene/src/fsm.rs#L241-L248)，且由单测 `fsm.rs:393` 保护），导致挂载在 `match_banner` 里的引导识别在战斗阶段永远不生效。
  2. **文案耦合**：仅匹配 `标有下一步的地标` / `来进行下一个剧情任务`，无法覆盖战斗技能、攻击、指令卡、宝具、选敌等其他新手引导。
  3. **方向假设**：硬编码箭头向右偏移 `x1 + 150, cy`，在战斗技能引导中箭头改为**向下**指向玛修 2 技能 `(163, 573)`，右偏会点空。

## 2. 开源方案调研 (Prior Art)
- **Fate-Grand-Automata (FGA)** 与 **FGO-py**：两者均明确**不自动化**特异点 F 强制新手引导，建议用户手动完成序章引导后再启动周回脚本。
- **本方案取舍**：本项目支持新号/主线推图（`MainStory`），若逐条补写文案会陷入反复补丁；因此改为**单一通用物理信号检测（暗遮罩 + 青色双箭头方向几何 + OCR 引导语）**，避免硬编码章节名、关卡名或单一教程文案。
- **不采用的方案**：不放宽 `FlowState::InBattle(_)` 对 `Screen::Banner` 的禁用限制，以免右上角 `×` 误识别打断正常战斗。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - 在 `fgo-detect` 新增纯像素几何检测模块 `detect_tutorial_spotlight(frame)`：识别全屏暗遮罩与高亮青色双箭头连通域，推断朝向（右 / 下 / 左 / 上），并在箭头前方高亮镂空区计算目标点击点。
  - 在 `fgo-scene` 提取共享 `match_tutorial_spotlight(boxes, full_text, frame)`，同时接入 `match_banner`（非战斗）与 `match_dialog`（含 `DialogScope::InBattle`），**保持 `Screen::Banner` 在战斗状态仍被禁止**。
  - 在 `ocr_screen/mod.rs` 允许强证据的暗遮罩引导绕过 `is_battle_modal` 屏蔽（覆盖后续可能出现的 `请选择对象` 技能选人引导）。
  - 保存 `1797921688_unknown/frame.png` 为 `artifacts/raw/23_tutorial_spotlight_battle_skill.png` 回归样本，并用合成用例与全量 `artifacts/raw/` 负样本验证零误触。
- **不改（Non-Goals）**：
  - 不改动战斗求解器、模拟器、`battle_exec` 常规出牌/放技能逻辑。
  - 不放宽 `Screen::Banner`、`Screen::EmptySpot`、`Screen::FriendRequest` 在 `InBattle` 状态下的 FSM 限制。
  - 不新增针对具体从者或关卡的硬编码坐标（如玛修 2 技能坐标）。
  - 不改动 `unknown_limit` 与 `Battle:Anim` 的重探针节流周期（每 4 帧已可及时命中）。

## 4. 接口与状态契约 (Design Contract)
- 涉及文件：
  - `rust/crates/fgo-detect/src/tutorial.rs`（新增）及 `lib.rs` 导出。
  - `rust/crates/fgo-scene/src/ocr_screen/mod.rs` 与 `dialog.rs`（将现有 `match_tutorial_spotlight` 迁移为共享检测，接入 `Dialog` + `Banner`）。
  - `rust/crates/fgo-scene/src/ocr_screen/tests.rs` + `artifacts/raw/23_tutorial_spotlight_battle_skill.png`。
- **实测样本基线（1280×720 逻辑帧）**：

  | 样本 | `lum<30` 占比 | `lum p50` | 青色双箭头连通域 bbox | 方向 | 期望目标区域 |
  | --- | ---: | ---: | --- | --- | --- |
  | `22_tutorial_spotlight_map.png` | 0.85 | 5.9 | `(448,328)-(532,444)` | Right | 地标 `(560..720, 320..450)` |
  | `1797921688_unknown/frame.png` | 0.84 | 9.7 | `(108,480)-(224,568)` | Down | 2 技能 `(133..193, 543..603)`（标准中心 `(163, 573)`） |
  | 其他 `artifacts/raw/` 最暗负样本（`09_spot_completed_free_only.png` / `12_result.png`） | 0.66 / 0.65 | 19.6 / 14.7 | 无 | — | 拒绝 |

- **判定契约（双信号缺一不可）**：
  1. **像素条件**（`frame = Some(img)`）：`dark_frac(lum < 30) >= 0.72` 且 `lum p50 <= 14.0`。
  2. **OCR 引导语**：包含 `请点击`（排除 `请点击游戏界面`、`请点击「强化」按钮`）或现有地图提示词（`标有下一步的地标`、`来进行下一个剧情任务`），或存在 `点击` 标签 + 有效青色双箭头连通域。
  3. **方向与落点**：
     - 检测满足 `b > 170 && g > 130 && r < 110 && (b - r) > 100` 的最大双箭头连通域（4× 降采样聚类，过滤过小文字描边与长条血条）。
     - 若存在 `点击` OCR 框，优先用「`点击` 中心 → 箭头中心」主轴向量确定方向（Right/Down/Left/Up）；否则用箭头包围盒宽高比与半区密度分布推断。
     - 沿指向方向从箭头前沿取高亮镂空区质心（或受限偏移）作为点击点；无可靠锚点时返回 `None`，绝不盲点。
  4. **无帧回退（仅合成单元测试）**：`frame = None` 时保留现有 `下一个`/`NEXT`/`点击` 锚点规则，仅匹配明确教程提示词。
  5. **防死循环**：复用 `apply.rs` 现有 `Screen::Dialog` 的 `dialog_same_sig_streak >= DIALOG_STUCK_LIMIT` 停机保护；不修改 `FlowState` 状态机转移。

## 5. 验收标准 (Definition of Done)
- [x] `fgo-detect` 单测验证两张真实截图（`22_tutorial_spotlight_map.png` → Right、`23_tutorial_spotlight_battle_skill.png` → Down）落点分别命中地标与 `(133..193, 543..603)`。
- [x] `fgo-detect` 遍历 `artifacts/raw/` 全部非引导截图断言 `detect_tutorial_spotlight` 零误触（含 `12_result.png`、`07_quest.png`、`chaldea_gate/09_spot_completed_free_only.png`）。
- [x] `fgo-scene` 单测验证 `23_tutorial_spotlight_battle_skill.png` 在 `FlowState::InBattle(BattlePhase::Animating)` 与 `SkillPlanning` 下识别为 `Screen::Dialog`（非 `Screen::Banner`），且 `fsm.rs:393` 断言保持不变。
- [x] 合成测试覆盖无锚点返回 `None`、`请点击游戏界面` 与 `请点击「强化」按钮` 不误触、以及左/上方向箭头几何。
- [x] `cargo test --workspace` 全部通过，`cargo check -p fgo-gpui` 无新增警告，重新打包 `dist/FGA.app` 并核对 SHA-256。

## 7. 实机二轮迭代（SAK-83，2026-12-22）
- 实机复测结果：`abcb74e` 已自动通过战斗技能（`T001`）、选目标/确认（`T002`/`T003`）及战斗速度切换（`T098`），随后暴露 3 个共性缺口：
  1. **文案白名单漏判**：战斗速度引导文案为「可将战斗速度切换为高速模式」，无 `请点击` 等词。改为「暗遮罩 + 青色双箭头 + 短 `点击` OCR 标签」三信号即触发，移除文案白名单（仅保留 `请点击游戏界面`、`请点击「强化」`、`点击屏幕` 排除词）。
  2. **多箭头指令卡落点过浅**：[24_tutorial_spotlight_command_cards.png](file:///Users/makima/program/fgo_autoplay/artifacts/raw/24_tutorial_spotlight_command_cards.png) 同时出现 3 个 `vv` 箭头指向 3 张指令卡（且蓝色 Arts 卡边框距离 `点击` > 300px）。新增 `detect_tutorial_spotlights` 返回全部并列目标并在 `apply.rs` 轮询；亮区扫描需连续 2 段暗区（16px）才终止，`depth >= 140` 的高卡面取 `sd + (depth / 2).min(96)`，将落点从 `(140, 397..422)` 顶部 `20%` 徽标下移至卡面主体 `(140/390/646, 484)`。
  3. **浮动箭头绕过防死循环**：`apply.rs` 将单箭头引导签名粗化至 80px 网格、多箭头按 `(reason, spots_len)` 聚合，并忽略浮动帧差，累计 12 次未退出即触发 `dialog_stuck`。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到 `c91e099`，重新定位根因。
