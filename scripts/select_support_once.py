#!/usr/bin/env python3
"""实机：在助战界面筛选职阶并选择配置中的从者（默认狂战伊吹童子）。

用法::

    python scripts/select_support_once.py
    python scripts/select_support_once.py --no-class   # 已筛选职阶时跳过
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

_ROOT = Path(__file__).resolve().parent.parent
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))


def main() -> int:
    parser = argparse.ArgumentParser(description="助战选择一次")
    parser.add_argument("--no-class", action="store_true", help="不点职阶筛选")
    parser.add_argument("--class", dest="class_name", default=None, help="覆盖职阶")
    args = parser.parse_args()

    import cv2

    from core.device import DeviceController
    from core.navigation.actions import NavigationActions
    from core.support.selector import SupportSelector
    from core.utils import (
        get_project_root,
        get_logger,
        load_settings,
        load_thresholds,
        load_yaml,
        setup_logger,
    )
    from core.vision.engine import VisionEngine

    setup_logger("INFO")
    log = get_logger("select_support")

    settings = load_settings(reload=True)
    thresholds = load_thresholds(reload=True)

    support_path = get_project_root() / "config" / "support.yaml"
    support_cfg = load_yaml(support_path) if support_path.is_file() else {}
    if args.class_name:
        support_cfg["class_filter"] = args.class_name

    controller = DeviceController.from_settings(settings)
    vision = VisionEngine(settings=settings, thresholds=thresholds)
    nav = NavigationActions(device=controller, matcher=vision.matcher, settings=settings)
    selector = SupportSelector(nav=nav, support_cfg=support_cfg, settings=settings)

    try:
        controller.connect()
        img = controller.screenshot()
        debug = get_project_root() / "assets" / "debug"
        debug.mkdir(exist_ok=True)
        cv2.imwrite(str(debug / "support_before_select.png"), img)
        log.info(
            "开始助战选择: class={} servant={} faces={}",
            selector.class_filter,
            selector.servant_id,
            len(selector._face_templates),
        )
        if not selector.is_support_screen(img):
            log.warning("当前可能不是助战界面，仍尝试选择")

        result = selector.select(img, ensure_class=not args.no_class)
        log.info(
            "结果 success={} conf={:.3f} lv={} sk={} reason={} scrolls={} refresh={} click={}",
            result.success,
            result.confidence,
            result.level,
            result.skills,
            result.reason,
            result.scrolls,
            result.refreshes,
            result.click,
        )
        after = controller.screenshot()
        cv2.imwrite(str(debug / "support_after_select.png"), after)

        # 写出助战技能缓存，供队伍确认页 read_party_details_once 注入
        # （助战不长按详情；技能只在列表行内读）
        try:
            import yaml

            cache = {
                "success": bool(result.success),
                "servant_id": result.servant_id,
                "collection": None,
                "level": result.level,
                "skills": list(result.skills) if result.skills else None,
                "confidence": float(result.confidence),
                "reason": result.reason,
            }
            # collection：优先 support.yaml.collection，再解析数字 servant_id
            if support_cfg.get("collection") is not None:
                try:
                    cache["collection"] = int(support_cfg["collection"])
                except (TypeError, ValueError):
                    pass
            sid = str(result.servant_id or "").strip()
            if cache["collection"] is None and sid.isdigit():
                cache["collection"] = int(sid)
            elif cache["collection"] is None:
                cfg_id = support_cfg.get("servant") or support_cfg.get("servant_id")
                if cfg_id is not None and str(cfg_id).isdigit():
                    cache["collection"] = int(cfg_id)
            out_cache = get_project_root() / "config" / "teams" / "last_support_pick.yaml"
            out_cache.parent.mkdir(parents=True, exist_ok=True)
            out_cache.write_text(
                "# 选助战列表行内采样；队伍确认时注入助战位技能\n"
                + yaml.safe_dump(cache, allow_unicode=True, sort_keys=False),
                encoding="utf-8",
            )
            log.info("助战技能缓存 -> {} skills={}", out_cache, cache.get("skills"))
        except Exception as exc:  # noqa: BLE001
            log.warning("写助战技能缓存失败: {}", exc)

        return 0 if result.success else 2
    except Exception as exc:
        log.exception("助战选择失败: {}", exc)
        return 1
    finally:
        try:
            controller.disconnect()
        except Exception:
            pass


if __name__ == "__main__":
    raise SystemExit(main())
