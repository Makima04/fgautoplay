# Feature Spec: 自动养成效率优化（主要获取来源直跳白方块 + 未来需求一次买齐 + 同筛选免重复点击）

> Date: 2026-12-05 | Status: Done

## 1. 目标与问题 (Goal)
根据真机实跑卡斯特（`#284`，`Lv.90 / S9-8-3 -> 9-9-9`）后的用户反馈与 3 张实拍图，优化当前自动养成的三个主要耗时冗余：
1. **白方块商店长距离导航与滚动耗时**：当前从 `技能强化` / `灵基再临` 去买白方块需 4 跳菜单导航 + 最多 27 次列表滑动（如 `煌星碎片`）；而点击页内 **`主要获取来源`** → 滑动找到与缺口红字素材对齐的 **`通过「纯净棱镜兑换」获得`** 卡片，可**直接跳转并自动置顶定位到该素材**。
2. **同素材多次往返采购**：例如卡斯特 2 技能 `8->9` 与 3 技能 `8->9` 都需要 `煌星碎片 × 10`（当前 `持有 0`），按单步补货会往返白方块商店 2 次；结合 Atlas `ServantEnhanceRecord` 与当前实时等级/技能，可在读取 `owned` 后一次性买齐本从者剩余所有待升阶段所需的该素材总数（如直接买 `20` 个）。
3. **重进强化页重复点选星级与职阶筛选**：从白方块商店返回 `技能强化` 继续养成同一从者（或队列中相邻同星同职阶从者）时，FGO 已持久化上次的 `筛选设定`，无需重复点击 `筛选 → 回到初始设定 → 星级 → 职阶 → 决定`。

## 2. 开源方案调研 (Prior Art)
- **已调研项目**：`Fate-Grand-Automata (FGA)`、`FGO-py`（均无白方块自动补货及 `主要获取来源` 直跳能力）。
- **采用的核心思路**：
  - 复用 FGO 国服原生 `主要获取来源 -> 通过「纯净棱镜兑换」获得` 直达入口，结合左侧素材格红字 `所需` 检测精确区分哪一块是当前缺口素材（避免误点已足够素材的白方块入口），并保留原 `ScreenGraph` 菜单路径作为兜底回退。
  - 利用本项目已有 Atlas 全阶段精确素材表 + 当前实时观测的 `owned` 数，只对「当前屏已读出真实 `owned`」的缺口素材做未来阶段累加，既 0 溢出浪费白方块，又把多次往返合并为 1 次。
  - 按 `Picker` 界面维度缓存已生效的 `(rarity, class_name)` 筛选状态，并在跳过筛选未命中时自动回退重筛一次，防止外部改动筛选导致误跳过。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `rust/crates/fgo-scene/src/auto_raise.rs`：
    1. 新增 `DirectShopJump` 阶段（或在 `BuyPurePrism` 前置子状态）：点 `主要获取来源` → 识别/滑动定位与左侧红字 `所需` 图标对齐的 `通过「纯净棱镜兑换」获得` 卡片（兼容白字黑边 OCR 变体如 `通过「純净檯镜兑换』得`）→ 点击直达 `PurePrismShop`；失败则 `关闭` 弹窗无缝回退原 `ScreenGraph` 路径。
    2. 新增 `expand_gaps_for_remaining_stages(...)`：基于 `ServantEnhanceRecord`、当前 `current_cap` / `current_skills` 与目标等级/技能，将缺口素材的需求量扩展为「当前从者剩余全部阶段总需 - 当前实时 `owned`」；若整批超出 `max_pure_prisms` 预算或商店剩余库存，自动优雅降级为不超过预算/库存且 ≥ 当前步缺口的最大数量（仅当连当前步都不满足时停机）。
    3. 新增 `applied_picker_filters: BTreeMap<NavScreen, (u8, String)>`：同 `(picker_screen, rarity, class_name)` 自动跳过筛选步骤；若跳筛未找到目标则清缓存重筛一次再决定是否 `SkippedNotInBox`。
  - `rust/crates/fgo-scene/src/ocr_screen.rs`：加固 `is_master_mission_menu`，避免技能强化升级后顶部弹出「`将3个技能升到9级或以上 / 御主任务 额外 2/3`」进度横幅时误判为御主任务全屏菜单。
  - `artifacts/raw/auto_raise/`：归档 `30_sources_initial.png`、`31_sources_scrolled.png`、`32_sources_shortage_prism.png`（含充分/缺口红字 `通过「纯净棱镜兑换」获得` 真机样本）用于离线回归单测。
- **不改（Non-Goals）**：
  - 不对「未在当前屏看到实时 `owned` 数」的其他未来素材盲目预购（防止背包原本已有却误花白方块）。
  - 不改变不喂圣杯、技能硬锁 ≤ 9、白方块总预算上限等既有安全红线。

## 4. 接口与状态契约 (Design Contract)
- **涉及文件**：仅 `rust/crates/fgo-scene/src/auto_raise.rs`（以及归档截图 `artifacts/raw/auto_raise/30_sources_initial.png`），无需改动 GUI 或配置文件格式。
- **核心数据结构增量**：
  - `MaterialGap` 增加 `step_deficit: u32`（当前单步最低缺口，默认等于 `deficit`），`deficit` 表示本次合并采购目标数（`>= step_deficit`）。
  - `AutoRaiseOp` 增加：
    - `applied_picker_filters: BTreeMap<NavScreen, (u8, String)>`
    - `use_direct_source_jump: bool` 与 `source_jump_scrolls: u8`
- **边界情况处理**：
  - 同一阶段缺 2 种白方块素材时：优先对第 1 种走 `主要获取来源` 直跳，若第 2 种不在当前视口仍可正常滑动或回退。
  - `主要获取来源` 中该素材上方有 `通过活动获得` 时：左侧缺口红字图标与 `通过「纯净棱镜兑换」获得` 仍在同一垂直区间（`y ∈ [row_cy - 35 .. row_cy + 135]`），准确命中；若列表滑到底未出现则关闭弹窗回退 `MenuOverlay -> ShopMenu -> PurePrismShop`。
  - 跳过筛选后找不到从者（如中途手工改动筛选）：自动重走一次 `筛选设定` 后再查，避免误判不在持有从者中。

## 5. 验收标准 (Definition of Done)
- [x] **单测覆盖**：
  - `batch_gap_merges_future_skill_needs_and_respects_budget_fallback`（验证卡斯特 `S9-8-3 -> 9-9-9` 在 S2 `8->9` 缺 10 `煌星碎片` 时自动合并 S3 `8->9` 的 10 个一次性买 20 个；未开放技能不误买；预算仅剩 45 白方块时自动降级为买 15 个、30 时买 10 个、20 时按预算上限停机）。
  - `direct_source_jump_matches_real_pure_prism_source_card_and_skips_sufficient_item`（基于真机 `30_sources_initial.png` 与 `32_sources_shortage_prism.png` 验证不误点 `真理之卵` 白字够用项，精准识别 `通过「純净檯镜兑换亅获得` 变体并在红字缺口时直跳 `PurePrismShop` 且 0 次商店滚动定位偏移行）。
  - `select_servant_skips_redundant_filter_when_returning_for_same_servant`（验证重返 `SkillEnhance` 选同一从者时 0 次点击 `筛选`，且若空页未命中会自动清缓存回退重筛）。
  - `master_mission_progress_toast_does_not_hijack_skill_enhance_screen`（验证顶部 `御主任务 额外 2/3` 进度横幅不会误判为御主任务全屏菜单）。
- [x] `cargo test -p fgo-scene auto_raise` 与 `cargo build --release -p fgo-gui` 全部通过且零警告。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚。
