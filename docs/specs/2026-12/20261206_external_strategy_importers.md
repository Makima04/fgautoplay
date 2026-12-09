# Step 2 — 外部攻略导入器（Chaldea Laplace / FGA 剧本 / 本地 MP4 视频）

## 1. 目标与问题 (Goal)
- 把**外部人类/社区通关方案**统一导入成本项目可复盘、可回放、可当训练样本的结构化轨迹，用于：
  1. **世界模型保真度回归**：把「已知能通关」的社区方案放进 `BattleSimEnv` 回放，打不过 = 模拟器缺物理 → 直接产出缺口清单（符合 AGENTS §2.1 的离线 benchmark gate）。
  2. **模仿学习冷启动先验**：为后续 Behavior Cloning / MCTS prior 提供人类决策样本。
  3. **战斗复盘页可视化**：外部方案与本机录屏同构展示。

## 2. 开源方案调研 (Prior Art)

### 2.1 Chaldea / Laplace（本次调研最大发现）
- `chaldea-center/chaldea`（开源 FGO 助手，内置 Laplace 战斗模拟器）。源码 `lib/models/userdata/battle.dart` 定义 `BattleShareData`：
  - `quest {id, phase, enemyHash}`、`team.onFieldSvts/backupSvts[] {svtId, lv, skillLvs, tdLv, atkFou, ceId, ceLimitBreak, fixedAtk, supportType}`、`mysticCode {id, level}`；
  - `actions[]`：`{type: skill, svt: 0-2|null(=魔术礼装), skill, options{playerTarget, enemyTarget, random=900, threshold}}` 与 `{type: attack, attacks[{svt, card, isTD, critical, cardType}]}`；
  - `delegate.replaceMemberIndexes`（换人）、`options.disableEvent/pointBuffs`（活动加成）。
  - 分享编码：`'G' + base64url(gzip(json))`（旧版 `H4s` 前缀）。
- **公开只读接口已实测可用（无需登录）**：`GET https://api.chaldea.center/api/v1/teams/?questId=<id>&phase=<p>&limit=200&offset=<n>`，当前共 **61,300** 份 Laplace 验证通关队伍（`ranking`/`voted` 需登录 → **不使用**）。
- 实测抽样（600 份）：**~98% 为 1–3T 周回**，4T+ 长线约 1%；200 份样本中 **198 份从者、199 份礼装全部在国服库内**；题目以 JP 活动本（`940xxxxx`/`941xxxxx`）和自由本（`930xxxxx`）为主，**主线剧情关卡 0 份**。
- 结论：Chaldea 是**结构化、零视觉噪声、含选卡与暴击标记**的大规模数据源，最适合做「模拟器保真度回归 + 周回先验」；高难长线人类决策仍需视频源补充。

### 2.2 Fate-Grand-Automata (FGA) AutoSkill 剧本
- 已核对源码 `scripts/models/{AutoSkillCommand,Skill,ServantTarget,SpecialCommand,WaveTurn}.kt`，语法：
  - `,#,` 分波次，`,` 分回合；`a b c / d e f / g h i` = 1/2/3 号位技能 1–3；`j k l` = 御主技能；`o` = 令咒充能；
  - 目标：`1 2 3`、`7 8`（Emiya/BB 左右）、`M`（变身）、`(12)` 多目标、`[Ch2A] [Ch3B]` 特殊选项；
  - `x<前排><后排>` 换人；`t<1-3>` 选敌；`4 5 6` 宝具；`n<0-2>` 宝具前出普卡数；`0` 本回合无操作。
- 局限：**不含编队/礼装、不指定普通卡**（由 FGA 卡牌优先级决定）→ 只提供技能/宝具时序。

### 2.3 B站高难视频 / 视频行为克隆
- 未找到可直接复用的「FGO 视频 → 操作序列」开源实现；本项目已有的 `battle_recorder::reconstruct`（带触摸坐标）+ `fgo-detect` 技能就绪快照 diff、`cardstrip`、Buff 图标检测是最接近的基础。
- 合规：只处理**用户本地提供的 MP4**；不做 B站批量爬取、不内置下载器、不绕过任何登录/风控。

## 3. 范围与非目标 (Scope & Non-Goals)

建议按 AGENTS §2.6「一个会话一件事」拆成两次交付：

### 本次交付：Step 2A + 2B（结构化剧本导入 + 模拟器回放）
- **In Scope**
  - 2A `tools/sync_chaldea_teams.py`：按 questId 或全量分页拉取公开队伍（≤1 req/s、本地缓存到 `tools/.cache/chaldea_teams/*.jsonl`、断点续传、记录 `team_id/up/down` 归属）。
  - 2A 扩展 `tools/sync_quest_waves.py`：支持 `--quest-ids` + `--region JP`（国服未实装活动本回落 JP），产出 `data/quests/external/<questId>_<phase>.json`（复用现有 `shift`/Break/属性/特性解析）。
  - 2A/2B Rust 统一中间表示 `ExternalBattleScript` + Chaldea 解码器 + FGA 解析/导出器。
  - 2A `BattleSimEnv` 剧本回放器（强制手牌、强制暴击、固定伤害随机数 0.9），输出通关率与失败原因分类报告。
  - 战斗复盘页「导入」入口：粘贴 Chaldea 分享链接 / `data=` 串 / FGA 字符串 → 生成 `artifacts/recordings/<id>_external/session.json` + `report.md`（`source` 标记来源）。
  - 本机录屏会话 → FGA 字符串导出（互通）。
- **Non-Goals**
  - 不调用任何需登录接口，不上传数据，不爬 B站。
  - 不训练神经网络（BC 放到后续 Step 3）。
  - 不在 `SceneRunner` 实机执行 FGA/Chaldea 剧本（后续单独 Spec）。
  - 不为回放失败的个别队伍写从者特判；失败只进缺口报告，按客观物理补 `skill_effects.rs`/`BattleSimEnv`。
  - 不模拟活动点数加成（`pointBuffs`）/活动特攻礼装加成——此类队伍标记 `event_bonus` 并在统计中单列。

### 下次交付：Step 2C（本地 MP4 视频导入器，独立 Spec 细化）
- `ffmpeg` 抽帧 → 16:9 游戏视口检测（去黑边/刘海/水印区）→ 归一化 1280×720；
- 用现有检测器分类每帧，再做帧间差分推断：技能「就绪→冷却」翻转 = 放技能；御主抽屉 + 图标 CD = 御主技能；换人界面头像对调 = 换人；选卡界面 1st/2nd/3rd 角标 + `cardstrip` = 出卡；准星位置 = 选敌；技能目标弹窗 + 释放后 Buff 图标出现位置 = 技能目标；
- 合成「规范按钮中心坐标」的 `RawTapEvent` + `pre_frame_file` 写入 `raw_manifest.json`，**原样复用 `reconstruct_session` + `analyze_and_export_session`**；
- 地面真值：用 scrcpy `--record` 与现有触摸录制同时录一局，按「视频推断 vs 触摸重建」量化准确率。

## 4. 接口与状态契约 (Design Contract)

### 4.1 涉及文件
| 位置 | 变更 |
| --- | --- |
| `tools/sync_chaldea_teams.py` | 新增：公开队伍拉取与缓存 |
| `tools/sync_quest_waves.py` | 扩展：任意 questId + JP 回落 |
| `rust/crates/fgo-battle/src/external/mod.rs` | 新增：`ExternalBattleScript` IR |
| `rust/crates/fgo-battle/src/external/chaldea.rs` | 新增：`G`/`H4s` 解码、`svtId→collectionNo`、`ceId→collection_no` 映射 |
| `rust/crates/fgo-battle/src/external/fga.rs` | 新增：FGA 语法解析 + 序列化 |
| `rust/crates/fgo-battle/src/external/replay.rs` | 新增：`BattleSimEnv` 回放与失败分类 |
| `rust/crates/fgo-battle/src/sim_env/*` | 新增可选回放钩子：`forced_hand`、`forced_crit`、`fixed_damage_roll`（默认关闭，不影响现有策略/测试） |
| `rust/crates/fgo-scene/src/battle_recorder/types.rs` | `RecordedBattleSession.source`（`#[serde(default)] = Local`） |
| `rust/crates/fgo-scene/src/battle_recorder/external.rs` | 新增：IR → `RecordedBattleSession`；会话 → FGA 导出 |
| `rust/crates/fgo-gui` 复盘页 | 新增「导入外部方案」输入框 + 来源标签 |
| `data/servant_id_map.json`（生成物） | Atlas `svtId/ceId → collectionNo`（由 `nice_*_cn.json` 生成） |

### 4.2 核心数据结构（草案）
```rust
pub enum ScriptSource { Chaldea { team_id: u64, up: u32, down: u32 }, Fga, Video { path: String } }

pub struct ExternalBattleScript {
    pub source: ScriptSource,
    pub quest: Option<QuestRef>,                 // { id, phase, enemy_hash }
    pub party: [Option<ExternalServant>; 6],     // 前 3 + 后 3
    pub mystic_code: Option<(u32, u8)>,
    pub turns: Vec<ExternalTurn>,
    pub flags: ScriptFlags,                      // event_bonus, unmapped_servants, …
}
pub struct ExternalServant { pub collection_no: i32, pub lv: u8, pub skill_lvs: [u8; 3],
    pub td_lv: u8, pub atk_fou: u16, pub fixed_atk: Option<i32>,
    pub ce_collection_no: Option<u32>, pub ce_mlb: bool, pub is_support: bool }
pub struct ExternalTurn { pub wave_hint: Option<u8>, pub actions: Vec<ExternalAction>,
    pub cards: Option<Vec<CardPick>> }          // FGA 为 None → 由策略补卡
pub enum ExternalAction { ServantSkill { slot: u8, skill: u8, targets: Vec<u8> },
    MasterSkill { skill: u8, target: Option<u8>, order_change: Option<(u8, u8)> },
    TargetEnemy(u8), CommandSpellNp { target: u8 } }
pub struct CardPick { pub slot: u8, pub kind: CardPickKind /* Np | Deck(idx) */, pub critical: bool }
```

### 4.3 边界情况
- 国服未实装从者/礼装 → `flags.unmapped_*`，不回放，只计数。
- 国服未实装关卡 → JP 敌人数据；`enemyHash` 不匹配时用最新版本并标记 `enemy_hash_mismatch`。
- Laplace 选卡是「指定从者第 N 张卡」而非随机手牌 → 回放时 `forced_hand` 按所选卡构造手牌（其余位置随机补齐、不参与出卡）。
- 换人 `replaceMemberIndexes` 与 `MasterSkill` 按出现顺序配对。
- FGA 回合按波次相对编号；回放时以「敌方全灭 → 下一 `,#,` 段」推进。

## 5. 验收标准 (Definition of Done)
- [ ] `external::fga` 单测：覆盖 `a1`、`d(12)`、`g[Ch2A]`、`j2`、`x11`、`t2`、`n1 4`、`0`、`,#,` 多波次；解析→序列化往返一致；本机 LB1 实录会话可导出合法 FGA 串。
- [ ] `external::chaldea` 单测：3 份脱敏真实队伍 fixture（`G` 前缀 + 旧 `H4s` 前缀各至少 1 份）解码 → 编队/礼装/行动序列断言。
- [ ] 回放基准 `chaldea_replay_report.md`：对全部「从者/礼装全国服可映射 + 无活动加成」队伍跑回放，记录**基线通关率**与 Top-N 失败原因（未建模技能、伤害缺口 %、NP 缺口、敌方 AI 未建模）。
- [ ] 回归门禁 `chaldea_replay_golden_subset`：从首次能通关的队伍中固定 20 份入测试，之后必须持续通关。
- [ ] GUI：粘贴 Chaldea 链接 / FGA 串 → 复盘页出现带「外部 · Chaldea / FGA」标签的会话并可查看 `report.md`。
- [ ] `cargo test --workspace` 全绿，`cargo build --release -p fgo-gui` 无新增警告。

## 6. 止损规则
- 同一问题连续 3 次修复未通过 → 回滚到上一个可用 commit，重新定位根因。
- 若回放基线通关率极低（< 30%），**不**逐队修补，先按失败原因分类开 `problem:root-fix` 级别的物理补全任务与用户对齐。
