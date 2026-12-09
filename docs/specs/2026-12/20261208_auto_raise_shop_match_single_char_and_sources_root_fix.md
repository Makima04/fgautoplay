# Spec: Auto-Raise 单字卡名核验、白方块精确匹配防死循环与 H.264 来源缺口根治

## 1. 目标与问题 (Goal)
根治真机自动养成日志（`logs/latest.log` `L116318–L116854`、`[AR001]..[AR535]`）中暴露的 6 项问题：
1. **单字圣肖像卡名拒判（P0）**：`#385 雨之魔女梣`（满破卡面仅印单字 **`梣`**，`41_aesc_single_char_nameplate.png`）首次选人已精准命中（`dist=0.022`），但 `match_saint_graph_name_and_class` 硬性拒绝 `< 2` 字观测与别名，导致 9 次误试后误跳过。
2. **白方块商店 1 字模糊匹配串台与无限买错死循环（P0）**：`shop_name_matches` 对 `>= 3` 字素材用无序字符重叠允许错 1 字，导致 97 种可购素材中 **37 种发生碰撞**（全部 35 种职阶辉石/魔石/秘石/银棋/金像 + `鬼炎鬼灯↔鬼魂提灯` + `龙之牙↔龙之逆鳞`）；找 `术阶银棋` 错买 `剑阶银棋×6`，且弹窗未校验标题、补货后无进展守卫，连续错买 3 轮消耗 18 白方块并陷入死循环。
3. **`主要获取来源` 银卡红字在 H.264 4:2:0 下漏检 + `close_exchange_done_modal` 误关弹窗（P1）**：`42_sources_caster_piece_initial.png`（`术阶银棋 12/6`）全图 OCR 漏掉 `6`，而 `detect_source_section_headers` 未调用 3× 缩放数字 OCR；严格红像素阈值在 Scrcpy H.264 4:2:0 色度下采样下由 `(46, 27)` 跌至 `(10, 5)` 误判为“充足”，导致直达跳商店 4/4 失败。另 `AR470` 在滚动途中因单帧漏识弹窗头被 `close_exchange_done_modal` 误关，且重开未重置 `source_jump_scrolls`。
4. **商店非直达模式无触底停机（P1）**：`shop_at_bottom` 仅在 `shop_scrolled_from_mid == true` 时生效，普通顶到底扫描漏识时会在底部空滑满 60 次。
5. **兑换弹窗数量单帧跳变（P2）**：`AR426` 将 `3` 误读为 `1`，当目标数量 `>= 7` 时会触发滑块大跳震荡。
6. **商店标题标点 OCR 差异与过渡帧误判 `HOME`（P2）**：`44_pure_prism_shop_other_pieces.png` 读出 `达。芬奇工房` / `安換时间还剩`；淡入过渡帧（带左上角 `关闭` + 右下角 `菜单`）落入 `Home` 兜底触发 `AR484: nav_home_to_menu`。

## 2. 开源方案调研 (Prior Art)
- **Fate-Grand-Automata (FGA) / FGO-py**：两者均未提供国服纯净棱镜商店自动补货与多阶段圣肖像闭环选人；但在列表/商店自动化中，行业通用做法是「**精确/编辑距离消歧匹配 + 操作前二次确认（弹窗标题核对）+ 操作后状态进展熔断（Closed-Loop Progress Guard）**」。
- **视频流 OCR 鲁棒性**：Scrcpy H.264 4:2:0 会对高饱和细笔画（1–2px 亮红字叠在银白底卡）造成严重色度平均衰减；遵循项目 **OCR-First** 原则，应对 `所需`/`持有` 数字 ROI 做 3× 放大二值化 OCR 优先判定 `own < need`，仅在 OCR 缺失时退回 H.264 兼容的红/白对比度判别。
- **双字段一致性交叉校验**：纯净棱镜兑换弹窗同时呈现 `需要 纯净棱镜 <cost> 个` 与 `交换 <item> <qty> 个`，用 `cost == qty * unit_prisms` 交叉验证即可零成本拦截单帧 OCR 跳变（如 `3 -> 1`）。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `rust/crates/fgo-battle/src/skill_effects.rs`：为 `#385` 补全官方满破卡面别名 `"梣"`。
  - `rust/crates/fgo-scene/src/roster_scanner.rs`：允许精确 1 字别名参与圣肖像核验（仅精确相等，绝不做 1 字子串模糊匹配）。
  - `rust/crates/fgo-scene/src/auto_raise.rs`：
    - 重写 `shop_name_matches`：对 `< 4` 字或职阶系列后缀（`辉石/魔石/秘石/银棋/金像`）强制精确包含匹配，对其他 `>= 4` 字素材使用滑动窗口 Levenshtein 距离 `<= 1`（97×97 全量 0 碰撞）。
    - 在 `step_buy_pure_prism` 兑换弹窗中增加标题/交换行素材名核验，不符则立即 `取消`（绝不盲目兑换）。
    - 增加补货进展闭环熔断守卫（同一阶段同一从者刚补货的素材若 `deficit` 未减少，立即停机防烧光预算）。
    - 商店扫描非直达模式连续 2 帧触底即提前停机；`find_shop_item_row` 忽略底部半裁切卡片（`cy <= 620`）。
    - 仅在已点击 `confirm_pure_prism_exchange`（`awaiting_exchange_done_modal`）或非直达阶段且处于商店画面时才允许触发 `close_exchange_done_modal`，彻底隔离 `主要获取来源` 弹窗。
    - `detect_source_section_headers` 改为 OCR-First（对 `need`/`own` 补 3× 缩放 `ocr_material_number_roi` 回退，放宽 `ocr_material_number_roi` 红字二值化以抗 H.264 4:2:0），并补充 `scroll_sources_modal` 诊断字段与重开计数清零；`is_sources_modal` 增强容错、`is_pure_prism_source_text` 补 `"楼镜"`。
    - `parse_pure_prism_modal_qty_with_frame` 增加 `qty` 与 `cost / unit_pure_prisms` 交叉校验，并在数量意外回退时抑制滑块大跳。
  - `rust/crates/fgo-scene/src/screen_graph.rs`：`is_davinci_header` 兼容 `达。芬奇工房` / `芬奇工房`，`is_pure_prism_content` 兼容 `时间还剩`/`安换时间`/`安換时间`；`has_bottom_right_menu` 兜底排除带左上角 `关闭` 按钮的子菜单过渡帧。
  - 新增 5 张真机 720p 回归截图（`artifacts/raw/auto_raise/41..45`）与对应单元/真机回归测试。
- **不改（Non-Goals）**：
  - 不改战斗策略、助战识别、GUI 布局、或任何硬编码 `if id == 385` 特殊分支。

## 4. 接口与状态契约 (Design Contract)
- `AutoRaiseOp` 新增内部字段：
  - `awaiting_exchange_done_modal: bool`（仅 `confirm_pure_prism_exchange` 后置 `true`，关闭弹窗或离开补货阶段置 `false`）。
  - `last_restock_check: Option<(AutoRaiseStage, Option<i32>, Vec<(String, u32)>)>`（记录上一轮已下单补货的 `(阶段, 从者ID, [(素材名, 下单前缺口)])`，执行实际强化/切换从者后清空）。
  - `shop_bottom_streak: u8`（普通顶到底扫描连续触底计数，达到 2 立即止损）。
  - `last_modal_qty: Option<u32>`（用于抑制单帧误读回退时的滑块大跳）。
- 公开辅助函数签名保持向后兼容。

## 5. 验收标准 (Definition of Done)
- [ ] `41_aesc_single_char_nameplate.png` 通过 `verify_selected_saint_graph_with_frame(..., 385, "雨之魔女梣", "caster") == Some(true)`，且不会误匹配其他五星术阶。
- [ ] 全量 97 种可购素材两两矩阵测试 `shop_name_matches` **0 碰撞**；`44_pure_prism_shop_other_pieces.png` 查找 `术阶银棋` 返回 `None`，`45_pure_prism_shop_caster_piece.png` 精准命中 `术阶银棋` 行。
- [ ] 兑换弹窗标题不符自动点 `取消` 不扣白方块；补货无进展触发闭环熔断停机。
- [ ] `42_sources_caster_piece_initial.png`（含 4:2:0 色度下采样模拟）+ `43_sources_caster_piece_prism.png` 稳定识别缺口并跨帧点击 `通过「纯净楼镜兑换亅获得`；且在 `try_direct_source_jump` 期间绝不触发 `close_exchange_done_modal`。
- [ ] `33_red_gem_false_shortage.png`、`10_material_sources_modal.png`、`30_sources_initial.png` 保持 0 误报。
- [ ] `44`/`45` 与 `达。芬奇工房` 过渡帧在 `classify_nav_screen` 中正确分类，不再误判 `Home`。
- [ ] `cargo test --workspace` 全量通过，`cargo build --release -p fgo-gui` 无警告。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。

---

## 7. 真机跟进补充（`SAK-30`, `logs/latest.log` L116861–L117099）
- **问题 A（`AR190..AR237`，`46_pure_prism_modal_caster_secret_gem.png`）**：`术之秘石` 直达并点开后，弹窗顶部白字黑边标题被 Vision 识为 `ボ之秘石`、下方 `交换` 行识为 `交换 木之秘石`（`术` 丢点），导致误触发 `cancel_wrong_pure_prism_modal` 循环 12 轮。
  - **修复**：`parse_pure_prism_modal_item_names` 聚合 `交换 <item>` 纯白字行 + 顶部标题 + 2× 暗描边 ROI；`modal_item_contradicts_target` 仅在读出**明确反证**（不同已知职阶前缀 `剑/弓/枪/骑/术/暗/狂`、不同后缀或无关素材）时取消，对 `ボ`/`木` 等非职阶 OCR 乱码放行；并加 `modal_wrong_item_cancels >= 3` 防原地震荡熔断。
- **问题 B（`AR078..AR105`，`禁断书页`）**：第 1 槽 `术之魔石` 充足（`carry=F`，约 10–13 张来源卡），固定 `240px × 12` 滑满仍未滑到第 2 槽 `禁断书页`。
  - **修复**：`carry == Some(false)` 时大步快滑 `535 -> 165`（370px，约 2.2 卡/滑），进入 `carry == Some(true)` / 未知时切回 `490 -> 250`（240px 精滑），硬上限放宽到 `28`（保持 `reached_bottom` 触底早停）。
- **新增验收**：`46_pure_prism_modal_caster_secret_gem.png` 对目标 `术之秘石` 不误取消，对错误目标 `剑之秘石`/`术之魔石`/`英雄之证` 仍精准触发取消；`carry=F` 选用快滑步长且 `scroll_sources_modal` 可滚动超过 12 屏直至命中或触底。
