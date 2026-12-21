# 搓丸子强化轮次与导航隔离（SAK-64 / SAK-65）

## 1. 目标
#1495 确认强化后，#1502 瞬时分类触发导航，#1598 换基底后仍等待上一轮结果。每次强化独立追踪到结果，不允许导航或库存策略抢先换卡。

## 2. 开源调研
参考 [statig](https://docs.rs/statig/latest/statig/) 的子状态优先处理和 [Rust 状态模式](https://doc.rust-lang.org/book/ch18-03-oo-design-patterns.html)。用本地枚举表示互斥阶段，无需新框架。

## 3. 范围
fgo-scene 的 ce_bomb 主流程、确认及库存模块。覆盖两阶段和直喂，不改全局分类、推荐规则、配置或 UI。

## 4. 契约
- 把空闲、等待确认、已提交待复核集中到独立模块，记录阶段、强化前等级及上限。确认只记一次提交，结果只结算一次。
- 待复核期间优先处理结果提示、动画及强化页。短暂误分类只等待，禁止通用导航、重选或重复提交。失去基底或状态长期不明时明确停机，不推测成功。
- 核验后交给原策略处理满级、未满、库存和阶段切换。保留高星、素材锁、QP 等保护。
## 5. 验收
重放结果页→误判从者选择页→恢复、空基底、旧等级、重复帧及超时，验证点击和计数。回归小丸子、合并和直喂，运行 cargo test --workspace 和 release 构建。仅离线验证。
## 6. 止损
连续三次失败停止并回退本次修改，保留其他工作区修改。

## 7. 实现与验证边界（已确认）
- ce_bomb/round.rs 保存阶段、初始等级和上限，阻止未结算时自动切换基底。没有礼装实例 ID，不能识别手动替换成同等级同上限的另一张卡。
- 小丸子需要等级提升。高等级直喂与合并可能只涨经验，等级不变时还须看到结果提示。库存只在复核完成时扣减。
- 离线测试 submitted_mini_survives_wrong_picker_without_navigation_or_double_credit、lost_base_never_opens_picker_or_spends_pending_stock、unchanged_direct_level_requires_result_evidence 使用模拟设备和 OCR 序列，未在实机提交强化。
