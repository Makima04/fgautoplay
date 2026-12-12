# 暴击星分配与逐段收益校验

2026-12-12 · 用户已确认先修暴击星、核对戴冠机制与回收承伤 · [SAK-37](https://linear.app/saki0214/issue/SAK-37) · [SAK-34](https://linear.app/saki0214/issue/SAK-34)

## 1. 目标

消除未获得的暴击星、锁卡保底及暴击威力对集星的干扰，统一普攻、宝具、Extra 的逐段计算。检查弓冠 VII 关卡增益与敌方伤害的数据流。

## 2. 开源对照

- [Atlas 逐段出星公式](https://atlasacademy.github.io/fgo-docs/deeper/battle/critstars.html) 与 [国服卡位参数](https://api.atlasacademy.io/export/CN/NiceCard.json) 给出卡位、首卡、暴击与 Overkill 系数。
- [Chaldea 实现](https://github.com/chaldea-center/chaldea/blob/99989d0c70f07c943289f5f745682fb9982a3189/lib/app/battle/utils/battle_utils.dart#L173-L211) 逐段计算期望并限制上界。[现代规则](https://docs.chaldea.center/laplace/battle) 下绿链加 20 星。
- [集星分配模拟](https://qiita.com/sky345k/items/1d27ad6d4d6a2c0d06e3) 与 [随机权重说明](https://appmedia.jp/fategrandorder/1783482) 用五张牌的随机修正和逐星抽取。采用可重复的独立随机流，避免改变其他随机事件。

## 3. 范围

修改 Atlas 生成器与 fgo-battle 模拟状态。检查弓冠 VII 原始观测、戴冠增益来源及敌方 ATK 传递。没有足够证据的关卡倍率和敌方动作不拟合。不改评分、设备或实机任务。

## 4. 契约

- 可读的实测五卡暴击率优先。未知手牌按从者权重及五个随机修正分配，每卡最多十星，分配总数等于可分配星数，上限五十。锁卡仅约束卡主。
- 区分集星、出星、暴击威力。使用真实 Hit 比例和伤害判定 Overkill，同次攻击的 NP 与出星共享分段信息。缺失的服务端出星修正取中性值。
- 录像里的下一回合 NP 含被击和被动效果，不能直接视为单卡回收。观察值和预测值分开。

## 5. 验收

验证零星、满星、溢出、锁卡、集星权重、可复现性、实测覆盖、逐段击杀、三绿连携及原有回归。重复生成从者库并校验内容一致。执行 cargo test --workspace，保护原录像。

## 6. 止损

同一问题连续三次修复失败，撤回本轮对应改动并重新定位。

## 实施补充：暴击率与逐 Hit 边界

- 锁卡不分配额外星；独立保留[官方七周年 Quick 首卡 +20 个百分点](https://news.fate-go.jp/2022/7th_anniversary/)，总暴击率封顶 100%。
- 按 [Atlas 的 Hit 分配和 Overkill 边界](https://atlasacademy.github.io/fgo-docs/#how-hit-damage-is-distributed)，末 Hit 吸收舍入余量，累计伤害恰好达到 HP 的 Hit 计入 Overkill。此处只修当前攻击的分段，不另引入跨卡 provisional damage 行为。
- 本地戴冠 JSON 的 177 个波次没有非空 `stage_effects`；不拿空数据推断弓冠 VII 的场地增益，也不拟合未经验证的敌方伤害倍率。

- 保留关卡敌方原始 ATK，贯通外部关卡、当前截图匹配和后续波次。它不是单次攻击伤害；没有招式和承伤证据前，不替换现有伤害估计。
- 弓冠 VII 的三个本地条目均标记为 JP 估算，敌方 ATK 为 8700，未附场地效果；这只能用来验证字段传递，不能作为国服伤害或增益倍率的验收。
