# Spec: P1 — GPUI 中文输入法（IME）文本输入框

- **日期**：2026-12-09
- **分支**：`redesign`
- **范围**：`fgo-gpui/src/input.rs` 的文本输入控件
- **关联根因标签**：`rc:ocr-gap` 无关；属于新的 UI 输入能力缺口（IME 协议未接入）
- **现状证据**：
  - `input.rs` 是手写 `TextInput`，只处理 `KeyDownEvent` / `key_char`，没有实现 `EntityInputHandler`，也没有在 paint 时调用 `Window::handle_input`。
  - 配置里存在大量中文输入场景：`farm_quest_keyword`（关卡关键词）、`farm_support_servant`（指定助战，如「摩根 / 术呆 / 杀狐」）、`support_cfg.servant_names`、从者搜索。当前只能用粘贴，无法正常用拼音/五笔输入法打字。
  - gpui 0.2.2 macOS 后端已实现 `insertText:replacementRange:` 与 `setMarkedText:selectedRange:replacementRange:`（`gpui-0.2.2/src/platform/mac/window.rs:219-227`），接入协议即可获得系统 IME 候选窗与组合文本。

## 1. 目标 (Goal)

把 `fgo-gpui` 的自定义 `TextInput` 升级为符合 GPUI 输入协议的控件：支持 macOS 系统输入法（拼音等）的组合文本、候选窗定位、提交/取消；同时保留现有单行编辑、主题样式与 `TextInputChanged` 事件 API。

## 2. 开源方案调研 (Prior Art)

- **gpui 0.2.2 官方示例 `examples/input.rs`**：标准做法是实现 `EntityInputHandler`，在自定义 `Element::paint` 中调用
  `window.handle_input(&focus_handle, ElementInputHandler::new(bounds, entity), cx)`。
  `replace_and_mark_text_in_range` 维护 `marked_range` 并绘制下划线；`replace_text_in_range` 负责最终提交。
  这是同版本 crate 内的 canonical 实现，直接作为蓝本。
- **macOS NSTextInputClient 协议**：组合文本必须通过 marked text 表达；候选窗需要使用 `bounds_for_range` 返回光标/组合文本的屏幕坐标。GPUI 后端已经桥接，无需自己写 ObjC。
- **字素边界**：使用 `unicode-segmentation` 的 `grapheme_indices` 处理 Backspace/Delete，避免拆开 emoji/组合字符（官方示例同样使用）。
- **不采用自绘 NSTextField 覆盖层**：会引入 AppKit 子视图与 GPUI 坐标/焦点同步问题，且官方已有协议。

## 3. 范围与非目标 (Scope & Non-Goals)

**要改（In Scope）：**

1. `rust/crates/fgo-gpui/src/input.rs`：
   - `TextInput` 增加 `content`、`selected_range`（UTF-8 字节）、`selection_reversed`、`marked_range`（UTF-8 字节）、`last_layout`、`last_bounds`、`last_emitted`。
   - 实现 `EntityInputHandler` 全部方法；UTF-16 ↔ UTF-8 转换；`bounds_for_range` 与 `character_index_for_point`。
   - 新增 `TextElement`（`Element` 实现），在 `paint` 中注册 `ElementInputHandler`，绘制文本、占位符、光标、选区、组合文本下划线。
   - 保留 `TextInput::new`、`set_value`、`TextInputChanged`、`Focusable` 公共 API。
   - 键盘：Backspace/Delete/Left/Right/Home/End、Cmd+A/C/V/U；组合文本激活时不拦截编辑键；移除原始 `key_char` 直接追加路径，避免与平台文本输入重复。
   - 事件：只在“已提交内容”变化时 emit `TextInputChanged`；组合中的拼音不写配置。
2. `rust/crates/fgo-gpui/Cargo.toml`：新增 `unicode-segmentation = "1"`。
3. `input.rs` 纯函数单元测试（UTF-16 转换、字素边界）。

**不改（Non-Goals）：**

- 不做多行输入、富文本、水平滚动；超长文本先按现有 `overflow_hidden` 裁剪。
- 不改 `main.rs` 的表单布局、订阅逻辑或配置保存频率（每键保存仍是 P2）。
- 不改 GPUI 事件通道、AP 恢复、战斗 benchmark、`main.rs` 拆分。
- 不引入全局 action/key-binding 框架；编辑键继续走 `on_key_down`。

## 4. 接口与状态契约 (Design Contract)

### 4.1 状态

```rust
pub struct TextInput {
    content: String,
    placeholder: String,
    focus_handle: FocusHandle,
    /// UTF-8 byte range (not UTF-16); empty range = caret.
    selected_range: Range<usize>,
    selection_reversed: bool,
    /// Composition range from the IME, UTF-8 bytes.
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    /// Last value emitted via TextInputChanged, to suppress duplicate commits.
    last_emitted: String,
}
```

### 4.2 输入协议

- `EntityInputHandler` 方法按 gpui 官方示例实现：
  - `text_for_range` / `selected_text_range` / `marked_text_range`：UTF-16 范围进出。
  - `replace_text_in_range`：提交编辑（键入、粘贴、IME 提交），更新 `content`/`selected_range`，清 `marked_range`，emit 变化。
  - `replace_and_mark_text_in_range`：更新组合文本与 `marked_range`，`cx.notify()`，**不 emit**。
  - `unmark_text`：清 `marked_range`；若组合期间内容已变化且尚未提交，emit 一次（防丢失）。
  - `bounds_for_range`：基于 `last_layout.x_for_index` 返回候选窗锚点范围。
- `TextElement::paint` 每次调用 `window.handle_input(&focus_handle, ElementInputHandler::new(bounds, entity), cx)`。
- `prepaint` 使用 `window.text_style()` 生成单行 `ShapedLine`；组合区间用下划线 run；空内容显示 `placeholder`（`text_muted()`）。
- 光标用 `accent_blue()` 竖线；选区用半透明 accent tint；仅在聚焦时绘制光标。

### 4.3 编辑行为

- `key_char` 不再直接 `push_str`；所有文本输入来自平台输入协议。
- Backspace/Delete：无选区时按字素边界删除；有选区时删除选区；均调用统一提交路径。
- Left/Right/Home/End：移动光标；Shift+方向键扩展选区（若实现成本低则纳入，否则仅移动光标）。
- Cmd+A 全选；Cmd+C 复制选区；Cmd+V 粘贴（换行替换为空格）；Cmd+U 清空（保留现有快捷行为）。
- `marked_range.is_some()` 时，编辑键直接返回，交给 IME/平台处理。
- Enter/Escape/Tab 保持忽略（与现状一致）。

### 4.4 事件与外部契约

- `TextInputChanged(String)` 仅在提交后内容与 `last_emitted` 不同时 emit；`set_value` 静默更新并同步 `last_emitted`。
- `set_value` 同时清空 `marked_range`，选区置于末尾，`cx.notify()`。
- 焦点、鼠标点击定位光标：`character_index_for_point` + `last_layout`。
- 长文本无水平滚动：光标可能被裁剪；在 Non-Goals 中记录，后续单独处理。

## 5. 验收标准 (Definition of Done)

- [ ] 单测：
  - `utf16_round_trips_cjk_and_emoji`：`offset_to_utf16` / `offset_from_utf16` 对「摩根」「术呆🐱」等往返一致。
  - `grapheme_boundaries_do_not_split_emoji`：previous/next boundary 不拆开组合字符。
  - `set_value_is_silent_and_resets_selection`（若可脱离 Window 构造则加；否则记录由手动冒烟覆盖）。
- [ ] `cargo test -p fgo-gpui` 全绿（现有 3 个事件测试 + 新输入测试）。
- [ ] `cargo check --workspace --all-targets`、`cargo build --release -p fgo-gpui` 通过。
- [ ] `cargo test --workspace` 不新增失败（既有 6 个 `fgo-scene` 失败保持）。
- [ ] **手动 IME 冒烟**（必须）：
  - 在「指定助战」输入框用拼音输入「摩根」：候选窗出现在输入框附近；组合文本带下划线；回车/空格提交后配置保存。
  - 连续输入多个中文词、退格、方向键移动、Cmd+A/C/V 正常；不出现双字符或拼音落盘。
  - 鼠标点击输入框内不同位置可定位光标（或至少聚焦）。
- [ ] 说明性 diff：仅 `input.rs` + `Cargo.toml`（+ 可能的 `Cargo.lock`），不动其他模块。

## 6. 止损规则

- 同一问题连续 3 次未通过验收 → 停止并回滚到本任务开始前的 commit。
- 若 GPUI 0.2.2 的输入协议在 macOS 上无法稳定工作（候选窗不出现/组合文本丢失），回退到「保留现有输入框 + 提供粘贴按钮/剪贴板导入」的最小可用方案，并把 IME 列为上游阻塞问题。