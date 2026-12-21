# Feature / Fix Spec Template (3-Minute Lightweight Spec)

> Copy this file to `docs/specs/<yyyymmdd>_<short_name>.md` before starting any non-trivial feature or refactor.

## 1. 目标与问题 (Goal)
- 用 1–2 句话说明要解决什么现象或新增什么能力（可附 `logs/latest.log` 行号或截图路径）。

## 2. 开源方案调研 (Prior Art)
- 已调研项目/资料（如 FGA、FGO-py、其他开源库）：
- 采用/借鉴的核心思路：
- 不采用某些方案的原因（结合本项目 macOS Vision OCR + Rust 约束）：

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
- **不改（Non-Goals）**：明确边界，防止 AI 过度重构或顺手改坏其他模块。

## 4. 接口与状态契约 (Design Contract)
- 涉及的 crate / 文件：
- 新增或变更的数据结构 / 配置项（及安全默认值）：
- 边界情况处理（例如中途接管、空槽、弹窗遮挡、非 macOS 回退）：

## 5. 验收标准 (Definition of Done)
- [ ] 新增/更新的单元测试名称与断言：
- [ ] 真机样本截图回归校验（如 `artifacts/raw/10_attack.png` / `logs/last_unknown.png`）：
- [ ] `cargo test --workspace` 全部通过且 `fgo-gpui` 编译无警告。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
