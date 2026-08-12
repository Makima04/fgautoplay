"""具体状态处理器 / Concrete state handlers.

各 handler 以视觉识别结果驱动转移，避免用长 sleep 作为主逻辑。
Transitions are vision-driven; long hard-coded sleeps are not primary logic.

Battle 集成（duck-typed）/ Battle integration (duck-typed)::

    # 优先 / Prefer:
    ctx.battle.select_cards(cards) -> list  # CommandCard 或带坐标/index 的对象
    # 回退 / Fallback:
    ctx.battle.choose_cards(cards) -> list
    ctx.battle.select(cards) -> list

Device 期望 / Device expected::

    ctx.device.screenshot()
    ctx.device.click_logic(x, y)
    # 可选 / optional:
    ctx.device.is_connected() -> bool
    ctx.device.connect()

Vision 期望 / Vision expected::

    ctx.vision.analyze(image) -> VisionFrame
    # VisionFrame.state: Enum | str（.value 可选）
    # VisionFrame.cards: list
    # 可选 match 列表用于结算点击 / optional matches for result clicks
"""

from __future__ import annotations

import time
from typing import Any, Sequence

from core.utils.logger import get_logger

from .context import StateContext
from .states import State, StateHandler, state_from_vision

logger = get_logger("state_machine.handlers")


# ---------------------------------------------------------------------------
# 内部工具 / Internal helpers
# ---------------------------------------------------------------------------


def _frame_state(frame: Any) -> State:
    """从 VisionFrame 提取 State / Extract State from a vision frame."""
    if frame is None:
        return State.UNKNOWN
    return state_from_vision(getattr(frame, "state", None))


def _frame_cards(frame: Any) -> list[Any]:
    """从 VisionFrame 提取指令卡列表 / Extract command cards from frame."""
    if frame is None:
        return []
    cards = getattr(frame, "cards", None)
    if cards is None:
        return []
    try:
        return list(cards)
    except TypeError:
        return []


def _select_cards_via_battle(battle: Any, cards: Sequence[Any]) -> list[Any]:
    """调用 battle 选卡接口（duck-typed）。

    Call battle card-selection API with method fallbacks.

    Expected interface (prefer order)::

        select_cards(cards) -> list
        choose_cards(cards) -> list
        select(cards) -> list
    """
    if battle is None:
        return []

    for method_name in ("select_cards", "choose_cards", "select"):
        method = getattr(battle, method_name, None)
        if callable(method):
            try:
                result = method(list(cards))
                if result is None:
                    return []
                return list(result)
            except Exception as exc:
                logger.error(
                    "battle.{} 失败 / failed: {}", method_name, exc
                )
                return []

    logger.warning(
        "battle 无 select_cards/choose_cards/select 方法，跳过选卡 / "
        "battle has no select method, skip card pick"
    )
    return []


def _card_click_point(
    card: Any,
    index: int,
    settings: dict,
) -> tuple[float, float] | None:
    """解析单张卡的逻辑点击坐标。

    Resolve logic click (x, y) for a command card.

    优先级 / Priority:
    1. card.click_point / card.center / (card.x, card.y)
    2. card.index 或位置下标 → settings.card_click_points
    """
    # 显式点击点 / Explicit point
    for attr in ("click_point", "center", "click_pos", "position"):
        pt = getattr(card, attr, None)
        if pt is not None:
            try:
                if isinstance(pt, (list, tuple)) and len(pt) >= 2:
                    return float(pt[0]), float(pt[1])
                x = getattr(pt, "x", None)
                y = getattr(pt, "y", None)
                if x is not None and y is not None:
                    return float(x), float(y)
            except (TypeError, ValueError):
                pass

    x = getattr(card, "x", None)
    y = getattr(card, "y", None)
    if x is not None and y is not None:
        try:
            return float(x), float(y)
        except (TypeError, ValueError):
            pass

    # 下标 → 配置点击点 / Index → configured click points
    card_index = getattr(card, "index", None)
    if card_index is None:
        card_index = getattr(card, "slot", None)
    if card_index is None:
        card_index = index

    points = settings.get("card_click_points") if isinstance(settings, dict) else None
    if isinstance(points, list) and isinstance(card_index, int):
        if 0 <= card_index < len(points):
            pt = points[card_index]
            try:
                return float(pt[0]), float(pt[1])
            except (TypeError, ValueError, IndexError):
                pass

    return None


def _click_cards(ctx: StateContext, ordered_cards: Sequence[Any]) -> int:
    """按顺序点击指令卡，返回成功点击次数。

    Click command cards in order; return number of successful clicks.
    """
    if ctx.device is None:
        logger.warning("device 未设置，无法点击 / device not set, cannot click")
        return 0

    click_fn = getattr(ctx.device, "click_logic", None)
    if not callable(click_fn):
        logger.warning(
            "device 无 click_logic，无法点击 / device has no click_logic"
        )
        return 0

    delay = ctx.get_setting("click", "post_click_delay", default=0.3)
    try:
        delay_f = float(delay)
    except (TypeError, ValueError):
        delay_f = 0.3

    clicked = 0
    for i, card in enumerate(ordered_cards):
        point = _card_click_point(card, i, ctx.settings)
        if point is None:
            logger.warning(
                "无法解析第 {} 张卡点击坐标 / cannot resolve click for card {}",
                i,
                card,
            )
            continue
        x, y = point
        try:
            click_fn(x, y)
            clicked += 1
            logger.info("点击指令卡 / click card #{} at ({:.1f}, {:.1f})", i, x, y)
        except Exception as exc:
            logger.error("点击指令卡失败 / click card failed: {}", exc)
            continue
        # 短间隔仅用于连续点击稳定性，非状态等待主逻辑
        # Short gap for multi-click stability only, not primary state wait
        if delay_f > 0:
            time.sleep(delay_f)

    return clicked


def _result_click_targets(ctx: StateContext) -> list[tuple[float, float]]:
    """收集结算界面可能的点击点（配置 + 视觉匹配）。

    Collect possible result-screen click points from config and vision matches.
    """
    points: list[tuple[float, float]] = []

    # settings 中的显式配置 / Explicit config points
    for key in (
        "result_click_points",
        "result_next_points",
        "result_close_points",
    ):
        raw = ctx.settings.get(key) if isinstance(ctx.settings, dict) else None
        if isinstance(raw, list):
            for pt in raw:
                try:
                    points.append((float(pt[0]), float(pt[1])))
                except (TypeError, ValueError, IndexError):
                    continue

    # 嵌套 result 段 / Nested result section
    result_cfg = ctx.settings.get("result") if isinstance(ctx.settings, dict) else None
    if isinstance(result_cfg, dict):
        for key in ("click_points", "next", "close", "next_point", "close_point"):
            raw = result_cfg.get(key)
            if raw is None:
                continue
            if isinstance(raw, (list, tuple)) and len(raw) == 2 and not isinstance(
                raw[0], (list, tuple)
            ):
                try:
                    points.append((float(raw[0]), float(raw[1])))
                except (TypeError, ValueError):
                    pass
            elif isinstance(raw, list):
                for pt in raw:
                    try:
                        points.append((float(pt[0]), float(pt[1])))
                    except (TypeError, ValueError, IndexError):
                        continue

    # 视觉匹配位置 / Vision match locations
    frame = ctx.last_frame
    if frame is not None:
        for attr in ("matches", "ui_matches", "click_targets"):
            matches = getattr(frame, attr, None)
            if not matches:
                continue
            for m in matches:
                name = str(
                    getattr(m, "name", None)
                    or getattr(m, "template", None)
                    or getattr(m, "label", None)
                    or ""
                ).lower()
                # 仅处理 next/close/ok 类按钮 / next/close/ok-like only
                if name and not any(
                    k in name for k in ("next", "close", "ok", "confirm", "result")
                ):
                    continue
                for pattr in ("center", "click_point", "point", "location"):
                    pt = getattr(m, pattr, None)
                    if pt is None:
                        continue
                    try:
                        if isinstance(pt, (list, tuple)) and len(pt) >= 2:
                            points.append((float(pt[0]), float(pt[1])))
                            break
                        x = getattr(pt, "x", None)
                        y = getattr(pt, "y", None)
                        if x is not None and y is not None:
                            points.append((float(x), float(y)))
                            break
                    except (TypeError, ValueError):
                        continue

    return points


# ---------------------------------------------------------------------------
# Handlers
# ---------------------------------------------------------------------------


class InitHandler(StateHandler):
    """初始化：检查设备、截图分析，进入识别到的状态或 ERROR。

    Bootstrap: verify device, capture+analyze, go to detected state or ERROR.
    """

    name = State.INIT

    def on_enter(self, ctx: StateContext) -> None:
        logger.info("进入 INIT / enter INIT")
        ctx.unknown_count = 0

    def update(self, ctx: StateContext) -> State | None:
        device = ctx.device
        if device is None:
            logger.error("device 未设置 / device is None")
            ctx.extra["error_reason"] = "device is None"
            return State.ERROR

        # 可选连接检查 / Optional connectivity check
        is_connected = getattr(device, "is_connected", None)
        if callable(is_connected):
            try:
                if not is_connected():
                    connect = getattr(device, "connect", None)
                    if callable(connect):
                        logger.info("尝试连接设备 / connecting device…")
                        connect()
                    if not is_connected():
                        logger.error("设备未连接 / device not connected")
                        ctx.extra["error_reason"] = "device not connected"
                        return State.ERROR
            except Exception as exc:
                logger.error("设备连接检查失败 / connect check failed: {}", exc)
                ctx.extra["error_reason"] = f"connect failed: {exc}"
                return State.ERROR
        else:
            connect = getattr(device, "connect", None)
            if callable(connect):
                try:
                    connect()
                except Exception as exc:
                    logger.warning(
                        "device.connect 异常（继续尝试截图）/ connect error (continue): {}",
                        exc,
                    )

        try:
            frame = ctx.capture_and_analyze()
        except Exception as exc:
            logger.error("INIT 截图/分析失败 / capture failed: {}", exc)
            ctx.extra["error_reason"] = f"capture failed: {exc}"
            return State.ERROR

        detected = _frame_state(frame)
        if detected == State.INIT:
            # 视觉不应返回 init；视为未知 / vision shouldn't return init
            detected = State.UNKNOWN

        logger.info("INIT 检测到状态 / detected state: {}", detected.value)
        return detected


class UnknownHandler(StateHandler):
    """未知界面：用主线导航推进（地图/助战/编队/剧情），再识别。

    Unknown UI: story navigation progress clicks, then re-detect.
    """

    name = State.UNKNOWN

    def on_enter(self, ctx: StateContext) -> None:
        logger.info(
            "进入 UNKNOWN (count={}) / enter UNKNOWN",
            ctx.unknown_count,
        )

    def update(self, ctx: StateContext) -> State | None:
        try:
            frame = ctx.capture_and_analyze()
        except Exception as exc:
            logger.warning("UNKNOWN 分析失败 / analyze failed: {}", exc)
            ctx.unknown_count += 1
            if ctx.unknown_count >= ctx.max_unknown_count():
                ctx.extra["error_reason"] = "max unknown after analyze failures"
                return State.ERROR
            return None

        detected = _frame_state(frame)
        if detected not in (State.UNKNOWN, State.INIT):
            logger.info("UNKNOWN → 识别到 / recognized: {}", detected.value)
            ctx.unknown_count = 0
            return detected

        # 主线推进：地图 / 助战 / 编队 / 剧情点击
        story = _ensure_story(ctx)
        if story is not None and ctx.last_image is not None:
            try:
                action = story.tick(
                    ctx.last_image, vision_state=_vision_state_str(frame)
                )
                logger.info("UNKNOWN 导航 / nav tick: {}", action)
                time.sleep(0.4)
                frame = ctx.capture_and_analyze()
                detected = _frame_state(frame)
                if detected not in (State.UNKNOWN, State.INIT):
                    ctx.unknown_count = 0
                    return detected
            except Exception as exc:
                logger.warning("UNKNOWN 导航失败: {}", exc)

        ctx.unknown_count += 1
        max_u = ctx.max_unknown_count()
        logger.debug(
            "仍为 UNKNOWN ({}/{}) / still UNKNOWN",
            ctx.unknown_count,
            max_u,
        )
        if ctx.unknown_count >= max_u:
            logger.error(
                "连续 UNKNOWN 达上限 {} / max_unknown_count reached",
                max_u,
            )
            ctx.extra["error_reason"] = f"max_unknown_count={max_u}"
            return State.ERROR

        return None


def _ensure_story(ctx: StateContext) -> Any:
    """懒创建 StoryFlowController 挂到 ctx.extra['story']。"""
    story = ctx.extra.get("story")
    if story is not None:
        return story
    try:
        from core.navigation import NavigationActions, StoryFlowController

        matcher = getattr(ctx.vision, "matcher", None) if ctx.vision else None
        nav = NavigationActions(ctx.device, matcher=matcher, settings=ctx.settings)
        story = StoryFlowController(nav, settings=ctx.settings)
        ctx.extra["story"] = story
        ctx.extra["nav"] = nav
        logger.info("StoryFlowController 已创建 / story flow ready")
    except Exception as exc:
        logger.error("创建 story flow 失败: {}", exc)
        return None
    return story


def _vision_state_str(frame: Any) -> str:
    if frame is None:
        return ""
    st = getattr(frame, "state", None)
    return str(getattr(st, "value", st) or "").lower()


class HomeHandler(StateHandler):
    """主页：识别后点击「下一个」主线进本，再随视觉转移。

    Home: open next main-story entry when auto_start_battle / navigation enabled.
    """

    name = State.HOME

    def on_enter(self, ctx: StateContext) -> None:
        logger.info("进入 HOME / enter HOME")
        ctx.unknown_count = 0
        ctx.extra["at_home"] = True

    def on_exit(self, ctx: StateContext) -> None:
        ctx.extra["at_home"] = False

    def update(self, ctx: StateContext) -> State | None:
        try:
            frame = ctx.capture_and_analyze()
        except Exception as exc:
            logger.warning("HOME 分析失败 / analyze failed: {}", exc)
            return State.UNKNOWN

        detected = _frame_state(frame)
        auto = bool(ctx.get_setting("auto_start_battle", default=False))
        nav_cfg = ctx.get_setting("navigation", default={}) or {}
        nav_on = bool(nav_cfg.get("enabled", True)) if isinstance(nav_cfg, dict) else True

        if (auto or nav_on) and ctx.last_image is not None:
            story = _ensure_story(ctx)
            if story is not None:
                # 入口门禁：统一 ScreenClassifier，非 HOME 立刻走 tick
                try:
                    from core.vision.screen_classifier import ScreenState

                    img0 = ctx.last_image
                    obs = story.classify_screen(img0)
                    logger.info("HOME gate: {}", obs)
                    # 战斗中弱 HOME：勿 act_home，回 unknown 继续战斗恢复
                    if (
                        getattr(story, "phase", "") == "battle"
                        and obs.state == ScreenState.HOME
                        and obs.confidence < 0.95
                    ):
                        logger.info(
                            "HOME mid-battle weak conf={:.2f} → stay battle/unknown",
                            obs.confidence,
                        )
                        story.mark("battle_ignore_weak_home")
                        return State.UNKNOWN
                    if obs.state != ScreenState.HOME:
                        action = story.tick(img0, vision_state=_vision_state_str(frame))
                        logger.info("HOME 实为 {}，tick: {}", obs.state.value, action)
                    elif detected == State.HOME:
                        action = story.act_home(img0)
                        logger.info("HOME 导航动作 / nav: {}", action)
                    else:
                        # 视觉 StateDetector 非 HOME 但 classifier 说 HOME：信 classifier
                        action = story.act_home(img0)
                        logger.info("HOME classifier 覆盖 vision: {}", action)
                except Exception as exc:
                    logger.warning("HOME 导航异常，回退 tick: {}", exc)
                    try:
                        action = story.tick(
                            ctx.last_image, vision_state=_vision_state_str(frame)
                        )
                        logger.info("HOME 回退 tick: {}", action)
                    except Exception as exc2:
                        logger.warning("HOME 回退失败: {}", exc2)
                # 动作后重新识别
                try:
                    frame = ctx.capture_and_analyze()
                    detected = _frame_state(frame)
                except Exception as exc:
                    logger.warning("HOME 动作后分析失败: {}", exc)
                    return State.UNKNOWN

        if detected == State.HOME:
            logger.debug("仍在 HOME / still on HOME")
            return None

        if detected == State.INIT:
            return State.UNKNOWN

        logger.info("离开 HOME → {} / leave HOME", detected.value)
        return detected


class BattleCommandHandler(StateHandler):
    """战斗指令卡阶段：选卡并点击，然后等待下一状态。

    Battle command phase: select & click cards, then wait for next state
    (do not assume RESULT immediately).
    """

    name = State.BATTLE_COMMAND

    def on_enter(self, ctx: StateContext) -> None:
        logger.info("进入 BATTLE_COMMAND / enter BATTLE_COMMAND")
        ctx.unknown_count = 0
        # 防止同一帧重复出卡 / avoid re-picking on the same frame
        ctx.extra["battle_acted"] = False

    def on_exit(self, ctx: StateContext) -> None:
        ctx.extra["battle_acted"] = False

    def update(self, ctx: StateContext) -> State | None:
        # 若本轮已点击，重新识别等待界面变化
        # After acting, re-detect until UI leaves command phase
        if ctx.extra.get("battle_acted"):
            try:
                frame = ctx.capture_and_analyze()
            except Exception as exc:
                logger.warning(
                    "BATTLE_COMMAND 等待态分析失败 / wait analyze failed: {}",
                    exc,
                )
                return State.UNKNOWN

            detected = _frame_state(frame)
            if detected == State.BATTLE_COMMAND:
                # 仍在指令界面（动画/延迟）→ 再等一轮
                # Still on command screen (anim/lag) → wait another tick
                logger.debug(
                    "出卡后仍在 BATTLE_COMMAND，继续等待 / "
                    "still battle_command after pick"
                )
                return None
            if detected == State.INIT:
                return State.UNKNOWN
            logger.info(
                "出卡后界面变化 → {} / after pick → {}",
                detected.value,
                detected.value,
            )
            return detected

        # 首次进入或尚未出卡：用 last_frame 或重新检测
        # First enter or not yet acted: use last_frame or re-detect
        frame = ctx.last_frame
        cards = _frame_cards(frame)
        if not cards:
            try:
                frame = ctx.capture_and_analyze()
            except Exception as exc:
                logger.warning(
                    "BATTLE_COMMAND 分析失败 / analyze failed: {}",
                    exc,
                )
                return State.UNKNOWN
            cards = _frame_cards(frame)

        detected = _frame_state(frame)
        if detected not in (State.BATTLE_COMMAND, State.UNKNOWN, State.INIT):
            # 实际已不在指令卡界面 / already left command UI
            logger.info(
                "当前非指令卡界面 → {} / not battle_command",
                detected.value,
            )
            return detected if detected != State.INIT else State.UNKNOWN

        # 优先用 story 导航：点攻击 + HSV 出卡（模板缺失时仍可用）
        # 入口门禁：ScreenClassifier 非战斗则转 tick，禁止在编队/地图上出卡
        story = _ensure_story(ctx)
        if story is not None and ctx.last_image is not None:
            try:
                from core.vision.screen_classifier import ScreenState

                obs = story.classify_screen(ctx.last_image)
                logger.info("BATTLE gate: {}", obs)
                if obs.state not in (
                    ScreenState.BATTLE_COMMAND,
                    ScreenState.BATTLE_SKILL,
                ):
                    action = story.tick(
                        ctx.last_image, vision_state=_vision_state_str(frame)
                    )
                    logger.info("BATTLE 实为 {}，tick: {}", obs.state.value, action)
                    ctx.extra["battle_acted"] = True
                    return State.UNKNOWN
                action = story.act_battle(ctx.last_image)
                logger.info("BATTLE 导航 / battle nav: {}", action)
                ctx.extra["battle_acted"] = True
                return State.UNKNOWN
            except Exception as exc:
                logger.warning("BATTLE 导航失败，回退评分选卡: {}", exc)

        if not cards:
            logger.warning(
                "未检测到指令卡，转 UNKNOWN 重试 / no cards, go UNKNOWN"
            )
            return State.UNKNOWN

        logger.info("检测到 {} 张指令卡 / detected {} cards", len(cards), len(cards))

        if ctx.battle is None:
            logger.warning(
                "battle 未设置，跳过选卡点击 / battle is None, skip pick"
            )
            ctx.extra["battle_acted"] = True
            return State.UNKNOWN

        ordered = _select_cards_via_battle(ctx.battle, cards)
        if not ordered:
            logger.warning(
                "选卡结果为空，跳过点击 / empty select result, skip click"
            )
            ctx.extra["battle_acted"] = True
            return State.UNKNOWN

        n_clicked = _click_cards(ctx, ordered)
        logger.info(
            "已点击 {}/{} 张卡 / clicked {}/{} cards",
            n_clicked,
            len(ordered),
            n_clicked,
            len(ordered),
        )
        ctx.extra["battle_acted"] = True
        return State.UNKNOWN


class ResultHandler(StateHandler):
    """结算界面：尝试点 next/close，否则重检。

    Result screen: try next/close clicks if available, else re-detect.
    """

    name = State.RESULT

    def on_enter(self, ctx: StateContext) -> None:
        logger.info("进入 RESULT / enter RESULT")
        ctx.unknown_count = 0

    def update(self, ctx: StateContext) -> State | None:
        try:
            frame = ctx.capture_and_analyze()
        except Exception as exc:
            logger.warning("RESULT 分析失败 / analyze failed: {}", exc)
            return State.UNKNOWN

        detected = _frame_state(frame)
        if detected != State.RESULT:
            if detected == State.INIT:
                return State.UNKNOWN
            logger.info("离开 RESULT → {} / leave RESULT", detected.value)
            return detected

        story = _ensure_story(ctx)
        if story is not None and ctx.last_image is not None:
            try:
                story.act_result(ctx.last_image)
                return None
            except Exception as exc:
                logger.warning("RESULT story 失败: {}", exc)

        targets = _result_click_targets(ctx)
        click_fn = getattr(ctx.device, "click_logic", None) if ctx.device else None
        if not targets or not callable(click_fn):
            # 回退固定点
            if callable(click_fn):
                click_fn(960, 980)
                logger.info("RESULT 回退点击中心下 / fallback center")
            return None

        x, y = targets[0]
        try:
            click_fn(x, y)
            logger.info("点击结算 / click result at ({:.1f}, {:.1f})", x, y)
        except Exception as exc:
            logger.error("结算点击失败 / result click failed: {}", exc)
        return None


class ErrorHandler(StateHandler):
    """错误态：记录原因并停止主循环。

    Error: log reason and stop the main loop (running=False).
    """

    name = State.ERROR

    def on_enter(self, ctx: StateContext) -> None:
        reason = ctx.extra.get("error_reason", "unknown")
        logger.error(
            "进入 ERROR，停止运行 / enter ERROR, stop. reason={}",
            reason,
        )
        ctx.running = False

    def update(self, ctx: StateContext) -> State | None:
        # 保持 ERROR；run 循环因 running=False 退出
        # Stay in ERROR; run loop exits via running=False
        ctx.running = False
        return None


def build_default_handlers() -> dict[State, StateHandler]:
    """构建默认状态 → 处理器映射。

    Build the default State → StateHandler registry.
    """
    handlers: list[StateHandler] = [
        InitHandler(),
        UnknownHandler(),
        HomeHandler(),
        BattleCommandHandler(),
        ResultHandler(),
        ErrorHandler(),
    ]
    return {h.name: h for h in handlers}
