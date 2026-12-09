# Spec: 助战刚性卡片外框定位、防 `10→1` 截断技能识别与宝具等级兜底 OCR

> 日期：2026-12-06 | Linear：`problem:root-fix`（`rc:ocr-gap` 累计 10 次 / `rc:fixed-threshold` 累计 6 次，触发 3x 复发结构性根治门禁）

## 1. 目标与问题 (Goal)
根治真机助战选人界面（`logs/latest.log` 行 `104005..104091` 及 2026-12-06 实机截图）高频出现的两类 OCR 致命漏读/错读，解决 Lv.120 NP5 10/10/10 顶级打手被误杀跳过的问题：
1. **技能等级大面积误读为 `1`/`0`/`sk?`**：大量满破好友打手（如 `尤瑞艾莉 lv120/np5`、`U-奥尔加玛丽 lv120/np5`、`爱尔奎特 lv120/np5`、`暗之高扬斯卡娅 lv120/np5`、`所多玛之兽／德拉科 lv120/np5`）的 `10/10/10` 技能被读为 `sk?`、`sk1-10-10`、`sk0-1-10`、`sk0-10-1`、`sk1-0-1`。
   - **根因 1A（有/无御主留言导致 `从者` 下移 +14px，直接腰斩技能数字）**：实抓 4 张真机 `1920×1080` 原图（`live_support_1..4.png`）并用 macOS Vision 实测，NPC 与无留言好友的 `从者` 均在 `card_top + 101px`（技能数字中心在 `ay + 59px`），而**有御主留言好友**（如 `梅柳齐娜`、`U-奥尔加玛丽`、`库库尔坎`、`尤瑞艾莉`）的 `从者` 被留言行下压 **+14 逻辑像素（21 物理像素）** 至 `card_top + 115px`（技能数字中心落在 `ay + 44px`），而右侧技能图标严格锁死在卡片外框（`card_bot - 27 .. card_bot - 10`，卡高恒定 `178~179px`）。现行 `sy0 = ay + 44` 正好从有留言好友的技能数字正中腰斩，实测 `live_support_2.png`（`梅柳齐娜` + `U-奥尔加玛丽`）**6/6 技能槽全军覆没 (`0/6`)**。
   - **根因 1B（1D 列投影易被图标亮色/底边粘连 + `10→1` 静默截断）**：在实机 `1080p` 上，即使无留言卡片（`伊什塔尔`、`斯卡蒂`）在遇到亮黄剑/白色底边图标时，1D 列投影也会把图标像素与 `0` 粘连成宽 blob 并丢弃 `0`，随后单数字分支把残余的 `1` 直接判为 `Some(1)`（截断兜底），或兜底失败后 `unwrap_or(0)` 写成假 `0`。改用**卡片外框锁死 + 2D 固定尺寸滑动窗口模板匹配（直判 `10` 与 `1..9`）**后，已在 6 张真图（含 `live_support_1..4.png`、`logs/test_support.png`、`08_support.png`）全部 **42/42 技能槽（含 `1,3,5,6,7,8,9,10` 与空槽）取得 100.0% 准确率**，且在模拟 YCbCr 4:2:0 有损压缩（JPEG q=72）下仍保持 **42/42 (100.0%)**。
2. **宝具 `np?` 与立绘 `lv?` 漏读（已在真机 `live_support_1..4.png` 现场抓获）**：
   - **根因 2A（合并 `宝具` 框被 `x0 >= 320.0` 扔掉）**：实测 `live_support_3.png` 中 Vision 已准确读出 `光之高扬斯卡娅`（`[251,184] "宝具迷灵裳重光•79式掷祸大社 等级1"`）与 `库库尔坎`（`[251,393] "宝具 凶星，自宇宙坠落 等级1"`），但 `vision_ocr.rs:499` 的 `x0 >= 320.0` 把两者直接过滤丢弃；
   - **根因 2B（`等` 字形近误识 + 无 2x 兜底）**：实测 `live_support_1.png` 读出 `梅柳齐娜` 为 `"筆级5"`，`parse_np_level` 未匹配 `级[1-5]` 尾段，且缺失 `np_level` 局部 2x ROI 兜底；
   - **根因 2C（立绘等级框 `x0 < 65.0` 被扔掉 + 边缘裁切误判）**：实测 `live_support_2.png` 读出 `U-奥尔加玛丽` 等级框 `x0 = 56.0`（`"32級120/120"`）被 `x0 >= 65.0` 过滤；`live_support_1.png` 顶裁切 `伊什塔尔`（`card_top=155`）因 `ay=256 >= 252` 未标 `clipped_top`。

## 2. 开源方案调研 (Prior Art)
- **已调研项目**：
  - `Fate-Grand-Automata/FGA`：在助战界面的固定卡片边界内直接定位从者/礼装/满技能（Lv.10 专检模板），不依赖浮动的文本行相对偏移；也印证了低分辨率缩放和半透明/亮背景会破坏直接模板匹配，因此需要精准边界锚定与专判 `10`。
  - `hgjazhgj/FGO-py`：通过固定卡片结构 ROI 裁剪 + 白字黑边预处理二值化 + 模板/OCR（`pponnxcr`）分层识别。
- **采用的核心思路**：
  1. **刚性卡片外框检测 (`detect_support_card_frames`)**：`<0.1ms` 纯像素水平扫描卡片内外亮度与深蓝分隔缝（`x∈[240..1160]`），精确还原每张助战卡（含顶部/底部裁切半卡）的 `(card_top, card_bot)`，将技能槽、立绘等级、边缘裁切判定全部锁死到刚性外框，彻底免疫“NPC / 有留言好友 / 无留言好友” ±14px 偏移。
  2. **2D 固定尺寸滑动窗口模板匹配（替代脆弱 1D 列投影）**：在 `card_bot - 27 .. card_bot - 10` 的无底边白字黑边掩码上，直接按 FGO 固定字号窗口（`1` 宽 `6px`、其余宽 `9.3px`、高 `13px` 逻辑尺寸）滑动计算 IoU，将 `10` 作为固定相对偏移（`1` + 右侧 `+8..13.5px` 处的 `0`）的一等公民联合打分；即使图标亮白刀光紧贴数字边缘也不会发生列投影粘连；仅当 `1` 命中且右侧存在边缘 `0` 迹象（`s0 >= 0.35`）时返回 `None` 升级黑边过滤画布的 Vision 兜底，彻底杜绝 `10→1` 截断；并严格区分“未解锁空槽 (`0`)”与“识别失败 (`None`)”。
  3. **宝具行 & 立绘等级框防丢 + 局部 2x 兜底**：放宽 `np_items` 左界至 `x0 >= 220.0`、放宽 `level` 框左界至 `x0 >= 40.0` 并锁死 `card_top+2..card_top+48`、加固 `parse_np_level`（兼容 `筆级5`/全角数字/尾段 `级[1-5]`），并对未裁切且 `np_level.is_none()` 的有效行补 1 次 2x 局部 ROI Vision OCR。
- **不采用的方案**：不引入外部 PaddleOCR/ONNX 30MB 运行时，不硬编码特定从者 ID，不降低 `skill_min` 质量门槛来掩盖 OCR 错误。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `rust/crates/fgo-scene/src/pixel_digits.rs`：
    - 新增 `SupportCardFrame` 与 `detect_support_card_frames(frame)`（支持 720p/1080p 与顶/底半裁切重建）；
    - 重构 `pixel_skill_level_roi` 为 **2D 固定尺寸滑动窗口模板匹配**（适配 H.264 4:2:0、直判 `10` 与 `1..9`、彻底抗图标亮色粘连与 `10→1` 截断）；
    - 新增 `render_outlined_white_digits_canvas` 供 Vision 兜底复用（彻底过滤彩色/亮白图标底图）。
  - `rust/crates/fgo-scene/src/vision_ocr.rs`：
    - `NativeSupportOcr` 升级为**先定卡片外框 → 逐卡隔离解析**：
      1. 调用 `detect_support_card_frames(ocr_src)` 切出全部可见卡片 `(top, bot, clipped_top, clipped_bot)`；
      2. 对每张**完整未裁切卡**，裁剪卡片左区（`x=45..720, y=card_top..card_bot`）执行 1 次局部 `ocr_roi_logical(..., scale=1)`，一次干净提取 `servant_name`、`level`、`np_level`（字高占比 ~11%，彻底隔离右侧御主等级与相邻卡片）；若极少数行仍漏 `level`/`np_level` 则补 1 次局部 2x 兜底；
      3. 对顶/底**边缘半裁切卡**，零额外 OCR 直接复用 `full_ocr` 卡内切片提取名称与已可见属性，并准确透传 `clipped_top`/`clipped_bot`；
      4. 右侧 3 技能槽锁死 `y=card_bot-27..card_bot-10` 优先走 `pixel_skill_level_in_card`（2D 固定窗口模板），仅对有黑边且模板返回 `None` 的槽位触发原图 3x **Vision Accurate** 兜底（替换准确率仅 19% 的旧 Fast 兜底）；区分未解锁空槽 (`0`) 与识别失败 (`None`)；
      5. `np_items` 左界放宽至 `x0 >= 220.0`、`level` 左界放宽至 `x0 >= 40.0`、`parse_np_level` 兼容 `筆级5`/全角数字/尾段 `级[1-5]`、`parse_skill_slot` 兼容 `"1.0"`/`"1:0"`。
  - `rust/crates/fgo-scene/src/support.rs`：
    - `SupportRow` 新增显式 `edge_clip: Option<&'static str>`（或基于卡片外框精准确定的裁切标记，无外框时向后兼容旧 `anchor_y` 判定），并视实机 3 轮滑动实测数据校准 `scroll_start`/`scroll_end` 最优步长。
  - `artifacts/raw/support_live_*.png`：归档 2 张实机 1080p 样本（含无留言/有留言/`10/10/10`/`1/1/1`/`9/5/7`/合并宝具行）做永久回归基线。
  - `rust/crates/fgo-scene/src/support.rs` & `rust/crates/fgo-battle/src/skill_effects.rs`：
    - `normalize_name` / `normalize_servant_name` 增补 `/` `／` `:` `：` 归一化（兼容 `所多玛之兽/／德拉科`、`Archetype: Earth`）；
    - `SupportRow` 支持精确卡片边界裁切标记（回退兼容无帧单测）。
- **不改（Non-Goals）**：
  - 不改动战斗策略 `lookahead.rs` / 伤害校准 / 编队 / `story_progress.rs` / `fgo-gui` 布局；
  - 不改变方案 A (`carry_115_np5` + `smart`) 的筛选阈值与刷新策略。

## 4. 接口与状态契约 (Design Contract)
- `pixel_digits::SupportCardFrame { pub top: i32, pub bot: i32, pub clipped_top: bool, pub clipped_bot: bool }`
- `pixel_digits::detect_support_card_frames(frame: &RgbImage) -> Vec<SupportCardFrame>`：返回 `1280×720` 逻辑坐标下的卡片外框（纯像素，`<0.2ms`）；合成纯色测试图返回空 `Vec` 并平滑回退到现有 `anchor_y` 偏移逻辑，保证全部存量单测零破坏。
- `pixel_digits::pixel_skill_level_roi`：对存在疑似 `0` 的右邻墨迹但未确认 `0` 的左 `1` 返回 `None`（绝不静默返回 `Some(1)`），由调用方触发黑边白字预处理后的 Vision 兜底。
- `NativeSupportOcr`：若任一已解锁槽（`slot_has_dark_outline == true`）在像素与 Vision 兜底均未读出，则该槽不写假 `0`（整行 `skills` 返回 `None` 并在日志中体现 `sk?` 而非误导性的 `sk10-0-10`，或在日志标注单槽 `?` 便于诊断）；未解锁空槽（`!slot_has_dark_outline`）仍记为 `0`（如 Robin Hood `[5, 3, 0]`）。
- 非 macOS 平台保持编译兼容（`SupportOcr` trait 接口不变）。

## 5. 验收标准 (Definition of Done)
- [x] `pixel_digits` 新增单测：`detect_support_card_frames_reads_real_720p_and_1080p_and_ignores_blank` 与 `pixel_skill_level_2d_matcher_reads_synthetic_10_and_never_truncates_10_to_1` 全部通过（覆盖 `08_support.png`、`test_support.png`、合成 `10` 与残损 `10` 防截断）。
- [x] `vision_ocr` 新增单测：`parses_np_level_and_skills`（含 `筆级5`、全角 `等级１`、`32級120/120`、`1.0:`、`1:0`）与 `native_support_ocr_reads_real_1080p_friends_with_comments_and_10_skills`（回归永久样本 `artifacts/raw/14_support_friends_1080p.png` & `15_support_mixed_1080p.png`）全部通过。
- [x] `skill_effects` / `support` 单测：`"所多玛之兽/／德拉科"`、`"所多玛之单／德拉科"`、`"Archetype: Earth"` 全部准确命中目标 `servant_id`。
- [x] `fgo-scene` 全量回归（181 passed，新增与全部助战/像素/Vision 回归零失败，4 个存量无关失败）且 `cargo check --workspace --all-targets`（含 `fgo-gui`）无新增警告。
- [x] 真机 `SCRCPY · VT 1080p` 实测 2 次完整「3 轮顶→底→刷新」扫描：累计审计 **74/74 张完整好友卡**（35/35 + 39/39），从者 ID、等级、宝具等级、技能等级（覆盖 `10-10-10`、`10-10-8`、`9-5-7`、`1-1-1`、`6-2-4`）全部 **100.0% 命中、0 异常**；校准滑动步长至 `(467,575)→(467,305)`（实测 `avg=295.4px, [282..314px]`，零中段跳卡）并收紧触底守卫，已关闭 `SAK-24`。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
