#!/usr/bin/env python3
"""编队确认：身份 + 卡面 ATK/HP/等级 + 自机长按详情技能。

技能来源：
  - 自机：长按详情页
  - 助战：选助战时列表行内采样（config/teams/last_support_pick.yaml）

用法::

    # 编队确认页，读全部 6 人
    .venv/bin/python scripts/read_party_details_once.py

    # 只读 1 号位（调试）
    .venv/bin/python scripts/read_party_details_once.py --slots 0

    # 强制对助战位也长按详情（默认用助战选择缓存）
    .venv/bin/python scripts/read_party_details_once.py --press-support

    # 写出队伍 YAML
    .venv/bin/python scripts/read_party_details_once.py --out-team config/teams/party_detail_live.yaml \\
        --quest 1000511 --phase 1
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

import yaml

_ROOT = Path(__file__).resolve().parent.parent
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))


def _load_support_skill_cache(path: Path) -> dict[int, list[int]]:
    """last_support_pick.yaml → {collection_no: [s1,s2,s3]}。"""
    if not path.is_file():
        return {}
    try:
        data = yaml.safe_load(path.read_text(encoding="utf-8")) or {}
    except Exception:  # noqa: BLE001
        return {}
    skills = data.get("skills")
    col = data.get("collection")
    if col is None or not skills:
        return {}
    try:
        col_i = int(col)
        sk = [int(x) for x in skills][:3]
        while len(sk) < 3:
            sk.append(0)
        return {col_i: sk}
    except (TypeError, ValueError):
        return {}


def main(argv: list[str] | None = None) -> int:
    p = argparse.ArgumentParser(description="长按详情读技能（须停在队伍确认界面）")
    p.add_argument(
        "--slots",
        type=str,
        default="0,1,2,3,4,5",
        help="槽位索引 0-5，逗号分隔",
    )
    p.add_argument("--no-identify", action="store_true", help="跳过 SIFT 身份识别")
    p.add_argument("--press-ms", type=int, default=1100)
    p.add_argument("--out-team", type=str, default=None)
    p.add_argument("--quest", type=int, default=None)
    p.add_argument("--phase", type=int, default=1)
    p.add_argument(
        "--debug",
        type=str,
        default="assets/debug/party_details",
    )
    # 默认跳过助战位长按；技能来自选助战缓存
    p.add_argument(
        "--skip-support",
        action=argparse.BooleanOptionalAction,
        default=True,
        help="助战位不长按详情，用 last_support_pick 技能缓存（默认 True）",
    )
    p.add_argument(
        "--press-support",
        action="store_true",
        help="强制对助战位也长按详情（覆盖 --skip-support）",
    )
    p.add_argument(
        "--support-cache",
        type=str,
        default="config/teams/last_support_pick.yaml",
        help="助战技能缓存路径（select_support_once 写出）",
    )
    args = p.parse_args(argv)

    from core.device.controller import DeviceController
    from core.party.detail_flow import PartyDetailFlow
    from core.party.formation_reader import (
        classify_party_ui_screen,
        is_formation_confirm_screen,
    )
    from core.utils.config import load_settings
    from core.utils.logger import get_logger

    log = get_logger("read_party_details")
    slots = [int(x.strip()) for x in args.slots.split(",") if x.strip() != ""]

    settings = load_settings()
    device = DeviceController.from_settings(settings)
    device.connect()

    skip_support = bool(args.skip_support) and not bool(args.press_support)
    support_by_col = _load_support_skill_cache(_ROOT / args.support_cache)
    if support_by_col:
        log.info("助战技能缓存: {}", support_by_col)
    elif skip_support:
        log.warning(
            "无助战技能缓存 {} — 助战位技能将为空；请先跑 select_support_once",
            args.support_cache,
        )

    flow = PartyDetailFlow(
        device,
        long_press_ms=args.press_ms,
        debug_dir=_ROOT / args.debug,
    )

    try:
        img0 = device.screenshot()
        kind = classify_party_ui_screen(img0)
        print(f"detected_screen={kind}")
        if not is_formation_confirm_screen(img0):
            print("请停在队伍确认界面")
            log.error("当前界面 kind={}，需要 formation 队伍确认页", kind)
            return 2

        members = flow.read_formation_party(
            slots=slots,
            identify=not args.no_identify,
            skip_support_longpress=skip_support,
            support_skills_by_collection=support_by_col or None,
        )
    finally:
        try:
            device.disconnect()
        except Exception:
            pass

    print("=== Party Detail Read ===")
    for m in members:
        print(
            f"  slot{m.slot+1}: #{m.collection_no} {m.name} "
            f"skills={m.skill_levels} atk={m.atk} hp={m.hp} "
            f"lv={m.level} ok={m.detail_ok} ({m.reason})"
        )

    if args.out_team:
        # 仅导出实机读数：ATK/HP/等级来自编队卡面；技能来自详情/助战缓存。
        data = flow.to_team_dict(
            members,
            quest_id=args.quest,
            phase=args.phase,
            fallback_skills=None,
            fallback_stats=None,
        )
        out = _ROOT / args.out_team
        out.parent.mkdir(parents=True, exist_ok=True)
        header = (
            "# 身份: FormationReader SIFT\n"
            "# ATK/HP/等级: 编队卡面（含礼装）\n"
            "# 技能: 自机=详情 DetailReader；助战=选助战列表缓存\n"
        )
        out.write_text(
            header + yaml.safe_dump(data, allow_unicode=True, sort_keys=False),
            encoding="utf-8",
        )
        log.info("wrote {}", out)
        print(f"wrote {out}")

    if any(m.reason.startswith("wrong_screen") for m in members):
        return 2
    ok_n = sum(1 for m in members if m.detail_ok)
    return 0 if ok_n > 0 else 1


if __name__ == "__main__":
    raise SystemExit(main())
