//! 以实际动作驱动双台签认与揭码，并比较同一局面在参战、观战和复盘视角的全部输出。

use super::*;
use crate::{actions::action, state::*};
use serde_json::json;
use std::collections::BTreeSet;

struct Stream(u64);
impl PluginRng for Stream {
    fn next_u64(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 ^ (self.0 >> 31)
    }
}

fn input(n: usize) -> InitGameInput {
    InitGameInput {
        room_id: "test-room".into(),
        config: json!({}),
        rng_seed: 0,
        players: (1..=n)
            .map(|i| RoomPlayer {
                id: format!("p{i}"),
                seat_no: i as u32,
                display_name: format!("席位{i}"),
                player_type: PlayerType::LocalHuman,
            })
            .collect(),
    }
}
fn setup(n: usize, seed: u64, random: bool) -> (Board, Stream) {
    let mut rng = Stream(seed);
    let mut request = input(n);
    request.config = json!({"team_mode": if random { "random" } else { "seated" }});
    let init = Decrypto.init_game(request, &mut rng).unwrap();
    let b = Board::load(init.state.data).unwrap();
    (b, rng)
}
fn submit_as(b: &mut Board, who: &str, a: GameAction, rng: &mut Stream) -> Vec<NewEvent> {
    let c = b
        .parse(who, &a)
        .unwrap_or_else(|reason| panic!("{who} {}: {}", a.action_type, reason.message));
    b.apply(c, who, rng)
}
fn send_by(b: &mut Board, t: usize, a: GameAction, rng: &mut Stream) -> Vec<NewEvent> {
    let who = b.seats[b.teams[t].encoder()].actor_id.clone();
    submit_as(b, &who, a, rng)
}
fn signal(text: [&str; 3]) -> GameAction {
    action(
        "send",
        json!({"first":text[0],"second":text[1],"third":text[2]}),
    )
}
fn guess(stage: Stage, [a, b, c]: Code) -> GameAction {
    action(stage.id(), json!({"first":a,"second":b,"third":c}))
}
fn viewer(who: &str, access: ViewerAccess) -> ViewerContext {
    ViewerContext {
        viewer_id: who.into(),
        access,
        role_id: None,
        team_id: None,
    }
}
fn wire(events: &[NewEvent]) -> Vec<GameEvent> {
    events
        .iter()
        .enumerate()
        .map(|(i, e)| GameEvent {
            seq: i as u64 + 7,
            event_type: e.event_type.clone(),
            actor_id: e.actor_id.clone(),
            payload: e.payload.clone(),
            visibility: e.visibility.clone(),
            created_at_ms: 0,
        })
        .collect()
}
fn wrong([a, b, c]: Code) -> Code {
    [b, a, c]
}
fn fill_ballot(b: &mut Board, t: usize, stage: Stage, proposal: GameAction, rng: &mut Stream) {
    let round = b.round;
    while b.round == round
        && b.stage != Stage::Over
        && let Some(i) = b.teams[t].next_signer(stage)
    {
        assert_eq!(b.task(i, t), Some(stage));
        let who = b.seats[i].actor_id.clone();
        submit_as(b, &who, proposal.clone(), rng);
        if b.stage == Stage::Final && stage != Stage::Final {
            break;
        }
    }
}

#[test]
fn accepts_only_valid_seats_and_discards_gm_before_validation() {
    for n in [3, 11] {
        assert!(Decrypto.init_game(input(n), &mut Stream(1)).is_err());
    }
    let mut valid = input(4);
    valid.players.reverse();
    valid.players.push(RoomPlayer {
        id: String::new(),
        seat_no: 0,
        display_name: String::new(),
        player_type: PlayerType::Gm,
    });
    let board = Board::load(
        Decrypto
            .init_game(valid, &mut Stream(1))
            .unwrap()
            .state
            .data,
    )
    .unwrap();
    assert_eq!(board.seats.len(), 4);
    assert_eq!(board.round, 1);
    for defect in 0..5 {
        let mut bad = input(4);
        match defect {
            0 => bad.players[2].seat_no = 0,
            1 => bad.players[2].seat_no = 1,
            2 => bad.players[2].id = "p1".into(),
            3 => bad.players[2].display_name = " ".into(),
            _ => bad.players[2].player_type = PlayerType::Npc,
        }
        assert!(Decrypto.init_game(bad, &mut Stream(1)).is_err());
    }
}

#[test]
fn source_inventory_and_seeded_deal_match_seats_words_and_both_code_decks() {
    let words: BTreeSet<_> = WORDS.lines().collect();
    assert_eq!(words.len(), 1342);
    let mut deck = [BTreeSet::new(), BTreeSet::new()];
    for n in 4..=10 {
        for seed in 0..48 {
            let (mut b, mut rng) = setup(n, seed, true);
            let (again, other) = setup(n, seed, true);
            assert_eq!(b, again);
            assert_eq!(rng.0, other.0);
            assert_eq!(
                (b.teams[0].members.len(), b.teams[1].members.len()),
                (n.div_ceil(2), n / 2)
            );
            let selected: BTreeSet<_> = b
                .teams
                .iter()
                .flat_map(|s| s.words.iter().map(String::as_str))
                .collect();
            assert_eq!(selected.len(), 8);
            assert!(selected.is_subset(&words));
            let before = b.teams.each_ref().map(|s| s.encoder_pos);
            for t in SIDES {
                let code = b.teams[t].code;
                assert!(code.iter().all(|d| (1..=4).contains(d)));
                assert_eq!(code.into_iter().collect::<BTreeSet<_>>().len(), 3);
                deck[t].insert(code);
            }
            b.next_round(&mut rng);
            for t in SIDES {
                assert_eq!(
                    b.teams[t].encoder_pos,
                    (before[t] + 1) % b.teams[t].members.len()
                );
            }
        }
    }
    assert_eq!(deck.map(|d| d.len()), [24, 24]);
    let (b, _) = setup(5, 8, false);
    assert_eq!(b.teams[0].members, [0, 2, 4]);
    assert_eq!(b.teams[1].members, [1, 3]);
}

#[test]
fn only_the_encoder_gets_the_disk_and_first_round_clues_stay_in_station() {
    let (mut b, mut rng) = setup(6, 15, false);
    b.teams[0].words = ["黑密药箱", "黑密窗扇", "黑密簧片", "黑密甬道"].map(String::from);
    b.teams[1].words = ["白密竹篮", "白密屋檐", "白密浮标", "白密踏板"].map(String::from);
    b.teams[0].code = [4, 2, 3];
    let encoder = b.seats[b.teams[0].encoder()].actor_id.clone();
    let mate = b.seats[b.teams[0].next_signer(Stage::Decode).unwrap()]
        .actor_id
        .clone();
    let rival = b.seats[b.teams[1].encoder()].actor_id.clone();
    let entitled = viewer(&encoder, ViewerAccess::Player);
    assert_eq!(b.project(&entitled).private_state["code"], json!([4, 2, 3]));
    let mut changed = b.clone();
    changed.teams[0].code = [3, 4, 1];
    for v in [
        viewer(&mate, ViewerAccess::Player),
        viewer(&rival, ViewerAccess::Player),
        viewer(&encoder, ViewerAccess::Spectator),
    ] {
        assert_eq!(b.project(&v), changed.project(&v));
    }
    let waiting = b.project(&viewer(&rival, ViewerAccess::Player));
    let events = send_by(
        &mut b,
        0,
        signal(["隐约的橘灯", "旅客的月台", "温热的邮筒"]),
        &mut rng,
    );
    assert_eq!(b.stage, Stage::Encrypt);
    assert_eq!(waiting.public_state, b.project(&viewer(&rival, ViewerAccess::Player)).public_state);
    assert!(events.iter().all(|e| matches!(e.visibility, VisibilityScope::Teams { .. })));
    assert_eq!(
        b.project(&viewer(&mate, ViewerAccess::Player))
            .allowed_actions[0]
            .action_type,
        "decode"
    );
    let cue = presentation::project(&wire(&events))
        .unwrap()
        .cues
        .remove(0);
    assert_eq!(cue.from, Some(BoardAnchor::seat(&encoder)));
    assert_eq!(cue.to, Some(BoardAnchor::zone("black")));
    assert_eq!(cue.face, Some(CardFace::Down));
    assert!(
        serde_json::to_string(&b.project(&viewer(&mate, ViewerAccess::Player)))
            .unwrap()
            .contains("隐约的橘灯")
    );
    for v in [
        viewer(&rival, ViewerAccess::Player),
        viewer(&encoder, ViewerAccess::Spectator),
        viewer("foreign", ViewerAccess::Player),
    ] {
        let all = json!([b.project(&v), events, cue]).to_string();
        for secret in ["黑密甬道", "隐约的橘灯", "black-423"] {
            assert!(!all.contains(secret), "{secret} 越权");
        }
    }
    let spec = b.project(&viewer(&encoder, ViewerAccess::Spectator));
    assert_eq!(spec.private_state, json!({}));
    assert!(spec.allowed_actions.is_empty());
    assert!(
        spec.ui_directives
            .iter()
            .all(|c| !matches!(c, UiDirective::SecretDrawer { .. }))
    );
    for access in [
        ViewerAccess::AuthorizedReplay,
        ViewerAccess::GameMaster,
        ViewerAccess::AuthorizedSpectator,
    ] {
        let v = b.project(&viewer(&encoder, access));
        assert!(v.allowed_actions.is_empty());
        assert_eq!(v.private_state["stations"][0]["code"], json!([4, 2, 3]));
    }
    assert!(b.project(&entitled).allowed_actions.is_empty());
    assert!(b.parse(&encoder, &guess(Stage::Decode, [4, 2, 3])).is_err());
}

fn assert_valid_layout_tree(view: &ProjectedView) {
    let serialized = serde_json::to_string(view).unwrap();
    assert!(!serialized.contains("\"target_selector\""));
    assert!(!serialized.contains("\"center_note\""));
    let mut layouts = 0usize;
    for directive in &view.ui_directives {
        if let UiDirective::Layout { root } = directive {
            layouts += 1;
            fn walk(node: &LayoutNode, parent_axis: Option<bool>, depth: usize, count: &mut usize) {
                assert!(depth <= 8, "布局深度超过 8 层");
                *count += 1;
                assert!(*count <= 128, "布局节点超过 128 个");
                let props = match node {
                    LayoutNode::Row { props, children, .. } => {
                        assert!(!children.is_empty(), "禁止空的 row 容器");
                        for child in children {
                            walk(child, Some(true), depth + 1, count);
                        }
                        props
                    }
                    LayoutNode::Column { props, children, .. } => {
                        assert!(!children.is_empty(), "禁止空的 column 容器");
                        for child in children {
                            walk(child, Some(false), depth + 1, count);
                        }
                        props
                    }
                    LayoutNode::Item { props, .. } => props,
                };
                if matches!(props.width, Some(LayoutSize::Fr(_))) {
                    assert_eq!(parent_axis, Some(true), "width fr 只允许用于 row 的直接子项");
                }
                if matches!(props.height, Some(LayoutSize::Fr(_))) {
                    assert_eq!(parent_axis, Some(false), "height fr 只允许用于 column 的直接子项");
                }
            }
            let mut count = 0;
            walk(root, None, 1, &mut count);
        }
    }
    assert!(layouts <= 1, "每份投影最多一个顶层 layout");
}

fn find_table_scene(ui: &[UiDirective]) -> Option<(&[TableSeat], &[TableZone])> {
    fn walk(node: &LayoutNode) -> Option<(&[TableSeat], &[TableZone])> {
        match node {
            LayoutNode::Item {
                content: StageComponent::TableScene { seats, zones, .. },
                ..
            } => Some((seats, zones)),
            LayoutNode::Row { children, .. } | LayoutNode::Column { children, .. } => {
                children.iter().find_map(walk)
            }
            _ => None,
        }
    }
    ui.iter().find_map(|d| match d {
        UiDirective::Layout { root } => walk(root),
        _ => None,
    })
}

fn find_clue_cards(ui: &[UiDirective]) -> Option<&[ClueCard]> {
    fn walk(node: &LayoutNode) -> Option<&[ClueCard]> {
        match node {
            LayoutNode::Item {
                content: StageComponent::ClueCardGrid { cards },
                ..
            } => Some(cards),
            LayoutNode::Row { children, .. } | LayoutNode::Column { children, .. } => {
                children.iter().find_map(walk)
            }
            _ => None,
        }
    }
    ui.iter().find_map(|d| match d {
        UiDirective::Layout { root } => walk(root),
        _ => None,
    })
}

#[test]
fn shows_visible_logbook_under_the_table_and_keeps_secrets_separate() {
    use UiDirective::{Layout, SecretDrawer};

    let (mut board, mut rng) = setup(4, 12, false);
    let encoder = &board.seats[board.teams[0].encoder()].actor_id;
    let before = board.project(&viewer(encoder, ViewerAccess::Player));
    assert_valid_layout_tree(&before);
    assert!(matches!(
        before.ui_directives.as_slice(),
        [
            Layout {
                root: LayoutNode::Item {
                    content: StageComponent::TableScene { .. },
                    ..
                }
            },
            SecretDrawer { .. }
        ]
    ));
    assert!(find_clue_cards(&before.ui_directives).is_none());
    let layout = |v: &ProjectedView| serde_json::to_string(&v.ui_directives[0]).unwrap();
    assert!(layout(&before).contains("按住看词板与代码盘"));
    let teammate = board.teams[0].members.iter().copied().find(|i| *i != board.teams[0].encoder()).unwrap();
    let team_view = board.project(&viewer(&board.seats[teammate].actor_id, ViewerAccess::Player));
    assert!(layout(&team_view).contains("按住看本队词板"));
    assert!(!layout(&team_view).contains("按住看词板与代码盘"));
    assert!(!layout(&board.project(&viewer(encoder, ViewerAccess::Spectator))).contains("工具箱"));

    send_by(&mut board, 0, signal(["纸灯笼", "山脊", "柳叶"]), &mut rng);
    let decoder = board.teams[0].next_signer(Stage::Decode).unwrap();
    let decoder_viewer = viewer(&board.seats[decoder].actor_id, ViewerAccess::Player);
    let view = board.project(&decoder_viewer);
    assert_valid_layout_tree(&view);
    assert!(matches!(
        view.ui_directives.as_slice(),
        [Layout { root: LayoutNode::Row { children, .. } }, SecretDrawer { .. }] if children.len() == 2
    ));
    let cards = find_clue_cards(&view.ui_directives).expect("译码席应在布局中看到监听簿");
    assert_eq!(cards.len(), 1);
    assert!(!view.allowed_actions.is_empty());

    submit_as(
        &mut board,
        &decoder_viewer.viewer_id,
        guess(Stage::Decode, [1, 2, 3]),
        &mut rng,
    );
    let waiting = board.project(&decoder_viewer);
    assert_valid_layout_tree(&waiting);
    let waiting_cards = find_clue_cards(&waiting.ui_directives).unwrap();
    assert_eq!(waiting_cards.len(), 1);
    assert_eq!(waiting_cards[0].id, "live-0");
    assert!(matches!(waiting.ui_directives.last(), Some(SecretDrawer { .. })));

    let spectator = board.project(&viewer("spectator", ViewerAccess::Spectator));
    assert_valid_layout_tree(&spectator);
    assert!(matches!(
        spectator.ui_directives.as_slice(),
        [Layout {
            root: LayoutNode::Item {
                content: StageComponent::TableScene { .. },
                ..
            }
        }]
    ));
    let replay = board.project(&viewer("replay", ViewerAccess::AuthorizedReplay));
    assert_valid_layout_tree(&replay);
    assert!(matches!(
        replay.ui_directives.as_slice(),
        [Layout { root: LayoutNode::Row { .. } }, SecretDrawer { .. }]
    ));
    assert!(replay.allowed_actions.is_empty());
}

#[test]
fn rejects_duplicate_or_reused_clues_and_malformed_or_out_of_turn_votes() {
    let (mut b, mut rng) = setup(5, 77, false);
    let who = b.seats[b.teams[0].encoder()].actor_id.clone();
    let own = b.teams[0].words[0].clone();
    for a in [
        signal(["乙", " 乙", "丙"]),
        signal([&own, "乙", "丙"]),
        signal(["", "乙", "丙"]),
        signal([&"字".repeat(49), "乙", "丙"]),
        action("send", json!({"first":2,"second":"乙","third":"丙"})),
        action("silence", json!({"first":"伪造字段"})),
    ] {
        assert!(b.parse(&who, &a).is_err());
    }
    let mut prior = b.clone();
    prior.history.push(SIDES.map(|_| Transmission {
        clues: ["使用过的线索", "旧乙", "旧丙"].map(String::from),
        code: [1, 2, 3],
        decode: [1, 2, 3],
        intercept: None,
    }));
    assert!(
        prior
            .parse(&who, &signal(["甲", "使用过的线索", "丙"]))
            .is_err()
    );
    send_by(&mut b, 0, action("silence", json!({})), &mut rng);
    let voter = b.seats[b.teams[0].next_signer(Stage::Decode).unwrap()]
        .actor_id
        .clone();
    for a in [
        guess(Stage::Decode, [1, 1, 3]),
        guess(Stage::Decode, [4, 3, 0]),
        guess(Stage::Intercept, [1, 2, 3]),
        action("decode", json!({"first":1,"second":"2","third":3})),
        action("decode", json!({"first":1,"second":2})),
    ] {
        assert!(b.parse(&voter, &a).is_err());
    }
    assert!(
        b.parse("intruder", &guess(Stage::Decode, [1, 2, 3]))
            .is_err()
    );
}

#[test]
fn amendments_cancel_signatures_and_both_radios_must_seal_before_reveal() {
    let (mut b, mut rng) = setup(8, 21, false);
    for t in SIDES {
        send_by(&mut b, t, action("silence", json!({})), &mut rng);
    }
    let mut voters = vec![];
    for code in [[1, 2, 3], [1, 2, 3], [3, 1, 4]] {
        let i = b.teams[0].next_signer(Stage::Decode).unwrap();
        let who = b.seats[i].actor_id.clone();
        voters.push(i);
        submit_as(&mut b, &who, guess(Stage::Decode, code), &mut rng);
    }
    assert_eq!(b.teams[0].guesses.signed, [voters[2]]);
    let who = b.seats[voters[0]].actor_id.clone();
    assert!(
        b.parse(&who, &action("sign_decode", json!({"revision":1})))
            .is_err()
    );
    let rival = viewer(
        &b.seats[b.teams[1].members[0]].actor_id,
        ViewerAccess::Player,
    );
    let mut different = b.clone();
    different.teams[0].guesses.draft = Some([2, 4, 1]);
    assert_eq!(b.project(&rival), different.project(&rival));
    let sign = action("sign_decode", json!({"revision":2}));
    for &i in &voters[..2] {
        let id = b.seats[i].actor_id.clone();
        submit_as(&mut b, &id, sign.clone(), &mut rng);
    }
    assert!(b.history.is_empty());
    assert!(b.teams[0].next_signer(Stage::Decode).is_none());
    fill_ballot(
        &mut b,
        1,
        Stage::Decode,
        guess(Stage::Decode, [1, 2, 3]),
        &mut rng,
    );
    assert_eq!(b.history.len(), 1);
    assert_eq!(b.stage, Stage::Encrypt);
    assert_eq!(b.round, 2);
    send_by(
        &mut b,
        0,
        signal(["拦截样本甲", "拦截样本乙", "拦截样本丙"]),
        &mut rng,
    );
    let interceptor = *b.teams[1]
        .members
        .iter()
        .find(|&&i| b.task(i, 1) == Some(Stage::Intercept))
        .unwrap();
    assert_eq!(b.task(interceptor, 1), Some(Stage::Intercept));
    let v = b.project(&viewer(
        &b.seats[interceptor].actor_id,
        ViewerAccess::Player,
    ));
    assert_eq!(v.public_state["stations"][0]["clues"][0], "拦截样本甲");
    assert_valid_layout_tree(&v);
    let (_, zones) = find_table_scene(&v.ui_directives).expect("缺少牌桌");
    for (field, n) in [("first", 1), ("second", 2), ("third", 3)] {
        let z = zones.iter().find(|z| z.id == field).unwrap();
        assert_eq!(z.cards[n - 1].value, Some(json!(n)));
    }
}

#[test]
fn interception_precedes_miscommunication_and_hides_the_skipped_decode() {
    let (mut b, mut rng) = setup(4, 4, false);
    b.round = 2;
    b.teams[0].code = [4, 1, 2];
    b.teams[1].code = [2, 3, 1];
    for t in SIDES {
        send_by(&mut b, t, action("silence", json!({})), &mut rng);
    }
    for t in SIDES {
        let a = guess(Stage::Decode, wrong(b.teams[t].code));
        fill_ballot(&mut b, t, Stage::Decode, a, &mut rng);
    }
    for t in SIDES {
        let code = b.teams[1 - t].code;
        let a = guess(Stage::Intercept, if t == 1 { code } else { wrong(code) });
        fill_ballot(&mut b, t, Stage::Intercept, a, &mut rng);
    }
    assert_eq!(
        (
            b.teams[0].hits,
            b.teams[0].misses,
            b.teams[1].hits,
            b.teams[1].misses
        ),
        (0, 0, 1, 1)
    );
    let public = b
        .project(&viewer("spectator", ViewerAccess::Spectator))
        .public_state;
    assert!(public["history"][0]["stations"][0]["decode"].is_null());
    assert_eq!(
        public["history"][0]["stations"][1]["decode"],
        json!([3, 2, 1])
    );
    assert_eq!(
        public["history"][0]["stations"][0]["code"],
        json!([4, 1, 2])
    );
}

#[test]
fn eight_rounds_and_four_word_tiebreak_require_consensus_and_exact_positions() {
    let (mut b, mut rng) = setup(6, 44, false);
    for round in 1..=8 {
        assert_eq!(b.round, round);
        for t in SIDES {
            send_by(&mut b, t, action("silence", json!({})), &mut rng);
        }
        for t in SIDES {
            let a = guess(Stage::Decode, b.teams[t].code);
            fill_ballot(&mut b, t, Stage::Decode, a, &mut rng);
        }
        if round > 1 {
            for t in SIDES {
                let a = guess(Stage::Intercept, wrong(b.teams[1 - t].code));
                fill_ballot(&mut b, t, Stage::Intercept, a, &mut rng);
            }
        }
    }
    assert_eq!(b.stage, Stage::Final);
    assert!(b.outcome.is_none());
    assert_eq!(b.history.len(), 8);
    let mut draw = b.clone();
    let pass = action("pass_final", json!({}));
    for t in SIDES {
        fill_ballot(&mut draw, t, Stage::Final, pass.clone(), &mut rng);
    }
    assert!(draw.outcome.unwrap().winner_ids.is_empty());
    for t in SIDES {
        let mut w = b.teams[1 - t].words.clone();
        if t == 1 {
            w.swap(1, 3);
        }
        let proposal = action(
            "final_words",
            json!({"first":w[0],"second":w[1],"third":w[2],"fourth":w[3]}),
        );
        fill_ballot(&mut b, t, Stage::Final, proposal, &mut rng);
        if t == 0 {
            let public = b
                .project(&viewer("spectator", ViewerAccess::Spectator))
                .public_state;
            assert!(public.get("keywords").is_none());
            assert!(public.get("final_guesses").is_none());
            assert!(b.outcome.is_none());
        }
    }
    assert_eq!(b.stage, Stage::Over);
    assert_eq!(b.outcome.as_ref().unwrap().winning_teams, ["black"]);
    assert_eq!(b.outcome.as_ref().unwrap().winner_ids, ["p1", "p3", "p5"]);
    assert_eq!(
        b.project(&viewer("spectator", ViewerAccess::Spectator))
            .public_state["final_hits"],
        json!([4, 2])
    );
    assert!(
        b.project(&viewer("p1", ViewerAccess::Player))
            .allowed_actions
            .is_empty()
    );
}

#[test]
fn thresholds_and_conflicting_end_conditions_use_the_script_order() {
    fn settle(round: u32, initial: [(u8, u8); 2], hits: [bool; 2], correct: [bool; 2]) -> Board {
        let (mut b, mut rng) = setup(4, 90, false);
        b.round = round;
        for t in SIDES {
            let enemy = b.teams[1 - t].code;
            let team = &mut b.teams[t];
            team.hits = initial[t].0;
            team.misses = initial[t].1;
            team.clues = Some(Default::default());
            team.guesses.draft = Some(if correct[t] {
                team.code
            } else {
                wrong(team.code)
            });
            team.intercepts.draft = Some(if hits[t] { enemy } else { wrong(enemy) });
        }
        b.resolve_round(&mut rng);
        b
    }
    assert_eq!(
        settle(3, [(1, 0), (0, 0)], [true, false], [true, true])
            .outcome
            .unwrap()
            .winning_teams,
        ["black"]
    );
    assert_eq!(
        settle(2, [(0, 1), (0, 0)], [false, false], [false, true])
            .outcome
            .unwrap()
            .winning_teams,
        ["white"]
    );
    assert_eq!(
        settle(3, [(1, 1), (1, 0)], [true, true], [true, true])
            .outcome
            .unwrap()
            .winning_teams,
        ["white"]
    );
    assert_eq!(
        settle(3, [(0, 1), (0, 1)], [false, false], [false, false]).stage,
        Stage::Final
    );
    assert_eq!(
        settle(8, [(1, 1), (1, 0)], [false, false], [true, true])
            .outcome
            .unwrap()
            .winning_teams,
        ["white"]
    );
}

#[test]
fn abi_fallback_terminates_for_every_count_and_resumes_from_serialized_state() {
    for n in 4..=10 {
        let mut rng = Stream(n as u64);
        let mut state = Decrypto.init_game(input(n), &mut rng).unwrap().state;
        let mut steps = 0;
        while Decrypto
            .check_victory(CheckVictoryInput {
                state: state.data.clone(),
            })
            .unwrap()
            .is_none()
        {
            assert!(steps < 170, "兜底未收敛");
            steps += 1;
            let (actor, a) = (1..=n)
                .find_map(|i| {
                    let id = format!("p{i}");
                    Decrypto
                        .get_fallback_action(FallbackActionInput {
                            state: state.clone(),
                            actor_id: id.clone(),
                        })
                        .unwrap()
                        .map(|a| (id, a))
                })
                .expect("应有可推进的席位");
            let validated = Decrypto
                .validate_action(ValidateActionInput {
                    state: state.data.clone(),
                    actor_id: actor.clone(),
                    action: a.clone(),
                })
                .unwrap();
            assert_eq!(validated, ValidationResult::Valid);
            let input = ApplyActionInput {
                state,
                actor_id: actor,
                action: a,
            };
            let mut fork = Stream(rng.0);
            let right = Decrypto.apply_action(input.clone(), &mut fork).unwrap();
            let left = Decrypto.apply_action(input, &mut rng).unwrap();
            assert_eq!(left, right);
            assert_eq!(rng.0, fork.0);
            state = serde_json::from_slice(&serde_json::to_vec(&left.state).unwrap()).unwrap();
        }
    }
}

#[test]
fn eligible_teammates_discuss_and_vote_in_any_order_without_broadcasting() {
    let (mut b, mut rng) = setup(8, 91, false);
    for t in SIDES {
        send_by(&mut b, t, action("silence", json!({})), &mut rng);
    }
    let voters: Vec<_> = b.teams[0]
        .members
        .iter()
        .copied()
        .filter(|&i| i != b.teams[0].encoder())
        .collect();
    let late = b.seats[*voters.last().unwrap()].actor_id.clone();
    let first = b.seats[voters[0]].actor_id.clone();
    let encoder = b.seats[b.teams[0].encoder()].actor_id.clone();
    let note = action("private_chat", json!({"content":"我认为末位对应第三个词"}));
    assert!(b.parse(&encoder, &note).is_err());
    let seen = b.project(&viewer(&late, ViewerAccess::Player));
    assert!(
        seen.allowed_actions
            .iter()
            .any(|a| a.action_type == "private_chat" && a.payload_schema["x-channel"] == "team")
    );
    let rival = viewer(
        &b.seats[b.teams[1].members[0]].actor_id,
        ViewerAccess::Player,
    );
    let original = b.project(&rival);
    let events = submit_as(&mut b, &late, note.clone(), &mut rng);
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].visibility,
        VisibilityScope::Teams {
            targets: vec!["black".into()]
        }
    );
    assert_eq!(events[0].payload["content"], "我认为末位对应第三个词");
    assert!(presentation::project(&wire(&events)).is_none());
    assert_eq!(b.project(&rival), original);
    assert!(b.parse(&late, &note).is_err());
    assert!(b.teams[0].guesses.signed.is_empty());
    submit_as(&mut b, &late, guess(Stage::Decode, [1, 2, 3]), &mut rng);
    assert!(
        b.parse(&late, &action("sign_decode", json!({"revision":1})))
            .is_err()
    );
    submit_as(&mut b, &first, guess(Stage::Decode, [3, 2, 4]), &mut rng);
    assert!(b.parse(&late, &note).is_ok());
    b.round = 2;
    assert_eq!(b.task(b.teams[0].encoder(), 0), Some(Stage::Intercept));
    assert!(b.parse(&encoder, &note).is_err());
}

#[test]
fn room_assignment_routes_private_keywords_to_the_actual_team() {
    for random in [false, true] {
        let (board, _) = setup(7, 45, random);
        let state = board.snapshot().unwrap();
        for (i, seat) in board.seats.iter().enumerate() {
            let team = board.team_of(i).unwrap();
            if !random { assert_eq!(team, i % 2); }
            assert_eq!(state.identities[&seat.actor_id].team_id.as_deref(), Some(IDS[team]));
            assert_eq!(board.project(&viewer(&seat.actor_id, ViewerAccess::Player)).private_state["keywords"], json!(board.teams[team].words));
        }
    }
}

#[test]
fn schema_1_3_layout_tree_covers_all_phases_and_endgame_viewers() {
    let (mut b, mut rng) = setup(4, 33, false);
    for round in 1..=8 {
        for v in [
            viewer("p1", ViewerAccess::Player),
            viewer("p2", ViewerAccess::Player),
            viewer("spec", ViewerAccess::Spectator),
            viewer("replay", ViewerAccess::AuthorizedReplay),
        ] {
            let projected = b.project(&v);
            assert_valid_layout_tree(&projected);
            assert!(find_table_scene(&projected.ui_directives).is_some());
            assert!(projected.public_state["summary"].as_str().is_some_and(|s| !s.is_empty()));
        }
        for t in SIDES {
            send_by(&mut b, t, action("silence", json!({})), &mut rng);
        }
        for t in SIDES {
            let a = guess(Stage::Decode, b.teams[t].code);
            fill_ballot(&mut b, t, Stage::Decode, a, &mut rng);
        }
        if round > 1 {
            for t in SIDES {
                let a = guess(Stage::Intercept, wrong(b.teams[1 - t].code));
                fill_ballot(&mut b, t, Stage::Intercept, a, &mut rng);
            }
        }
    }
    assert_eq!(b.stage, Stage::Final);
    for v in [
        viewer("p1", ViewerAccess::Player),
        viewer("spec", ViewerAccess::Spectator),
    ] {
        let projected = b.project(&v);
        assert_valid_layout_tree(&projected);
        assert!(find_clue_cards(&projected.ui_directives).is_some());
    }
    for t in SIDES {
        fill_ballot(&mut b, t, Stage::Final, action("pass_final", json!({})), &mut rng);
    }
    assert_eq!(b.stage, Stage::Over);
    let over_spec = b.project(&viewer("spec", ViewerAccess::Spectator));
    assert_valid_layout_tree(&over_spec);
    assert!(find_clue_cards(&over_spec.ui_directives).is_some_and(|cards| cards.iter().any(|c| c.id == "open-0")));
}
