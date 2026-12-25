# 主界面章节「下一个」徽章背景无关化与点击偏移修正

## 1. 目标与问题 (Goal)
- 订单 `a6c640a4` 推完第一特异点（奥尔良）后，主界面「下一个」徽章移动到第二特异点（`永续疯狂帝国 七丘之城`），其金色描边文字压在金色树状纹章上，导致：
  1. Vision OCR 在全图与 `2x` ROI 上漏识，在 `1x` ROI 误读为 `下六イ`；
  2. 不透明背景的 `assets/cn/chapter_next.png`（截自紫白底纹章）在金色纹章上失配（`0.2626`，误定位到 `(480,116)`）；
  3. 成员模式采用内存态 `story_progress`，章节名兜底尚未同步，最终滚动 14 次后报 `home_stuck`。
- 同时，右侧徽章（`x >= 960`，如特异点 F / 第二特异点 / 终章）使用 `x + 120` 会偏向卡片最右缘，贴近任务数圆角标。

## 2. 开源方案调研 (Prior Art)
- 标准 CV 方案（OpenCV `TM_SQDIFF_NORMED` with alpha mask）对固定 UI 精灵叠加于可变背景采用**前景透明掩码模板匹配**；本仓库 `fgo-detect/src/template.rs` 已内置零浮点整数加权 `Template` mask 支持，无需引入额外库。
- 实测 5 张不同章节纹章的真机主界面对比（`gold` + 2px 相邻深色描边前景掩码）：
  - `01_home.png`: `0.0864` → `0.0057` `@(713,593)`
  - `02_chapter.png`: `0.0000` → `0.0000` `@(713,249)`
  - `32_login_shop_home.png`: `0.2072` → `0.0187` `@(1047,421)`
  - `home_grand_duel.png`: `0.1962` → `0.0163` `@(1049,125)`
  - `33_home_septem_next.png`: `0.2626@(480,116)` → `0.0184` `@(1047,452)`
  - 非主界面负样本（`08_support` / `10_attack` / `11_result`）：`0.2600`–`0.4732`（安全间距 >14×）。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - 新增真机回归样本 `artifacts/raw/33_home_septem_next.png`。
  - 将 `assets/cn/chapter_next.png` 转为带透明背景的前景掩码 RGBA PNG（仅保留金色字/金色 `V` 箭头及 2px 内深蓝黑描边）。
  - `fgo-detect/src/probes.rs`：将 `chapter_next` 阈值由 `0.19` 收紧至 `0.08`。
  - `fgo-scene/src/loop_runner/apply.rs`：`ocr_chapter_next` 与 `tmpl_chapter_next` 统一经 `chapter_banner_tap` 计算横幅点击中心（`x >= 960` 时向左偏移）；并在滚动耗尽时接入三级逻辑兜底 `find_uncompleted_main_chapter_in_home_ocr`。
  - `fgo-scene/src/loop_runner/map_nav.rs`：新增 `find_uncompleted_main_chapter_in_home_ocr`，排除 `迦勒底之门`、`冠位戴冠战`、轮播/活动横幅（`开幕`/`举办期间`/`活动时间`/`领取见面礼`）、`-完成-` 章节与底部截断卡片，单次进入 `Home` 至多触发一次。
  - `fgo-detect` 回归测试覆盖全部 5 张主界面真机样本与负样本拒绝。
- **不改（Non-Goals）**：
  - 不修改 `find_chapter_next_in_ocr` 的宽松错字表（不引入 `下六イ` 之类脆性 OCR 补丁）。
  - 不改动 `next_node.png` 或战斗逻辑。

## 4. 验收标准 (Definition of Done)
- [ ] `fgo-detect` 回归测试验证 5 张不同章节纹章主界面均精准命中 `下一个` 且 `08_support` / `10_attack` / `11_result` 拒绝。
- [ ] `cargo test --workspace` 通过（并核对 `find_chapter_next` 耗时合理）。
- [ ] 重建 `fgo-gpui` release 后对 `127.0.0.1:5555` 真机主界面实测识别并点击进入 `第二特异点`。

## 5. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚至本次改动前状态，重新定位根因。
