"""Generate one-wave Grand Duel fields from Atlas Academy CN. Cache raw responses for review."""
import argparse
import json
from pathlib import Path
import subprocess
import time

ROOT = Path(__file__).resolve().parents[1]
CLASSES = "Shielder Saber Archer Lancer Rider Caster Assassin Berserker Ruler Avenger AlterEgo MoonCancer Foreigner Pretender Beast UnBeastOlgaMarie".split()


def fetch(cache, path):
    dest = cache / path.replace("/", "_")
    if not dest.exists():
        time.sleep(0.6)
        data = subprocess.check_output(["curl", "-fsSL", "--retry", "3", "--max-time", "25",
                                        "https://api.atlasacademy.io/nice/CN/" + path])
        json.loads(data)
        dest.write_bytes(data)
    return json.loads(dest.read_bytes())


def extract(ai):
    act = ai["aiAct"]
    if (ai["timingDescription"] not in ("waveStart", "turnStart") or ai["cond"] != "none"
            or ai["condNegative"] or ai["probability"] != 100 or ai["vals"]
            or act["type"] != "skillId" or act.get("skillLv") != 1):
        return
    for fn in act["skill"]["functions"]:
        if (fn["funcType"] not in ("addState", "addStateShort") or fn["funcTargetType"] != "ptFull"
                or fn["funcquestTvals"] or fn["overWriteTvalsList"] or len(fn["buffs"]) != 1):
            continue
        buff, val = fn["buffs"][0], fn["svals"][0]
        if (buff["type"] != "upDamageSpecial" or buff["ckSelfIndv"] or buff["ckOpIndv"]
                or buff["tvals"] or val["Rate"] < 1000 or val["Turn"] != -1 or val["Count"] != -1):
            continue
        # Only accept turnStart field buffs that are unremovable passive field-group buffs
        # (matches CN Caster Grand Duel 94151200; prevents stacking transient per-turn buffs).
        if (ai["timingDescription"] == "turnStart"
                and (not buff.get("buffGroup") or val.get("UnSubState") != 1
                     or val.get("SetPassiveFrame") != 1)):
            continue
        tags = [t["name"] for t in fn["functvals"]]
        if not tags or any(tag not in {"class" + c for c in CLASSES} for tag in tags):
            continue
        ids = sorted({CLASSES.index(tag[5:]) for tag in tags})
        bonus = {"class_id": ids[0], "per_mille": val["Value"]}
        if len(ids) > 1:
            bonus["additional_classes"] = sum(1 << i for i in ids[1:])
        yield dict(skill_id=act["skillId"], name=act["skill"]["name"], bonus=bonus)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cache", type=Path, default=ROOT / "artifacts/atlas_cn")
    cache = parser.parse_args().cache
    cache.mkdir(parents=True, exist_ok=True)
    quests, fields = {}, {}
    for path in sorted((ROOT / "data/quests/grand").glob("[0-9]*.json")):
        group = json.loads(path.read_bytes())["quests"]
        quests.update((q["quest_id"], q["name"]) for q in group if q.get("total_waves") == 1)
        seed = next((q for q in group if "Ⅶ" in q["name"]), None)
        if seed:
            for stage in fetch(cache, f"quest/{seed['quest_id']}/1")["stages"]:
                for entry in stage.get("fieldAis", []):
                    fid = entry["id"]
                    fields[fid] = fetch(cache, f"ai/field/{fid}")
    rows, skipped = [], []
    for fid, field in sorted(fields.items()):
        effects = [effect for ai in field["mainAis"] for effect in extract(ai)]
        if len(effects) != 1:
            skipped.append(fid)
            continue
        ids = {str(r["questId"]): quests[r["questId"]] for r in field["relatedQuests"]
               if r["phase"] == r["stage"] == 1 and r["questId"] in quests}
        if ids:
            rows.append(dict(field_ai=fid, quests=ids, **effects[0]))
    if not rows:
        raise ValueError("no supported CN effects")
    dest = ROOT / "data/atlas/fields_cn.json"
    dest.write_text(json.dumps(dict(fields=rows, unsupported=skipped), ensure_ascii=False, indent=2) + "\n")
    print(len(rows), "fields", sum(len(row["quests"]) for row in rows), "quests; skipped", skipped)


if __name__ == "__main__":
    main()
