//! 电台视野。公共监听簿只登记已揭晓的轮次，队内词板、未决提案和个人代码盘按席位裁剪。

use crate::{
    actions::{FIELDS, code_asset},
    state::*,
};
use alloc::{format, string::String, vec, vec::Vec};
use plugin_sdk::abi::*;
use serde_json::{Value, json};

/// 阵营从权威座次读取，旁观权限永远不能凭相同的 viewer_id 冒充玩家。
#[derive(Clone, Copy)]
enum Access {
    Player(usize, usize),
    Observer,
    Director,
}

impl Board {
    fn access(&self, viewer: &ViewerContext) -> Access {
        if self.stage == Stage::Setup {
            return Access::Observer;
        }
        match viewer.access {
            ViewerAccess::Player => self
                .seat(&viewer.viewer_id)
                .and_then(|i| self.team_of(i).map(|t| Access::Player(i, t)))
                .unwrap_or(Access::Observer),
            ViewerAccess::GameMaster
            | ViewerAccess::AuthorizedSpectator
            | ViewerAccess::AuthorizedReplay => Access::Director,
            _ => Access::Observer,
        }
    }

    fn live(&self) -> bool {
        matches!(
            self.stage,
            Stage::Encrypt | Stage::Decode | Stage::Intercept
        )
    }

    fn readable_clues(&self, t: usize, access: Access) -> Option<&Clues> {
        if !self.live() {
            return None;
        }
        let permitted = self.round > 1
            || matches!(access, Access::Director)
            || matches!(access,Access::Player(_,own) if own==t);
        permitted.then(|| self.teams[t].clues.as_ref()).flatten()
    }

    fn summary(&self) -> String {
        if let Some(v) = &self.outcome {
            return v.summary.clone();
        }
        let instruction = match self.stage {
            Stage::Setup => {
                return "已按座次交错分队，首席可确认或随机重分。".into();
            }
            Stage::Encrypt => {
                "两台独立发报。加密员请按住私密底牌查看代码。收到线索的队员可以开始译码。"
            }
            Stage::Decode => "两队各自解密。加密员回避，其余队员共同签认同一份答案。",
            Stage::Intercept => "翻查监听簿，根据对方本轮线索推测三位代码，全队签认。",
            Stage::Final => "净分相同。两队分别按编号猜对方的四个关键词。",
            Stage::Over => unreachable!(),
        };
        instruction.into()
    }

    fn public_state(&self) -> Value {
        let stations = SIDES.map(|t| {
            let team = &self.teams[t];
            let seats: Vec<_> = team
                .members
                .iter()
                .map(|&i| &self.seats[i].actor_id)
                .collect();
            let mut data = json!({
                "name": NAMES[t], "id": IDS[t], "seats": seats,
                "encoder": self.live().then(|| &self.seats[team.encoder()].actor_id),
                "hits": team.hits, "misses": team.misses,
                "clues": self.readable_clues(t, Access::Observer)
            });
            data.as_object_mut().unwrap().retain(|_, value| {
                !value.is_null()
            });
            data
        });
        let logs: Vec<_> =
            self.history
                .iter()
                .enumerate()
                .map(|(i, log)| {
                    let stations = log.each_ref().map(|report| json!({
                "clues": report.clues, "code": report.code, "intercept": report.intercept,
                "decode": (!report.intercepted()).then_some(report.decode),
                "hit": report.intercepted(), "miss": report.missed()
            }));
                    json!({ "round": i + 1, "stations": stations })
                })
                .collect();
        let mut public =
            json!({ "summary": self.summary(), "stations": stations, "history": logs });
        if self.stage == Stage::Over {
            public["keywords"] = json!(self.teams.each_ref().map(|t| &t.words));
            public["outcome"] = json!(self.outcome);
            if self.teams[0].finals.draft.is_some() {
                public["final_guesses"] = json!(self.teams.each_ref().map(|t| &t.finals.draft));
                public["final_hits"] = json!(SIDES.map(|t| self.final_hits(t)));
            }
        }
        if self.history.is_empty() {
            public.as_object_mut().unwrap().remove("history");
        }
        public
    }

    fn private_team(&self, t: usize, see_code: bool) -> Value {
        let team = &self.teams[t];
        let mut data = json!({
            "station": t, "keywords": team.words,
            "code": (self.live() && see_code).then_some(team.code),
            "own_clues": (self.round == 1 && self.live()).then_some(team.clues.as_ref()).flatten(),
            "decode": team.guesses.draft, "intercept": team.intercepts.draft,
            "final_guess": team.finals.draft,
            "past_decodes": self.history.iter().map(|r| r[t].decode).collect::<Vec<_>>()
        });
        data.as_object_mut().unwrap().retain(|key, value| {
            !value.is_null()
                && !(matches!(key.as_str(), "past_decodes") && value.as_array().is_some_and(|a| a.is_empty()))
        });
        data
    }

    fn private_state(&self, access: Access) -> Value {
        match access {
            Access::Player(i, t) => self.private_team(t, self.teams[t].encoder() == i),
            Access::Director if self.stage != Stage::Setup => {
                json!({"stations":SIDES.map(|t|self.private_team(t,true))})
            }
            _ => json!({}),
        }
    }

    /// 生成席位或只读观众可见的监听簿、词板与标准桌面操作。
    pub fn project(&self, viewer: &ViewerContext) -> ProjectedView {
        let access = self.access(viewer);
        let mut allowed = Vec::new();
        let mut zones = self.stations();
        if viewer.access == ViewerAccess::Player {
            if self.stage == Stage::Setup && self.seat(&viewer.viewer_id) == Some(0) {
                allowed.push(offer("start_seated", "按座次交错分队", &[], json!({})));
                allowed.push(offer("start_random", "随机均分两队", &[], json!({})));
            } else if let Access::Player(i, t) = access
                && let Some(task) = self.task(i, t)
            {
                self.controls(t, task, &mut allowed, &mut zones);
                if self.teams[t].may_discuss(i, task) {
                    let mut chat = offer(
                        "private_chat",
                        "队内讨论",
                        &["content"],
                        json!({"content":{"title":"队内意见","type":"string","minLength":1,"maxLength":200}}),
                    );
                    chat.payload_schema["x-channel"] = json!("team");
                    allowed.push(chat);
                }
            }
        }
        let mut ui = vec![UiDirective::TableScene {
            seats: self.table_seats(access),
            zones,
            center_note: None,
        }];
        let cards = self.logbook(access);
        if !cards.is_empty() {
            let logbook = UiDirective::ClueCardGrid { cards };
            ui.push(if allowed.is_empty() {
                logbook
            } else {
                // 监听簿的位置保持稳定，操作栏收起后仍保留玩家的筛选和阅读状态。
                UiDirective::Row {
                    children: vec![logbook, UiDirective::ActionBar],
                }
            });
        } else if !allowed.is_empty() {
            ui.push(UiDirective::ActionBar);
        }
        let secrets = match access {
            Access::Player(i, t) => self.drawer(t, i == self.teams[t].encoder()),
            Access::Director if self.stage != Stage::Setup => SIDES
                .into_iter()
                .flat_map(|t| self.drawer(t, true))
                .collect(),
            _ => Vec::new(),
        };
        if !secrets.is_empty() {
            ui.push(UiDirective::SecretDrawer {
                entries: secrets,
                press_to_reveal: true,
            });
        }
        let phase = self.phase();
        ProjectedView {
            room_id: self.room.clone(),
            viewer_id: viewer.viewer_id.clone(),
            phase: phase.name,
            phase_seq: 0,
            round_num: phase.round_num,
            floor_mode: phase.floor_mode,
            active_speaker_id: phase.active_speaker_id,
            players: self.seats.clone(),
            public_state: self.public_state(),
            private_state: self.private_state(access),
            allowed_actions: allowed,
            ui_directives: ui,
        }
    }

    fn drawer(&self, t: usize, see_code: bool) -> Vec<SecretEntry> {
        let team = &self.teams[t];
        let mut entries = vec![SecretEntry {
            label: format!("{}词板", NAMES[t]),
            content: numbered(&team.words),
            asset_id: Some(format!("{}-station", IDS[t])),
        }];
        if self.live() && see_code {
            entries.push(SecretEntry {
                label: "本轮代码盘".into(),
                content: format!("{}　按此顺序给线索", digits(team.code)),
                asset_id: Some(code_asset(t, team.code)),
            });
        }
        if let Some(clues) = &team.clues
            && self.live()
        {
            entries.push(SecretEntry {
                label: "本队本轮电报".into(),
                content: numbered(clues),
                asset_id: None,
            });
        }
        for (label, draft) in [
            ("队内解密提案", team.guesses.draft),
            ("队内拦截提案", team.intercepts.draft),
        ] {
            if let Some(code) = draft {
                entries.push(SecretEntry {
                    label: label.into(),
                    content: digits(code),
                    asset_id: None,
                });
            }
        }
        if let Some(guess) = &team.finals.draft {
            entries.push(SecretEntry {
                label: "队内决胜提案".into(),
                content: numbered(guess),
                asset_id: None,
            });
        }
        entries
    }

    /// 按关键词编号纵向归档，便于从同号旧线索推断新电报。
    fn logbook(&self, access: Access) -> Vec<ClueCard> {
        let mut cards = Vec::new();
        for t in SIDES {
            if let Some(text) = self.readable_clues(t, access) {
                cards.push(note(
                    format!("live-{t}"),
                    format!("第 {} 轮 · {}电报", self.round, NAMES[t]),
                    numbered(text),
                    true,
                ));
            }
        }
        for t in SIDES {
            if !self.history.is_empty() {
                let columns: [String; 4] = core::array::from_fn(|slot| {
                    let matches: Vec<_> = self
                        .history
                        .iter()
                        .enumerate()
                        .flat_map(|(round, log)| {
                            let entry = &log[t];
                            entry
                                .code
                                .iter()
                                .zip(&entry.clues)
                                .filter(move |(n, _)| **n == slot as u8 + 1)
                                .map(move |(_, clue)| {
                                    format!("{}（第{}轮）", signal(clue), round + 1)
                                })
                        })
                        .collect();
                    if matches.is_empty() {
                        "暂无".into()
                    } else {
                        matches.join("、")
                    }
                });
                cards.push(note(
                    format!("archive-{t}"),
                    format!("{}监听簿 · 按号码查线索", NAMES[t]),
                    numbered(&columns),
                    false,
                ));
            }
        }
        for (i, log) in self.history.iter().enumerate().rev() {
            let lines = SIDES.map(|t| {
                let r = &log[t];
                let own = matches!(access,Access::Player(_,s) if s==t)
                    || matches!(access, Access::Director);
                let decipher = if r.intercepted() && !own {
                    "拦截命中，免判解密".into()
                } else {
                    format!(
                        "解密 {}{}",
                        digits(r.decode),
                        if r.missed() { "（失误）" } else { "" }
                    )
                };
                let intercepted = r.intercept.map_or_else(
                    || "首轮免拦截".into(),
                    |n| {
                        format!(
                            "对方拦截 {}（{}）",
                            digits(n),
                            if r.intercepted() { "命中" } else { "未中" }
                        )
                    },
                );
                format!(
                    "{} {} · {decipher} · {intercepted}",
                    NAMES[t],
                    digits(r.code)
                )
            });
            cards.push(note(
                format!("round-{i}"),
                format!("第 {} 轮译电记录", i + 1),
                lines.join("；"),
                false,
            ));
        }
        if self.stage == Stage::Over {
            for t in SIDES {
                cards.push(note(
                    format!("open-{t}"),
                    format!("{}关键词", NAMES[t]),
                    numbered(&self.teams[t].words),
                    true,
                ));
                if let Some(words) = &self.teams[t].finals.draft {
                    cards.push(note(
                        format!("final-{t}"),
                        format!("{}决胜猜词 · 命中 {} 项", NAMES[t], self.final_hits(t)),
                        numbered(words),
                        false,
                    ));
                }
            }
        }
        cards
    }

    fn table_seats(&self, access: Access) -> Vec<TableSeat> {
        self.seats
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let mut badges = Vec::new();
                let mut status = String::new();
                let mut back = None;
                if let Some(t) = self.team_of(i) {
                    let team = &self.teams[t];
                    status = NAMES[t].into();
                    if self.live() && team.encoder() == i {
                        badges.push(TableBadge {
                            label: "加密员".into(),
                            tone: BadgeTone::Accent,
                        });
                        back = Some(format!("{}-back", IDS[t]));
                    }
                    if (matches!(access,Access::Player(_,s) if s==t)
                        || matches!(access, Access::Director))
                        && self.task(i, t).is_some()
                    {
                        badges.push(TableBadge {
                            label: "待提交".into(),
                            tone: BadgeTone::Neutral,
                        });
                    }
                }
                TableSeat {
                    actor_id: p.actor_id.clone(),
                    status,
                    badges,
                    dimmed: false,
                    concealed: u32::from(back.is_some()),
                    back_asset: back,
                    token_asset: None,
                    shown: vec![],
                    tokens: None,
                }
            })
            .collect()
    }

    fn stations(&self) -> Vec<TableZone> {
        SIDES
            .map(|t| {
                let mut station = zone(IDS[t], TableSlot::Center, NAMES[t]);
                let team = &self.teams[t];
                let mut disk = if let Some(log) = self.history.last() {
                    card(
                        code_asset(t, log[t].code),
                        format!("第 {} 轮 · {}", self.history.len(), digits(log[t].code)),
                    )
                } else {
                    let mut c = card(format!("{}-back", IDS[t]), format!("{}代码盘", NAMES[t]));
                    c.face_down = true;
                    c
                };
                disk.instance_id = Some(format!("archive-{}", IDS[t]));
                station.cards.push(disk);
                let mut tokens = vec![];
                for (id, label, count) in [
                    ("interception", "拦截成功", team.hits),
                    ("miss", "解密失误", team.misses),
                ] {
                    if count > 0 {
                        tokens.push(TableToken {
                            instance_id: Some(format!("{}-{id}", IDS[t])),
                            asset_id: id.into(),
                            label: label.into(),
                            count: Some(count.into()),
                        });
                    }
                }
                station.tokens = Some(tokens);
                station
            })
            .into()
    }

    fn controls(
        &self,
        t: usize,
        task: Stage,
        actions: &mut Vec<AllowedAction>,
        zones: &mut Vec<TableZone>,
    ) {
        let team = &self.teams[t];
        match task {
            Stage::Encrypt => {
                actions.push(text_offer("send", "发出三条线索", 3, self.round));
                actions.push(offer("silence", "漏报（发送空电报）", &[], json!({})));
            }
            Stage::Decode | Stage::Intercept => {
                let decode = task == Stage::Decode;
                let (kind, label, sign, ballot, source) = if decode {
                    ("decode", "本队解密", "sign_decode", &team.guesses, t)
                } else {
                    (
                        "intercept",
                        "拦截对方",
                        "sign_intercept",
                        &team.intercepts,
                        1 - t,
                    )
                };
                if let Some(draft) = ballot.draft {
                    sign_offer(
                        actions,
                        zones,
                        sign,
                        ballot.revision,
                        code_asset(source, draft),
                        format!("签认 {}", digits(draft)),
                    );
                }
                let mut props = json!({});
                for (i, key) in FIELDS[..3].iter().enumerate() {
                    props[*key] = json!({"title":format!("第 {} 条线索的编号",i+1),"type":"integer","enum":[1,2,3,4],"default":i+1});
                }
                actions.push(offer(kind, label, &FIELDS[..3], props));
                let clues = self.teams[source].clues.as_ref().expect("译码阶段已有线索");
                for (i, &field) in FIELDS[..3].iter().enumerate() {
                    let mut z = zone(
                        field,
                        TableSlot::Choices,
                        &format!("第 {} 条 · {}", i + 1, signal(&clues[i])),
                    );
                    // 第一排随时可选；选定第一位后才展开后两排。
                    if i > 0 {
                        z.when_field = Some(field.into());
                    }
                    for n in 1..=4 {
                        let mut c = card(format!("dial-{n}"), format!("{}号", n));
                        let mut choose = pick(kind, field, json!(n));
                        choose.primary = i == 0;
                        if i == 0 {
                            choose.requires = vec!["second".into(), "third".into()];
                            choose.hint = Some("再为第二、第三条线索各选一个不同的号码".into());
                        }
                        c.pick = Some(choose);
                        z.cards.push(c);
                    }
                    zones.push(z);
                }
            }
            Stage::Final => {
                if let Some(draft) = &team.finals.draft {
                    sign_offer(
                        actions,
                        zones,
                        "sign_final",
                        team.finals.revision,
                        format!("{}-back", IDS[t]),
                        format!("签认 · {}", numbered(draft)),
                    );
                }
                actions.push(text_offer("final_words", "按顺序猜对方四个关键词", 4, self.round));
                actions.push(offer("pass_final", "提议四栏弃猜", &[], json!({})));
            }
            _ => {}
        }
    }
}

fn signal(text: &str) -> &str {
    if text.is_empty() { "—" } else { text }
}
fn numbered<const N: usize>(words: &[String; N]) -> String {
    words
        .iter()
        .enumerate()
        .map(|(n, w)| format!("{}．{}", n + 1, signal(w)))
        .collect::<Vec<_>>()
        .join("　")
}
fn note(id: String, title: String, content: String, highlighted: bool) -> ClueCard {
    ClueCard {
        id,
        title,
        content,
        highlighted,
        share_action: None,
    }
}
fn zone(id: &str, slot: TableSlot, label: &str) -> TableZone {
    TableZone {
        id: id.into(),
        slot,
        label: label.into(),
        when_field: None,
        count: None,
        order_field: None,
        cards: vec![],
        drops: None,
        tokens: None,
    }
}
fn card(asset_id: String, alt: String) -> TableCard {
    TableCard {
        instance_id: None,
        asset_id,
        caption: Some(alt.clone()),
        alt,
        detail: None,
        detail_placement: None,
        face_down: false,
        pick: None,
    }
}
fn pick(kind: &str, field: &str, value: Value) -> TablePick {
    TablePick {
        action_type: kind.into(),
        field: field.into(),
        value,
        requires: vec![],
        target_ids: vec![],
        primary: true,
        await_drop: None,
        hint: None,
        confirm: Some(true),
    }
}
fn offer(kind: &str, label: &str, required: &[&str], properties: Value) -> AllowedAction {
    AllowedAction {
        action_type: kind.into(),
        label: label.into(),
        payload_schema: json!({"type":"object","properties":properties,"required":required,"additionalProperties":false}),
    }
}
fn text_offer(kind: &str, label: &str, count: usize, round: u32) -> AllowedAction {
    let mut props = json!({});
    for (i, key) in FIELDS[..count].iter().enumerate() {
        let title = if count == 3 {
            format!("第 {} 条线索", i + 1)
        } else {
            format!("对方 {} 号词", i + 1)
        };
        // 示例只展示不同栏位的写法，不预填答案，也不读取词板或代码。
        let examples = [
            ["风铃", "山巅", "潮汐", "茶园"], ["薄暮", "雪松", "琴键", "钟楼"],
            ["麦浪", "灯塔", "贝壳", "星河"], ["木桥", "墨迹", "砂糖", "鼓点"],
            ["雨伞", "沙丘", "航班", "舞台"], ["窗花", "羽毛", "车票", "溪流"],
            ["邮戳", "钟声", "远帆", "落叶"], ["纸鸢", "花瓣", "晨曦", "雪橇"],
        ];
        let example = examples[round.saturating_sub(1) as usize % examples.len()][i];
        props[*key] = json!({"title":title,"type":"string","minLength":1,"maxLength":48,"examples":[example]});
    }
    offer(kind, label, &FIELDS[..count], props)
}
fn sign_offer(
    actions: &mut Vec<AllowedAction>,
    zones: &mut Vec<TableZone>,
    kind: &str,
    revision: u32,
    asset: String,
    label: String,
) {
    actions.push(offer(
        kind,
        &label,
        &["revision"],
        json!({"revision":{"title":"提案版本","type":"integer","enum":[revision]}}),
    ));
    let mut z = zone("proposal", TableSlot::Hand, "队内待签提案");
    let mut c = card(asset, label);
    c.pick = Some(pick(kind, "revision", json!(revision)));
    z.cards.push(c);
    zones.push(z);
}
