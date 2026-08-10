# Craft Essence data

Compact CE JSON for the offline battle sim (`core/battle/sim/equipment.py`).

## Fetch

```bash
python scripts/fetch_craft_essence.py --id 9400340
python scripts/fetch_craft_essence.py --search kaleidoscope
python scripts/fetch_craft_essence.py --collection 34
```

## Schema (compact)

| Field | Description |
|-------|-------------|
| `id` | Atlas equip id |
| `collectionNo` | Collection number |
| `name` | Display name |
| `atkMax` / `hpMax` | Max stats (sim uses these at CE level 100) |
| `effects` | Base (non-MLB) passive effects (parsed via `atlas_funcs`) |
| `effects_mlb` | MLB (limit break 4) effects |
| `starting_np` / `starting_np_mlb` | Instant NP% on enter |
| `skills` | Raw skill summary (functions) |

## Team YAML

```yaml
servants:
  - collection: 355
    ce: 40                 # collectionNo, name, or path
    ce_mlb: true
    ce_level: 100
```
