# AP 确认后等待与周回回放（SAK-59 / SAK-60，已确认）

## 目标
T345 至 T357 找果实并点击决定，T358 残留弹窗继承整个 ApEmpty 的连续帧数，首帧即超时。确认后的等待应与找果实耗时无关。

## 开源调研
[Tokio timeout](https://docs.rs/tokio/latest/tokio/time/fn.timeout.html) 将超时绑定到具体操作。[FGA Refills](https://github.com/Fate-Grand-Automata/FGA/wiki/Battle#refills) 将补充次数作为资源限制。沿用本项目同步帧循环与原有 12 帧预算，独立于画面 streak，无需异步运行时。

## 范围与非目标
仅 fgo-scene 的 AP 等待及 SceneRunner 离线回放。保持 OCR、资源限制、其他场景计数和加载保护。先以 AP 验证回放方法，不改其他作业。

## 接口与状态契约
成功发出确认后创建独立等待记录。残留弹窗共享同一预算，加载由现有加载守卫负责。跳转证据优先，只记账一次。无响应超时停止，禁止再点或预扣。日志记录等待进度。

## 验收
回放短选果和 T345 长选果、旧帧与交替弹窗、加载、助战、超时、次数上限。旧实现先复现 T358，修复后运行 cargo test --workspace 和 release 构建。仅模拟设备。

## 止损
连续三次失败仅回退本次改动，重新定位。
