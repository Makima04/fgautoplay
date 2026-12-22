# 自动化六项验收与实机证据报告（2026-12-22）

## 1. P0：自由周回卡死、图鉴扫描数量异常（SAK-75/76/77/78/79/80）

- **自由周回与弓冠 VII 标题核验**：沿用已提交的 `c6092a8`（跨弹窗保留选关状态、重复阻断停机 `farm_notice_blocked` / `farm_selection_stuck` / `farm_target_changed`）和 `7391b35`（居中标题 + 独立英文后缀双路 Vision OCR 核验，`archer_vii_confirm.png` 原图目标 VII 仅确认一次，V/VI 零点击）。
- **图鉴扫描数量核验（`0b730b8`）**：用 70 页实机截图重放（`verified` 日志，460 个编号全覆盖，零冲突）核实页眉 `326/460` 包含已见未召唤条目：`Owned = 157`（亮框），`Unsummoned = 169`（已见未召唤），`Unseen = 134`（未见），`157 + 169 = 326`。未改动原 `config/roster.json`（保留旧缓存 `dex_servant_ids = 152`），修复了缺页/冲突/取消覆盖旧名单及深色卡面误判问题。
- **证据边界**：本次未运行长时间无人值守自由周回；`logs/latest.log` 末尾停机记录为自动养成 QP 不足停机（`[AR105]`）。

## 2. P0：国服关卡场地效果与模拟器校准（SAK-37）

- **新增魔术师场地覆盖**：`tools/gen_cn_fields.py` 扩展支持带 `buffGroup != 0`、`UnSubState == 1`、`SetPassiveFrame == 1`、`Turn == -1`、`Count == -1` 的永久 `turnStart` 场地 Buff，纳入 `94151200`（`魔术师的试炼`，Caster `+1000‰`，22 个单波关卡）。现 `data/atlas/fields_cn.json` 覆盖 **9 组场地 / 171 个单波关卡 ID**。
- **其余未覆盖场地 AI（显式记录）**：`[94145400, 94146806, 94146815, 94149815, 94150810]`（分别涉及阵亡切 AI、敌方回合雷枪、场地变化〔雷轰〕、宝具后追击、第 2 回合移除敌方个体 `10013`）。
- **回放场地绑定**：`data/atlas/replay_fields_cn.json` 新增绑定经 `kf_skill_0002.png` / `confirm.png` 人工核实的 `20261214_193732_manual` 与 `20261222_1108_supervised`（均为 `冠位钻研战〔弓兵〕 Ⅶ`，`94150800`，`+1000‰`）。
- **模拟器校准诊断（`audit_sim`）**：`447` 从者、`450` 宝具形态、`48` 辅助宝具（其中 `7` 个记录为 `EMPTY_SUPPORT_NPS`）、`18` 默认空技能、`1104` 礼装、`26` 御主礼装（`8` 项含净化）。`config/battle_calibration.json`（v2）此前因缺少场地加成吸收了高倍率（`facecard_dmg_scale = 4.11`，`385: 4.97x`，`450: fc 2.51x / rf 2.37x`）；接入同源场地数据后，弓冠 VII 实战误差已收窄，但仍受未建模 `94150830`（`财宝解除` / 敌方受击充能）与未识别礼装影响，**未盲目覆盖线上校准表**。

## 3. P1：高难本实机战斗与离线回放一致性验证（SAK-81）

- **授权实机单场**：完成唯一一场人工监督 `冠位钻研战〔弓兵〕 Ⅶ`（消耗 40 AP + 1 风暴罐，不补体力、不复活、不改队），**5 回合胜利**，记录 `43` 帧点击前截图及 `battle_result` 关键帧至 `artifacts/recordings/20261222_1108_supervised/`，停留于结算界面未再出击。
- **`replay_batch` 全量 5 段录像结果**（种子 42，期望伤害，未加载账号缓存）：

| 会话 | 终局 | 场地绑定 | 关键对比（预测 vs 观测） | 证据边界 |
| --- | --- | --- | --- | --- |
| `20261209_094055_manual` | 未知 | 无 | T1 `1,251,668` vs `1,611,016`（`-359,348`） | 中途结束，礼装未知 |
| `20261211_230949_manual` | 胜利 | 无 | T1 `61,127` vs `707,205`（`-646,078`） | T1 身份缺失、模拟 CD 与实录不一致，不可校准 |
| `20261212_110042_manual` | 胜利 | 弓兵 `+1000‰` | 7/7 回合卡主/身份/终局与人工标注一致；T4 恢复 `812`（`161,767` vs `268,685`，`-106,918`） | Slot 1/2 礼装未知；未建模 `94150830` |
| `20261214_193732_manual` | 胜利 | 弓兵 `+1000‰` | 绑定场地后 T2 `594,762` vs `737,554`（原 `297,830`）、T3 `485,408` vs `588,826`、T4 `311,581` vs `335,687`（`-7.2%`） | 礼装与 Slot 2 宝具/技能等级未知 |
| `20261222_1108_supervised` | 胜利 | 弓兵 `+1000‰` | 5/5 回合出卡（`687/431/714/864/234`）与卡主全匹配；T2 `1,074,175` vs `1,233,499`（`-12.9%`）、T3 `909,843` vs `793,712`（`+14.6%`）、T4 `82,507` vs `81,029`（`+1.8%`）、T5 击杀 `35,102` | 人工监督单场，不代表无人值守稳定；T4/T5 提示前排身份不完整系伊什塔尔阵亡空位 (`0`)；未建模 `94150830` |

## 4. P1：运行中动态调整周回场次（SAK-61/62）

- `2699b91` 为每次自由周回建立独立 `Arc<AtomicU32>`，`-1`/`+1`/`+5`、两处仪表盘进度（`tab_dashboard.rs:485/674`）及 `loop_runner/apply.rs` 全部继续出击与停机日志统一读取同一 `farm_target()`；`grep farm_max_runs` 确认无遗留快照分支。
- `live_farm_extend`、`live_farm_reduce`、`live_farm_session` 全部通过（见 `20261214_live_farm_runs.md`）。

## 5. P2：离线自对战训练、策略评估与自动迭代闭环

- 新增 `rust/crates/fgo-battle/src/self_play.rs` 与 `rust/crates/fgo-battle/examples/self_play_loop.rs`：
  - 20 维纯客观战斗特征（**无从者 ID、无我方剩余 HP 特征**），杜绝 HP 刷分与硬编码连招。
  - 训练种子 `[101, 103, 107]` 与独立评估种子 `[211, 223, 227, 229]` 及场景集严格不相交。
  - 严格词典序 `wins >> -avg_turns >> -avg_skills`，只读参考线上 `LookaheadPolicy`（`online_policy_modified = false`）。
- 实测结果（Release，耗时 **0.96s**，两次重跑 `iteration_log.json` 字节级一致）：

| 轮次 | 标签 | L2 | 样本 | 独立胜场 | 独立胜率 | 平均回合 | 平均技能 | 判定 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| 参考 | `HeuristicPolicy` | — | — | 16/16 | 100.0% | 4.69 | 8.31 | 只读基线 |
| 参考 | `LookaheadPolicy` | — | — | 16/16 | 100.0% | 4.00 | 5.88 | 只读教师上限 |
| R0 | `zero_weight_baseline` | 0.00 | 0 | 15/16 | 93.8% | 7.88 | 0.62 | 初始基线 |
| R1 | `teacher_ridge_lambda1` | 1.00 | 52 | 16/16 | 100.0% | 4.69 | 8.56 | 胜出晋级 |
| R2 | `selfplay_dagger_lambda0.5` | 0.50 | 105 | 16/16 | 100.0% | 6.06 | 4.00 | 未胜出，保留 R1 |
| R3 | `selfplay_ridge_lambda8` | 8.00 | 105 | 16/16 | 100.0% | 5.00 | 5.88 | 未胜出，保留 R1 |

## 6. P2：长时间功耗采样与本地打包发布

- **功耗采样窗口**：`power.csv` 覆盖 `2026-12-22 10:46:01` → `11:16:24`（**1823s / 30.38 分钟，361 个样本**）。本机未安装 `macmon`，采样记录 `system_load_mw`、BlueStacks CPU 与 `fgo-gpui` CPU（包含测试/编译干扰阶段，已在分项中单列）：

| 阶段 | 样本数 | 整机负载 mW（min / med / max / mean） | BlueStacks CPU | `fgo-gpui` CPU |
| --- | ---: | --- | ---: | ---: |
| `baseline` | 29 | 5503 / 5695 / 14627 / 9030 | 63.2% | 0.00% |
| `idle_preview` | 64 | 5345 / 6096 / 7587 / 6144 | 78.2% | **2.76%** |
| `field_build` | 32 | 5908 / 6365 / 6944 / 6370 | 76.5% | 1.90% |
| `supervised_battle` | 102 | 6269 / 8540 / 14575 / 9548 | 89.4% | 1.94% |
| `workspace_tests`（高负载干扰） | 46 | 5695 / 20559 / 27017 / 18566 | 50.2% | 0.00% |
| `dex_replay`（高负载干扰） | 38 | 5884 / 22623 / 23476 / 17194 | 65.9% | 0.99% |
| `dex_verify`（高负载干扰） | 31 | 5908 / 29038 / 30968 / 25048 | 75.4% | 1.57% |
| `test_replay` | 9 | 5884 / 5884 / 5884 / 5884 | 62.6% | 0.61% |
| `analysis` | 10 | 20976 / 20976 / 20976 / 20976 | 62.3% | 0.36% |

- **发布与校验**：
  - `cargo test --workspace`：**563 passed, 0 failed, 12 ignored**（`fgo-battle`: 142/1, `fgo-detect`: 26/0, `fgo-device`: 23/4, `fgo-gpui`: 9/0, `fgo-scene`: 363/7）。
  - `cargo check -p fgo-gpui`：通过（零自有警告；仅上游依赖 `block v0.1.6`、`proc-macro-error2 v2.0.1` 的 Rust 未来兼容性提示）。
  - `tools/build_macos_app.sh`：构建并打包 `/Users/makima/program/fgo_autoplay/dist/FGA.app` 完成（未对外上传）。
  - `plutil -lint dist/FGA.app/Contents/Info.plist`：`OK`。
  - `cmp rust/target/release/fgo-gpui dist/FGA.app/Contents/MacOS/fgo-gpui`：一致。
  - `shasum -a 256 dist/FGA.app/Contents/MacOS/fgo-gpui`：`64f6c578584e10a22ff878e1cb1d8845091fc556dceb360dd634798be7778888`。
