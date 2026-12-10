//! Logical 1280×720 virtual keymap aligned with FGO-py.

pub const LOGIC_WIDTH: u32 = 1280;
pub const LOGIC_HEIGHT: u32 = 720;

/// Resolve a virtual key name or alias into a logical 1280×720 coordinate.
pub fn key_pos(key: &str) -> Option<(i32, i32)> {
    match key.to_ascii_uppercase().as_str() {
        "ATTACK" | " " => Some((1130, 600)),
        // Command cards 1-5 (aligned with FGO-py keymap.py)
        "1" | "CARD1" => Some((185, 440)),
        "2" | "CARD2" => Some((399, 440)),
        "3" | "CARD3" => Some((649, 440)),
        "4" | "CARD4" => Some((875, 440)),
        "5" | "CARD5" => Some((1101, 440)),
        // Noble Phantasms 6-8
        "6" | "NP1" => Some((431, 203)),
        "7" | "NP2" => Some((651, 203)),
        "8" | "NP3" => Some((845, 203)),
        // Servant skills (slot 0: A/S/D, slot 1: F/G/H, slot 2: J/K/L)
        "A" => Some((73, 573)),
        "S" => Some((163, 573)),
        "D" => Some((257, 573)),
        "F" => Some((388, 573)),
        "G" => Some((483, 573)),
        "H" => Some((574, 573)),
        "J" => Some((704, 573)),
        "K" => Some((801, 573)),
        "L" => Some((891, 573)),
        // Ally targets 1-3 (verified live on 1920x1080 -> 1280x720 "请选择对象" modal)
        "ALLY1" => Some((320, 390)),
        "ALLY2" => Some((640, 390)),
        "ALLY3" => Some((950, 390)),
        "SKILL_CONFIRM" => Some((853, 427)),
        // Master skills & Order Change
        "Q" => Some((1200, 317)),
        "W" => Some((907, 317)),
        "E" => Some((995, 317)),
        "R" => Some((1084, 317)),
        "T" => Some((140, 360)),
        "Y" => Some((340, 360)),
        "U" => Some((540, 360)),
        "I" => Some((740, 360)),
        "O" => Some((940, 360)),
        "P" => Some((1140, 360)),
        "Z" => Some((640, 629)),
        // Enemy target HP bars (front 3 + back 3, aligned with keymap.py)
        "ENEMY0" => Some((220, 46)),
        "ENEMY1" => Some((420, 46)),
        "ENEMY2" => Some((620, 46)),
        "ENEMY3" => Some((45, 142)),
        "ENEMY4" => Some((295, 142)),
        "ENEMY5" => Some((545, 142)),
        _ => None,
    }
}

pub const SKILL_KEYS: [[&str; 3]; 3] = [["A", "S", "D"], ["F", "G", "H"], ["J", "K", "L"]];
pub const ALLY_KEYS: [&str; 3] = ["ALLY1", "ALLY2", "ALLY3"];
pub const ENEMY_KEYS: [&str; 6] = ["ENEMY0", "ENEMY1", "ENEMY2", "ENEMY3", "ENEMY4", "ENEMY5"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_defined_keys_inside_logic_canvas() {
        let keys = [
            "ATTACK", "1", "2", "3", "4", "5", "6", "7", "8", "A", "S", "D", "F", "G", "H", "J",
            "K", "L", "ALLY1", "ALLY2", "ALLY3", "Q", "W", "E", "R", "T", "Y", "U", "I", "O", "P",
            "Z", "ENEMY0", "ENEMY1", "ENEMY2",
        ];
        for k in keys {
            let (x, y) = key_pos(k).expect(k);
            assert!(x >= 0 && (x as u32) < LOGIC_WIDTH, "{k}: x={x}");
            assert!(y >= 0 && (y as u32) < LOGIC_HEIGHT, "{k}: y={y}");
        }
    }
}
