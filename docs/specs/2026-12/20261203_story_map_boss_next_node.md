# Spec: 修复巴比伦尼亚 Boss 点位（如波斯湾）`STORY_MAP` `map_stuck` 卡死

## 1. 目标与问题 (Goal)
- 解决第 7 特异点 `18/22 觉醒` 在清除 `5/6` 后的 `波斯湾` 血海 Boss 地图页（[latest.log](file:///Users/makima/program/fgo_autoplay/logs/latest.log) `T451..T500`）停机报 `map_stuck` 的问题：
  1. 两张真机截图实测证实：该 Boss 节点上方的 `"下一个"` 存在周期性淡出/遮挡（第 1 张仅余 `120px` 金黄像素压在羊角尖，第 2 张 `T041` 甚至直接为 **`0px`** 完全不可见），导致 `1×` OCR、`next_node.png` 模板与 `find_next_node_tip` 连续漏检；
  2. `T450` 刚关闭奖励弹窗后，`T451`（`STORY_MAP streak=1`）首帧抢点 `(1030, 555)` 被动画吞掉；
  3. `波斯湾` 下方的 **橙红色未通关角标 `1`（`709–721px` 恒定不闪烁）+ 白色地名铭牌 `波斯湾`** 每一帧都在，但目前 Tier 3 只认 `0107_第七特异点.json` 中的 `观测所`，直接无视了带 `1` 角标的 `波斯湾`。

## 2. 开源方案调研 (Prior Art)
- **已调研项目/资料**：
  - 本仓库 Python 原型 [glow.py](file:///Users/makima/program/fgo_autoplay/fgo/detect/glow.py) 与 [nodefinder.py](file:///Users/makima/program/fgo_autoplay/fgo/detect/nodefinder.py)（颜色连通域 + 掩码模板一致校验）；
  - `AGENTS.md` Rule 4（OCR-First for Text UI）。
- **采用/借鉴的核心思路**：
  - **Tier 1（精确 `下一个` + `2×` 放大 OCR）**：保持优先命中 `"下一个"`；当 `1×` 与模板均未找到且 `streak >= 2` 时，对主地图区域做 `2×` `ocr_roi(frame, 80, 70, 1240, 540, 2)` 捕获微弱金字；
  - **Tier 2/3（记忆点名 + 橙红未通关角标 `1..9` 配对地名铭牌）**：
    - 记忆最近一次经 `"下一个"` 确认的地名（`last_map_node_name` 如 `波斯湾`）；
    - 若 `"下一个"` 彻底淡出/被 Boss 遮挡（`streak >= 3`），检测地图区（排除左下御主/任务框 `x < 500 && y > 500` 及顶栏/右菜单）内亮橙红色任务角标圆点（`1` / `2` / `3` 徽章），寻找其左下方邻近的非禁用中文地名铭牌（优先匹配 `last_map_node_name` / 未进入 `empty_progress_spots` 的铭牌），直接点击节点底座（`cy - 35` 起微调）；若误开成纯自由关卡抽屉，现有 `empty_progress_spots` 黑名单会自动关闭并跳过；
  - **首帧消抖**：`StoryMap` 首帧（`streak == 1` 且非重进）等 1 帧避免关弹窗过渡吞点击；同节点多次重试时微调 `y` 偏移（`cy - 35 / -50 / -20`）。
- **不采用某些方案的原因**：
  - 不为 `波斯湾` 或特定特异点写死坐标/地名。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `rust/crates/fgo-scene/src/loop_runner/map_nav.rs`：新增 `find_map_quest_badges(frame)` 与 `pick_badged_spot_from_boxes`（橙红角标 + 地名铭牌配对）及微调点击偏移支持；
  - `rust/crates/fgo-scene/src/loop_runner/mod.rs`：
    - `SceneRunner` 新增 `last_map_node_name: Option<String>`；
    - `Screen::StoryMap`：`streak == 1` 消抖等待；找不到 `anchor` 时先试 `2×` 主地图 OCR 找 `"下一个"`，仍无则走 Tier 3（`progress_spot` / `last_map_node_name` / `badged_spot`）。
- **不改（Non-Goals）**：
  - 不修改战斗策略与 `next_node.png` 素材文件；
  - 不改变 `MAX_MAP_RECENTER_ATTEMPTS` 与 `map_stuck` 停机保护阈值。

## 4. 接口与状态契约 (Design Contract)
- 涉及文件：`rust/crates/fgo-scene/src/loop_runner/{map_nav.rs, mod.rs, tests.rs}`。
- 兼容性边界：
  - 若地图上既无 `"下一个"`、也无带橙红角标的有效铭牌或目标节点（或已被 `empty_progress_spots` 拉黑），`recenter_attempts=2` 后仍准时触发 `map_stuck`。

## 5. 验收标准 (Definition of Done)
- [ ] 新增回归单元测试：
  - 验证橙红任务角标 + 地名铭牌检测能准确锁定 Boss/波斯湾等无 `"下一个"` 帧（跳过左下 `Final Order` `2` 徽章与 `empty_progress_spots` 黑名单）；
  - 验证 `Screen::StoryMap` 在 `streak == 1` 消抖、`1×` 漏检但存在 `波斯湾 + 橙红角标` 或 `2×` `"下一个"` 时能顺利 `tap_next`/`tap_progress_spot` 而不卡死在 `map_stuck`；
- [ ] 现有 `recenter`、`empty_spot`、`map_stuck` 单测与 `cargo build --release -p fgo-gui` 全绿。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
