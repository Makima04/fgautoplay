# Bugfix Spec: 修复红色素材立绘（术之魔石等）误判缺口导致自动养成误停

> Date: 2026-12-05 | Status: Done | Linear: `SAK-16` (`rc:fixed-threshold`, 2/3)

## 1. 目标与问题 (Goal)
根据真机实跑卡斯特（`#284`，成功直跳一次买齐 20 个 `煌星碎片` 并把 2 技能拉满到 `9-9-3` 后）及日志 [latest.log](file:///Users/makima/program/fgo_autoplay/logs/latest.log)、实拍样本 [33_red_gem_false_shortage.png](file:///Users/makima/program/fgo_autoplay/artifacts/raw/auto_raise/33_red_gem_false_shortage.png)，修复两个问题：
1. **核心 Bug（不缺材料却误停）**：3 技能 `Lv.3 -> 4` 仅需 `术之魔石 × 5`（当前 `持有 33`，顶部横幅为 `请点击「强化」按钮`），却被误报 `术之魔石 缺1(4/5)` 并跳过停机。
   - **根因**：`material_slot_red_pixels` 扫描了含素材立绘的整行 `x0+8..x0+162`（红色魔石立绘贡献 `109` 个中区红像素），且 `detect_stage_material_gaps` 未优先采信 `请点击「强化」按钮` 与 OCR 已读出的 `owned (33) >= needed (5)`，反被 `red_px >= 20` 覆盖并强行钳位成 `owned = need - 1 = 4`。
   - 同类风险也存在于 `主要获取来源` 弹窗（`find_missing_pure_prism_source_tap`），若足够素材为红色素材（魔石、`鬼炎鬼灯` 等）也可能误触发。
2. **附带加固（直跳白方块商店加载裕量）**：日志显示点击 `通过「纯净棱镜兑换」获得` 后商店加载耗时 14 tick，当前 `source_jump_wait_ticks < 6` 偏紧，差点触发 `GotoScreenOp` 10 tick 超时；放宽至 `16` tick。

## 2. 开源方案调研 (Prior Art)
- **已调研项目**：`Fate-Grand-Automata (FGA)`、`FGO-py`（均无此类素材槽缺口判断）。
- **采用的核心思路（OCR-First + 文字区红/白极性比对）**：
  - **页面级 OCR 优先**：强化页顶部出现 `请点击「强化」按钮` 且无 `所需道具不足` 时，游戏已确认全部素材与 QP 充足，直接返回空缺口。
  - **单格数值 OCR 优先**：当 `owned` 已由 OCR 读出且 `owned >= needed` 时，绝不用像素阈值反推缺口。
  - **红字 vs 白字极性比对（排除中区立绘）**：在素材槽与 `主要获取来源` 左侧素材卡中，仅采样左字区（`所需`）与右数字区（数量），要求 `label_red >= 阈值 && label_red > label_white && digits_red >= 10`（实测：`术之魔石` 够用时 `label_red=29 < label_white=191, digits_red=1`；真缺口 `暗之秘石` 为 `label_red=77 > label_white=16, digits_red=31`；`煌星碎片` 弹窗为 `label_red=48 > label_white=2, digits_red=30`）。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `rust/crates/fgo-scene/src/auto_raise.rs`：
    1. 重构 `material_slot_red_pixels` / 新增 `is_material_slot_text_red(frame, sx0) -> bool`（仅采 `所需` 标签区与数字区，校验红字占优且数字区见红，彻底排除中区立绘）。
    2. `detect_stage_material_gaps` 增加页面级 `请点击「强化」按钮 && !所需道具不足` 早退，且当 `owned` 已读出 `>= needed` 时不再被红像素覆盖。
    3. `find_missing_pure_prism_source_tap` 同步升级为 `所需` 标签区 + 数字区的红/白极性比对，防止 `主要获取来源` 内的红色够用素材误触。
    4. 将 `source_jump_wait_ticks` 上限由 `6` 提升至 `16`。
  - `artifacts/raw/auto_raise/33_red_gem_false_shortage.png`：归档真机样本纳入回归测试。
- **不改（Non-Goals）**：
  - 不改动 GUI、图鉴扫描、筛选缓存逻辑，不引入任何素材名硬编码白名单。

## 4. 验收标准 (Definition of Done)
- [x] 真机回归单测：`33_red_gem_false_shortage.png`（`术之魔石 5/33`）上 `detect_stage_material_gaps` 返回 `0` 个缺口；`15_skill_missing_materials.png`（`暗之秘石 5/0`）仍精准返回 `1` 个缺口；`08_ascension_screen.png` 返回 `0` 个缺口；`30_sources_initial.png` 返回 `None`；`32_sources_shortage_prism.png` 精准命中直跳坐标。
- [x] `cargo test -p fgo-scene auto_raise` 与 `cargo build --release -p fgo-gui` 全部通过且零警告。
- [x] 关闭对应 Linear issue（`SAK-16`）。

## 5. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚。
