//! Read-only diagnostic for unknown-effect fallbacks. No live device or policy search.
use fgo_battle::{
    BattleSimEnv, CE_PROFILES, NpEffect, SimEnemy, SimQuest, SimServant, SkillAction,
    all_mystic_codes, master_skill_effect, skill_effects::{EMPTY_SUPPORT_NPS, EXACT_PROFILES},
};
use serde_json::json;

fn fixture(id: i32) -> BattleSimEnv {
    BattleSimEnv::new(
        SimQuest {
            name: "audit".into(),
            waves: vec![vec![SimEnemy::new("audit", 2, 3_000_000, 5)]],
        },
        [id, 2, 20].map(|n| SimServant::new(n, 100)),
        42,
    )
}

fn main() {
    let mut forms = 0;
    let mut support = 0;
    let mut empty = vec![];
    let mut empty_skills = vec![];
    for profile in EXACT_PROFILES {
        for (slot, effect) in profile.skills.iter().enumerate() {
            if effect.is_empty() {
                empty_skills.push((profile.id, slot + 1));
            }
        }
        for form in 0..=u8::from(profile.alt_np.is_some()) {
            forms += 1;
            let np = profile.active_np(form);
            if np.np_type != 2 {
                continue;
            }
            support += 1;
            if np.np_effect != NpEffect::EMPTY {
                continue;
            }
            let (_, _, source_id, reason) = EMPTY_SUPPORT_NPS.iter()
                .find(|&&(id, f, _, _)| (id, f) == (profile.id, form))
                .expect("empty support NP missing from generated audit table");
            let mut env = fixture(profile.id);
            env.party[0].runtime.skill_form = form;
            let before = env.party.clone();
            env.execute_cards("6", 0);
            let delta = std::array::from_fn::<_, 3, _>(|i| {
                let s = &env.party[i];
                (s.total_atk_up() - before[i].total_atk_up(), s.invul_turns)
            });
            empty.push(json!({"id":profile.id, "name":profile.name, "form":form,
                "source_id":source_id, "reason":format!("{reason:?}"), "casts":env.total_nps_cast,"atk_delta_invul_turns":delta}));
        }
    }
    let mut master = fixture(2);
    let before = master.party[0].clone();
    master.apply_skill_action(SkillAction::master(0, 1));
    let after = &master.party[0];
    let mut cleanse = vec![];
    for mc in all_mystic_codes() {
        for i in 0..3 {
            if master_skill_effect(mc.id, 10, i).is_some_and(|s| s.cleanse) {
                cleanse.push((mc.id, i + 1));
            }
        }
    }
    let result = json!({
        "profiles": EXACT_PROFILES.len(), "ce": CE_PROFILES.len(), "master":all_mystic_codes().len(),
        "default_empty_skills":empty_skills, "np_forms":forms, "support_forms":support,
        "empty_support":empty, "master_cleanse":cleanse,
        "missing_master": {"atk_delta":after.total_atk_up()-before.total_atk_up(),
            "np_damage_delta":after.total_np_dmg_up()-before.total_np_dmg_up()}
    });
    println!("{}", serde_json::to_string_pretty(&result).unwrap());
}
