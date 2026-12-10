# Spec: QuestDetail 顶卡标题精准同步 & 助战像素技能识别与方案 A 筛选

> 日期：2026-12-06 | Linear：`problem:root-fix` (`rc:ocr-gap` / `rc:hud-misclick` / `rc:fixed-threshold`)

## 1. 目标与问题 (Goal)
解决 `logs/latest.log`（2.1 永久冻土帝国实测）中暴露的两个高频 P0 问题：
1. **主线进度劫持与抽屉误点**：`QuestDetail` 半透明背景透出大地图据点名（如 `雅嘎·莫斯科`、`雅嘎·斯摩棱斯克`），而 `sync_from_quest_detail_ocr` 拼接了右半屏 `x>=480, y>=70`（62% 屏幕面积）做子串匹配且只按游标距离排序，导致进度被 2 字关卡 `4/26 雅嘎` 永久劫持，进而让 `find_target_quest_in_detail_ocr` 误点下方背景退出抽屉；同时 `第N节` 兜底盲算 `sec_num - 1` 在含 `intro/outro` 与拆节的章节（如 Lostbelt No.1 `第20节 激荡的大地` 实际 `idx=23`）跳错游标。
2. **助战技能频繁 `sk?`/`10-0-10`、每页 4.5s 慢读、以及僵硬 2 轮 `lv120+np5` 跳过强力打手**：
   - `NativeSupportOcr` 每页跑 16~19 次串行 `zh-Hans Accurate` Vision OCR（4.5~5s/页），且第 3 技能槽 `x0=920` 左切 2px（实际数字起于 `x=918..921`），Vision 对花哨图标上 `12px` 白字黑边数字极易漏读（实测 `08_support.png` 的 `6/5/3` 漏掉两格、整条兜底为空）；
   - 边缘半截行（顶边裁等级 `ay<252`、底边裁技能 `ay>657`）未显式标记；
   - Vision 单字错字（如 `伊吹童子 -> 伊吹童于`）直接导致 `lookup_servant_id_by_ocr` 漏认；
   - 选人阶段硬刷 2 轮等待严格 `lv==120 && np==5`，白白跳过 `U-奥尔加玛丽 lv118/np5`，2 轮后又无记忆降档乱抓弱卡。

## 2. 开源方案调研 (Prior Art)
- **已调研项目**：`Fate-Grand-Automata/FGA`（Android OpenCV 模板匹配 + Support 滚动检测）、`hgjazhgj/FGO-py`（白字黑边二值化模板读数字 + 固定步长滚动）、`PaddleOCR/RapidOCR`。
- **采用的核心思路**：
  1. **职责分层（像素小数字 vs 中文文本行）**：固定字体 `12px` 白字黑边技能数字走仓库已有纯 Rust `pixel_digits`（`<0.1ms`，零彩色图标干扰），辅以预处理 `fast_digits` 兜底；中文姓名/宝具/等级并入 **1 次** `x=65..1040` 主 Vision OCR，把每页耗时从 4.5s 压至 `<0.5s`；
  2. **闭集词典 1 字编辑距离容错**：利用 447 从者闭集表吸收 Vision 单字形近错字（如 `伊吹童于 -> 伊吹童子`），无需引入 30MB ONNX 模型；
  3. **QuestDetail 顶卡深蓝标题条精准锚定 + 完全匹配优先**，彻底隔离半透明底图据点牌。
- **不采用的方案**：不整体替换为 PaddleOCR/RapidOCR ONNX（不解决 ROI/半截行/裁偏问题，且增加打包体积与 CoreML 兼容成本）；不引入从者 ID 硬编码战斗规则。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `rust/crates/fgo-scene/src/story_progress.rs`：`sync_from_quest_detail_ocr`、`find_target_quest_in_detail_ocr`、`match_known_main_quest_in_drawer` 顶卡标题条聚焦、完全匹配优先、背景据点超串拦截、以及跳过 `intro/outro`/连续同名拆节的真实 `第N节` 映射。
  - `rust/crates/fgo-scene/src/pixel_digits.rs`：新增 `pixel_skill_level_roi`（白字黑边识别技能等级 `1..=10`，严格过滤图标底边与 1px 噪线）。
  - `rust/crates/fgo-scene/src/vision_ocr.rs`：单次 `x=65..1040` 主扫直接拿姓名/宝具/等级（修复 `"150100/100"` 等前缀粘连等级解析 + `"从者 南丁格尔"` 合并框兜底）；技能槽校正为 44px 步长 `[(828,862),(872,906),(916,950)]`、`y=ay+46..ay+63`，优先走 `pixel_skill_level_roi`，未命中才降级 `fast_digits`；边缘裁切行跳过无效放大 OCR。
  - `rust/crates/fgo-battle/src/skill_effects.rs` & `rust/crates/fgo-scene/src/support.rs`：闭集 `>=3` 字 1-edit 容错匹配；清理“助战 1.5s 技能轮播”误导注释；`SupportRow::is_edge_clipped()`；方案 A `is_instant_pick_carry`（`lv>=115 && np>=5 && sc>=SMART_PICK_THRESHOLD`）；默认滑动步长调优至 `340px`（`610->270`）避免跳过中屏完整区。
  - `rust/crates/fgo-scene/src/loop_runner/mod.rs` & `map_nav.rs`：方案 A 最多 1 次严格刷新 + 记录本轮全场最高分 `support_best_seen_score`（防止刷新后首屏抓弱卡），边缘裁切行清晰日志标注。
- **不改（Non-Goals）**：不修改战斗策略 `lookahead.rs`、伤害校准、编队界面轮播或 `fgo-gui` 前端布局。

## 4. 接口与状态契约 (Design Contract)
- `StoryProgressTracker`：
  - `sync_from_quest_detail_ocr` 仅采信顶卡标题区（`cx∈[700,1180], cy∈[112,230]`）单框匹配：Exact Match (`rank 0/1`) > 最长子串匹配（且拒绝已知地图据点名超串与 `·` 截断据点后缀）> 顶卡左侧节号区（`cx∈[480,780], cy∈[165,265]`）按真实节号解析 `resolve_section_index`。
  - `find_target_quest_in_detail_ocr` / `match_known_main_quest_in_drawer` 同样要求 `cx∈[700,1180]`，优先精确匹配，并拒绝背景据点超串（如 cursor=`雅嘎` 时拒点 `雅嘎·莫斯科`）。
- `pixel_digits::pixel_skill_level_roi(frame, x0, y0, x1, y1) -> Option<u32>`：返回 `1..=10`，耗时 `<0.1ms`/槽。
- `SupportConfig` & `SceneRunner`：
  - 方案 A：`is_instant_pick_carry` 接受 `lv >= 115 && np >= 5 && score >= SMART_PICK_THRESHOLD`；
  - `strict_carry_pass = support_refreshes < max_list_refresh.min(1)`（最多刷 1 轮）；
  - `SceneRunner.support_best_seen_score: i32`：在 Pass 0 记录见过的最高合格分，Pass 1 未到底前门槛动态抬高至 `SMART_PICK_THRESHOLD.max((best_seen - 10).min(225))`，离开 `Support` 界面时重置为 `0`。
  - 非 macOS 平台保留 `SupportOcr` mock/trait 兼容。

## 5. 验收标准 (Definition of Done)
- [x] `story_progress` 回归单测：2.1 `激荡的大地` + 半透明背景 `雅嘎·莫斯科`/`·莫斯科` 不被 `4/26 雅嘎` 劫持；`第20节` 精确映射到 `idx=23`；`find_target_quest_in_detail_ocr` 拒点背景 `雅嘎·莫斯科`。
- [x] `pixel_digits` & `vision_ocr` 真图回归单测：`artifacts/raw/08_support.png` 精准读出 Row1 Robin `[5, 3, 0]` / Lv.50、Row2 Liz `[6, 5, 3]` / Lv.55（且 1-edit 自动将 `伊丽莎自。巴托里` 还原为 `#18`）、Row3 Nightingale 合并姓名与边缘裁切状态，且技能识别 `<10ms`。
- [x] `skill_effects` & `support` 单测：`伊吹童于 -> #355` 闭集 1-edit 纠错且 2 字名不误配；`lv118/np5` 满足 `is_instant_pick_carry`。
- [x] `loop_runner` 单测：方案 A 最多 1 轮严格刷新 + 跨刷新高分记忆阻止 Pass 1 首屏乱抓弱卡。
- [x] `cargo test -p fgo-battle --lib resolves_live_party_from_bottom_bar_ocr` 与 `cargo test -p fgo-scene --lib`（176 passed，新增用例全过、零新增回归），`cargo check --workspace --all-targets` 通过且无新增警告。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
