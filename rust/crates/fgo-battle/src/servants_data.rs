//! Unified `ServantSpec` lookup backed directly by `skill_effects::EXACT_PROFILES`
//! (Atlas Academy CN database, 447+ playable servants up to #458+).
//!
//! Keeping `EXACT_PROFILES` as the single source of truth eliminates drift between
//! legacy static tables and newly added servants (e.g. #444 U-Olga Marie).

use crate::skill_effects::find_exact_profile;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServantSpec {
    pub id: i32,
    pub class_id: u8,
    pub np_type: u8,           // 0=targeted, 1=area, 2=support
    pub np_color: u8,          // 0=Arts, 1=Quick, 2=Buster
    pub skills: [(u8, u8); 3], // legacy fallback slot metadata; exact effects come from `EXACT_PROFILES`
}

pub const DEFAULT_SERVANT: ServantSpec = ServantSpec {
    id: 0,
    class_id: 0,
    np_type: 1,
    np_color: 2,
    skills: [(0, 0); 3],
};

pub fn servant_spec(id: i32) -> ServantSpec {
    if let Some(p) = find_exact_profile(id) {
        return ServantSpec {
            id: p.id,
            class_id: p.class_id,
            np_type: p.np_type,
            np_color: p.np_color,
            skills: [(0, 0); 3],
        };
    }
    DEFAULT_SERVANT
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_known_servants() {
        let ibuki = servant_spec(355);
        assert_eq!(ibuki.id, 355);
        assert_eq!(ibuki.class_id, 7);
        assert_eq!(ibuki.np_type, 1);
        assert_eq!(servant_spec(999999).id, 0);
    }

    #[test]
    fn lookup_covers_all_exact_profiles_including_newer_servants() {
        let olga = servant_spec(444);
        assert_eq!(olga.id, 444);
        assert_eq!(olga.class_id, crate::skill_effects::CLASS_UNBEAST);
        assert_eq!(olga.np_type, 1);
        assert_eq!(olga.np_color, 2);
        for p in crate::skill_effects::EXACT_PROFILES {
            let spec = servant_spec(p.id);
            assert_eq!(spec.id, p.id);
            assert_eq!(spec.class_id, p.class_id);
            assert_eq!(spec.np_type, p.np_type);
            assert_eq!(spec.np_color, p.np_color);
        }
    }
}
