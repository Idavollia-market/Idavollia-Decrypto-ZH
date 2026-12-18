//! 电台状态与记分。只有已经揭晓的电报进入监听历史，当前代码保存在权威状态中。

use alloc::{collections::BTreeMap, format, string::String, vec::Vec};
use core::cmp::Ordering;
use plugin_sdk::{PluginRng, abi::*};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 双台固定的处理顺序也用于轮末统一结算。
pub(super) const SIDES: [usize; 2] = [0, 1];
pub(super) const NAMES: [&str; 2] = ["黑队", "白队"];
pub(super) const IDS: [&str; 2] = ["black", "white"];
/// 存档 2683152264 的中文词表，保留原顺序并清理首尾空白。
pub(super) const WORDS: &str = include_str!("words.txt");
pub(super) type Code = [u8; 3];
pub(super) type Clues = [String; 3];
pub(super) type Words = [String; 4];

pub(super) fn digits([a, b, c]: Code) -> String {
    format!("{a}{b}{c}")
}

/// 封盘前可以改提案。改提案使旧签名失效，版本号用于拒绝迟到的签认。
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Ballot<T> {
    pub draft: Option<T>,
    pub signed: Vec<usize>,
    pub revision: u32,
    #[serde(default)]
    pub discussed: Vec<usize>,
}

impl<T: PartialEq> Ballot<T> {
    pub fn vote(&mut self, seat: usize, answer: T) {
        if self.draft.as_ref() != Some(&answer) {
            self.draft = Some(answer);
            self.signed.clear();
            self.discussed.clear();
            self.revision += 1;
        }
        self.signed.push(seat);
    }
}

/// 一个电台持有的词板、轮值席位、三类独立票决与累计标记。
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Team {
    pub members: Vec<usize>,
    pub encoder_pos: usize,
    pub words: Words,
    pub code: Code,
    pub clues: Option<Clues>,
    pub guesses: Ballot<Code>,
    pub intercepts: Ballot<Code>,
    pub finals: Ballot<Words>,
    pub hits: u8,
    pub misses: u8,
}

impl Team {
    pub fn encoder(&self) -> usize {
        self.members[self.encoder_pos]
    }

    /// 本队任何尚未签认的合资格成员都能提议或签认；加密员不参与本台解密。
    fn can_vote(&self, i: usize, stage: Stage) -> bool {
        match stage {
            Stage::Decode => i != self.encoder() && !self.guesses.signed.contains(&i),
            Stage::Intercept => !self.intercepts.signed.contains(&i),
            Stage::Final => !self.finals.signed.contains(&i),
            _ => false,
        }
    }

    /// 返回一名待签者；没有待签者才可以封盘。
    pub fn next_signer(&self, stage: Stage) -> Option<usize> {
        self.members
            .iter()
            .copied()
            .find(|&i| self.can_vote(i, stage))
    }

    /// 对每一版提案，各待签者可以先写一条意见。避免 AI 在同一提案上反复发言。
    /// 加密员须等本队解密封盘后才能在阵营频道开口。
    pub fn may_discuss(&self, i: usize, task: Stage) -> bool {
        match task {
            Stage::Decode => !self.guesses.discussed.contains(&i),
            Stage::Intercept => {
                !self.intercepts.discussed.contains(&i)
                    && (i != self.encoder() || self.next_signer(Stage::Decode).is_none())
            }
            Stage::Final => !self.finals.discussed.contains(&i),
            _ => false,
        }
    }

    fn net(&self) -> i8 {
        self.hits as i8 - self.misses as i8
    }
}

/// 按发报台记录，intercept 是对手针对这份电报的猜测。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Transmission {
    pub clues: Clues,
    pub code: Code,
    pub decode: Code,
    pub intercept: Option<Code>,
}

impl Transmission {
    pub fn intercepted(&self) -> bool {
        self.intercept == Some(self.code)
    }
    pub fn missed(&self) -> bool {
        !self.intercepted() && self.decode != self.code
    }
}

/// 全桌显示的进度，各席当前可操作的电台可能已提前收到电报。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Stage {
    Setup,
    Encrypt,
    Decode,
    Intercept,
    Final,
    Over,
}

impl Stage {
    pub fn id(self) -> &'static str {
        match self {
            Self::Setup => "setup",
            Self::Encrypt => "encrypt",
            Self::Decode => "decode",
            Self::Intercept => "intercept",
            Self::Final => "final_words",
            Self::Over => "over",
        }
    }
}

/// 随检查点保存的权威状态。对外接口须先经过视角投影。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Board {
    pub room: String,
    pub seats: Vec<PlayerSeatView>,
    pub teams: [Team; 2],
    pub stage: Stage,
    pub round: u32,
    pub history: Vec<[Transmission; 2]>,
    pub outcome: Option<VictoryResult>,
}

impl Board {
    pub fn new(room: String, seats: Vec<PlayerSeatView>) -> Self {
        // 准备阶段展示默认座次分队，选择随机分队时在发放任何秘密前重排。
        let mut teams: [Team; 2] = Default::default();
        for i in 0..seats.len() {
            teams[i % 2].members.push(i);
        }
        Self {
            room,
            seats,
            teams,
            stage: Stage::Setup,
            round: 0,
            history: Vec::new(),
            outcome: None,
        }
    }

    pub fn load(data: Value) -> Result<Self, AbiError> {
        serde_json::from_value(data).map_err(|_| AbiError::new("invalid_state", "无法读取电台状态"))
    }

    pub fn snapshot(&self) -> Result<PluginState, AbiError> {
        let identities: BTreeMap<_, _> = self
            .seats
            .iter()
            .enumerate()
            .map(|(i, p)| {
                (
                    p.actor_id.clone(),
                    PlayerIdentity {
                        role_id: None,
                        team_id: self.team_of(i).map(|t| IDS[t].into()),
                    },
                )
            })
            .collect();
        Ok(PluginState {
            data: serde_json::to_value(self)
                .map_err(|_| AbiError::new("invalid_state", "无法记录电台状态"))?,
            phase: self.phase(),
            identities,
        })
    }

    pub fn phase(&self) -> Phase {
        let setup = self.stage == Stage::Setup;
        Phase {
            name: self.stage.id().into(),
            round_num: self.round.max(1),
            floor_mode: if setup {
                FloorMode::Sequential
            } else {
                FloorMode::Concurrent
            },
            active_speaker_id: setup.then(|| self.seats[0].actor_id.clone()),
        }
    }

    pub fn seat(&self, actor: &str) -> Option<usize> {
        self.seats.iter().position(|s| s.actor_id == actor)
    }
    pub fn team_of(&self, seat: usize) -> Option<usize> {
        SIDES
            .into_iter()
            .find(|&t| self.teams[t].members.contains(&seat))
    }

    /// 两台独立工作。电报一到，相应队员就能译码；首轮不向对手开放拦截。
    /// 同一席位有多个职责时先发报、再译本队、最后处理敌台。
    pub fn task(&self, i: usize, t: usize) -> Option<Stage> {
        let team = &self.teams[t];
        match self.stage {
            Stage::Setup | Stage::Over => None,
            Stage::Final => (team.can_vote(i, Stage::Final)).then_some(Stage::Final),
            _ if team.clues.is_none() && team.encoder() == i => Some(Stage::Encrypt),
            _ if team.clues.is_some() && team.can_vote(i, Stage::Decode) => Some(Stage::Decode),
            _ if self.round > 1
                && self.teams[1 - t].clues.is_some()
                && team.can_vote(i, Stage::Intercept) =>
            {
                Some(Stage::Intercept)
            }
            _ => None,
        }
    }

    /// 交错分队可按原座次或洗牌后进行，八个关键词按黑白交替无放回抽取。
    pub fn start(&mut self, random_teams: bool, rng: &mut impl PluginRng) {
        let mut order: Vec<_> = (0..self.seats.len()).collect();
        if random_teams {
            rng.shuffle(&mut order);
        }
        for team in &mut self.teams {
            team.members.clear();
        }
        for (n, seat) in order.into_iter().enumerate() {
            self.teams[n % 2].members.push(seat);
        }
        let mut pool: Vec<_> = WORDS.lines().collect();
        for slot in 0..4 {
            for team in &mut self.teams {
                let index = rng.gen_range_usize(0..pool.len());
                team.words[slot] = pool.swap_remove(index).into();
            }
        }
        for team in &mut self.teams {
            team.members.sort_unstable();
            team.encoder_pos = rng.gen_range_usize(0..team.members.len());
        }
        self.next_round(rng);
    }

    /// 原模组每轮收回代码盘，独立地从全部 24 种排列中抽取，可跨轮重复。
    pub fn next_round(&mut self, rng: &mut impl PluginRng) {
        for team in &mut self.teams {
            if self.round > 0 {
                team.encoder_pos = (team.encoder_pos + 1) % team.members.len();
            }
            let mut wheel = [1, 2, 3, 4];
            rng.shuffle(&mut wheel);
            team.code = [wheel[0], wheel[1], wheel[2]];
            team.clues = None;
            team.guesses = Ballot::default();
            team.intercepts = Ballot::default();
        }
        self.round += 1;
        self.stage = Stage::Encrypt;
    }

    /// 双方封盘后才一并揭码。原脚本优先处理成功拦截，命中时不再判该发报台的失误。
    pub fn resolve_round(&mut self, rng: &mut impl PluginRng) {
        let log = SIDES.map(|t| {
            let team = &self.teams[t];
            Transmission {
                clues: team.clues.clone().expect("已提交线索"),
                code: team.code,
                decode: team.guesses.draft.expect("已确认解密"),
                intercept: self.teams[1 - t].intercepts.draft,
            }
        });
        for t in SIDES {
            if log[t].intercepted() {
                self.teams[1 - t].hits += 1;
            }
            if log[t].missed() {
                self.teams[t].misses += 1;
            }
        }
        self.history.push(log);
        let [black, white] = &self.teams;
        let black_wins = black.hits >= 2 || white.misses >= 2;
        let white_wins = white.hits >= 2 || black.misses >= 2;
        if self.round != 8 && !black_wins && !white_wins {
            self.next_round(rng);
        } else if self.round != 8 && black_wins != white_wins {
            let winner = usize::from(white_wins);
            let reason = if self.teams[winner].hits >= 2 {
                "累计两次成功拦截"
            } else {
                "对手累计两次解密失误"
            };
            self.finish(Some(winner), reason);
        } else {
            match black.net().cmp(&white.net()) {
                Ordering::Greater => self.finish(Some(0), "拦截数减失误数后黑队领先"),
                Ordering::Less => self.finish(Some(1), "拦截数减失误数后白队领先"),
                Ordering::Equal => self.stage = Stage::Final,
            }
        }
    }

    pub fn final_hits(&self, t: usize) -> u8 {
        self.teams[t]
            .finals
            .draft
            .iter()
            .flatten()
            .zip(&self.teams[1 - t].words)
            .filter(|(guess, word)| *guess == *word)
            .count() as u8
    }

    pub fn resolve_final(&mut self) {
        let black = self.final_hits(0);
        let white = self.final_hits(1);
        let winner = match black.cmp(&white) {
            Ordering::Greater => Some(0),
            Ordering::Less => Some(1),
            Ordering::Equal => None,
        };
        self.finish(
            winner,
            &format!("决胜猜词命中数为黑队 {black}、白队 {white}"),
        );
    }

    fn finish(&mut self, winner: Option<usize>, reason: &str) {
        let summary = match winner {
            Some(t) => format!("{}获胜。{reason}。", NAMES[t]),
            None => format!("平局。{reason}。"),
        };
        self.outcome = Some(VictoryResult {
            winning_teams: winner.into_iter().map(|t| IDS[t].into()).collect(),
            winner_ids: winner
                .into_iter()
                .flat_map(|t| {
                    self.teams[t]
                        .members
                        .iter()
                        .map(|&i| self.seats[i].actor_id.clone())
                })
                .collect(),
            reason: reason.into(),
            summary,
        });
        self.stage = Stage::Over;
    }
}
