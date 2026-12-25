# FGO 国服「尚在战斗中。是否继续之前战斗？」真机弹窗识别与安全退出

## 1. 目标与问题 (Goal)
- 真机重启后进入标题页弹出 `artifacts/raw/37_interrupted_battle_confirm.png`：
  - 标题：`确认`
  - 正文：`尚在战斗中。` / `是否继续之前战斗？` / `若不继续的话，进行关卡时使用的 AP、道具、量子将不会消耗。`
  - 按钮：`不进入`（左） / `进入`（右）
- 实际 macOS Vision OCR 将 `入` 识别为 `人`（`"不进人"` / `"进人"`），将 `若` 识别为 `看`（`"看不继续的话，进行关卡时使用的"`），且背景露出 `"清除缓有"` 与 `"区服选择"`。
- 此前 `is_interrupted_battle_prompt` 仅凭猜测写了 `"中断的战斗"` / `"是"` / `"否"`，完全未命中真机弹窗；且背景 `"区服选择"` 会让 `ocr_dialog_title_enter` 抢占。

## 2. 开源方案调研 (Prior Art)
- 复用本项目 OCR-First 唯一入口 `fgo-scene/src/ocr_screen/mod.rs`，不引入额外模板或硬编码坐标；通过 OCR 按钮文本（兼容 `"不进入"` / `"不进人"`）定位点击位置。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `fgo-scene/src/ocr_screen/mod.rs`：更新 `is_interrupted_battle_prompt` 覆盖真机文本与 `入`/`人` 字体混淆；新增 `find_interrupted_battle_decline_button`（严格要求正文含 `"不会消耗"` 才返回左侧 `"不进入"` / `"不进人"` 坐标）；在 `classify_ocr_with_frame` 的 `Screen::Dialog` 分支排除 `is_interrupted_battle_prompt`，防止背景标题页抢占。
  - `fgo-scene/src/ephemeral_login.rs`：当 `find_interrupted_battle_decline_button` 返回坐标时（已由游戏弹窗明确担保不消耗 AP/道具/量子），安全点击 `"不进入"`（而非重复强退重开导致死循环）；同时在 `submitted == true` 分支保护不被盲点 `(640, 420)`；缺乏 `"不会消耗"` 保证的未知中断弹窗仍保留原有的最多 1 次重开后停机保护。
  - 新增 `artifacts/raw/37_interrupted_battle_confirm.png` 真机回归测试。
- **不改（Non-Goals）**：
  - 不在 `SceneRunner` 自动战斗恢复路径里擅自点 `"不进入"`（战斗挂机本身可能希望续战）。
  - 不改动凭据擦除、验证码或 `fgo-device` 接口。

## 4. 接口与状态契约 (Design Contract)
- `37_interrupted_battle_confirm.png`：
  - `is_interrupted_battle_prompt == true`
  - `find_interrupted_battle_decline_button.is_some()` 且命中左侧 `"不进入"` / `"不进人"` 按钮（`x: 200..660, y: 440..680`）
  - `classify_ocr_boxes` 返回 `None`（不被背景标题页 `ocr_dialog_title_enter` 抢占）
- 无 `"不会消耗"` 担保的合成中断弹窗仍返回 `find_interrupted_battle_decline_button == None`，走原有 `RestartFromInterruptedBattle` 兜底。

## 5. 验收标准 (Definition of Done)
- [ ] `37_interrupted_battle_confirm.png` 真实 Vision OCR 回归测试通过。
- [ ] `ephemeral_login` 相关单测通过。
- [ ] `cargo test --workspace` 全部通过且 `cargo build --release -p fgo-gpui` 成功。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚本次改动，重新定位根因。
