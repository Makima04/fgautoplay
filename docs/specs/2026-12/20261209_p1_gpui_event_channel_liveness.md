# Spec: P1 — GPUI 事件通道活性（FrameReady 丢失与生命周期事件丢弃）

- **日期**：2026-12-09
- **分支**：`redesign`
- **范围**：`fgo-gpui` 的事件通道分类与投递语义
- **关联根因标签**：`rc:transition-race`（生命周期事件丢失）、`rc:hud-misclick` 无关；通道饥饿属新的 UI 可靠性问题
- **现状证据**：
  - `worker.rs:796-804` 的 `bind_frame_wakeup` 先 `frame_pending.swap(true)`，再 `try_send(FrameReady)`；`main.rs:308-309` 的 `async_channel::bounded(256)` 满时 `try_send` 静默失败，`frame_pending` 永远为 `true`，后续帧不再发 `FrameReady` → **预览永久冻结**。
  - 同一通道承载所有事件。`WorkerStopped` / `PreviewConnected` / `PreviewError` / `PreviewDisconnected` / `WorkerStream` / `Transport` / `RecorderStopped` / `ReplayAnalyzed` 都用 `let _ = try_send(...)`；通道满时这些生命周期事件会被丢弃，UI 可能一直显示「运行中」、或永远不 attach 预览流。

## 1. 目标 (Goal)

把「高频、可合并/可丢弃」的数据事件与「低频、不可丢」的生命周期事件分开：

1. `FrameReady` 合并通知在入队失败时必须回滚 `frame_pending`，保证后续帧还能再次唤醒。
2. 生命周期/控制事件使用独立的无界通道，保证在数据通道拥塞时也不丢。
3. 不引入阻塞式发送（`send_blocking`），避免 UI 线程 join worker 时的死锁。

## 2. 开源方案调研 (Prior Art)

- **帧通知合并（coalescing）**：高频采样用 `AtomicBool` 合并是标准做法；关键不变量是「标志位与入队操作必须一起成功/回滚」，否则会出现生产者永久静默。本次沿用现有合并逻辑并补回滚。
- **控制面/数据面分离**：Actor 与 GUI 事件循环常用「有界数据队列 + 无界控制队列」；控制消息频率低（连接/停止/完成），不设上限不会造成内存问题，而丢弃控制消息会让状态机卡死。
- **拒绝 `send_blocking`**：UI 侧事件泵运行在 GPUI 单线程 foreground executor；`main.rs:364/615/657/690` 等处会在 UI 线程上 `join` 预览/worker 线程。若 worker 在已满通道上 `send_blocking`，UI 又正在 join 它，会互相等待。无界 `try_send` 不会阻塞，也不会丢（除非 receiver 已关闭）。
- **async-channel 语义**：bounded `try_send` 返回 `Full` 并归还事件；unbounded `try_send` 仅在 receiver 关闭时失败。控制通道用 `unbounded()` 即可满足「不阻塞、不丢弃」。

## 3. 范围与非目标 (Scope & Non-Goals)

**要改（In Scope）：**

1. `fgo-gpui/src/worker.rs`
   - 新增 `EventChannels { data: Sender<AppEvent>, control: Sender<AppEvent> }`（`Clone`）。
   - 新增 `notify_frame(&Sender<AppEvent>, &AtomicBool)`：合并 + 入队失败回滚。
   - 新增 `send_control(&Sender<AppEvent>, AppEvent)`：无界通道 `try_send`，receiver 关闭时忽略。
   - 重新分类所有 `AppEvent` 发送点；`emit_log` 继续走 data。
   - `spawn_idle_preview` / `spawn_scene_worker` / `spawn_auto_raise_worker` / `spawn_manual_recorder` / `spawn_replay_analyzer` / `connect_device_with_fallback` / `bind_frame_wakeup` 改为接收 `EventChannels`。
2. `fgo-gpui/src/main.rs`
   - `new()` 创建 `let (data_tx, data_rx) = bounded(256); let (control_tx, control_rx) = unbounded();`。
   - 启动两个 `cx.spawn` 事件泵，分别消费 data/control，并调用同一个 `handle_event`。
   - `FgoGpuiApp` 用单个 `events: EventChannels` 字段替换 `event_tx`，所有 spawn 调用传 `self.events.clone()`。
3. 新增 `worker.rs` 单元测试（不依赖 GPUI 窗口）。

**不改（Non-Goals）：**

- 不改 IME、AP 恢复、`main.rs` 拆分、战斗 benchmark。
- 不改变 data 通道容量 `256`，不改变 `FrameReady` 合并策略。
- 不保证 data 与 control 两个通道之间的全局顺序；二者由 UI 线程串行 `handle_event`，允许 `WorkerStopped` 先于最后一个 `Tick` 到达（`Tick` 只更新展示状态，不驱动生命周期）。
- 不改 `AppEvent` 枚举本身。

## 4. 接口与状态契约 (Design Contract)

### 4.1 事件分类

| 事件 | 通道 | 语义 |
|---|---|---|
| `FrameReady` | data (bounded 256) | 高频合并；入队失败回滚 pending |
| `Tick` / `Log` / `AutoRaiseUpdate` / `RecorderProgress` | data | 周期性；可丢，不驱动生命周期 |
| `PreviewConnected` / `PreviewError` / `PreviewDisconnected` | control (unbounded) | 预览生命周期，不可丢 |
| `WorkerStream` / `Transport` | control | 运行态/传输标签，不可丢 |
| `WorkerStopped` / `RecorderStopped` / `ReplayAnalyzed` | control | 任务结束，不可丢 |

### 4.2 核心函数

```rust
#[derive(Clone)]
pub struct EventChannels {
    pub data: Sender<AppEvent>,
    pub control: Sender<AppEvent>,
}

fn notify_frame(tx: &Sender<AppEvent>, pending: &AtomicBool) {
    if !pending.swap(true, Ordering::AcqRel) {
        if tx.try_send(AppEvent::FrameReady).is_err() {
            // data 通道满或已关闭：回滚，允许下一帧重新尝试。
            pending.store(false, Ordering::Release);
        }
    }
}

fn send_control(tx: &Sender<AppEvent>, ev: AppEvent) {
    // unbounded：只有 receiver 关闭才会失败，忽略即可。
    let _ = tx.try_send(ev);
}
```

- `bind_frame_wakeup` 内部改为调用 `notify_frame(&events.data, &frame_pending)`；回调仍必须非阻塞。
- `emit_log` 使用 `events.data`；日志丢失由 `logs/latest.log` 兜底。
- 所有生命周期事件改用 `send_control(&events.control, ...)`。
- `EventChannels` 通过 clone 传入各 worker；不共享 `&` 引用跨线程生命周期。

### 4.3 双事件泵

- `main.rs` 中新增第二个 `cx.spawn`，循环 `control_rx.recv().await`；data 泵保持现状。
- 两个泵都通过 `this.update(cx, |view, cx| view.handle_event(ev, cx))` 串行进入 UI 线程。
- 允许跨通道乱序；`handle_event` 已按事件类型幂等处理。

### 4.4 边界情况

- data 通道满且 `FrameReady` 入队失败：pending 回滚，下一帧（或同帧的后续回调）可重试；不会 60fps 忙等，因为只在帧回调触发。
- receiver 关闭（窗口退出）：两个通道的 `try_send` 都静默失败，worker 继续按自身 `running` 标志退出。
- `WorkerStopped` 与最后一个 `Tick` 乱序：`Tick` 只更新 `last_tick` / `cached_*`，不改变 `worker_running`。
- 控制通道无界：生命周期事件数量为连接/停止级别，正常一次会话个位数到几十条，无内存风险。

## 5. 验收标准 (Definition of Done)

- [ ] 新增 `fgo-gpui` 单元测试：
  - `notify_frame_rolls_back_pending_when_data_channel_full`：bounded(1) 先填满，调用后 `pending == false`；清空后再调用，收到且仅收到 1 个 `FrameReady`，`pending == true`。
  - `notify_frame_coalesces_burst_into_single_event`：连续多次调用只产生 1 个事件（pending 未消费时）。
  - `control_event_is_delivered_while_data_channel_is_full`：data 填满后 `send_control` 仍能送达 control receiver。
- [ ] `cargo test -p fgo-gpui` 全绿（当前该 crate 无测试，新增测试文件/模块）。
- [ ] `cargo check --workspace --all-targets`、`cargo build --release -p fgo-gpui` 通过。
- [ ] `cargo test --workspace` 不新增失败（既有 6 个 `fgo-scene` 失败保持原状，另开任务）。
- [ ] 手动冒烟：启动应用 → 连接预览 → 启动/停止一条龙 → 预览重连；停止后 UI 按钮状态正确（`worker_running` 归零）。
- [ ] 说明性 diff：仅 `worker.rs` + `main.rs` + 新增测试；不改事件枚举与其他模块。

## 6. 止损规则

- 同一问题连续 3 次未通过验收 → 停止并回滚到本任务开始前的 commit，重新定位根因。
- 若双通道导致 GPUI 生命周期/任务调度问题（如 `cx.spawn` 在窗口关闭后 panic），回退到单通道 + `notify_frame` 回滚的最小修复，并把控制事件丢失列为已知问题。

## 7. 实施记录（2026-12-09）

- 双通道落地：`EventChannels { data: bounded(256), control: unbounded }`；`main.rs` 启动两个 `cx.spawn` 事件泵。
- `FrameReady` 使用 `notify_frame`，入队失败回滚 `frame_pending`；生命周期事件统一走 `send_control`（不阻塞、不丢弃）。
- 事件分类：data = `FrameReady`/`Tick`/`Log`/`AutoRaiseUpdate`/`RecorderProgress`；control = `PreviewConnected`/`PreviewError`/`PreviewDisconnected`/`WorkerStream`/`Transport`/`WorkerStopped`/`RecorderStopped`/`ReplayAnalyzed`。
- 新增单测：`notify_frame_rolls_back_pending_when_data_channel_full`、`notify_frame_coalesces_burst_into_single_event`、`control_event_is_delivered_while_data_channel_is_full`。
- 验证：`cargo test -p fgo-gpui` → 3 passed；`cargo check --workspace --all-targets` ✅；`cargo build --release -p fgo-gpui` ✅。
- `cargo test --workspace`：⚠️ `fgo-scene` 6 failed（与基线完全相同的 6 个既有失败）；`fgo-device`/`fgo-battle`/`fgo-gpui` 全部通过，无新增失败。
- 手动冒烟：需要模拟器窗口，未在本会话执行，留待真机验证。