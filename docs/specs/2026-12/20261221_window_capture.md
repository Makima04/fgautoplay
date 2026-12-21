# Scrcpy 分场景限帧与空闲预览启停

## 1. 目标与问题
降低 BlueStacks 中 Scrcpy 软件编码的常驻负载。用户确认方案后明确取消游戏窗口采集，仅实施阶段一。画面与输入都来自安卓设备，保留现有识别、坐标和录制契约。

## 2. 开源方案调研
- [Scrcpy 视频参数](https://github.com/Genymobile/scrcpy/blob/master/doc/video.md) 支持在编码端限制分辨率和帧率。直接减少模拟器内编码工作量。
- [OBS 的 macOS 采集实现](https://github.com/obsproject/obs-studio/blob/master/plugins/mac-capture/mac-sck-video-capture.m) 使用单窗口采集。[Apple 文档](https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration/sourcerect) 指出单窗口会忽略 sourceRect，窗口改变后需重新校准。按用户最新要求排除此路径。

## 3. 范围与非目标
fgo-device 提供 Scrcpy 帧率配置。fgo-gpui 负责按场景选择与可见性管理。保留 ADB 模式和任务回退。不采集 macOS 游戏窗口，不申请录屏权限，不改战斗策略、OCR 阈值、模拟器设置。

## 4. 接口与状态契约
- 空闲预览 720p / 15 FPS，离开控制台或隐藏 GUI 时停止空闲采集。自动战斗 1080p / 15 FPS，自动养成、搓丸子和扫描 1080p / 10 FPS，任务期间隐藏 GUI 仍继续识别。手动录制保持 1080p / 60 FPS 上限。FFmpeg 仍限制在 720p / 30 FPS 以内。
- 不自动执行游戏操作。验收时仅重启空闲 GUI，检查预览、任务只读取帧及回退。

## 5. 验收标准
- [x] 检查分场景帧率和空闲启停。
- [x] 对照优化前后进程开销，验证设备帧和逻辑帧尺寸。
- [x] cargo test --workspace 和 Release 构建，记录结果及未验证项。

## 6. 止损规则
同一修复连续三次失败则撤回相关改动，保留已有工作区修改并重新定位。

## 7. 验证结果

- Release 构建通过。工作区测试通过 531 项，默认忽略 11 项。随后增加两项 GUI 启停测试，单独复跑 fgo-gpui 共 8 项通过。
- 单独运行 live_video_profiles_read_only，在本地 1920×1080 设备每档采样 3 秒，空闲 720p 收到 43 帧，战斗 1080p 收到 45 帧，辅助任务 1080p 收到 30 帧。逻辑帧均为 1280×720。
- 空闲 GUI 隐藏后模拟器内 Scrcpy 服务退出，恢复时自动以 1280 / 8 Mbps / 15 FPS 重连。切换标签页和纯 ADB 禁用预览由单测覆盖。未启动实际自动任务、手动录像或人为制造 ADB 故障。
- 下表为约 21 秒的 CPU 采样，旧版与恢复后的可见预览使用相同采样方法。隐藏时以安卓进程 CPU 时间差核对。模拟器内部两行已包含在宿主机的蓝栈开销内，不能相加。游戏场景与其他应用负载有波动，不能据此推断整机固定降温幅度。

| 进程 | 旧版可见 | 新版可见 | 新版隐藏 |
| --- | ---: | ---: | ---: |
| fgo-gpui | 11.68% | 7.31% | 0.05% |
| BlueStacks | 82.09% | 85.14% | 67.19% |
| 安卓 media.swcodec | 45.5% | 25.8% | 0% |
| 安卓 FGO | 9.5% | 22.4% | 31.05% |
