"""状态机核心 / Core state machine.

显式状态 + 转移表软校验；``tick`` 单步，``run`` 按 tick_interval 循环。
Explicit states + soft transition validation; tick for one step, run for loop.
"""

from __future__ import annotations

import time
from typing import Iterable

from core.utils.logger import get_logger

from .context import StateContext
from .handlers import build_default_handlers
from .states import State, StateHandler
from .transitions import validate_transition

logger = get_logger("state_machine.machine")


class StateMachine:
    """有限状态机：注册 handler，执行 enter/update/exit 生命周期。

    Finite state machine with registered handlers and lifecycle hooks.
    """

    def __init__(
        self,
        ctx: StateContext,
        handlers: dict[State, StateHandler] | None = None,
        *,
        initial_state: State = State.INIT,
        enforce_transitions: bool = False,
    ) -> None:
        """初始化状态机。

        Args:
            ctx: 共享上下文 / Shared context.
            handlers: 状态 → 处理器；默认 :func:`build_default_handlers`。
                State → handler map; defaults to build_default_handlers().
            initial_state: 初始状态（默认 INIT）/ Starting state.
            enforce_transitions: 为 True 时拒绝非法转移；默认仅告警仍允许。
                If True, reject disallowed transitions; default warns only.
        """
        self._ctx = ctx
        self._handlers: dict[State, StateHandler] = (
            dict(handlers) if handlers is not None else build_default_handlers()
        )
        self._enforce_transitions = enforce_transitions
        self._current: State = initial_state
        self._started = False

    # ------------------------------------------------------------------
    # 注册与状态切换 / Registration & state change
    # ------------------------------------------------------------------

    def register(self, handler: StateHandler) -> None:
        """注册或覆盖一个状态处理器 / Register or replace a state handler."""
        if not isinstance(handler, StateHandler):
            raise TypeError(
                f"handler 必须是 StateHandler 子类 / must be StateHandler, "
                f"got {type(handler)!r}"
            )
        self._handlers[handler.name] = handler
        logger.debug("注册 handler: {} / register {}", handler.name.value, handler)

    @property
    def current_state(self) -> State:
        """当前状态 / Current state."""
        return self._current

    @property
    def ctx(self) -> StateContext:
        """共享上下文 / Shared context."""
        return self._ctx

    def set_state(self, state: State) -> None:
        """切换状态，调用 on_exit / on_enter。

        Transition to ``state``, invoking on_exit then on_enter.
        """
        if state is self._current and self._started:
            return

        if self._started and not validate_transition(self._current, state):
            msg = (
                f"非预期转移 / unexpected transition: "
                f"{self._current.value} → {state.value}"
            )
            if self._enforce_transitions:
                logger.error("{} (enforce=True, 拒绝)", msg)
                return
            logger.warning(msg)

        old = self._current
        if self._started:
            old_handler = self._handlers.get(old)
            if old_handler is not None:
                try:
                    old_handler.on_exit(self._ctx)
                except Exception as exc:
                    logger.error(
                        "on_exit({}) 异常 / exception: {}",
                        old.value,
                        exc,
                    )

        self._current = state
        handler = self._handlers.get(state)
        if handler is None:
            logger.error(
                "状态 {} 无 handler / no handler for state",
                state.value,
            )
            return

        try:
            handler.on_enter(self._ctx)
        except Exception as exc:
            logger.error(
                "on_enter({}) 异常 / exception: {}",
                state.value,
                exc,
            )
        self._started = True
        logger.info(
            "状态切换 / state: {} → {}",
            old.value,
            state.value,
        )

    def _ensure_started(self) -> None:
        """首次 tick 时触发当前状态的 on_enter。

        Fire on_enter for the initial state on first use.
        """
        if self._started:
            return
        handler = self._handlers.get(self._current)
        if handler is not None:
            try:
                handler.on_enter(self._ctx)
            except Exception as exc:
                logger.error(
                    "初始 on_enter({}) 异常 / exception: {}",
                    self._current.value,
                    exc,
                )
        self._started = True
        logger.info("状态机启动于 / started at: {}", self._current.value)

    # ------------------------------------------------------------------
    # 主循环 / Main loop
    # ------------------------------------------------------------------

    def tick(self) -> State:
        """执行一次 update 周期，返回更新后的当前状态。

        One update cycle; returns current state after the update.
        """
        self._ensure_started()

        if not self._ctx.running:
            return self._current

        handler = self._handlers.get(self._current)
        if handler is None:
            logger.error(
                "当前状态 {} 无 handler，转 ERROR / no handler → ERROR",
                self._current.value,
            )
            self.set_state(State.ERROR)
            return self._current

        try:
            next_state = handler.update(self._ctx)
        except Exception as exc:
            logger.exception(
                "handler.update({}) 异常 / exception: {}",
                self._current.value,
                exc,
            )
            self._ctx.extra["error_reason"] = f"update exception: {exc}"
            self.set_state(State.ERROR)
            return self._current

        if next_state is not None and next_state is not self._current:
            self.set_state(next_state)

        return self._current

    def run(self, max_ticks: int | None = None) -> None:
        """循环执行 tick，直到 ``ctx.running`` 为 False 或达到 max_ticks。

        Loop ticks until ``ctx.running`` is False or ``max_ticks`` is reached.

        Args:
            max_ticks: 最大 tick 次数；``None`` 表示不限制。
                Max iterations; None means unlimited.
        """
        self._ensure_started()
        interval = self._ctx.tick_interval()
        ticks = 0

        logger.info(
            "状态机 run 开始 (interval={}s, max_ticks={}) / run start",
            interval,
            max_ticks,
        )

        while self._ctx.running:
            if max_ticks is not None and ticks >= max_ticks:
                logger.info(
                    "达到 max_ticks={}，结束 / max_ticks reached",
                    max_ticks,
                )
                break

            self.tick()
            ticks += 1

            if not self._ctx.running:
                break

            # 使用配置的 tick_interval；视觉驱动为主，间隔仅节流
            # Configured tick_interval throttles loop; vision drives transitions
            if interval > 0:
                time.sleep(interval)

        logger.info(
            "状态机 run 结束 (ticks={}, state={}) / run end",
            ticks,
            self._current.value,
        )


def build_default_handlers_map() -> dict[State, StateHandler]:
    """:func:`build_default_handlers` 的别名（兼容导出）。

    Alias of :func:`build_default_handlers` for convenience.
    """
    return build_default_handlers()


def create_machine(
    ctx: StateContext,
    *,
    handlers: dict[State, StateHandler] | Iterable[StateHandler] | None = None,
    initial_state: State = State.INIT,
    enforce_transitions: bool = False,
) -> StateMachine:
    """便捷工厂：创建并可选注册 handlers。

    Convenience factory for :class:`StateMachine`.
    """
    handler_map: dict[State, StateHandler] | None
    if handlers is None:
        handler_map = None
    elif isinstance(handlers, dict):
        handler_map = handlers
    else:
        handler_map = {h.name: h for h in handlers}

    return StateMachine(
        ctx,
        handlers=handler_map,
        initial_state=initial_state,
        enforce_transitions=enforce_transitions,
    )
