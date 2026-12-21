"""Offline Atlas parser differential audit. No network, game process or Rust writes."""
from collections import Counter, defaultdict
from contextlib import ExitStack, redirect_stdout
from hashlib import sha256
from io import StringIO
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

import gen_servant_db as sv
import gen_ce_db as ce
import gen_mystic_code_db as mc

ROOT = sv.ROOT
OUTPUT = ROOT / "artifacts/battle_audit"


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def probe(functions, parse, isolated=None):
    """Measure context sensitivity. A changed result does not prove correct execution."""
    isolated = isolated or parse
    full, empty = parse(functions), isolated([])
    for i, fn in enumerate(functions):
        removed = parse(functions[:i] + functions[i + 1:])
        alone = isolated([fn])
        if removed != full:
            status = "visible"
        elif alone != empty:
            status = "masked"
        else:
            status = "silent"
        yield status, [k for k in full if full[k] != removed.get(k)]


def capture(rows, kind, parser):
    def run(obj, *args):
        result = parser(obj, *args)
        groups = obj.get("classPassive", []) if kind == "passive" else [obj]
        for j, group in enumerate(groups):
            funcs = group.get("functions") or []

            def parse(subset):
                modified = dict(group, functions=subset)
                if kind == "passive":
                    modified = dict(obj, classPassive=groups[:j] + [modified] + groups[j+1:])
                return parser(modified, *args)

            def isolated(subset):
                if kind != "passive":
                    return parse(subset)
                return parser(dict(obj, classPassive=[dict(group, functions=subset)]), *args)

            for i, (status, fields) in enumerate(probe(funcs, parse, isolated)):
                fn = funcs[i]
                buffs = [b.get("type", "?") for b in fn.get("buffs", [])]
                vals = fn.get("svals") or [{}]
                rows.append(dict(
                    kind=kind, source_id=group.get("id"), name=group.get("name", ""),
                    servant=args[0] if kind == "skill" else obj.get("collectionNo"),
                    index=i, func_id=fn.get("funcId"), type=fn.get("funcType"),
                    buffs=buffs, target=fn.get("funcTargetType"), team=fn.get("funcTargetTeam"),
                    filtered=bool(fn.get("functvals")),
                    limited=any(v.get("Count", -1) > 0 for v in vals),
                    chance=any(0 < v.get("Rate", 1000) < 1000 for v in vals),
                    status=status, changed=fields,
                ))
        return result
    return run


def generators():
    rows, matches = [], {}
    # Run the real selectors including strengthened variants and dual forms.
    with TemporaryDirectory() as tmp, ExitStack() as stack:
        stack.enter_context(redirect_stdout(StringIO()))
        for module, name, kind in [
            (sv, "parse_skill", "skill"), (sv, "parse_single_np", "np"),
            (sv, "parse_class_passive", "passive"), (ce, "parse_ce_skill", "ce"),
            (mc, "parse_skill", "master")
        ]:
            stack.enter_context(patch.object(module, name, capture(rows, kind, getattr(module, name))))
        for module, fetch in [(sv, "fetch_servants"), (mc, "fetch_mystic_codes")]:
            path = module.CACHE_PATH
            stack.enter_context(patch.object(module, fetch, lambda p=path: json.loads(p.read_bytes())))
        for module, dest, generate in [(sv, "OUT_RS", sv.main), (ce, "OUT", ce.main),
                                        (mc, "OUT_RS", mc.generate)]:
            current = getattr(module, dest)
            copy = Path(tmp) / current.name
            with patch.object(module, dest, copy):
                generate()
            matches[current.name] = digest(copy) == digest(current)
    return rows, matches


def audit_quests(records):
    groups = defaultdict(list)
    for q in records:
        groups[q["quest_id"]].append(q)
    counts = Counter(ids=len(groups))
    for qs in groups.values():
        waves = []
        for q in qs:
            waves.extend(q.get("waves") or [])
            for phase in (q.get("phase_waves") or {}).values():
                waves.extend(phase)
        enemies = [e for w in waves for e in w.get("enemies", [])]
        counts["waves_known"] += bool(waves)
        counts["enemy_known"] += bool(enemies)
        counts["field"] += any(bool(w.get("stage_effects")) for w in waves)
        counts["multi_bar"] += any(len(e.get("bar_hps", [])) > 1 for e in enemies)
        counts["break_trigger"] += any(any(e.get("break_triggers") or []) for e in enemies)
        counts["atk"] += any((e.get("atk") or 0) > 0 for e in enemies)
        counts["np_pre_clear"] += any(bool(e.get("np_pre_buff_clear")) for e in enemies)
    return dict(counts, records=len(records), regions=Counter(q.get("region") or "unknown" for q in records))


def summarize(rows):
    stats = {}
    for kind in sorted({r["kind"] for r in rows}):
        group = [r for r in rows if r["kind"] == kind]
        selected = [r for r in group if r["team"] != "enemy"]
        types = defaultdict(Counter)
        for r in selected:
            label = r["type"] + (":" + "+".join(r["buffs"]) if r["buffs"] else "")
            types[label][r["status"]] += 1
        linked = [r for r in selected if any("Function" in b for b in r["buffs"])]
        stats[kind] = dict(
            total=len(selected), enemy_only=len(group) - len(selected),
            statuses=Counter(r["status"] for r in selected),
            trigger_candidates=Counter(r["status"] for r in linked),
            flags={k: sum(r[k] for r in selected) for k in ("chance", "filtered", "limited")},
            target_only=sum(r["changed"] == ["target"] for r in selected),
            types=types,
        )
    return stats


def main():
    inputs = [sv.CACHE_PATH, ce.SRC, mc.CACHE_PATH, sv.ROOT / "tools/.cache/nice_war_cn.json"]
    quests = {}
    for area in ("main", "grand", "daily"):
        files = sorted((ROOT / "data/quests" / area).glob("*.json"))
        if not files:
            raise FileNotFoundError(f"Missing quest directory: {area}")
        inputs.extend(files)
        records = [q for p in files for q in json.loads(p.read_bytes()).get("quests", [])]
        quests[area] = audit_quests(records)
    inputs.extend([Path(m.__file__).resolve() for m in (sv, ce, mc)])
    rows, matches = generators()
    report = dict(quests=quests, parsers=summarize(rows), regenerated_identical=matches,
                  inputs={str(p.relative_to(ROOT)): digest(p) for p in inputs},
                  raw_entries={p.stem: len(json.loads(p.read_bytes())) for p in inputs[:4]})
    OUTPUT.mkdir(parents=True, exist_ok=True)
    for file, data in [("summary", report), ("functions", rows)]:
        (OUTPUT / (file + ".json")).write_text(
            json.dumps(data, ensure_ascii=False, sort_keys=True, indent=2) + "\n", encoding="utf-8")
    print(OUTPUT, len(rows), matches)
    drift = [name for name, same in matches.items() if not same]
    if drift:
        raise SystemExit("Generated database drift: " + ", ".join(drift))


if __name__ == "__main__":
    main()
