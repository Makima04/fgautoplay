# Mystic Code data

Compact MC JSON for the offline battle sim (`core/battle/sim/equipment.py`).

## Fetch

```bash
python scripts/fetch_mystic_code.py --id 20
python scripts/fetch_mystic_code.py --name "Chaldea Combat Uniform"
```

## Schema (compact)

| Field | Description |
|-------|-------------|
| `id` | Atlas MC id |
| `name` | Display name |
| `skills` | List of 3 skills |
| `skills[].coolDown` | CD by skill level (1–10) |
| `skills[].effects` | Parsed effect dicts (`atlas_funcs`) |
| `skills[].functions` | Compact function summary |

## Team YAML

```yaml
mystic_code: 20   # id, name, or path
mc_skill_level: 10
servants:
  - collection: 355
```

MC skills are cast via `SkillAction(kind="mc", skill_index=0, servant_slot=-1)`.
