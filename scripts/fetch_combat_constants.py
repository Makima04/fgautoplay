#!/usr/bin/env python3
"""下载 / 刷新 Atlas 战斗常量与职阶·属性相性表。"""

from __future__ import annotations

import json
import sys
import urllib.request
from pathlib import Path

_ROOT = Path(__file__).resolve().parent.parent
OUT = _ROOT / "data" / "constants"
UA = "fgo_autoplay/1.0"


def fetch(url: str) -> bytes:
    req = urllib.request.Request(url, headers={"User-Agent": UA})
    with urllib.request.urlopen(req, timeout=120) as resp:
        return resp.read()


def main() -> int:
    OUT.mkdir(parents=True, exist_ok=True)
    region = "JP"
    files = {
        "NiceConstant.json": f"https://api.atlasacademy.io/export/{region}/NiceConstant.json",
        "NiceClassRelation.json": f"https://api.atlasacademy.io/export/{region}/NiceClassRelation.json",
        "NiceAttributeRelation.json": f"https://api.atlasacademy.io/export/{region}/NiceAttributeRelation.json",
    }
    for name, url in files.items():
        print(f"下载 {name} ...")
        data = fetch(url)
        path = OUT / name
        path.write_bytes(data)
        print(f"  -> {path} ({len(data)} bytes)")

    # 摘要
    c = json.loads((OUT / "NiceConstant.json").read_text(encoding="utf-8"))
    summary_keys = [
        "ATTACK_RATE",
        "ATTACK_RATE_RANDOM_MIN",
        "ATTACK_RATE_RANDOM_MAX",
        "CRITICAL_ATTACK_RATE",
        "CRITICAL_TD_POINT_RATE",
        "CRITICAL_RATE_PER_STAR",
        "OVER_KILL_NP_RATE",
        "OVER_KILL_STAR_RATE",
        "OVER_KILL_STAR_ADD",
        "EXTRA_ATTACK_RATE_GRAND",
        "EXTRA_ATTACK_RATE_SINGLE",
        "ENEMY_ATTACK_RATE_BUSTER",
        "ENEMY_ATTACK_RATE_ARTS",
        "ENEMY_ATTACK_RATE_QUICK",
    ]
    summary = {k: c.get(k) for k in summary_keys}
    summary["_note"] = "千分比：1000=1.0；ATTACK_RATE 230 → 伤害系数 0.23"
    (OUT / "combat_summary.json").write_text(
        json.dumps(summary, ensure_ascii=False, indent=2), encoding="utf-8"
    )
    print("摘要 ->", OUT / "combat_summary.json")
    for k, v in summary.items():
        if not k.startswith("_"):
            print(f"  {k}={v}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
