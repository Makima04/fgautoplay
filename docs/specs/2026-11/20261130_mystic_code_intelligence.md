# Feature Spec: 魔术礼装全库建模、战内智能释放、战前自动选装与独立扫描模块

## 1. 目标与问题 (Goal)
- **现状痛点**：
  1. `Turn` / `LookaheadPolicy` 对御主技能仅硬编码了「Boss 面盲放 M1（写死 +30% 攻 / +20% 宝威）」，既不识别当前穿戴的魔术礼装及其等级（Lv.1–10），也不会利用 20% 充能（如魔术协会制服 `灵子转让`）、群体 10% 充能（如冬日便装 `热可可小憩`）、回避/无敌/眩晕保命或减 CD 等技能；
  2. 战前 `队伍确认` 不会根据前排实测面板与关卡波次血量自动选择当前账号最适合的魔术礼装。
- **核心目标**：
  1. **Phase 1（内置全库 + 战内智能释放）**：从 Atlas Academy CN 导出 26 套魔术礼装的 Lv.1–10 精准技能数值与 CD，接入 `BattleSimEnv`、`LookaheadPolicy` 与 `HeuristicPolicy`，按真实效果在爆发/补 NP/减 CD/保命时机智能释放 M1–M3；
  2. **Phase 2（战前最优礼装评估与自动换装）**：在 `队伍确认` 界面已知前排面板与关卡波次时，对当前账号已拥有的魔术礼装用 `BattleSimEnv` 快速前瞻打分（胜率 → 最少回合 → 残血量），若非最优则自动点击左下角「御主装备」切换；
  3. **独立御主礼装查看/扫描模块 (`fgo-scene/src/mystic_code.rs`)**：将「查看/扫描御主已拥有礼装及等级」做成独立可手动触发的模块（GUI 点击「扫描御主礼装」触发一次并写入 `config/roster.json`），后续仅由用户手动按需更新，不在每场战斗前自动扫描浪费时间。

## 2. 开源方案调研 (Prior Art)
- **Fate-Grand-Automata (`Fate-Grand-Automata/FGA`)**：御主技能使用静态脚本字母 `j`/`k`/`l` 绑定，不根据战局动态决策，也不支持战前自动评估切换礼装。
- **FGO-py (`hgjazhgj/FGO-py`)**：仅硬编码固定轮次，不建模 Lv.1–10 礼装成长与多波次前瞻模拟。
- **Atlas Academy CN (`api.atlasacademy.io/export/CN/nice_mystic_code.json`)**：提供国服全部 26 套魔术礼装的准确技能 `funcType`、`svals[0..9]` 与 `coolDown[0..9]`。
- **本项目真机操作实测（2026-11-30，`127.0.0.1:5555` `1920×1080 → 1280×720`）**：
  - 点击 `队伍确认` 左下角「御主装备」`(75, 675)` 进入「御主装备」界面；
  - 右侧面板展示礼装名 `(780..1210, 130..180)`、等级 `等级 X/10` `(780..960, 175..230)`、「装备中」角标 `(690..775, 130..170)` 及 3 个赋予技能；
  - 左滑中间礼装卡片 `(1050, 300) → (700, 300)` 逐套切换并**首尾闭环回绕**（从最后一套 `冬日便装` 左滑直接回到第一套 `魔术礼装·迦勒底`），点击左上角「关闭」`(85, 45)` 确认穿戴并返回 `队伍确认`。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  1. `tools/gen_mystic_code_db.py` + `rust/crates/fgo-battle/src/mystic_codes.rs`：全 26 套国服魔术礼装 Lv.1–10 技能数值库及名称/别名索引；
  2. `rust/crates/fgo-battle/src/{policy.rs,sim_env.rs,turn.rs,lookahead.rs}`：接入 `get_mystic_code()` / `is_master_skill_ready()`、`BattleSimEnv` 真实 M1–M3 效果（含增伤、充能、回血、无敌/回避、毅力、暴击星、减 CD、敌人眩晕/降气、洗牌）及战前 `select_best_mystic_code` 排序；
  3. `rust/crates/fgo-scene/src/mystic_code.rs`（独立模块）：`御主装备` 面板 OCR、`scan_owned_mystic_codes` 闭环扫描入库、`equip_mystic_code_from_formation` 切换并保存；
  4. `rust/crates/fgo-scene/src/{formation.rs,loop_runner.rs}`：`AccountRoster` 持久化 `mystic_codes` 与 `equipped_mystic_code`，支持在 `Formation` 自动匹配已知从者/波次评估并按需换装，战中传入真实 `(mc_id, level)` 与 `master_skill_cd`；
  5. `rust/crates/fgo-gui/src/{config_store.rs,main.rs}`：新增「御主魔术礼装」展示与手动「扫描御主礼装」按钮、「战前自动换最优礼装」开关。
- **不改（Non-Goals）**：
  - 本次不实现战斗中「换人（Order Change）」6 选 2 弹窗自动点击（`is_order_change` 技能在自动战斗规划中标记跳过）；
  - 不在每场战斗前自动全量扫描礼装列表（仅在用户手动触发时扫描）。

## 4. 接口与状态契约 (Design Contract)
- **`RosterCache` (`config/roster.json`)**：`AccountRoster` 新增 `mystic_codes: Vec<OwnedMysticCode>` (`id`, `name`, `level`) 与 `equipped_mystic_code: Option<u32>`，向后兼容旧配置。
- **`BattleVision`**：新增带安全默认实现的方法：
  - `fn get_mystic_code(&self) -> Option<(u32, u8)> { None }`
  - `fn is_master_skill_ready(&self, _skill: usize) -> bool { false }`
- **`SceneConfig` & `UiSettings`**：新增 `auto_switch_mystic_code: bool`（默认 `true`），战前若账号内已扫描礼装 `< 2` 套、关卡波次未知或前排主手 ID 尚未知，则跳过自动换装直接开战。
- **容错与回退**：
  - 若 `get_mystic_code()` 为 `None` 且开启 `auto_master_skill`，保留安全兼容行为（仅在 Boss 面/危机时保守使用，不损坏现有单元测试）；
  - `scan_owned_mystic_codes` 最多翻页 30 次并在重名闭环时退出，结束时恢复原穿戴礼装并关闭弹窗；若未处于 `队伍确认` 或 `御主装备` 界面则明确报错退出。

## 5. 验收标准 (Definition of Done)
- [ ] `fgo-battle` 单测覆盖：
  - `mystic_codes` 库精准性校验（迦勒底/战斗服/魔术协会/阿特拉斯/2004/极地/决战/金色庆典/冬日便装 Lv.1 与 Lv.10 数值及 CD）；
  - `LookaheadPolicy` 使用魔术协会制服 S2 (+20% NP) 补足 80% NP 开宝具、使用初始服 S2 (+50% 攻) 爆发、使用冬日便装 S3 群体 +10% NP；
  - `select_best_mystic_code` 在 80% 起步缺 20% NP 的场景优先选出魔术协会制服，在满 NP 爆发场景优先选出高增伤礼装。
- [ ] `fgo-scene` 单测覆盖：
  - `read_master_equip_panel` 对真机样本截图 `artifacts/raw/13_master_equip.png` 准确识别 `魔术礼装·魔术协会制服`、`level = Some(3)`、`is_equipped = true`；
  - `RosterCache` `mystic_codes` / `equipped_mystic_code` 持久化序列化与兼容旧 JSON。
- [ ] `cargo test --workspace` 全部通过且 `fgo-gui` 编译无警告。
- [ ] 在真机 `127.0.0.1:5555` 实测调用独立扫描模块完成一次全量读取入库并验证 `config/roster.json`。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
