# fgo_autoplay — 纯 Rust + egui 原生桌面架构（已归档）

> **已归档（2026-12-21）**：旧版 `fgo-gui`（`eframe / egui`）已迁移为原生 Metal `fgo-gpui`（含 VideoToolbox 零拷贝与混合按需 Scrcpy）。最新架构请见 [rust-architecture.md](rust-architecture.md) 与交互依赖图 [graphs/architecture.html](graphs/architecture.html)。

## 1. 目标

将 `fgo_autoplay` 全量迁移为纯 Rust 实现，使用 `eframe / egui` 构建原生桌面 GUI，零 Python 运行时依赖、零 C++ OpenCV 编译依赖，直接复用仓库现有 `fgo/assets/cn/` 模板与 `config/support.json` 配置。

## 2. Workspace Crate 划分

```
rust/
├── Cargo.toml
└── crates/
    ├── fgo-device/   # ADB 通信（原始 RGBA 截屏 + PNG 回退）、scrcpy 高速视频流与触控通道、1280×720 Viewport、KEYMAP
    ├── fgo-detect/   # 纯 Rust TM_SQDIFF_NORMED（支持 alpha mask）、战斗 HUD 探测与图形探针
    ├── fgo-battle/   # BattlePolicy trait、SkillAction、FGO-py Turn 启发式决策核（UNKNOWN = -1 哨兵）
    ├── fgo-scene/    # FSM 分阶段场景识别、Vision OCR 分类、助战职阶高亮闭环筛选、编队扫描、战斗技能/指令卡调度
    └── fgo-gui/      # eframe/egui 原生桌面端（实时画面纹理、ROI/点击红点叠加、助战配置表单、日志流）
```

## 3. 线程与通信模型

- **UI 线程（60fps）**：仅渲染 `egui` 控件与 `TextureHandle`，绝不执行 ADB I/O 或模板匹配。
- **Runner 后台线程**：按 `interval`（默认 450ms）执行 `SceneLoop::tick()`，通过 `std::sync::mpsc::Sender<UiEvent>` 向 UI 推送最新帧 RGBA、当前 `Screen`、命中得分、点击坐标与日志行，通过 `Arc<AtomicBool>` 响应停止信号。

## 4. 设备通道（ADB 与 scrcpy 高速流）

- **ADB 模式**：默认优先使用无压缩 `exec-out screencap`（原始 RGBA），不兼容时自动缓存回退至 `screencap -p`（PNG）。
- **scrcpy 高速流模式（`fgo-device/src/scrcpy.rs`）**：
  - 自动探测本机 `scrcpy-server` 与版本（兼容 scrcpy v2/v3 12 字节及 v5+ 16 字节 codec meta 帧头），通过 `ffmpeg` 将 Annex-B H.264 实时解码到内存最新帧（截屏 `< 2ms`），并走控制通道发送 32 字节 `INJECT_TOUCH_EVENT`。
  - 启动前会清理设备上残留的 `scrcpy-server` 进程；`video_codec_options` 使用严格类型声明 `repeat-previous-frame-after:long=100000`（`scrcpy-server` v5+ `CodecOption` 仅接受 `int|long|float|str`，不可简写为 `:i`），避免静态菜单首帧超时。
  - 启动过程会捕获 `scrcpy-server` 的 `stderr` 并在进程异常退出或连接超时时输出真实错误，失败时自动无感回退至 ADB 模式。

## 5. 视觉、OCR 与助战闭环校验

- **三层识别**：战斗核心界面走纯图形快速探针（`< 3ms`）；文本界面（结算、弹窗、剧情、助战、编队、关卡详情等）走单次 macOS Vision OCR 分类；其余界面回退模板匹配。
- **助战职阶选择闭环（`fgo-scene/src/support.rs` & `loop_runner.rs`）**：
  - 顶部 11 个职阶菱形页签（`recommend` 到 `mix`）在 1280×720 逻辑坐标下按实测中心点击；进入助战页时通过检测目标职阶菱形下半区域（`y ∈ [128, 159]`，避开左上角职阶克制箭头）的亮青蓝色选中边框来校验切换结果。
  - 若首帧因页面淡入过渡动画吞掉点击而未出现高亮边框，会在后续 tick 自动补点（最多 3 次），避免锁死在游戏默认高亮的错误职阶上。

