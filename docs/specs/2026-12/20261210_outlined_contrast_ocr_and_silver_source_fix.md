# Spec: 跨背景描边对比度 OCR 提取器与 2★ 银卡来源缺口漏检根治

## 1. 目标与问题 (Goal)
- 根治 `logs/latest.log`（`[AR040]–[AR065]`，`#440 莉莉丝` S6→S7 补货 `凤凰羽毛 4/2`）暴露的“滑过 `通过「纯净棱镜兑换」获得`”问题及多背景 ROI OCR 易碎根因：
  1. `ocr_material_number_roi_with_mode` 与 `ocr_dark_outline_band` 使用全局绝对 RGB/亮度阈值，在 2★ 银框（`凤凰羽毛`、`术阶银棋`）和亮色素材图标下把银框/白图一并涂黑黏连到文字顶部；
  2. 当数字 OCR 缺失任一数值时，`is_required_text_strip_red` 在 Scrcpy H.264 4:2:0 下因严格红像素跌穿阈值而失效，而 `is_source_header_red_h264_420` 用整块 `x=310..355` 宽区域统计 `digit_white`（含 ~200 像素顶部银卡亮框），直接把单位数/双位数红字（`38–56` 像素）淹没，导致 `[AR053]`/`[AR055]` 连续将 `凤凰羽毛` 误判为 `carry=F` 并在 `[AR057]` 主动跳过其白方块入口。

## 2. 开源方案调研 (Prior Art)
- **已调研项目/资料**：
  - `Fate-Grand-Automata (FGA)` / `FGO-py`（OpenCV HUD 预处理管线：灰度化 → 自适应局部对比度增强 CLAHE / Otsu 二值化 → 形态学闭运算修补抗锯齿断笔 → 2×–3× 双三次放大；固定 HUD 数字配合自定义字模模板匹配）。
- **采用/借鉴的核心思路**：
  - 结合 FGO UI 物理不变量与本项目 `pixel_digits.rs`（`extract_glyphs_with_min_w`）已验证的 `has_dark` 邻域先验：**FGO 叠在卡框/图标/立绘上的前景文字（数量、商店名称、弹窗标题）统一自带 1–2px 暗描边/阴影，而银框/亮色背景内部不具备该局部暗描边梯度**。
  - 利用 macOS Vision 底层 CNN 对抗锯齿连续灰度的偏好：用「**局部描边过滤 + 连续软灰度映射（`0..255`）+ 3× `CatmullRom` 放大 + 白边 Padding**」替代 `0/255` 硬二值化和全图绝对阈值。
- **不采用某些方案的原因**：
  - 不引入 OpenCV/C++ 外部依赖（保持 Pure Rust + 原生 macOS Vision 栈）；
  - 不对全部中文素材名/变体字体硬编码点阵字模（97 种素材中文字符由 Vision OCR 处理更通用），仅将局部描边对比度与结构过滤抽为共享底层图像前端。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `rust/crates/fgo-scene/src/vision_ocr.rs`：新增共享的**描边对比度软灰度 ROI 提取器**（如 `extract_outlined_text_canvas` + 模式枚举：支持亮白字、红/白双色数字，支持 2–3px 邻域暗描边检查与 H.264 4:2:0 软红阈值，输出连续灰度 `RgbImage`）。
  - `rust/crates/fgo-scene/src/auto_raise/ocr_shop.rs`：
    - `ocr_material_number_roi_with_mode` 与 `ocr_dark_outline_band` 改用共享描边对比度软灰度提取器（先从原图/带边裁切中基于局部描边过滤剔除银框与亮图干扰，再放大送入 Vision）；
    - `is_required_text_strip_red` / `is_source_header_red_h264_420`：红字与白字统计均限制在**紧贴暗描边像素（排除顶部卡框亮边行）**内，消除 `digit_white` 被银卡亮框污染的问题，同时保持 `33_red_gem_false_shortage.png` 红色底图 0 误报。
  - `rust/crates/fgo-scene/src/auto_raise/tests.rs`：补充单数字 2★ 银卡（模拟 `凤凰羽毛 4/2` + H.264 4:2:0）单元测试及现有真机截图全套回归校验。
- **不改（Non-Goals）**：
  - 不改战斗策略、助战识别、`pixel_digits.rs` 战斗 HUD 点阵模板、GUI 布局，不写任何针对特定素材（如 `if item == "凤凰羽毛"`）或从者的硬编码规则。

## 4. 接口与状态契约 (Design Contract)
- **涉及的 crate / 文件**：
  - `rust/crates/fgo-scene/src/vision_ocr.rs`
  - `rust/crates/fgo-scene/src/auto_raise/ocr_shop.rs`
  - `rust/crates/fgo-scene/src/auto_raise/tests.rs`
- **新增共享能力（`vision_ocr.rs`）**：
  - `OutlinedTextPalette`（`WhiteOnly` / `WhiteAndRed`）：
    - 在原图 ROI（读取邻域时允许越界到原图边界内 2–3px）逐像素检查：`has_dark_neighbor(frame, x, y, radius=2, dark_lum=105)`；
    - 仅当像素邻域存在暗描边且命中目标前景（亮白低饱和笔画，或 `WhiteAndRed` 下兼容 4:2:0 的红笔画）时，按前景强度连续映射到暗灰/黑墨（`0..120`），否则输出纯白 `255`；
    - 对结果图做 `scale ×` `CatmullRom` 放大并加 `16px` 纯白 Padding。
- **红白像素兜底契约（`ocr_shop.rs`）**：
  - 对 `主要获取来源` 左侧材料头（`ny0..ny1`）和强化界面材料槽（`540..566`），只在文本基线区（避开顶部 4–5px 卡框亮边）统计**通过 `has_dark_neighbor` 校验**的红笔画 `ol_red` 与白笔画 `ol_white`；
  - 缺口判定要求标签区与数字区同时满足红笔主导（`ol_label_red > ol_label_white` 且 `ol_digit_red >= ol_digit_white`），避免 `33_red_gem_false_shortage.png`（白字叠红宝石底图：`ol_label_white > ol_label_red`、`ol_digit_white > ol_digit_red`）误报。
- **边界情况**：
  - 非 macOS 平台下 `vision_ocr` 保持安全返回空 `Vec`，纯像素兜底逻辑可跨平台编译与单测；
  - 纯白/纯黑合成测试图（无真实截屏帧或 `< 1200×680`）维持现有合成兼容分支不破坏旧测试。

## 5. 验收标准 (Definition of Done)
- [ ] 新增单元测试覆盖：2★ 银卡顶部亮框 + 单数字红字（`所需 4 / 持有 2`）在模拟 H.264 4:2:0 下准确判为 `is_shortage == true` 且不漏进 `carry=F`；`18_pure_prism_shop.png` 描边字抽取不再出现空心字与亮底噪点。
- [ ] 真机样本回归全部通过（需在本机 macOS 环境执行）：
  - `38_sources_silver_gem_shortage_initial.png` + `39_sources_silver_gem_shortage_prism.png`
  - `42_sources_caster_piece_initial.png`（含 4:2:0 模拟）+ `43_sources_caster_piece_prism.png`
  - `33_red_gem_false_shortage.png`、`10_material_sources_modal.png`、`30_sources_initial.png`、`15_skill_missing_materials.png`、`18_pure_prism_shop.png`、`19_pure_prism_modal.png`、`46_pure_prism_modal_caster_secret_gem.png`
- [ ] `cargo test --workspace` 全量通过且 `cargo build --release -p fgo-gpui` 无警告。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
