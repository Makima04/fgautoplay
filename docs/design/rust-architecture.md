# fgo_autoplay — 当前纯 Rust 架构总览

> 2026-12-21 快照。交互式模块依赖浏览器见 [graphs/architecture.html](graphs/architecture.html)，修改代码后运行 `python3 tools/gen_arch_graph.py` 刷新全部图表并校验零循环依赖。

## 1. Workspace 分层（5 个 crate，严格 DAG）

```mermaid
flowchart LR
    gpui["fgo-gpui\nMetal 桌面端 / views"]
    scene["fgo-scene\nOCR / FSM / 作业 / 录制复盘"]
    battle["fgo-battle\n静态 DB / 仿真 / 前瞻搜索"]
    detect["fgo-detect\n模板 / 像素探针"]
    device["fgo-device\nADB / 混合 Scrcpy / VideoToolbox"]

    gpui --> scene
    gpui --> detect
    gpui --> device
    scene --> battle
    scene --> detect
    scene --> device
```

| Crate | 职责边界 |
| :--- | :--- |
| `fgo-device` | ADB 与 Scrcpy 传输（`127.0.0.1:5555`，`1920×1080 → 1280×720`）；本机蓝栈默认混合按需编码（`tools/scrcpy_hybrid/`，`FGOD` v1 协议，空闲 `720p/5fps`、按需 `1080p`、触控 `15fps` 突发 650ms 自动回落、录像 `1080p/60fps` 原版服务、异常自动回退连续流 → ADB）；macOS VideoToolbox `IOSurface` 零拷贝解码。 |
| `fgo-detect` | 纯图形/像素检测：`ATTACK`、5 卡 `cardstrip`、地图 `NEXT`、Break 槽、敌方 NP 格、Buff 图标、技能就绪快照差分。 |
| `fgo-battle` | 纯计算无 I/O：`skill_effects.rs`（单一真源，含 `ServantSpec`）、`servants_data.rs`、`ce_data.rs`、`mystic_codes/`、`sim_env/`（含共享数值公式）、`turn/`、`lookahead/`、`external/`、`calibration.rs`。11 个顶层模块，**0 循环依赖**。 |
| `fgo-scene` | 底层 OCR 原语（`vision_ocr.rs`、`pixel_digits.rs`、`ocr_utils.rs`、`ocr_rois.rs`、`ocr_screen/`）、状态机与导航（`fsm.rs`、`screen_graph.rs`、`story_progress.rs`、`liveness.rs`、`operation/`、`ops/`）、编排与选队（`loop_runner/`、`support.rs`、`support_ocr.rs`、`formation.rs`、`mystic_code.rs`、`quest_intel.rs`、`quest_planner.rs`、`pipeline.rs`、`run_record.rs`）、独立作业与诊断（`auto_raise/`、`ce_bomb/`、`roster_scanner.rs`、`battle_recorder/`、`regression_pack.rs`）。27 个顶层模块，**0 循环依赖**。 |
| `fgo-gpui` | 原生 macOS `gpui` Metal 桌面端：`views/`（`ui_chrome` + 7 个 Tab 视图）、`worker.rs`、`viewport.rs`、`config.rs`、`input.rs`、`servants.rs`、`theme.rs`。7 个顶层模块，**0 循环依赖**。 |

## 2. 常用结构校验工具
```bash
# 刷新交互浏览器与静态分层 SVG（同时输出 cycles 列表）
python3 tools/gen_arch_graph.py

# 检查孤立模块
cd rust && cargo modules orphans --cfg-test --lib -p fgo-scene
cd rust && cargo modules orphans --cfg-test --bin fgo-gpui -p fgo-gpui

# AST 级差异对比
GIT_EXTERNAL_DIFF=difft git diff
```

静态图产物：
- [graphs/fgo-scene-deps.svg](graphs/fgo-scene-deps.svg)
- [graphs/fgo-battle-deps.svg](graphs/fgo-battle-deps.svg)
- [graphs/fgo-gpui-deps.svg](graphs/fgo-gpui-deps.svg)

## 3. 已知后续演进方向
- `fgo-scene` 承担职责偏多（约占全项目一半代码与绝大部分测试耗时）；编译/测试明显变慢时可按域拆出 `fgo-replay`（`battle_recorder`）与 `fgo-ops`（`auto_raise` / `ce_bomb` / `roster_scanner`）。
- 后续按需拆分的大文件：`auto_raise/mod.rs`、`loop_runner/apply.rs`、`roster_scanner.rs`、`formation.rs`、`tools/gen_servant_db.py`。
