//! CN quantity slider. All coordinates refer to logical 1280x720 Vision boxes.
use super::{ApRecoveryOp, OcrBox};

// Both layouts show an AP preview. Only the single-item dialog puts it
// on the slider's current-AP line. Conflicting slider evidence always wins.
pub(super) fn is_quantity(boxes: &[OcrBox], text: &str) -> bool {
    if ["消耗数", "现在行动力", "消耗果实", "是否执行消耗"]
        .iter()
        .any(|key| text.contains(key))
    {
        return true;
    }
    let preview = "回复后行动力";
    if !text.contains(preview) && !text.contains("恢复后行动力") {
        return false;
    }
    field(boxes, 460., 820., 470.).contains(preview)
        || !field(boxes, 460., 820., 408.).starts_with(preview)
}

// Read only one horizontal field. Duplicate or conflicting values must not pass
// as an independent match. The slider min/max and background rows are excluded.
fn field(boxes: &[OcrBox], left: f64, right: f64, y: f64) -> String {
    let mut parts: Vec<_> = boxes
        .iter()
        .filter(|b| (left..right).contains(&((b.x0 + b.x1) / 2.0)) && (b.cy() - y).abs() <= 15.)
        .collect();
    parts.sort_by(|a, b| a.x0.total_cmp(&b.x0));
    parts
        .iter()
        .flat_map(|b| b.text.chars())
        .filter(|c| !c.is_whitespace())
        .map(|c| match c {
            '！'..='～' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c),
            _ => c,
        })
        .collect::<String>()
        .replace("恢复", "回复")
}

pub(super) fn quantity_row(boxes: &[OcrBox]) -> String {
    field(boxes, 480., 820., 373.)
}

// Never repair a conflicting name, a missing count or a second digit by cropping.
// Only the non-numeric separator between the item and label can be omitted.
fn single_item(row: &str) -> Option<&str> {
    let (item, amount) = row.split_once("消耗数:")?;
    let name = item.strip_suffix('的').unwrap_or(item);
    (amount == "1个" && !name.is_empty()).then_some(name)
}

pub(super) fn needs_recheck(row: &str) -> bool {
    single_item(row).is_some() && !row.contains("的消耗数:")
}

pub(super) fn agrees(row: &str, crop: &str) -> bool {
    single_item(row).is_some_and(|name| single_item(crop) == Some(name))
}

fn number(s: &str) -> Option<u32> {
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn ap(s: &str, label: &str) -> Option<(u32, u32)> {
    let (value, max) = s.strip_prefix(label)?.split_once('/')?;
    Some((number(value)?, number(max)?))
}

pub(super) fn verify(
    boxes: &[OcrBox],
    kind: usize,
    known: Option<u32>,
) -> Result<u32, &'static str> {
    let name = field(boxes, 415., 800., 138.);
    if !ApRecoveryOp::kind_keywords(kind).contains(&name.as_str()) {
        return Err("apple_kind");
    }
    let stock = field(boxes, 800., 1010., 138.);
    let count = stock
        .strip_suffix("个持有")
        .and_then(number)
        .filter(|&n| n > 0 && known.is_none_or(|k| k == n))
        .ok_or("stock")?;
    if single_item(&quantity_row(boxes)) != Some(name.as_str()) {
        return Err("quantity");
    }
    let gain = field(boxes, 420., 995., 200.);
    let delta = gain
        .strip_prefix("消耗1个,回复行动力+")
        .and_then(number)
        .filter(|&n| n > 0)
        .ok_or("gain")?;
    let (before, max) = ap(&field(boxes, 460., 820., 408.), "现在行动力:").ok_or("current_ap")?;
    let (after, limit) =
        ap(&field(boxes, 460., 820., 470.), "回复后行动力:").ok_or("preview_ap")?;
    if max == 0 || max != limit || before.checked_add(delta) != Some(after) {
        return Err("ap_delta");
    }
    if field(boxes, 350., 940., 520.).trim_end_matches('?')
        != format!("是否执行消耗{name}来回复行动力")
    {
        return Err("prompt");
    }
    if field(boxes, 710., 980., 583.) != "决定" {
        return Err("button");
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ap_quantity_only_rechecks_missing_particle() {
        let row = "青铜果实消耗数:1个";
        let complete = "青铜果实的消耗数:1个";
        assert!(needs_recheck(row));
        assert!(!needs_recheck(complete));
        assert!(agrees(row, complete));
        assert!(agrees(row, row));
        for bad in [
            "",
            "青铜果实消耗数:",
            "青铜果实消耗数:11个",
            "青铜果实消耗数:2个",
            "黄金果实的消耗数:1个",
            "圣晶石的消耗数:1个",
            "青铜果实的消耗数:1个2个",
        ] {
            assert!(!agrees(row, bad));
            assert!(!agrees(bad, row));
        }
    }
}
