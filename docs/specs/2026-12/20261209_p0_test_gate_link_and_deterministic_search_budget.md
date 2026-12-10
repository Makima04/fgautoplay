# Spec: P0 测试门禁修复 — VideoToolbox 静态库链接 + Lookahead 确定性搜索预算

- **日期**：2026-12-09
- **分支**：`redesign`
- **范围**：`fgo-device` 构建链路、`fgo-battle` lookahead 搜索预算与测试、workspace 测试门禁
- **关联根因标签**：`rc:fixed-threshold`（wall-clock 预算导致搜索结果随机器负载变化）；构建链路问题暂无既有 Linear 标签
- **现状证据**：
  - `cargo test --workspace --lib` → `fgo-device` 测试二进制链接失败：`Undefined symbols: _OBJC_CLASS_$_NSConstantIntegerNumber`。原因：`native/vt_decoder.m:226-229` 新增的 `@{}` / `@(...)` / `@YES` 在链接期需要 Foundation 符号，而 `build.rs:9-13` 只链接了 CoreFoundation / CoreMedia / CoreVideo / VideoToolbox / Accelerate。
  - `cargo test -p fgo-battle --lib` → **102 passed / 2 failed**：
    - `single_turn_lookahead_runs_within_realtime_budget`：实测 **422–424ms**，断言 `< 250ms`（`lookahead/tests.rs:115`）。新 `SEARCH_BUDGET_MS = 400`（`lookahead/mod.rs:641`）加上终局复核开销后，该断言必然失败。
    - `lookahead_discovers_drain_refill_burst_chain_on_high_threat_boss`：**单独运行通过，全量并行运行失败**。说明 wall-clock 预算在 CPU 竞争下提前截断搜索，候选集随负载变化，违反确定性验证原则。

## 1. 目标与问题 (Goal)

让 `cargo test --workspace` 恢复全绿且可重复：

1. 修复 `fgo-device` 测试二进制因 ObjC 字面量缺少 Foundation 导致的链接失败。
2. 把 lookahead 的搜索截断从「wall-clock 优先」改为「确定性节点计数优先」：测试固定使用节点预算，生产继续保留 400ms 时间预算作为线上保险。
3. 用节点预算断言与重复性测试替换机器负载敏感的 250ms 耗时断言，并让 fixture 缺失场景可预期地跳过。

**不改变生产搜索质量**：本单不调整任何评分、bucket 宽度、heuristic 或候选数量。

## 2. 开源方案调研 (Prior Art)

- **本仓库既有结论**：`20261206_lookahead_timer_and_legacy_cleanup.md` 已确认搜索预算只应计量纯 Rust 搜索，感知 I/O（Vision OCR）不得计入；本次沿用，不再改 OCR 计时。
- **标准游戏 AI（Stockfish / AlphaZero / Leela Chess Zero / MCTS）**：可复现对局与回归测试使用**节点数 / simulation 数**预算；wall-clock 仅作为线上时间管理。本次采用同一分层：节点预算保证确定性，时间预算只做线上保险。
- **Rust 基准实践（criterion / iai-callgrind）**：wall-clock 断言在 CI/并行测试中天然抖动，不适合作为门禁；确定性基准应统计工作量或指令数。本次先落节点计数；指令级 benchmark 留作后续独立 spec。
- **Apple ObjC 字面量链接**：`@(...)`、`@YES`、`@{}` 在链接期需要 Foundation 中的 `NSConstantIntegerNumber` / `NSDictionary` 符号，标准修复是 `cargo:rustc-link-lib=framework=Foundation`。备选方案是退回 `CFDictionaryCreate` / `CFNumberCreate` 纯 C 路径。
- **同仓库测试惯例**：现有 fixture 测试普遍使用 `if !path.is_file() { return; }` 早退（如 `formation.rs:1479`、`mystic_code.rs:438`），本次沿用该约定。

## 3. 范围与非目标 (Scope & Non-Goals)

**要改（In Scope）：**

1. `rust/crates/fgo-device/build.rs`：链接 `Foundation` framework；若仍缺符号再补 `objc`。若两者都无法解决，则回退 `vt_decoder.m` 的 ObjC 字面量为 `CFDictionaryCreate` / `CFNumberCreate` 纯 C 实现。
2. `rust/crates/fgo-device/src/vt.rs`：新增 macOS-only FFI 冒烟测试（null retain/release 为 no-op），确保测试二进制实际引用并链接该静态库。
3. `rust/crates/fgo-battle/src/lookahead/mod.rs`：
   - 新增 `SearchLimits` / `SearchStats` 与 `with_search_limits()`；
   - `search_atomic_skill_plan` 在每次昂贵子节点 rollout 前检查节点上限，深度入口同时检查节点/时间上限；
   - 生产默认：`time_budget_ms = 400.0`、`max_nodes = 4096`（安全上限，正常搜索不会触发）；
   - `#[cfg(test)]` 下 `LookaheadPolicy::new()` 默认使用确定性预算（`time_budget_ms = f64::INFINITY`，`max_nodes = 2048`，实测校准）。
4. `rust/crates/fgo-battle/src/lookahead/tests.rs`：替换耗时断言，新增确定性/重复性测试，保留一个 `#[ignore]` 的 release wall-clock smoke。
5. 测试门禁：workspace 全绿、连续 3 次全量、并行 3 份 `fgo-battle` 测试全绿；fixture 缺失时测试早退（核查现有 guard，缺失处补齐）。

**不改（Non-Goals）：**

- 不调整搜索权重、bucket 宽度、`pre_drain_charge_progress` / `post_drain_refill_ready` 或卡牌候选数量（策略质量另开 benchmark spec）。
- 不改 `select_cards` 的 Phase-2 预算（P1 性能项）。
- 不改 GPUI / IME / 事件通道 / AP 恢复逻辑。
- 不新增 CI workflow（本地门禁转绿后单独提交）。
- 不改 `cargo test --release` 发布流程，不新增 iai-callgrind 依赖。

## 4. 接口与状态契约 (Design Contract)

### 4.1 涉及文件

- `rust/crates/fgo-device/build.rs`
- `rust/crates/fgo-device/native/vt_decoder.m`（仅在 Foundation 方案失败时回退）
- `rust/crates/fgo-device/src/vt.rs`
- `rust/crates/fgo-battle/src/lookahead/mod.rs`
- `rust/crates/fgo-battle/src/lookahead/tests.rs`

### 4.2 新增 API（向后兼容，仅追加）

```rust
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SearchLimits {
    /// Wall-clock 上限；`f64::INFINITY` 表示禁用时间截断。
    pub time_budget_ms: f64,
    /// 昂贵子节点 rollout 的硬上限；`0` 视为 `1`。
    pub max_nodes: usize,
}

impl Default for SearchLimits {
    fn default() -> Self {
        // 生产默认：保持现有 400ms 预算，节点上限仅作为安全阀。
        Self { time_budget_ms: 400.0, max_nodes: 4096 }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SearchStats {
    pub expanded_nodes: usize,
    pub depth_reached: usize,
    pub stopped_by_time: bool,
    pub stopped_by_nodes: bool,
}

impl LookaheadPolicy {
    pub fn with_search_limits(mut self, limits: SearchLimits) -> Self;
    pub fn search_limits(&self) -> SearchLimits;
    pub fn last_search_stats(&self) -> SearchStats;
}
```

### 4.3 预算语义

- **节点计数单位**：`search_atomic_skill_plan` 内每一次 `evaluate_atomic_sequence_with_probe(..., fast_k, ...)` 子节点 rollout 计 1 个节点（即当前 `lookahead/mod.rs:923` 附近的昂贵循环）。
- **截断位置**：深度入口与每次子节点 rollout 前检查；命中 `max_nodes` 时设置 `stopped_by_nodes = true` 并 `break 'layer`；命中时间上限时设置 `stopped_by_time = true`。两者同时满足时以先检查到的为准。
- **终局复核**：Top-5 finalists 的完整 CRN 复核保持在预算之外（与现状一致），因此线上 `last_elapsed_ms` 可能略超 400ms；`SearchStats.elapsed_ms` 记录纯搜索总耗时。
- **确定性模式**：`time_budget_ms = f64::INFINITY` + 固定 `max_nodes`。已核查决策不依赖 `HashSet` / `HashMap` 遍历顺序（仅做成员判断/查找），`sort_by` 为稳定排序，CRN seeds 固定，因此节点预算下同一输入输出完全一致。
- **测试默认**：`#[cfg(test)]` 下 `LookaheadPolicy::new()` 使用确定性预算，避免所有单测受并行负载影响；需要验证生产预算的测试显式调用 `with_search_limits(SearchLimits::default())`。
- **fgo-scene 调用方**：`loop_runner/mod.rs:337` 与 `battle_recorder/analyze.rs:529` 继续使用生产默认；若其测试出现负载敏感失败，再显式切换确定性预算（本单不改生产默认）。
- **`max_nodes` 校准**：实测最重场景（3 波 Ozymandias，418/284/355）为 **286 nodes / depth 10**；debug 全量搜索 580ms，release 65ms。理论 beam 上限 < 1024，测试默认取 **2048**（>2× 理论上限），正常测试不会触发截断；生产默认 4096 仅作安全阀。结果记录于 commit message。
- **日志兼容**：本单不改 `eval_report()` 文本格式；统计通过 `last_search_stats()` 暴露，后续 benchmark spec 再决定是否写入 `logs/latest.log`。

### 4.4 链接修复与边界情况

- `build.rs` 增加 `println!("cargo:rustc-link-lib=framework=Foundation");`。
- 验证命令：`cargo test -p fgo-device --lib`（此前该命令在链接阶段失败）。
- 新增测试 `vt_ffi_null_retain_release_is_noop`（`cfg(target_os = "macos")`）：调用 `fgo_vt_pixel_buffer_retain(null_mut())` 与 `release(null_mut())`，不崩溃即通过；该测试同时保证静态库符号被实际引用。
- 若 Foundation 后仍报未定义符号：先补 `cargo:rustc-link-lib=objc`；仍失败则按 4.4 备选回退 ObjC 字面量，并在 commit 中记录实际采用方案。
- 非 macOS 构建：`build.rs` 现有 `cfg(target_os = "macos")` 边界保持不变，不引入跨平台回归。

### 4.5 fixture 缺失行为

- 核查 `artifacts/raw/*` / `artifacts/recordings/*` 的所有测试引用；已有 `is_file()` guard 的保持不变，缺失 guard 的补 `if !path.is_file() { return; }`。
- 不复制、不提交 `artifacts/` 内容；fixtures 分发策略另议。

## 5. 验收标准 (Definition of Done)

- [ ] `cargo test -p fgo-device --lib` 链接成功并全绿。
- [ ] `cargo test -p fgo-battle --lib` **104/104** 全绿，且新增/更新以下测试：
  - `single_turn_lookahead_respects_node_budget`：确定性预算下断言 `stats.expanded_nodes <= max_nodes`、`last_evals` 非空、技能序列非空（替换原 250ms wall-clock 断言）。
  - `search_node_budget_is_deterministic_across_runs`：同一固定局面连续运行 10 次，`chosen_label` / 技能序列 / `select_cards` 结果完全一致。
  - `#[ignore = "wall-clock smoke; run with --release --ignored"] single_turn_wall_clock_smoke`：release 下人工运行，打印 `nodes/depth/elapsed`，断言 `< 600ms`，不作为 CI 门禁。
- [ ] 连续 3 次 `cargo test -p fgo-battle --lib` 全绿；同时并发跑 3 份 `fgo-battle` 测试全绿（验证负载无关性）。
- [ ] `cargo test --workspace` 全绿（本机含 `artifacts/`）。
  - **实际结果（2026-12-09）**：`fgo-device` / `fgo-battle` 目标已全绿；workspace 仍有 **6 个既有的 `fgo-scene` 失败**（见 §7），均位于本任务开始前已修改的文件，不是本 diff 引入。该条仍由后续独立任务闭环。
- [ ] 临时重命名 `artifacts/` 后 `cargo test --workspace --lib` 全绿（fixture 测试按约定早退）。
- [ ] `cargo check --workspace --all-targets` 通过；`cargo build --release -p fgo-gpui` 无新增 warning。
- [ ] 真机日志回归：下一场战斗 `logs/latest.log` 的 `lookahead=` 行格式不变；`last_search_stats()` 可读取；无技能序列行为回归。
- [ ] 可选回归：用 `artifacts/recordings/20261209_094055_manual` 回放，对比修改前后选技序列一致（排除时间预算截断差异）。

## 6. 止损规则

- 同一问题连续 3 次未通过验收 → 立即停止，回滚到上一个可用 commit，重新定位根因。
- 若节点预算导致既有行为测试（如 drain→refill 连招）无法稳定通过，不调高启发式权重，而是先确认校准值；仍无法通过则回退到「测试专用无限节点 + 生产默认」最小方案，并记录待办。

## 7. 实施记录与验证（2026-12-09）

**已实施**

- `fgo-device/build.rs` 增加 Foundation 链接；`vt.rs` 新增 `ffi_null_pixel_buffer_retain_release_is_noop` 链接回归测试。
- `LookaheadPolicy` 新增 `SearchLimits` / `SearchStats` / `with_search_limits()` / `last_search_stats()`；beam 搜索按节点计数截断；生产保持 400ms + 4096 安全阀，`cfg(test)` 默认 ∞ 时间 + 2048 节点。
- 更新/新增测试：`single_turn_lookahead_respects_node_budget`、`search_node_budget_is_deterministic_across_runs`、`#[ignore] single_turn_wall_clock_smoke`。

**验证结果**

| 命令 | 结果 |
|---|---|
| `cargo test -p fgo-device --lib` | ✅ 15 passed / 2 ignored（此前链接失败） |
| `cargo test -p fgo-battle --lib` | ✅ 105 passed / 1 ignored |
| 连续 3 次 + 并行 3 份 `fgo-battle` | ✅ 全部 105 passed / 1 ignored |
| `cargo test --release -p fgo-battle --lib -- --ignored single_turn_wall_clock_smoke` | ✅ nodes=286 depth=10，64.8ms |
| `cargo check --workspace --all-targets` | ✅ |
| `cargo build --release -p fgo-gpui` | ✅ |
| `cargo test --workspace` | ⚠️ 228 passed / 6 failed（均为既有改动引起，见下） |

**既有失败（非本 diff 引入，需独立任务）**

| 测试 | 失败现象 | 既有改动文件 |
|---|---|---|
| `battle_recorder::reconstruct::regression_20261209_tests::...` | `tap_0003.png` slot 1 trait 0 != 256 | `battle_recorder/reconstruct.rs` |
| `battle_recorder::tests::reconstructs_real_lb1_ivan...` | 期望 8 回合，实际 10 | `battle_recorder/reconstruct.rs` |
| `loop_runner::tests::empty_spot_blacklists...` | `pan_map` != `recenter_map_home` | `loop_runner/mod.rs` |
| `loop_runner::tests::support_np_plus_single_dps...` | facecard scale 断言失败 | `loop_runner/mod.rs` |
| `ocr_rois::tests::crit_stars_roi_reads_zero...` | `未识别` != `0星` | OCR 链路既有改动（`vision_ocr.rs` / `ocr_screen.rs`） |
| `ocr_screen::tests::classifies_post_battle_mission...` | `Story` != `Result` | `ocr_screen.rs` |

结论：本任务范围内（device/battle 门禁、确定性）已闭环；workspace 全绿依赖上述 6 个既有失败的修复，建议另开 spec。