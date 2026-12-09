# Feature Spec: `FGA` 愚人节四格漫画风 (Riyo Manga Edition) GUI 重构与 Q 版 Saber 图标 / macOS 打包

> Date: 2026-12-08 | Design System Reference: `DESIGN.md`

## 1. 目标与问题 (Goal)
- 彻底替换 `fgo-gui` 原有的复古「阿特拉斯院手札」界面，先重构信息架构（运行态控制台与 3 子页 `编队与配置` 解耦、统一单行顶栏），再按用户最新审美决策切换为 **「`FGA` · 愚人节四格漫画风（Riyo Manga Edition）」**：暖奶白漫画纸面 + 缝隙极淡网点底纹 + `1.8px #362620` 墨褐粗描边与硬阴影 + 6 枚 Riyo 双色墨线图标 + Q 版 Saber 三原色（骑士蓝 / 呆毛金 / 翡翠绿 / 绯红）+ 待机 Q 版 Saber 漫画气泡。
- 将软件正式定名为 `FGA`，嵌入用户选定的 **方案 C（官方愚人节 Q 版 Saber 原图直裁）** 作为窗口/侧栏/macOS App 图标，并提供零外部依赖的 `FGA.app` + `AppIcon.icns` 打包脚本。

## 2. 开源方案调研 (Prior Art)
- **已调研项目**：`Linear` / `Raycast`（深色冷调扁平层级 + 单行顶栏 + 克制信号色）、`Fate-Grand-Automata` & `chaldea-center/chaldea`（高密度任务/养成信息分区与深底图标高对比展示）、`egui 0.31` 原生 `ViewportBuilder::with_icon` + `include_bytes!` + macOS `iconutil` 打包 `.icns`。
- **采用的核心思路**：
  1. 保持 Pure Rust `eframe`/`egui` 零新增重型依赖，保留 30–60fps Scrcpy VT 1080p 直出性能；
  2. 运行态（`控制台`）与低频配置（`编队与配置` 3 子页）彻底解耦，最大化游戏视口与战斗视觉 HUD 面积；
  3. 用 `DESIGN.md` 固化 4 层冷深灰表面色、4 档字号（最小 12px）、嵌套圆角公式和 `de-slop` 去冗余清单。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `DESIGN.md`（新增）：全局视觉与信息架构规范。
  - `rust/crates/fgo-gui/assets/app_icon.png`（新增）& `tools/build_macos_app.sh`（新增）：Q 版 Saber 512×512 图标与 `dist/FGA.app` + `AppIcon.icns` 一键打包脚本。
  - `rust/crates/fgo-gui/src/theme.rs` & `widgets.rs`：替换为 Riyo Manga Light 愚人节四格漫画主题系统（暖奶白画布 + 缝隙网点底纹、无衬线+等宽字体、`1.8px` 墨线卡片与 3px 硬阴影、`comic_titled_card` 色带卡片头、6 枚 Riyo 双色墨线矢量图标、实体按压感按钮、浅色技能刻度盘与滑块）。
  - `rust/crates/fgo-gui/src/main.rs` & `viewport.rs`：左侧 196px 双分组导航栏（Q 版 Saber `APRIL EDITION` 贴纸头 + 墨线图标 + 呆毛金选中条 + 底部设备卡片）、统一单行 54px 漫画顶栏、双层漫画画框视口（待机态显示 Q 版 Saber + 自适应对话气泡，直播态纯净 16:9 画面）、右侧色带任务/HUD 卡片、底部折叠日志卡片与 3 子页 `编队与配置`。
  - `rust/crates/fgo-gui/src/{roster_ui.rs,mystic_code_ui.rs,support_tab.rs,pipeline_tab.rs,auto_raise_tab.rs,replay_tab.rs}`：全面切换至愚人节四格漫画浅色色板与深底图标徽章（保障 FGO 官方透明金色职阶与素材图标在浅纸上的高对比度）。
- **不改（Non-Goals）**：
  - 不修改 `fgo-scene`、`fgo-battle`、`fgo-detect`、`fgo-device` 任何自动化逻辑或持久化配置文件格式（`config/*.json` 100% 兼容）。

## 4. 验收标准 (Definition of Done)
- [x] `cargo test -p fgo-gui` 全部通过，`cargo build --release -p fgo-gui` 0 警告。
- [x] 运行 `tools/build_macos_app.sh` 成功生成 `dist/FGA.app`（含有效 `AppIcon.icns` 与 `Info.plist`）。
- [x] 使用 `FGO_GUI_INITIAL_TAB` + `FGO_GUI_DUMP_SCREENSHOT` 实机截取 `Dashboard`、`Config`（`Support`/`Assets`/`Device`）、`AutoRaise`、`Pipeline`、`Replay`、`Logs` 共 8 张 Retina 截图，经两轮 `de-slop` 视觉审查并修复重叠/冗余/裁切后全部通过验收。
