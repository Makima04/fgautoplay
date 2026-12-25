//! Required voucher-bound service types, config validation, and human-readable summaries.

use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::sanitize_text;

pub const MAX_SINGLE_RUNS: u32 = 999;
pub const MAX_MONTHLY_DAYS: u32 = 365;
pub const MAX_DAILY_QUESTS: usize = 10;
pub const MAX_DAILY_QUEST_RUNS: u32 = 99;
pub const DEFAULT_MONTHLY_DAYS: u32 = 30;
pub const DEFAULT_RESET_HOUR: u32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceType {
    MainStory,
    FreeQuest,
    MainAndFree,
    GrandDuel,
    MonthlyLoop,
}

impl ServiceType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MainStory => "main_story",
            Self::FreeQuest => "free_quest",
            Self::MainAndFree => "main_and_free",
            Self::GrandDuel => "grand_duel",
            Self::MonthlyLoop => "monthly_loop",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::MainStory => "主线通关",
            Self::FreeQuest => "自由本",
            Self::MainAndFree => "主线通关+自由",
            Self::GrandDuel => "戴冠战次数",
            Self::MonthlyLoop => "每月周回",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "main_story" => Some(Self::MainStory),
            "free_quest" => Some(Self::FreeQuest),
            "main_and_free" => Some(Self::MainAndFree),
            "grand_duel" => Some(Self::GrandDuel),
            "monthly_loop" => Some(Self::MonthlyLoop),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DailyQuestInput {
    pub quest: String,
    #[serde(default = "default_one")]
    pub runs: u32,
    #[serde(default)]
    pub note: Option<String>,
}

fn default_one() -> u32 {
    1
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceConfigInput {
    pub target_chapter: Option<String>,
    pub free_scope: Option<String>,
    pub quest: Option<String>,
    pub runs: Option<u32>,
    pub allow_apple: Option<bool>,
    pub duration_days: Option<u32>,
    pub reset_hour: Option<u32>,
    pub claim_login: Option<bool>,
    pub claim_presents: Option<bool>,
    pub claim_missions: Option<bool>,
    pub daily_quests: Option<Vec<DailyQuestInput>>,
    pub extra_note: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ValidatedService {
    pub service_type: ServiceType,
    pub config: Value,
    pub order_runs: i32,
    pub display_quest: Option<String>,
}

fn clean_opt(raw: Option<&str>, max_chars: usize) -> Option<String> {
    raw.map(|s| sanitize_text(s, max_chars))
        .filter(|s| !s.is_empty())
}

fn sanitize_daily_quests(raw: Option<Vec<DailyQuestInput>>) -> Result<Vec<Value>, StatusCode> {
    let items = raw.unwrap_or_default();
    if items.len() > MAX_DAILY_QUESTS {
        return Err(StatusCode::BAD_REQUEST);
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let quest = sanitize_text(&item.quest, 80);
        if quest.is_empty() || !(1..=MAX_DAILY_QUEST_RUNS).contains(&item.runs) {
            return Err(StatusCode::BAD_REQUEST);
        }
        let note = clean_opt(item.note.as_deref(), 64);
        let mut obj = json!({
            "quest": quest,
            "runs": item.runs,
        });
        if let Some(n) = note {
            obj["note"] = json!(n);
        }
        out.push(obj);
    }
    Ok(out)
}

pub fn validate_issue(
    service_type: ServiceType,
    raw_cfg: Option<ServiceConfigInput>,
    fallback_quest: Option<&str>,
) -> Result<ValidatedService, StatusCode> {
    let cfg = raw_cfg.unwrap_or_default();
    let extra_note = clean_opt(cfg.extra_note.as_deref(), 120);
    let allow_apple = cfg.allow_apple.unwrap_or(false);

    match service_type {
        ServiceType::MainStory => {
            let target_chapter = clean_opt(cfg.target_chapter.as_deref(), 80);
            let mut v = json!({
                "allow_apple": allow_apple,
            });
            if let Some(ch) = &target_chapter {
                v["target_chapter"] = json!(ch);
            }
            if let Some(n) = &extra_note {
                v["extra_note"] = json!(n);
            }
            Ok(ValidatedService {
                service_type,
                display_quest: Some(format_summary(service_type, &v, 1)),
                config: v,
                order_runs: 1,
            })
        }
        ServiceType::FreeQuest => {
            let quest = clean_opt(cfg.quest.as_deref(), 80)
                .or_else(|| clean_opt(fallback_quest, 80))
                .ok_or(StatusCode::BAD_REQUEST)?;
            let runs = cfg.runs.ok_or(StatusCode::BAD_REQUEST)?;
            if !(1..=MAX_SINGLE_RUNS).contains(&runs) {
                return Err(StatusCode::BAD_REQUEST);
            }
            let mut v = json!({
                "quest": quest,
                "runs": runs,
                "allow_apple": allow_apple,
            });
            if let Some(n) = &extra_note {
                v["extra_note"] = json!(n);
            }
            Ok(ValidatedService {
                service_type,
                display_quest: Some(format_summary(service_type, &v, runs as i32)),
                config: v,
                order_runs: runs as i32,
            })
        }
        ServiceType::MainAndFree => {
            let target_chapter = clean_opt(cfg.target_chapter.as_deref(), 80);
            let free_scope = clean_opt(cfg.free_scope.as_deref(), 80);
            let mut v = json!({
                "allow_apple": allow_apple,
            });
            if let Some(ch) = &target_chapter {
                v["target_chapter"] = json!(ch);
            }
            if let Some(scope) = &free_scope {
                v["free_scope"] = json!(scope);
            }
            if let Some(n) = &extra_note {
                v["extra_note"] = json!(n);
            }
            Ok(ValidatedService {
                service_type,
                display_quest: Some(format_summary(service_type, &v, 1)),
                config: v,
                order_runs: 1,
            })
        }
        ServiceType::GrandDuel => {
            let runs = cfg.runs.ok_or(StatusCode::BAD_REQUEST)?;
            if !(1..=MAX_SINGLE_RUNS).contains(&runs) {
                return Err(StatusCode::BAD_REQUEST);
            }
            let quest = clean_opt(cfg.quest.as_deref(), 80)
                .or_else(|| clean_opt(fallback_quest, 80));
            let mut v = json!({
                "runs": runs,
                "allow_apple": allow_apple,
            });
            if let Some(q) = &quest {
                v["quest"] = json!(q);
            }
            if let Some(n) = &extra_note {
                v["extra_note"] = json!(n);
            }
            Ok(ValidatedService {
                service_type,
                display_quest: Some(format_summary(service_type, &v, runs as i32)),
                config: v,
                order_runs: runs as i32,
            })
        }
        ServiceType::MonthlyLoop => {
            let duration_days = cfg.duration_days.unwrap_or(DEFAULT_MONTHLY_DAYS);
            if !(1..=MAX_MONTHLY_DAYS).contains(&duration_days) {
                return Err(StatusCode::BAD_REQUEST);
            }
            let reset_hour = cfg.reset_hour.unwrap_or(DEFAULT_RESET_HOUR);
            if reset_hour > 23 {
                return Err(StatusCode::BAD_REQUEST);
            }
            let daily_quests = sanitize_daily_quests(cfg.daily_quests)?;
            let mut v = json!({
                "duration_days": duration_days,
                "reset_hour": reset_hour,
                "claim_login": cfg.claim_login.unwrap_or(true),
                "claim_presents": cfg.claim_presents.unwrap_or(true),
                "claim_missions": cfg.claim_missions.unwrap_or(true),
                "allow_apple": allow_apple,
                "daily_quests": daily_quests,
            });
            if let Some(n) = &extra_note {
                v["extra_note"] = json!(n);
            }
            Ok(ValidatedService {
                service_type,
                display_quest: Some(format_summary(service_type, &v, duration_days as i32)),
                config: v,
                order_runs: duration_days as i32,
            })
        }
    }
}

/// Validates and applies a full replacement config update on an existing order.
pub fn validate_update(
    service_type: ServiceType,
    existing: &Value,
    patch: ServiceConfigInput,
    done: i32,
    current_runs: i32,
) -> Result<ValidatedService, StatusCode> {
    let pick_str = |new_val: Option<String>, key: &str| -> Option<String> {
        match new_val {
            Some(s) => {
                let t = s.trim();
                (!t.is_empty()).then(|| t.to_string())
            }
            None => existing.get(key).and_then(Value::as_str).map(str::to_string),
        }
    };
    let pick_bool = |new_val: Option<bool>, key: &str, def: bool| -> bool {
        new_val.unwrap_or_else(|| existing.get(key).and_then(Value::as_bool).unwrap_or(def))
    };
    let pick_u32 = |new_val: Option<u32>, key: &str| -> Option<u32> {
        new_val.or_else(|| existing.get(key).and_then(Value::as_u64).map(|v| v as u32))
    };
    let existing_daily = existing
        .get("daily_quests")
        .and_then(|v| serde_json::from_value::<Vec<DailyQuestInput>>(v.clone()).ok());

    let merged = ServiceConfigInput {
        target_chapter: pick_str(patch.target_chapter, "target_chapter"),
        free_scope: pick_str(patch.free_scope, "free_scope"),
        quest: pick_str(patch.quest, "quest"),
        runs: pick_u32(patch.runs, "runs").or_else(|| {
            matches!(service_type, ServiceType::FreeQuest | ServiceType::GrandDuel)
                .then_some(current_runs as u32)
        }),
        allow_apple: Some(pick_bool(patch.allow_apple, "allow_apple", false)),
        duration_days: pick_u32(patch.duration_days, "duration_days")
            .or_else(|| (service_type == ServiceType::MonthlyLoop).then_some(current_runs as u32)),
        reset_hour: pick_u32(patch.reset_hour, "reset_hour"),
        claim_login: Some(pick_bool(patch.claim_login, "claim_login", true)),
        claim_presents: Some(pick_bool(patch.claim_presents, "claim_presents", true)),
        claim_missions: Some(pick_bool(patch.claim_missions, "claim_missions", true)),
        daily_quests: patch.daily_quests.or(existing_daily),
        extra_note: pick_str(patch.extra_note, "extra_note"),
    };
    let validated = validate_issue(service_type, Some(merged), None)?;
    if validated.order_runs < done {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(validated)
}

pub fn format_summary(service_type: ServiceType, cfg: &Value, runs: i32) -> String {
    match service_type {
        ServiceType::MainStory => match cfg.get("target_chapter").and_then(Value::as_str) {
            Some(ch) => format!("主线通关 · {ch}"),
            None => "主线通关 · 推进至最新".to_string(),
        },
        ServiceType::FreeQuest => {
            let q = cfg.get("quest").and_then(Value::as_str).unwrap_or("未指定关卡");
            let n = cfg
                .get("runs")
                .and_then(Value::as_u64)
                .map(|v| v as i32)
                .unwrap_or(runs);
            format!("自由本 · {q} × {n}")
        }
        ServiceType::MainAndFree => {
            let mut parts = vec!["主线通关+自由".to_string()];
            if let Some(ch) = cfg.get("target_chapter").and_then(Value::as_str) {
                parts.push(ch.to_string());
            }
            if let Some(scope) = cfg.get("free_scope").and_then(Value::as_str) {
                parts.push(format!("自由:{scope}"));
            }
            parts.join(" · ")
        }
        ServiceType::GrandDuel => {
            let n = cfg
                .get("runs")
                .and_then(Value::as_u64)
                .map(|v| v as i32)
                .unwrap_or(runs);
            match cfg.get("quest").and_then(Value::as_str) {
                Some(q) => format!("戴冠战 · {q} × {n} 次"),
                None => format!("戴冠战 × {n} 次"),
            }
        }
        ServiceType::MonthlyLoop => {
            let days = cfg
                .get("duration_days")
                .and_then(Value::as_u64)
                .map(|v| v as i32)
                .unwrap_or(runs);
            let reset = cfg
                .get("reset_hour")
                .and_then(Value::as_u64)
                .unwrap_or(u64::from(DEFAULT_RESET_HOUR));
            let mut tasks = Vec::new();
            if cfg.get("claim_login").and_then(Value::as_bool).unwrap_or(true) {
                tasks.push("登录");
            }
            if cfg.get("claim_presents").and_then(Value::as_bool).unwrap_or(true) {
                tasks.push("领奖");
            }
            if cfg.get("claim_missions").and_then(Value::as_bool).unwrap_or(true) {
                tasks.push("任务");
            }
            let quest_part = match cfg.get("daily_quests").and_then(Value::as_array) {
                Some(arr) if !arr.is_empty() => {
                    let preview: Vec<String> = arr
                        .iter()
                        .take(2)
                        .filter_map(|q| {
                            let name = q.get("quest")?.as_str()?;
                            let r = q.get("runs").and_then(Value::as_u64).unwrap_or(1);
                            Some(format!("{name}×{r}"))
                        })
                        .collect();
                    let tail = if arr.len() > 2 {
                        format!(" 等{}项", arr.len())
                    } else {
                        String::new()
                    };
                    format!(" · 日常:{}{}", preview.join("/"), tail)
                }
                _ => " · 未配刷本".to_string(),
            };
            format!(
                "每月周回 · {days}天 (每日{reset:02}:00 {}) {}",
                tasks.join("/"),
                quest_part.trim_start()
            )
            .trim()
            .to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_all_five_service_types_and_rejects_invalid_inputs() {
        let ms = validate_issue(ServiceType::MainStory, None, None).unwrap();
        assert_eq!(ms.order_runs, 1);
        assert!(ms.display_quest.unwrap().contains("主线通关"));

        // FreeQuest requires quest and runs (1..=999).
        assert_eq!(
            validate_issue(ServiceType::FreeQuest, None, None).unwrap_err(),
            StatusCode::BAD_REQUEST
        );
        let fq = validate_issue(
            ServiceType::FreeQuest,
            Some(ServiceConfigInput {
                quest: Some(" 打开宝物库之门 极级 ".into()),
                runs: Some(12),
                ..Default::default()
            }),
            None,
        )
        .unwrap();
        assert_eq!(fq.order_runs, 12);
        assert_eq!(fq.config["quest"], "打开宝物库之门 极级");

        // GrandDuel supports > 3 runs and rejects 0 or > 999.
        let gd = validate_issue(
            ServiceType::GrandDuel,
            Some(ServiceConfigInput {
                runs: Some(50),
                ..Default::default()
            }),
            None,
        )
        .unwrap();
        assert_eq!(gd.order_runs, 50);
        assert_eq!(
            validate_issue(
                ServiceType::GrandDuel,
                Some(ServiceConfigInput {
                    runs: Some(1000),
                    ..Default::default()
                }),
                None
            )
            .unwrap_err(),
            StatusCode::BAD_REQUEST
        );

        let mf = validate_issue(
            ServiceType::MainAndFree,
            Some(ServiceConfigInput {
                target_chapter: Some("2.7".into()),
                free_scope: Some("全部".into()),
                ..Default::default()
            }),
            None,
        )
        .unwrap();
        assert_eq!(mf.order_runs, 1);
        assert!(mf.display_quest.unwrap().contains("主线通关+自由"));

        let ml = validate_issue(
            ServiceType::MonthlyLoop,
            Some(ServiceConfigInput {
                duration_days: Some(30),
                reset_hour: Some(4),
                daily_quests: Some(vec![DailyQuestInput {
                    quest: "种火集 极级".into(),
                    runs: 3,
                    note: None,
                }]),
                ..Default::default()
            }),
            None,
        )
        .unwrap();
        assert_eq!(ml.order_runs, 30);
        assert!(ml.display_quest.unwrap().contains("每月周回"));
        assert!(ml.config["claim_login"].as_bool().unwrap());

        // Cannot shrink duration below already completed days.
        assert_eq!(
            validate_update(
                ServiceType::MonthlyLoop,
                &ml.config,
                ServiceConfigInput {
                    duration_days: Some(5),
                    ..Default::default()
                },
                6,
                30,
            )
            .unwrap_err(),
            StatusCode::BAD_REQUEST
        );
    }
}
