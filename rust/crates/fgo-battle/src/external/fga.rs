//! Fate-Grand-Automata AutoSkill command parser / serializer.
//!
//! Grammar verified against FGA `scripts/models/{AutoSkillCommand,Skill,ServantTarget,
//! SpecialCommand,WaveTurn,CommandCard,OrderChangeMember,EnemyTarget}.kt`:
//! - `,#,` separates waves, `,` separates turns inside a wave;
//! - `a b c` / `d e f` / `g h i` = slot 1/2/3 skills 1..3, `j k l` = Mystic Code skills,
//!   `o` = Command Spell NP charge;
//! - targets: `1 2 3`, `7 8` (left/right choice), `M` (transform), `(12)` multi-target,
//!   `[Ch2A]`-style special choices (kept as the first numeric target or dropped);
//! - `x<front><sub>` order change (implies Mystic Code skill 3), `t<1-3>` enemy target,
//!   `4 5 6` NP of slot 1..3, `n<0-2>` face cards before NP, `0` no-op.

use std::fmt;

use super::{ExternalAction, ExternalBattleScript, ExternalTurn, ScriptSource};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FgaParseError {
    pub pos: usize,
    pub msg: String,
}

impl fmt::Display for FgaParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FGA 剧本第 {} 个字符附近: {}", self.pos + 1, self.msg)
    }
}

impl std::error::Error for FgaParseError {}

struct Cursor<'a> {
    chars: Vec<char>,
    i: usize,
    base: usize,
    _src: &'a str,
}

impl<'a> Cursor<'a> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.i).copied()
    }
    fn next(&mut self) -> Option<char> {
        let c = self.peek();
        self.i += 1;
        c
    }
    fn err(&self, msg: impl Into<String>) -> FgaParseError {
        FgaParseError {
            pos: self.base + self.i.saturating_sub(1),
            msg: msg.into(),
        }
    }
}

fn target_digit(c: char) -> Option<u8> {
    match c {
        '1' | '2' | '3' => Some(c as u8 - b'1'),
        // Left/right choice targets (Emiya / BB Dubai) — kept as choice index 0/1 (+10 marker).
        '7' => Some(10),
        '8' => Some(11),
        'M' => Some(20),
        _ => None,
    }
}

fn parse_special(cur: &mut Cursor<'_>) -> Result<Option<u8>, FgaParseError> {
    // Leading '[' already consumed.
    let mut code = String::new();
    loop {
        match cur.next() {
            Some(']') => break,
            Some(c) => code.push(c),
            None => return Err(cur.err("缺少 ]")),
        }
    }
    if code.is_empty() {
        return Err(cur.err("[] 内为空"));
    }
    // Ch2A/Ch2B → markers 30/31, Ch3A/Ch3B/Ch3C → 33/34/35.
    let opt = code.chars().last().map(|c| (c as u8).saturating_sub(b'A')).unwrap_or(0);
    let base = if code.starts_with("Ch3") { 33 } else { 30 };
    Ok(Some(base + opt.min(2)))
}

fn parse_targets(cur: &mut Cursor<'_>) -> Result<Vec<u8>, FgaParseError> {
    let mut out = Vec::new();
    match cur.peek() {
        Some('(') => {
            cur.next();
            loop {
                match cur.next() {
                    Some(')') => break,
                    Some('[') => {
                        if let Some(t) = parse_special(cur)? {
                            out.push(t);
                        }
                    }
                    Some(c) => {
                        if let Some(t) = target_digit(c) {
                            out.push(t);
                        } else {
                            return Err(cur.err(format!("多目标内未知字符 {c}")));
                        }
                    }
                    None => return Err(cur.err("缺少 )")),
                }
            }
        }
        Some('[') => {
            cur.next();
            if let Some(t) = parse_special(cur)? {
                out.push(t);
            }
        }
        Some(c) => {
            if let Some(t) = target_digit(c) {
                cur.next();
                out.push(t);
            }
        }
        None => {}
    }
    Ok(out)
}

fn parse_turn(src: &str, base: usize, wave: u8) -> Result<ExternalTurn, FgaParseError> {
    let mut cur = Cursor {
        chars: src.chars().collect(),
        i: 0,
        base,
        _src: src,
    };
    let mut turn = ExternalTurn {
        wave: Some(wave),
        ..Default::default()
    };
    while let Some(c) = cur.next() {
        match c {
            'a'..='i' => {
                let idx = c as u8 - b'a';
                let targets = parse_targets(&mut cur)?;
                turn.actions.push(ExternalAction::ServantSkill {
                    slot: idx / 3,
                    skill: idx % 3,
                    targets,
                });
            }
            'j' | 'k' | 'l' => {
                let skill = c as u8 - b'j';
                let target = parse_targets(&mut cur)?.first().copied();
                turn.actions.push(ExternalAction::MasterSkill { skill, target });
            }
            'o' => {
                let target = parse_targets(&mut cur)?.first().copied().unwrap_or(0);
                turn.actions.push(ExternalAction::CommandSpellNp { target });
            }
            '4' | '5' | '6' => turn.np_order.push(c as u8 - b'4'),
            't' => match cur.next() {
                Some(e @ '1'..='3') => turn.actions.push(ExternalAction::TargetEnemy {
                    enemy: e as u8 - b'1',
                }),
                _ => return Err(cur.err("t 后需要 1-3")),
            },
            'n' => match cur.next() {
                Some(k @ '0'..='2') => {
                    turn.cards_before_np = turn.cards_before_np.saturating_add(k as u8 - b'0');
                }
                _ => return Err(cur.err("n 后需要 0-2")),
            },
            'x' => {
                let f = cur.next();
                let b = cur.next();
                match (f, b) {
                    (Some(f @ '1'..='3'), Some(b @ '1'..='3')) => {
                        turn.actions.push(ExternalAction::OrderChange {
                            skill: 2,
                            front: f as u8 - b'1',
                            back: b as u8 - b'1',
                        })
                    }
                    _ => return Err(cur.err("x 后需要两位 1-3")),
                }
            }
            '0' => {}
            ' ' | '\t' | '\n' | '\r' => {}
            other => return Err(cur.err(format!("未知字符 {other}"))),
        }
    }
    if turn.cards_before_np > 2 {
        return Err(FgaParseError {
            pos: base,
            msg: "宝具前最多 2 张普通卡".into(),
        });
    }
    // Enemy target set within the turn applies to the attack.
    turn.enemy_target = turn.actions.iter().rev().find_map(|a| match a {
        ExternalAction::TargetEnemy { enemy } => Some(*enemy),
        _ => None,
    });
    Ok(turn)
}

/// Parse an FGA AutoSkill string into the IR (`cards = None`; face cards are filled by the replayer).
pub fn parse_fga(command: &str) -> Result<ExternalBattleScript, FgaParseError> {
    let mut script = ExternalBattleScript::empty(ScriptSource::Fga {
        raw: command.to_string(),
    });
    let mut offset = 0usize;
    for (w, wave_src) in command.split(",#,").enumerate() {
        let mut t_off = offset;
        for turn_src in wave_src.split(',') {
            script
                .turns
                .push(parse_turn(turn_src, t_off, w.min(u8::MAX as usize) as u8)?);
            t_off += turn_src.chars().count() + 1;
        }
        offset += wave_src.chars().count() + 3;
    }
    Ok(script)
}

fn target_code(t: u8) -> String {
    match t {
        0..=2 => ((b'1' + t) as char).to_string(),
        10 => "7".into(),
        11 => "8".into(),
        20 => "M".into(),
        30 => "[Ch2A]".into(),
        31 => "[Ch2B]".into(),
        33 => "[Ch3A]".into(),
        34 => "[Ch3B]".into(),
        35 => "[Ch3C]".into(),
        _ => String::new(),
    }
}

fn turn_to_fga(turn: &ExternalTurn) -> String {
    let mut s = String::new();
    for a in &turn.actions {
        match a {
            ExternalAction::ServantSkill { slot, skill, targets } => {
                s.push((b'a' + slot.min(&2) * 3 + skill.min(&2)) as char);
                match targets.len() {
                    0 => {}
                    1 => s.push_str(&target_code(targets[0])),
                    _ => {
                        s.push('(');
                        for &t in targets {
                            s.push_str(&target_code(t));
                        }
                        s.push(')');
                    }
                }
            }
            ExternalAction::MasterSkill { skill, target } => {
                s.push((b'j' + skill.min(&2)) as char);
                if let Some(t) = target {
                    s.push_str(&target_code(*t));
                }
            }
            ExternalAction::OrderChange { front, back, .. } => {
                s.push('x');
                s.push((b'1' + front.min(&2)) as char);
                s.push((b'1' + back.min(&2)) as char);
            }
            ExternalAction::TargetEnemy { enemy } => {
                s.push('t');
                s.push((b'1' + enemy.min(&2)) as char);
            }
            ExternalAction::CommandSpellNp { target } => {
                s.push('o');
                s.push_str(&target_code(*target));
            }
        }
    }
    let (nps, before) = match &turn.cards {
        Some(cards) => {
            let before = cards.iter().take_while(|c| !c.is_np()).count() as u8;
            let nps: Vec<u8> = cards.iter().filter(|c| c.is_np()).map(|c| c.slot).collect();
            (nps, if nps_is_empty(cards) { 0 } else { before })
        }
        None => (turn.np_order.clone(), turn.cards_before_np),
    };
    if before > 0 && !nps.is_empty() {
        s.push('n');
        s.push((b'0' + before.min(2)) as char);
    }
    for np in nps {
        s.push((b'4' + np.min(2)) as char);
    }
    if s.is_empty() {
        s.push('0');
    }
    s
}

fn nps_is_empty(cards: &[super::CardPick]) -> bool {
    !cards.iter().any(super::CardPick::is_np)
}

/// Serialize the IR back to an FGA AutoSkill string.
///
/// Wave boundaries come from `turn.wave` (FGA scripts) or, for linear scripts, from
/// `wave_of_turn` (e.g. the simulator replay trace / recorded `回合数` + wave OCR).
pub fn to_fga_string(script: &ExternalBattleScript, wave_of_turn: Option<&[u8]>) -> String {
    let mut out = String::new();
    let mut prev_wave: Option<u8> = None;
    for (i, t) in script.turns.iter().enumerate() {
        let wave = t
            .wave
            .or_else(|| wave_of_turn.and_then(|w| w.get(i).copied()))
            .unwrap_or(0);
        if let Some(p) = prev_wave {
            if wave > p {
                // Waves with no scripted turn become a single no-op turn.
                for _ in (p + 1)..wave {
                    out.push_str(",#,0");
                }
                out.push_str(",#,");
            } else {
                out.push(',');
            }
        } else {
            for _ in 0..wave {
                out.push_str("0,#,");
            }
        }
        out.push_str(&turn_to_fga(t));
        prev_wave = Some(wave);
    }
    out
}
