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

## 指令卡 FACE（FGO-py card.png 切片）

来源: [FGO-py](https://github.com/hgjazhgj/FGO-py) `fgoImage/servant/{collectionNo}/card.png`

- 图片资产按上游说明**不是** AGPL（茹西教王的理想鄉 / Mooncell 素材）。
- **不要**把本目录的 `face_asc*.png`（Atlas 128×128 菜单头）当指令卡 FACE。
- 堆叠图: `card_fgopy.png`（720p，通常竖向每片高 47px）
- 切片: `card_face_fgopy_{i}.png`（BGR，透明合成深色底）
- 眼/发际: `card_strip_fgopy_{i}.png`（上半约 35%）
- 清单: `card_faces.json`（ok / missing / 每人切片数）

重新拉取::

```bash
python scripts/fetch_all_command_card_faces.py --collection 355 284 418 1
python scripts/fetch_all_command_card_faces.py --workers 12
```
