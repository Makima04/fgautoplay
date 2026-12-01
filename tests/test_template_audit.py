"""Lock the template-validity declaration in fgo/detect/probes.py to measurement.

`UNVALIDATED` is intent; this module is the measurement. A probe counts as
validated only when at least one real-device frame in artifacts/raw/ scores
below its own threshold.
"""

from __future__ import annotations

import unittest
from pathlib import Path

import cv2

from fgo.detect import Detect
from fgo.detect.probes import PROBES, UNVALIDATED
from fgo.detect.screens import SCREEN_PRIORITY, UNIMPLEMENTED, Screen

RAW_DIR = Path(__file__).resolve().parents[1] / "artifacts" / "raw"


def _measure() -> tuple[dict[str, float], dict[str, Screen]]:
    """Best score per probe on frames it is *supposed* to fire on, plus winners.

    A probe's best score over the whole corpus is meaningless: `confirm_close`
    scores 0.0178 on 12_apple.png, which is a false positive, not evidence.
    Only frames whose winning screen is the probe's own screen count.
    """
    scores: dict[str, dict[str, float]] = {}
    screens: dict[str, Screen] = {}
    for path in sorted(RAW_DIR.glob("*.png")):
        image = cv2.imread(str(path), cv2.IMREAD_COLOR)
        if image is None:
            continue
        detect = Detect(image=image)
        screen, hits = detect.inspect(full=True)
        screens[path.stem] = screen
        for name, hit in hits.items():
            if hit.missing:
                continue
            scores.setdefault(name, {})[path.stem] = float(hit.score)
    best: dict[str, float] = {}
    for probe in PROBES:
        per_frame = scores.get(probe.name)
        if not per_frame or probe.screen is None:
            continue  # locators are not screen guards; see tests/test_nodefinder.py
        positive = [s for f, s in per_frame.items() if screens.get(f) is probe.screen]
        if positive:
            best[probe.name] = min(positive)
    return best, screens


@unittest.skipUnless(RAW_DIR.is_dir(), "artifacts/raw not present")
class TemplateAuditTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.best, cls.screens = _measure()

    def test_declaration_matches_measurement(self) -> None:
        """Every probe is unvalidated exactly when it never beat its threshold."""
        measured = {
            probe.name
            for probe in PROBES
            if probe.screen is not None and self.best.get(probe.name, 1.0) >= probe.threshold
        }
        declared = set(UNVALIDATED)
        self.assertEqual(
            declared,
            measured,
            "update UNVALIDATED in fgo/detect/probes.py: "
            f"declared-but-validated={sorted(declared - measured)} "
            f"measured-but-undeclared={sorted(measured - declared)}",
        )

    def test_unvalidated_probes_have_reasons(self) -> None:
        for name, reason in UNVALIDATED.items():
            self.assertTrue(reason.strip(), name)

    def test_no_screen_is_decided_by_an_unvalidated_probe_alone(self) -> None:
        """A classified frame must have at least one validated probe firing."""
        for frame, screen in self.screens.items():
            if screen is Screen.UNKNOWN:
                continue
            self.assertIn(screen, SCREEN_PRIORITY, frame)
            firing = [
                probe.name
                for probe in PROBES
                if probe.screen is screen and self.best.get(probe.name, 1.0) < probe.threshold
            ]
            validated = [name for name in firing if name not in UNVALIDATED]
            self.assertTrue(
                validated,
                f"{frame} classified {screen.value} but only {firing} fired, "
                "all of them unvalidated",
            )

    def test_unimplemented_screens_have_no_validated_probe(self) -> None:
        """MOVIE / BATTLE_ANIM / FRIEND_REQUEST / NETWORK cannot be detected."""
        for screen in UNIMPLEMENTED:
            guards = [p.name for p in PROBES if p.screen is screen]
            for name in guards:
                self.assertNotIn(
                    name,
                    self.best,
                    f"{screen.value} is declared unimplemented but {name} is validated",
                )

    def test_unknown_frames_are_known(self) -> None:
        """The only frame the CN pack cannot classify is 06b_dialog (dialog variant)."""
        unknown = {f for f, s in self.screens.items() if s is Screen.UNKNOWN}
        self.assertLessEqual(unknown, {"06b_dialog"}, f"unexpected UNKNOWN: {unknown}")


if __name__ == "__main__":
    unittest.main()
