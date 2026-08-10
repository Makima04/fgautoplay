# 从者 Face 图标库

来源: [Atlas Academy](https://atlasacademy.io) `static.atlasacademy.io/{region}/Faces/`

- 生成时间: 2026-08-10 08:41:06
- 区域: JP
- 从者目录数: 见 `index.json` 的 `count`
- 命名: `{collectionNo:03d}_{className}/face_asc{0-3}.png`
- 查询: `lookup.json` 为 collectionNo → 目录名

重新拉取::

```bash
python scripts/fetch_all_servant_icons.py --workers 16
python scripts/fetch_all_servant_icons.py --costumes --variants
```
