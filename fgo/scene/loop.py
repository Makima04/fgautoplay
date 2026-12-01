"""SceneLoop: screenshot → classify → act. No Device handle."""

from __future__ import annotations

import logging
import time
from collections.abc import Callable
from dataclasses import dataclass

import numpy as np

from fgo.detect import Detect, Hit, Screen
from fgo.detect.probes import PROBES
from fgo.device.exceptions import DeviceError
from fgo.scene.actions import DIALOG_STUCK_AFTER, SafeActor, TapFn
from fgo.scene.battle import MAX_BATTLE_TURNS, BattleActor
from fgo.scene.policy import intended, stop_reason
from fgo.scene.walk import SwipeFn

logger = logging.getLogger("fgo.scene")

TICK_INTERVAL = 0.45
UNKNOWN_LIMIT = 20
DEVICE_ERROR_LIMIT = 3

ScreenshotFn = Callable[[], np.ndarray]
DumpFn = Callable[[np.ndarray, str], None]
RecoverFn = Callable[[], object]


@dataclass(frozen=True)
class Tick:
    n: int
    screen: Screen
    streak: int
    intend: str
    act: str
    tap: tuple[int, int] | None
    score: float | None
    elapsed_ms: float
    stop: str | None
    stuck: int


class SceneLoop:
    """Priority table. Default actor walks story and battles; dry-run never taps."""

    def __init__(
        self,
        screenshot: ScreenshotFn,
        region: str = "CN",
        interval: float = TICK_INTERVAL,
        unknown_limit: int = UNKNOWN_LIMIT,
        dump: DumpFn | None = None,
        honor_stop: bool = True,
        tap: TapFn | None = None,
        swipe: SwipeFn | None = None,
        actor: SafeActor | None = None,
        max_turns: int | None = MAX_BATTLE_TURNS,
        recover: RecoverFn | None = None,
        device_error_limit: int = DEVICE_ERROR_LIMIT,
    ) -> None:
        self.screenshot = screenshot
        self.region = region.upper()
        self.interval = interval
        self.unknown_limit = unknown_limit
        self.dump = dump
        self.honor_stop = honor_stop
        self.recover = recover
        self.device_error_limit = max(1, int(device_error_limit))
        if actor is not None:
            self.actor = actor
        elif tap is not None or swipe is not None:
            self.actor = BattleActor(tap, swipe, max_turns=max_turns)
        else:
            self.actor = SafeActor(None)
        self.n = 0
        self.last: Screen | None = None
        self.streak = 0
        self.unknown_streak = 0
        self.stuck = 0
        self.device_errors = 0
        self._detect: Detect | None = None
        self._last_image: np.ndarray | None = None

    def tick(self) -> Tick:
        t0 = time.monotonic()
        try:
            image = self.screenshot()
        except DeviceError as exc:
            return self._handle_device_error(exc, t0)
        self.device_errors = 0
        self._last_image = image
        detect = self._bind(image)
        screen, hits = detect.inspect()
        self.n += 1
        if screen is self.last:
            self.streak += 1
        else:
            self.streak = 1
            self.last = screen
        if screen is Screen.UNKNOWN:
            self.unknown_streak += 1
        else:
            self.unknown_streak = 0
        if screen is Screen.DIALOG and self.streak == DIALOG_STUCK_AFTER:
            self.stuck += 1
        winner = _winner(screen, hits)
        reason = None
        if self.honor_stop:
            reason = stop_reason(screen, self.unknown_streak, self.unknown_limit)
        act_name = intended(screen)
        tap_pos = None
        if reason is None:
            try:
                act = self.actor.apply(screen, detect, self.streak)
            except DeviceError as exc:
                return self._handle_device_error(exc, t0, already_counted=True)
            act_name = act.name
            tap_pos = act.pos
            if self.honor_stop and act.stop:
                reason = act.stop
        elapsed_ms = (time.monotonic() - t0) * 1000
        result = Tick(
            n=self.n,
            screen=screen,
            streak=self.streak,
            intend=intended(screen),
            act=act_name,
            tap=tap_pos,
            score=None if winner is None else round(winner.score, 4),
            elapsed_ms=elapsed_ms,
            stop=reason,
            stuck=self.stuck,
        )
        logger.info(
            "tick=%s screen=%s streak=%s act=%s tap=%s score=%s stuck=%s %.0fms%s",
            result.n,
            result.screen.value,
            result.streak,
            result.act,
            result.tap,
            result.score,
            result.stuck,
            result.elapsed_ms,
            f" stop={reason}" if reason else "",
        )
        if reason and self.dump is not None and self._last_image is not None:
            self.dump(self._last_image, reason)
        return result

    def _handle_device_error(
        self,
        exc: DeviceError,
        t0: float,
        *,
        already_counted: bool = False,
    ) -> Tick:
        if not already_counted:
            self.n += 1
        self.device_errors += 1
        logger.warning(
            "device error (%s/%s): %s",
            self.device_errors,
            self.device_error_limit,
            exc,
        )
        reason: str | None = None
        act_name = "device_recover"
        if self.device_errors >= self.device_error_limit:
            act_name = "device_error"
            if self.honor_stop:
                reason = "device_error"
        elif self.recover is not None:
            try:
                self.recover()
            except Exception as rec_exc:  # noqa: BLE001
                logger.warning("device recover failed: %s", rec_exc)
        elapsed_ms = (time.monotonic() - t0) * 1000
        return Tick(
            n=self.n,
            screen=Screen.UNKNOWN,
            streak=self.streak,
            intend="wait",
            act=act_name,
            tap=None,
            score=None,
            elapsed_ms=elapsed_ms,
            stop=reason,
            stuck=self.stuck,
        )

    def run(self, ticks: int | None = None, seconds: float | None = None) -> Tick:
        """Loop until stop / tick cap / time cap. Returns the last Tick."""
        deadline = None if seconds is None else time.monotonic() + seconds
        last: Tick | None = None
        try:
            while True:
                last = self.tick()
                if last.stop:
                    return last
                if ticks is not None and self.n >= ticks:
                    return last
                if deadline is not None and time.monotonic() >= deadline:
                    return last
                remain = self.interval - last.elapsed_ms / 1000
                if remain > 0:
                    time.sleep(remain)
        except KeyboardInterrupt:
            logger.info("interrupted tick=%s", self.n)
            if last is None:
                raise
            return last

    def _bind(self, image: np.ndarray) -> Detect:
        if self._detect is None:
            self._detect = Detect(image, region=self.region)
        else:
            self._detect.inject(image)
        return self._detect


def _winner(screen: Screen, hits: dict[str, Hit]) -> Hit | None:
    for probe in PROBES:
        if probe.screen is screen:
            hit = hits.get(probe.name)
            if hit is not None and hit.found:
                return hit
    return None
