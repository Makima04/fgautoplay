# Spec: 战斗数值 HUD 合批长条图单次 Accurate(en-US) OCR 与消除重复识图

## 1. 目标与问题 (Goal)
解决战斗回合中因串行单块 Vision OCR + `probe_vision` / `raw_vision` 重复建视图导致的严重识图延迟（单回合累计发起 ~40~50 次同步 `Accurate(zh+en)` Vision 请求，单次 `from_vision()` 即耗时中位数 `170.3ms`，`begin_turn` + `step_battle_skill` 合计超 `500ms`）：
- `loop_runner/mod.rs:1443-1489`（`begin_turn`）：`ocr_stage_pair_roi` + `raw_vision` 读 6 项后 `drop` 丢弃，紧接着 `vision` 在同一帧重跑 7 次 OCR（共 14 次）。
- `battle_exec.rs:236-305`（`step_battle_skill`）：`ocr_stage_pair_roi` + `probe_vision` 读 3 项后 `drop` 丢弃，紧接着 `vision` + `from_vision()` 重跑 12 次 OCR；若选出 `SaveAll`，直落第 461 行同一帧又重跑 4 次 OCR。
- `battle_exec.rs:621-654`（`step_battle_command`）与 `loop_runner/mod.rs:989`（HUD 快照）亦各自串行多次调用 `Accurate(zh+en)`。

## 2. 开源方案调研与实测 (Prior Art & Benchmark)
- 计算机视觉工程中对多 ROI 固定排版 HUD 的通用优化是 **Texture Atlas / Strip Batching**（单次推理摊薄模型调度起步价）。
- 本机实测（3 张实机图 `artifacts/raw/10_attack.png`、`logs/test_before.png`、`logs/test_after_skill.png`，11 个纯数字 HUD ROI）：
  - 现状 11× 串行 `Accurate(zh+en)`：`231.1ms ~ 309.7ms`，且紧边单图存在首位数字截断（`14,084 → 4.084`、`9,399 → 9,99`、`1/3 → 113`）。
  - 9× GCD 多线程并发：`144.2ms`（Apple Vision 底层 ANE/GPU 调度锁导致并发收益低）。
  - **1× 垂直长条图 `Accurate(en-US)`（固定行高 + 12px 黑底留白）**：稳态 **`48.1ms ~ 49.3ms`（提速 5 倍）**，3 张实机图全部 30/30 个 HP/NP/波次槽位 **100% 精准无误**（留白反而根治了紧边首位 `1` 被裁的问题）。
- `wave_remaining` 含汉字 `"还剩N名"`，保持走中文识别，不混入 `en-US` 条带。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  1. `native/vision_ocr.m` 新增 `fgo_vision_ocr_accurate_en_rgba`（`VNRequestTextRecognitionLevelAccurate` + `@[@"en-US"]` + `min_text_height = 0.01f`）。
  2. `vision_ocr.rs` 新增 `BattleNumericHudOcr` 与 `read_battle_numeric_hud_batched(frame, rois, mode, include_bottom_hud)`：将纯数字 ROI（全量 11 个：敌血×3、我血×3、我NP×3、波次、暴击星；或顶栏 4 个：敌血×3、波次）按固定行高 + 边距拼成垂直长条图，单次调用 `Accurate(en-US)` 并按 `cy / row_stride` 精确分桶解析；仅当 `stage_pair` 区域存在亮字且条带未解析出时回退 `ocr_stage_pair_roi`。
  3. `FrameBattleVision` 增加 `.with_numeric_hud(hud)`（且 `fallback_np` 在 `get_field_servant_np` 读取时动态生效，与调用顺序无关）。
  4. 删除 `battle_exec.rs` 中的 `probe_vision` 与 `loop_runner/mod.rs` 中的 `raw_vision`，在 `begin_turn`、`step_battle_skill`（含 `SaveAll` 同帧复用与 `pre_vision`）、`step_battle_command`（顶栏 4 ROI 合批）与 HUD 快照 5 处全部切换为单次合批读数。
- **不改（Non-Goals）**：
  - 不修改 `fgo-battle` 策略逻辑、不修改 `wave_remaining` 中文增援逻辑、不修改 `ocr_rois.rs` 现有坐标配置。

## 4. 接口与状态契约 (Design Contract)
- 涉及文件：`rust/crates/fgo-scene/native/vision_ocr.m`、`rust/crates/fgo-scene/src/vision_ocr.rs`、`rust/crates/fgo-scene/src/loop_runner/battle_vision.rs`、`rust/crates/fgo-scene/src/loop_runner/battle_exec.rs`、`rust/crates/fgo-scene/src/loop_runner/mod.rs`。
- 非 macOS 平台安全回退返回空 `BattleNumericHudOcr`；空白合成测试帧跳过 `stage_pair` 多余回退 OCR。

## 5. 验收标准 (Definition of Done)
- [x] 新增回归测试 `batched_strip_numeric_hud_reads_all_real_battle_screenshots_accurately`：在 `artifacts/raw/10_attack.png`、`logs/test_before.png`、`logs/test_after_skill.png`（720p 与原生 1080p）上校验全部敌血、我血、我 NP 与波次均精确解析，实测 `--release` 11-ROI 条带稳态 `36.4ms ~ 45.3ms`、4-ROI 顶栏条带 `19.6ms`。
- [x] 新增回归测试 `frame_battle_vision_with_numeric_hud_respects_fallback_np_order_independently`：校验 `.with_numeric_hud` 与 `.with_fallback_np` 任意调用顺序行为一致，且 `BattleCommand` 下跳过被指令卡遮挡的底部 OCR。
- [x] `cargo test -p fgo-scene --lib vision_ocr`（6/6）、`loop_runner::battle_vision`（2/2）、`loop_runner::tests`（全部战斗相关 50/50 通过，仅余既有无关地图测试 `empty_spot_blacklists_stale_progress_spot_and_allows_recenter`），`cargo check --workspace` 与 `cargo check -p fgo-gui` 零新增警告。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚。
