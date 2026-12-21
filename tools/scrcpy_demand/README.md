# Scrcpy 按需编码实验

独立的只读实验。原型只连接本机 127.0.0.1:5555，要求 BlueStacks 正在以 1920×1080 运行 FGO，使用 Android 13 软件 AVC 编码器和 macOS VideoToolbox。预览、自动任务及录制都停止时才运行。实验服务关闭输入控制和音频，退出时清理独立的设备文件和端口转发。实验协议与正式客户端不兼容。

## 复现

在仓库根目录运行。构建需要 PATH 中的 JDK 17，以及 ANDROID_HOME 下的平台 android-36 和 build-tools/36.0.0。构建脚本在临时目录取用固定版本的 [Scrcpy 5.0.1](https://github.com/Genymobile/scrcpy/tree/v5.0.1) 源码，校验下载摘要后应用补丁。可用 SCRCPY_SOURCE_ARCHIVE 传入同一个源代码压缩包的绝对路径。

```bash
python3 -B -m unittest discover -s tools/scrcpy_demand
cargo test --manifest-path rust/Cargo.toml -p fgo-device --example scrcpy_demand
cargo build --manifest-path rust/Cargo.toml -p fgo-device --release --example scrcpy_demand
server=$(bash tools/scrcpy_demand/build.sh | tail -1)
test -f "$server" && python3 -B -u tools/scrcpy_demand/probe.py "$server"
```

## 如何解读结果

同一会话依次采样连续编码 10 秒、暂停 10 秒、按需 20 秒、恢复连续编码 10 秒。每阶段前留出 400 毫秒，CPU 取进程时间差。编码进程和游戏进程的 CPU 已包含在宿主 BlueStacks 进程开销中。

客户端向视频套接字反向发送一个字节。0 暂停，255 持续编码，1 至 254 是本轮唯一请求编号。服务端在每个 Scrcpy 帧头前附加三个大端 64 位数，分别为编号、收到指令时的设备单调时间和输出时间，单位为微秒。关闭重复旧画面的选项。按需状态下，第一个时间戳满足要求的帧会触发再次暂停。客户端对所有在途帧保持解码，但只有通过编号、时间戳、尺寸和超时检查的帧才能满足当前请求。

延迟从 Mac 发出单帧请求算到 Rust 已解码并报告一帧，包含本机进程通信，未计入 OCR 和游戏响应。单次上限 450 毫秒。新时间戳不能证明某次游戏输入已经生效。没有新画面的静态场景可能超时。正式集成前仍需处理超时恢复、控制通道、分辨率变化和任务切换。详细结果见[实验记录](../../docs/specs/2026-12/20261221_scrcpy_demand_probe.md)。
