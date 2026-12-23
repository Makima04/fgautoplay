# 订单触发 BlueStacks Air 冷启动与单场实机验收

## 1. 目标与问题
已配置的模拟器未启动时，Worker 接单后启动对应实例，等待 Android 就绪，启动国服、核对已授权账号、执行一场指定周回并回传结果。

## 2. 开源方案调研
- 参考 [android-emulator-runner](https://github.com/ReactiveCircus/android-emulator-runner/blob/main/src/emulator-manager.ts) 使用目标设备的 sys.boot_completed 和总超时，补充游戏包检查。
- 参考 [MAA 的蓝叠配置识别](https://github.com/MaaAssistantArknights/MaaAssistantArknights/issues/1884)。本机 Player.log 确认 macOS 使用 --instance，按 bluestacks.conf 读取端口，不猜第二个窗口的端口或按窗口顺序选取。

## 3. 范围与非目标
- 支持本机 5555 和 5565 各自绑定的实例，订单只启动指定的一个，复用已就绪实例。保留现有演示和手动启动模式。
- 不并发、不跨账号调度、不修改模拟器配置、不处理密码或验证码、不消耗苹果或圣晶石。

## 4. 接口与状态契约
- fgo-dispatch 实机配置增加可选 FGO_INSTANCE。接单后校验实例与本地 ADB 地址，启动期间维持租约。端口冲突、启动超时、账号或目标不确定时停止并转待核查。
- 实机验收使用独立订单库，一次只领一单，按用户确认的账号、关卡和体力预算执行。记录各阶段与通关数，不入库账号或个人截图。

## 5. 验收标准
- [x] 测试端口映射、错误绑定、重复启动保护和等待逻辑，运行 cargo test --workspace 和 cargo check -p fgo-gpui。
- [x] 分段验证网页提交、自动接单、指定实例冷启动、游戏启动、首次短信登录交接、指定关卡一次、网页 1/1。意外停机不重下已消耗体力的订单。
- [x] 后续另获一场授权，已验证同一笔订单从冷启动到恢复已授权账号、结算，全程无需人工操作。见[无人值守实机记录](20261223_dispatch_cached.md)。

## 6. 止损规则
同一问题连续三次修复失败则撤回对应修复并重新定位。新增实机缺陷按 AGENTS.md 的 Linear 归因规则处理。

## 7. 用户追加确认
- 两个实例均可用，本次使用 5555。账号尚未登录，增加本机交互登录交接，等待期间维持租约，不向网页传递手机号、密码或短信。
- 用户已明确同意当前国服「用户协议与隐私政策」并要求自动点击。参考 [MaaFramework 的 ROI 与 OCR 目标定位](https://github.com/MaaXYZ/MaaFramework/blob/main/docs/en_us/3.1-PipelineProtocol.md)，以本机单次命令授权，限定该订单、游戏前台和当前弹窗标题、正文与双按钮，禁止持久通用同意开关。
- [SAK-86](https://linear.app/saki0214/issue/SAK-86) 在 BlueStacks 上按包名启动返回 0 但无法解析 Intent。改用 Android 解析出的明确入口，并核对前台。

## 8. 滚动列表根因方案
- [SAK-87](https://linear.app/saki0214/issue/SAK-87) / [SAK-88](https://linear.app/saki0214/issue/SAK-88)。实机两个列表首屏均不含目标。日常入口在体验关卡之后，初级宝物库在种火、修炼场之后。发现问题时停机，未出击。
- 复用 ScrollListOp，识别父页面后按列表反馈滚动，停稳重读候选，超时或页面变化则拒绝盲点。日常本按标题与同一行 AP 校验，禁止给当前活动配置固定滚动次数。验收为从终端完整重走两层导航，仅执行已授权的 10 AP 初级一场。

## 9. 实机记录（2026-12-22 至 23 日）
- 本次使用主实例 `Tiramisu64`。第一笔订单触发模拟器冷启动，Android 就绪后游戏启动失败。第二笔在修复入口解析后启动游戏，完成首次登录交接，在菜单未找到目标时停止。两笔均核查后关闭，均为 0 场。
- 登录采用 `manual`。经本人确认，单次命令点击游戏协议、切换到官方登录窗口。资源下载、手机号与短信申请、标题和公告步骤有人工操作，本人完成短信验证并确认账号。Worker 在收到 `READY` 后核验终端。
- 第三笔复用已启动的实例与已授权会话。Worker 自动接单、拉起游戏、通过终端核验，进入迦勒底之门和每日任务，在每日任务列表滚动 6 次，核对「打开宝物库之门 初级」与 AP 10 后自动选助战、出击、战斗并结算。
- 日志只有一次 `Formation start_quest`，最终为 `QuestDetail farm_runs_completed`。游戏显示初级「上次执行」「完成」，AP 从 139/139 降至 129/139，未补体力。数据库为 `completed`、网页重新查单为「委托已完成」1/1。已停止临时实机服务和 Worker，保留模拟器会话。
- [启动与登录说明](../../../rust/crates/fgo-dispatch/README.md)包含本次导航与单场 AP 上限配置。第二实例仅验证配置映射，未启动。
- 工作区测试 585 项通过、13 项默认忽略、0 项失败。另行运行默认忽略的 PostgreSQL 端到端测试，通过。GPUI 编译检查与 fgo-dispatch Clippy 通过。
