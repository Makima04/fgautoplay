"""Atlas Academy API 客户端与关卡敌人摘要。"""

from __future__ import annotations

import json
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any

from core.utils.config import get_project_root

UA = "fgo_autoplay/1.0 (research; atlas-client)"
API = "https://api.atlasacademy.io"


class AtlasClient:
    """轻量 Atlas HTTP 客户端。"""

    def __init__(self, region: str = "JP", timeout: int = 90, retries: int = 3) -> None:
        self.region = region.upper()
        self.timeout = timeout
        self.retries = max(1, retries)

    def _get_json(self, path: str, params: dict[str, Any] | None = None) -> Any:
        q = f"?{urllib.parse.urlencode(params)}" if params else ""
        url = f"{API}{path}{q}"
        last_err: Exception | None = None
        for attempt in range(self.retries):
            try:
                req = urllib.request.Request(url, headers={"User-Agent": UA})
                with urllib.request.urlopen(req, timeout=self.timeout) as resp:
                    return json.loads(resp.read().decode("utf-8"))
            except Exception as e:
                last_err = e
                if attempt + 1 < self.retries:
                    import time

                    time.sleep(1.0 * (attempt + 1))
        assert last_err is not None
        raise last_err

    def quest_phase(self, quest_id: int, phase: int = 1, lang: str = "en") -> dict[str, Any]:
        """关卡某一阶段（含 stages[].enemies）。"""
        return self._get_json(
            f"/nice/{self.region}/quest/{quest_id}/{phase}",
            {"lang": lang},
        )

    def war(self, war_id: int, lang: str = "en") -> dict[str, Any]:
        """章节 / 特异点地图（含 spots[].quests）。"""
        return self._get_json(f"/nice/{self.region}/war/{war_id}", {"lang": lang})

    def quests_in_war(
        self,
        war_id: int,
        *,
        quest_type: str | None = "main",
        lang: str = "en",
    ) -> list[dict[str, Any]]:
        """从 war 端点展开关卡列表（推荐，比 quest/search 稳定）。"""
        war = self.war(war_id, lang=lang)
        out: list[dict[str, Any]] = []
        for spot in war.get("spots") or []:
            spot_name = spot.get("name") or ""
            for q in spot.get("quests") or []:
                qtype = q.get("type")
                if quest_type and qtype != quest_type:
                    continue
                item = dict(q)
                item["spotName"] = spot_name
                item["warId"] = war.get("id")
                item["warName"] = war.get("name") or war.get("longName")
                out.append(item)
        return out

    def search_quest_phases(
        self,
        *,
        war_id: int | None = None,
        name: str | None = None,
        quest_type: str | None = None,
        lang: str = "en",
        limit: int = 200,
    ) -> list[dict[str, Any]]:
        """basic quest phase 搜索（warId 为数组参数）。"""
        params: list[tuple[str, str]] = [("lang", lang)]
        if war_id is not None:
            params.append(("warId", str(war_id)))
        if name:
            params.append(("name", name))
        if quest_type:
            params.append(("type", quest_type))
        q = urllib.parse.urlencode(params)
        url = f"{API}/basic/{self.region}/quest/phase/search?{q}"
        req = urllib.request.Request(url, headers={"User-Agent": UA})
        with urllib.request.urlopen(req, timeout=self.timeout) as resp:
            data = json.loads(resp.read().decode("utf-8"))
        if isinstance(data, list):
            return data[:limit]
        return []

    def search_quests(
        self,
        *,
        name: str | None = None,
        war_id: int | None = None,
        quest_type: str | None = None,
        lang: str = "en",
        limit: int = 50,
    ) -> list[dict[str, Any]]:
        """按 war 或名称列出关卡。

        注意：``/nice/.../quest/search`` 对 warId 常 422，优先走 war 端点
        或 ``/basic/.../quest/phase/search``。
        """
        if war_id is not None:
            items = self.quests_in_war(war_id, quest_type=quest_type, lang=lang)
            return items[:limit] if limit else items
        if name:
            # phase search 返回带 phase 的 basic 条目
            phases = self.search_quest_phases(name=name, quest_type=quest_type, lang=lang, limit=limit)
            # 按 quest id 去重
            seen: set[int] = set()
            out: list[dict[str, Any]] = []
            for p in phases:
                qid = int(p.get("id") or 0)
                if qid in seen:
                    continue
                seen.add(qid)
                out.append(p)
                if limit and len(out) >= limit:
                    break
            return out
        return []

    def servant(self, servant_id: int, lang: str = "en") -> dict[str, Any]:
        return self._get_json(
            f"/nice/{self.region}/servant/{servant_id}",
            {"lang": lang},
        )

    def servant_by_collection(self, collection_no: int, lang: str = "en") -> dict[str, Any] | None:
        """按图鉴号查 nice servant（export 筛选）。"""
        # 用 search
        data = self._get_json(
            f"/nice/{self.region}/servant/search",
            {"collectionNo": collection_no, "lang": lang, "type": "normal"},
        )
        if isinstance(data, list) and data:
            return data[0]
        return None


def extract_enemy_summary(quest_phase: dict[str, Any]) -> dict[str, Any]:
    """从 nice quest phase 提取精简怪物数值表。"""
    stages_out: list[dict[str, Any]] = []
    for st in quest_phase.get("stages") or []:
        enemies = []
        for e in st.get("enemies") or []:
            svt = e.get("svt") or {}
            skills = e.get("skills") or {}
            skill_names = []
            for key in ("skill1", "skill2", "skill3"):
                sk = skills.get(key) if isinstance(skills, dict) else None
                if isinstance(sk, dict) and sk.get("name"):
                    skill_names.append(sk["name"])
            np = e.get("noblePhantasm") or {}
            enemies.append(
                {
                    "name": e.get("name") or svt.get("name"),
                    "lv": e.get("lv"),
                    "hp": e.get("hp"),
                    "atk": e.get("atk"),
                    "className": svt.get("className"),
                    "classId": svt.get("classId"),
                    "attribute": svt.get("attribute"),
                    "deathRate": e.get("deathRate"),  # 千分比
                    "criticalRate": e.get("criticalRate"),
                    "chargeTurn": e.get("chargeTurn"),
                    "roleType": e.get("roleType"),
                    "traits": [
                        t.get("name") if isinstance(t, dict) else t
                        for t in (e.get("traits") or [])
                    ],
                    "skills": skill_names,
                    "noblePhantasm": (np.get("name") if isinstance(np, dict) else None),
                    "face": (svt.get("face") if isinstance(svt, dict) else None),
                    "serverMod": e.get("serverMod"),
                }
            )
        stages_out.append(
            {
                "wave": st.get("wave"),
                "enemy_count": len(enemies),
                "enemies": enemies,
            }
        )
    return {
        "quest_id": quest_phase.get("id"),
        "phase": quest_phase.get("phase"),
        "name": quest_phase.get("name") or quest_phase.get("originalName"),
        "recommendLv": quest_phase.get("recommendLv"),
        "consume": quest_phase.get("consume"),
        "warId": quest_phase.get("warId"),
        "bond": quest_phase.get("bond"),
        "exp": quest_phase.get("exp"),
        "stages": stages_out,
        "phasesWithEnemies": quest_phase.get("phasesWithEnemies"),
    }


def load_combat_constants_summary(data_root: Path | None = None) -> dict[str, Any]:
    """导出战斗相关常量摘要（给人读 / 给公式模块对照）。"""
    root = data_root or (get_project_root() / "data" / "constants")
    path = root / "NiceConstant.json"
    if not path.is_file():
        return {}
    c = json.loads(path.read_text(encoding="utf-8"))
    keys = [
        "ATTACK_RATE",
        "ATTACK_RATE_RANDOM_MIN",
        "ATTACK_RATE_RANDOM_MAX",
        "CRITICAL_ATTACK_RATE",
        "CRITICAL_TD_POINT_RATE",
        "CRITICAL_RATE_PER_STAR",
        "CRITICAL_STAR_RATE",
        "OVER_KILL_NP_RATE",
        "OVER_KILL_STAR_RATE",
        "OVER_KILL_STAR_ADD",
        "EXTRA_ATTACK_RATE_GRAND",
        "EXTRA_ATTACK_RATE_SINGLE",
        "ENEMY_ATTACK_RATE_BUSTER",
        "ENEMY_ATTACK_RATE_ARTS",
        "ENEMY_ATTACK_RATE_QUICK",
        "CHAINBONUS_ARTS_RATE",
        "CHAINBONUS_BUSTER_RATE",
        "CHAINBONUS_QUICK",
    ]
    return {k: c.get(k) for k in keys if k in c}


def save_json(path: Path, data: Any) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding="utf-8")
