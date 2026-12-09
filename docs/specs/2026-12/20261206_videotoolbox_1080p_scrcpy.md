# Spec: 进程内 macOS VideoToolbox 1080p 硬解与双分辨率管线

- **日期**：2026-12-06
- **状态**：Draft（待确认）
- **关联模块**：`fgo-device`, `fgo-scene`, `fgo-gui`

## 1. 目标与问题 (Goal)
当前 `ScrcpyDevice`（`rust/crates/fgo-device/src/scrcpy.rs`）以 `max_size=1280` 启动 `scrcpy-server`，通过外部 `ffmpeg` 子进程单线程 CPU 软解 H.264 并经管道输出 30 FPS 裸 RGB24（~83 MB/s），且读取链路上存在每帧 2–3 次 2.76 MB 冗余内存拷贝（`buf.clone()` → `Viewport::normalize()` → `DeviceIo::screenshot()`）。

本 Spec 目标：
1. 在 macOS 上用进程内 **VideoToolbox 硬件解码（`VTDecompressionSession` + `VTPixelTransferSession`）** 替代外部 `ffmpeg` 子进程，彻底消除管道拷贝与 CPU 软解开销；
2. 将 `scrcpy-server` 采集分辨率提升至原生 **`1920×1080`**，输出**双分辨率零拷贝帧**：`1920×1080` 高清帧供给 **GUI 实时预览**与 **Vision OCR**，硬件同步缩放的 `1280×720` 逻辑帧供给现有 `fgo-detect` 像素/模板检测器，实现零破坏兼容。

## 2. 开源方案调研 (Prior Art)
- **Genymobile/scrcpy 5.0（`--hwdec=videotoolbox`）**：实测验证 macOS 硬件解码可将客户端解码 CPU 占用大幅压低；`scrcpy-server` 发送原始 Annex-B H.264 流，送入 VideoToolbox 前需提取 SPS/PPS 构建 `CMVideoFormatDescription`，并将起始码（`0x000001` / `0x00000001`）转换为 AVCC 4 字节大端长度头。
- **Apple VideoToolbox（`VTDecompressionSession` + `VTPixelTransferSession`）**：硬件解码直接输出 `kCVPixelFormatType_32BGRA`（硬件完成 YUV420→BGRA 转换），并可用 `VTPixelTransferSession` 在硬件内同步缩放至 `1280×720`，无需 CPU `swscale` 或 `image::imageops::resize`。
- **不采用 `ffmpeg-next` 或第三方实验性 Rust `videotoolbox` crate 的原因**：
  - `ffmpeg-next` 引入复杂的 Homebrew/pkg-config 动态库 ABI 绑定，破坏纯 Rust 单二进制简洁性；
  - 第三方 `videotoolbox` crate 尚处实验阶段；
  - 本项目 `crates/fgo-scene/build.rs` 已验证 `cc` + 轻量 `.m` 桥接文件直连系统 Framework 的模式（零外部依赖、编译稳定），在 `fgo-device` 复用同一模式最轻最稳。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  1. **`fgo-device` 新增 Annex-B 拆包器 + VideoToolbox 硬解桥接**：
     - 新增 `rust/crates/fgo-device/src/h264_annexb.rs`：纯 Rust 流式 Annex-B NALU 拆包器（兼容 3/4 字节起始码、跨 TCP chunk 拼接、提取 SPS/PPS、组装 AVCC 负载）。
     - 新增 `rust/crates/fgo-device/build.rs` 与 `rust/crates/fgo-device/native/vt_decoder.m`：封装 `VTDecompressionSession`（解码为 1080p `BGRA`）+ `VTPixelTransferSession`（硬件缩放至 `1280×720` `BGRA`），通过 C FFI 回调输出双帧 RGB/BGRA 数据。
  2. **`ScrcpyDevice` 升级至 1080p 与零拷贝缓存**：
     - `scrcpy-server` 默认参数调整为 `max_size=1920`、`video_bit_rate=12000000`、`max_fps=20`（降低模拟器端 1080p 编码负载，满足 FGO 自动化与流畅预览）。
     - macOS 优先走进程内 `VtH264Decoder`；若非 macOS 或 VideoToolbox 初始化失败，自动无缝回退到现有 `ffmpeg` 管线。
     - `ScrcpyFrameStream` 同时缓存最新 `DecodedFrame { hd: Arc<RgbImage>, logical: Arc<RgbImage> }`（消除 `buf.clone()` 与 `Viewport::normalize()` 冗余拷贝）。
     - `DeviceIo` 新增默认方法 `screenshot_pair(&mut self) -> Result<(RgbImage, Option<RgbImage>), DeviceError>`（返回 `(logical_720p, hd_1080p)`，`AdbDevice` 走默认实现返回 `(img, None)`）。
  3. **`fgo-scene` 高清 OCR 支持**：
     - `vision_ocr.rs` 新增支持高清帧的入口（按 `scale_x = hd_w / 1280.0, scale_y = hd_h / 720.0` 将逻辑 ROI 映射到 1080p 原图裁剪，再把返回的 `OcrBox` 坐标除回 `1280×720` 逻辑坐标系）。
     - `SceneRunner::tick` 在拿到 `hd_1080p` 时优先用 1080p 做整帧/ROI Vision OCR，像素/模板检测仍使用 `logical_720p`。
  4. **`fgo-gui` 高清预览与状态标识**：
     - 实时预览优先读取 `ScrcpyFrameStream::latest_hd()` 显示 `1920×1080` 画面。
     - 传输状态栏区分显示 `SCRCPY · VT 1080p` 与 `SCRCPY · FFmpeg`。

- **不改（Non-Goals）**：
  - 不修改 `fgo-detect` 的任何模板文件、`cardstrip`、`battle_vision` 或 `ocr_rois.rs` 逻辑坐标（全部维持 `1280×720`）。
  - 不变更 `scrcpy` 控制通道（32 字节 `INJECT_TOUCH_EVENT`）或引入 `ScreenCaptureKit`。
  - 本次保持 H.264，暂不切 H.265/HEVC（避免部分模拟器硬件编码延迟波动）。

## 4. 接口与状态契约 (Design Contract)
- **涉及文件**：
  - `rust/crates/fgo-device/Cargo.toml`（macOS `[build-dependencies]` 增加 `cc = "1"`）
  - `rust/crates/fgo-device/build.rs`（链接 `VideoToolbox`, `CoreMedia`, `CoreVideo`, `CoreFoundation`）
  - `rust/crates/fgo-device/native/vt_decoder.m`（C FFI：`fgo_vt_decoder_create` / `fgo_vt_decoder_decode_nalu` / `fgo_vt_decoder_destroy`）
  - `rust/crates/fgo-device/src/h264_annexb.rs`（Annex-B 流式解析与 AVCC 打包）
  - `rust/crates/fgo-device/src/vt.rs`（安全 Rust 包装层，仅 `#[cfg(target_os = "macos")]` 编译）
  - `rust/crates/fgo-device/src/scrcpy.rs`、`viewport.rs`、`adb.rs`、`lib.rs`
  - `rust/crates/fgo-scene/src/vision_ocr.rs`、`loop_runner.rs`
  - `rust/crates/fgo-gui/src/worker.rs`
- **边界情况处理**：
  - **SPS/PPS 动态变更（如模拟器旋屏/分辨率切换）**：检测到新 SPS/PPS 与当前缓存不同时，重建 `CMVideoFormatDescription` 与 `VTDecompressionSession`。
  - **非 16:9 画面黑边**：`Viewport::from_frame(sw, sh)` 仍负责计算裁剪区；16:9 标准 `1920×1080` 直接走 `VTPixelTransferSession` 硬件缩放到 `1280×720`，非 16:9 回退 `Viewport::normalize`。
  - **硬解失败兜底**：`VtH264Decoder` 创建失败或首帧超时，自动记录日志并回退 `ffmpeg` 解码器，不阻塞主流程。
  - **跨平台编译**：`#[cfg(not(target_os = "macos"))]` 保持纯 Rust + `ffmpeg` 路径可编译通过。

## 5. 验收标准 (Definition of Done)
- [ ] **Annex-B 单元测试**（`h264_annexb::tests`）：覆盖 3/4 字节起始码、跨 chunk 拆包、SPS/PPS 提取与 AVCC 4 字节长度头转换。
- [ ] **VideoToolbox 1080p 硬解自环测试**（`vt::tests::decodes_1080p_h264_into_hd_and_720p`）：内存生成 1080p H.264 Annex-B 测试流送入 `VtH264Decoder`，断言产出 `hd == 1920×1080`、`logical == 1280×720` 且像素非全黑。
- [ ] **高清 OCR 坐标回映单元测试**（`vision_ocr::tests::hd_roi_maps_boxes_to_logical_720p`）：验证 `1920×1080` 图上裁剪的 ROI 识别结果精确映射回 `1280×720` 逻辑坐标，且 `artifacts/raw/10_attack.png` 现有回归测试无退化。
- [ ] **工作区编译与测试**：`cargo test --workspace` 全部通过，`cargo build --release -p fgo-gui` 无编译警告。
- [ ] **真机验证（可选运行 `--ignored`）**：`live_scrcpy_connect_and_screenshot` 连接 BlueStacks Air 输出 `1920×1080` HD + `1280×720` 逻辑帧，单次 `screenshot()` `< 2ms`。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
