#!/usr/bin/env python3
"""从 Atlas Academy 拉取关卡怪物数值。

用法::

    # 按 quest id + phase
    python scripts/fetch_quest_enemies.py --quest 94061601 --phase 1

    # 按名称搜索后拉取前 N 个
    python scripts/fetch_quest_enemies.py --search "種火" --limit 3

    # 主线 warId（示例：100=冬木等，视服数据而定）
    python scripts/fetch_quest_enemies.py --war 100 --limit 5

输出::

    data/quests/{questId}_p{phase}.json          # 精简怪物表
    data/quests/{questId}_p{phase}_raw.json      # 可选完整 phase（--raw）
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

_ROOT = Path(__file__).resolve().parent.parent
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))

from core.data.atlas import AtlasClient, extract_enemy_summary, save_json
from core.utils import setup_logger, get_logger

OUT = _ROOT / "data" / "quests"


def main() -> int:
    parser = argparse.ArgumentParser(description="拉取关卡敌人数值 (Atlas)")
    parser.add_argument("--region", default="JP", help="JP/CN/NA/...")
    parser.add_argument("--quest", type=int, help="关卡 ID")
    parser.add_argument("--phase", type=int, default=1, help="关卡阶段，默认 1")
    parser.add_argument("--search", type=str, help="按名称搜索")
    parser.add_argument("--war", type=int, help="按 warId 搜索主线/活动图")
    parser.add_argument("--type", dest="qtype", default=None, help="quest type: main/free/...")
    parser.add_argument(
        "--limit",
        type=int,
        default=5,
        help="最多处理关卡数；0 表示不限制（配合 --war 拉全章）",
    )
    parser.add_argument(
        "--all-phases",
        action="store_true",
        help="同一关卡的每个有敌人数据的 phase 都拉取（默认只拉第一个）",
    )
    parser.add_argument(
        "--include-free",
        action="store_true",
        help="--war 时同时包含 free 关（默认仅 main）",
    )
    parser.add_argument("--lang", default="en", choices=("en", "jp"))
    parser.add_argument("--raw", action="store_true", help="同时保存完整 nice phase JSON")
    parser.add_argument("--out", type=Path, default=OUT)
    args = parser.parse_args()
    if args.include_free and args.war is not None and args.qtype is None:
        # 主线+免费：先 main 再 free，下面改 search 逻辑
        args.qtype = None  # 由自定义展开

    setup_logger("INFO")
    log = get_logger("fetch_quest")
    client = AtlasClient(region=args.region)
    args.out.mkdir(parents=True, exist_ok=True)

    targets: list[tuple[int, int]] = []
    if args.quest:
        targets.append((args.quest, args.phase))
    else:
        if not args.search and args.war is None:
            parser.error("需要 --quest 或 --search 或 --war")
        # --all-phases：每个有敌人数据的 phase 都拉
        all_phases = bool(getattr(args, "all_phases", False))
        if args.war is not None and args.include_free and args.qtype is None:
            results = client.quests_in_war(args.war, quest_type=None, lang=args.lang)
            results = [q for q in results if q.get("type") in ("main", "free")]
            if args.limit > 0:
                results = results[: args.limit]
        else:
            qtype = args.qtype
            if qtype is None and args.war is not None:
                qtype = "main"
            results = client.search_quests(
                name=args.search,
                war_id=args.war,
                quest_type=qtype,
                lang=args.lang,
                limit=args.limit if args.limit > 0 else 9999,
            )
        log.info("搜索到 {} 个关卡", len(results))
        for q in results:
            qid = int(q["id"])
            phases = q.get("phasesWithEnemies") or q.get("phases") or [1]
            if isinstance(phases, list) and phases and isinstance(phases[0], dict):
                # nice war 里 phases 有时是对象列表
                phase_nums = [int(p.get("phase") or p.get("id") or 1) for p in phases]
            else:
                phase_nums = [int(p) for p in phases] if phases else [1]
            if not phase_nums:
                phase_nums = [1]
            use_phases = phase_nums if all_phases else [phase_nums[0]]
            for ph in use_phases:
                targets.append((qid, ph))
            log.info(
                "  {} phases={} type={} spot={} name={}",
                qid,
                use_phases,
                q.get("type"),
                q.get("spotName"),
                (q.get("name") or "")[:50],
            )

    ok = 0
    for qid, phase in targets:
        try:
            raw = client.quest_phase(qid, phase, lang=args.lang)
        except Exception as e:
            log.error("拉取失败 quest={} phase={}: {}", qid, phase, e)
            continue
        summary = extract_enemy_summary(raw)
        out_path = args.out / f"{qid}_p{phase}.json"
        save_json(out_path, summary)
        if args.raw:
            save_json(args.out / f"{qid}_p{phase}_raw.json", raw)
        # 打印摘要
        waves = summary.get("stages") or []
        n_enemies = sum(len(w.get("enemies") or []) for w in waves)
        log.info(
            "已写 {} | {} | waves={} enemies={} AP={}",
            out_path.name,
            summary.get("name"),
            len(waves),
            n_enemies,
            summary.get("consume"),
        )
        for wi, w in enumerate(waves):
            for e in w.get("enemies") or []:
                log.info(
                    "  W{} {} Lv{} HP={} ATK={} class={} charge={}",
                    wi + 1,
                    e.get("name"),
                    e.get("lv"),
                    e.get("hp"),
                    e.get("atk"),
                    e.get("className"),
                    e.get("chargeTurn"),
                )
        ok += 1

    # 写索引
    index = []
    for p in sorted(args.out.glob("*_p*.json")):
        if p.name.endswith("_raw.json"):
            continue
        try:
            import json

            d = json.loads(p.read_text(encoding="utf-8"))
            index.append(
                {
                    "file": p.name,
                    "quest_id": d.get("quest_id"),
                    "phase": d.get("phase"),
                    "name": d.get("name"),
                    "waves": len(d.get("stages") or []),
                }
            )
        except Exception:
            continue
    save_json(args.out / "index.json", {"count": len(index), "quests": index})
    log.info("完成 {} 个关卡，索引 {}", ok, args.out / "index.json")
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
