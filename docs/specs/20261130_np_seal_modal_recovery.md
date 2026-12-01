# Fix Spec: 宝具封印漏检与「无法使用宝具」弹窗自动恢复

## 1. 目标与问题 (Goal)
- 解决战斗中被敌方施加「宝具封印 / 无法行动」时，选卡阶段漏检宝具封印导致误点宝具卡、弹出「无法使用宝具」提示框后 FSM 滞留在 `Battle:Anim` (`UNKNOWN`) 卡死的问题（对应 `logs/latest.log` `T4163`–`T4174`）。

## 2. 开源方案调研 (Prior Art)
- **FGO-py (`hgjazhgj/FGO-py`)**：在选卡阶段通过 `hougusealed` / `charasealed` 模板匹配检测宝具卡封印状态，屏蔽不可用宝具。
- **本项目适配（macOS Vision OCR + Rust FSM）**：
  - 保留模板匹配并放宽纵/横向 ROI，同时将 Vision OCR 宝具封印检测区扩大并启用 2× 放大，解决 CN 端 `× 宝具封印` 横幅偏下与底纹干扰导致的漏检。
  - 增加闭环弹窗恢复：即便极端情况下仍误点被封印宝具，OCR 识别「无法使用宝具」弹窗后立即点击「关闭」、拉黑本回合对应宝具槽并切回 `AwaitingCommand` 续选剩余指令卡，避免在 `Battle:Anim` 死等 200 帧。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `fgo-detect/src/battle_vision.rs`：放宽 `is_hougu_sealed` 检测区域覆盖完整宝具卡横幅。
  - `fgo-scene/src/ocr_screen.rs`：新增 `ocr_dialog_np_unusable` 识别规则，并放宽居中单按钮 `关闭` 的纵坐标上限至 `y >= 410.0`。
  - `fgo-scene/src/loop_runner.rs`：升级 `is_hougu_sealed_ocr`（2× 放大 + 扩大 ROI），并在收到 `ocr_dialog_np_unusable` 时关闭弹窗、记录本回合禁用宝具槽、保留未消耗的 `pre_attack_hougu_ready` 与已选普通卡记录，切回 `AwaitingCommand` 续选剩余普通卡。
- **不改（Non-Goals）**：
  - 本次不修改 `fgo-battle/src/turn.rs` 的技能/宝具跨波次留力策略（留待下一项独立 Spec 处理）。

## 4. 接口与状态契约 (Design Contract)
- `SceneRunner` 新增回合内临时状态：
  - `turn_sealed_np: [bool; 3]`（新回合或脱战时清零）
  - `pre_seal_cmd_cards: Vec<char>`（记录本回合首次尝试含宝具出卡时，在宝具之前已点中的普通卡，防止恢复续选时重复点击导致取消选中）
- `pre_attack_hougu_ready` 在进入新回合或脱战时清零，选卡阶段不再 `.take()` 销毁，确保弹窗恢复重进 `BattleCommand` 时仍保留其他从者的准确宝具就绪状态。

## 5. 验收标准 (Definition of Done)
- [ ] `ocr_screen.rs` 单元测试：验证「无法使用宝具」+ 居中偏上 `关闭`（`y ≈ 455`）命中 `Screen::Dialog` (`ocr_dialog_np_unusable`)。
- [ ] `loop_runner.rs` 单元测试：模拟 `keys=284` 触发「无法使用宝具」弹窗后，自动点「关闭」、拉黑槽位 2 宝具、切回 `AwaitingCommand`，并跳过已选的卡 `2` 续选剩余 2 张普通卡完成出卡。
- [ ] `cargo test --workspace` 全部通过。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
