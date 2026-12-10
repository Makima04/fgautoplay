# Feature / Fix Spec: 消除编译警告与日志系统全面中文化

> Date: 2026-12-04

## 1. 目标与问题 (Goal)
- 消除 `cargo run --release -p fgo-gui` 编译输出中的 4 处 `dead_code` 警告，实现发布构建 **0 warnings**。
- 将运行时日志系统（`logs/latest.log`、GUI「实时动态」抽屉与「运行日志」页）以及配套状态栏显示全面中文化，使每帧状态、界面、动作、停机原因与细节一目了然。

## 2. 开源方案调研 (Prior Art)
- 参考成熟桌面工具（如 MaaAssistantArknights / FGO-py GUI）的“内核枚举保持稳定英文标识符 + 展示/日志层集中本地化”架构。
- **采用思路**：保持 `fgo-scene` / `fgo-detect` 内部用于测试断言与状态机的字段（`Screen`、`TickResult.act`、`OcrScreenHit.reason`）不变，在 `fgo-gui` 新增集中式中文映射模块 `log_zh.rs`（以及礼装扫描日志前缀统一），既做到零回归破坏，又让日志与 UI 展示完全一致。
- **不采用方案**：不直接把 `fgo-scene` 内部所有 `act`/`reason` 改成中文硬编码，避免大面积修改单元测试断言和增加跨 crate 耦合。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  1. **消除 4 处编译警告**：
     - `rust/crates/fgo-battle/src/lookahead.rs`：将仅被单元测试调用的 `can_slot_fire_np_this_turn`、`candidate_plans`、`build_macro_actions`、`select_min_overflow_chargers` 加上 `#[cfg(test)]`。
     - `rust/crates/fgo-scene/src/pixel_digits.rs`：移除 `GlyphSeg` 中未读取的 `sx`、`sy` 字段。
     - `rust/crates/fgo-gui/src/theme.rs`：移除未使用的 `BORDER_STRONG` 常量。
  2. **日志系统全面中文化**：
     - 新增 `rust/crates/fgo-gui/src/log_zh.rs`：集中提供 `state_zh`、`screen_zh`、`act_zh`、`stop_reason_zh`、`detail_zh`、`format_tick_log_zh`，格式化输出为：
       `[第001帧] [战后结算] 弹窗 | 动作=确认点击(639,512) 连续=1 回合=0 267ms | 弹窗关闭按钮 识别文字=[...]`
     - 将所有日志标签统一为中文：`[初始化]`、`[日志]`、`[模板]`、`[投屏]`、`[ADB]`、`[运行]`、`[配置]`、`[错误]`、`[诊断]`、`[手动]`、`[礼装扫描]`，以及 `latest.log` 分隔头 `=== 开始新一轮运行 (...) ===`。
     - 更新 `main.rs` 的 `classify_log_color` 以匹配中文标签与战斗/停机关键词，并同步顶部状态栏、遥测条（`状态 / 界面 / 动作`）、战斗 HUD 徽章与异常停机卡片的中文显示。
     - `fgo-scene/src/mystic_code.rs` 的 `[MC_SCAN]` 改为 `[礼装扫描]`。
  3. **单元测试**：在 `fgo-gui/src/log_zh.rs` 添加中文日志格式与颜色分类单元测试。
- **不改（Non-Goals）**：
  - 不修改任何战斗决策算法、视觉识别逻辑或 FSM 转换规则。
  - 不改动与本次无关的 `fgo-detect/src/battle_vision.rs` 既有测试错误。

## 4. 接口与状态契约 (Design Contract)
- **涉及文件**：
  - `rust/crates/fgo-battle/src/lookahead.rs`
  - `rust/crates/fgo-scene/src/pixel_digits.rs`
  - `rust/crates/fgo-scene/src/mystic_code.rs`
  - `rust/crates/fgo-gui/src/theme.rs`
  - `rust/crates/fgo-gui/src/log_zh.rs`（新增）
  - `rust/crates/fgo-gui/src/worker.rs`
  - `rust/crates/fgo-gui/src/main.rs`
  - `rust/crates/fgo-gui/src/viewport.rs`
  - `rust/crates/fgo-gui/src/support_tab.rs`
  - `rust/crates/fgo-gui/src/mystic_code_ui.rs`
- **边界情况**：
  - 遇到未登记的新增 `act` / `reason` / `detail` 词条时安全回退显示原文，不丢诊断信息。
  - 保留 `score`（有值时显示 `匹配度=0.0017`，无值时省略以减少视觉噪音）与 `stop`（触发时显示 `停机=<中文原因>`）。

## 5. 验收标准 (Definition of Done)
- [ ] `cargo build --release -p fgo-gui` **0 warnings** 编译通过。
- [ ] `cargo test -p fgo-gui` 新增的中文日志格式化与颜色分类单元测试全部通过。
- [ ] `fgo-scene` 相关单元测试（含 `mystic_code`、`ocr_screen`、`map_nav`）保持通过。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
