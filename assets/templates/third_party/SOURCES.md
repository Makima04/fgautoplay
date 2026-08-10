# Third-party template sources

## FGO-py (https://github.com/hgjazhgj/FGO-py)
- `fgo_py/class/*` — class emblem icons (from Mooncell, processed by FGO-py)
- Servant card/portrait under servants/*/card_fgopy* (from 茹西教王的理想鄉 via FGO-py)
- Note: FGO-py states these image assets are **not** released under the same AGPL license as the code.

## Fate/Grand Automata (https://github.com/Fate-Grand-Automata/FGA)
- `fga/cn/*` — CN locale support UI markers (support_not_found, etc.)
- FGA Support/servant faces are partial in-game crops (~125×44–55 @1280×720).

## Atlas Academy (https://atlasacademy.io / static.atlasacademy.io)
- `atlas/ibuki_355/*` and derived `servants/ibuki_douji_berserker/face_*`
- Official game face assets for collection No.355 (Ibuki-Douji Berserker / swimsuit).

## Scaling
- Source bots assume **1280×720**. This project logic canvas is **1920×1080** (×1.5).
- Class **filter bar** icons used at runtime are live full-diamond crops in `assets/templates/ui/class_*.png` (user-verified). FGO-py `class/*_1*.png` / `badge_*` are reference only, not the support filter tabs.
