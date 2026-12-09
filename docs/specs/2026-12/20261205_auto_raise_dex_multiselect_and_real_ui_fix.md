# Feature & Root-Fix Spec: 账号从者图鉴识别 + 多选自动养成队列 + 真机 UI 全链路修复

> Date: 2026-12-05 | Status: Done (Verified on Real Device, Linear SAK-15)
> Linear Root-Cause Gate: `rc:ocr-gap` 已累计 4 次（≥ 3），本 Spec 作为结构性 `problem:root-fix` 方案，以**真机截图回归 + 闭环校验**替代所有拍脑袋 mock 文本与盲点坐标。

## 1. 目标与问题 (Goal)
根据真机实际操作（20 帧国服 1920×1080 实拍 + 同步 macOS Vision OCR `minHeight=0.03` 实测）与 `logs/latest.log` 复盘，当前自动养成（`auto_raise.rs` / `screen_graph.rs` / `auto_raise_tab.rs` / `roster_scanner.rs`）存在系统性架构缺失与真机 UI 全面错位：

1. **无法从账号图鉴识别已有从者，也不支持多选与自动选人**：
   - `auto_raise.rs` 从未实现选人逻辑（`cfg.servant_id` 仅查表不选人）；从 `强化菜单` 切入 `从者强化` / `灵基再临` / `技能强化` 时默认处于「未选从者」空槽状态，导致 `技能强化` 误判完成、`从者强化` 在空槽死循环。
   - 现有 `roster_scanner.rs` 试图用 OCR 读列表里的从者名字，但 FGO 从者选择网格**完全不显示从者名字**（仅显示头像 + `等级xx/xx` + `获得EXP 2倍` / `可以强化` 遮挡字样）；且本地 `face_atlas_asc*.png` 仅覆盖 5/447 名从者。
2. **国服真机 UI 文本、布局、OCR 阈值与现有假设大面积不符**（真机实测逐项暴露）：
   - **选种火**：按钮实为 `推荐选择`（非 `自动选择`），且点击后会弹出 **`推荐素材选择`** 二级弹窗，需再点击 **`执行`** 才会填充种火；当前 fallback 坐标 `(1050, 135)` 落在按钮上方直接点空。
   - **强化确认弹窗**：国服弹窗文案为 **`是否进行强化合成?`**（非 `要进行`），`has_confirm_modal` 恒为 `false`。
   - **等级与满级/再临分支**：
     - 选中种火后右侧会出现预览 `等级 25/25`，`parse_level_pair` 未限定左侧 ROI 易错读预览等级；
     - 满破未满级右侧同时出现普通文字 `通过灵基再临` 和按钮 **`前往灵基再临`**，原 `find_button("灵基再临")` 会点到上方不可点击文字；
     - 满破满级（如 5★ Lv.90 / 4★ Lv.80 / 圣杯 100）会出现 **`前往圣杯转临`**，必须硬拦截并直接切技能强化。
   - **灵基再临与技能强化（致命错位）**：
     - 灵基再临页右侧带有 **`获得纯净棱镜×1`** 与 `升级剩余`，导致 `classify_nav_screen` 将**所有灵基再临页误判为 `PurePrismShop`**；
     - 技能为**横向 3 列**（非纵向），等级格式为 **`等级 2/10`**（带 `/` 且无 `Lv.`），未开放技能为空灰框（无 `未开放`），导致 `parse_skill_levels` 恒返回 `[None, None, None]` 并秒报完成；且 `step_upgrade_skills` 从未点击切换 1/2/3 技能槽。
     - 必要道具计数为两行 **`所需 N` / `持有 M`**（非 `M/N`），导致 `parse_material_pairs` 恒为空；且在金色秘石高亮背景上，全屏 `minHeight=0.03` OCR 会漏掉个位数 `5`/`7`，同时两格需求数相同（如 `5` 与 `5`）时按 `needed` 匹配会张冠李戴。
     - 国服 QP 文本为 **`量子`**（`强化所需量子` / `持有量子` / `量子不足`），非 `QP不足`。
   - **选人界面与主菜单/商店导航错位**：
     - 从者选择网格顶部标题仍为 `从者强化` / `技能强化`，`classify_nav_screen` 将选人列表误判为强化主页；
     - `达·芬奇工房` 顶部 OCR 含 `达•芬奇工房`（U+2022）且入口为 `纯净棱镜兑换`（位于第 4 项），原代码因主页同时含 `纯净棱镜` 与 `剩余15日`/`交换` 而把商店主页误判为 `PurePrismShop`；
     - 进入 `纯净棱镜兑换` 后顶部标题仍是 `达·芬奇工房`（全屏无 `纯净棱镜` 字样），余额在左下 `所持数`，库存 `剩余`/`100次` 分两行且在素材名下方 ~113px，全屏 OCR 还会漏读白字黑边 `祸骨`；
     - 点击素材后弹出数量滑条弹窗（默认 `1`，按钮为 **`交换`** 非 `决定`），原代码从未调数量且匹配不到 `交换`。
     - `MenuOverlay` 的 `关闭` 在 `(1187, 470)` 而非 `(1188, 675)`（底部是 `个人空间`）。

**本 Spec 目标**：
1. 新增 **账号从者图鉴扫描器（`个人空间 -> 图鉴(从者) -> 灵基一览`）**：利用 `编号顺序 升序` 6 列规则网格 + `编号 N` 锚点推算 + `未召唤`/灰卡饱和度判定，100% 精确识别当前账号已召唤的从者 ID 列表，并在扫描时顺带缓存每名从者的实战头像缩略图，写入 `config/roster.json`（按账号隔离）。
2. 改造 **自动养成 GUI 与队列引擎**：基于当前账号已识别图鉴展示可搜索、可按星级/职阶筛选的**多选从者列表 + 有序养成队列**（支持全队列统一目标或单从者覆盖，保留「不喂圣杯 / 技能硬锁 ≤ 9」红线）。
3. 实现 **确定性自动选人闭环**：在 `从者强化` / `灵基再临` / `技能强化` 选人网格中，利用游戏内置 **`筛选设定`（稀有度 + 职阶）** 将候选瞬间缩小至 1~8 人，采用**避开中央文字遮挡的上半脸 ROI 匹配**（融合图鉴抓拍头像 + Atlas `face_atlas_asc0..3` + `portrait_fgopy`）选中从者，并在进入强化页后通过**左侧圣肖像卡片 OCR（名称 + 职阶 + 星级）闭环核验**；未在 `持有从者` 中找到（如在灵基保管室或已变还）时明确记录原因并自动跳过队列下一位。
4. 基于 20 张真机截图与实测 OCR，全面修复 `ScreenGraph`、`ServantEnhance`、`Ascension`、`SkillEnhance`、`PurePrismShop`（含精准数量调整与动画/弹窗跳过）并沉淀为**离线真机截图回归测试套件**。

## 2. 开源方案调研 (Prior Art)
- **已调研项目**：
  - `Fate-Grand-Automata (FGA)`：利用游戏内置「推荐选择 / 自动选择」喂种火、满级直跳再临、逐技能强化与缺素材跳过机制；但它要求用户手动进从者页、不支持多从者队列与白方块补货。
  - `FGO-py` / `Atlas Academy Game Data API`：全量 CN 静态元数据（`collectionNo`、`className`、`rarity`、`ascensionMaterials`、`skillMaterials`、`face` 图标）与头像匹配思路。
  - `TohnoCoding/fgochecklist` / `LeafLu0315/fgo`：基于 `collectionNo` 图鉴编号管理账号持有表。
- **采用/借鉴的核心思路**：
  - **图鉴扫描采用「编号网格几何 + OCR 锚点 + 色彩/亮度二分类」**：实测 `图鉴 -> 灵基一览` 全量 1..459 连续排布且 `未召唤` OCR 命中率 100%，用同行任意 2 个 `编号 N` 锁定整行 6 格编号，彻底解决高亮底色漏读 `编号 1/2/4` 的问题，同时顺手裁剪保存账号实时头像作为选人模板。
  - **强化选人采用「游戏原生 `筛选`(星级+职阶) + 抗遮挡上半脸模板 + 圣肖像 OCR 闭环核验」**：相比全箱暴力滑动扫描，搜索空间从 100~400 张降到 1~8 张，既快又杜绝选错同名异星从者（如 5★ 呆毛 vs 4★ 黑呆）。
  - **素材缺口采用「固定 5 槽 ROI 放大数字 OCR + 红字像素检测 + 必要时点击详情弹窗确认精确中文名」**：彻底解决金秘石全屏 OCR 漏读个位数及同需求数量张冠李戴问题。
- **不采用某些方案的原因**：
  - 不依赖纯 OCR 读 `持有从者` 网格名字（游戏网格根本没有名字）；
  - 不使用全图暴力 SIFT/模板匹配 447 名从者（慢且容易被 `获得EXP 2倍` / `可以强化` 遮挡破坏）。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `tools/gen_enhance_db.py` & `data/enhance_materials_cn.json`：补充 `class_name` 与国服 `筛选设定` 职阶标签（`剑士`/`魔术师`/`兽` 等）。
  - `rust/crates/fgo-scene/src/formation.rs` & `roster_scanner.rs`：
    - `AccountRoster` 增加 `dex_servant_ids: Vec<i32>`（及扫描时间）；
    - 新增 `scan_servant_dex(...)` 自动扫描 `个人空间 -> 图鉴(从者) -> 灵基一览`（支持从图鉴页或自动导航进入），识别全部已召唤 `collectionNo` 并缓存上半脸缩略图到 `config/dex_faces/<id>.png`；
    - 新增 `select_servant_in_enhance_picker(...)`（`筛选` 星级+职阶 → 上半脸匹配 → 左侧圣肖像 OCR 闭环核验 → 退出前复原筛选）。
  - `rust/crates/fgo-scene/src/screen_graph.rs`：
    - 新增 `NavScreen` 节点：`ServantEnhancePicker`、`AscensionPicker`、`SkillEnhancePicker`、`MyRoom`、`DexMenu`、`DexSpiritOrigin`；
    - 修复 `MenuOverlay` 关闭 ROI、`ShopMenu`（`达•芬奇工房` / `纯净棱镜兑换`）、`PurePrismShop`（`所持数` + `兑换【技能强化&灵基再临素材】` 特征，不再与 `Ascension` 的 `获得纯净棱镜×1` 冲突）。
  - `rust/crates/fgo-scene/src/auto_raise.rs`：
    - 重构 `AutoRaiseConfig` 支持多选队列 `servant_queue: Vec<AutoRaiseTarget>`（兼容旧字段反序列化）；
    - 完整修复 `ServantEnhance`（`推荐选择` → `推荐素材选择/执行` → `强化` → `是否进行强化合成?/决定` → 跳过升级演出 → 识别 `前往灵基再临` 直跳 / 识别 `前往圣杯转临` 硬停升级转技能）；
    - 完整修复 `Ascension`（`所需/持有` 固定槽 ROI 数字 OCR + 红字缺口检测 + 弹窗名核验 + 跳过再临演出与 `获得纯净棱镜` 奖励弹窗 + `前往从者强化` 回跳）；
    - 完整修复 `SkillEnhance`（横向 3 槽 `等级 X/10` 解析、主动点击切换目标技能槽、跳过未开放空槽与已达标/Lv.10 槽、红字素材缺口检测）；
    - 完整修复 `PurePrismShop`（`所持数` 余额解析、行内 `剩余`/`N次` 跨行解析、白字黑边素材名 ROI 增强 OCR + 模糊匹配、点击后通过滑条/`+`/`-` 精准调至 `deficit` 并校验 `需要 纯净棱镜` 与 `交换 <素材> <N> 个` 后点击 `交换` 并关闭结果弹窗）。
  - `rust/crates/fgo-gui/src/auto_raise_tab.rs` & `worker.rs`：
    - 集成「扫描账号图鉴」按钮与已识别从者数量显示；
    - 改为**从账号图鉴多选从者 + 队列管理（上移/下移/移除/批量预设）+ 逐从者执行状态与跳过/停机明细**。
  - `artifacts/raw/auto_raise/`：归档本次实拍的真机样本截图用于离线回归单测。
- **不改（Non-Goals）**：
  - 绝不自动圣杯转临（Palingenesis），绝不升 10 级技能（硬锁 ≤ 9）。
  - 不实现礼装搓丸子（CE Bomb）、不自动从灵基保管室取出从者、不自动消耗绿/金方块或刷素材本。
  - 不改动 `fgo-battle` 战斗物理/搜索求解器与主线/周回 `SceneRunner` 核心战斗逻辑。

## 4. 接口与状态契约 (Design Contract)
- **涉及的 crate / 文件**：
  - `tools/gen_enhance_db.py` → `data/enhance_materials_cn.json`
  - `rust/crates/fgo-scene/src/formation.rs`
  - `rust/crates/fgo-scene/src/roster_scanner.rs`
  - `rust/crates/fgo-scene/src/screen_graph.rs`
  - `rust/crates/fgo-scene/src/auto_raise.rs`
  - `rust/crates/fgo-gui/src/auto_raise_tab.rs` & `worker.rs`
- **核心数据结构变更**：
  ```rust
  #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
  pub struct AutoRaiseTarget {
      pub servant_id: i32,
      /// None 表示继承全局 target_level（运行时仍硬 clamp <= natural_max_level）
      pub target_level: Option<u8>,
      /// None 表示继承全局 target_skills（运行时仍硬 clamp <= 9）
      pub target_skills: Option<[u8; 3]>,
  }

  #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
  #[serde(default)]
  pub struct AutoRaiseConfig {
      /// 有序多选养成队列；为空且 legacy `servant_id` 也为空时，回退强化当前已选中从者
      pub queue: Vec<AutoRaiseTarget>,
      /// 兼容旧配置的单从者字段
      pub servant_id: Option<i32>,
      pub target_level: u8,           // 默认 90（运行时自动截断到该从者自然上限）
      pub target_skills: [u8; 3],     // 默认 [9, 9, 9]（硬锁 <= 9）
      pub auto_buy_pure_prism: bool,  // 默认 true
      pub max_pure_prisms: u32,       // 默认 200（整次批处理总预算上限）
      /// 遇到单名从者缺不可购买素材或不在持有从者中时，是否记录后继续队列下一位
      pub continue_on_servant_blocked: bool, // 默认 true（QP/种火/白方块耗尽仍全局停机）
  }
  ```
- **状态机流程（单从者闭环，外层按 `queue` 顺序推进）**：
  1. `SelectServant(ServantEnhance)`：导航到 `ServantEnhance` → 若左侧未选中或圣肖像不匹配当前 `servant_id`，打开选人网格 → `筛选(稀有度 + 职阶)` → 上半脸匹配候选 → 点击进入并核验左侧圣肖像（名称 + 职阶 + 星级）→ 复原筛选；若筛后找不到则记为 `NotInActiveBox` 跳过下一位。
  2. `LevelUp`：左侧 ROI 读 `等级 cur/cap`；
     - 出现 `前往圣杯转临` 或 `cur >= eff_target_lv` → 进入 `SelectServant(SkillEnhance)`（若目标技能均 ≤ 1 则直接本从者完成）；
     - 出现 `前往灵基再临` 且 `cap < eff_target_lv` → 直接点击 `前往灵基再临` 进入 `Ascend`（无需重选从者）；
     - 提示 `请选择想在强化时使用的卡牌` → 点 `推荐选择` → 弹窗点 `执行`；
     - 提示 `请点击「强化」按钮` → 点 `强化` → 弹窗 `是否进行强化合成?` 点 `决定` → 跳过升级动画回读。
  3. `Ascend`：先核验未误判为商店且已选中目标从者；对 5 个固定道具槽做 ROI 数字 OCR + 红字检测；
     - 若有缺口 → 查 Atlas + 必要时点击红字道具格读弹窗确认精确名 → 不可买则记录并按 `continue_on_servant_blocked` 跳过/停机；可买且在预算内则切 `BuyPurePrism(return=Ascend)`；
     - 无缺口 → 点 `强化` → 确认弹窗点 `决定` → 跳过再临演出 & 关闭 `获得纯净棱镜` / `技能开放` 弹窗 → 点击 `前往从者强化`（或经 `ScreenGraph` 返回）回 `LevelUp`。
  4. `UpgradeSkills`：进入 `SkillEnhance` 并通过同一确定性选人闭环选中当前 `servant_id` → 横向 3 槽解析 `[Option<u8>; 3]`（匹配 `等级 X/10`，空灰槽为 `None`）→ 对每个 `cur_lv < target_lv` 的已开放技能主动点击对应技能槽图标 → 检测 `所需道具不足` 与 5 槽 ROI 缺口 → 齐则点 `强化` + 确认 + 跳演出；缺可买素材则切 `BuyPurePrism(return=UpgradeSkills)`；缺不可买素材（辉石/魔石/秘石）则记录缺口并继续尝试其余技能。
  5. `BuyPurePrism`：导航 `MenuOverlay -> ShopMenu -> PurePrismShop` → 读左下 `所持数` 校验余额 → 在右侧列表区域滑动 + 增强 OCR 定位目标素材名 → 校验跨行 `剩余`/`N次` → 点击打开兑换弹窗 → 用滑条与 `+`/`-` 精确调至 `deficit` 并二次核验 `交换 <素材> <deficit> 个` → 点 `交换` → 关闭兑换完成弹窗 → 全部补齐后返回 `return_stage`（并在回到强化页后自动重新选中当前 `servant_id`）。
- **边界情况处理**：
  - 同名异星从者（如 5★ 阿尔托莉雅 vs 4★ 阿尔托莉雅〔Alter〕）：筛选已锁定星级 + 职阶，选后同步核验星级。
  - 图鉴有记录但当前在 `灵基保管室` 或已变还的从者：筛选后找不到直接记 `Skipped(NotFoundInBox)` 继续下一位，不死循环。
  - 白方块/量子/种火全局耗尽：触发全局停机并输出汇总报告（已完成列表 + 跳过/缺口清单 + 已耗白方块数）。
  - 非 macOS 环境：所有解析器、图鉴网格推算、状态机均基于 mock `OcrBox` + 离线图像单测运行。

## 5. 验收标准 (Definition of Done)
- [x] **真机 26 帧离线回归单测**（基于 `artifacts/raw/auto_raise/*.png` 实测 OCR / 像素）：
  - `classifies_all_real_auto_raise_and_dex_screens`（26/26 通过）
  - `parses_real_level_skills_materials_and_shop_ocr`（通过）
  - `dex_grid_infers_all_18_ids_and_owned_status_from_real_screenshot`（18/18 通过）
  - `upper_face_matcher_handles_exp2x_and_can_enhance_overlays`（通过）
  - `saint_graph_verifier_confirms_and_rejects_real_screenshots`（通过）
- [x] **多选队列与状态机单测**（`DummyDevice` + mock `OcrBox`）：
  - `auto_raise_queue_processes_multiple_servants_and_skips_blocked`
  - `select_servant_applies_filter_picks_candidate_and_verifies_saint_graph`
  - `auto_raise_uses_recommend_select_modal_and_confirm_synthesis`
  - `auto_raise_stops_levelup_on_grail_prompt_and_switches_to_skills`
  - `auto_raise_adjusts_pure_prism_quantity_before_exchange`
- [x] **真机端到端验收**：实机跑通 `scan_servant_dex`（自动导航至灵基一览全量扫描 37 页识别 121 名已召唤从者写入 `config/roster.json` 并缓存上半脸缩略图）与 `live_device_dex_scan_and_filtered_selection_e2e`（`#284 卡斯特` → `#3 黑呆` → `#418 希耶尔` 自动筛选+上半脸匹配+圣肖像闭环核验，0 误触、0 死循环）。
- [x] `fgo-scene` 相关模块与 `fgo-gui` 单测全部通过且 `fgo-scene` / `fgo-gui` 编译无警告，同步关闭 Linear `SAK-15`。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
