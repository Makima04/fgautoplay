# Scrcpy Hybrid Demand Server (`scrcpy-server` v5.0.1 + `HybridGate`)

Companion server artifact for FGO Autoplay's hybrid video capture mode on local BlueStacks (`127.0.0.1:*` with `ro.bst.ime_listener_port`).
It is pushed to `/data/local/tmp/fgo-scrcpy-hybrid.jar` and never replaces the system/Homebrew `scrcpy-server`.

## License
Based on upstream [Genymobile/scrcpy v5.0.1](https://github.com/Genymobile/scrcpy/tree/v5.0.1) under the Apache License 2.0. See [LICENSE](LICENSE).

## Wire Protocol (`FGOD` v1)
1. Standard Scrcpy 5.0.1 dummy byte (`0x00`) and 4-byte codec id (`"h264"`).
2. 8-byte hybrid handshake: `b"FGOD"` + `u32_be(1)`.
3. Every message on the forward video stream starts with a 24-byte big-endian header `[u64 tag, u64 a, u64 b]`:
   - `tag == u64::MAX`: followed by the standard 12-byte Scrcpy v5 session meta (`[4B flags, 4B width, 4B height]`).
   - `tag == 0`: paused / in-flight media packet (`a = request_us`, `b = produced_us`), followed by standard 12-byte frame meta + Annex-B payload.
   - `1 <= tag <= u32::MAX`: one-shot demand packet carrying `req_id = tag`. Once a non-config packet satisfies `request_us <= pts_us <= produced_us`, the server suspends the encoder via `PARAMETER_KEY_SUSPEND=1` and resets `mode = 0`.
   - `tag == (1u64 << 32)`: continuous streaming packet (15 FPS burst during touch activity or initial startup).
4. Reverse direction of the video socket accepts fixed 5-byte commands `[u8 op, u32_be req_id]`:
   - `op = 0`: pause encoder.
   - `op = 1`: one-shot demand frame with unique `req_id >= 1`.
   - `op = 2`: continuous streaming.
5. Control socket remains unchanged for native 32-byte `INJECT_TOUCH_EVENT`.

## Reproducible Build
Runtime does not require Java or the Android SDK. To rebuild `scrcpy-server` from source:

```bash
export ANDROID_HOME=/path/to/android-sdk   # platforms/android-36 & build-tools/36.0.0
export PATH=/path/to/jdk-17/bin:$PATH
# Optional: SCRCPY_SOURCE_ARCHIVE=/path/to/scrcpy-5.0.1.tar.gz
bash tools/scrcpy_hybrid/build.sh
```
