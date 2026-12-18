//! 动作校验与事件投递。提交和兜底共用同一套权限、提案与结算逻辑。

use alloc::{format, string::String, vec, vec::Vec};
use plugin_sdk::{PluginRng, abi::*};
use serde_json::{Value, json};

use crate::state::*;

pub(super) const FIELDS: [&str; 4] = ["first", "second", "third", "fourth"];

/// 通过权限与格式校验后的操作，带有它实际签认的票决类别。
pub(super) enum Command {
    Discuss(usize, usize, Stage, String),
    Start(bool),
    Send(usize, Clues),
    Guess(usize, usize, Stage, Code),
    Final(usize, usize, Words),
}

fn invalid(message: &str) -> AbiError {
    AbiError::new("invalid_action", message)
}

fn fields(payload: &Value, allowed: &[&str]) -> Result<(), AbiError> {
    let object = payload.as_object().ok_or_else(|| invalid("载荷应为对象"))?;
    if object.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(invalid("动作含有多余字段"));
    }
    Ok(())
}

fn words<const N: usize>(payload: &Value) -> Result<[String; N], AbiError> {
    fields(payload, &FIELDS[..N])?;
    let mut result: [String; N] = core::array::from_fn(|_| String::new());
    for (i, key) in FIELDS[..N].iter().enumerate() {
        let word = payload[*key].as_str().unwrap_or("").trim();
        if word.is_empty() || word.chars().count() > 48 || word.chars().any(char::is_control) {
            return Err(invalid("每一栏需填写 1 至 48 个可见字符"));
        }
        if result[..i].iter().any(|previous| previous == word) {
            return Err(invalid("同一份电报的各栏不能重复"));
        }
        result[i] = word.into();
    }
    Ok(result)
}

fn read_code(payload: &Value) -> Result<Code, AbiError> {
    fields(payload, &FIELDS[..3])?;
    let mut out = [0; 3];
    for (i, key) in FIELDS[..3].iter().enumerate() {
        let n = payload[*key]
            .as_u64()
            .filter(|n| (1..=4).contains(n))
            .ok_or_else(|| invalid("每一位须为 1 至 4 的整数"))? as u8;
        if out[..i].contains(&n) {
            return Err(invalid("代码的三位必须不同"));
        }
        out[i] = n;
    }
    Ok(out)
}

pub(super) fn action(kind: &str, payload: Value) -> GameAction {
    GameAction {
        action_type: kind.into(),
        payload,
        client_req_id: None,
        expected_phase_seq: None,
    }
}

impl Board {
    pub fn parse(&self, actor: &str, action: &GameAction) -> Result<Command, AbiError> {
        let i = self
            .seat(actor)
            .ok_or_else(|| invalid("只有参战席位可以操作"))?;
        let kind = action.action_type.as_str();
        let p = &action.payload;
        if self.stage == Stage::Setup && i == 0 {
            fields(p, &[])?;
            return match kind {
                "start_seated" | "start_random" => Ok(Command::Start(kind == "start_random")),
                _ => Err(invalid("请选择分队方式")),
            };
        }
        let t = self
            .team_of(i)
            .ok_or_else(|| invalid("当前无需该席位提交"))?;
        let task = self
            .task(i, t)
            .ok_or_else(|| invalid("当前无需该席位提交"))?;
        let team = &self.teams[t];
        match (task, kind) {
            (_, "private_chat") if team.may_discuss(i, task) => {
                fields(p, &["content"])?;
                let content = p["content"].as_str().unwrap_or("").trim();
                if content.is_empty()
                    || content.chars().count() > 200
                    || content.chars().any(char::is_control)
                {
                    return Err(invalid("队内意见须为 1 至 200 个可见字符"));
                }
                Ok(Command::Discuss(t, i, task, content.into()))
            }
            (Stage::Encrypt, "send") => {
                let text = words::<3>(p)?;
                for clue in &text {
                    if team.words.contains(clue) {
                        return Err(invalid("不能直接使用本队关键词"));
                    }
                    if self.history.iter().any(|r| r[t].clues.contains(clue)) {
                        return Err(invalid("本队已经使用过这条线索"));
                    }
                }
                Ok(Command::Send(t, text))
            }
            (Stage::Encrypt, "silence") => {
                fields(p, &[])?;
                Ok(Command::Send(t, Default::default()))
            }
            (Stage::Decode, "decode") | (Stage::Intercept, "intercept") => {
                Ok(Command::Guess(t, i, task, read_code(p)?))
            }
            (Stage::Final, "final_words") => Ok(Command::Final(t, i, words::<4>(p)?)),
            (Stage::Final, "pass_final") => {
                fields(p, &[])?;
                Ok(Command::Final(t, i, Default::default()))
            }
            (Stage::Decode, "sign_decode")
            | (Stage::Intercept, "sign_intercept")
            | (Stage::Final, "sign_final") => {
                fields(p, &["revision"])?;
                let revision = p["revision"].as_u64();
                if task == Stage::Final {
                    if revision == Some(team.finals.revision.into())
                        && let Some(proposal) = &team.finals.draft
                    {
                        return Ok(Command::Final(t, i, proposal.clone()));
                    }
                } else {
                    let ballot = if task == Stage::Decode {
                        &team.guesses
                    } else {
                        &team.intercepts
                    };
                    if revision == Some(ballot.revision.into())
                        && let Some(proposal) = ballot.draft
                    {
                        return Ok(Command::Guess(t, i, task, proposal));
                    }
                }
                Err(invalid("提案已改变，请核对当前提案后重新签认"))
            }
            _ => Err(invalid("当前阶段不能提交这个动作")),
        }
    }

    /// 兜底只使用席位获准知道的提案。未能构思线索时用空电报表示漏报。
    pub fn fallback(&self, actor: &str) -> Option<GameAction> {
        let i = self.seat(actor)?;
        if self.stage == Stage::Setup {
            return (i == 0).then(|| action("start_seated", json!({})));
        }
        let t = self.team_of(i)?;
        let task = self.task(i, t)?;
        let team = &self.teams[t];
        Some(match task {
            Stage::Encrypt => action("silence", json!({})),
            Stage::Decode if team.guesses.draft.is_some() => {
                action("sign_decode", json!({"revision":team.guesses.revision}))
            }
            Stage::Intercept if team.intercepts.draft.is_some() => action(
                "sign_intercept",
                json!({"revision":team.intercepts.revision}),
            ),
            Stage::Decode | Stage::Intercept => {
                action(task.id(), json!({"first":1,"second":2,"third":3}))
            }
            Stage::Final if team.finals.draft.is_some() => {
                action("sign_final", json!({"revision":team.finals.revision}))
            }
            Stage::Final => action("pass_final", json!({})),
            _ => return None,
        })
    }

    pub fn apply(
        &mut self,
        command: Command,
        actor: &str,
        rng: &mut impl PluginRng,
    ) -> Vec<NewEvent> {
        let mut events = Vec::new();
        match command {
            Command::Discuss(t, i, task, content) => {
                let team = &mut self.teams[t];
                let discussed = match task {
                    Stage::Decode => &mut team.guesses.discussed,
                    Stage::Intercept => &mut team.intercepts.discussed,
                    Stage::Final => &mut team.finals.discussed,
                    _ => unreachable!("只有票决阶段可以发送队内意见"),
                };
                discussed.push(i);
                events.push(NewEvent {
                    event_type: "team_message".into(),
                    actor_id: Some(actor.into()),
                    payload: json!({"content":content}),
                    visibility: VisibilityScope::Teams {
                        targets: vec![IDS[t].into()],
                    },
                });
            }
            Command::Start(random) => {
                self.start(random, rng);
                self.round_events(&mut events);
            }
            Command::Send(t, clues) => {
                self.teams[t].clues = Some(clues);
                events.push(NewEvent {
                    event_type: "signal_sent".into(),
                    actor_id: Some(actor.into()),
                    payload: json!({"station":IDS[t],"message":format!("{}已发出电报",NAMES[t])}),
                    visibility: if self.round == 1 {
                        VisibilityScope::Teams { targets: vec![IDS[t].into()] }
                    } else {
                        VisibilityScope::Public
                    },
                });
                if self.teams.iter().all(|side| side.clues.is_some()) {
                    self.stage = Stage::Decode;
                }
            }
            Command::Guess(t, i, task, code) => {
                if task == Stage::Decode {
                    self.teams[t].guesses.vote(i, code);
                } else {
                    self.teams[t].intercepts.vote(i, code);
                }
                events.push(vote_event(t, actor));
                if self
                    .teams
                    .iter()
                    .all(|s| s.clues.is_some() && s.next_signer(Stage::Decode).is_none())
                {
                    if self.round > 1
                        && self
                            .teams
                            .iter()
                            .any(|s| s.next_signer(Stage::Intercept).is_some())
                    {
                        self.stage = Stage::Intercept;
                    } else {
                        self.reveal(rng, &mut events);
                    }
                }
            }
            Command::Final(t, i, answer) => {
                self.teams[t].finals.vote(i, answer);
                events.push(vote_event(t, actor));
                if SIDES
                    .into_iter()
                    .all(|s| self.teams[s].next_signer(Stage::Final).is_none())
                {
                    self.resolve_final();
                }
            }
        }
        events
    }

    fn reveal(&mut self, rng: &mut impl PluginRng, events: &mut Vec<NewEvent>) {
        let round = self.round;
        self.resolve_round(rng);
        let log = self.history.last().expect("轮次已结算");
        for side in SIDES {
            let r = &log[side];
            events.push(NewEvent {event_type:"code_revealed".into(),actor_id:None,visibility:VisibilityScope::Public,
                payload:json!({"round":round,"station":IDS[side],"code":r.code,"clues":r.clues,
                    "hit":r.intercepted(),"miss":r.missed(),"hit_count":self.teams[1-side].hits,"miss_count":self.teams[side].misses,
                    "asset":code_asset(side,r.code),"message":format!("第 {round} 轮，{}代码 {}",NAMES[side],digits(r.code))})});
        }
        if self.stage == Stage::Encrypt {
            self.round_events(events);
        }
    }

    fn round_events(&self, events: &mut Vec<NewEvent>) {
        for t in SIDES {
            let team = &self.teams[t];
            let who = &self.seats[team.encoder()].actor_id;
            events.push(NewEvent {event_type:"code_dealt".into(),actor_id:Some(who.clone()),visibility:VisibilityScope::Public,
                payload:json!({"station":IDS[t],"message":format!("{}加密员收到本轮代码盘",NAMES[t])})});
        }
    }
}

fn vote_event(t: usize, actor: &str) -> NewEvent {
    NewEvent {
        event_type: "vote_signed".into(),
        actor_id: Some(actor.into()),
        payload: json!({"message":"已签认本队提案"}),
        visibility: VisibilityScope::Teams {
            targets: vec![IDS[t].into()],
        },
    }
}

pub(super) fn code_asset(t: usize, code: Code) -> String {
    format!("{}-{}", IDS[t], digits(code))
}
