"""Run from the repository root with python3 -m unittest discover -s tools -p test_audit_battle.py."""
import unittest

from gen_servant_db import empty_support_reason
from audit_battle import audit_quests, capture, probe, summarize


class AuditTest(unittest.TestCase):
    def test_empty_support_reasons(self):
        self.assertEqual(empty_support_reason([]), "MissingData")
        self.assertEqual(empty_support_reason([{"funcTargetTeam": "enemy"}]), "MissingData")
        self.assertEqual(empty_support_reason([{"funcType": "none"}]), "NoEffect")
        self.assertEqual(empty_support_reason([{"funcType": "gainHp"}]), "Unsupported")
        self.assertEqual(empty_support_reason([{}]), "Unsupported")

    def test_redundant_and_ignored_effects_differ(self):
        def parse(fs):
            return {"charge": max(fs, default=0)}
        self.assertEqual(list(probe([20, 20, 0], parse)),
                         [("masked", []), ("masked", []), ("silent", [])])

    def test_context_only_effect(self):
        def parse(fs):
            return {"active": "trigger" in fs and "payload" in fs}
        self.assertEqual(list(probe(["trigger", "payload"], parse)),
                         [("visible", ["active"]), ("visible", ["active"])])

    def test_enemy_copy_not_counted_as_player_gap(self):
        rows = []
        fn = {"funcType": "test", "funcTargetTeam": "enemy"}
        source = {"functions": [fn, dict(fn, funcTargetTeam="playerAndEnemy")]}
        capture(rows, "master", lambda obj: {"n": 0})(source)
        stat = summarize(rows)["master"]
        self.assertEqual(stat["total"], 1)
        self.assertEqual(stat["enemy_only"], 1)
        self.assertEqual(stat["statuses"], {"silent": 1})

    def test_passive_probe_preserves_sibling_skills(self):
        rows = []
        group = {"functions": [{"funcType": "buff"}]}
        source = {"classPassive": [group, group]}
        result = capture(rows, "passive", lambda s: {
            "has_buff": any(g["functions"] for g in s["classPassive"])
        })(source)
        self.assertTrue(result["has_buff"])
        self.assertEqual([r["status"] for r in rows], ["masked", "masked"])

    def test_phase_and_default_wave_count_once(self):
        wave = {"enemies": [{"bar_hps": [100, 200], "break_triggers": [[]]}]}
        data = audit_quests([{"quest_id": 7, "waves": [wave]},
                             {"quest_id": 7, "phase_waves": {"1": [wave]}}])
        self.assertEqual(data["ids"], 1)
        self.assertEqual(data["multi_bar"], 1)
        self.assertEqual(data["break_trigger"], 0)
