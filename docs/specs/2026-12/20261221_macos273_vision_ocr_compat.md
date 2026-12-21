# macOS 27.3 Vision OCR 兼容修复

## 1. 目标与问题
2026-12-16 本机从 macOS `27.2.1` 升级至 `27.3`（Build `26C62`）后，检查点 `9750974` 下 `fgo-scene` 出现 3 项稳定复现的 Vision OCR 回归（与 `fast_image_resize` 及 Rust 业务逻辑无关，已用独立 Swift `VNRecognizeTextRequest` 复现）：

1. `ce_bomb::tests::real_screenshots_ce_bomb_classify_base_detection_and_recommend_sync`：`1920×1080` 半透明弹窗 `06_ce_filter_scrolled.png` 在 `VNRecognizeTextRequestRevision3`（`minTextHeight=0.03`）下被误判方向并输出乱码（`U111日5 假形 ...`）；缩放到 `1280×720` 后恢复正常中文识别。
2. `formation::tests::reads_real_formation_screenshot_09`：`1×` 紧密裁剪的数值区（`y=518..598`）在 macOS 27.3 下漏读 `120级`；略扩上边距至 `y=516` 并放大 `2×` 后，Revision 2/3 均可稳定读出 `120级`。
3. `battle_recorder::tests::archer_vii_reconstructs_all_card_owners_without_replacing_initial_hud`：`final_banner` 存在三处脆性假设——波次 ROI 右边界 `985` 混入了宝箱图标导致 `1/1` 返回空串；敌方数 ROI 右边界 `990` 混入了背景拱门亮边导致 `还剩0名` 被误识为 `20座玉`；白字 `RGB >= 230` 硬阈值拼图叠加严格等于 `"战斗结束"` 对光晕与繁简字形波动敏感（macOS 27.3 返回 `战斗絹味`）。

## 2. 开源与平台方案调研
- 不全局锁定已于 macOS 15.0 标记废弃的 `VNRecognizeTextRequestRevision2`（Apple 未来可能移除，且对 `tap_0102.png` 横幅仍误识）。
- `loop_runner` 第 3 层全屏分类本就使用归一化 `720p` 帧；`ocr_image_logical` 对 16:9 高分辨率输入统一先归一化到 `1280×720` 即可消除 1080p 半透明弹窗方向误判，同时减少全屏 OCR 像素量。
- 波次 ROI 右边界复用 [ocr_rois.rs](../../../rust/crates/fgo-scene/src/ocr_rois.rs) 的无宝箱范围（`x1 <= 950`）。

## 3. 范围与非目标
- **范围**：
  - `rust/crates/fgo-scene/src/vision_ocr.rs`：`ocr_image_logical` 对大尺寸 16:9 帧归一化到 `1280×720`（复用 `fgo_device::Viewport::from_frame` / `normalize`）。
  - `rust/crates/fgo-scene/src/formation.rs`：`read_formation_slots_with_ce` 数值区上边距微调为 `516` 并改为 `2×` 放大 OCR。
  - `rust/crates/fgo-scene/src/battle_recorder/reconstruct.rs`：`final_banner` 波次 ROI 收窄至 `x1=950` 避开宝箱图标、敌方数 ROI 收窄至 `x1=970` 避开右侧背景亮边；`战 斗 结 束` 拼图改用平滑中性白亮度斜坡 + 半缩放抗锯齿，并匹配有序 3/4 简繁字形（仍以 `final_wave_empty` 为前置硬门控）。
- **非目标**：不锁定废弃 Vision revision；不改动战斗物理、策略或 `config/dex_faces/`；不引入新依赖。

## 4. 接口与状态契约
- 所有对外函数签名保持不变。
- `final_banner` 在未满足 `N/N` 与 `还剩0名/還剩0名` 时必须短路返回 `false`，且普通战斗帧（如 `tap_0024.png`）与横幅未显现帧（`tap_0099.png`、`tap_0100.png`）必须返回 `false`。

## 5. 验收标准
- [x] `fgo-scene` 全量单测 `345 passed, 0 failed`（含原 3 项失败及新增 1 项负例测试）。
- [x] `final_banner` 新增非胜利帧负例测试（`tap_0024.png`、`tap_0099.png`、`tap_0100.png`）。
- [x] `cargo test --workspace` 全绿，且不回归既有 `vision_ocr`、`ce_bomb`、`operation`、`ocr_screen`、`formation` 测试。
