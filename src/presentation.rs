//! 译电演出从已裁剪的本步事件取材。发报时只移动盘背，结算后才翻开公共归档的盘面。

use alloc::{format, string::String};
use plugin_sdk::{CueBuilder, PresentationBuilder, abi::*};

pub(super) fn project(events: &[GameEvent]) -> Option<Presentation> {
    let mut batch = PresentationBuilder::new(format!("radio-{}", events.last()?.seq));
    for e in events {
        let Some(station) = e.payload["station"].as_str() else {
            continue;
        };
        let name = match station {
            "black" => "黑队",
            "white" => "白队",
            _ => continue,
        };
        let back = || MotionSubject::asset(format!("{station}-back"), Some(String::from("代码盘")));
        match (e.event_type.as_str(), e.actor_id.as_deref()) {
            ("code_dealt", Some(actor)) => {
                batch.push(
                    CueBuilder::new(MotionKind::Draw)
                        .subject(back())
                        .from(BoardAnchor::zone(station))
                        .to(BoardAnchor::seat(actor))
                        .face(CardFace::Down)
                        .title(format!("{name}收码")),
                );
            }
            ("signal_sent", Some(actor)) => {
                batch.push(
                    CueBuilder::new(MotionKind::Deliver)
                        .subject(back())
                        .from(BoardAnchor::seat(actor))
                        .to(BoardAnchor::zone(station))
                        .face(CardFace::Down)
                        .title(format!("{name}发报")),
                );
            }
            ("code_revealed", _) => {
                if let Some(asset) = e.payload["asset"].as_str() {
                    batch.push(
                        CueBuilder::new(MotionKind::Flip)
                            .subject(MotionSubject::asset(asset, Some(format!("{name}代码"))))
                            .to(BoardAnchor::instance(format!("archive-{station}")))
                            .face(CardFace::Up)
                            .title(format!("{name}揭码")),
                    );
                }
                let token = if e.payload["hit"] == true {
                    Some((
                        if station == "black" { "white" } else { "black" },
                        "interception",
                        "拦截成功",
                        "hit_count",
                    ))
                } else if e.payload["miss"] == true {
                    Some((station, "miss", "解密失误", "miss_count"))
                } else {
                    None
                };
                if let Some((owner, id, label, key)) = token
                    && let Some(count) = e.payload[key].as_i64()
                {
                    batch.push(
                        CueBuilder::new(MotionKind::Count)
                            .subject(MotionSubject::asset(id, Some(label.into())))
                            .to(BoardAnchor::instance(format!("{owner}-{id}")))
                            .count(count - 1, count)
                            .title(label),
                    );
                }
            }
            _ => {}
        }
    }
    batch.build()
}
