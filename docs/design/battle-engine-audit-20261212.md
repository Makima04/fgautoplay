# 战斗引擎审计与改造顺序

2026-12-12 · redesign · c2b40ed 加当前未提交改动 · 离线审计

**先阻止未知效果产生虚假收益，再打通场地数据。** 现有生成器和 Rust 模拟器可以保留。优先修改的是效果缺失时的处理、关联数据读取及效果顺序。暂缓扩大搜索和用录像训练策略。

## 1. 最可能改变决策的缺陷

| 顺序 | 已核实的证据 | 对决策的影响 |
|---|---|---|
| P0 | 对 450 个宝具形态筛选出 48 个辅助形态。其中 7 个的 NpEffect 为空。逐个执行后，三名队员都获得攻击 +20% 和一回合无敌。见 [模拟分支](../../rust/crates/fgo-battle/src/sim_env/mod.rs#L1280) | 搜索可以靠实际上未经证实的防御活过敌方宝具。该结果只说明模拟器行为，不说明七个形态在实机都可释放 |
| P0 | 未指定御主礼装时，在模拟器直接调用一技能，目标获得攻击 +30%、宝具威力 +20%。[代码](../../rust/crates/fgo-battle/src/sim_env/mod.rs#L936) | 未知装备被当成可用的进攻增益。尚未证明实机执行器会走到该分支 |
| P0 | 戴冠 177 个有敌方数据的关卡全来自 JP，场地效果均为空。弓冠 VII 回放用人工标注补齐一项效果。[标注入口](../../rust/crates/fgo-scene/examples/replay_batch.rs#L254) | 离线回放与实机预测的关卡条件不一致。相同的牌序可能得到不同结果 |
| P1 | 从者主动技能和宝具合计 129 个 subState 函数在解析差分中无变化。御主礼装有 8 个技能标有 cleanse，但 [执行分支](../../rust/crates/fgo-battle/src/sim_env/mod.rs#L848) 未读取该字段 | 解除强化、解除弱化和解除数量会影响无敌、封印等状态。不能用清空所有增益代替按条件解除 |
| P1 | [模拟器](../../rust/crates/fgo-battle/src/sim_env/mod.rs#L776) 对布尔治疗统一恢复 3,000 HP，常规敌人攻击和宝具仍用最大 HP 估算。[敌方行动](../../rust/crates/fgo-battle/src/sim_env/mod.rs#L2039) | 生存回合、退场及后备入场时间可能偏移。敌方 ATK 字段不能直接当作单次伤害 |

### 验证过的反例

Rust 诊断只执行一个宝具键，记录施放次数、各槽攻击增量和无敌回合。六个默认形态是美狄亚〔Lily〕、南丁格尔、安哥拉曼纽、爱丽丝菲尔〔天之衣〕、美游·艾德费尔特、由井正雪。以美狄亚〔Lily〕为例，CN 宝具 501702 的函数为 subState、gainHp 和 addState。应分别验证解除、恢复和附加状态。

第七个为宫本伊织的备用形态。CN 106099 名称“？？？”且函数列表为空。当前[宝具选择逻辑](../../tools/gen_servant_db.py#L1296)按卡色和攻击类型分组，空记录可能形成额外形态。应保留原始条目供诊断，并单独验证可达性。不要按从者编号禁用。

## 2. 数据覆盖怎么量

对本地 CN 缓存运行实际生成器，截取被调用的解析函数。逐条删除函数并重新解析，再比较只保留该函数与空列表的结果。职阶被动的单独测试移除同一从者的其他被动。统计单位是解析调用中的函数出现次数，含不同形态及礼装不同突破状态。原始 14,653 条，排除 1,409 条仅供敌方使用的副本后为 13,244 条。

| 类型 | 纳入 | 删除后有变化 | 仅单独解析有变化 | 两次均无变化 |
|---|---:|---:|---:|---:|
| 从者技能 | 3,921 | 3,009 | 261 | 651 |
| 宝具 | 1,586 | 1,100 | 106 | 380 |
| 职阶被动 | 1,412 | 777 | 0 | 635 |
| 概念礼装 | 6,200 | 3,535 | 0 | 2,665 |
| 御主礼装 | 125 | 112 | 3 | 10 |
| 合计 | 13,244 | 8,533 | 370 | 4,341 |

**这些数字无法换算为战斗正确率。** 仅改变目标字段也算变化，主动技能中有 9 条这种情况。聚合取最大值会掩盖重复函数。无变化包含辅助节点、活动掉落和经验等。生成器未选择的旧技能、附加技能、指令纹章及递归子技能不在此表中。礼装解析后还会过滤空条目。原始从者 461 条、概念礼装 2,525 条、御主礼装 26 条、战争目录 231 条。Rust 表有 447 个从者、1,104 个礼装条目和 26 件御主礼装。默认形态有 18 个技能槽被 is_empty 判空，不能据此推断都是漏实现。

优先调查直接影响战斗的无变化项：

- 主动技能中 subState 65 条、upTolerance 48 条、avoidState 42 条、lossNp 28 条。宝具中 subState 64 条、instantDeath 41 条、lossNp 26 条、gainHp 21 条。
- 职阶被动中 upTolerance 329 条。仅补己方攻击增益无法解决敌方控制效果的偏差。
- Buff 类型名包含 Function 的候选共 348 条，其中 309 条两次无变化。按命名筛选仅是线索。另有一些函数通过[中文说明和固定数值](../../tools/gen_servant_db.py#L575)近似实现。生成器仍有[按从者和槽位赋予锁卡](../../tools/gen_servant_db.py#L281)的历史逻辑，需先提供真实语义回归再替换。
- 本地仅有天之杯、黑之圣杯两张礼装图形模板。礼装库覆盖与装备身份识别必须分别计量。弓冠录像中伊什塔尔 1/1/1 已由编队原帧核实。

### 关卡数据

每类按 quest_id 去重，默认波次和阶段波次都检查。列值为至少有一个匹配项的关卡数。某些条目可能没有战斗，多血条也不一定需要特殊触发。

| 类别 | 关卡 ID | 有波次 | 有敌人 | 有正 ATK | 多血条 | 非空 Break 触发 | 非空场地效果 |
|---|---:|---:|---:|---:|---:|---:|---:|
| 主线 | 590 | 573 | 463 | 463 | 179 | 0 | 0 |
| 戴冠 | 185 | 177 | 177 | 177 | 12 | 1 | 0 |
| 每日 | 47 | 46 | 46 | 46 | 0 | 0 | 0 |

[同步脚本](../../tools/sync_quest_waves.py#L646)优先返回有敌人数据的 JP 响应。[场地解析](../../tools/sync_quest_waves.py#L601)只检查内嵌 acts。[WaveIntel](../../rust/crates/fgo-scene/src/quest_intel.rs#L118)也未保存 stage_effects。因此仅修下载器仍不足以改变实机预测。

以[国服弓冠 VII](https://api.atlasacademy.io/nice/CN/quest/94150807/1)为第一个贯通样例。保留 CN 的 fieldAis，即使 enemies 为空。解析 [94150800](https://api.atlasacademy.io/nice/CN/ai/field/94150800) 的 waveStart、技能 94150828、classArcher 特殊威力 1000‰。再沿 attackAfterFunction 解析[子技能 94150830](https://api.atlasacademy.io/nice/CN/skill/94150830)，分别处理 [94150810](https://api.atlasacademy.io/nice/CN/ai/field/94150810) 的回合条件。只有确认触发时点和目标才能生效。三条同名关卡不能仅靠 HP 确定身份。

## 3. Chaldea 可以借鉴什么

对照固定提交 99989d0c70f07c943289f5f745682fb9982a3189 的 Dart 实现，未运行客户端。其[仓库许可证](https://github.com/chaldea-center/chaldea/blob/99989d0c70f07c943289f5f745682fb9982a3189/LICENSE)为 AGPL-3.0。本轮只读源码，未移植代码。网站文档的许可不代表客户端源码许可。

| 机制 | 参考实现与边界 | Rust 改造 |
|---|---|---|
| 效果顺序 | [FunctionExecutor](https://github.com/chaldea-center/chaldea/blob/99989d0c70f07c943289f5f745682fb9982a3189/lib/app/battle/functions/function_executor.dart#L68-L183) 按函数、等级、OC、候选动作执行 | 编译时保留函数顺序和来源。非互斥效果可以聚合，解除、扣费、伤害、追加触发必须保序 |
| 状态 | [BuffData](https://github.com/chaldea-center/chaldea/blob/99989d0c70f07c943289f5f745682fb9982a3189/lib/app/battle/models/buff.dart#L125) 与 [AddState](https://github.com/chaldea-center/chaldea/blob/99989d0c70f07c943289f5f745682fb9982a3189/lib/app/battle/functions/add_state.dart#L159) 分开处理状态实例和施加条件 | 在 TimedBuff 之外保留施放者、目标实例、可解除性、剩余次数、有效阶段和触发来源。同 ID 的自有和助战须区分 |
| 时序 | [BattleData](https://github.com/chaldea-center/chaldea/blob/99989d0c70f07c943289f5f745682fb9982a3189/lib/app/battle/models/battle.dart#L1351-L1410) 区分玩家结束、敌方开始和结束 | 保留 BattleSimEnv 的入口，逐步拆分 finish_turn_phase，固定顺序、随机种子和状态差量 |
| AI | [FieldAiManager](https://github.com/chaldea-center/chaldea/blob/99989d0c70f07c943289f5f745682fb9982a3189/lib/app/battle/models/ai.dart#L15-L80) 解析关联 ID，但 simpleAiAct 只接受一个技能和有限条件；[条件求值](https://github.com/chaldea-center/chaldea/blob/99989d0c70f07c943289f5f745682fb9982a3189/lib/app/battle/models/ai.dart#L222-L286) 未处理分支默认 false | 参考加载过程。对不支持的条件报告未知，不能据此认定第二回合技能不会发生 |

## 4. 保留与重构

保留 fgo-device、图形与 OCR 识别边界、技能确认后提交、固定轴、终局评分、既有逐 Hit 计算和录像入口。保持 skill_effects.rs 为从者效果唯一生成来源。原始 JSON 解析、去重和关联解析放在同步阶段，搜索节点只读取不可变规则表。暂不重写搜索器或引入第二套运行时。

1. **消除虚假收益并保护生成流程。** 将空效果分为已知无效果、缺数据和未支持。未识别效果记录原因，仍按已知条件处理消耗。未知御主礼装不生成假增益。把御主名称匹配逻辑移出生成区或同步回生成器。验收为七个空宝具形态、无御主对照、已知全队无敌正例和三表重复生成一致。
2. **贯通场地。** 按区服、资源类型和 ID 缓存引用，记录原始路径、摘要、缺失、循环和未支持条件。禁止把每个 Value 当作技能 ID。按已知触发类型解析引用。CN 与 JP 字段分别记录来源。通过 QuestRecord、WaveIntel、BattleVision 到模拟器和录像。验收为移除人工场地输入后重现弓冠七回合结果，异职阶、非目标关卡和重复加载不获额外增益。追踪缺失比例，不能把未知默认为已校验。
3. **按事件执行。** 先覆盖解除、条件、次数、弱化抵抗和攻击后触发。保留现有简单效果快速路径，迁移后关闭旧路径，单次施放只计算一次。验收包括解除前后伤害差异、不可解除、同名双人、后备换入及重复触发。
4. **敌方与任务目标。** 先处理可验证的充能、宝具前解除、Break 和增援，再引入指定回合生存等目标。目前 [is_cleared](../../rust/crates/fgo-battle/src/sim_env/mod.rs#L226) 只检查波次。验证时分开记录客观终局、未建模终局与超出搜索时限。
5. **最后验证策略。** [录像分析](../../rust/crates/fgo-scene/src/battle_recorder/analyze.rs#L699) 当前按回合重新读观测并携带部分 Buff，还可从后续帧获取波次 HP。保留此模式诊断物理误差，另设仅用当时可见信息的连续推演。固定种子和节点预算，按胜率、平均回合、技能次数比较。独立验收自动战败录像，禁止用手动胜局代替。

每一步分开提交。用相同输入做新旧比较，保留 20 组外部脚本回归和三场原始录像。弓冠 VII 手动局 T1–T6 的既有误差是 21.4%，T7 只提供下界。[分步证据](../specs/2026-12/20261212_archer_vii_offline_replay.md)只用来复核已知样本，不据此拟合新倍率。

## 5. 复现与限制

在仓库根目录执行，需本机 tools/.cache 和 data/quests 下的 main、grand、daily。输入摘要见 summary.json。工具不联网，缺少快照时直接报错。

```bash
python3 -m unittest discover -s tools -p test_audit_battle.py
python3 tools/audit_battle.py
(cd rust && cargo run -q -p fgo-battle --example audit_sim) > artifacts/battle_audit/runtime.json
(cd rust && cargo test --workspace --no-fail-fast -- --test-threads=4)
```

[解析清单](../../artifacts/battle_audit/functions.json)、[汇总](../../artifacts/battle_audit/summary.json)、[运行时样例](../../artifacts/battle_audit/runtime.json) 在 Git 忽略目录。两次运行三份输出校验一致。skill_effects.rs、ce_data.rs 与临时重生成结果逐字节相同。mystic_codes.rs 不同，差异位于 strip_mc_prefix 和模糊名称匹配，不能直接覆盖。五项审计单测通过。

工作区共 476 项通过、2 项失败、9 项忽略。既有失败为 castoria_solemn_defense_oc_chain_scales_hits_and_prefers_trailing_np_chain 和 noop_pruning_and_lossless_por_eliminate_redundant_actions。前者要求指定顺序，后者把含集星效果的技能当作纯充能。后续应以实际 OC 和物理状态变化核验，保留同一测试目的。本轮没有改生产代码、测试断言或实机状态。

## 6. P0-2 修复后复核

第 5 节记录修复前基线。按相同的 Atlas CN 快照运行 audit_sim，7 个空辅助宝具形态均发动一次，三个队员的攻击增量和无敌回合均由 (20, 1) 变为 (0, 0)。未知御主礼装的攻击和宝具威力增量由 (30, 20) 变为 (0, 0)，不再占用模拟冷却或施放次数。备用策略按当前形态读取宝具，不给空效果计算辅助收益。已确认的非空效果、宝具消耗和 OC 连锁仍会结算。

生成器按从者编号、形态和 Atlas 宝具 ID 记录空效果原因，见 runtime.json 的 empty_support。当前 6 个 Unsupported 有原始函数但尚未建模。宫本伊织形态 1 的 106099 缺少函数，记为 MissingData。仅有明确空操作或展示且无 buff 的函数记为 NoEffect。分类仅覆盖整体为空的辅助宝具，仍可能存在部分效果漏算。

御主礼装名称与技能匹配保存在 mystic_codes/lookup.rs。连续两次临时重生成，三张表均逐字节一致。audit_battle.py 发现差异会先写出报告再返回失败。Python 审计测试 6 项通过。

两项旧测试改为检查实际收益。原始三宝具场景回放策略选出的出卡，检查对肃正防御达到 OC2 以上且承受攻击后仍有剩余次数。固定 672 和 762 对照验证正反顺序。另一次探索把第三人 NP 设为 0 时观察到 743，只获得 OC1，当前策略不保证优先堆叠 OC。未加入指定出卡规则。满 NP 剪枝用魔术协会制服二技能做纯充能对照，同时检查伊吹三技能的集星仍然生效。

最终工作区 482 项通过、0 项失败、9 项忽略。两项修订后的测试连续 8 次通过。3 段录像共 12 回合，批量报告与修改前逐字节一致，3 份清单、3 份会话和 3 份原报告校验未变。历史弓阶对照仍有 30 处差异，本次没有校正这些识别差异。
