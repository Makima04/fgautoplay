# 自由周回运行中调整目标场次（已确认）

## 1. 目标与问题
截图 T2032 显示 7/5，同次日志 T1963 记录 `free_farm_repeat runs=7/10`。按钮仅保存设置，后台按启动快照决定是否继续。让增减在下一次出击判断前生效。Linear SAK-61 / SAK-62。

## 2. 开源方案调研
[Tokio watch](https://docs.rs/tokio/latest/tokio/sync/watch/index.html) 只保留最新值，适合目标总数。现有同步线程只需共享一个整数，采用 [Rust AtomicU32](https://doc.rust-lang.org/std/sync/atomic/struct.AtomicU32.html)，无需异步通知或排队累加。

## 3. 范围与非目标
仅控制台自由周回的 -1、+1、+5、两处进度和继续出击判断。保持设置持久化，不改一条龙、战斗策略、补体力上限或 OCR。

## 4. 接口与状态契约
- fgo-gpui main.rs、worker.rs 每次启动建立独立的 Arc<AtomicU32>，按钮写入最新总数，进度读取同一目标。停止后不自动重启。
- fgo-scene loop_runner 将所有自由周回上限判断和日志统一到同一目标读取入口，每次决策取一次快照。无共享值时沿用配置。
- 0 仍为无限。正数目标已达到时打完已开始的场次，下一次判断不再出击。保留真实完成数，不撤销已发出的点击。

## 5. 验收标准
- [x] live_farm_extend：5 加到 10，第 5 场继续，第 10 场停止，覆盖再次出击弹窗及返回关卡路径。
- [x] live_farm_reduce：10 减至 5，已完成 7 场且第 8 场已开始时，打完第 8 场停止。
- [x] live_farm_session：连续增减、无限与有限切换、重启隔离，显示与决策一致。
- [x] 对照 T2032 场景检查进度与日志，运行 cargo test --workspace，检查 fgo-gpui 编译警告。

## 6. 止损规则
连续三次未通过验收则停止，回滚本次修复并重新定位，保留原有工作区修改。
