//! 《谍报风云》规则入口，将无状态的电台裁决器接入 WASM 插件接口。

#![cfg_attr(not(test), no_std)]

extern crate alloc;
#[cfg(not(test))]
extern crate std;

mod actions;
mod presentation;
mod state;
mod view;

use alloc::collections::BTreeSet;
use plugin_sdk::{AtpPlugin, PluginRng, abi::*, export_plugin};
use state::Board;

/// 裁决黑白两队的传译、拦截和词语决胜。
#[derive(Default)]
pub struct Decrypto;

impl AtpPlugin for Decrypto {
    fn init_game(
        &self,
        mut input: InitGameInput,
        rng: &mut impl PluginRng,
    ) -> Result<InitGameOutput, AbiError> {
        input.players.retain(|p| p.player_type != PlayerType::Gm);
        input.players.sort_by_key(|p| p.seat_no);
        let mut ids = BTreeSet::new();
        if !(4..=10).contains(&input.players.len())
            || input.players.iter().any(|p| {
                p.seat_no == 0
                    || p.id.trim().is_empty()
                    || p.display_name.trim().is_empty()
                    || p.player_type == PlayerType::Npc
                    || !ids.insert(&p.id)
            })
            || input
                .players
                .windows(2)
                .any(|p| p[0].seat_no == p[1].seat_no)
        {
            return Err(AbiError::new(
                "invalid_players",
                "需要 4 至 10 个有效玩家席位，座号和标识必须唯一。",
            ));
        }
        let seats = input
            .players
            .into_iter()
            .map(|p| PlayerSeatView {
                actor_id: p.id,
                seat_no: p.seat_no,
                display_name: p.display_name,
            })
            .collect();
        if !input.config.as_object().is_some_and(|fields| fields.keys().all(|key| key == "team_mode")) {
            return Err(AbiError::new("invalid_config", "房间规则格式无效或含未知选项"));
        }
        let mut board = Board::new(input.room_id, seats);
        let random = match input.config.get("team_mode").map_or(Some("seated"), |v| v.as_str()) {
            Some("seated") => false,
            Some("random") => true,
            _ => return Err(AbiError::new("invalid_config", "分队方式无效")),
        };
        board.start(random, rng);
        let mut events = alloc::vec![];
        board.round_events(&mut events);
        Ok(InitGameOutput {
            state: board.snapshot()?,
            events,
        })
    }

    fn project_view(&self, input: ProjectViewInput) -> Result<ProjectedView, AbiError> {
        Ok(Board::load(input.state.data)?.project(&input.viewer))
    }

    fn project_presentation(
        &self,
        input: ProjectPresentationInput,
    ) -> Result<Option<Presentation>, AbiError> {
        Ok(presentation::project(&input.step_events))
    }

    fn validate_action(&self, input: ValidateActionInput) -> Result<ValidationResult, AbiError> {
        Ok(
            match Board::load(input.state)?.parse(&input.actor_id, &input.action) {
                Ok(_) => ValidationResult::Valid,
                Err(reason) => ValidationResult::Invalid {
                    code: reason.code,
                    message: reason.message,
                    hint: Some("三个编号须互不相同且均在 1 至 4 内。签认请使用本队最新提案的 revision。".into()),
                },
            },
        )
    }

    fn apply_action(
        &self,
        input: ApplyActionInput,
        rng: &mut impl PluginRng,
    ) -> Result<ApplyActionOutput, AbiError> {
        let mut board = Board::load(input.state.data)?;
        let command = board.parse(&input.actor_id, &input.action)?;
        let events = board.apply(command, &input.actor_id, rng);
        let state = board.snapshot()?;
        let old = input.state.phase;
        let reenter_phase = old.name == state.phase.name
            && old.round_num == state.phase.round_num
            && old.active_speaker_id != state.phase.active_speaker_id;
        Ok(ApplyActionOutput {
            state,
            events,
            reenter_phase,
        })
    }

    fn check_victory(&self, input: CheckVictoryInput) -> Result<Option<VictoryResult>, AbiError> {
        Ok(Board::load(input.state)?.outcome)
    }

    fn get_fallback_action(
        &self,
        input: FallbackActionInput,
    ) -> Result<Option<GameAction>, AbiError> {
        Ok(Board::load(input.state.data)?.fallback(&input.actor_id))
    }
}

export_plugin!(Decrypto);

#[cfg(test)]
mod tests;
