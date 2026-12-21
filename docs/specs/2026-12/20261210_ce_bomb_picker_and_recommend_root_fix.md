# 自动搓丸子（CE Bomb）选卡误入素材页、状态误判与自动推荐同步修复 Spec

## 1. 目标与问题 (Goal)
- **问题现象**：执行「自动搓丸子」时卡在 `阶段1 · 搓小丸子 · 选择丸子基底` 并报 `搓丸子重试超限: pick_ce_base_slot_retry_limit(24)`（见 [latest.log](file:///Users/makima/program/fgo_autoplay/logs/latest.log) 第 8872–8934 行），实机画面停在「强化素材选择」界面并逐格误选了 16/20 张 1★ 礼装。
- **实机操作定位出的 5 个根因**：
  1. **选基底后过渡竞态连点落入素材槽（`rc:transition-race`）**：日志 `#016 pick_ce_base_slot` 点击基底列表槽位 0 `(180, 290)` 选中 `断绝 Lv.23/50` 后仅冷却 1 tick（380ms），在列表淡出/返回 `CE_ENHANCE` 主界面的过渡期 `#018` 又以旧坐标索引 1 点击了 `(360, 290)`——而 `(360, 290)` 在 `概念礼装强化&进化` 主界面恰好位于第 2 排第 1 个强化素材 `+` 槽位，直接打开了「强化素材选择」页。
  2. **基底选择页与素材选择页未区分（`rc:ocr-gap`）**：[screen_graph.rs](file:///Users/makima/program/fgo_autoplay/rust/crates/fgo-scene/src/screen_graph.rs#L845-L858) 将两个界面混同为 `NavScreen::CeEnhancePicker`。实机核对二者有明确文本区分：
     - 基底选择页（单选）：顶部提示 `通过强化，可提升概念礼装的等级`，无 `已选中: X/20` / `清除全部选择` / `决定`。
     - 素材选择页（多选）：顶部提示 `请选择作为强化素材的概念礼装`，中间有 `已选中: X/20`，右侧有 `清除全部选择` 与 `决定`。
  3. **`is_ce_base_selected` 误判已选基底为空槽（`rc:ocr-gap`）**：实机 `概念礼装强化&进化` 在已选入基底礼装后，顶部蓝条仍显示 `请选择想要强化的概念礼装`（未选基底时则显示 `请先选择想要强化的概念礼装`、左侧 `点击选择 想要强化的概念礼装` 且左上角为 `关闭`）。原 [ce_bomb.rs](file:///Users/makima/program/fgo_autoplay/rust/crates/fgo-scene/src/ce_bomb.rs#L1145-L1154) 先判 `contains_any(full_text, &["想要强化的概念礼装", "请选择想要强化"])` 返回 `false`，导致就算成功选了 `Lv.1/10` 基底也会被误判为空槽并反复重开选卡页。
  4. **选基底未利用 `筛选设定 -> 强化状况` 且未避开 `卸除` 槽（`rc:hud-misclick`）**：实机基底列表默认按 `稀有度顺序 · 降序` 排列，会把已搓过的小丸子（`Lv.15/50`）和大丸子（`Lv.23/50`）排在最前面；重新选基底时槽位 0 还会显示 `卸除` 按钮（点中直接卸下当前基底退回空槽）。而游戏 `筛选设定` 弹窗下方实测提供 `强化状况` 筛选项：`未进化` / `未强化`（阶段 1 小丸子）与 `已最大进化` / `可强化`（阶段 2 大丸子），可直接精准过滤，第 1 格即命中，无需逐格试错。
  5. **「推荐素材选择」弹窗未同步配置（`rc:ocr-gap`）**：实机 `推荐素材选择` 弹窗不仅有星级（`★1`~`★5`）与种类（`经验值礼装` 等），还直接提供 `强化状况`（`未强化` / `已强化`），未选为蓝底白字、选中为白底黑字。当前代码只点 `推荐选择 -> 执行`，未按 `CeBombConfig` 和阶段自动核对/同步弹窗按钮（实机当前默认为 `★2`+`★3`+`未强化`，`★1` 未选中且阶段 2 需要切到 `已强化`）。
- **Linear 账本说明**：当前会话 `linear_linear` MCP 尚未登录账号，待登录并确认后同步查询/登记对应 `rc:*` issue 与 `3x` 根治检查。

## 2. 开源方案调研 (Prior Art)
- **Fate-Grand-Automata (`FGA` `CEBomb`)**：
  - 核心思路：不进素材多选页逐格点卡，而是直接利用游戏内置 **Auto-Select（推荐选择）** 一键填满 20 张素材；通过外部预设好的过滤/排序顺序选基底。
  - 局限：依赖用户手动提前进强化页并手工配置筛选、排序与推荐选择条件，状态校验较弱。
- **FGO-py (`hgjazhgj/FGO-py`)**：
  - 核心思路：侧重刷本与仓库自动化清理，没有内置二阶省 QP 搓丸子状态机。
- **本项目方案取舍（macOS Vision OCR + Rust 状态机）**：
  - **选狗粮**：坚持主路径走游戏内置 **`推荐选择 -> 推荐素材选择(执行)`**（2 次点击自动填满 20 张），而不是在素材列表页逐格点击或新增底层 `long_press_drag` 多选；并利用像素亮度/色度判定自动同步 `推荐素材选择` 弹窗内的 `种类 / 稀有度 / 强化状况` 开关（同时强制关闭 `★4`/`★5`）。
  - **选基底**：结合游戏 `筛选设定 -> 强化状况` 精确过滤 + 跳过 `卸除` 槽 + 点击基底后等待画面脱离 `CeEnhanceBasePicker`，彻底消除逐格试错、竞态落入素材槽与 24 次重试超限。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `rust/crates/fgo-scene/src/screen_graph.rs`：区分 `CeEnhanceBasePicker` 与 `CeEnhanceMaterialPicker`，为 `CeEnhanceMaterialPicker -> CeEnhance` 提供退出边。
  - `rust/crates/fgo-scene/src/ce_bomb.rs`：
    1. 修复 `is_ce_base_selected` 空槽 vs 已选基底的判断。
    2. 为 `SelectBase` 增加 `awaiting_base_pick_settle` 过渡等待（点击槽位后等待退出 `CeEnhanceBasePicker` 或画面稳定），避免淡出期连点落入素材 `+` 槽位。
    3. `SelectBase` 若遇到 `CeEnhanceMaterialPicker` 立即点 `关闭` 退出；在 `CeEnhanceBasePicker` 中若识别到槽位 0 有 `卸除` 标签则跳过槽位 0。
    4. 升级基底 `筛选设定` 流程：重置 → 选目标稀有度 → 下滑勾选 `强化状况`（阶段 1：`未进化` + `未强化`；阶段 2：`已最大进化` + `可强化`）→ `决定`，并为基底挑选提供独立的翻页/点击重试计数。
    5. 升级 `推荐素材选择` 处理：在点击 `执行` 前，依据 `CeBombConfig`（`★1`/`★2`/`★3`/`经验值礼装`）和当前阶段（阶段 1 仅 `未强化`，阶段 2 `未强化`+`已强化` 或按批先吃 `已强化`）自动点击未对齐的选项按钮（并强制确保 `★4`/`★5` 处于未选中状态）。
  - `artifacts/raw/ce_bomb/`：保存本次实机采样的代表性 PNG 样本用于离线单测/回归校验。
- **不改（Non-Goals）**：
  - 不在 `fgo-device` 新增 `long_press_drag` 原语（`推荐选择` 已能一键满选 20 张素材，无需在素材网格长按拖动）。
  - 不修改 `auto_raise`、`fgo-battle` 及 `fgo-gpui` 面板布局（仅视需要微调引导文案，若不需要可不动）。

## 4. 接口与状态契约 (Design Contract)
- **涉及文件**：
  - `rust/crates/fgo-scene/src/screen_graph.rs`
  - `rust/crates/fgo-scene/src/ce_bomb.rs`
  - `artifacts/raw/ce_bomb/*.png`
- **ScreenGraph 区分契约**：
  - 满足 header `"概念礼装强化"` 且出现 `"请选择作为强化素材"` / `"已选中"` / `"清除全部选择"` / `"强化用素材选择"` → `NavScreen::CeEnhanceMaterialPicker`。
  - 满足 header `"概念礼装强化"` 且出现 `"持有概念礼装"` / `"所持概念礼装"` / `"选择概念礼装"` / `"通过强化，可提升概念礼装的等级"` / `"筛选"`（且非素材页）→ `NavScreen::CeEnhanceBasePicker`（或保留 `CeEnhancePicker` 作为基底页、新增 `CeEnhanceMaterialPicker` 避免破坏现有外部引用）。
- **`is_ce_base_selected` 契约**：
  - 含 `"请先选择想要强化"` 或 `"点击选择"` → 返回 `false`。
  - 否则含 `"重新选择"` 或 `parse_left_level_pair(boxes).is_some()` 或 `"无法继续强化"` → 返回 `true`。
  - 含 `"推荐选择"` / `"强化所需量子"` 但无上述空槽特征时保持兜底 `true`。
- **基底选卡竞态契约**：
  - 在 `CeEnhanceBasePicker` 点击某槽位后置 `base_pick_settle_ticks = 3`（等待退出选卡页）；若收到 `CeEnhance` 则立即切换 `FeedFodder` 并清零 `base_pick_settle_ticks`；只有持续停留在 `CeEnhanceBasePicker` 且画面稳定后才尝试下一槽位。
- **`推荐素材选择` 自动同步契约**：
  - 通过按钮框/固定 ROI 内部区域的亮白像素占比（选中态为白底黑字，未选态为深蓝底白字）判断开关状态，每 tick 最多矫正 1 个状态偏差并进入短冷却，全部对齐后点击 `执行`；`★4`、`★5` 若呈选中白底态必须优先点击取消。

## 5. 验收标准 (Definition of Done)
- [ ] 新增/更新单元测试并通过：
  - `classify_nav_screen` 准确区分 `CeEnhance`、`CeEnhanceBasePicker`、`CeEnhanceMaterialPicker`。
  - `is_ce_base_selected` 对实机已选基底（含蓝条 `请选择想要强化的概念礼装`）返回 `true`，对空槽（`点击选择`/`请先选择想要强化的概念礼装`）返回 `false`。
  - `SelectBase` 误入 `CeEnhanceMaterialPicker` 时点击 `关闭` 退出，绝不点击素材格子。
  - 点击基底槽位后处于过渡等待期间，不会连点下一槽位误入素材槽。
  - `推荐素材选择` 弹窗能根据配置和阶段同步按钮并强制关闭 `★4`/`★5`。
- [ ] 使用 `artifacts/raw/ce_bomb/` 真机截图样本完成离线识别与状态机回归测试。
- [ ] `cargo test --workspace` 全通过且无新增编译警告；实机验证至少完成 1 轮小丸子强化循环。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
