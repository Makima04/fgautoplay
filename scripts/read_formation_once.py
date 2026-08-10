#!/usr/bin/env python3
"""实机/截图：识别编队从者（SIFT）+ 卡面 ATK/HP/等级。

不读技能（自机→详情；助战→选助战列表）。完整队伍请用 read_party_details_once。

用法::

    .venv/bin/python scripts/read_formation_once.py

    .venv/bin/python scripts/read_formation_once.py --image assets/debug/formation_now.png

    .venv/bin/python scripts/read_formation_once.py --out-team config/teams/formation_live.yaml \\
        --quest 1000511 --phase 1
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

import cv2
import yaml

_ROOT = Path(__file__).resolve().parent.parent
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))


def main(argv: list[str] | None = None) -> int:
    p = argparse.ArgumentParser(description="编队识别一次（身份+卡面数值，不含技能）")
    p.add_argument("--image", type=str, default=None, help="静态截图路径（跳过 ADB）")
    p.add_argument(
        "--frames",
        type=int,
        default=0,
        help="已废弃：不再编队多帧采技能",
    )
    p.add_argument("--interval", type=float, default=0.35, help="已废弃")
    p.add_argument(
        "--out-team",
        type=str,
        default=None,
        help="写出 team YAML 路径",
    )
    p.add_argument("--quest", type=int, default=None, help="写入 quest_id")
    p.add_argument("--phase", type=int, default=1)
    p.add_argument(
        "--save-debug",
        type=str,
        default="assets/debug/formation_read",
        help="调试裁切输出目录",
    )
    p.add_argument(
        "--atk-hp",
        type=str,
        default=None,
        help="可选覆盖 ATK/HP，格式 slot:atk:hp 逗号分隔，如 0:13861:17250,2:19687:16904",
    )
    args = p.parse_args(argv)

    from core.party.formation_reader import FormationReader
    from core.utils.logger import get_logger

    log = get_logger("read_formation")
    reader = FormationReader()

    existing: dict[int, dict] = {}
    if args.atk_hp:
        for part in args.atk_hp.split(","):
            part = part.strip()
            if not part:
                continue
            a, b, c = part.split(":")
            existing[int(a)] = {"atk": int(b), "hp": int(c)}

    screenshot_fn = None
    image = None
    device = None

    if args.image:
        image = cv2.imread(args.image)
        if image is None:
            log.error("无法读取图像 {}", args.image)
            return 2
        log.info("静态图 {}", args.image)
        result = reader.read_party(
            image, existing_stats=existing or None
        )
    else:
        from core.device.controller import DeviceController
        from core.utils.config import load_settings

        settings = load_settings()
        device = DeviceController.from_settings(settings)
        device.connect()

        def _shot() -> object:
            return device.screenshot()

        screenshot_fn = _shot
        log.info("实机编队读取（身份+卡面 ATK/HP/等级）")
        result = reader.read_party(
            None,
            screenshot_fn=screenshot_fn,
            skill_frames=args.frames,
            skill_interval_sec=args.interval,
            existing_stats=existing or None,
        )

    print("=== Formation Read ===")
    print(f"success={result.success} frames={result.frames_used} reason={result.reason}")
    for sl in result.slots:
        print(
            f"  slot{sl.index + 1}: #{sl.collection_no} {sl.name} "
            f"class={sl.class_name} conf={sl.confidence:.3f} "
            f"skills={sl.skill_levels} lv={sl.level} "
            f"support={sl.is_support} atk={sl.atk} hp={sl.hp}"
        )
        if sl.top_candidates:
            tops = ", ".join(
                f"#{c}:{n[:10]}:{s:.0f}" for c, n, s in sl.top_candidates[:3]
            )
            print(f"         candidates: {tops}")

    # debug crops
    if args.save_debug and (image is not None or screenshot_fn is not None):
        dbg = _ROOT / args.save_debug
        dbg.mkdir(parents=True, exist_ok=True)
        vis = image if image is not None else screenshot_fn()  # type: ignore[misc]
        if vis is not None:
            for i in range(6):
                card = reader._crop_card(vis, i)
                face = reader._crop_face(card)
                skill = reader._crop_skill_band(card)
                cv2.imwrite(str(dbg / f"slot{i+1}_card.png"), card)
                cv2.imwrite(str(dbg / f"slot{i+1}_face.png"), face)
                cv2.imwrite(str(dbg / f"slot{i+1}_skill.png"), skill)
            # annotate
            ann = vis.copy()
            for sl in result.slots:
                x, y, w, h = reader._card_rect(sl.index)
                color = (0, 255, 0) if sl.collection_no else (0, 0, 255)
                cv2.rectangle(ann, (x, y), (x + w, y + h), color, 2)
                label = f"#{sl.collection_no or '?'} {sl.skill_levels}"
                cv2.putText(
                    ann,
                    label,
                    (x, max(20, y - 6)),
                    cv2.FONT_HERSHEY_SIMPLEX,
                    0.45,
                    color,
                    1,
                    cv2.LINE_AA,
                )
            cv2.imwrite(str(dbg / "annotated.png"), ann)
            log.info("debug -> {}", dbg)

    if args.out_team:
        data = result.to_team_yaml_dict(
            quest_id=args.quest, phase=args.phase, mystic_code=20
        )
        out_path = _ROOT / args.out_team
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(
            yaml.safe_dump(data, allow_unicode=True, sort_keys=False),
            encoding="utf-8",
        )
        log.info("team YAML -> {}", out_path)
        print(f"wrote {out_path}")

    if device is not None:
        try:
            device.disconnect()
        except Exception:
            pass

    return 0 if result.success else 1


if __name__ == "__main__":
    raise SystemExit(main())
