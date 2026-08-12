#!/usr/bin/env python3
"""从 data/servants 重建 data/skill_target_index.json。"""

from __future__ import annotations

import argparse
import json
import sys
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from core.battle.skill_target_index import (  # noqa: E402
    build_index_from_servants_dir,
    clear_skill_target_index_cache,
)


def main() -> int:
    p = argparse.ArgumentParser(description="Build skill UI-target index from servants")
    p.add_argument(
        "--servants",
        type=Path,
        default=ROOT / "data" / "servants",
        help="servants JSON directory",
    )
    p.add_argument(
        "--out",
        type=Path,
        default=ROOT / "data" / "skill_target_index.json",
        help="output index path",
    )
    args = p.parse_args()
    data = build_index_from_servants_dir(args.servants)
    data["built_at"] = datetime.now(timezone.utc).isoformat()
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    clear_skill_target_index_cache()
    by_c = data.get("by_collection") or {}
    skills = data.get("skills") or []
    need = [s for s in skills if s.get("ui_target") not in (None, "none")]
    print(f"wrote {args.out}")
    print(f"  servants={len(by_c)} skill_rows={len(skills)} need_ui_target={len(need)}")
    for s in need:
        print(
            f"  c{s.get('collectionNo')} S{s.get('skill_num')} "
            f"{s.get('ui_target'):5} {s.get('skill_name')}"
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
