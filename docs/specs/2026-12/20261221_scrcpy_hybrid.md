# Scrcpy 混合采集正式接入

## 1. 目标与问题
将已经在本机通过测试的按需编码原型接入正式任务。减少等待和识别间隙的编码开销，保持连续操作和录像流畅，避免使用过期画面。

## 2. 开源调研
- 复用 [Scrcpy 5.0.1 帧头](https://github.com/Genymobile/scrcpy/blob/v5.0.1/server/src/main/java/com/genymobile/scrcpy/device/Streamer.java) 及独立控制通道，在视频连接上增加请求编号、时间戳与版本校验。保留原版服务作为兼容路径。
- [MediaCodec 暂停接口](https://developer.android.com/reference/android/media/MediaCodec#PARAMETER_KEY_SUSPEND) 与[原型实测](20261221_scrcpy_demand_probe.md)表明同连接暂停可行。按需请求 P95 约 67 ms，需处理静态画面超时和在途帧。

## 3. 范围与非目标
- fgo-device 负责请求、解码、短时连续流与异常降级，fgo-gpui 展示模式和提供切回原版连续采集的开关。将可复现构建的定制服务和许可随项目提供，运行时不依赖 Java 工具链。
- 不采集 macOS 游戏窗口，不改战斗策略、OCR、识别间隔、游戏设置或手动录像流程。保留纯 ADB。仅在本机蓝栈默认启用混合任务模式。

## 4. 接口与状态契约
- 空闲预览 720p / 5 FPS，离开控制台或隐藏时停止。战斗、养成和扫描按需请求 1080p 新画面，返回同源 720p 逻辑图。触控期间短时切至 15 FPS，连续点击或滑动延长，最后一次操作后约 650 ms 自动恢复按需。录像仍用原版 1080p / 60 FPS 上限。
- 识别请求匹配编号、时间戳和完整解码帧。没有新帧、断流、协议或尺寸异常时丢弃旧帧，自动回退原版 Scrcpy 连续流，通知 GUI。保留任务连接失败时已有的 ADB 兜底，不重放已发送的输入。
- 验收仅重启空闲 GUI，使用真实正式采集通路只读测试，模拟切换信号但不注入触控，不启动任务或录像。

## 5. 验收标准
- [x] 自动化测试覆盖切换、编号与旧帧、超时和兼容设置。cargo test --workspace 与 Release 构建通过。
- [x] 实机验证空闲 5 FPS、任务单帧请求、15 FPS 短时恢复和回退。记录未覆盖的实战风险。
- [x] 验证现有正式程序已恢复空闲预览，未替换系统 Scrcpy。

## 6. 止损规则
同一问题连续三次未通过则停止该修复，撤回本问题相关改动，保留此前工作。

## 7. 验收记录（2026-12-21）
- 定制服务 `tools/scrcpy_hybrid/scrcpy-server`（101,253 字节，Apache-2.0 `LICENSE` + `HybridGate.java` + `hybrid.patch` + `build.sh`）已随仓库提供，基于官方 Scrcpy 5.0.1（`source.tgz` sha256 `a24b996ac23d0f674d3237c00b39a97829d8acbe9e1657a6c216fd51ea488ee5`）复现构建，运行期不依赖 Java。推送路径为 `/data/local/tmp/fgo-scrcpy-hybrid.jar`，未替换系统 `/opt/homebrew/share/scrcpy/scrcpy-server`（733,930 字节，sha256 `764eb6f79811d5211fe9df341120882ba9994c7a61b897d7bf3fb662e53bc536`）。
- 协议为 `FGOD` v1：视频连接反向固定 5 字节指令（`0` 暂停、`1+u32 req_id` 单帧、`2` 持续 15 FPS）；正向每个会话元数据（`tag=u64::MAX`）和媒体包前附加 24 字节大端标签（`tag`、`request_us`、`produced_us`）。`flush_latest_hybrid_cmd` 按代数串行发送命令，避免租约到期与触控续租竞态。
- `cargo test --workspace`：541 项通过、0 项失败、12 项默认忽略（`fgo-battle` 138、`fgo-detect` 26、`fgo-device` 23、`fgo-gpui` 9、`fgo-scene` 345）。`cargo build --release -p fgo-gpui` 通过。
- 真机只读验证（`live_hybrid_modes_and_fallback_read_only`，BlueStacks `127.0.0.1:5555`，零触控注入）：
  - 空闲预览 `SCRCPY · VT 720p 5fps`：3 秒解码 15 帧（5.0 FPS）。
  - 战斗按需 `SCRCPY · 按需 1080p`：10 次单帧请求全部返回同源 `(1280x720, 1920x1080)`，延迟 `[68, 43, 68, 66, 60, 65, 64, 57, 77, 59] ms`（均值 62.7 ms、最大 77 ms，含 RGB 回读与缩放）；静默 2 秒内编码帧数为 0。
  - 模拟触控突发：切至 `SCRCPY · 连续15 1080p`，450 ms 内解码 7 帧，约 650 ms 租约到期后自动切回 `SCRCPY · 按需 1080p`，随后 1 秒内编码帧数为 0。
  - 超时回退（1 ms 超时触发真实超时路径）：丢弃旧帧并自动回退原版连续流 `SCRCPY · VT 1080p (回退连续)`，返回新 `(1280x720, 1920x1080)`，状态事件顺序为 `["SCRCPY · 连续15 1080p", "SCRCPY · 按需 1080p", "SCRCPY · VT 1080p (回退连续)"]`。
- 未覆盖的实战风险：真实战斗中连续点击/滑动后的画面变更确认、长时周回整机温度/功耗变化、纯静态画面（如安卓桌面）触发 450 ms 超时回退后的单回合耗时、运行中旋转/分辨率变更及非蓝栈设备实机验证。
