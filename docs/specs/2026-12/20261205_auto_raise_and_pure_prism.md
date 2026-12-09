# Feature Spec: 从者自动养成（升级 + 再临 + 技能 9-9-9 + 白方块自动补货）

> Date: 2026-12-05 | Status: Draft (Pending Confirmation)

## 1. 目标与问题 (Goal)
- 新增「指定从者自动养成」模式：指定目标从者（或从当前已选中从者起步），自动完成 **种火升级 → 灵基再临 → 满破满级（默认 5★=90 级、4★=80 级，不喂圣杯）→ 技能强化至目标等级（默认 `9-9-9`）**。
- 在灵基再临或技能强化遇到材料不足时，自动跳转到 **达芬奇工房 → 纯净棱镜交换（白方块商店）** 按缺口精准购买材料并返回继续强化；当遇到 **材料不可用白方块购买 / 白方块不足 / 商店库存归零 / 种火或 QP 不足 / 触发白方块消费预算上限** 时，立即优雅停机并在 GUI 与 `logs/latest.log` 给出明确停机原因与缺口清单。

## 2. 开源方案调研 (Prior Art)
- **已调研项目**：
  - `Fate-Grand-Automata (FGA)`：[Servant Enhancement](https://github.com/Fate-Grand-Automata/FGA/wiki/Servant-Enhancement)（点击游戏内置「自动选择」种火按钮 + 满级后自动跳转再临）与 [Skill Enhancement](https://github.com/Fate-Grand-Automata/FGA/wiki/Skill-Enhancement)（逐技能 OCR 当前等级强化至目标，缺材料跳过、缺 QP 停机）。
  - `ZenlessZoneZero-OneDragon`（本项目已落地的 `ScreenGraph` + `Operation` + `OperationGuard` 架构）。
- **采用/借鉴的核心思路**：
  - 吃种火直接复用 FGO 内置「自动选择」按钮，避免手动格子选种火。
  - 将「导航」「升级/再临」「技能强化」「白方块采购」拆分为独立、有界重试的 `Operation`，由 `ScreenGraph` BFS 统一负责强化界面 ↔ 达芬奇工房往返跳转。
- **不采用某些方案的原因（结合本项目 macOS Vision OCR + Atlas DB 约束）**：
  - FGA 不支持白方块自动补货；若靠模板匹配识别上百种素材图标，跨分辨率/新素材维护成本高。
  - 本项目已有 Atlas Academy `nice_servant_cn.json` 本地缓存（`tools/gen_servant_db.py`），可直接导出每位从者每段再临与 `Lv.1→9` 技能的精确素材清单（中文名 + 需求数 + 是否可白方块购买），再配合强化页红字/详情弹窗 Vision OCR 校验缺口数，彻底消除素材图标模板匹配。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - **Phase 1（自动升级 + 再临 + 技能 9-9-9）**：
    - `tools/gen_servant_db.py`（或新增独立脚本 `tools/gen_enhance_db.py`）：从 `nice_servant_cn.json` 导出每名从者的自然等级上限、4 段再临素材、`Lv.1→9` 技能素材与 `pure_prism_buyable` 标记。
    - `rust/crates/fgo-scene/src/screen_graph.rs`：扩展 `NavScreen`（`EnhanceMenu`, `ServantEnhance`, `Ascension`, `SkillEnhance`, `ShopMenu`, `PurePrismShop`）及 OCR-first 路由边。
    - `rust/crates/fgo-scene/src/auto_raise.rs`：实现 `ServantEnhanceOp`、`SkillEnhanceOp` 与顶层 `AutoRaiseOp` 状态机及结构化停机报告。
    - `rust/crates/fgo-gui`：新增「自动养成」配置项（目标从者、目标等级、目标技能 `[9, 9, 9]`、白方块自动补货开关、单次白方块预算上限）与停机提示展示。
  - **Phase 2（白方块自动补货闭环）**：
    - `rust/crates/fgo-scene/src/auto_raise.rs`：新增 `PurePrismBuyOp`（商店列表滚动 + Vision OCR 匹配素材名 + 读取剩余库存与白方块余额 + 调整购买数量 + 二次确认弹窗校验）。
- **不改（Non-Goals）**：
  - 不在本 Spec 实现「搓丸子（CE Bomb）」（留作 Phase 3 独立 Spec）。
  - **绝不自动圣杯转临（Palingenesis）**，**绝不升 10 级技能**（防误耗圣杯与传承结晶）。
  - 不自动消耗绿方块/金方块/巡灵之叶，不自动刷种火本或 QP 本。
  - 不改动战斗求解器（`fgo-battle` 战斗物理/搜索逻辑）与现有主线/周回 `SceneRunner` 主循环。

## 4. 接口与状态契约 (Design Contract)
- **涉及的 crate / 文件**：
  - `tools/gen_enhance_db.py` → `data/enhance_materials_cn.json`（或 `fgo-battle/src/enhance_materials.rs`）
  - `rust/crates/fgo-scene/src/screen_graph.rs`（新增养成/商店节点与分类器）
  - `rust/crates/fgo-scene/src/auto_raise.rs`（新增核心状态机与 3 个子 `Operation`）
  - `rust/crates/fgo-gui/src/pipeline_tab.rs` & `worker.rs`（任务启动与停机原因展示）
- **核心数据结构与安全默认值**：
  ```rust
  pub struct AutoRaiseConfig {
      /// None 表示直接强化当前已选中的从者；Some(id) 表示自动从列表选中
      pub servant_id: Option<i32>,
      /// 目标等级（运行时自动 clamp 到该从者无圣杯自然上限：5★=90, 4★=80...）
      pub target_level: u8,          // 默认 90（对 4★ 自动截断为 80）
      /// 1/2/3 技能目标等级（强制 clamp <= 9，永不消耗传承结晶）
      pub target_skills: [u8; 3],    // 默认 [9, 9, 9]
      /// 是否开启白方块自动补货
      pub auto_buy_pure_prism: bool, // 默认 true
      /// 单次任务最多消耗白方块上限（安全熔断）
      pub max_pure_prisms: u32,      // 默认 200
  }

  pub struct MaterialGap {
      pub item_name: String,
      pub needed: u32,
      pub owned: u32,
      pub deficit: u32,
      pub buyable_with_pure_prism: bool,
  }

  pub enum AutoRaiseStopReason {
      Completed { final_level: u8, final_skills: [u8; 3], pure_prisms_spent: u32 },
      InsufficientEmbers { current_level: u8, target_level: u8 },
      InsufficientQp { stage: &'static str },
      UnbuyableMaterial { stage: &'static str, gaps: Vec<MaterialGap> },
      InsufficientPurePrisms { item_name: String, needed_prisms: u32, balance: u32 },
      PurePrismStockExhausted { item_name: String, deficit: u32, remaining_stock: u32 },
      PurePrismBudgetExceeded { spent: u32, limit: u32, next_item: String },
      RetryLimitExceeded { detail: String },
  }
  ```
- **核心状态流转**：
  1. `CheckLevel`: 进入「从者强化」→ 读当前等级与上限 → 未满上限则点「自动选择」→「强化」→「决定」→ 跳过大成功/升级动画；若无种火或 QP 不足则停机。
  2. `CheckAscension`: 达到当前灵基上限且未到目标等级 → 点「灵基再临」→ 读取素材缺口；无缺口则直接再临并回 `CheckLevel`；有缺口则进入 `RestockMaterials`。
  3. `CheckSkills`: 达到目标等级后切「技能强化」→ 依次扫描技能 1→2→3 当前等级（跳过未解锁或已达目标）→ 若当前技能材料齐则强化；若缺材料则进入 `RestockMaterials`（若某技能缺不可购买素材，记录缺口并继续尝试其余技能，最后汇总停机提示）。
  4. `RestockMaterials`: 校验所有缺口均满足 `buyable_with_pure_prism == true` 且预计消耗不超 `max_pure_prisms` → `GotoScreenOp(PurePrismShop)` → 滚动 OCR 定位素材名 → 校验余额与剩余限购库存 → 设置精准缺口数量并确认兑换 → `GotoScreenOp` 返回对应强化页继续。
- **边界情况处理**：
  - **四星/活动从者**：自动按星级上限截断（4★=80 级），不会触发圣杯转临；活动专属再临道具标记为 `buyable_with_pure_prism = false`，缺口时直接停机提示去巡灵之叶/活动商店换。
  - **白方块商店不卖的常规素材**：辉石、魔石、秘石、银棋、金像、传承结晶统一标记 `buyable_with_pure_prism = false`。
  - **大成功/极大成功与灵基再临演出**：动画期间等待画面稳定，复用 `OperationGuard` 冷却与点击跳过。
  - **非 macOS 回退**：纯数据层与状态机单测通过 mock `OcrBox` + `DummyDevice` 完全脱离 Vision Framework 运行。

## 5. 验收标准 (Definition of Done)
- [ ] **数据层单测**：验证 Atlas 导出的素材表覆盖 447+ 从者，能正确区分可白方块购买素材（如英雄之证、混沌之爪）与不可购买素材（如剑之秘石、银棋、活动专属再临道具）。
- [ ] **路由单测**：`ScreenGraph` 能正确规划 `ServantEnhance ↔ Ascension ↔ SkillEnhance ↔ PurePrismShop` 双向最短路径。
- [ ] **状态机单测**（基于 `DummyDevice` + mock `OcrBox`）：
  - `auto_raise_completes_level_ascension_and_999_skills`
  - `auto_raise_clamps_4star_to_lv80_and_never_uses_lore`
  - `auto_raise_buys_missing_material_via_pure_prism_and_resumes`
  - `auto_raise_stops_on_unbuyable_gem_or_monument`
  - `auto_raise_stops_on_insufficient_pure_prisms_or_zero_stock`
  - `auto_raise_stops_on_budget_limit_or_insufficient_qp`
- [ ] **真机样本截图回归**：采集并验证「从者强化 / 灵基再临 / 技能强化 / 纯净棱镜交换」4 类真实截图的 `classify_nav_screen` 与关键数字/按钮 OCR 锚点。
- [ ] `cargo test --workspace` 全部通过且 `fgo-gui` 编译无警告。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
