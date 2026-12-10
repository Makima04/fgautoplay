# Feature Spec: 典籍象牙白 · 阿特拉斯院炼金手札风格重构（Light Arcane Luxury Editorial）

> Date: 2026-12-05 | Status: Done (Verified via Unit Tests & Real macOS Retina Render)

## 1. 目标与问题 (Goal)
- 将 `fgo-gui`（重点为「从者自动养成」工作台与全局左侧导航/壳层）从原暗色后台管理风格（Chaldea Obsidian）彻底重构为亮色系 **「典籍象牙白 · 阿特拉斯院炼金手札（Light Arcane Luxury Editorial）」** 视觉与交互系统。
- 消除深色压抑感、厚重蓝底导航块、纯文字勾选列表以及右侧嵌套暗色素材小框，替换为纸张质感基底、高对比度衬线排版、等宽数字对齐、9 职阶矢量图标栏、紧凑从者视觉网格、横向塔罗铭牌队列、复古黄铜技能刻度盘、极细古铜游标滑块与高留白水平分割线炼金配方表。

## 2. 开源方案调研 (Prior Art)
- **已调研项目与生态实践**：
  - `chaldea-center/chaldea` & `atlasacademy/apps`：星级 + 9 职阶双层筛选与实时素材/QP 汇总联动的信息架构。
  - `egui 0.31` / `epaint 0.31` 原生图形与排版能力：
    - `FontFamily::Name("serif" / "serif_bold" / "numeric")` + `FontData::index` 精准加载 macOS 原生高对比度衬线体（`Didot.ttc` + `Songti.ttc [6]` 宋体-简常规 / `[1]` 粗体；若 `assets/fonts/` 或 `~/Library/Fonts/` 装有 `Noto Serif SC` / `Playfair Display` / `Inter Light` 则优先加载）与等宽纤细数字体（`.SF NS Mono Light` + `Hiragino Sans GB W3` + `Apple Symbols`），配合 `TextFormat::extra_letter_spacing` 原生实现 `tracking-wider` 宽字距与真正像素级 `tabular-nums` 对齐。
    - `epaint::Mesh` 顶点插值着色原生渲染硬件加速流金古铜渐变按钮（`#B8925A → #8F6B38`），`TextureWrapMode::Repeat` 128×128 确定性程序纹理实现 2% 羊皮纸噪点基底。
    - 零外部依赖的归一化 SVG 路径矢量绘制引擎（支持 `M/L/C/Q/Z` 贝塞尔曲线与多边形，Retina 2x 矢量锐利渲染）绘制 9 个独立 FGO 职阶徽章图标。
- **不采用某些方案的原因**：
  - 不引入 `resvg`/`usvg` 重型依赖链或切换 WebView/HTML 壳层，保持项目 Pure Rust `eframe`/`egui` 零额外 Cargo 依赖的极速构建与原生 macOS 体验。
  - 不使用粗糙游戏截屏头像直贴卡片，改为与羊皮纸典籍语言完全统一的「按稀有度镶边职阶徽章头像」视觉卡片。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `rust/crates/fgo-gui/src/theme.rs`：Light Arcane 完整色板（`#F4EFE6`、`#FCFBF7`、`#A68452`、`#231F1D`、`#6E655D`、`#B8925A→#8F6B38`、`#236B58/#EBF3F0`、`#A63A3A/#F9EFEF`）、2% 羊皮纸噪点纹理生成器、多族衬线/等宽纤细字体加载与 `tracking-wider` 排版辅助函数。
  - `rust/crates/fgo-gui/src/class_icons.rs`（新增）：`ClassFilter`（9 职阶枚举与全部 17 种 Atlas `class_name` 精确映射）+ `RarityFilter`（全部/★5/★4/★3/★1-2）+ 9 枚独立 SVG 矢量职阶图标渲染器与稀有度职阶徽章头像。
  - `rust/crates/fgo-gui/src/widgets.rs`：典籍象牙卡片（1px 0.28 古铜框 + 古典四角极细角线）、极简垂直目录线导航项（`✦` 星芒 + 古铜文字）、流金古铜渐变按钮、复古黄铜技能刻度盘、极细古铜游标滑块、塔罗牌铭牌与浅色语义徽章。
  - `tools/sync_ui_icons.py`（新增）& `data/ui_icons/`：从 Atlas Academy 官方静态 CDN 同步全量官方游戏原版 PNG 图标——19 枚金色职阶图标（9 筛选栏 + 全部 Extra 子职阶）、146 枚透明背景强化素材图标、447 枚 CN 全图鉴 128×128 从者头像。
  - `rust/crates/fgo-gui/src/icon_store.rs`（新增）：独立后台解码线程 + `egui` 纹理缓存（`IconStore`），按需异步加载职阶/从者/素材原版游戏图标，缺失时无缝回退至矢量徽章，不阻塞 UI 主线程。
  - `rust/crates/fgo-gui/src/auto_raise_tab.rs`：三段式筛选（星级 + 9 职阶官方游戏金色图标栏 + 搜索）+ 从者官方头像与右下角职阶徽章视觉网格 + 横向塔罗牌铭牌队列（内嵌官方从者头像与职阶徽章）+ 3 联黄铜刻度盘 & 游标滑块 + `p-6`（26pt 内边距）水平分割线炼金配方表（左侧镶嵌官方透明素材图标 + 队列人数 / 总 QP / 白方块上限 + 可买/不可买分区 + 需求量/单价/小计右对齐实时联动）。
  - `rust/crates/fgo-gui/src/main.rs` 及同级面板（`pipeline_tab.rs`、`support_tab.rs`、`roster_ui.rs`、`mystic_code_ui.rs`、`viewport.rs`）：全局统一亮色典籍视觉与可读性，清理所有深色硬编码字色，支持 `FGO_GUI_INITIAL_TAB` 环境变量便于截屏回归检验。
- **不改（Non-Goals）**：
  - 不修改 `fgo-scene`、`fgo-battle`、`fgo-detect`、`fgo-device` 任何自动化/OCR/配置持久化逻辑（保持 `config/auto_raise.json` 格式与安全红线 100% 兼容）。

## 4. 接口与状态契约 (Design Contract)
- `FgoApp` 新增状态字段：`auto_raise_rarity_filter: RarityFilter`（替换原 `u8`）、`auto_raise_class_filter: ClassFilter`、`parchment_noise: Option<egui::TextureHandle>`。
- 筛选纯函数与格式化纯函数（`RarityFilter::matches`、`ClassFilter::matches`、`format_qp_cn`、`step_skill_dial` 等）全部内置单元测试。
- 字体加载兼容非 macOS 或缺失系统字体时优雅回退至 `egui` 默认字体，绝不 panic。

## 5. 验收标准 (Definition of Done)
- [x] `fgo-gui` 新增单元测试覆盖：5 档星级筛选、9 职阶（含 10 种 Extra 子职阶）筛选、QP 格式化与白方块汇总联动、字体 TTC 索引与噪点纹理生成、技能刻度盘 1..=9 边界钳制（11/11 通过）。
- [x] `cargo test -p fgo-gui` 全部通过，且 `cargo build --release -p fgo-gui` 零警告编译通过（注：`fgo-battle`/`fgo-detect` 工作区存在本任务前已有的未提交 WIP 变更，未触碰）。
- [x] 启动真实 `fgo-gui` 窗口并对自动养成工作台完成 4 轮实拍 Retina 截屏迭代审查（`auto_raise_v1..v4.png`），逐条对照设计规范与 `de-slop` 视觉清单验证通过。

## 6. 止损规则
- 同一视觉/编译问题连续修 3 次未通过 → 回退至最后可用版本并重新定位根因。
